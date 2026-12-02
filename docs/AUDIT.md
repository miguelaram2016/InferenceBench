# Existing implementation audit (2026-11-28)

Source: `InferenceBench-rust-v0.1.0.zip` (from a AI-generated starting point, Downloads). No pre-existing repository or project directory was found (`<repo>` did not exist; the only `InferenceBench*` files elsewhere are result manifests). The zip held 10 files; it is the only version, so nothing needed reconciling. Original zip kept in `_incoming/` (gitignored).

| Area | Finding | Verified |
|---|---|---|
| Build | Rust 2021, ~280 lines in one `main.rs`; deps: tokio, reqwest (rustls), clap, serde, sha2, anyhow. README claimed "never compiled". | `cargo test` and `cargo build --release` succeed on Rust 1.100.0 / Windows (first try, no source changes needed) |
| Unit tests | 4 (SSE fragmenting, multiline SSE, percentile, missing-usage-is-null) | pass |
| Integration | Python mock SSE server + assertion script | pass locally (synthetic data only) |
| Runner | Closed-loop concurrency over OpenAI-compatible `/chat/completions` streaming; TTFT to first visible content, reasoning chars, usage tokens, cached tokens, exact-match scoring, optional `nvidia-smi` polling; refuses to overwrite output dir | exercised against the mock only; never against a real runtime |
| Measurement contract | Careful and honest (null means unknown; no fabricated TPOT) | read and agree; keep |
| Gaps | single file; one protocol; no schema/versioning; no hardware or model identity capture; no import of existing data; no context-scaling or quality workloads; Windows `nvidia-smi` only; no `Cargo.lock` (now generated) | |

Decision on Rust: **keep it.** The runner is I/O-bound HTTP streaming with tight timing, where a single static binary with no GC/interpreter jitter is a real advantage, and it already works. Python stays for glue (importers, fetch/patch tools that wrap existing Python reference code from the Study work) until a Rust port is justified by a concrete need. No rewrite.
