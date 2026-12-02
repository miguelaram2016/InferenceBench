# Basalt-pack tooling — Rust port

`src/pack.rs` is a native Rust port of the Python reference `tools/basalt_pack/pack_tool.py`
and of Basalt's own MIT-licensed helpers `q8_0.py` / `model_file.py`
(Basalt, (c) 2026 Jesus Gulfo — attribution kept in the file's header and on each ported fn).

It is a module, not a binary: wire it in as `mod pack;` and call it from the CLI.
Dependencies used: `std`, `serde_json`, `sha2`, `half` (plus `anyhow` for errors) — no `memmap2`,
no Python at runtime. Nothing loads a whole pack into RAM: tensors are read by seeking, sections
are hashed in 64 MiB chunks, copies stream through a fixed buffer.

## Cargo.toml

One line was added to `[dependencies]`:

```diff
 anyhow = "1.0"
 clap = { version = "4.5", features = ["derive"] }
 futures-util = "0.3"
+half = "2"
```

`half` provides the float32 -> float16 conversion for the Q8_0 scale, so it matches numpy's
rounding exactly (the unit tests pin the edge cases). Until `mod pack;` is wired into
`src/main.rs` cargo reports `half` as an unused dependency — that warning goes away as soon as
the module is used. `Cargo.lock` picked up `half 2.7.1` (and its `crunchy`/`byteorder` deps).

## API

| fn | purpose |
|---|---|
| `Pack::open(path)` | parse the section table + the `meta` JSON `tensors` map |
| `Pack::read(name) -> Vec<u8>` | a tensor's bytes (ported from `q8_0.Pack.read`) |
| `Pack::pack_tensor_offset(name) -> u64` | absolute file offset of a tensor |
| `expected(tensor_dir, &Pack) -> BTreeMap<String, Vec<u8>>` | the bytes every edited tensor should have |
| `prove(pack, tensor_dir) -> (compared, identical, differing)` | read-only comparison of pack vs checkpoint |
| `verify(orig, patched, tensor_dir) -> bool` | changed set == edited set, bytes == expected, section digests ok |
| `patch_copy(src, dst, tensor_dir: Option, passes: Option<(n, mid[3])>) -> PatchReport` | copy + rewrite tensors + optionally set the pass count |
| `patch_copy_guarded(src, dst, tensor_dir, passes, write: bool) -> PatchReport` | the same behind the write gate — **this is what the CLI should call** |
| `rebuild_verify(spec_json, name, workdir, write: bool) -> bool` | build into a temp file, compare full-file sha256, delete the temp |
| `guard_dst(src, dst, write) -> Result<()>` | the write guards (no `--write`, dst exists, dst == src) |
| `quantize_q8_0`, `dequant_q8_0`, `bf16_bytes_to_f32`, `f32_to_bf16` | the codecs |
| `pack_name(key) -> (String, Form)` | checkpoint key -> pack tensor name + storage form |
| `section`, `section_digest`, `redigest`, `sha256_file` | section table helpers |

`rebuild_verify`'s spec JSON maps a pack name to
`{"src", "tensors", "delta", "passes", "mid", "sha256", "bytes"}` — the same shape the Python
`pack_tool.py` rebuild spec uses.

## Safety (mirrors the Python guards, enforced in code)

- the source is never opened for writing; `patch_copy` opens the source read-only and the
  destination read/write
- `guard_dst` refuses without an explicit write request, refuses an existing destination
  (never overwritten) and refuses a destination that resolves to the source. The CLI should call
  `patch_copy_guarded`, which applies that gate before copying.
- the source's size + mtime are re-checked after every patch and the run fails if they changed
- `rebuild_verify` deletes only the temp file it created (`<workdir>/_verify_<name>.tmp`)
- copies stream through a 64 MiB buffer

## Parity results (production packs are read-only; nothing under `<models-root>` was modified)

Pack `<models>/Inkling-2-Mini-NVFP4-q8.basalt`, base tensors
`<workspace>/study/models/base_t`:

```
PYTHON  prove: tensors compared 337  identical to pack 337  differ 0        wall 3.2s
RUST    prove: compared 337 identical 337 differ 0                          wall 3.7s
```

`expected()` over the edited tensors `<workspace>/study/models/study_t`:
**all 337 tensors are sha256-identical to the Python reference**.

Byte-identical rebuild-verify against recorded full-file sha256 values was demonstrated on private derived packs; those hashes and inputs are not published, so this part is **not reproducible from this repository**.

`verify()` on a patched copy: changed set == edited set (337), bytes == expected, every section
digest matches the header — all true.

## Running the parity tests

The unit tests live in `src/pack.rs` (`cargo test`); the parity tests in `tests/pack_parity.rs`
need the real packs, so they are opt-in:

```
IB_PACK_PARITY=1 cargo test --release --test pack_parity -- --nocapture --test-threads=1
```

`tests/pack_parity.rs` includes the module with `#[path = "../src/pack.rs"] mod pack;`, so it
needs no change to `src/main.rs`. Paths can be overridden with `IB_PACK`, `IB_TENSORS_BASE`,
`IB_TENSORS_EDIT`, `IB_SCRATCH`.

## Numerics

`quantize_q8_0` reproduces numpy exactly: float32 throughout, `d = amax/127` in float32,
`codes = floor(q+0.5)` / `ceil(q-0.5)` (C round-half-away-from-zero, as in the reference),
and the scale stored as float16 with numpy's float32->float16 rounding. The unit tests pin
this against constants generated by running the reference helpers on the same synthetic floats,
including the float16 rounding edge cases (overflow, subnormals, ties, NaN, inf).

## Deviations from the Python reference

- `Pack::open` requires version 2 (the reference also accepts a `versions` argument; only 2 is
  used here).
- `expected()` returns a `BTreeMap` (the Python dict is insertion-ordered); the *contents* are
  identical, the iteration order is sorted by tensor name.
- `prove()` returns `(compared, identical, differing_names)` instead of printing and returning
  a bool, so the caller can format the output.
- `verify()` additionally checks that the file size is unchanged (the Python version prints it
  but does not include it in the return value) and returns a bool.
- `patch_copy()` returns a `PatchReport` (tensors rewritten / total, gguf digest, pass info)
  instead of printing.
- `redigest()` was split: `section_digest()` computes a section's sha256 read-only,
  `redigest()` writes it back into the header. The reference's `redigest` always writes.
