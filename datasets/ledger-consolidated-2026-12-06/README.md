# Dataset: consolidated benchmark ledger (2026-12-06)

> **Read first**
> - **The `inferencebench ledger` CLI is not in any public release.** The latest release (v0.2.0-alpha) has no `ledger` subcommand. This dataset is plain JSONL: read it with any JSON tool. The importer, reporter and sanitizing exporter live on a private branch; a public implementation is being evaluated for a future release (see [`docs/LEDGER.md`](../../docs/LEDGER.md)).
> - **These are maintainer-reported measurements, not independently reproduced results.** One person, one machine, one time window. The raw artifacts are private; only their SHA-256 digests are published. See [Provenance](#provenance-maintainer-reported-vs-independently-reproducible).

**What this is:** a sanitized `ib.ledger/1` export — 517 benchmark entries consolidated from many
separate measurement projects (Qwen4 Basalt, Qwen3.8/3.5 GGUF, Inkling, Inkblot, SmolVLM2 vision,
Jev-tiny / SmartTurn / Silero voice, storage-device latency) into one append-only, evidence-classed
store. Format spec: [`docs/LEDGER.md`](../../docs/LEDGER.md).

| | |
|---|---|
| Entries | 517 (measured 395, experimental 108, invalidated 8, external 4, inherited 2) |
| Methodologies | 86 ids defined, 71 with entries |
| Date range | 2026-11-18 … 2026-12-06 |
| Hardware | one workstation: RTX 5090 32 GB (primary), RTX 3060 Ti 8 GB (secondary), CPU-only rows for voice/VAD; Windows 11 |
| `ledger.jsonl` sha256 | `680b3d02a437671610937b9f376e2d16d9c91a8c461a913131fd307dd180bfc1` |
| `methodologies.json` sha256 | `04246169f61c44dfad831b6f65209d036f37d2c89ebd2de88ad14e4906778782` |

## Evidence classes

| Class | Entries | Meaning | Treat as |
|---|---|---|---|
| `measured` | 395 | Produced by a harness run on the maintainer's machine; the raw artifact's sha256 is recorded in `evidence`, and metrics were computed from that file by a deterministic generator. | Maintainer-reported measurement |
| `experimental` | 108 | Same provenance as `measured`, but from a one-off, exploratory or non-standard setup. | Maintainer-reported, lower confidence |
| `invalidated` | 8 | Retained for audit; the run was broken or mislabelled. Carries a mandatory `invalidation` block. | **Do not use as data** |
| `inherited` | 2 | Numbers quoted verbatim from a handoff/skill document; the raw artifacts are not on the machine that produced this ledger. | Citation, **not** a measurement made here |
| `external` | 4 | Third-party or earlier-project figures, never re-measured. | Citation only |

## Provenance: maintainer-reported vs independently reproducible

- **No entry in this dataset has been independently reproduced.** `measured`/`experimental` means
  "a raw file with this digest existed on the maintainer's machine when the entry was generated",
  not "a third party re-ran it".
- The raw artifacts (logs, JSON results, prompts) are **not published**. `evidence[].sha256` lets the
  maintainer prove a file is unchanged; an outside reader cannot re-derive a number from this dataset
  alone. `evidence[].path` is replaced by `<evidence>/<sha12>`.
- What a reader *can* check: the file shape, that every entry has the required fields, that
  `ledger_id`s are unique, that methodology ids resolve, and that class counts match the table above.
- Reproducing a number needs the same engine build (`engine`), model artifact, prompt set, hardware
  and the exact `config`. The prompt sets are not shipped.
- Only `measured` and `experimental` carry maintainer-run numbers; filter on `evidence_class` before
  computing anything, and report those two classes separately.

## Comparability

A matching `methodology_id` is **necessary, not sufficient**. Before comparing two entries:

1. Same `methodology_id` (harness, prompt set and statistic definition match).
2. Same `evidence_class`: never mix `measured` with `experimental`, and never rank `inherited` or `external`.
3. Same `hardware` (GPU, driver, OS) and `engine` (name, version, build). Absolute values do not transfer across machines or builds.
4. Same `config`: allocated vs populated context (`ctx_allocated`, `ctx_populated`), KV type, speculation method, `max_running`, prefill chunk. A 32K and a 256K allocation are different workloads even under one id.
5. Same `model` artifact and quantization.
6. Same `workload` shape (`n`, prompt length) and the same statistic (`decode_tps_stat` states which statistic of the repetitions was taken).
7. Single-machine timings depend on thermal state, background load and the scheduler. Do not assume an entry carries a confidence interval; treat differences of a few percent as noise.
8. `methodologies.json` lists which *other* methodologies an id may be compared with (`comparable_with`) and why not (`not_comparable_with_reason`). Where that is absent, assume not comparable.

`invalidated` entries are never comparable with anything.

## License and attribution

- **Dataset license:** the repository [MIT license](../../LICENSE) applies to the dataset files as to everything else in the repo. No separate data license has been chosen; a data-specific license (for example CC BY 4.0) is an open maintainer decision.
- **Original measurements** are the maintainer's. **Third-party figures** appear only in the 4 `external` entries, as short quoted figures with the originating document named in `model.checkpoint`. They remain their publishers' property, are not re-measured, and **do not carry a public URL yet** (the citation points at a private project document). They are context, not endorsements, and should be replaced by linked sources before anyone relies on them.
- **Inherited** entries quote the maintainer's own handoff documents. They carry the same caveat as `external`: not independently verifiable from this dataset.
- **Models and engines:** names such as Qwen, Inkling, Basalt, llama.cpp and tqLLM belong to their owners. This dataset grants no rights in any model weights, and **model licenses were not audited for it**: check each upstream license before redistributing or using weights. `THIRD_PARTY_NOTICES.md` records the Basalt (MIT) attribution for code in the repository.
- Prompt sets and completions are not shipped, and the privacy scan found no credentials, hostnames, usernames or personal paths (see Sanitization).

## Read / reproduce

The dataset is plain JSONL and readable without any tooling, for example:

```sh
python -c "import json,collections as c;print(c.Counter(json.loads(l)['evidence_class'] for l in open('ledger.jsonl')))"
```

The `inferencebench ledger import|report|profile-evidence|export` commands described in
[`docs/LEDGER.md`](../../docs/LEDGER.md) are **private-branch tooling, not available in the public
release**; they are documented so the format is reviewable. There, import is compare-then-write:
identical content = `unchanged`, a changed entry under a stable `ledger_id` = refusal with the stored hash.

## Sanitization

Produced with the private `ledger export` against the maintainer's deny list (account, host and
project names). Evidence paths are replaced by `<evidence>/<sha12>` content hashes — the raw
artifacts themselves stay private; only their digests are published. The leak scan (paths, tailnet
hosts, non-loopback IPs, bearer tokens, deny words) runs over the result and fails the export
closed. Machine names in prose were rewritten to neutral terms (`peer host`, `local machine`) at
generation time, because the sanitizer redacts string values but not JSON keys.

Identifiers are validated, never sanitized: `ledger_id`, `methodology_id`, `profile_ids` and
`comparable_with` survive byte-for-byte. An export whose identifiers carry a denied word, or whose
identifiers would collide onto one key after cleaning, fails closed and names the offender instead
of rewriting or overwriting records. Prose keeps the cleaner's placeholders (`<path>`, `<secret>`,
`<redacted>`), so a local registry handle or a prose filename may appear as `<secret>`; entry
counts, metrics and the five evidence classes are unaffected. Sanitization reduces disclosure risk;
it is not a guarantee.

## Limitations

- Methodology-scoped: a decode number from one harness is not comparable with another harness's,
  even for the same model.
- `inherited` and `external` rows are citations, not measurements made here.
- `invalidated` rows are deliberately retained so nobody re-imports failed or mislabelled runs as good data.
- Single machine, single maintainer, one window (2026-11-18 … 2026-12-06). Do not compare absolute
  values across machines.
- Absence of an entry is not a negative result: many model configurations were never benchmarked.
