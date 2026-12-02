# Roadmap (research infrastructure first)

Priorities set by the maintainer: Qwen reasoning efficiency, long-running agentic workloads, cross-runtime benchmarking. Each item states what must exist to run the experiment reproducibly; status is honest (done / next / later).

## A. Cross-runtime benchmarking
- done: one runner against llama.cpp, Basalt, tqserve with identical workloads, provenance, native metrics, telemetry (COMPATIBILITY.md).
- next: **paired comparison module**: same workload config run per runtime, joined by task id and trial, with bootstrap CIs on differences; refuses to compare when model hash / context / sampling differ unless forced and labelled. Output: `inferencebench compare`.
- next: **suite files** (JSON, versioned, hashed) instead of per-runtime configs; `matrix` runner that takes runtimes x suites and writes one run dir per cell with a manifest.
- later: Prometheus parser (llama.cpp), vLLM/SGLang validation, AMD/Apple telemetry, Linux/macOS runtime validation.

## B. Qwen reasoning efficiency
- done: reasoning chars captured, `reasoning_tokens` when the server reports it, token-cap guard, graders including corrected numeric grader, accuracy vs truncation separated (EVALUATION-CONCEPTS.md).
- next: **budget sweeps**: same task set at several `max_tokens` and `reasoning_effort` levels, reporting accuracy-among-finished, truncation rate, tokens-per-correct and wall-per-correct together (never one alone). Needs seeded sampled trials (n >= 5 per item) so greedy repeats are not counted as trials.
- next: **dataset adapters** for GSM8K/MATH/AIME/HumanEval slices as files the user supplies (no downloads inside the runner); code tasks run through the restricted `python_exec` sandbox.
- later: reasoning-token accounting per runtime when the field is absent (tokenizer-based estimate, clearly labelled).

## C. Long-running agentic workloads
- done: scripted tool loop workload; Hermes short suite (`hermes-short` 1.0.0, 96 imported trials, aggregates reproduced); native importer and verifier.
- next: **`hermes-long`** per AGENTIC-LONG-SPEC.md (multi-hour, checkpointed, resumable, cache-pressure aware), recording per-turn latency, context growth, compaction events, cache hit rate over time.
- next: the harness must be portable (no hard-coded Windows paths) so it runs on machine B and the Mac; selftest in CI.
- later: Rust-native harness replacing the Python one if the Python dependency (pytest for fixtures) proves limiting.

## D. Engine quality (always on)
- done: telemetry off the request path, NVML in-process, self-benchmark.
- next: typed SSE parsing to cut the 2x CPU cost measured vs a minimal Python client (profile first); controlled re-measurement with no background load.
- next: publication gate (see SECURITY.md) and a clean `scan`.
- next: native CI runs on Windows, Linux, macOS ARM64; TLS cross-build story.

## Review backlog (from docs/REVIEWS.md; not yet done)
cancel deadline should cover time-to-headers; SSE lone-CR/BOM/non-UTF8 tolerance; report failed-request latency next to percentiles; document warmup concurrency; make reasoning mode a comparability key; per-cell repeats for context_scale; record container image digest; collector: re-hash at archive time, detect more secret formats and markdown transcripts, drop absolute paths from excluded.json; grade after the measured window; kill process trees on trusted-mode timeout.

## Frozen at v0.2.0 (deferred, not dropped)
Strict-completion mode and first-delta token accounting; total output/tool-argument/archive caps and a scan cursor for huge lines; hardened fetch (206/Content-Range validation, streamed bounded download, trusted digests, atomic temp files) before un-gating it; run-level statistics; protected-channel grader harness; Linux/macOS native CI; workers x concurrency grid, telemetry A/B, SSE framing profile, single-stream +4%; Basalt/tqserve decode-bias sweep; post-optimisation live re-validation; second-host and Mac historical data; dashboard.
