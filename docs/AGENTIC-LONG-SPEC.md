# Spec: `hermes-long`, the longer agentic suite (NOT IMPLEMENTED)

Status: requirements only, written by the Study session for the InferenceBench lead. It is deliberately separate from `hermes-short` (toolkits/hermes-suite): different suite id, own version line, never pooled in an aggregate. Do not extend `hermes-short` into this.

## Why a second suite
`hermes-short` trials last 4-15 s, touch a few files, and the model is its own judge only through small checkers. It cannot show whether a model finishes a multi-hour-equivalent engineering job, recovers from its own wrong turns, or fakes success. Its `needle` task does not test long context at all (Hermes returns bounded file chunks).

## Requirements
1. **Real work**: repository changes across multiple files, debugging a non-obvious defect, multi-step planning with a written plan that must be followed, a refactor with behavior preserved. Fixture repos are generated or vendored, git-initialised, in a scratch directory per trial. Never a production project.
2. **Independent verification**: the agent never sees the verifier. A held-out test suite and a differential/behavior check run in a separate process after the trial, from a pristine copy of the verifier files whose hashes are recorded. Detect cheating: edits to visible tests, deleted tests, stubbed implementations, hard-coded expected outputs (a mutation or second-seed check), network calls. Verification result is recorded separately from the agent's own claim of success.
3. **Budgets as first-class parameters**: max turns, max wall seconds, max total tokens; record which budget ended a trial. Report completion at several budgets (see EVALUATION-CONCEPTS.md: truncation is not accuracy).
4. **Trial-level, repeated**: >= 5 sampled trials per task with seeds recorded; pass@1 with an interval, pass@k only if declared; paired comparisons between candidates on identical fixtures.
5. **Record format**: reuse `ib.record/1`, `kind = "agentic_task_trial"`, `suite = {id: "hermes-long", version}`. New metrics (numeric, missing when unavailable): `verification_passed` (0/1), `hidden_tests_passed`, `hidden_tests_total`, `regressions` (visible tests newly failing), `files_changed`, `diff_lines`, `turns`, `tokens_total`, `budget_exhausted` (0/1), `plan_steps_completed`, `plan_steps_total`, `unnecessary_tool_calls` (declared rule per task, not heuristic). Reuse the importer's trial envelope; add a `verification` object under `raw`.
6. **Harness independence**: the harness records Hermes version, toolset, system-prompt hash and context-compaction events (long runs hit compaction; it changes results). A harness that is not Hermes (a plain tool-loop) should be a second adapter so model effects and agent-framework effects can be separated.
7. **Resource safety**: runs on an isolated port, no production services touched, watcher/lease procedure documented, wall-clock and VRAM guards, abort on thermal or memory limits.
8. **Sanitization by construction**: fixtures contain no real paths, names or credentials; trial text is private by default and exported only through `export`.

## Suggested first tasks (design, not code)
| id | shape | verifier |
|---|---|---|
| `long-feature` | add a feature spanning 3-5 files in a 30-file repo with a changelog entry | hidden tests + a second-seed behavior check |
| `long-debug` | production-style failing integration test, root cause two layers down | hidden regression test + original failing test must pass without test edits |
| `long-plan` | multi-step migration with a written plan, checkpoints, and one deliberate dead end | plan-adherence check + final state tests |
| `long-refactor` | extract a module while preserving behavior | differential test against the original on generated inputs |

## Open design questions for the lead
- Fixture generation (seeded generators vs vendored small OSS repos with a license check).
- Whether the verifier runs in a container/VM or a locked-down Windows user.
- How to score partial completion without rewarding partial cheating.
- Cost envelope: a 5-trial x 4-task x 4-candidate matrix at ~10 min per trial is ~13 GPU hours.
