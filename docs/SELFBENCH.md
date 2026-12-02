# Benchmarking InferenceBench itself

`ib-selfbench` (Rust) measures the benchmark client against the synthetic `ib-mock` server (also Rust). Nothing here says anything about any model. Host: Windows 11, Ryzen 7 9800X3D (16 threads). CPU time and RSS are summed over the process tree and polled every 10 ms (the final sample precedes exit, so CPU is a slight underestimate). Raw results are private (`data/selfbench/run2.json` Rust-vs-Python, `run4.json` everything else). A subagent was hashing a 19.7 GB file during run 2/3, so absolute numbers carry some noise; comparisons inside one run alternate A/B.

| Question | Result (mean of 5 unless noted) |
|---|---|
| Executable size | `inferencebench` 7.9 MB (release), `ib-mock` 0.7 MB |
| Startup latency | `inferencebench --version` 9-13 ms; Python interpreter alone ~38 ms; the Python reference client `--help` 37-78 ms |
| Fixed cost of one run (1 request, 5 tokens) | 175-183 ms wall, ~150 ms CPU, 38 MB RSS (process start, system + NVML discovery, files). Paid once, before and after the requests, not on the request path |
| Idle RSS while waiting 4 s on a server | 38 MB, ~140 ms total CPU over the 4 s (almost all of it the fixed cost) |
| SSE processing, 100,000 events (20 requests x 5,000 tokens, concurrency 4, max-rate mock) | **Rust** workload wall 233 ms in process (419 ms whole process), 731 ms CPU, 40 MB RSS. **Python reference** (minimal stdlib client, GIL-bound threads) 335 ms whole process, 349 ms CPU, 28 MB RSS. Rust finished the workload faster (parallel connections, no GIL) but burned about **2x the CPU** (about 570 ms after subtracting the fixed cost) and 12 MB more memory. Not assumed, measured: for raw SSE parsing Rust is not cheaper in CPU here. 4 tokio threads instead of 16 changed nothing (756 vs 731 ms). Likely cause: every event is parsed into a `serde_json::Value`; a typed borrowed parse is the obvious next optimisation (not done) |
| Concurrency scaling (1,000 tokens/request at 200 us/token, 4 x c requests) | aggregate tok/s 617, 1,244, 2,491, 5,005, 9,927, 20,244, 39,841 for c = 1, 2, 4, 8, 16, 32, 64: linear (about 620 tok/s per stream, the mock's own pace). Per-stream client decode stayed 617-634 tok/s at every level. RSS 38.5 -> 47.5 MB, CPU 234 -> 3,281 ms. No client-side saturation up to 64 streams on this host |
| Measurement variance added by the client | client e2e minus the server's own stream time: mean 0.63 ms, std 0.35 ms, range 0.45-1.8 ms per request. Client decode estimate / server decode rate on a 300-token stream: 1.000 (0.999-1.001). So on a quiet loopback the client adds well under 2 ms per request and does not bias the decode estimate |
| Telemetry on vs off (NVML 100 ms + RAM, own OS thread) | tok/s 428.0k vs 426.2k, wall 421.8 vs 426.2 ms, CPU 797 vs 784 ms (spread +-20 ms / +-90 ms): no measurable overhead after the stop-latency fix below |

Bug found by this measurement: stopping the telemetry thread waited out its sleep (up to one sampling interval), adding a steady ~83 ms to the process wall when telemetry was on (489 vs 406 ms). Fixed with `park_timeout`/`unpark`; request throughput was never affected (telemetry never ran on the request path).

Caveats: loopback with a mock is the best case for the client; real servers, TLS (`https`) and long reasoning streams will cost more per event. Windows only so far. A later bug-in-the-benchmark: run 4's Python column is invalid (its client path had moved) and is not used; the Python comparison above is run 2, and `ib-selfbench` now refuses to start without the client file.

## Optimization round (baselines 52a21d8 and c039892; Windows, 16 threads, nothing else running)
Method: `ib-selfbench --ab label=exe[|extra args] ...` interleaves the builds with rotated order, same mock, 8-10 reps (`data/selfbench/ab1-3.json`, private). Micro-benchmark: `cargo run --release --example ssemicro`. Transport floor: `examples/netfloor.rs`.

Profile first (micro, per SSE event, 100k events): old framing 206 ns / 5 allocs; generic `Value` extraction 1,044 ns / 24 allocs; the old pipeline 1,308 ns / 29 allocs / 2.8 KB. So parsing was ~80% of per-event cost, and tokio sockets themselves cost much more than any of it: receiving 100k events with no parsing at all took ~220-250 ms CPU single-threaded vs ~410-440 ms CPU on the default multi-thread runtime (16 workers).

Changes kept (each measured):
| change | evidence |
|---|---|
| in-place SSE framing (`Sse::feed`, no per-line/per-event allocation) | 206 -> 76 ns/event, 5 -> 0 allocs |
| typed borrowing chunk parse with generic fallback (`chunk.rs`; pinned equal to the old extraction on 14 event shapes, falls back on odd types) | 1,044 -> 327 ns/event, 24 -> 4 allocs; framing+parse together 1,308 -> 410 ns, 29 -> 4 allocs, 2.8 KB -> 0.5 KB |
| `run` uses 1 async worker by default (`--workers N` overrides; `fetch` keeps all cores) | the dominant end-to-end effect, see below |

End-to-end A/B (mean ± std, 10 reps, 100k-event max-rate stream, concurrency 4): CPU 752 ± 85 ms (52a21d8) and 740 ± 34 (c039892) -> 375 ± 36 ms (typed, 1 worker); typed with 16 workers 689 ± 62 (so typing alone is only about -7%, inside noise); 2 workers 537 ± 35. Wall time unchanged within noise (407-439 ms). Paced server (200 us/token, 8 streams, the realistic case): CPU 763 ± 127 -> 398 ± 89 ms, throughput identical (5,013 vs 5,021 tok/s). Peak RSS 40 MB in both c039892 and the new build; 52a21d8 had 15-17 MB because it did no system/NVML discovery then (not an optimization either way).

Not an improvement, stated plainly: single-stream max-rate (c1) in-process workload time went from 741 to 773 ms (+4%, outside the std of ~10 ms), though total CPU fell (871 -> 754 ms). Likely the lone worker now also drives socket and timestamp work serially; not investigated further. Paced and concurrent cases, which model real servers, are unaffected. Client-added measurement error was not re-measured after these changes beyond the unchanged paced throughput; the earlier 0.63 ms figure should be re-taken before being quoted for this build. Not tried: allocator choice, LTO/codegen-units (release profile is still default), serialization of results.
