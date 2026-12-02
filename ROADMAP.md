# Roadmap

Honest status, alpha. Nothing below "Planned" exists yet. Detail: `docs/ROADMAP.md`, `docs/KNOWN-LIMITATIONS.md`.

## Tested today (v0.2.0-alpha)
- Streaming runner for OpenAI-compatible endpoints against the synthetic `ib-mock` server (automated tests).
- Live protocol validation (maintainer machine, Windows, 2026-11-28) against llama.cpp, Basalt and tqserve; raw records are not published (see README).

## Next (help wanted)
1. **Linux and macOS**: get CI green, then run natively and fix what breaks.
2. **Re-validate live** after the SSE/worker optimisations (current live numbers pre-date them).
3. **More engines**: vLLM, SGLang, hosted OpenAI-compatible endpoints.
4. **Prometheus parser** for llama.cpp `/metrics`; AMD and Apple telemetry.
5. **`compare`**: paired run comparison with bootstrap intervals and refusal on mismatched model/context/sampling.
6. **Hardening**: strict-completion mode, total output/archive caps, protected grader harness.

## Planned / later
Suite files + matrix runner, dataset adapters (GSM8K/HumanEval slices supplied by the user), long-running agentic suite (`docs/AGENTIC-LONG-SPEC.md`, spec only), HTML report, un-gating `fetch`/`pack` after bounded, verified downloads.

## Not planned
Starting, stopping or tuning inference servers; hosting a public leaderboard.
