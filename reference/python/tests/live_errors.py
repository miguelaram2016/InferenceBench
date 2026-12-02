"""Error-path check against any live OpenAI-compatible server: bad key, unreachable port, timeout.
Usage: live_errors.py <exe> <endpoint-with-/v1> <model> <key-env-name>   (key must be in that env var)
Each case must END with status "failed" and a specific error recorded, never a crash, hang or fake success."""
import json, os, subprocess, sys, tempfile, pathlib

exe, endpoint, model, keyenv = sys.argv[1:5]
d = pathlib.Path(tempfile.mkdtemp(prefix="ib-err-"))
base = {"runtime": "err-test", "endpoint": endpoint, "model": model, "api_key_env": keyenv, "timeout_secs": 60,
        "workloads": [{"name": "w", "prompt": "Count from 1 to 500, one number per line.", "requests": 2, "max_tokens": 64}]}
cases = {
    "bad_key": ({}, {"BADKEY": "wrong"}, "HTTP 401|HTTP 403"),
    "unreachable": ({"endpoint": "http://127.0.0.1:9/v1"}, {}, "HTTP request"),
    "timeout": ({"timeout_secs": 1, "workloads": [{"name": "w", "prompt": "Count from 1 to 500, one number per line.", "requests": 1, "max_tokens": 4000}]}, {}, "timeout"),
    "bad_model": ({"model": "does-not-exist"}, {}, "HTTP 4"),  # some servers ignore the model name; then this case is reported, not failed
}
bad = 0
for name, (patch, env, expect) in cases.items():
    cfg = {**base, **patch}
    if name == "bad_key": cfg["api_key_env"] = "BADKEY"
    cp = d / f"{name}.json"; cp.write_text(json.dumps(cfg))
    out = d / f"out-{name}"
    r = subprocess.run([exe, "run", "--config", str(cp), "--out", str(out)], env={**os.environ, **env}, capture_output=True, text=True, timeout=120)
    rows = [json.loads(l) for l in (out / "requests.jsonl").read_text().splitlines()] if (out / "requests.jsonl").exists() else []
    errs = {x.get("error") for x in rows}
    status = json.loads((out / "status.json").read_text())["status"] if (out / "status.json").exists() else "no-status"
    import re
    matched = any(e and re.search(expect, e) for e in errs)
    verdict = "OK" if (status == "failed" and r.returncode != 0 and matched) else ("SERVER-IGNORES-FIELD" if name == "bad_model" and status == "complete" else "FAIL")
    if verdict == "FAIL": bad += 1
    print(f"{name:12} rc={r.returncode} status={status} {verdict}  errors={[str(e)[:90] for e in errs]}")
sys.exit(1 if bad else 0)
