# Contributing

Contributions are welcome. This is an experimental alpha: small, well-tested fixes and honest validation reports are worth more than big features.

## Good first contributions
See issues labelled `good first issue` and `help wanted`. The most valuable: **run it on Linux or macOS and report what breaks**, validate against vLLM / SGLang / hosted OpenAI-compatible endpoints, and add tests for edge cases in the SSE parser, graders and sanitizer.

## Rules
- **Rust-first.** Core functionality is native Rust. Python is acceptable only where genuinely required (the optional `python_exec` grader) or as preserved reference code under `reference/python/`. Do not wrap Python scripts in the CLI; port them and prove parity.
- **Never fabricate a metric.** Unknown is `null`/absent, never `0`. Label client-measured (`client_*`) vs server-reported (`server_*`) numbers.
- **Say what is tested.** If you change capability, update the status matrix in `docs/ARCHITECTURE.md` (implemented / tested / experimental / planned). Do not claim a runtime works until a run against it is documented in `docs/COMPATIBILITY.md` with the exact build and command.
- **Tests required** for new parsing, scoring, schema or sanitizer logic. `tests/e2e.rs` shows how to drive the real binary against `ib-mock` (a synthetic server; no GPU needed).
- **No private data.** Do not commit raw prompts/outputs, API keys, hostnames, usernames, absolute local paths or real benchmark logs. Share results only after `inferencebench export` and a manual read.
- The tool must not start, stop or reconfigure someone's production inference server. Benchmarks run against isolated endpoints.
- Imported historical data stays `historical_import` + `not_verified`; never mark it `controlled`.

## Before opening a PR
```sh
cargo fmt
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --release
```
CI runs the same three (plus a no-TLS build). Windows x86-64 is the only platform the maintainer has run by hand; Linux/macOS pass the CI suite but lack live validation.

## Licensing
By contributing you agree your work is released under the MIT license. Only submit code you wrote or that carries a compatible license; add third-party attribution to `THIRD_PARTY_NOTICES.md`.
