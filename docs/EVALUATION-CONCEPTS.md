# Accuracy, truncation, reasoning efficiency and extra recursive computation

Four quantities that the Study study showed are routinely conflated. Report them separately.

| Quantity | Definition | Computed from | Failure mode if conflated |
|---|---|---|---|
| **Strict accuracy** | correct / N, where an unfinished answer counts as wrong | graded answers, `finish` reason | rewards short answers; punishes models that think longer than the cap |
| **Truncation rate** | fraction of answers that hit the token cap before finishing | `finish == length` / `completed == false` | invisible inside strict accuracy |
| **Accuracy among finished** | correct / answers that finished | same | ignores that a long-winded model finishes only its easy problems |
| **Reasoning efficiency** | correct answers per token and per second (e.g. correct per 1k generated tokens; wall seconds per correct answer) | tokens, wall time | a cheaper wrong answer is not efficient |
| **Additional recursive computation** | extra forward passes (loop count) and their cost: decode and prefill speed, VRAM, spec-decoding acceptance | engine metadata, server rows | counting passes as 'intelligence'; they are cost |

## Rules
1. **A single token cap is a confound, not a baseline.** Run at two or more caps; a gain that appears at a tight cap and vanishes at a larger one is a truncation effect. Always report truncation next to accuracy.
2. **Weight changes and extra passes are separate causes.** Test them in a matched grid (same base variant, same pass count): weights x passes. A control with the original weights at the same pass count is mandatory (here: original Inkling at 4 passes collapsed, so the baseline had to stay at 3).
3. **Match the base variant.** In the Hermes comparison the production candidate was Unbound Fast while the evaluated variants were patched from the Regular pack, so weights and variant were confounded. State it or fix it.
4. **Greedy repeats are not independent trials.** Use sampled trials for variance; paired tests (win/loss counts) for small gaps.
5. **Missing is not zero.** A metric an endpoint does not expose (cache reuse, reasoning tokens) is recorded as unavailable.
6. **Intelligence per unit computation** = correct answers per unit of a stated cost (wall seconds, generated tokens, joules if measured), at a stated budget, with variance. Do not average across budgets.
