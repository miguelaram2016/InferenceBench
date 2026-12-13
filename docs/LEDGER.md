# ib.ledger/1 — consolidated benchmark ledger

One append-only manifest format + importer, for results that live in many places (historical imports,
controlled runs, collector archives, upstream reports). `ib.record/1` stays untouched and is referenced
as evidence.

> **Status: format specification only.** The `ledger` CLI described here is **not part of any public
> release** (v0.2.0-alpha has no `ledger` subcommand and this repository does not contain
> `src/ledger.rs`). It is maintainer tooling, documented so the published dataset
> ([`datasets/ledger-consolidated-2026-12-06`](../datasets/ledger-consolidated-2026-12-06/README.md))
> is reviewable. A sanitized public implementation is under evaluation for a future release
> ([ROADMAP](../ROADMAP.md)). The dataset's entries are **maintainer-reported**, not independently
> reproduced; read its README before comparing numbers.

Importer and exporter are maintainer tooling and are not published. Read-only commands are in development on the `v0.3-ledger` branch (**unreleased**; not in v0.2.0-alpha):

```sh
inferencebench ledger validate <ledger.jsonl> [--methodologies m.json] [--deny-file words.txt]
inferencebench ledger report   <ledger.jsonl>
inferencebench ledger filter   <ledger.jsonl> [--class C] [--methodology M] [--family F] [--profile P] [--ctx N]
inferencebench ledger compare  <ledger.jsonl> <ledger_id A> <ledger_id B> --vary config.spec_method
```

`validate` checks required fields and types, unique `ledger_id`, evidence-class values, defined methodology ids, `comparable_with` references, 64-hex evidence digests, `invalidation.reason` on invalidated entries, and the privacy classes of `inferencebench scan` (paths, tailnet hosts, public IPs, bearer tokens, plus any `--deny-file` words). The other commands refuse to run on a file that does not validate. `compare` is the controlled A/B check described in the dataset README: it refuses unless both entries are `measured` (or both `experimental`), the methodologies match or list each other, and exactly the `--vary` condition differs. It does not compute significance.

## Format

JSON Lines, one entry per line, files named `ledger-<area>.jsonl`. UTF-8, LF. Absent or unknown values are
**omitted** — never `0`, never guessed. Every number cites the raw file it came from.

```json
{
  "schema": "ib.ledger/1",
  "ledger_id": "decode/qwen3-8b-basalt",
  "evidence_class": "measured",
  "class_reason": "raw artifact present next to the number",
  "methodology_id": "decode-v1",
  "date": "2026-12-04",
  "hardware": {"gpu": "RTX 5090 32GB", "gpu_index": 0, "cpu": null},
  "engine": {"name": "basalt", "version": "0.2.0"},
  "model": {"family": "qwen3", "checkpoint": "8b", "quant": "q4_k_m", "sha256": null},
  "config": {"ctx_allocated": 32768, "kv_type": "q8_0", "spec_method": "none", "flags": []},
  "workload": {"type": "decode-code", "ctx_populated": 4096, "output_tokens": 256, "n": 3},
  "metrics": {"decode_tps": 42.5, "decode_tps_stat": "median", "ttft_ms": 88.0},
  "evidence": [{"path": "<absolute path to the raw artifact>", "sha256": "<64 hex>", "locator": "line 3"}],
  "profile_ids": ["qwen3-8b-q4_k_m"],
  "limitations": ["n=3"]
}
```

Required: `schema`, `ledger_id`, `evidence_class`, `class_reason`, `methodology_id`, `date` (null when
unknown), `hardware`, `engine`, `model`, `config`, `workload`, `metrics`, `evidence`, `profile_ids`,
`limitations`. `invalidation` (`{"reason", "superseded_by"}`) is present only on `invalidated` entries.

Rules the importer enforces:

- `evidence_class` ∈ `measured | inherited | external | experimental | invalidated`.
- `metrics.decode_tps_stat` ∈ `median | mean | max_of_reps | single` and is **required** whenever
  `decode_tps` is present (discovery C found max-of-reps mislabelled as median).
- `ledger_id` is unique; the same id with different content is refused.
- Every evidence file that exists on this machine must match its `sha256`. A `measured` or
  `experimental` entry claims a run on this hardware, so its raw artifact must be here.
- `methodology_id` must be defined in `methodologies.json`.

`methodologies.json` maps methodology_id → `{title, description, comparable_with, not_comparable_with_reason}`.
Results are comparable **only** inside one `methodology_id`.

## Evidence classes

| class | meaning |
|---|---|
| `measured` | produced by a run on this hardware, raw artifact present here |
| `inherited` | number quoted from a prior doc/report/agent, raw artifact not here |
| `external` | from upstream, vendor, paper or another machine |
| `experimental` | real run, but non-production / under-controlled / co-resident / different method — not for ranking |
| `invalidated` | known wrong or superseded; kept with `invalidation.reason` |

## Commands

```sh
# import manifests into a store (idempotent per ledger_id; prints new/unchanged/refused/invalid)
inferencebench ledger import <manifest_dir> --out <store_dir>

# report grouped by methodology, then model (never ranks across methodologies)
inferencebench ledger report <store_dir> [--markdown]

# per-profile evidence summary for the Home machine (JSON; no absolute paths)
inferencebench ledger profile-evidence <store_dir> --out <file.json>

# sanitised public dataset (paths become hashes; leak scan fails closed)
inferencebench ledger export <store_dir> --out <dir> [--deny-file <words>]
```

### Import semantics

The store is append-only and is **never** rewritten or pruned; the last line per `ledger_id` is the
effective entry.

- identical content → `unchanged` (the store file stays byte-identical)
- new `ledger_id` → appended (`new`)
- same `ledger_id`, different content → **refused**, nonzero exit, store untouched. Re-import with
  `"supersedes_hash": "<hash of the stored content>"` to replace it deliberately; the refusal message
  prints the hash to use.
- invalid entry (bad enum, missing `decode_tps_stat`, bad sha, unknown methodology) → rejected and
  counted; the command exits nonzero.

### Export

`ledger export` rewrites every evidence path as `<evidence>/<first 12 hex of the sha256>`, runs the
existing cleaner (`src/sanitize.rs`) over the result, then the existing leak scan. On any finding it
writes nothing and exits nonzero. The output directory must be new.

Identifiers are validated, not sanitized: the cleaner's token rule would fold a long hyphenated slug
into `<secret>`, so `ledger_id`, `methodology_id`, `profile_ids` and `comparable_with` are checked
against the deny list and the leak classes and then passed through byte-for-byte. A denied word in
any JSON key, in those identifier fields, or two entries sharing a `ledger_id` after cleaning fails
the export by name — identifiers are never rewritten onto one another.
