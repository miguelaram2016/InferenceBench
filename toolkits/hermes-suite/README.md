# hermes-short v1.0.0: eight real-Hermes agentic workloads

Short, objectively checked agent tasks that run through the real Hermes CLI (`hermes chat -q`) against any OpenAI-compatible endpoint. One fresh session per trial, a scratch directory per trial, programmatic pass/fail, full trial-level results. Catalog and success criteria: `suite.json`. Concepts and what NOT to conclude: `../../docs/EVALUATION-CONCEPTS.md`. Longer, harder agentic work is a separate future suite: `../../docs/AGENTIC-LONG-SPEC.md`.

## Prerequisites
- Windows, Python 3.10+ with `pytest` (the bugfix checker runs it), `hermes` on PATH.
- An **isolated Hermes home** (never the production one): no `.env`, no `auth.json`, no state databases, no sessions. Build it by copying only the config you need. The harness writes its own `config.yaml` and `MEMORY.md` into that home and creates/removes a temporary `.env` holding only your throwaway key.
- A candidate server on an **isolated port** with a throwaway key file. This tool never starts or stops servers.

## Run
```
# 0. no model, no GPU: proves every fixture is solvable and every checker rejects an untouched directory
python -X utf8 -I hermes_workloads.py --tag selftest --home <any> --selftest --work-dir <scratch> --out-dir <scratch>

# 1. real run (3 reps x 8 tasks = 24 trials)
python -X utf8 -I hermes_workloads.py --tag <candidate-tag> --home <ISOLATED_HERMES_HOME> \
    --base-url http://127.0.0.1:<port>/v1 --key-file <throwaway.key> --model <served-model-alias> \
    --reps 3 --ctx <context-window> --out-dir results --work-dir <scratch-dir>
```
Output: `results/hermes-<tag>.jsonl` (one `config` row, one `task` row per trial, a `done` row). Keep it untouched; it is the raw source.
Cache reuse is read from the server's optional `/metrics` endpoint (Basalt format, rows with `prompt_tokens`/`reused`). If the endpoint has none, reuse is recorded as **unavailable**, never zero.

## Import to ib.record/1 and verify
Build once: `cargo build --release --bin ib-hermes-import` (use a separate `CARGO_TARGET_DIR` if another session is building).
```
# describe the candidate: write a context JSON with runs.<tag> (model hash, runtime version, launch args, sampling, thinking, speculative)
ib-hermes-import import results/hermes-<tag>.jsonl records/hermes--<tag>.jsonl --meta contexts/<yours>.json   # re-running is a no-op; a changed source refuses to overwrite
inferencebench validate records/hermes--*.jsonl
inferencebench export --out <new-dir> records/hermes--*.jsonl      # sanitized copy for sharing; leak-scanned
```
Reproduction check against a reference aggregator (not published): `ib-hermes-import verify <hermes-summary.json> records/hermes--*.jsonl`. This recomputes success, wall time, tokens, calls, tool-error rate, duplicates, excess calls, cache reuse from the imported trial records and fails on any difference.

## Meta file (`--meta`) fields
`suite`, `harness`, `machine` (cpu, memory, gpus[name, driver, memory_total_mib]), `caveats[]`, and per tag under `runs.<tag>`: `model` (id, revision, quantization, file{basename,size_bytes,sha256}), `runtime` (name, version, launch_args), `sampling` (temperature, max_tokens, seed, thinking), `speculative`, `manifest`, `note`, `caveats[]`. Anything unknown must be `{"status": "not_recorded"}`; do not guess. Use the key `machine`, not `system`: the exporter blanks `system`.

## Interpretation rules (short)
- Report trial-level success with counts, not percentages of 24. A single failure in 24 is not a difference.
- Compare candidates only when base model/variant, quantization, context, thinking mode, and server defaults are matched, or state the confound (the Study study's 'uf' vs 'study' comparison was confounded by base variant).
- `reasoning tokens` are not trustworthy from the Hermes session store; the importer drops them. Thinking-mode comparisons need a separate, explicit design.
- `tool_result_errors`, `tool_call_dups`, `tool_calls_visible` are approximate (payloads stored truncated at 400 chars).

## Known limits (1.0.0)
Windows-only fixtures; `needle` does not test long context; `memory` does not enforce "no search"; sampling parameters are server defaults and not recorded; cache polling at ~1.4 Hz can miss very short requests; tasks last 4-15 s, so wall-clock differences of ~1 s need many more trials to resolve.
