# Dataset: consolidated benchmark ledger (2026-12-06)

**What this is:** a sanitized `ib.ledger/1` export — 517 benchmark entries consolidated from many
separate measurement projects (Qwen4 Basalt, Qwen3.8/3.5 GGUF, Inkling, Inkblot, SmolVLM2 vision,
Jev-tiny / SmartTurn / Silero voice, storage-device latency) into one append-only, evidence-classed
store. Format spec: [`docs/LEDGER.md`](../../docs/LEDGER.md). **Every number carries its evidence
class and methodology id; numbers are comparable only inside one `methodology_id` and are never
ranked across methodologies.**

| | |
|---|---|
| Entries | 517 (measured 395, experimental 108, invalidated 8, external 4, inherited 2) |
| Methodologies | 86 ids defined, 71 with entries |
| Date range | 2026-11-18 … 2026-12-06 |
| Hardware | RTX 5090 32 GB (primary), RTX 3060 Ti 8 GB (secondary), CPU-only rows for voice/VAD; Windows 11 |
| `ledger.jsonl` sha256 | `680b3d02a437671610937b9f376e2d16d9c91a8c461a913131fd307dd180bfc1` |
| `methodologies.json` sha256 | `04246169f61c44dfad831b6f65209d036f37d2c89ebd2de88ad14e4906778782` |

## Evidence classes
- `measured` / `experimental` — a raw artifact exists on the importing machine and its sha256 is
  recorded in the entry's `evidence` array; the entry is only importable when that file is present.
- `inherited` — numbers quoted verbatim from a handoff or skill document whose raw artifacts live
  elsewhere; **not** independent production testing.
- `external` — third-party published figures, not re-measured.
- `invalidated` — kept for audit with a mandatory `invalidation` block (what broke and why).

## Reproduce
The dataset is plain JSONL and readable without any tooling. The importer
(`inferencebench ledger import|report|profile-evidence|export`) lives on the
`benchmark-ledger` branch of the maintainer's private repo; imports there are
compare-then-write: identical content = `unchanged`, a changed entry under a
stable `ledger_id` = refusal with the stored hash, so re-running a manifest is
safe.

```sh
inferencebench ledger import <manifest-dir> --out <store>
inferencebench ledger report <store> --markdown
inferencebench ledger profile-evidence <store> --out profile-evidence.json
inferencebench ledger export <store> --out <new-dir> --deny-file <private-words>
```

## Sanitization
Produced with `inferencebench ledger export` against the maintainer's deny list (account, host and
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
counts, metrics and the five evidence classes are unaffected by sanitization.

## Limitations
- Methodology-scoped: a decode number from one harness is not comparable with another harness's,
  even for the same model. Each entry names its `methodology_id` and `comparable_with` lives in
  `methodologies.json`.
- `inherited` and `external` rows are citations, not measurements made here.
- `invalidated` rows are deliberately retained: they record failed or mislabelled runs so nobody
  re-imports them as good data.
- Single-machine measurements; timings depend on the host and scheduler. Do not compare absolute
  values across machines.