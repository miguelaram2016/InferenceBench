# Independent reviews (2026-11-28): findings and disposition

Two read-only reviews of the sanitized snapshot were run with Claude Code (cloud-backed, not the local model). **No Codex review has been run**: the Codex CLI is not installed on the host, and a self-contained handoff for the maintainer to submit through the desktop app is in `docs/CODEX-REVIEW-HANDOFF.md`. Every finding was checked against the code before action. Original review texts are kept privately under `data/reviews/`.

## Resolved (with regression tests)
| finding | action | test |
|---|---|---|
| null/empty `tool_calls` fakes first/last-token timestamps (pre-existing) | `chunk::generated` ignores empty tool_calls | `chunk::empty_or_null_tool_calls_are_not_generated_output` |
| timestamps taken after parsing per event | one arrival `Instant` per received chunk | covered by e2e decode-accuracy tests |
| agent-path grading blocks the single worker | `grade_off_worker` in both paths | build-time (single call site) |
| panicked/cancelled task silently dropped | recorded as a failed row | build-time |
| CI uses z=1.96 at tiny n | Student-t, field renamed `ci95_halfwidth` | `stats::ci_uses_student_t_for_small_n` |
| unbounded tool index / SSE buffer | caps 256 / 64 MiB | `sse::unbounded_line_is_refused` |
| RAM-used subtraction can wrap; `context_scale` reports concurrency it ignores | saturating; reports 1 | build-time |
| python_exec passes on `exit(0)` | random completion marker required | `sandbox::early_exit_cannot_pass_the_tests` |
| sweeper kills sibling containers | only non-running or >10 min old (`ib-exec-ts`) | real-Docker sweeper test |
| docker exit 125-127 counted as model failure; timeout budget; pipe deadlock; predictable scratch dir | skipped; +30 s start-up slack; drained pipes; exclusive random dir | `chatty_stderr_does_not_deadlock`, `scratch_dirs_are_unique_and_exclusive` |
| **cancellation before response headers** | absolute cancel deadline wraps `send()`; explicit deadline check each read | e2e `cancel_fires_before_response_headers_arrive` |
| **SSE edge cases**: lone CR, split CRLF, BOM, `data` without colon, invalid UTF-8, empty events, multibyte split, interrupted stream | rewrite of the framer; invalid UTF-8 damages one event, not the request | 8 new `sse::tests` incl. byte-at-a-time delivery |
| **survivor-biased latency** | summaries now carry `latency_scope`, `failures{count,timeouts,e2e_ms}`, `censored_observations`, `e2e_ms_all_attempts`; timeouts are marked right-censored | e2e `timeouts_are_reported_as_censored_not_hidden` |
| **ingest zip-slip**, entry size cap | `safe_name`, 1 GiB cap | `ingest::archive_names_cannot_escape` |
| claims not hash-verified | labelled `claims_source: archive claims/ entry; not covered by the inventory hashes`; docs corrected | doc + record field |
| **collector**: junction/symlink following, scan-vs-archive TOCTOU, weak secret/transcript detection, absolute paths in excluded.json, unsafe label, over-excluding `tokens-...` names | reparse points and symlinks recorded and never followed (verified with a real Windows junction); content check re-run on archived bytes; hf_/github_pat_/glpat-/AIza/JWT detectors and transcript detector; paths relative; label sanitized; precise token filter | 4 new `collect` tests + manual junction check; unix symlink test (not run here, Windows host) |
| **container image digest** | optional `image_digest` pin verified against the local image ID (mismatch or unreadable => skipped, fail closed); image id recorded in `code_exec.json` for every run | `pin_tests` (offline) + real-Docker pin round trip |
| path scrub stops at first space; host_id unsalted; free text exported by allowlist | profile names with spaces redacted; per-export salt; `got`/`check_detail`/`claims` dropped unless `--keep-text` | sanitize tests |
| fetch trusts remote header; pack `guard_dst` follows dangling symlinks | header bound, offset validation, safe tensor names, dedup; `create_new` + `symlink_metadata` | build-time |

## Resolved in the follow-up round (2026-11-28, after the Codex handoff)
| finding | action | test / evidence |
|---|---|---|
| `min_decode_tokens` unvalidated | new `decode-bias` command; measured on Basalt, tqserve, llama.cpp; default 128 confirmed for Basalt/tqserve; gaps (64-127, 256+) documented, sweep queued | `tools::decode_bias_bins_by_length_and_skips_tool_calls`; METHODOLOGY table |
| reasoning mode not in the comparability key | `comparability.key` with declared + observed reasoning mode; report warns on differing keys | e2e `reasoning_mode_is_part_of_the_comparability_key`, `report::differing_reasoning_mode_is_reported` |
| `context_scale` single observations | `repeats` with a fresh nonce per repeat; calibration clamped (found a runaway-prompt bug) | e2e `context_scale_repeats_give_independent_cold_requests` |
| trusted timeout kills only the direct child | process-tree kill (Windows `taskkill /T`, Unix process group) | `trusted_timeout_kills_the_whole_process_tree` (fails with the tree kill disabled) |
| grading inside the measured window | grading deferred until the window closes | e2e `grading_runs_after_the_measured_window` |
| `image_digest` ambiguity | pin accepts image ID or OCI manifest digest; record states which; documented | `pin_accepts_image_id_or_manifest_digest_but_nothing_else`, real-Docker pin tests |

## Deferred (with justification)
| finding | why deferred |
|---|---|
| Does the 1-worker default distort latency at high concurrency? | The reviewer's concern is plausible in principle but unmeasured; our only evidence is the paced 8-stream test where throughput was identical. Queue #1 (workers x concurrency grid) decides; the default stays until measured evidence says otherwise. |
| Warmup runs at concurrency 1 | Intentional; documented here and in METHODOLOGY (the first concurrent batch can meet cold server shapes). |
| Telemetry thread errors surface only at stop | Low impact (telemetry is advisory); fix with the next telemetry change. |
| Python reference collector no longer matches the Rust collector exactly | Intentional: the Rust collector is stricter. The Python one is a preserved reference, not a supported path. |
| decode_tps assumes one token per chunk | Already mitigated by `min_decode_tokens` and cross-checked against server-reported rates; speculative decoding runtimes are exactly why both numbers are reported. |

## Rejected
None. The `"error": null` concern was not reproduced against any tested server, but the code (original and mine) did treat a null `error` member as a stream error, so it was fixed anyway: only a non-null `error` fails the stream (`chunk::null_error_member_is_not_a_stream_error`).
