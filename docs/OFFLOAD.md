# Benchmarking SSD-backed / expert-offloaded models

For models whose weights do not fit RAM + VRAM (MoE expert offload, Engram/n-gram tables streamed from NVMe). Written from the
DeepSeek-V4.1-Flash-1214 UD-IQ1_M evaluation; nothing here is specific to that model.

## What to record (per run, beside the usual `ib.record/1` fields)
- **Placement**: which tensors live where (experts in host memory, table on NVMe), the GPU expert-cache size and CPU share, load mode
  (`mmap`, `dio`, pinned amount), thread count. If you keep results in an `ib.ledger/1`-style dataset ([format](LEDGER.md); the `ledger` CLI is not part of the public release), put it under `config.offload`.
- **Storage**: model size on disk, which shard is the table, device class. Never publish absolute paths.
- **Cold vs warm**: separate rows. Without an elevated cache flush the OS page cache stays warm, so say exactly what "cold" means
  (here: first inference after download, slot prompt cache empty). Do not claim a true cold-SSD number you did not force.
- **Resources**: use `inferencebench offload-summary <typeperf.csv> [--gpu-csv <nvidia-smi.csv>] [--json <new file>]`.
  It reports RAM-available minimum, pagefile peak, pages-input peak, process working-set peak, SSD read rate/latency over *active*
  samples only (> 50 MB/s, so idle time does not dilute them), VRAM/GPU-util/power peaks. A counter absent from the CSV is `null`, never 0.
- **End-to-end task time** next to tokens/s. Decode speed of an offloaded model depends on the *content* (routing locality):
  repetitive output ran ~2.5x faster than varied prose on the same server. One tokens/s number per model is not meaningful.

## Sampling recipe (Windows)
```
typeperf -si 1 "\Memory\Available MBytes" "\Paging File(_Total)\% Usage" "\Memory\Pages Input/sec" \
  "\PhysicalDisk(_Total)\Disk Read Bytes/sec" "\PhysicalDisk(_Total)\Avg. Disk sec/Read" "\Process(<server>)\Working Set" -o sys.csv -y
nvidia-smi --query-gpu=timestamp,memory.used,utilization.gpu,power.draw --format=csv,nounits -i 0 -l 1 -f gpu.csv
```

## Traps
- "Available MBytes" includes the standby cache. When a mapped model fills RAM it reads near zero without any paging; judge pressure
  by pagefile usage and pages-input together, not by available memory alone.
- A 53-token prompt reports a prompt rate ~20x lower than a 3-14K prompt (per-batch expert uploads dominate). Report prefill at
  the prompt length you care about.
- A cache size that fits idle VRAM can still fail once compute buffers and the desktop's share are added (CUDA OOM at load): leave
  ~4 GiB of a 32 GiB card.
- Sweep the cache size and the CPU share of misses on your own hardware; a nonzero CPU share was clearly slower here.
- Do not compare against Hermes-driven suites (hermes-short) unless the same suite ran on the candidate; direct-API tasks are a
  different methodology; say so in the methodology note (`not_comparable_with` in the ledger format).
