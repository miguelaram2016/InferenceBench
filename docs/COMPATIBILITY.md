# Runtime compatibility matrix

> **v0.2.0 status:** the live runs below pre-date the SSE/worker optimisations and the review fixes (Basalt and tqserve were validated on commits up to `aaccfc7`; llama.cpp once more co-resident on the final stack for decode-bias only). They validate the tool's protocol handling per runtime, **not** the final binary against these runtimes. Windows x86-64 only; Linux/macOS unvalidated.


"Validated" = a controlled run on 2026-11-28 on an isolated scratch port with a throwaway key, using `examples/live-*.json`. Production (`:18080`, GamingMode watcher) was never touched; the watcher stayed `manual-off`; each scratch server was stopped afterwards and GPU memory returned to its idle baseline.

| Runtime | Validated build | Streaming + reasoning parse | Usage/cached tokens | Server `timings` | Draft/spec metrics | Native metrics | Tools | Cancel + recovery | Errors (401, unreachable, timeout) | Status |
|---|---|---|---|---|---|---|---|---|---|---|
| llama.cpp `llama-server` | b12600 (29b52d398), Qwen3.5-9B Q4_K_M, RTX 3060 Ti | yes | yes (`cached_tokens`) | yes (prefill/decode tps) | not exercised (no draft model) | `/props`, Prometheus `/metrics` (probed, not parsed) | yes | yes | yes | **validated** |
| Basalt | 0.5.6 (1e205ae87c), Inkling-2-Mini Unbound-Fast NVFP4, RTX 5090, 32K ctx | yes (`reasoning_content`, keep-alive comments ignored) | yes | yes | yes, via `/metrics` `requests` rows (`drafts_offered/accepted`) | JSON `/metrics` (`native` config) | yes | yes | yes | **validated** |
| tqserve | engine 51dab42, Qwen3.8-27B Q4 + DFlash2 draft, RTX 5090, 32K ctx | yes (no reasoning stream with `--reasoning off`) | usage yes; **no `cached_tokens`** (cache = unavailable) | yes, incl. `draft_n`/`draft_n_accepted` | yes, per request | none (`/props`, `/metrics`, `/slots` return 404); `/health` needs the API key | yes | yes | yes | **validated** |
| vLLM, SGLang, any other OpenAI-compatible server | - | protocol only | - | - | - | - | - | - | - | **planned** (not run) |
| Remote/hosted endpoints | - | same protocol | - | - | - | - | - | - | - | **planned**; `api_key_env` supported, telemetry is client-host only |

Numbers from these runs (decode, TTFT, cache, acceptance, checks) are produced by `scripts/validation_table.py`; they are validation evidence for the *tool*, not a runtime ranking (different models, GPUs and context sizes).

| run | client decode tok/s (200-token chat, n) | server decode tok/s | client/server | request tok/s | cold TTFT -> warm TTFT at largest level (cached/prompt tokens) | draft acceptance (server-reported) | checks passed/expected (math, json, code, tool-call) | cancel follow-up ok |
|---|---|---|---|---|---|---|---|---|
| llama.cpp b12600 / Qwen3.5-9B Q4_K_M / RTX 3060 Ti | 67.5 (n=6) | 66.9 | 1.008 | 65.1 | 3475.7 ms -> 75.7 ms (7918/7922) | n/a | 2/4, 2/2, 1/1, 3/3 | True |
| Basalt 0.5.6 / Inkling-2-Mini Unbound-Fast / RTX 5090 | 332.4 (n=6) | 328.8 | 1.011 | 324.0 | 1513.0 ms -> 148.0 ms (23775/23776) | 0.55 | 4/4, 2/2, 1/1, 3/3 | True |
| tqserve 51dab42 / Qwen3.8-27B Q4 + DFlash2 / RTX 5090 | 193.4 (n=6) | 193.4 | 1.000 | 190.4 | 7126.4 ms -> 39.1 ms (cache info unavailable/23924) | 0.26 | 2/4, 2/2, 1/1, 3/3 | True |

The 2/4 math results on llama.cpp and tqserve are the pens word problem answered "14" (wrong); the grader extracted exactly that number from the raw output. That is a model error, not a harness error.

## Reproduce (each runtime) - Rust tools only

```sh
cargo build --release --bins
# copy examples/scratch.example.json to scratch.json and fill in your paths (llama / basalt / tqserve recipes)
./target/release/ib-scratch --config scratch.json start llama 16384        # or: start basalt 32768 | start tqserve 32768   (prints the throwaway key file)
export IB_API_KEY="$(cat <printed key file>)"
./target/release/inferencebench run --config examples/live-openai-compat.json --out data/runs/llama-run   # live-basalt.json / live-tqserve.json
./target/release/inferencebench report data/runs/llama-run                 # add --markdown for the table above
./target/release/ib-scratch --config scratch.json stop llama               # then confirm GPU memory is back to idle
```
Hardware-dependent: the configs name this machine's model paths, ports and GPU indices; edit them. Results are private (`data/` is gitignored). The three validated runs above were produced with the earlier Python launcher; the Rust `ib-scratch` was verified separately on llama.cpp (start, health, stop) and a Rust-only re-run of Basalt/tqserve is **pending**: its approval prompt timed out and was treated as a refusal.

## llama.cpp on the latest native stack (2026-11-28, co-resident run)
Same llama.cpp b12600 + Qwen3.5-9B Q4_K_M, isolated to the RTX 3060 Ti with `CUDA_VISIBLE_DEVICES=1` while a production Basalt instance held the RTX 5090 (5090 memory unchanged at 22.76 GB before/during/after; production health stayed ok). **Co-resident workload test: CPU/RAM were shared with production, so it is not comparable to the idle baselines for latency or CPU.** Build under test: after the typed SSE parse and 1-worker default (`aaccfc7` + later commits). python_exec was skipped (disabled by default).
| run | client decode | server decode | ratio | cold -> warm TTFT (cached/total tokens) | checks | cancel recovery |
|---|---|---|---|---|---|---|
| earlier (Python-launched, idle) | 67.5 | 66.9 | 1.008 | 3476 -> 76 ms (7918/7922) | 2/4, 2/2, 1/1, 3/3 | ok |
| latest stack (co-resident) | 66.9 | 66.4 | 1.008 | 3446 -> 77 ms (7918/7922) | 2/4, 2/2, skipped, 3/3 | ok |
Measurement accuracy unchanged (ratio 1.008 both). NVML on the 3060 Ti: ~5.45 GB VRAM mean, ~196 W, 66 C, 94% util. The 2/4 math miss is the same model error as before.
