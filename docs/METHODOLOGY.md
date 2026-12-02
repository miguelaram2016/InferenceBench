# Measurement methodology

Every metric is labelled by where it comes from. `summary.json` carries `metric_sources` listing which is which.

| Metric | Source | Definition | Caveat |
|---|---|---|---|
| `first_event_ms` | client | dispatch -> first SSE `data:` event of any kind (even an empty role delta) | says the connection works, not that a token exists |
| `first_token_ms` | client | dispatch -> first delta that carries reasoning, content or a tool-call fragment | the real "first generated token" |
| `ttft_ms` | client | dispatch -> first non-empty **visible content** delta | on a reasoning model this includes the whole thinking phase (Basalt, medium effort: first token ~19 ms, TTFT ~350 ms) |
| `request_tps` | client + server usage | server `completion_tokens` / whole request wall time | includes queueing, prefill and any reasoning tokens; the user-visible rate |
| `aggregate_output_tokens_per_second` | client + server usage | summed completion tokens / workload wall time | includes ramp-up, drain and concurrency; not a per-stream rate |
| `client_decode_tps` | client | (`completion_tokens` - 1) / (first -> last streamed token) | **approximation**; only reported when `completion_tokens >= min_decode_tokens` (default 128, configurable), never for tool-call streams |
| `server_decode_tps` | server | the runtime's own `timings.predicted_per_second` | what the runtime says; not independently verified |
| `server_prefill_tps` | server | `timings.prompt_per_second` | meaningless on prompt-cache hits (a fully cached prompt reported >200k tok/s); read it from cold rows (`cached_prompt_tokens` = 0) only |
| `draft_n` / `draft_accepted` | server | speculative drafts proposed/accepted per request (llama.cpp-style `timings`) | present only if the server reports them |
| `native.draft_acceptance_rate` | server | sum(`drafts_accepted`)/sum(`drafts_offered`) over the runtime's per-request metrics rows in the workload window | runtime keeps a short history (`rows` vs `workload_requests`, `complete`); may include one adjacent request |
| `reasoning_tokens` | server | `usage.completion_tokens_details.reasoning_tokens` | absent on all three runtimes tested; use `reasoning_chars` (client count of reasoning text) as a relative signal only. Final-answer tokens = completion - reasoning only when the server reports the latter |
| GPU/RAM telemetry | client host | NVML (in-process) + OS memory every `gpu_sample_ms`, on a dedicated OS thread | meaningful only when the client runs on the server host; per-GPU maximum per sample; N/A -> null |

## Why `min_decode_tokens` is 128 (measured, `inferencebench decode-bias`)

`inferencebench decode-bias <run dirs>` recomputes, from recorded requests only (no inference), the ratio of the client's decode estimate `(tokens-1)/(first -> last streamed token)` to the server's own reported decode rate, binned by output length. Successful, non-tool-call requests with both numbers only. Medians shown; n per bin in parentheses.

| output tokens | Basalt 0.5.6 (speculative) | tqserve | llama.cpp (3060 Ti, no speculation) |
|---|---|---|---|
| 2-15 | n/a | 1.001 (9), max 1.50 | 1.19 (13), max 1.69 (older run) |
| 16-31 | n/a | 1.000 (3), max 1.52 | **1.000** (7) |
| 32-63 | **1.10-1.15** (15-18), max 1.26 | n/a | **1.000** (7) |
| 64-95 | 1.09-1.10 (**n=2**) | n/a | **1.000** (7) |
| 96-127 | 1.06 (**n=1**) | n/a | **1.000** (7) |
| 128-255 | **1.011** (14) | **1.000** (14) | 1.000 (14); 1.008 older run (14) |
| 256+ | **not measured** | **not measured** | 1.000 (21) |

Reading it correctly:
- The estimator divides by a window that starts after the first token and ends at the last chunk. llama.cpp's own `predicted_per_second` uses the same (n-1) definition (its `predicted_per_token_ms` = `predicted_ms/(n-1)`), so on a runtime without bursts the two agree to <0.01 ms: that **validates the client timestamps**, but the ratio is then partly definitional, not independent proof.
- The inflation appears on runtimes that deliver tokens in bursts or define their rate differently (Basalt with speculative decoding: +13-15% at 32-63 tokens, +6-9% at 64-127, +1.1% at 128-255). It is a runtime property, not a client bug.
- **Validated:** 128 is where Basalt and tqserve are within ~1%. Between 64 and 127 Basalt data is 3 requests: the bias is real (6-9%) but the shape there is **not characterised**. Above 255 Basalt and tqserve are **unmeasured**; only llama.cpp is (1.000). The default stays 128; lower it per runtime only after a sweep with the config in the exclusive-hardware queue (item "decode-bias sweep on Basalt/tqserve").
- Reproduce on llama.cpp: a `suite: decode-bias-sweep/1` config with `ignore_eos`, `max_tokens` 24-1024 and `min_decode_tokens: 2`, then `decode-bias`.

## Reasoning mode is part of the comparability key

Every controlled record carries `comparability.key` = runtime, runtime_version, model, quantization, context_window, suite, `reasoning_mode`, `reasoning_observed`, and the sampling parameters that change output (temperature, top_p, seed, reasoning_effort). `reasoning_mode` comes from the config (`"off"`, `"on"`, `"effort:<level>"`) or is derived from `sampling.reasoning_effort`; otherwise it is `"unknown"` with a caveat. It is cross-checked against the stream: `reasoning_observed` is true if any request produced reasoning text or reasoning tokens. A declared `off` with observed reasoning (or declared on without any) adds a caveat to the record. `inferencebench report a b ...` prints a WARNING when the runs differ in any key field, and a second one when only the reasoning mode differs: TTFT, decode and answer throughput are not comparable between thinking and non-thinking runs. Records written before this field exist have no key; the report says so instead of assuming equality. Importing historical data does not add a key (it stays `unverified`).

## Grading is outside the measured window

Checks (`python_exec`, tool-call equality, etc.) are attached to each request row and run **after** the workload's measured window closes (`workloads::grade_deferred`). Their cost can neither stall other in-flight streams nor appear in `wall_seconds`/`aggregate_output_tokens_per_second`. For multi-turn agent episodes the final answer is graded after the episode window for the same reason. Regression: a grader that sleeps 3 s x 2 leaves `wall_seconds` under 2 s.

## `context_scale` repeats

`repeats` (default 1, max 100) repeats every (level, cold/warm/prefix_reuse) cell. Each repeat uses its own nonce, so a repeat's cold request cannot be served from the previous repeat's cache. Rows carry `meta.repeat`; per-cell summaries pool the repeats, so n and the Student-t interval reflect them. The characters-per-token calibration is clamped to 1-8 so a server with nonsense usage accounting cannot make prompts grow without bound (found by the new test: the mock reports 10 prompt tokens for everything, and the unclamped calibration blew prompts up exponentially).

## Clocks and time
Elapsed times use `std::time::Instant` (monotonic). Wall-clock epoch milliseconds are used only to align telemetry samples with workload windows.

## Telemetry overhead (measured)
`reference/python/scripts/telemetry_overhead.py` (Python reference; the Rust equivalent is in `ib-selfbench`, see `SELFBENCH.md`): 3 alternating pairs of 8-request chat runs on Basalt, with and without 500 ms telemetry. Client decode 332.9 vs 333.4 tok/s; request tok/s 324.6 vs 324.9; e2e p50 615.2 vs 614.9 ms. The difference is inside the run-to-run spread (about +-1 tok/s): no measurable overhead on this setup. (Raw: `data/runs/telemetry-overhead-basalt/overhead.json`, private.)

## Cache measurement
`context_scale` sends one haystack as the SYSTEM message and the question as the user message: `cold` (first sight), `warm` (byte-identical repeat), `prefix_reuse` (same system prefix, different question). Cached tokens come from `usage.prompt_tokens_details.cached_tokens`; where a server does not report it (tqserve) cache reuse is `unavailable` and only visible in TTFT. Observed: llama.cpp and Basalt reuse a shared prefix; tqserve reused the identical prompt (TTFT 7126 -> 39 ms at ~24K tokens) but not a shared prefix with a changed question (TTFT ~ cold).

## Retrieval/answer token caps
`context_scale` refuses `max_tokens < 1024`. Reproduced live: with a 32-token cap Basalt spent the whole budget reasoning and never produced the answer (finish=length, check failed); at 2048 all checks passed.

## Comparability
Controlled runs are comparable only when model artifact hash, runtime build, launch arguments, context size, sampling and hardware match (all recorded in `provenance.json`). Greedy repeats are not independent trials; use `seed`/temperature and several trials before believing a small gap.
