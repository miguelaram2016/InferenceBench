# Dataset: synthetic mock-server pipeline run (2026-12-02)

**What this is:** one sanitized `ib.record/1` workload summary from the quick-start run (`config.json`) against the synthetic `ib-mock` server. **It says nothing about any model or inference engine.** `ib-mock` emits tokens at a fixed cadence; the numbers only show what the client pipeline measures and records, and give you a reference to check your own quick-start output against.

| | |
|---|---|
| Tool | `inferencebench 0.2.0-alpha`, source commit `a0d6434`, built `--locked --release` on Windows |
| Server | `ib-mock --port 18765 --tokens 128 --interval-us 2000` |
| Workload | `config.json`: 32 requests, 2 warmup, concurrency 4, max_tokens 128 |
| Hardware | AMD Ryzen 7 9800X3D (8C/16T), 63 GB RAM, NVIDIA RTX 5090 32 GB + RTX 3060 Ti 8 GB (driver 621.40), Windows 11 build 26300. GPUs were idle and unused by the mock server. Full block in `records.jsonl` -> `context.system` |
| Result | 32/32 requests ok, 0 failures; client decode mean 291.8 tok/s (n=32) |
| `records.jsonl` sha256 | `b778d549504b7342e8712048434610fe804bf0d86d1f8289a34fa61820a42e74` |

## Reproduce
```sh
cargo build --locked --release --bins
./target/release/ib-mock --port 18765 --tokens 128 --interval-us 2000   # terminal 1
./target/release/inferencebench run --config examples/quickstart-mock.json --out demo-run
./target/release/inferencebench validate demo-run/records.jsonl
./target/release/inferencebench export --out my-export demo-run/records.jsonl
```
Expect the same structure, counts (32/32) and token counts (128/request, 10 prompt tokens), but **not** identical timings: they depend on your CPU and OS scheduler. Do not compare absolute values across machines.

## Sanitization
Produced with `inferencebench export` (allowlist projection + leak scan, `--deny` for the maintainer's account and host names). No prompts or outputs beyond the 2-character prompt `hi` in the config, no paths, hostnames or endpoints. `host_id` is a per-export salted hash. Free-text fields are dropped; some metric fields appear as `<redacted>` by the exporter's policy. Please read it yourself before relying on that.

## Limitations
Single run, single machine, synthetic server, no model. Not a performance claim.
