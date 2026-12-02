"""Parity check: Rust `collect` vs the Python reference collector on the same roots (same inventory + same exclusion reasons).
Usage: parity_collect.py <inferencebench-exe> <python-collector> <workdir> --root R [--root R ...] [--exclude G]   (reference-only comparator)"""
import collections, json, subprocess, sys, zipfile, pathlib

exe, pycol, work = sys.argv[1:4]; rest = sys.argv[4:]
w = pathlib.Path(work); w.mkdir(parents=True, exist_ok=True)
subprocess.run([sys.executable, "-I", pycol, "--label", "p", "--out", str(w / "py.zip"), "--max-mb", "25"] + rest, check=True, capture_output=True)
subprocess.run([exe, "collect", "--label", "p", "--out", str(w / "rs.zip"), "--max-mb", "25"] + rest, check=True, capture_output=True)
def load(z):
    z = zipfile.ZipFile(z)
    inv = {e["archive_path"]: (e["sha256"], e["bytes"], e["kind"]) for e in json.loads(z.read("inventory.json"))}
    exc = collections.Counter(e["reason"] for e in json.loads(z.read("excluded.json")))
    cl = {json.loads(z.read(n))["archive_path"]: json.loads(z.read(n))["claims"] for n in z.namelist() if n.startswith("claims/")}
    return inv, exc, cl
(pi, pe, pc), (ri, re_, rc) = load(w / "py.zip"), load(w / "rs.zip")
print("files  py", len(pi), "rs", len(ri), "| same set+sha:", pi == ri)
print("exclusions equal:", pe == re_); 
if pe != re_: print(" py", dict(pe), "\n rs", dict(re_))
print("claims files py", len(pc), "rs", len(rc), "| identical:", pc == rc)
if pi != ri:
    print(" only py:", sorted(set(pi) - set(ri))[:5], "only rs:", sorted(set(ri) - set(pi))[:5])
sys.exit(0 if (pi == ri and pe == re_ and pc == rc) else 1)
