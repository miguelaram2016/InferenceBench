# Quick start (Windows x86-64, v0.2.0-alpha)

No Python needed. Unzip `inferencebench-0.2.0-alpha-windows-x86_64.zip`; check `SHA256SUMS.txt` first (`Get-FileHash`).

```powershell
# 1. try it with no model at all
.\ib-mock.exe --tokens 64                      # prints LISTENING <port>
# write cfg.json (replace <port>)
# {"runtime":"mock","endpoint":"http://127.0.0.1:<port>/v1","model":"mock","timeout_secs":30,
#  "workloads":[{"name":"chat","prompt":"hi","requests":8,"warmup":1,"concurrency":2,"max_tokens":64}]}
.\inferencebench.exe run --config cfg.json --out out1
.\inferencebench.exe validate out1\records.jsonl
.\inferencebench.exe report out1

# 2. a real server: set endpoint/model; auth via env var IB_API_KEY (never put keys in the config)
```
Notes
- Declare `reasoning_mode` ("off", "on", "effort:<level>") in the config; runs with different modes are not comparable and `report` warns.
- `python_exec` checks are skipped unless you set `code_exec` (container recommended; trusted = unrestricted).
- `fetch` / `pack` need `IB_EXPERIMENTAL=1` and are unsupported.
- Before sharing anything: `inferencebench snapshot <new dir> --deny-file <your private words>`; the scan is strict and deletes the snapshot on any finding. Read the result yourself.
- Build from source: `docs/BUILD.md`. Support matrix: `docs/COMPATIBILITY.md`.
