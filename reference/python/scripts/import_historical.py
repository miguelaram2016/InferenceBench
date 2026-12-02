"""Import machine A raw JSONL benchmark files into data/historical via `inferencebench import`.
Usage: python import_historical.py <exe> <out_dir>  (paths below are this machine's sources)."""
import glob, json, os, subprocess, sys, tempfile

exe, out = sys.argv[1:3]
SOURCES = [  # (results dir, manifest with hardware/engine facts, suite label)
    ("<workspace>/study/results", "<workspace>/study/results/INFERENCEBENCH-MANIFEST-final.json", "study-2-mini-evaluation"),
    ("<workspace>/ctx-study/results", "<workspace>/ctx-study/results/INFERENCEBENCH-MANIFEST.json", "inkling-extended-context"),
]
os.makedirs(out, exist_ok=True)
for d, mf, suite in SOURCES:
    m = json.load(open(mf, encoding="utf8"))
    meta = {"suite": suite, "machine": m.get("machine"), "engine": m.get("engine"), "manifest": os.path.basename(mf),
            "note": "facts copied from the source manifest, not independently verified"}
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False, encoding="utf8") as t:
        json.dump(meta, t); mp = t.name
    for f in sorted(glob.glob(f"{d}/raw-*.jsonl")):
        o = f"{out}/{suite}--{os.path.basename(f)}"
        if os.path.exists(o): continue  # imports are immutable
        subprocess.run([exe, "import", "--input", f, "--out", o, "--meta", mp], check=True)
    os.unlink(mp)
