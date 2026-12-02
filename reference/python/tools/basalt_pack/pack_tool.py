"""Basalt-pack-specific tooling (Inkling-2-Mini layout). SEPARATE from the benchmark engine; not part of the Rust runner.
Ported from the Study investigation (bench/study_pack.py, verify_pack.py, rebuild_packs.py) with the paths removed.

  prove   --pack P --tensors DIR                         read-only: do the transformed checkpoint tensors equal the pack's bytes?
  verify  --orig P --patched P2 --tensors DIR            read-only: changed tensors == edited set, bytes == expected, section digests ok
  patch   --src P --dst NEW --tensors DIR [--passes N --mid a,b,c] --write
                                                          DESTRUCTIVE-ADJACENT: writes a NEW file (copy of src, then patched). Needs --write.
  rebuild-verify --spec spec.json --name N --workdir DIR --write
                                                          builds into a temp file under workdir, compares the full-file sha256 to the spec, deletes only that temp

Safety (enforced in code, tested in tools/tests/test_guards.py): the source is never opened for writing; dst must not exist and must not
resolve to src; every write needs the explicit --write flag; the source's size+mtime must be unchanged after the run; nothing is deleted
except the temp file this tool created. Requires BASALT_TOOLS_DIR pointing at a directory with Basalt's q8_0.py + model_file.py
(Basalt's own tools; deliberately not redistributed here).
"""
import argparse, hashlib, json, os, re, shutil, struct, sys

HEADER = struct.Struct("<8sIIQ40s"); ENTRY = struct.Struct("<64sQQ32s16s")
LAYER = {"attn.wq_du.weight": ("attn_q.weight", "Q8"), "attn.wk_dv.weight": ("attn_k.weight", "Q8"), "attn.wv_dv.weight": ("attn_v.weight", "Q8"),
         "attn.gate_attn.weight": ("attn_gate.weight", "Q8"), "attn.wo_ud.weight": ("attn_output.weight", "Q8"),
         "attn_sconv.weight": ("attn_post_conv.weight", "F32"), "mlp_sconv.weight": ("ffn_post_conv.weight", "F32"), "mlp.gate.weight": ("ffn_gate_inp.weight", "F32")}
for _s, _d in (("attn", "q"), ("k", "k"), ("v", "v"), ("mlp", "ffn")):
    for _p in ("down", "gain", "forget"): LAYER[f"controllers.{_s}.{_p}_weight"] = (f"loop_{_d}_ctrl_{_p}.weight", "BF16")


def basalt_tools():
    d = os.environ.get("BASALT_TOOLS_DIR")
    if not d or not os.path.exists(os.path.join(d, "q8_0.py")): sys.exit("set BASALT_TOOLS_DIR to a directory containing Basalt's q8_0.py and model_file.py")
    sys.path.insert(0, d)
    import numpy as np
    from q8_0 import Pack, bf16_bytes_to_f32, quantize_q8_0
    return np, Pack, bf16_bytes_to_f32, quantize_q8_0


# ---------------------------------------------------------------- safety guards (pure, unit-tested without any model file)
def guard_dst(src, dst, write):
    if not write: raise SystemExit("refusing to write without --write")
    if os.path.exists(dst): raise SystemExit(f"dst already exists, never overwritten: {dst}")
    if os.path.realpath(dst) == os.path.realpath(src): raise SystemExit("dst resolves to src")
    return True


def stat_sig(p): s = os.stat(p); return (s.st_size, s.st_mtime_ns)


def pack_name(key):
    m = re.fullmatch(r"model\.llm\.layers\.(\d+)\.(.+)", key)
    if m: n, f = LAYER[m.group(2)]; return f"blk.{m.group(1)}.{n}", f
    m = re.fullmatch(r"model\.llm\.attn_res\.(attn|mlp)_queries\.(\d+)", key)
    if m:
        i = int(m.group(2)); return (f"blk.{i+1}.attn_res_query.weight" if m.group(1) == "attn" else f"blk.{i}.ffn_res_query.weight"), "F32"
    if key == "model.llm.attn_res.output_query": return "output_res_query.weight", "F32"
    if key.startswith("model.llm.middle_cycle_cross_pass"): return "STACK", "F32"
    raise KeyError(key)


def expected(d, pack):
    np, _, bf16, q8 = basalt_tools()
    man = json.load(open(os.path.join(d, "_manifest.json")))
    def get(k):
        raw = open(os.path.join(d, k + ".bin"), "rb").read(); dt = man[k]["dtype"]
        return bf16(raw) if dt in ("BF16", "bfloat16") else np.frombuffer(raw, "<f4").copy()
    out = {}
    for k in man:
        name, form = pack_name(k)
        if name == "STACK": continue
        out[name] = open(os.path.join(d, k + ".bin"), "rb").read() if form == "BF16" else (get(k).astype("<f4").tobytes() if form == "F32" else q8(get(k)))
    q = get("model.llm.middle_cycle_cross_pass_queries").reshape(24, 2304); kv = get("model.llm.middle_cycle_cross_pass_kv_queries").reshape(24, 2304)
    for i in range(12): out[f"blk.{6+i}.loop_msg_query.weight"] = np.stack([q[2*i], kv[2*i], kv[2*i+1], q[2*i+1]]).astype("<f4").tobytes()
    for n, b in out.items(): assert len(b) == pack.tensors[n]["bytes"], (n, len(b), pack.tensors[n]["bytes"])
    return out


def section(f, name):
    f.seek(0); head = f.read(65536); _, _, nsec, _, _ = HEADER.unpack_from(head, 0)
    for i in range(nsec):
        nm, off, size, dig, _ = ENTRY.unpack_from(head, HEADER.size + i * ENTRY.size)
        if nm.rstrip(b"\0").decode() == name: return i, off, size
    raise KeyError(name)


def redigest(f, name):
    i, off, size = section(f, name); h = hashlib.sha256(); f.seek(off); left = size
    while left: b = f.read(min(64 << 20, left)); h.update(b); left -= len(b)
    f.seek(HEADER.size + i * ENTRY.size + 64 + 8 + 8); f.write(h.digest()); return h.hexdigest()


def sha_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while b := f.read(64 << 20): h.update(b)
    return h.hexdigest()


def prove(pack, d):
    _, Pack, *_ = basalt_tools(); p = Pack(pack); exp = expected(d, p)
    bad = [n for n, b in exp.items() if p.read(n) != b]
    print(f"tensors compared {len(exp)}  identical to pack {len(exp)-len(bad)}  differ {len(bad)}"); return not bad


def verify(orig, patched, d):
    _, Pack, *_ = basalt_tools(); po, pn = Pack(orig), Pack(patched); exp = expected(d, pn)
    chg = [t for t in pn.tensors if po.read(t) != pn.read(t)]
    print(f"changed {len(chg)}; changed==edited set: {set(chg) == set(exp)}; edited == expected bytes: {all(pn.read(t) == b for t, b in exp.items())}; size equal: {os.path.getsize(orig) == os.path.getsize(patched)}")
    bad = []
    with open(patched, "rb") as f:
        head = f.read(65536); _, _, ns, _, _ = HEADER.unpack_from(head, 0)
        for i in range(ns):
            nm, off, size, dig, _ = ENTRY.unpack_from(head, HEADER.size + i * ENTRY.size); h = hashlib.sha256(); f.seek(off); left = size
            while left: b = f.read(min(64 << 20, left)); h.update(b); left -= len(b)
            if h.digest() != dig: bad.append(nm.rstrip(b"\0").decode())
    print("section digest mismatches:", bad); return not bad and set(chg) == set(exp)


def patch_copy(src, dst, d, n=None, mid=(5, 23, 41)):
    before = stat_sig(src)
    shutil.copyfile(src, dst)
    _, Pack, *_ = basalt_tools()
    if d:
        p = Pack(dst); exp = expected(d, p); changed = 0
        with open(dst, "r+b") as f:
            for name, b in exp.items():
                f.seek(p.pack_tensor_offset(name)); old = f.read(len(b))
                if old != b: changed += 1; f.seek(p.pack_tensor_offset(name)); f.write(b)
            dig = redigest(f, "gguf"); f.flush(); os.fsync(f.fileno())
        print(f"rewrote {changed}/{len(exp)} tensors; gguf digest {dig}")
    if n:
        visits = 6 + 12 * n + 6; tgt = [mid[0], mid[1], mid[2], visits]
        with open(dst, "r+b") as f:
            i, off, size = section(f, "meta"); f.seek(off); b = f.read(size)
            a = b'"inkling2.loop.count":3,'; r = f'"inkling2.loop.count":{n},'.encode()
            t0 = b'"inkling2.dspark.target_layers":[5,23,41,48]'; t1 = ('"inkling2.dspark.target_layers":[%d,%d,%d,%d]' % tuple(tgt)).encode()
            assert len(a) == len(r) and len(t0) == len(t1) and b.count(a) == 1 and b.count(t0) == 1, "meta not in expected 3-pass form / length"
            nb = b.replace(a, r).replace(t0, t1); assert len(nb) == len(b)
            f.seek(off); f.write(nb); redigest(f, "meta"); f.flush(); os.fsync(f.fileno())
        print(f"passes={n} visits={visits} dspark.targets={tgt}")
    assert stat_sig(src) == before, "SOURCE CHANGED during patch: investigate immediately"


def rebuild_verify(spec_path, name, workdir, write):
    spec = json.load(open(spec_path)); s = spec[name]
    tmp = os.path.join(workdir, f"_verify_{name}.tmp")
    guard_dst(s["src"], tmp, write)
    try:
        patch_copy(s["src"], tmp, s.get("tensors") if s.get("delta") else None, s.get("passes"), tuple(s.get("mid", (5, 23, 41))))
        got = sha_file(tmp); ok = got == s["sha256"] and os.path.getsize(tmp) == s["bytes"]
        print(f"VERIFY {name}: {'IDENTICAL' if ok else 'MISMATCH'} {got}"); return ok
    finally:
        if os.path.exists(tmp): os.remove(tmp)  # only the temp this call created


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter); sp = a.add_subparsers(dest="cmd", required=True)
    p = sp.add_parser("prove"); p.add_argument("--pack", required=True); p.add_argument("--tensors", required=True)
    p = sp.add_parser("verify"); p.add_argument("--orig", required=True); p.add_argument("--patched", required=True); p.add_argument("--tensors", required=True)
    p = sp.add_parser("patch"); p.add_argument("--src", required=True); p.add_argument("--dst", required=True); p.add_argument("--tensors"); p.add_argument("--passes", type=int); p.add_argument("--mid", default="5,23,41"); p.add_argument("--write", action="store_true")
    p = sp.add_parser("rebuild-verify"); p.add_argument("--spec", required=True); p.add_argument("--name", required=True); p.add_argument("--workdir", required=True); p.add_argument("--write", action="store_true")
    o = a.parse_args()
    if o.cmd == "prove": sys.exit(0 if prove(o.pack, o.tensors) else 1)
    if o.cmd == "verify": sys.exit(0 if verify(o.orig, o.patched, o.tensors) else 1)
    if o.cmd == "patch":
        guard_dst(o.src, o.dst, o.write); patch_copy(o.src, o.dst, o.tensors, o.passes, tuple(int(x) for x in o.mid.split(",")))
    if o.cmd == "rebuild-verify": sys.exit(0 if rebuild_verify(o.spec, o.name, o.workdir, o.write) else 1)


if __name__ == "__main__":
    main()
