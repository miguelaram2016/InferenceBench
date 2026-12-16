# Architecture and roadmap

## Principles
1. Controlled runs and historical imports share one record envelope (`schema/ib.record.v1.md`) but can never be confused: the validator rejects an import claiming to be controlled.
2. Missing means null/unavailable, never zero. Every metric names its source (client-measured vs server-reported), see `METHODOLOGY.md`.
3. The CLI never starts, stops or reconfigures inference servers. `ib-scratch` is a separate binary for isolated scratch ports.
4. **Rust-first is a permanent requirement.** All first-party core functionality is native Rust (runner, transport, telemetry, importers, collector, fetch, pack tooling, sanitizer, reports, test servers, scratch-server launcher). Python is allowed only where genuinely required (`python_exec` grader, PyTorch) or to preserve original reference scripts and their tests under `reference/python/`; it must be optional and fail gracefully. Do not add a Python script where Rust is feasible, and do not wrap scripts in a Rust CLI. Details and the migration audit: `LANGUAGE-AUDIT.md`.
5. Raw data stays private (`data/`, gitignored). Only `inferencebench export` output is meant to leave the machine.

## Layout
```
src/main.rs          CLI: run | import | ingest | collect | fetch | pack | report | validate | export | offload-summary
src/transport.rs     one streaming request (SSE, reasoning/tool-call/usage/timings parsing, cancel, timeout); client decode estimate
src/workloads.rs     chat | tasks | context_scale | agent workloads, summaries, distribution stats
src/grade.rs         versioned graders: exact, contains, number, json_keys, tool_call, python_exec (optional Python)
src/provenance.rs    system/runtime/model identity (sha256 cached), native probes/rows, telemetry thread;  src/gpu.rs  NVML discovery + sampling
src/records.rs       ib.record/1 import + validate;  src/ingest.rs  archive verification + import;  src/collect.rs  portable collector
src/fetch.rs         safetensors HTTP range download;  src/pack.rs  Basalt pack prove/verify/patch/rebuild-verify;  src/report.rs  run views
src/offload.rs       RAM/pagefile/SSD/VRAM summary of SSD-backed or expert-offloaded runs from sample CSVs (`offload-summary`); unit-tested; docs/OFFLOAD.md
src/sanitize.rs      allowlist projection + pattern redaction + leak scan (export)
src/bin/ib-mock.rs ib-scratch.rs ib-selfbench.rs   synthetic server, scratch-server launcher, benchmark of the benchmark
tests/e2e.rs         end-to-end tests (real binary vs ib-mock);  tests/pack_parity.rs  pack parity tests (real-data tests opt-in via IB_PACK_PARITY=1)
reference/python/    preserved Python reference implementations, their tests and comparators (optional; not needed to build, test or run the product)
examples/ docs/ schema/ data-seed/   configs, documentation, record schema, seed records
```

## Status matrix (implemented / tested / validated live / planned / experimental)

| Capability | State |
|---|---|
| Streaming runner: TTFT, first event/token, e2e, request tps, usage, cached tokens, reasoning chars/tokens, server timings, draft counters, timeouts, cancellation | **implemented, unit-tested, live-validated** (llama.cpp, Basalt, tqserve) |
| Workloads: chat, graded tasks (math, structured JSON, code execution, tool-call), context scaling with cold/warm/prefix-reuse and needle retrieval, concurrency, cancel+recovery, scripted agent loop | **implemented, live-validated**; agent loop is a scripted tool environment, not a real coding agent |
| Distribution statistics, error/truncation/completion rates | **implemented, tested**; CI is a normal approximation; no paired/significance tests yet |
| Hardware/OS/GPU/driver discovery, model file size+sha256, sanitized launch args, native probes | **implemented, live-validated**; CPU/RAM/OS via `sysinfo`, GPU via NVML (NVIDIA only; AMD/Apple planned) |
| GPU/RAM telemetry via in-process NVML on its own OS thread (util, VRAM, power, temp) | **implemented, live-validated**; no overhead measurable (SELFBENCH) |
| Native runtime metrics (Basalt `/metrics` rows) | **implemented, live-validated**; Prometheus (llama.cpp) not parsed |
| `ib.record/1` import/validate; historical raw JSONL (55 files) | **implemented, tested** |
| Collector (`collect`, Rust) + `ingest` (verify sha256, import, prose claims) | **implemented, tested**; parity with the Python reference on 311 real files; run on one machine only, not yet on other hosts (the single-file Python collector under `reference/python/tools/collect` is the fallback for machines without the binary) |
| Sanitized export with allowlist + pattern redaction + leak scan | **implemented, tested with synthetic secrets**; hostnames only caught if in the deny list or tailnet pattern; review output before publishing |
| Model tools: `fetch` (range download) and `pack` (prove/verify/patch/rebuild-verify) | **implemented in Rust, parity-tested against the Python references** (327/327 fetched manifests identical; 337/337 prove; rebuild-verify reproduced recorded sha256 values on private packs (not reproducible here)); guarded writes; experimental in scope (Basalt-specific, Inkling-2-Mini layout) |
| Runtime-specific adapters beyond OpenAI-compatible HTTP | **not needed so far**: native data is read through config (`probes`, `native`) |
| vLLM, SGLang, remote endpoints | **planned** (protocol-compatible, never run) |
| Statistical comparison across runs, HTML report | **planned** |
| End-to-end real-agent productivity (Hermes harness) | **experimental**: `toolkits/hermes-suite` and `inferencebench hermes import|verify` are in the tree; only exercised on private data |
| Prometheus parser, AMD/Apple telemetry | **planned** |
| Linux x86-64 and macOS ARM64 | **cargo check passes (no-TLS build) from the Windows host; native build+test only in CI, not run yet** |
| Self-benchmark (`ib-selfbench`) | **implemented, measured on Windows** (`SELFBENCH.md`) |

## Roadmap
See `docs/ROADMAP.md` and the open GitHub issues.
