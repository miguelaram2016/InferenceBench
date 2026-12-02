# InferenceBench

**A Rust-native, runtime-agnostic benchmark for LLM inference servers.** Point it at any OpenAI-compatible streaming endpoint; it measures TTFT, decode rate, cache reuse and graded-task accuracy, records hardware and model provenance, and refuses to compare runs that aren't comparable.

> **v0.2.0-alpha: experimental.** It works and is tested against a synthetic server and was protocol-validated live on three runtimes on one Windows machine. Linux/macOS are untested. Read [What is tested](#what-is-tested-and-what-is-not) before trusting any number. Contributions very welcome: see [CONTRIBUTING.md](CONTRIBUTING.md) and the open issues.

The CLI never starts, stops, installs or reconfigures inference servers.

## Quick start

Download `inferencebench-0.2.0-alpha-windows-x86_64.zip` from the [release](https://github.com/miguelaram2016/InferenceBench/releases/tag/v0.2.0-alpha), check it against `SHA256SUMS.txt` (`Get-FileHash`), or build from source (any OS, Rust stable, no Python needed):

```sh
cargo build --release --bins
cargo test --release                              # unit + end-to-end tests against the mock server

# 1. try it with no model: the synthetic server prints "LISTENING <port>"
./target/release/ib-mock --tokens 128 --interval-us 2000
# 2. cfg.json (replace <port>)
# {"runtime":"mock","endpoint":"http://127.0.0.1:<port>/v1","model":"mock","timeout_secs":30,
#  "workloads":[{"name":"chat","prompt":"hi","requests":32,"warmup":2,"concurrency":4,"max_tokens":128}]}
./target/release/inferencebench run --config cfg.json --out out1     # output dir must be new
./target/release/inferencebench validate out1/records.jsonl
./target/release/inferencebench report out1
```
Real server: set `endpoint`/`model`, export the key as `IB_API_KEY` (never put keys in configs), declare `reasoning_mode`. Examples: `examples/`. Per-runtime reproduce commands: [docs/COMPATIBILITY.md](docs/COMPATIBILITY.md). Run against an isolated server, not a busy production one.

## Architecture

```mermaid
flowchart LR
  CFG[config JSON] --> RUN[run: workloads]
  RUN -->|streaming HTTP/SSE| SRV[(OpenAI-compatible server\nllama.cpp / Basalt / tqserve / any)]
  SRV --> SSE[sse + chunk parser]
  SSE --> TR[transport: per-request row]
  SRV -. optional native probes /metrics .-> PRB[provenance + probes]
  GPU[NVML telemetry thread] --> REC
  TR --> GR[graders: math / json / code / tool-call]
  TR --> ST[stats: percentiles, Student-t]
  GR --> REC[(ib.record/1 JSONL)]
  ST --> REC
  PRB --> REC
  REC --> VAL[validate]
  REC --> REP[report / compare keys]
  REC --> EXP[export: allowlist + leak scan]
  EXP --> PUB[sanitized dataset]
  MOCK[ib-mock synthetic server] -. tests .-> SRV
```
Binaries: `inferencebench` (run, validate, report, export, scan, snapshot, import, ingest, collect, decode-bias, ...), `ib-mock` (synthetic server for tests), `ib-scratch` (launches isolated local servers from your own recipe file), `ib-selfbench` (measures the client's own overhead). Module map and status matrix: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md). Metric definitions: [docs/METHODOLOGY.md](docs/METHODOLOGY.md). Record schema: [schema/ib.record.v1.md](schema/ib.record.v1.md).

## Supported inference engines

| Engine | Status | Evidence |
|---|---|---|
| llama.cpp `llama-server` | **validated live** (b12600, one machine) | [docs/COMPATIBILITY.md](docs/COMPATIBILITY.md) |
| Basalt 0.5.6 | **validated live** (one machine) | same |
| tqserve (51dab42) | **validated live** (one machine) | same |
| Synthetic `ib-mock` | **tested in CI** | `tests/e2e.rs` |
| vLLM, SGLang, hosted OpenAI-compatible APIs | **untested**; same protocol, never run | open issues |

## What is tested, and what is not

| Capability | Status |
|---|---|
| 112 unit + 16 end-to-end + 8 pack-parity tests, clippy `-D warnings`, rustfmt | **passing** on Windows x86-64 for this exact tree (commands in [Reproduce](#reproduce-these-numbers)) |
| Streaming runner, SSE edge cases (CR/CRLF/BOM/invalid UTF-8, byte-at-a-time), cancellation + recovery, error paths | **tested** against `ib-mock`; protocol handling live-validated on 3 runtimes (pre-dates later optimisations) |
| Sanitising `export`, strict `scan`, `snapshot` | **tested** with synthetic secrets; a clean scan is data minimisation, not proof |
| `python_exec` grader | **disabled by default**; container mode unit-tested (22/22 real-Docker tests on the maintainer's Windows box); `trusted` mode has no isolation |
| NVML GPU telemetry | **validated** on NVIDIA/Windows only; AMD/Apple: unavailable |
| `fetch`, `pack` | **experimental**, off unless `IB_EXPERIMENTAL=1`, unsupported |
| Linux, macOS | **never run natively by the maintainer.** CI jobs exist and are informational |
| Hermes agentic suite (`toolkits/hermes-suite`) | **experimental**; exercised on private data only |
| `compare`, Prometheus parser, AMD/Apple telemetry, vLLM/SGLang | **planned** |

## Verified results

**1. Automated tests (this tree, Windows x86-64, `cargo test --locked --release`):** 112 unit, 16 end-to-end, 8 pack-parity; 0 failures. `cargo clippy --locked --all-targets -- -D warnings` clean.

**2. Smoke run against the synthetic server** (release binary, run 2026-12-02): 32/32 requests ok, 0 cancelled, 0 truncated, `validate` -> "all records valid". `ib-mock` emits fixed-cadence tokens, so this verifies the pipeline and the client's accounting, **not** any inference speed.

**3. Live protocol validation** (maintainer's machine, 2026-11-28, isolated scratch servers, earlier build `aaccfc7` and before; **raw records are not published**, so these are reported, not independently reproducible):

| Runtime / model / GPU | client decode tok/s (n=6) | server-reported | client/server | cold -> warm TTFT at largest tested prompt |
|---|---|---|---|---|
| llama.cpp b12600 / Qwen3.5-9B Q4_K_M / RTX 3060 Ti | 67.5 | 66.9 | 1.008 | 3476 -> 76 ms |
| Basalt 0.5.6 / Inkling-2-Mini NVFP4 / RTX 5090 | 332.4 | 328.8 | 1.011 | 1513 -> 148 ms |
| tqserve 51dab42 / Qwen3.8-27B Q4 + draft / RTX 5090 | 193.4 | 193.4 | 1.000 | 7126 -> 39 ms |

These validate that the tool's client numbers agree with each server's own timings. **They are not a ranking**: different models, quantizations, GPUs and context sizes. llama.cpp's warm/cold prompt was ~7.9K tokens, the others ~24K. Decode-rate estimates are biased 6-15% high on Basalt below 128 output tokens ([docs/METHODOLOGY.md](docs/METHODOLOGY.md)).

### Reproduce these numbers
```sh
cargo fmt --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked --release
```

## Known limitations
Full list: [docs/KNOWN-LIMITATIONS.md](docs/KNOWN-LIMITATIONS.md). Headlines:
- Windows x86-64 only has been run natively. Linux/macOS unverified.
- Live runtime numbers pre-date the SSE/worker optimisations and have not been re-run.
- Confidence intervals are descriptive (requests on one server are not independent).
- `python_exec` `trusted` mode runs generated code with no sandbox.
- Only the OpenAI-compatible streaming protocol exists; no per-engine adapters.
- Not independently audited. AI-assisted review only ([docs/REVIEWS.md](docs/REVIEWS.md)). History in this repo is fresh; earlier private development history is not published.

## Project docs
[CONTRIBUTING](CONTRIBUTING.md) · [ROADMAP](ROADMAP.md) · [SECURITY](SECURITY.md) · [CHANGELOG](CHANGELOG.md) · [THIRD_PARTY_NOTICES](THIRD_PARTY_NOTICES.md)

## License
MIT ([LICENSE](LICENSE)); dependency and attribution notes in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
