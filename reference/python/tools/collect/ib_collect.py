#!/usr/bin/env python3
"""InferenceBench historical-data collector. Pure standard library; runs on Windows, Linux and macOS (Python 3.8+).

Gathers benchmark evidence from directories YOU name (nothing is scanned outside --root), and writes ONE portable zip:
  inventory.json   every included file: archive path, size, sha256, mtime, kind
  provenance.json  machine label, OS, collector version, arguments (paths reduced to basenames), time
  excluded.json    every skipped file and WHY (so you can audit what was left out)
  claims/*.json    for prose reports (.md/.txt): VERBATIM lines that contain numbers with units, with line numbers. No interpretation.
  files/<label>/.. the evidence itself (json, jsonl, csv, md, txt, log under the size cap)
Nothing is uploaded. Review the archive (and use --dry-run first) before sending it anywhere.

Excluded by design: credentials (key/token/secret/.env/.pem/auth files and any file whose CONTENT looks like a credential), model weights
and binaries, conversation/chat/session/transcript directories and conversation-shaped JSONL, VCS/cache dirs, files over --max-mb.

  python ib_collect.py --label machine-b --root C:/path/to/experiments --root D:/more --out machine-b.zip [--dry-run] [--exclude "raw-*.jsonl"]
Then on the analysis machine:   inferencebench ingest --archive machine-b.zip --out data/ingested/machine-b
"""
import argparse, fnmatch, hashlib, json, os, platform, re, sys, time, zipfile

VERSION = "1"
KEEP_EXT = {".json", ".jsonl", ".csv", ".md", ".txt", ".log", ".tsv"}
SKIP_DIRS = {".git", "node_modules", "__pycache__", ".venv", "venv", "env", ".cache", "sessions", "session", "chat", "chats", "conversations", "conversation",
             "transcripts", "history", "histories", "memories", "memory", "inbox", "mail", "attachments", "cookies", "profiles", "AppData", "Library",
             "home", "cache", "site-packages", "dist-info", "uv", "installs", "logs-hermes", "plugins", "skills", "cron", "sandboxes", "target", "tmp", "temp"}
# Allowlist: only files whose NAME looks like benchmark evidence are collected (or any data file inside a results/benchmarks dir).
EVIDENCE_NAME = re.compile(r"(?i)(report|bench|result|manifest|summary|compar|^raw|[-_]raw|metrics|quality|latency|throughput|sweep|baseline|experiment|finding|handoff|mission|evaluation|analysis|speedtest|eval-)")
EVIDENCE_DIR = {"results", "result", "benchmarks", "benchmark", "bench-results", "evals", "measurements"}
SKIP_NAME = re.compile(r"(?i)((^|[\W_])keys?([\W_]|$)|secret|token|credential|passw|\.env$|\.pem$|\.key$|id_rsa|id_ed25519|auth.*\.json|cookies?|keychain|\.kdbx|api[-_]?key|inference\.key|\.p12$|\.pfx$)")
SECRET_CONTENT = re.compile(r"(?i)(-----BEGIN [A-Z ]*PRIVATE KEY-----|sk-[A-Za-z0-9_\-]{20,}|Bearer\s+[A-Za-z0-9_\-\.=]{24,}|api[_-]?key[\"'\s:=]+[A-Za-z0-9_\-]{20,}|ghp_[A-Za-z0-9]{30,}|AKIA[0-9A-Z]{16}|xox[baprs]-[A-Za-z0-9-]{10,})")
NUM_UNIT = re.compile(r"(?<![\w.])(\d[\d,]*\.?\d*)\s*(tok/s|tokens/s|tokens per second|ms|GiB|GB|MiB|MB|W|%|s\b|x\b|K tokens|tokens)", re.I)


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""): h.update(b)
    return h.hexdigest()


def conversation_shaped(path):
    """JSONL/JSON whose first rows carry chat messages (role+content lists): private conversation content, not benchmark data."""
    try:
        with open(path, "r", encoding="utf8", errors="replace") as f:
            head = [f.readline() for _ in range(5)]
    except OSError: return False
    for l in head:
        if re.search(r'"messages"\s*:\s*\[\s*\{[^}]*"role"', l) or re.search(r'"role"\s*:\s*"(user|assistant)"[^}]*"content"', l): return True
    return False


def claims_for(path):
    out = []
    try:
        for i, line in enumerate(open(path, "r", encoding="utf8", errors="replace"), 1):
            nums = [{"value": m.group(1).replace(",", ""), "unit": m.group(2)} for m in NUM_UNIT.finditer(line)]
            if nums and len(line) < 2000: out.append({"line": i, "text": line.rstrip("\n"), "numbers": nums})
    except OSError: pass
    return out


def discover(roots, max_bytes, excludes):
    inc, exc = [], []
    for root in roots:
        root = os.path.abspath(root)
        for dp, dns, fns in os.walk(root):
            keep = []
            for d in dns:
                full = os.path.join(dp, d)
                if os.path.islink(full) or (hasattr(os.path, "isjunction") and os.path.isjunction(full)): continue  # links/junctions are never followed (duplicates, loops); same rule as the Rust port
                if d in SKIP_DIRS or d.startswith("."): exc.append({"path": os.path.join(dp, d), "reason": "excluded directory"})
                else: keep.append(d)
            dns[:] = keep
            for fn in fns:
                p = os.path.join(dp, fn); rel = os.path.relpath(p, root).replace("\\", "/")
                why = None
                if os.path.splitext(fn)[1].lower() not in KEEP_EXT: why = "not a data/report extension"
                elif SKIP_NAME.search(fn): why = "credential-like file name"
                elif not (EVIDENCE_NAME.search(fn) or EVIDENCE_DIR & ({x.lower() for x in rel.split("/")[:-1]} | {os.path.basename(root).lower()})): why = "name/location does not look like benchmark evidence"
                elif any(fnmatch.fnmatch(fn, g) or fnmatch.fnmatch(rel, g) for g in excludes): why = "matched --exclude"
                else:
                    try: sz = os.path.getsize(p)
                    except OSError: sz = None
                    if sz is None: why = "unreadable"
                    elif sz > max_bytes: why = f"larger than {max_bytes >> 20} MiB"
                    elif conversation_shaped(p): why = "conversation-shaped content"
                    else:
                        try: txt = open(p, "r", encoding="utf8", errors="replace").read()
                        except OSError: txt = None
                        if txt is None: why = "unreadable"
                        elif SECRET_CONTENT.search(txt): why = "content looks like a credential"
                if why: exc.append({"path": p, "reason": why})
                else: inc.append((root, p, rel))
    return inc, exc


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("--label", required=True, help="short machine/source label, e.g. machine-b, machine-a, mac"); a.add_argument("--root", action="append", required=True)
    a.add_argument("--out"); a.add_argument("--dry-run", action="store_true"); a.add_argument("--max-mb", type=int, default=50)
    a.add_argument("--exclude", action="append", default=[], help="glob on file name or relative path; repeatable")
    o = a.parse_args()
    if not o.dry_run and not o.out: a.error("--out is required unless --dry-run")
    if o.out and os.path.exists(o.out): a.error("--out exists; refusing to overwrite")
    inc, exc = discover(o.root, o.max_mb << 20, o.exclude)
    print(f"{len(inc)} files would be included, {len(exc)} excluded")
    for _, p, _ in inc[:40]: print("  +", p)
    if len(inc) > 40: print(f"  ... {len(inc) - 40} more")
    reasons = {}
    for e in exc: reasons[e["reason"]] = reasons.get(e["reason"], 0) + 1
    print("excluded by reason:", json.dumps(reasons))
    if o.dry_run: return
    inventory, claims = [], {}
    with zipfile.ZipFile(o.out, "x", zipfile.ZIP_DEFLATED) as z:
        for ri, (root, p, rel) in enumerate(inc):
            arc = f"files/{o.label}/r{[os.path.abspath(r) for r in o.root].index(root)}/{rel}"
            z.write(p, arc)
            ext = os.path.splitext(p)[1].lower()
            inventory.append({"archive_path": arc, "source_name": os.path.basename(p), "bytes": os.path.getsize(p), "sha256": sha256(p), "mtime_epoch_s": int(os.path.getmtime(p)),
                              "kind": "jsonl" if ext == ".jsonl" else "prose" if ext in (".md", ".txt", ".log") else "json" if ext == ".json" else "table"})
            if ext in (".md", ".txt"):
                c = claims_for(p)
                if c: claims[arc] = c
        for arc, c in claims.items():
            z.writestr("claims/" + hashlib.sha256(arc.encode()).hexdigest()[:16] + ".json", json.dumps({"archive_path": arc, "status": "unverified_claims_verbatim", "claims": c}))
        z.writestr("inventory.json", json.dumps(inventory, indent=1))
        z.writestr("excluded.json", json.dumps(exc, indent=1))
        z.writestr("provenance.json", json.dumps({"collector": "ib_collect", "version": VERSION, "label": o.label, "created_epoch_s": int(time.time()),
            "os": platform.platform(), "machine": platform.machine(), "python": platform.python_version(), "roots": [os.path.basename(os.path.abspath(r)) for r in o.root],
            "args": {"max_mb": o.max_mb, "exclude": o.exclude}, "note": "paths inside the archive are relative to each root; absolute paths are not stored in inventory"}, indent=1))
    print(f"wrote {o.out}: {len(inventory)} files, {len(claims)} prose files with verbatim claims, sha256 {sha256(o.out)}")


if __name__ == "__main__":
    main()
