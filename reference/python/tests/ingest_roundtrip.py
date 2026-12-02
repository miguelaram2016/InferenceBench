"""Collector -> archive -> ingest round trip with synthetic data, including exclusions and tamper detection.
Usage: ingest_roundtrip.py <inferencebench-exe>"""
import json, pathlib, subprocess, sys, tempfile, zipfile, shutil

exe = sys.argv[1]; here = pathlib.Path(__file__).resolve().parents[1]
t = pathlib.Path(tempfile.mkdtemp(prefix="ib-rt-")); src = t / "exp"; (src / "results").mkdir(parents=True)
(src / "results" / "raw-run.jsonl").write_text('{"kind":"decode","elapsed_s":1.5,"decode_tps":100.0,"tag":"x"}\n{"kind":"decode","elapsed_s":2.5}\n')
(src / "REPORT.md").write_text("# Report\nDecode was 123.4 tok/s on the card.\nNo number here.\n")
(src / "results" / "summary.json").write_text('{"a": {"tok_s": 12.5, "name": "x"}}')
(src / "api_key.txt").write_text("sk-AAAAAAAAAAAAAAAAAAAAAAAAAAAA")                       # credential-like name
(src / "results" / "bench-notes.txt").write_text("token: sk-BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB")   # credential-like content
(src / "results" / "bench-chat.jsonl").write_text('{"messages":[{"role":"user","content":"my private chat"}]}\n')  # conversation-shaped
(src / "model.gguf").write_bytes(b"0" * 100)                                                # not an evidence extension
def run(*a, ok=True):
    r = subprocess.run(a, capture_output=True, text=True)
    assert (r.returncode == 0) == ok, (a, r.stdout, r.stderr); return r
col = str(here / "tools" / "collect" / "ib_collect.py")
d = run(sys.executable, "-I", col, "--label", "test", "--root", str(src), "--dry-run").stdout
assert "api_key.txt" not in d.split("excluded by reason")[0] and "bench-chat" not in d.split("excluded by reason")[0]
z = t / "a.zip"; run(sys.executable, "-I", col, "--label", "test", "--root", str(src), "--out", str(z))
names = zipfile.ZipFile(z).namelist(); assert not any("api_key" in n or "bench-notes" in n or "bench-chat" in n or n.endswith(".gguf") for n in names), names
exc = json.loads(zipfile.ZipFile(z).read("excluded.json")); assert {e["reason"] for e in exc} >= {"credential-like file name", "content looks like a credential", "conversation-shaped content"}
out = t / "out"; run(exe, "ingest", "--archive", str(z), "--out", str(out))
recs = sorted((out / "records").glob("*.jsonl")); run(exe, "validate", *map(str, recs))
all_r = [json.loads(l) for f in recs for l in f.read_text().splitlines()]
assert any(r["kind"] == "decode" and r["metrics"].get("decode_tps") == 100.0 for r in all_r)
prose = [r for r in all_r if r["kind"] == "prose_report"][0]; assert prose["comparability"]["status"] == "unverified_claim" and "123.4" in json.dumps(prose["raw"]["claims"]) and len(prose["raw"]["claims"]) == 1
js = [r for r in all_r if r["kind"] == "json_document"][0]; assert js["metrics"] == {"a.tok_s": 12.5}
assert all(r["comparability"]["status"] != "controlled" for r in all_r)
# tamper: change one byte of an included file inside the zip -> ingest must refuse and write nothing
bad = t / "bad.zip"
with zipfile.ZipFile(z) as zi, zipfile.ZipFile(bad, "w") as zo:
    for n in zi.namelist():
        b = zi.read(n); zo.writestr(n, b + b"x" if n.endswith("REPORT.md") else b)
r = run(exe, "ingest", "--archive", str(bad), "--out", str(t / "out2"), ok=False); assert "failed verification" in r.stderr and not (t / "out2").exists()
shutil.rmtree(t); print("collector/ingest round trip passed")
