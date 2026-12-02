# Language audit and Rust migration (2026-11-28)

**Requirement (permanent):** InferenceBench is a Rust-first, native, minimal-overhead toolkit. First-party core functionality is Rust. Python is allowed only where genuinely required (executing Python solutions in the `python_exec` grader, PyTorch interaction) or to preserve original reference research scripts and their tests. Optional Python must fail gracefully. A Rust CLI that wraps Python scripts is a defect.

## Before the migration (audit at the start of this task)

First-party lines, excluding `target/`, `data/`, `_incoming/`, dependencies, and the Study session's research directories (`toolkits/`, `case-studies/`, ~1,700 Python lines, not part of the product):

| Language | Lines | Where |
|---|---|---|
| Rust | 1,731 | `src/` (runner, transport, workloads, graders, provenance, records, ingest, sanitize) |
| Python | 691 | collector (132), tensor fetch (51), pack patch/verify/rebuild (167), grader rescore (36), scratch-server launcher (60), mock server + verifiers (110), report/overhead/import scripts (~135) |
| JSON/MD | configs, docs | - |

Execution at benchmark time: the runner was Rust; it launched **`nvidia-smi`** as a subprocess for GPU telemetry/discovery, and **`python`** only for the optional `python_exec` grader. Everything else a user needed (collection, tensor download, pack tooling, scratch servers, reports, integration tests) was Python. Python runtime dependencies: standard library everywhere except the pack tool (numpy + Basalt's `q8_0.py`/`model_file.py`). "Can run without Python": the benchmark runner, import/ingest/validate/export; **not** collect, fetch, pack, scratch servers, reports, tests.

## After the migration (measured)

| Component | Now | Evidence |
|---|---|---|
| Orchestration, transport, SSE, graders, stats, provenance, records | Rust (unchanged) | 41 unit tests |
| GPU discovery + telemetry | **Rust, in-process NVML (`nvml-wrapper`)**, dedicated OS thread; no `nvidia-smi` | values equal `nvidia-smi` (VRAM, power, temp, driver, PCIe); missing driver -> `unavailable` |
| Portable collector | **Rust `collect`** | identical inventory sha256 set, exclusion counts and claim lines vs the Python reference on 311 files |
| Safetensors range fetch | **Rust `fetch`** (tokio/reqwest, bounded concurrency, retries) | 327/327 tensors (956.6 MiB), manifest identical to the Python-fetched one |
| Pack prove/verify/patch/rebuild-verify | **Rust `pack`** (`src/pack.rs`, Basalt (MIT) helpers ported, `half` for f16) | `prove` 337/337 in 3.9 s (Python 3.2 s); all 337 expected tensors sha256-identical; `rebuild-verify` of `Study-2-mini-p3` reproduces full-file sha256 `7df05dd6...` recorded by the original Python build (verified independently by the lead, 25.5 s); p4 variant (passes) also identical (subagent run) |
| Scratch servers | **Rust `ib-scratch`** (separate binary; recipes in a JSON config) | llama.cpp started/stopped with it; Windows handle-inheritance bug found and fixed |
| Mock server, e2e tests | **Rust `ib-mock`, `tests/e2e.rs`** | 8 end-to-end tests (streaming, token accounting, 401/unreachable/timeout, cancel+recovery, graders, ingest round trip incl. tamper) |
| Reports | **Rust `report`** | reproduces the Python validation table exactly |
| Self-benchmark | **Rust `ib-selfbench`** | see `SELFBENCH.md` |
| `python_exec` grader | Python, **optional** (`IB_PYTHON`, default `python`/`python3`) | missing Python -> check *skipped*, not failed (e2e test) |
| Python kept | `reference/python/` (tools, scripts, tests, parity comparators), ~750 lines | preserved with their tests; CI runs them as an optional, non-blocking job |

Subprocesses at benchmark time now: **none** (except the optional Python for `python_exec`). Elsewhere: `ib-scratch` (launches the inference server you configure; `taskkill`/`kill` to stop it), `ib-selfbench` (spawns the tools it measures). Python needed for the core product: **no**.

First-party Rust after: ~3,150 lines in `src/` (plus 380 lines of tests, excluding the Study session's 332-line `ib-hermes-import.rs`). Lines are long; treat these as indicative.

## Dependencies (kept lean)
tokio, reqwest (+rustls via the default `tls` feature), clap, serde/serde_json, sha2, sysinfo, nvml-wrapper, zip (deflate), regex, half. Evaluated and **not** added: `safetensors` crate (the header is 8 bytes + JSON; we never need tensor math over the network, ~30 lines suffice), `memmap2` (streaming 64 MiB reads/writes keep RSS flat and measured I/O-bound at 25 s per 19.7 GB, so mmap would add risk without a measured gain), `tracing` (the tool is a CLI that writes structured result files; `eprintln` is enough, revisit if a long-running service appears).

## Distribution
- Windows x86-64: built and tested here (`inferencebench.exe` 7.9 MB).
- Linux x86-64 and macOS ARM64: **`cargo check` passes for both targets from this Windows host with `--no-default-features`** (pure Rust, no C toolchain); the default build adds `ring` (TLS, C) which cannot be cross-checked here. Native builds + tests for all three are defined in `.github/workflows/ci.yml` (not run: nothing is pushed). Until that CI runs, Linux/macOS are **unverified at runtime** (NVML is loaded dynamically and degrades to `unavailable`; no GPU telemetry on macOS).
