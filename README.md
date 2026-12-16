# InferenceBench

**Measure how your LLM inference server actually performs.**

[![CI](https://github.com/miguelaram2016/InferenceBench/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/miguelaram2016/InferenceBench/actions/workflows/ci.yml) ![License: MIT](https://img.shields.io/badge/license-MIT-blue) ![Status: alpha](https://img.shields.io/badge/status-alpha-orange) ![Hand-validated: Windows x86-64](https://img.shields.io/badge/hand--validated-Windows%20x86--64-informational)

The CI badge reflects the whole workflow across Windows, Linux and macOS with no failures hidden or marked optional; if it is red, something is actually broken. Per-platform detail is in [Compatibility](#compatibility-and-platform-status).

InferenceBench is an open-source, Rust-native command-line toolkit for measuring the speed, responsiveness and task performance of large language model (LLM) inference servers. It sends repeatable workloads to OpenAI-compatible streaming endpoints and saves structured results together with the model, runtime and hardware details needed to interpret them.

[Download the alpha](https://github.com/miguelaram2016/InferenceBench/releases/tag/v0.2.0-alpha) · [Quick start](#quick-start) · [Methodology](docs/METHODOLOGY.md) · [Contribute](#contributing)

> **Early alpha — v0.2.0-alpha, MIT licensed.** Windows x86-64 is the only platform validated by hand (prebuilt binary, live runtime tests). Linux and macOS build and pass the automated tests in CI but have no live runtime validation. Three inference runtimes have undergone live protocol testing on earlier builds. See [compatibility](#compatibility-and-platform-status) before relying on results.



## Why InferenceBench?

A single tokens-per-second number rarely tells the whole story. A model can generate quickly but take seconds to start answering; a warm prompt cache can make a result look much faster than a cold run; and different workloads, reasoning modes or sampling settings can make results misleading.

Use InferenceBench to:

- Evaluate changes to model, quantization, runtime or hardware under controlled workloads.
- Measure responsiveness, generation speed, concurrency and the effect of context length and prompt caching.
- Run repeatable graded tasks and scripted tool-use episodes alongside performance tests.
- Save, inspect and share structured benchmark records with provenance and explicit measurement caveats.

It is a benchmark **client**, not an inference engine, model downloader or server manager for the normal benchmark workflow. Run it against an isolated endpoint you control. The core runner does not install or reconfigure your inference server.

## How it works

```mermaid
flowchart LR
    A[Benchmark configuration] --> B[InferenceBench runner]
    B <-->|Streaming HTTP| C[LLM server or mock]
    B --> D[Metrics and provenance]
    D --> E[JSONL records and summaries]
    E --> F[Validate and report]
    E --> G[Sanitized export]
```

| Metric | What it tells you |
|---|---|
| Time to first token / visible content | How quickly generation begins and the answer appears |
| Decode rate and request throughput | Generation speed and output rate over the whole request |
| Aggregate throughput and latency percentiles | How the server behaves under concurrent load |
| Context and cache reuse | How prompt size and cache state affect responsiveness |
| Graded tasks | Whether selected model outputs satisfy explicit checks |
| GPU/RAM telemetry | Resource usage on the client host; NVIDIA GPU telemetry where available |

Metrics are labeled by source. Client estimates and server-reported timings are kept distinct; unavailable measurements stay unavailable rather than becoming zero. Reports warn about differences in selected comparability fields. Automated paired statistical comparisons are not yet implemented. See the [measurement methodology](docs/METHODOLOGY.md).

## Quick start

Try the complete benchmark pipeline with a synthetic server — no model, API key or GPU required. The commands below target the currently validated platform, Windows x86-64, using PowerShell.

### 1. Get InferenceBench

**Option A — prebuilt Windows release**

Download and extract the Windows ZIP from the [v0.2.0-alpha release](https://github.com/miguelaram2016/InferenceBench/releases/tag/v0.2.0-alpha). Compare the following checksum with the accompanying `SHA256SUMS.txt` before running the executables:

```powershell
Get-FileHash .\inferencebench-0.2.0-alpha-windows-x86_64.zip -Algorithm SHA256
```

The executables are unsigned. Use the extracted executable paths in place of `.\target\release\` in the steps below. Obtain the [quick-start configuration](examples/quickstart-mock.json) from this repository and save it as `examples/quickstart-mock.json` relative to your working directory (create the folder if needed).

**Option B — build from source**

Install [Rust stable](https://rustup.rs/) and Git. The default TLS build also requires the platform's C build toolchain.

```powershell
git clone https://github.com/miguelaram2016/InferenceBench.git
cd InferenceBench
cargo build --locked --release --bins
```

The core build and mock demo do not require Python. For HTTP-only testing, a no-TLS build is available with `cargo build --locked --release --bins --no-default-features`.

### 2. Start the synthetic server

In terminal 1, from the repository or extracted working directory:

```powershell
.\target\release\ib-mock.exe --port 18765 --tokens 128 --interval-us 2000
```

Wait for `LISTENING 18765`. Keep this terminal open. If the port is occupied, change both the port argument and the endpoint in the example configuration.

### 3. Run, validate and report

In terminal 2, from the same directory:

```powershell
.\target\release\inferencebench.exe run --config examples/quickstart-mock.json --out demo-run
.\target\release\inferencebench.exe validate demo-run/records.jsonl
.\target\release\inferencebench.exe report demo-run
```

`run` also prints one long JSON summary line; the files above are the durable output. Use a new output directory for each run. When finished, stop the mock server in terminal 1 with Ctrl+C.

#### Real terminal output

Captured 2026-12-02 from a clean clone at commit `a0d6434` (Windows 11), running exactly the commands above through a script that records each command's real stdout. The `>` prompt and `[exit N]` lines were added by that script; the program output is unedited apart from the truncation below. One very long JSON summary line printed by `run` is truncated. Timings are from a synthetic server and are not model performance. A sanitized copy of such a run is in [datasets/mock-pipeline-2026-12-02](datasets/mock-pipeline-2026-12-02/README.md).

```text
> .\target\release\ib-mock.exe --port 18765 --tokens 128 --interval-us 2000
LISTENING 18765
> .\target\release\inferencebench.exe run --config examples/quickstart-mock.json --out demo-run
chat: {"aggregate_output_tokens_per_second":1163.2147643760254,"cache":{"cached_prompt_tokens":0,"observations":32,"prompt_toke ... [long JSON summary line truncated]
[exit 0]
> .\target\release\inferencebench.exe validate demo-run/records.jsonl
all records valid
[exit 0]
> .\target\release\inferencebench.exe report demo-run
== demo-run
chat             ok 32/32 canc 0 trunc 0.0 chk 0/0 skip 0 ttft_p50 0.4 first_tok_p50 0.4 cdec 291.8(n=32) sdec 291.8 spre 1000.0 reqtps 291.4 pcf null
{   "error": null,   "finished_epoch_ms": 1796247408579,   "status": "complete" }
[exit 0]
```

The alpha release's recorded synthetic smoke test completed **32/32 measured requests**, with no cancellations or truncations, and its records passed validation. The example above exercises the same pipeline; it is not a real-model performance test. Timing values vary by machine.

| Output | Contents |
|---|---|
| `records.jsonl` | Standardized benchmark records |
| `manifest.json`, `status.json`, `windows.json`, `code_exec.json` | Run bookkeeping (manifest, completion status, measured window, grader status) |
| `requests.jsonl` | Individual request measurements |
| `summary.json` | Workload summaries and metric sources |
| `provenance.json` | Recorded environment and configuration details |

The `report` command displays workload success counts, latency and throughput in the terminal.

### 4. Benchmark a real inference server

Start your own isolated OpenAI-compatible streaming server. Copy an appropriate config from [examples/](examples/), set the endpoint and model, and declare the reasoning mode. Supply authentication through the configured environment variable (typically `IB_API_KEY`); do not save secrets in configuration files.

Run the same `run`, `validate` and `report` commands with your config and a fresh output directory. See [runtime compatibility and reproduction instructions](docs/COMPATIBILITY.md) for engine-specific setup and [architecture](docs/ARCHITECTURE.md) for available workloads and CLI tools.

## Compatibility and platform status

| Inference engine | Validation |
|---|---|
| Synthetic `ib-mock` | Automated tests and Windows smoke run |
| llama.cpp (`llama-server`) | Live protocol tested on one Windows machine |
| Basalt | Live protocol tested on one Windows machine |
| tqserve | Live protocol tested on one Windows machine |
| vLLM / SGLang | Not validated; contributions welcome |
| Hosted OpenAI-compatible APIs | Not validated; contributions welcome |

Live tests were performed on November 28, 2026, before subsequent optimizations; they do not establish final-release performance or universal compatibility. There are no separate per-engine adapters.

| Platform | Alpha release status |
|---|---|
| Windows x86-64 | Native tests passed; prebuilt release available |
| Linux | CI builds and passes the full test suite (Ubuntu, 2026-12-02, [run](https://github.com/miguelaram2016/InferenceBench/actions/runs/46992618276)); no live runtime validation; no prebuilt binary ([#1](https://github.com/miguelaram2016/InferenceBench/issues/1)) |
| macOS (arm64) | CI builds and passes the full test suite (same run); NVML telemetry unavailable by design; no live runtime validation; no prebuilt binary ([#2](https://github.com/miguelaram2016/InferenceBench/issues/2)) |

See [GitHub Actions](https://github.com/miguelaram2016/InferenceBench/actions) for current CI status.

## Validation evidence

The alpha release reports:

- 112 unit, 16 end-to-end and 8 pack-parity tests passing on Windows (136 total).
- Rust formatting and Clippy checks passing.
- A 32-request synthetic benchmark with valid records.

Earlier live tests compared InferenceBench's decode estimate with the server's own reported rate. These are maintainer-reported observations, not independently reproducible results:

| Runtime | Client estimate (tok/s) | Server reported (tok/s) |
|---|---:|---:|
| llama.cpp | 67.5 | 66.9 |
| Basalt | 332.4 | 328.8 |
| tqserve | 193.4 | 193.4 |

Each row represents six requests on a different model/runtime/hardware combination. **Do not use these rows as a speed ranking.** Raw records are not public, the runs predate the final alpha optimizations, and short-output decode estimates have known bias. Full hardware, model, context and measurement details are in [COMPATIBILITY.md](docs/COMPATIBILITY.md) and [METHODOLOGY.md](docs/METHODOLOGY.md).

To run automated checks yourself:

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --release
```

These commands reproduce the software checks, not the historical live benchmark numbers.

## Dataset: consolidated benchmark ledger

[`datasets/ledger-consolidated-2026-12-06`](datasets/ledger-consolidated-2026-12-06/README.md) is a sanitized export of 513 evidence-classed benchmark entries (2026-11-18 to 2026-12-06) from one workstation, in the `ib.ledger/1` format ([spec](docs/LEDGER.md)).

- **Maintainer-reported, not independently reproduced.** Raw artifacts stay private; only SHA-256 digests are published.
- **Evidence classes:** measured 395, experimental 108, invalidated 8 (do not use) and inherited 2 (citation, not a measurement). Four third-party `external` entries were removed because they could not be tied to a public citation.
- **Matching `methodology_id` is not enough to compare two entries:** hardware, engine build, context allocation, quantization and workload must also match. Controlled A/B comparisons are allowed when exactly one named variable differs. The dataset README lists the rules.
- **The `ledger` CLI is not in v0.2.0-alpha.** The data is plain JSONL; a public implementation is a [roadmap](ROADMAP.md) candidate.
- **Licensing:** software MIT; the dataset's original measurements are [CC BY 4.0](datasets/ledger-consolidated-2026-12-06/LICENSE-CC-BY-4.0.txt); model licenses not audited.

## Scope and limitations

- The `compare` command, paired statistical analysis and HTML reports are planned.
- NVIDIA GPU telemetry has been validated on Windows only; AMD and Apple telemetry are not implemented.
- Confidence intervals are descriptive; requests from the same server are not independent trials.
- The optional `python_exec` grader is disabled by default; its trusted mode executes code without isolation. Only use trusted code in that mode.
- `fetch` and `pack` are experimental, gated features; not part of the supported benchmark workflow.
- The Hermes-specific agentic suite is experimental and was tested on private data only. The core scripted workloads are separate from real-agent productivity benchmarks.
- The project has not been independently audited; export and scanning reduce disclosure risk but are not a guarantee. Manually review exported records before sharing.

See [known limitations](docs/KNOWN-LIMITATIONS.md) and [security policy](SECURITY.md).

## Contributing

InferenceBench is intentionally public at an early stage. Testing on hardware and runtimes the maintainer cannot cover is particularly valuable.

- [Validate Linux](https://github.com/miguelaram2016/InferenceBench/issues/1) or [macOS](https://github.com/miguelaram2016/InferenceBench/issues/2).
- Help validate [vLLM](https://github.com/miguelaram2016/InferenceBench/issues/3), [SGLang](https://github.com/miguelaram2016/InferenceBench/issues/4) or [hosted endpoints](https://github.com/miguelaram2016/InferenceBench/issues/5).
- Browse [good first issues](https://github.com/miguelaram2016/InferenceBench/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22) or start a [discussion](https://github.com/miguelaram2016/InferenceBench/discussions).

Feedback about measurement accuracy, reproducibility and documentation is as welcome as code. Read [CONTRIBUTING.md](CONTRIBUTING.md) and the [Code of Conduct](CODE_OF_CONDUCT.md) before submitting results or a pull request.

## Documentation

| Document | Purpose |
|---|---|
| [Architecture](docs/ARCHITECTURE.md) | Components, binaries and capability status |
| [Methodology](docs/METHODOLOGY.md) | Definitions, metric sources and estimator caveats |
| [Offloaded models](docs/OFFLOAD.md) | Benchmarking SSD-backed or expert-offloaded models; the `offload-summary` command |
| [Compatibility](docs/COMPATIBILITY.md) | Runtime validation and reproduction commands |
| [Record schema](schema/ib.record.v1.md) | Structured benchmark record format |
| [Known limitations](docs/KNOWN-LIMITATIONS.md) | Experimental features, risks and review findings |
| [Roadmap](ROADMAP.md) | Planned improvements |
| [Changelog](CHANGELOG.md) | Release changes |
| [Security](SECURITY.md) | Security policy |
| [Code of conduct](CODE_OF_CONDUCT.md) | Community expectations |
| [Sample dataset](datasets/mock-pipeline-2026-12-02/README.md) | Sanitized synthetic-server run with config and hardware metadata |
| [Consolidated ledger dataset](datasets/ledger-consolidated-2026-12-06/README.md) | 513 maintainer-reported, evidence-classed entries; provenance, comparability and license notes |
| [Ledger format](docs/LEDGER.md) | `ib.ledger/1` specification (CLI not in the public release) |

## License

[MIT](LICENSE) for the software; the dataset in `datasets/ledger-consolidated-2026-12-06/` is [CC BY 4.0](datasets/ledger-consolidated-2026-12-06/LICENSE-CC-BY-4.0.txt). See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for dependency and attribution details.
