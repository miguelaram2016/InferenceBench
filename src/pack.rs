#![allow(clippy::excessive_precision, clippy::approx_constant)] // float constants must match the Python reference bit for bit
//! Native Rust port of the Basalt-pack tooling.
//!
//! Ported from the Python reference `tools/basalt_pack/pack_tool.py` and from Basalt's own
//! MIT-licensed helpers `q8_0.py` / `model_file.py` (Basalt, (c) 2026 Jesus Gulfo) — see the
//! attribution comments on the individual functions below.
//!
//! Nothing here loads a whole pack into RAM: tensors are read by seeking, sections are hashed
//! in 64 MiB chunks, and copies stream through a fixed buffer.

use anyhow::{anyhow, bail, Context, Result};
use half::f16;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"BASALTMF";
const VERSION: u32 = 2;
const HEADER_BYTES: usize = 64 << 10; // bytes reserved for the header + section table
const HEADER_SIZE: usize = 64; // struct.Struct("<8sIIQ40s")
const ENTRY_SIZE: usize = 128; // struct.Struct("<64sQQ32s16s")
const COPY_CHUNK: usize = 64 << 20; // 64 MiB, same as Basalt's COPY_CHUNK
pub const QK: usize = 32; // values per Q8_0 block
pub const BLOCK_BYTES: usize = 34; // 2-byte fp16 scale + 32 int8 codes

/// How a checkpoint tensor is stored in the pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// ggml Q8_0 blocks (quantized from the checkpoint's float values)
    Q8,
    /// raw float32
    F32,
    /// raw bfloat16
    Bf16,
    /// the shared cross-pass queries; not a pack tensor on its own
    Stack,
}

/// One entry of the pack's section table.
#[derive(Debug, Clone)]
pub struct Section {
    pub offset: u64,
    pub size: u64,
    pub digest: [u8; 32],
}

/// A tensor as described by the pack's `meta` JSON.
#[derive(Debug, Clone, Copy)]
pub struct TensorMeta {
    /// size in bytes
    pub bytes: u64,
    /// offset inside the `gguf` section
    pub offset: u64,
}

/// A `.basalt` pack opened for reading.
pub struct Pack {
    path: PathBuf,
    pub sections: BTreeMap<String, Section>,
    pub tensors: BTreeMap<String, TensorMeta>,
    gguf_off: u64,
}

impl Pack {
    /// Open a pack: parse the section table and the `meta` JSON's `tensors` map.
    ///
    /// Mirrors Basalt's `model_file.ModelFile` + `q8_0.Pack` (MIT, (c) 2026 Jesus Gulfo).
    pub fn open(path: &Path) -> Result<Pack> {
        let mut f = File::open(path).with_context(|| format!("open {}", path.display()))?;
        let mut head = vec![0u8; HEADER_BYTES];
        f.read_exact(&mut head)
            .with_context(|| format!("read header of {}", path.display()))?;
        if &head[0..8] != MAGIC {
            bail!("{}: not a .basalt model file", path.display());
        }
        let version = u32::from_le_bytes(head[8..12].try_into()?);
        if version != VERSION {
            bail!(
                "{}: .basalt version {}, this build reads version {VERSION}",
                path.display(),
                version
            );
        }
        let nsec = u32::from_le_bytes(head[12..16].try_into()?) as usize;
        let file_bytes = u64::from_le_bytes(head[16..24].try_into()?);
        let on_disk = f.metadata()?.len();
        if on_disk < file_bytes {
            bail!(
                "{}: truncated ({on_disk} of {file_bytes} bytes)",
                path.display()
            );
        }
        let mut sections: BTreeMap<String, Section> = BTreeMap::new();
        for i in 0..nsec {
            let e = &head[HEADER_SIZE + i * ENTRY_SIZE..HEADER_SIZE + (i + 1) * ENTRY_SIZE];
            let name = String::from_utf8(trim_nul(&e[0..64]))
                .with_context(|| format!("section {i} name is not utf-8"))?;
            let mut digest = [0u8; 32];
            digest.copy_from_slice(&e[80..112]);
            sections.insert(
                name,
                Section {
                    offset: u64::from_le_bytes(e[64..72].try_into()?),
                    size: u64::from_le_bytes(e[72..80].try_into()?),
                    digest,
                },
            );
        }
        let gguf = sections
            .get("gguf")
            .ok_or_else(|| anyhow!("{}: no gguf section", path.display()))?;
        let gguf_off = gguf.offset;
        let meta = sections
            .get("meta")
            .ok_or_else(|| anyhow!("{}: no meta section", path.display()))?;
        let meta_bytes = read_range(&mut f, meta.offset, meta.size)?;
        let meta_json: Value = serde_json::from_slice(&meta_bytes).context("parse meta JSON")?;
        let tensors_json = meta_json
            .get("tensors")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow!("meta JSON has no tensors map"))?;
        let mut tensors = BTreeMap::new();
        for (name, t) in tensors_json {
            let bytes = t
                .get("bytes")
                .and_then(Value::as_u64)
                .ok_or_else(|| anyhow!("tensor {name}: no bytes"))?;
            let offset = t
                .get("offset")
                .and_then(Value::as_u64)
                .ok_or_else(|| anyhow!("tensor {name}: no offset"))?;
            tensors.insert(name.clone(), TensorMeta { bytes, offset });
        }
        Ok(Pack {
            path: path.to_path_buf(),
            sections,
            tensors,
            gguf_off,
        })
    }

    /// Read a tensor's bytes (ported from Basalt's `q8_0.Pack.read`, MIT, (c) 2026 Jesus Gulfo).
    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        let t = self
            .tensors
            .get(name)
            .ok_or_else(|| anyhow!("pack has no tensor {name}"))?;
        let mut f = File::open(&self.path)?;
        let mut buf = vec![0u8; t.bytes as usize];
        f.seek(SeekFrom::Start(self.gguf_off + t.offset))?;
        f.read_exact(&mut buf)?;
        Ok(buf)
    }

    /// Absolute file offset of a tensor (ported from Basalt's `q8_0.Pack.pack_tensor_offset`).
    pub fn pack_tensor_offset(&self, name: &str) -> Result<u64> {
        let t = self
            .tensors
            .get(name)
            .ok_or_else(|| anyhow!("pack has no tensor {name}"))?;
        Ok(self.gguf_off + t.offset)
    }
}

/// Read `len` bytes at `off` from an open file.
fn read_range(f: &mut File, off: u64, len: u64) -> Result<Vec<u8>> {
    let mut buf = vec![0u8; len as usize];
    f.seek(SeekFrom::Start(off))?;
    f.read_exact(&mut buf)?;
    Ok(buf)
}

/// Trim trailing NULs from a fixed-size name field, like Python's `bytes.rstrip(b"\0")`.
fn trim_nul(raw: &[u8]) -> Vec<u8> {
    let end = raw.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    raw[..end].to_vec()
}

// ------------------------------------------------------------------ codecs
//
// The three functions below are ports of Basalt's `q8_0.py` helpers (MIT, (c) 2026 Jesus Gulfo).
// They reproduce numpy's arithmetic exactly: float32 throughout, numpy's float32->float16
// rounding for the scale, and numpy's float32->int8 truncation for the codes.

/// ggml `quantize_row_q8_0_ref`: amax/127 scale stored as fp16, codes = roundf(x/d)
/// (C round-half-away-from-zero, exactly as Basalt's reference implements it).
pub fn quantize_q8_0(values: &[f32]) -> Result<Vec<u8>> {
    if !values.len().is_multiple_of(QK) {
        bail!("q8_0 needs a multiple of {QK} values, got {}", values.len());
    }
    let mut out = vec![0u8; values.len() / QK * BLOCK_BYTES];
    for (b, blk) in values.chunks(QK).enumerate() {
        let mut amax = 0.0f32;
        for &v in blk {
            let a = v.abs();
            if a.is_nan() || a > amax {
                amax = a; // numpy's max propagates NaN
            }
        }
        let d = amax / 127.0f32;
        let id = if d > 0.0 { 1.0f32 / d } else { 0.0f32 };
        let o = b * BLOCK_BYTES;
        for (i, &v) in blk.iter().enumerate() {
            let q = v * id;
            // numpy: np.where(q >= 0, np.floor(q + 0.5), np.ceil(q - 0.5)).astype(np.int8)
            let code = if q >= 0.0 {
                (q + 0.5).floor()
            } else {
                (q - 0.5).ceil()
            };
            out[o + 2 + i] = (code as i32 as u32 & 0xff) as u8;
        }
        let d16 = f16::from_f32(d);
        out[o..o + 2].copy_from_slice(&d16.to_bits().to_le_bytes());
    }
    Ok(out)
}

/// Expand bfloat16 (high 16 bits of float32) to float32.
pub fn bf16_bytes_to_f32(raw: &[u8]) -> Vec<f32> {
    raw.as_chunks::<2>()
        .0
        .iter()
        .map(|c| f32::from_bits((u16::from_le_bytes([c[0], c[1]]) as u32) << 16))
        .collect()
}

/// Round-to-nearest-even float32 -> bfloat16, returned as float32 (as Basalt's reference does).
pub fn f32_to_bf16(values: &[f32]) -> Vec<f32> {
    values
        .iter()
        .map(|&x| {
            let u = x.to_bits() as u64;
            let r = (u + (((u >> 16) & 1) + 0x7FFF)) & 0xFFFF_FFFF;
            f32::from_bits((r & 0xFFFF_0000) as u32)
        })
        .collect()
}

/// ggml block_q8_0 -> float32, in file order (ne0 fastest).
pub fn dequant_q8_0(raw: &[u8]) -> Result<Vec<f32>> {
    if !raw.len().is_multiple_of(BLOCK_BYTES) {
        bail!("q8_0 block size mismatch: {} bytes", raw.len());
    }
    let mut out = Vec::with_capacity(raw.len() / BLOCK_BYTES * QK);
    for b in raw.as_chunks::<BLOCK_BYTES>().0 {
        let scale = f16::from_bits(u16::from_le_bytes([b[0], b[1]])).to_f32();
        for &c in &b[2..] {
            out.push(c as i8 as f32 * scale);
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------ naming
//
// Ported from pack_tool.py's LAYER table and pack_name().
fn layer_map(suffix: &str) -> Option<(&'static str, Form)> {
    Some(match suffix {
        "attn.wq_du.weight" => ("attn_q.weight", Form::Q8),
        "attn.wk_dv.weight" => ("attn_k.weight", Form::Q8),
        "attn.wv_dv.weight" => ("attn_v.weight", Form::Q8),
        "attn.gate_attn.weight" => ("attn_gate.weight", Form::Q8),
        "attn.wo_ud.weight" => ("attn_output.weight", Form::Q8),
        "attn_sconv.weight" => ("attn_post_conv.weight", Form::F32),
        "mlp_sconv.weight" => ("ffn_post_conv.weight", Form::F32),
        "mlp.gate.weight" => ("ffn_gate_inp.weight", Form::F32),
        "controllers.attn.down_weight" => ("loop_q_ctrl_down.weight", Form::Bf16),
        "controllers.attn.gain_weight" => ("loop_q_ctrl_gain.weight", Form::Bf16),
        "controllers.attn.forget_weight" => ("loop_q_ctrl_forget.weight", Form::Bf16),
        "controllers.k.down_weight" => ("loop_k_ctrl_down.weight", Form::Bf16),
        "controllers.k.gain_weight" => ("loop_k_ctrl_gain.weight", Form::Bf16),
        "controllers.k.forget_weight" => ("loop_k_ctrl_forget.weight", Form::Bf16),
        "controllers.v.down_weight" => ("loop_v_ctrl_down.weight", Form::Bf16),
        "controllers.v.gain_weight" => ("loop_v_ctrl_gain.weight", Form::Bf16),
        "controllers.v.forget_weight" => ("loop_v_ctrl_forget.weight", Form::Bf16),
        "controllers.mlp.down_weight" => ("loop_ffn_ctrl_down.weight", Form::Bf16),
        "controllers.mlp.gain_weight" => ("loop_ffn_ctrl_gain.weight", Form::Bf16),
        "controllers.mlp.forget_weight" => ("loop_ffn_ctrl_forget.weight", Form::Bf16),
        _ => return None,
    })
}

/// Checkpoint key -> (pack tensor name, storage form). Ported from pack_tool.py's `pack_name`.
pub fn pack_name(key: &str) -> Result<(String, Form)> {
    if let Some(rest) = key.strip_prefix("model.llm.layers.") {
        let (num, suffix) = rest
            .split_once('.')
            .ok_or_else(|| anyhow!("bad layer key {key}"))?;
        if num.is_empty() || !num.bytes().all(|c| c.is_ascii_digit()) {
            bail!("bad layer index in {key}");
        }
        let (name, form) =
            layer_map(suffix).ok_or_else(|| anyhow!("unknown layer tensor {suffix}"))?;
        return Ok((format!("blk.{num}.{name}"), form));
    }
    if let Some(rest) = key.strip_prefix("model.llm.attn_res.") {
        if rest == "output_query" {
            return Ok(("output_res_query.weight".to_string(), Form::F32));
        }
        for (tag, tmpl) in [
            ("attn_queries.", "blk.{}.attn_res_query.weight"),
            ("mlp_queries.", "blk.{}.ffn_res_query.weight"),
        ] {
            if let Some(num) = rest.strip_prefix(tag) {
                let i: u32 = num
                    .parse()
                    .with_context(|| format!("bad query index in {key}"))?;
                let idx = if tag == "attn_queries." { i + 1 } else { i };
                return Ok((tmpl.replace("{}", &idx.to_string()), Form::F32));
            }
        }
    }
    if key.starts_with("model.llm.middle_cycle_cross_pass") {
        return Ok(("STACK".to_string(), Form::Stack));
    }
    bail!("unknown checkpoint key {key}")
}

// ------------------------------------------------------------------ expected bytes

fn is_bf16_dtype(dt: &str) -> bool {
    dt == "BF16" || dt == "bfloat16"
}

fn decode_f32(raw: &[u8], dtype: &str) -> Result<Vec<f32>> {
    if is_bf16_dtype(dtype) {
        if !raw.len().is_multiple_of(2) {
            bail!("bf16 data has an odd length: {}", raw.len());
        }
        return Ok(bf16_bytes_to_f32(raw));
    }
    if !raw.len().is_multiple_of(4) {
        bail!("f32 data has a bad length: {}", raw.len());
    }
    Ok(raw
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect())
}

fn f32_to_le_bytes(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

/// The bytes every edited checkpoint tensor should have in the pack.
///
/// Ported from pack_tool.py's `expected()`: checkpoint tensors from `<dir>/_manifest.json` plus
/// `<key>.bin`; Q8 -> quantize_q8_0 of the float values (bf16 -> f32 first), F32 -> '<f4' bytes,
/// BF16 -> raw bytes; the cross-pass queries are stacked into `blk.{6+i}.loop_msg_query.weight`.
pub fn expected(tensor_dir: &Path, pack: &Pack) -> Result<BTreeMap<String, Vec<u8>>> {
    let man_bytes = fs::read(tensor_dir.join("_manifest.json"))
        .with_context(|| format!("read {}", tensor_dir.join("_manifest.json").display()))?;
    let man: Value = serde_json::from_slice(&man_bytes).context("parse _manifest.json")?;
    let man = man
        .as_object()
        .ok_or_else(|| anyhow!("_manifest.json is not an object"))?;
    let dtype_of = |k: &str| -> Result<String> {
        man.get(k)
            .and_then(|v| v.get("dtype"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| anyhow!("manifest entry {k} has no dtype"))
    };
    let mut out: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for key in man.keys() {
        let (name, form) = pack_name(key)?;
        if form == Form::Stack {
            continue;
        }
        let raw = fs::read(tensor_dir.join(format!("{key}.bin")))
            .with_context(|| format!("read {key}.bin"))?;
        let dt = dtype_of(key)?;
        let bytes = match form {
            Form::Bf16 => raw,
            Form::F32 => {
                if is_bf16_dtype(&dt) {
                    f32_to_le_bytes(&decode_f32(&raw, &dt)?)
                } else {
                    raw
                }
            }
            Form::Q8 => {
                let vals = decode_f32(&raw, &dt)?;
                quantize_q8_0(&vals)?
            }
            Form::Stack => unreachable!(),
        };
        out.insert(name, bytes);
    }
    // The shared cross-pass queries: stack q/kv pairs into the per-layer message queries.
    let qk = [
        "model.llm.middle_cycle_cross_pass_queries",
        "model.llm.middle_cycle_cross_pass_kv_queries",
    ];
    let mut rows = [Vec::new(), Vec::new()];
    for (i, key) in qk.iter().enumerate() {
        let raw = fs::read(tensor_dir.join(format!("{key}.bin")))
            .with_context(|| format!("read {key}.bin"))?;
        let vals = decode_f32(&raw, &dtype_of(key)?)?;
        if vals.len() != 24 * 2304 {
            bail!("{key}: expected 24x2304 values, got {}", vals.len());
        }
        rows[i] = vals;
    }
    let (q, kv) = (&rows[0], &rows[1]);
    for i in 0..12 {
        let mut v = Vec::with_capacity(4 * 2304);
        v.extend_from_slice(&q[2 * i * 2304..(2 * i + 1) * 2304]);
        v.extend_from_slice(&kv[2 * i * 2304..(2 * i + 1) * 2304]);
        v.extend_from_slice(&kv[(2 * i + 1) * 2304..(2 * i + 2) * 2304]);
        v.extend_from_slice(&q[(2 * i + 1) * 2304..(2 * i + 2) * 2304]);
        out.insert(
            format!("blk.{}.loop_msg_query.weight", 6 + i),
            f32_to_le_bytes(&v),
        );
    }
    for (name, bytes) in &out {
        let t = pack
            .tensors
            .get(name)
            .ok_or_else(|| anyhow!("pack has no tensor {name}"))?;
        if t.bytes != bytes.len() as u64 {
            bail!("{name}: expected {} bytes, got {}", t.bytes, bytes.len());
        }
    }
    Ok(out)
}

/// Do the transformed checkpoint tensors equal the pack's bytes?
///
/// Returns (compared, identical, differing tensor names). Ported from pack_tool.py's `prove`.
pub fn prove(pack: &Path, tensor_dir: &Path) -> Result<(usize, usize, Vec<String>)> {
    let p = Pack::open(pack)?;
    let exp = expected(tensor_dir, &p)?;
    let mut bad = Vec::new();
    for (name, bytes) in &exp {
        if p.read(name)? != *bytes {
            bad.push(name.clone());
        }
    }
    Ok((exp.len(), exp.len() - bad.len(), bad))
}

/// Verify a patched pack against the original and the expected bytes.
///
/// Checks that the changed tensors are exactly the edited set, that they hold the expected
/// bytes, and that every section's sha256 still matches the digest stored in the header.
/// Ported from pack_tool.py's `verify` (which additionally reports the size equality).
pub fn verify(orig: &Path, patched: &Path, tensor_dir: &Path) -> Result<bool> {
    let po = Pack::open(orig)?;
    let pn = Pack::open(patched)?;
    let exp = expected(tensor_dir, &pn)?;
    // every tensor of the patched pack, exactly as the Python reference does
    let mut changed: BTreeSet<String> = BTreeSet::new();
    for t in pn.tensors.keys() {
        if po.read(t)? != pn.read(t)? {
            changed.insert(t.clone());
        }
    }
    let edited: BTreeSet<String> = exp.keys().cloned().collect();
    let set_ok = changed == edited;
    let mut bytes_ok = true;
    for (name, want) in &exp {
        if pn.read(name)? != *want {
            bytes_ok = false;
            break;
        }
    }
    let size_ok = fs::metadata(orig)?.len() == fs::metadata(patched)?.len();
    let mut bad = Vec::new();
    {
        let mut f = File::open(patched)?;
        for (name, sec) in &pn.sections {
            let got = section_digest_bytes(&mut f, name)?;
            if got != sec.digest {
                bad.push(name.clone());
            }
        }
    }
    Ok(set_ok && bytes_ok && size_ok && bad.is_empty())
}

// ------------------------------------------------------------------ safety guards

/// Guard a destination before writing it: never without an explicit write request, never over
/// an existing file, never resolving to the source. Ported from pack_tool.py's `guard_dst`.
pub fn guard_dst(src: &Path, dst: &Path, write: bool) -> Result<()> {
    if !write {
        bail!("refusing to write without --write");
    }
    // symlink_metadata sees a dangling symlink that exists() would call absent (File::create would then write through it)
    if dst.symlink_metadata().is_ok() {
        bail!("dst already exists, never overwritten: {}", dst.display());
    }
    if resolve(dst) == resolve(src) {
        bail!("dst resolves to src");
    }
    Ok(())
}

/// `os.path.realpath`-like resolution that also works for paths that do not exist yet.
fn resolve(p: &Path) -> PathBuf {
    if let Ok(c) = p.canonicalize() {
        return c;
    }
    match (p.parent(), p.file_name()) {
        (Some(parent), Some(name)) => match parent.canonicalize() {
            Ok(c) => c.join(name),
            Err(_) => p.to_path_buf(),
        },
        _ => p.to_path_buf(),
    }
}

/// (size, mtime in ns) — the fingerprint used to prove the source was not touched.
fn stat_sig(p: &Path) -> Result<(u64, u128)> {
    let m = fs::metadata(p)?;
    let mt = m.modified()?;
    let ns = mt
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Ok((m.len(), ns))
}

/// sha256 of a whole file, streamed.
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; COPY_CHUNK];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}

/// Find a section in an open pack file. Ported from pack_tool.py's `section`.
pub fn section(f: &mut File, name: &str) -> Result<(usize, u64, u64)> {
    let mut head = vec![0u8; HEADER_BYTES];
    f.seek(SeekFrom::Start(0))?;
    f.read_exact(&mut head)?;
    let nsec = u32::from_le_bytes(head[12..16].try_into()?) as usize;
    for i in 0..nsec {
        let e = &head[HEADER_SIZE + i * ENTRY_SIZE..HEADER_SIZE + (i + 1) * ENTRY_SIZE];
        let nm = trim_nul(&e[0..64]);
        if nm == name.as_bytes() {
            return Ok((
                i,
                u64::from_le_bytes(e[64..72].try_into()?),
                u64::from_le_bytes(e[72..80].try_into()?),
            ));
        }
    }
    bail!("no section named {name}")
}

/// Recompute a section's sha256 without touching the file. Read-only.
pub fn section_digest(f: &mut File, name: &str) -> Result<String> {
    Ok(section_digest_bytes(f, name)?
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// The raw sha256 of a section, computed by streaming it in 64 MiB chunks.
fn section_digest_bytes(f: &mut File, name: &str) -> Result<Vec<u8>> {
    let (_, off, size) = section(f, name)?;
    let mut h = Sha256::new();
    let mut left = size;
    f.seek(SeekFrom::Start(off))?;
    let mut buf = vec![0u8; COPY_CHUNK];
    while left > 0 {
        let want = left.min(COPY_CHUNK as u64) as usize;
        f.read_exact(&mut buf[..want])?;
        h.update(&buf[..want]);
        left -= want as u64;
    }
    Ok(h.finalize().to_vec())
}

/// Recompute a section's sha256 and write it back into the header. Ported from `redigest`.
pub fn redigest(f: &mut File, name: &str) -> Result<String> {
    let (i, _, _) = section(f, name)?;
    let digest = section_digest_bytes(f, name)?;
    f.seek(SeekFrom::Start((HEADER_SIZE + i * ENTRY_SIZE + 80) as u64))?;
    f.write_all(&digest)?;
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// What a `patch_copy` run did.
#[derive(Debug, Clone)]
pub struct PatchReport {
    pub tensors_rewritten: usize,
    pub tensors_total: usize,
    pub gguf_digest: String,
    pub passes: Option<PassReport>,
}

/// What a `passes` run set.
#[derive(Debug, Clone)]
pub struct PassReport {
    pub passes: u32,
    pub visits: u32,
    pub targets: [u32; 4],
}

/// Copy a pack and optionally rewrite its tensors and/or its pass count.
///
/// The source is never opened for writing and is re-checked afterwards (size + mtime) to prove
/// it was not touched. `dst` must not exist. Ported from pack_tool.py's `patch_copy`.
///
/// This is the unguarded primitive; the CLI should call `patch_copy_guarded` so that an
/// explicit write request is required.
pub fn patch_copy(
    src: &Path,
    dst: &Path,
    tensor_dir: Option<&Path>,
    passes: Option<(u32, [u32; 3])>,
) -> Result<PatchReport> {
    guard_dst(src, dst, true)?;
    let before = stat_sig(src)?;
    copy_streaming(src, dst)?;
    let mut report = PatchReport {
        tensors_rewritten: 0,
        tensors_total: 0,
        gguf_digest: String::new(),
        passes: None,
    };
    {
        let mut rw = OpenOptions::new().read(true).write(true).open(dst)?;
        if let Some(dir) = tensor_dir {
            let p = Pack::open(dst)?;
            let exp = expected(dir, &p)?;
            let mut changed = 0;
            for (name, bytes) in &exp {
                let off = p.pack_tensor_offset(name)?;
                rw.seek(SeekFrom::Start(off))?;
                let mut old = vec![0u8; bytes.len()];
                rw.read_exact(&mut old)?;
                if &old != bytes {
                    changed += 1;
                    rw.seek(SeekFrom::Start(off))?;
                    rw.write_all(bytes)?;
                }
            }
            report.tensors_rewritten = changed;
            report.tensors_total = exp.len();
            report.gguf_digest = redigest(&mut rw, "gguf")?;
            rw.flush()?;
            rw.sync_all()?;
        }
        if let Some((n, mid)) = passes {
            let visits = 6 + 12 * n + 6;
            let tgt = [mid[0], mid[1], mid[2], visits];
            let (_, off, size) = section(&mut rw, "meta")?;
            let b = read_range(&mut rw, off, size)?;
            let a = b"\"inkling2.loop.count\":3,";
            let r = format!("\"inkling2.loop.count\":{n},").into_bytes();
            let t0 = b"\"inkling2.dspark.target_layers\":[5,23,41,48]";
            let t1 = format!(
                "\"inkling2.dspark.target_layers\":[{},{},{},{}]",
                tgt[0], tgt[1], tgt[2], tgt[3]
            )
            .into_bytes();
            if a.len() != r.len() || t0.len() != t1.len() || count(&b, a) != 1 || count(&b, t0) != 1
            {
                bail!("meta not in expected 3-pass form / length");
            }
            let nb = replace(&b, a, &r);
            let nb = replace(&nb, t0, &t1);
            if nb.len() != b.len() {
                bail!("meta rewrite changed its length");
            }
            rw.seek(SeekFrom::Start(off))?;
            rw.write_all(&nb)?;
            redigest(&mut rw, "meta")?;
            rw.flush()?;
            rw.sync_all()?;
            report.passes = Some(PassReport {
                passes: n,
                visits,
                targets: tgt,
            });
        }
    }
    if stat_sig(src)? != before {
        bail!("SOURCE CHANGED during patch: investigate immediately");
    }
    Ok(report)
}

/// `patch_copy` behind the write gate: refuses unless the caller passed an explicit write
/// request. This is what the CLI should call.
pub fn patch_copy_guarded(
    src: &Path,
    dst: &Path,
    tensor_dir: Option<&Path>,
    passes: Option<(u32, [u32; 3])>,
    write: bool,
) -> Result<PatchReport> {
    guard_dst(src, dst, write)?;
    patch_copy(src, dst, tensor_dir, passes)
}

/// Copy a file through a fixed 64 MiB buffer without ever opening the source for writing.
fn copy_streaming(src: &Path, dst: &Path) -> Result<()> {
    let mut inf = File::open(src)?;
    let mut outf = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)?; // never writes through a pre-existing file or link
    let mut buf = vec![0u8; COPY_CHUNK];
    loop {
        let n = inf.read(&mut buf)?;
        if n == 0 {
            break;
        }
        outf.write_all(&buf[..n])?;
    }
    outf.flush()?;
    Ok(())
}

fn count(hay: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() || hay.len() < needle.len() {
        return 0;
    }
    hay.windows(needle.len()).filter(|w| *w == needle).count()
}

fn replace(hay: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(hay.len());
    let mut i = 0;
    while i < hay.len() {
        if hay[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(hay[i]);
            i += 1;
        }
    }
    out
}

/// Rebuild a pack from its spec into a temp file, compare its sha256 with the recorded one,
/// and delete the temp file again. Ported from pack_tool.py's `rebuild_verify`.
///
/// `spec_json` maps a pack name to `{"src", "tensors", "delta", "passes", "mid", "sha256", "bytes"}`.
pub fn rebuild_verify(spec_json: &Path, name: &str, workdir: &Path, write: bool) -> Result<bool> {
    let spec: Value = serde_json::from_slice(&fs::read(spec_json)?).context("parse spec JSON")?;
    let s = spec
        .get(name)
        .ok_or_else(|| anyhow!("spec has no entry {name}"))?;
    let src = PathBuf::from(
        s.get("src")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("spec entry {name}: no src"))?,
    );
    let mid: [u32; 3] = match s.get("mid").and_then(Value::as_array) {
        Some(a) if a.len() == 3 => [
            a[0].as_u64().unwrap_or(5) as u32,
            a[1].as_u64().unwrap_or(23) as u32,
            a[2].as_u64().unwrap_or(41) as u32,
        ],
        _ => [5, 23, 41],
    };
    let tensors = if s.get("delta").and_then(Value::as_bool).unwrap_or(false) {
        Some(PathBuf::from(
            s.get("tensors")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("spec entry {name}: no tensors"))?,
        ))
    } else {
        None
    };
    let passes = s
        .get("passes")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
        .map(|n| (n as u32, mid));
    let tmp = workdir.join(format!("_verify_{name}.tmp"));
    let result = (|| -> Result<bool> {
        patch_copy_guarded(&src, &tmp, tensors.as_deref(), passes, write)?;
        let got = sha256_file(&tmp)?;
        let want = s.get("sha256").and_then(Value::as_str).unwrap_or("");
        let want_bytes = s.get("bytes").and_then(Value::as_u64).unwrap_or(0);
        let ok = got == want && fs::metadata(&tmp)?.len() == want_bytes;
        println!(
            "VERIFY {name}: {} {got}",
            if ok { "IDENTICAL" } else { "MISMATCH" }
        );
        Ok(ok)
    })();
    // Only ever delete the temp file this call created.
    let _ = fs::remove_file(&tmp);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    // Cross-check vectors produced by running Basalt's own Python helpers (q8_0.py) on the
    // synthetic floats below. Generated with the numpy-enabled interpreter against
    // <workspace>/study/bench/vendor/q8_0.py.
    const V_A: [f32; 32] = [
        0.5, -0.5, 1.5, -1.5, 2.5, -2.5, 127.0, 0.0, -0.0, 0.25, -0.25, 0.75, 1e-08, -1e-08, 3.0,
        -3.0, 7.0, -7.0, 11.0, -11.0, 13.0, -13.0, 15.0, -15.0, 17.0, -17.0, 19.0, -19.0, 21.0,
        -21.0, 23.0, -23.0,
    ];
    const Q8_A: &str = "003c01ff02fe03fd7f0000000001000003fd07f90bf50df30ff111ef13ed15eb17e9";

    const V_B: [f32; 32] = [
        0.001, -0.001, 0.00025, -0.00025, 5e-05, -5e-05, 1e-05, -1e-05, 0.00033, -0.00033, 0.00077,
        -0.00077, 0.00099, -0.00099, 0.001, -0.001, 0.000625, -0.000625, 0.0008125, -0.0008125,
        0.0002, -0.0002, 0.0004, -0.0004, 0.0006, -0.0006, 0.0008, -0.0008, 0.0001, -0.0001,
        0.0003, -0.0003,
    ];
    const Q8_B: &str = "84007f8120e006fa01ff2ad6629e7e827f814fb1679919e733cd4cb4669a0df326da";

    const V_C: [f32; 64] = [
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        -0.5,
        65504.0,
        -65504.0,
        0.7740675237840355,
        0.24346484581169903,
        0.3358234918377472,
        0.1856665104560864,
        0.1649829881102698,
        -0.05329515088968684,
        0.022188898651948508,
        -0.5930696677384291,
        0.09446331350806325,
        -0.013031948829550277,
        -0.712624810502224,
        -0.5021007049372889,
        -0.6793862225857499,
        -0.031078838292080357,
        -0.3500829745782925,
        0.20394903198068448,
        -0.6249770650756439,
        0.7209705150318195,
        -0.35121941536256085,
        0.4740531982267524,
        0.42677628874162976,
        0.09775230246491362,
        -0.560200888458733,
        -0.9027419192263586,
        -0.21681128964610918,
        0.18496656007364698,
        0.2475772133318601,
        0.5852509604698284,
        0.21475561578513847,
        -0.6559451006613416,
        -0.6396360954454337,
        -0.7614777860052314,
        0.29182288297071257,
        -0.4657780050606365,
        0.3553944087379586,
        -0.6663788173656813,
        -0.07952447378985794,
        0.3493008163521536,
        -0.7577993011836891,
        0.3690057747853015,
        -0.7348548824595543,
        0.20696161277916358,
        0.21139080133819532,
        -0.6930141736255093,
        0.24543595930814566,
        0.12776464928303133,
        -0.32360316408965883,
        0.7492602149719654,
        0.7946700033706939,
        0.5415566896747597,
        0.2956918186022397,
        0.9835477117372433,
        -0.9323494750691342,
        0.5587112305493611,
        -0.33702479644539984,
        0.8388115967804619,
    ];
    const Q8_C: &str = "08600000000000007f81000000000000000000000000000000000000000000000000ee1fe418204c1cabad9e26c42eaaf62d9e30a11b1ba72010d6616746267f8848d46c";

    const BF16_RAW: &[u8] = &[
        0, 128, 0, 63, 128, 63, 0, 127, 255, 127, 128, 255, 0, 0, 0, 128, 85, 85, 170, 170, 1, 0,
        254, 127,
    ];
    // the expanded float32 bit patterns (NaN payloads included, so compare bits, not values)
    const BF16_F32_BITS: &[u32] = &[
        2147483648, 1056964608, 1065353216, 2130706432, 2147418112, 4286578688, 0, 2147483648,
        1431633920, 2863267840, 65536, 2147352576,
    ];

    const F32_TO_BF16_IN: &[f32] = &[
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        1.0009765625,
        1.001953125,
        1.0029296875,
        3.1415927,
        -2.5,
        1e-08,
        1e+30,
        f32::INFINITY,
        f32::NEG_INFINITY,
        1.5e-45,
    ];
    const F32_TO_BF16_OUT: &[u32] = &[
        0, 2147483648, 1065353216, 3212836864, 1056964608, 1065353216, 1065353216, 1065353216,
        1078525952, 3223322624, 841744384, 1900675072, 2139095040, 4286578688, 0,
    ];

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    // numpy float32 -> float16 cast: the scale of every Q8_0 block goes through it. These
    // values and their expected bit patterns come from numpy (see the generator notes above).
    // The inputs are given as f32 bit patterns so the literals are exact.
    const F16_CASES: &[(u32, u16)] = &[
        (0x00000000, 0),
        (0x80000000, 32768),
        (0x3F800000, 15360),
        (0xBF800000, 48128),
        (0x3F000000, 14336),
        (0x477FE000, 31743),
        (0xC77FE000, 64511),
        (0x477FEF00, 31743),
        (0x477FF000, 31744),
        (0x47800000, 31744),
        (0x501502F9, 31744),
        (0xD01502F9, 64512),
        (0x7F800000, 31744),
        (0xFF800000, 64512),
        (0x7FC00000, 32256),
        (0x387BA882, 1007),
        (0x33800000, 1),
        (0x33000000, 0),
        (0x32800000, 0),
        (0x32000000, 0),
        (0x3F802000, 15361),
        (0x3F804000, 15362),
        (0x39000000, 2048),
        (0x38000000, 512),
        (0x34000000, 2),
        (0x42FE0000, 22512),
        (0x3C010204, 8200),
        (0x3B810204, 7176),
        (0x00000001, 0),
        (0x7F7FFFFF, 31744),
    ];

    #[test]
    fn f32_to_f16_matches_numpy() {
        for (bits, want) in F16_CASES {
            let v = f32::from_bits(*bits);
            assert_eq!(f16::from_f32(v).to_bits(), *want, "f16 cast of {v}");
        }
    }

    #[test]
    fn quantize_q8_0_matches_python_reference() {
        assert_eq!(hex(&quantize_q8_0(&V_A).unwrap()), Q8_A);
        assert_eq!(hex(&quantize_q8_0(&V_B).unwrap()), Q8_B);
        assert_eq!(hex(&quantize_q8_0(&V_C).unwrap()), Q8_C);
    }

    #[test]
    fn quantize_q8_0_rejects_bad_length() {
        assert!(quantize_q8_0(&[1.0; 31]).is_err());
    }

    #[test]
    fn quantize_q8_0_zero_block_is_all_zero() {
        let out = quantize_q8_0(&[0.0; 32]).unwrap();
        assert_eq!(out, vec![0u8; BLOCK_BYTES]);
    }

    #[test]
    fn bf16_expansion_matches_python_reference() {
        let got = bf16_bytes_to_f32(BF16_RAW);
        assert_eq!(got.len(), BF16_F32_BITS.len());
        for (g, w) in got.iter().zip(BF16_F32_BITS) {
            assert_eq!(g.to_bits(), *w, "bf16 expansion mismatch");
        }
    }

    #[test]
    fn f32_to_bf16_matches_python_reference() {
        let got = f32_to_bf16(F32_TO_BF16_IN);
        for (g, w) in got.iter().zip(F32_TO_BF16_OUT) {
            assert_eq!(g.to_bits(), *w, "bf16 rounding mismatch");
        }
    }

    #[test]
    fn dequant_roundtrips_the_scale() {
        let q = quantize_q8_0(&V_A).unwrap();
        let d = dequant_q8_0(&q).unwrap();
        assert_eq!(d.len(), V_A.len());
        // every code is within one quantization step of the original value
        for (g, w) in d.iter().zip(V_A.iter()) {
            assert!((g - w).abs() < 1.0, "roundtrip off: {g} vs {w}");
        }
    }

    #[test]
    fn pack_name_matches_python_mapping() {
        assert_eq!(
            pack_name("model.llm.layers.3.attn.wq_du.weight").unwrap(),
            ("blk.3.attn_q.weight".to_string(), Form::Q8)
        );
        assert_eq!(
            pack_name("model.llm.layers.6.controllers.mlp.forget_weight").unwrap(),
            ("blk.6.loop_ffn_ctrl_forget.weight".to_string(), Form::Bf16)
        );
        assert_eq!(
            pack_name("model.llm.layers.6.mlp.gate.weight").unwrap(),
            ("blk.6.ffn_gate_inp.weight".to_string(), Form::F32)
        );
        assert_eq!(
            pack_name("model.llm.attn_res.attn_queries.10").unwrap(),
            ("blk.11.attn_res_query.weight".to_string(), Form::F32)
        );
        assert_eq!(
            pack_name("model.llm.attn_res.mlp_queries.10").unwrap(),
            ("blk.10.ffn_res_query.weight".to_string(), Form::F32)
        );
        assert_eq!(
            pack_name("model.llm.attn_res.output_query").unwrap(),
            ("output_res_query.weight".to_string(), Form::F32)
        );
        assert_eq!(
            pack_name("model.llm.middle_cycle_cross_pass_queries")
                .unwrap()
                .1,
            Form::Stack
        );
        assert!(pack_name("model.llm.layers.3.bogus.weight").is_err());
        assert!(pack_name("nope").is_err());
    }

    #[test]
    fn guard_dst_refuses_unsafe_destinations() {
        let dir = std::env::temp_dir().join(format!("pack-guard-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.bin");
        fs::write(&src, b"xxxxxxxxxx").unwrap();
        let fresh = dir.join("fresh.bin");
        // no write request
        assert!(guard_dst(&src, &fresh, false).is_err());
        // dst is the src
        assert!(guard_dst(&src, &src, true).is_err());
        // dst already exists
        let exists = dir.join("exists.bin");
        fs::write(&exists, b"y").unwrap();
        assert!(guard_dst(&src, &exists, true).is_err());
        // a fresh destination is allowed
        assert!(guard_dst(&src, &fresh, true).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn patch_copy_leaves_the_source_untouched() {
        let dir = std::env::temp_dir().join(format!("pack-copy-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.bin");
        fs::write(&src, b"hello").unwrap();
        let dst = dir.join("dst.bin");
        let before = stat_sig(&src).unwrap();
        patch_copy(&src, &dst, None, None).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), b"hello");
        assert_eq!(stat_sig(&src).unwrap(), before);
        // a second run must refuse to overwrite the destination
        assert!(patch_copy(&src, &dst, None, None).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rebuild_verify_refuses_without_write() {
        let dir = std::env::temp_dir().join(format!("pack-rv-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.bin");
        fs::write(&src, b"hello").unwrap();
        let spec = dir.join("spec.json");
        fs::write(&spec, br#"{"t":{"src":"src.bin","sha256":"x","bytes":5}}"#).unwrap();
        assert!(rebuild_verify(&spec, "t", &dir, false).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
