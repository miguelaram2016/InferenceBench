# Dataset: consolidated benchmark ledger (2026-12-06)

> **Read first**
> - **The `inferencebench ledger` CLI is not in any public release.** The latest release (v0.2.0-alpha) has no `ledger` subcommand. This dataset is plain JSONL: read it with any JSON tool. The importer, reporter and sanitizing exporter live on a private branch; a public implementation is being evaluated for a future release (see [`docs/LEDGER.md`](../../docs/LEDGER.md)).
> - **These are maintainer-reported measurements, not independently reproduced results.** One person, one machine, one time window. The raw artifacts are private; only their SHA-256 digests are published. See [Provenance](#provenance-maintainer-reported-vs-independently-reproducible).

**What this is:** a sanitized `ib.ledger/1` export — 513 benchmark entries consolidated from many
separate measurement projects (Qwen4 Basalt, Qwen3.8/3.5 GGUF, Inkling, Inkblot, SmolVLM2 vision,
Jev-tiny / SmartTurn / Silero voice, storage-device latency) into one append-only, evidence-classed
store. Format spec: [`docs/LEDGER.md`](../../docs/LEDGER.md).

| | |
|---|---|
| Entries | 513 (measured 395, experimental 108, invalidated 8, inherited 2, external 0) |
| Methodologies | 85 ids defined, 70 with entries |
| Date range | 2026-11-18 … 2026-12-06 |
| Hardware | one workstation: RTX 5090 32 GB (primary), RTX 3060 Ti 8 GB (secondary), CPU-only rows for voice/VAD; Windows 11 |
| `ledger.jsonl` sha256 | `2357af76e6775bcf5dc2da7ab2e0ba0fe5b12b1ffe124f444c81c60a1699c56e` |
| `methodologies.json` sha256 | `3a3537837509484990d715a6d6903d7d1ff95992d9865c4a89d346dd9314846a` |

## Evidence classes

| Class | Entries | Meaning | Treat as |
|---|---|---|---|
| `measured` | 395 | Produced by a harness run on the maintainer's machine; the raw artifact's sha256 is recorded in `evidence`, and metrics were computed from that file by a deterministic generator. | Maintainer-reported measurement |
| `experimental` | 108 | Same provenance as `measured`, but from a one-off, exploratory or non-standard setup. | Maintainer-reported, lower confidence |
| `invalidated` | 8 | Retained for audit; the run was broken or mislabelled. Carries a mandatory `invalidation` block. | **Do not use as data** |
| `inherited` | 2 | Numbers quoted verbatim from a handoff/skill document; the raw artifacts are not on the machine that produced this ledger. | Citation, **not** a measurement made here |
| `external` | 0 | Third-party figures, never re-measured. The format defines the class; **this dataset contains none** (see Licensing and attribution). | Citation only |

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

A matching `methodology_id` is **necessary, not sufficient**. Before comparing two entries as a *ranking*, all of the following must hold. For a *controlled A/B comparison* the same rules apply with exactly one exception, below.

1. Same `methodology_id` (harness, prompt set and statistic definition match).
2. Same `evidence_class`: never mix `measured` with `experimental`, and never rank `inherited` or `external`.
3. Same `hardware` (GPU, driver, OS) and `engine` (name, version, build). Absolute values do not transfer across machines or builds.
4. Same `config`: allocated vs populated context (`ctx_allocated`, `ctx_populated`), KV type, speculation method, `max_running`, prefill chunk. A 32K and a 256K allocation are different workloads even under one id.
5. Same `model` artifact and quantization.
6. Same `workload` shape (`n`, prompt length) and the same statistic (`decode_tps_stat` states which statistic of the repetitions was taken).
7. Single-machine timings depend on thermal state, background load and the scheduler. Do not assume an entry carries a confidence interval; treat differences of a few percent as noise.
8. `methodologies.json` lists which *other* methodologies an id may be compared with (`comparable_with`) and why not (`not_comparable_with_reason`). Where that is absent, assume not comparable.

### Controlled A/B comparison

Two entries may be compared as an experiment when they differ in **exactly one explicitly identified variable** and everything else in rules 1-6 is identical. The variable is named by the person making the comparison (for example `config.spec_method`, `config.kv_type`, `config.ctx_allocated` or `engine.version`), reported alongside the result, and the claim is limited to "this variable, on this setup". Further requirements:

- Both entries are `measured` (or both `experimental`); never an A/B across classes, never `inherited`, `external` or `invalidated`.
- Same `methodology_id` (or ids that list each other in `comparable_with`), same hardware, model artifact, workload and statistic.
- Fields that vary only by nature (`date`, `ledger_id`, `evidence`, `class_reason`, `limitations`) are ignored; any other differing field counts as a second variable and **voids** the comparison.
- One pair of single-run numbers is an observation, not a significance test. Do not report a speed-up that is smaller than the run-to-run noise of the methodology.

The public `ledger compare` command (v0.3 development branch, not yet released) enforces these rules mechanically and refuses with the list of extra differing fields.

`invalidated` entries are never comparable with anything.

## License and attribution

- **Dataset license: [CC BY 4.0](LICENSE-CC-BY-4.0.txt)** (https://creativecommons.org/licenses/by/4.0/) for the data files in this directory (`ledger.jsonl`, `methodologies.json`) and this card, covering the original benchmark measurements the maintainer has the rights to license. **Software in this repository stays MIT.** Attribution: "InferenceBench contributors, consolidated benchmark ledger (2026-12-06), InferenceBench repository (link to this directory)". CC BY 4.0 grants rights only in what the licensor owns: it does not license model weights, engine code, or third-party trademarks, and it does not make any entry independently reproduced.
- **Original measurements** are the maintainer's. **Third-party figures were removed:** four earlier `external` entries (a publisher's DFlash2/MTP set, an Unsloth decode figure, a vendor documentation claim and an earlier Inkling-on-Basalt reference) cited only lines in private project notes. A check of the public Basalt repository (MIT) confirmed the engine and supported models but none of those specific figures, so they could not be tied to a verifiable public citation and were excluded rather than redistributed. The private ledger still holds them.
- **Inherited** entries (2) quote the maintainer's own handoff documents and relay results from a peer system the maintainer operates; they are covered by the same license, and are not independently verifiable from this dataset.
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
- `inherited` rows are citations, not measurements made here.
- `invalidated` rows are deliberately retained so nobody re-imports failed or mislabelled runs as good data.
- Single machine, single maintainer, one window (2026-11-18 … 2026-12-06). Do not compare absolute
  values across machines.
- Absence of an entry is not a negative result: many model configurations were never benchmarked.
