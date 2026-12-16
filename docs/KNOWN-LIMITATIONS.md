# InferenceBench v0.2.0: scope, limitations, audit reconciliation

## Supported scope (v0.2.0, Windows x86-64 only)
- `run` against an OpenAI-compatible streaming endpoint (chat, tasks with graders, context_scale, tool calls, agent episodes); `validate`, `report`, `decode-bias`, `inventory`, `ingest`, `collect`, `import-batch`, `scan`, `snapshot`, `ib-scratch`, `ib-mock`, `ib-selfbench`.
- `python_exec` grading: **disabled by default**. `container` mode needs Docker and a local image; `trusted` mode is unrestricted execution, not a sandbox.

## Experimental / unsupported (off by default)
- `fetch` and `pack` (selective range download, model patching): refuse to run unless `IB_EXPERIMENTAL=1`. Known unfixed: whole-response buffering, no range/size bound, a same-length existing file is trusted and hashed as if upstream. Do not use on untrusted servers or for verification claims.

## Not validated (do not assume)
- **Deferred technical debt: matched Hermes-suite runs for new candidates**: the `hermes-short` harness needs an isolated Hermes home; copying an existing home does not carry a working dependency environment (the package manager refuses to repair a recorded lock), so a matched run against a new model is blocked until a home can be generated from a clean install. Direct-API and single-task Hermes evidence must be labelled as such and never pooled with matched-suite results. Tracked technical debt.
- **Linux and macOS**: never built or run natively; only Windows-hosted `cargo check` for no-TLS and native-TLS. CI (Ubuntu, macOS arm64) passes the automated suite as of 2026-12-02; no live-runtime validation.
- **Post-optimization live runtime performance**: Basalt and tqserve were not re-run after the SSE changes; llama.cpp was run once co-resident (decode-bias only).
- Worker-count effect on latency, telemetry overhead bound, the 76 -> 121 ns/event framing change (not profiled), single-stream max-rate +4%.
- Container isolation on rootless Docker, Linux, macOS; CPU/pids limits are unexercised.
- Estimator limits: `client_decode_tps` is an estimate; Basalt is 6-15% high below 128 tokens, unmeasured above 255 (`docs/METHODOLOGY.md`). Student-t intervals treat requests as independent, which they are not (same server state): treat intervals as descriptive, compare runs, not requests.
- Historical imports are `unverified`; inventory hashes detect accidental change, not forgery.

## Codex audit (snapshot 6f0c1ab) reconciled against v0.2.0
| # | finding | status | evidence |
|---|---|---|---|
| 1 | scan can succeed without scanning; whole-file synthetic exemption | **Fixed.** `scan --strict` skips nothing, fails on unreadable and non-UTF-8 files; `snapshot` runs strict; exemptions never cover a denied word or bearer token; default mode reports what it skipped. Residual: a clean scan is data minimisation, not proof of absence of secrets; the scan has no general secret-format detectors (collector has) | e2e `scan_fails_closed` |
| 2 | unbounded streams / ranges | **Partly fixed.** SSE data-lines total capped at 64 MiB; HTTP error body read capped at 4 KiB; ingest entry cap 1 GiB -> 256 MiB. **Restricted:** fetch/pack experimental. **Deferred:** total output/tool-argument cap, quadratic rescan of one huge fragmented line (bounded by the 64 MiB line cap), archive total/claims count | `sse::many_data_lines_without_a_terminator_are_bounded`; `fetch_and_pack_are_off_unless_experimental` |
| 3 | grading changes the measured workload | **Already fixed after the audited snapshot** (`2fa0598`): grading runs after the measured window closes; wall time and throughput exclude it. Residual: the concurrency permit is released by `send` (grading no longer happens there). Agent episodes grade after the episode | e2e `grading_runs_after_the_measured_window` (6 s of grading, wall < 2 s) |
| 4a | image tag retag race | **Fixed.** The verified image **ID** is what `docker run` receives | real-Docker sandbox tests 22/22 |
| 4b | fetched artifact identity | **Restricted** (experimental, above) | -- |
| 5 | EOF after finish_reason accepted; first-delta multi-token | **Deferred.** Documented as estimator limit; strict-completion option is future work | ROADMAP |
| 6 | statistical independence | **Documented** above; run-level comparison is future work | METHODOLOGY |
| 7 | marker readable by generated code; 4 KiB tail; 10-min sweeper | **Documented, accepted:** the marker is an accidental-early-exit guard, not tamper-proofing (trusted/container code is hostile only to a limited degree); a lost marker fails closed (false FAIL, never false PASS); sweeper age > default timeouts |
