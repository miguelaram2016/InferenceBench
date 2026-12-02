//! `fetch`: selective HTTP range download of named tensors from a remote safetensors file, with a per-tensor sha256 manifest.
//! Rust port of tools/fetch_tensors.py (kept as the reference). Generic: nothing model-specific. Read-only against the remote; writes only into --out.
//! Resumable (a tensor already on disk with the right size is skipped), bounded concurrency, retries, no whole-file download.
use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::Semaphore, task::JoinSet};

pub struct Opts {
    pub repo: String,
    pub file: String,
    pub revision: String,
    pub out: PathBuf,
    pub keys_file: Option<PathBuf>,
    pub edit_report: Option<PathBuf>,
    pub dry_run: bool,
    pub jobs: usize,
    pub url: Option<String>,
}

async fn range(c: &reqwest::Client, url: &str, lo: u64, hi: u64) -> Result<Vec<u8>> {
    let mut last = None;
    for attempt in 0..5u64 {
        match c
            .get(url)
            .header("Range", format!("bytes={lo}-{hi}"))
            .send()
            .await
            .and_then(|r| r.error_for_status())
        {
            Ok(r) => match r.bytes().await {
                Ok(b) if b.len() as u64 == hi - lo + 1 => return Ok(b.to_vec()),
                Ok(b) => {
                    last = Some(anyhow::anyhow!(
                        "short range read: {} of {} bytes",
                        b.len(),
                        hi - lo + 1
                    ))
                }
                Err(e) => last = Some(e.into()),
            },
            Err(e) => last = Some(e.into()),
        }
        tokio::time::sleep(Duration::from_millis(300 * (attempt + 1))).await;
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("range failed")))
}

/// safetensors layout: 8-byte LE header length N, then N bytes of JSON header, then tensor data (offsets are relative to the data start).
pub fn parse_header(first8: &[u8], json_bytes: &[u8]) -> Result<(u64, Map<String, Value>)> {
    let n = u64::from_le_bytes(first8.try_into().context("header length needs 8 bytes")?);
    let mut h: Map<String, Value> = serde_json::from_slice(json_bytes)?;
    h.remove("__metadata__");
    Ok((n, h))
}

pub fn read_keys(
    keys_file: &Option<PathBuf>,
    edit_report: &Option<PathBuf>,
) -> Result<Vec<String>> {
    let mut keys = Vec::new();
    if let Some(p) = edit_report {
        let v: Vec<Value> = serde_json::from_slice(&fs::read(p)?)?;
        keys.extend(v.iter().filter_map(|e| e["key"].as_str().map(String::from)));
    }
    if let Some(p) = keys_file {
        keys.extend(
            fs::read_to_string(p)?
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(String::from),
        );
    }
    Ok(keys)
}

pub async fn run(o: Opts) -> Result<()> {
    if o.keys_file.is_none() && o.edit_report.is_none() {
        bail!("give --keys-file or --edit-report (nothing is downloaded blindly)");
    }
    let url = o.url.clone().unwrap_or_else(|| {
        format!(
            "https://huggingface.co/{}/resolve/{}/{}",
            o.repo, o.revision, o.file
        )
    });
    let c = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .build()?;
    let (n, hdr) = {
        let first = range(&c, &url, 0, 7).await?;
        let n = u64::from_le_bytes(first[..8].try_into()?);
        if n == 0 || n > MAX_HEADER {
            bail!("safetensors header length {n} is implausible (limit {MAX_HEADER}): not a safetensors file or a hostile server");
        }
        let j = range(&c, &url, 8, 8 + n - 1).await?;
        parse_header(&first, &j)?
    };
    let keys = read_keys(&o.keys_file, &o.edit_report)?;
    let mut keys = keys;
    keys.sort();
    keys.dedup(); // duplicates would race on the same temp file
    for k in &keys {
        if k.is_empty() || k.contains(['/', '\\', ':']) || k.contains("..") {
            bail!("tensor name {k:?} is not a safe file name; refusing");
        }
    }
    let missing: Vec<&String> = keys.iter().filter(|k| !hdr.contains_key(*k)).collect();
    if !missing.is_empty() {
        bail!(
            "{} requested tensors are not in the file header, e.g. {:?}",
            missing.len(),
            &missing[..missing.len().min(3)]
        );
    }
    for k in keys.iter().filter(|k| hdr.contains_key(*k)) {
        let d = &hdr[k]["data_offsets"];
        let (a, b) = (d[0].as_u64(), d[1].as_u64());
        if !matches!((a, b), (Some(a), Some(b)) if a <= b) {
            bail!("tensor {k}: invalid data_offsets in the remote header");
        }
    }
    let span = |k: &str| -> (u64, u64) {
        let d = &hdr[k]["data_offsets"];
        (d[0].as_u64().unwrap_or(0), d[1].as_u64().unwrap_or(0))
    };
    let total: u64 = keys
        .iter()
        .map(|k| {
            let (a, b) = span(k);
            b - a
        })
        .sum();
    println!(
        "{} tensors, {:.1} MiB of {}",
        keys.len(),
        total as f64 / 1048576.0,
        o.file
    );
    if o.dry_run {
        return Ok(());
    }
    fs::create_dir_all(&o.out)?;
    fs::write(o.out.join("_header.json"), serde_json::to_vec(&hdr)?)?;
    let base = 8 + n;
    let sem = Arc::new(Semaphore::new(o.jobs.max(1)));
    let mut js = JoinSet::new();
    for k in keys.clone() {
        let (a, b) = span(&k);
        let (c, url, out, p) = (c.clone(), url.clone(), o.out.clone(), sem.clone());
        let meta = (hdr[&k]["dtype"].clone(), hdr[&k]["shape"].clone());
        js.spawn(async move {
            let _p = p.acquire_owned().await?;
            let path = out.join(format!("{k}.bin"));
            if !(path.exists() && fs::metadata(&path)?.len() == b - a) {
                let d = if b > a { range(&c, &url, base + a, base + b - 1).await? } else { vec![] };
                let tmp = out.join(format!("{k}.bin.tmp")); fs::write(&tmp, &d)?; fs::rename(&tmp, &path)?;
            }
            Ok::<_, anyhow::Error>((k, json!({"dtype": meta.0, "shape": meta.1, "bytes": b - a, "sha256": format!("{:x}", Sha256::digest(fs::read(&path)?))})))
        });
    }
    let mut man = Map::new();
    while let Some(r) = js.join_next().await {
        let (k, v) = r??;
        man.insert(k, v);
    }
    let ordered: Map<String, Value> = keys
        .iter()
        .filter_map(|k| man.get(k).map(|v| (k.clone(), v.clone())))
        .collect();
    fs::write(o.out.join("_manifest.json"), serde_json::to_vec(&ordered)?)?;
    println!("done {}", ordered.len());
    let _ = Path::new("");
    Ok(())
}

/// Upper bound on a safetensors JSON header we will download.
const MAX_HEADER: u64 = 64 << 20;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn header_parse_drops_metadata() {
        let j =
            br#"{"__metadata__":{"a":"b"},"w":{"dtype":"BF16","shape":[2],"data_offsets":[0,4]}}"#;
        let (n, h) = parse_header(&(j.len() as u64).to_le_bytes(), j).unwrap();
        assert_eq!(n, j.len() as u64);
        assert!(h.contains_key("w") && !h.contains_key("__metadata__"));
    }
    #[test]
    fn keys_from_file_and_report() {
        let d = std::env::temp_dir().join(format!("ib-f-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("k.txt"), "a\n\n b \n").unwrap();
        fs::write(d.join("r.json"), r#"[{"key":"x"},{"key":"y"}]"#).unwrap();
        assert_eq!(
            read_keys(&Some(d.join("k.txt")), &Some(d.join("r.json"))).unwrap(),
            vec!["x", "y", "a", "b"]
        );
        fs::remove_dir_all(d).ok();
    }
}
