"""Telemetry overhead check: run the same chat workload N times with and without gpu_sample_ms and compare.
Usage: telemetry_overhead.py <exe> <config.json> <out_dir> [pairs=3]   (env must hold the API key the config names)
Reports client_decode / request tps and e2e p50 per arm. Output dirs must not exist. Differences below the
run-to-run spread are NOT overhead; the spread is printed so you can judge."""
import json, os, pathlib, statistics, subprocess, sys

exe, cfgp, out = sys.argv[1], pathlib.Path(sys.argv[2]), pathlib.Path(sys.argv[3])
pairs = int(sys.argv[4]) if len(sys.argv) > 4 else 3
cfg = json.loads(cfgp.read_text())
cfg["workloads"] = [w for w in cfg["workloads"] if w["name"] == "interactive"]
cfg["workloads"][0].update({"requests": 8, "warmup": 1})
out.mkdir(parents=True)
res = {"with": [], "without": []}
for i in range(pairs):
    for arm in (("with", cfg.get("gpu_sample_ms") or 500), ("without", None)) if i % 2 == 0 else (("without", None), ("with", cfg.get("gpu_sample_ms") or 500)):  # alternate order to cancel drift
        c = dict(cfg); c["gpu_sample_ms"] = arm[1]
        if arm[1] is None: c.pop("gpu_sample_ms")
        p = out / f"{arm[0]}-{i}.json"; p.write_text(json.dumps(c))
        subprocess.run([exe, "run", "--config", str(p), "--out", str(out / f"run-{arm[0]}-{i}")], check=True, capture_output=True, env=os.environ)
        s = json.loads((out / f"run-{arm[0]}-{i}" / "summary.json").read_text())[0]
        res[arm[0]].append({"client_decode_tps": s["client_decode_tps"].get("mean"), "request_tps": s["request_tps"].get("mean"), "e2e_p50_ms": s["e2e_ms"].get("p50")})
summary = {}
for arm, rows in res.items():
    summary[arm] = {k: {"mean": statistics.mean(r[k] for r in rows), "spread_min_max": [min(r[k] for r in rows), max(r[k] for r in rows)]} for k in rows[0]}
(out / "overhead.json").write_text(json.dumps({"pairs": pairs, "arms": summary, "raw": res}, indent=1))
print(json.dumps(summary, indent=1))
