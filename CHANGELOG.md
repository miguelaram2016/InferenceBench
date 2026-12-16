# Changelog

## Unreleased

### Offloaded-model benchmarking (2026-12-16)
Added `inferencebench offload-summary` (`src/offload.rs`, 2 unit tests): summarizes a Windows `typeperf` CSV and an optional `nvidia-smi` CSV into RAM-available minimum, pagefile and paging peaks, process working set, SSD read rate and latency over active samples, and VRAM/GPU peaks; counters absent from the CSV stay `null`. `docs/OFFLOAD.md` records the placement, cold-versus-warm and end-to-end-time conventions for SSD-backed and MoE/Engram-offloaded models and the measurement traps found while evaluating one. No change to existing commands, records or methodology.

### Dataset + docs (2026-12-06)
Added `datasets/ledger-consolidated-2026-12-06/`: a sanitized `ib.ledger/1` export (513
evidence-classed benchmark entries, 85 methodology ids; four third-party `external` entries
were excluded as unsourceable; data licensed CC BY 4.0, software stays MIT; controlled A/B
comparison rules added) with a dataset card, and
`docs/LEDGER.md` describing the ledger format, evidence classes and comparability rules.
Produced by `ledger export` with the maintainer deny list; evidence paths are content
hashes, raw artifacts stay private. No code changes; the dataset is plain JSONL. The `ledger` CLI is **not** in this or any
public release. Dataset entries are maintainer-reported measurements, not independently
reproduced; its README covers provenance, comparability beyond methodology ids, and
license/attribution (MIT for the repo, no separate data license, external figures cited
without public URLs, model licenses not audited).

## 0.2.0-alpha (2026-12-02) - first public release (experimental)
First public snapshot with fresh git history; private development history, study data and session handoffs are not included. Added community files (CONTRIBUTING, SECURITY, ROADMAP, THIRD_PARTY_NOTICES, issue templates) and fmt/clippy/test CI. Version string is `0.2.0-alpha`.

### Engine work carried from the 2026-11-28 stabilization (v0.2.0 candidate)
Added: native Rust everywhere (collector, ingest, importer, inventory, telemetry-overhead, pack tools, scratch/mock/selfbench); `ib.record/1`; sanitising export, `scan`, `snapshot`; NVML telemetry; `decode-bias`; comparability key with reasoning mode; `context_scale` repeats; container sandbox with image pin (ID or manifest digest) and in-container kill timer.
Changed: single async worker by default; typed SSE parsing and in-place framing (0 allocations/event in framing); grading runs after the measured window; Student-t intervals; successful-only latency now reported with failures and censoring; process-tree kill in trusted mode; the verified image ID (not the tag) is executed; ingest entry cap 256 MiB.
Fixed: faked token timestamps for empty tool_calls; `exit(0)` passing python_exec; sweeper killing sibling containers; zip-slip; cancel before headers; SSE lone-CR/BOM/invalid-UTF-8; null `error` member failing streams; unbounded context_scale prompt calibration; scan reporting clean without scanning (now `--strict`, used by `snapshot`).
Restricted: `fetch` and `pack` require `IB_EXPERIMENTAL=1` (unsupported).
Known limitations: `docs/KNOWN-LIMITATIONS.md`.
