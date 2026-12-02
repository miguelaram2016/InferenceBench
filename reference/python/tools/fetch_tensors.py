"""Selective HTTP range download of named tensors from a (remote) safetensors file, with a per-tensor sha256 manifest.
Generic: works for any Hugging Face safetensors file; nothing model-specific. Read-only against the remote; writes only into --out.

  fetch_tensors.py --repo ORG/NAME --file model-00001.safetensors --out DIR (--keys-file F | --edit-report JSON) [--dry-run]

--keys-file: one tensor name per line.  --edit-report: JSON list of objects with a "key" field (e.g. a weight-edit report).
Resumable: a tensor already on disk with the right size is not downloaded again. --dry-run prints the byte cost and exits.
"""
import argparse, hashlib, json, os, struct, sys, urllib.request


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("--repo", required=True); a.add_argument("--file", required=True); a.add_argument("--out", required=True)
    a.add_argument("--keys-file"); a.add_argument("--edit-report"); a.add_argument("--revision", default="main"); a.add_argument("--dry-run", action="store_true")
    o = a.parse_args()
    if not (o.keys_file or o.edit_report): a.error("give --keys-file or --edit-report (nothing is downloaded blindly)")
    url = f"https://huggingface.co/{o.repo}/resolve/{o.revision}/{o.file}"

    def rng(lo, hi):
        err = None
        for _ in range(5):
            try: return urllib.request.urlopen(urllib.request.Request(url, headers={"Range": f"bytes={lo}-{hi}"}), timeout=120).read()
            except Exception as e: err = e
        raise err

    n = struct.unpack("<Q", rng(0, 7))[0]
    hdr = json.loads(rng(8, 8 + n - 1)); hdr.pop("__metadata__", None)
    keys = []
    if o.edit_report: keys += [e["key"] for e in json.load(open(o.edit_report, encoding="utf8"))]
    if o.keys_file: keys += [l.strip() for l in open(o.keys_file, encoding="utf8") if l.strip()]
    missing = [k for k in keys if k not in hdr]
    if missing: sys.exit(f"{len(missing)} requested tensors are not in the file header, e.g. {missing[:3]}")
    total = sum(hdr[k]["data_offsets"][1] - hdr[k]["data_offsets"][0] for k in keys)
    print(f"{len(keys)} tensors, {total/2**20:.1f} MiB of {os.path.basename(o.file)}")
    if o.dry_run: return
    os.makedirs(o.out, exist_ok=True)
    json.dump(hdr, open(os.path.join(o.out, "_header.json"), "w"))
    base, man = 8 + n, {}
    for k in keys:
        p = os.path.join(o.out, k + ".bin"); lo, hi = hdr[k]["data_offsets"]
        if not (os.path.exists(p) and os.path.getsize(p) == hi - lo):
            d = rng(base + lo, base + hi - 1); assert len(d) == hi - lo, k
            open(p + ".tmp", "wb").write(d); os.replace(p + ".tmp", p)
        man[k] = dict(dtype=hdr[k]["dtype"], shape=hdr[k]["shape"], bytes=hi - lo, sha256=hashlib.sha256(open(p, "rb").read()).hexdigest())
    json.dump(man, open(os.path.join(o.out, "_manifest.json"), "w"), indent=0)
    print("done", len(man))


if __name__ == "__main__":
    main()
