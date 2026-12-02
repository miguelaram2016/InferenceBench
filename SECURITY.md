# Security policy

InferenceBench is an **alpha** research tool. It has had two read-only AI-assisted reviews and no independent human audit (`docs/REVIEWS.md`).

## Report a vulnerability
Use GitHub's private reporting: **Security -> Report a vulnerability** on this repository. Please do not open a public issue for anything exploitable. This is a one-person project: expect an acknowledgement within about a week, no SLA.

## What to be careful about
- **`python_exec` grading runs model-generated code.** It is disabled by default. `container` mode (Docker, no network, read-only, dropped caps) is the only mode with isolation, and it is validated on Windows/Docker Desktop only. `trusted` mode has **no** filesystem or network limits; use it only on a disposable machine.
- **`fetch` and `pack` are experimental** and refuse to run without `IB_EXPERIMENTAL=1`. They trust remote range responses; do not point them at untrusted servers.
- **Raw run output can contain your prompts and model outputs.** Run directories are private by default. Before sharing results, use `inferencebench export` (allowlist + leak scan) and read the output yourself. A clean `inferencebench scan` is data minimisation, not proof that no secret is present.
- **API keys** are read from an environment variable (`IB_API_KEY` or the config's `api_key_env`), never from the config file. Do not commit keys; report any key you find in this repository.

## Scope
In scope: the Rust binaries and `reference/python` helpers in this repository. Out of scope: the inference servers it benchmarks, Docker, third-party crates (report those upstream).
