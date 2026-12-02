# `ib.record/1` — result record (JSONL, one record per line)

Implemented in `src/records.rs`; checked by `inferencebench validate`. Version bumps change the `schema` string; readers must reject unknown major versions.

| Field | Meaning |
|---|---|
| `schema` | `"ib.record/1"` |
| `kind` | measurement type. Controlled runs: `workload_summary`. Imports: whatever the source recorded (`decode`, `prefill_cold`, `fill`, `short`, ...) |
| `provenance.class` | `controlled_run` or `historical_import` |
| `provenance` (import) | `source_file`, `source_sha256`, `source_line` |
| `provenance` (controlled) | `config_sha256`, `tool` (name/version) |
| `comparability.status` | `controlled` (only legal for `controlled_run`) or `not_verified` (imports; validator rejects an import marked `controlled`) |
| `comparability.caveats` | free-text list of known limitations |
| `context` | optional, hardware / engine facts supplied with `--meta` and copied from a source manifest (not independently verified) |
| `run.config` | for controlled runs the full run config; for imports the source's own config line (args, launch argv, engine block) |
| `run.tag` | run label |
| `metrics` | numeric measurements only, copied as recorded. Missing means unknown; zero means measured zero |
| `resources` | resource-monitor block as recorded (GPU/RAM/power/temp) or null |
| `raw` | all remaining source fields (booleans, strings, nested usage, timestamps) |

## Coverage vs the target schema (honest status)

| Wanted | Status |
|---|---|
| hardware | imports: via `--meta` from manifests; controlled runs: **not yet captured** (planned: discovery module) |
| model identity, hashes, quantization | controlled: user-supplied strings in config; no hash verification yet. Imports: in `run.config` / `context` when the source had it |
| runtime version, launch args | imports: yes when recorded (Basalt `argv`); controlled: user-supplied string only |
| sampling, context length, token budget | controlled: `max_tokens`, `seed`, `context_window`; imports: in `run.config.args` |
| raw measurements + scoring method | raw preserved; scoring method documented per source, not yet a structured field |

Redaction: the importer replaces the local account name only. Review raw run directories before sharing them; use `inferencebench export` for anything that leaves your machine.
