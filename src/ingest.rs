//! `ingest`: verify a collector archive (tools/collect/ib_collect.py) and turn it into ib.record/1 files.
//! Every inventoried file is checked against the archive's own sha256 inventory first; one mismatch aborts before anything is written.
//! The inventory is self-attested by the archive (a forged archive can carry a consistent forged inventory), and the `claims/` entries are NOT
//! covered by those hashes: claims are labelled as taken from the archive, never as verified. Entry sizes are capped; file names are sanitized.
//! Nothing here is ever marked controlled: JSONL goes through the normal importer, JSON files keep their numbers under their
//! original key paths, and prose reports keep VERBATIM lines as unverified claims.
use crate::records;
use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

fn read(z: &mut zip::ZipArchive<fs::File>, name: &str) -> Result<Vec<u8>> {
    let mut f = z
        .by_name(name)
        .with_context(|| format!("archive entry {name}"))?;
    let mut b = Vec::new();
    f.by_ref().take(MAX_ENTRY + 1).read_to_end(&mut b)?;
    if b.len() as u64 > MAX_ENTRY {
        bail!(
            "archive entry {name} exceeds {} MiB: refusing (possible zip bomb)",
            MAX_ENTRY >> 20
        );
    }
    Ok(b)
}

/// Largest single archive entry we will decompress into memory.
const MAX_ENTRY: u64 = 256 << 20;

/// A file name taken from an untrusted archive: last path component only, no separators or `..`, conservative characters.
pub fn safe_name(s: &str) -> String {
    let base = s.rsplit(['/', '\\']).next().unwrap_or("");
    let n: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(120)
        .collect();
    if n.is_empty() || n.chars().all(|c| c == '.') {
        "file".into()
    } else {
        n
    }
}

/// Numeric scalar leaves of a JSON document, keyed by dotted path (depth <= 4, at most `cap`). Values are copied, never computed.
pub fn flatten_numbers(
    v: &Value,
    prefix: &str,
    depth: usize,
    out: &mut Map<String, Value>,
    cap: usize,
) {
    if out.len() >= cap || depth > 4 {
        return;
    }
    match v {
        Value::Number(_) => {
            out.insert(prefix.to_string(), v.clone());
        }
        Value::Object(o) => {
            for (k, x) in o {
                flatten_numbers(
                    x,
                    &if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    },
                    depth + 1,
                    out,
                    cap,
                );
            }
        }
        Value::Array(a) => {
            for (i, x) in a.iter().take(50).enumerate() {
                flatten_numbers(x, &format!("{prefix}[{i}]"), depth + 1, out, cap);
            }
        }
        _ => {}
    }
}

fn record(
    kind: &str,
    status: &str,
    src: &str,
    sha: &str,
    label: &str,
    metrics: Map<String, Value>,
    raw: Value,
) -> Value {
    json!({"schema": records::SCHEMA, "kind": kind,
        "provenance": {"class": "historical_import", "source_file": src, "source_sha256": sha, "collector_label": label},
        "comparability": {"status": status, "caveats": ["collected evidence; conditions are only what the source recorded", "numbers are copied under their original key paths, not interpreted"]},
        "context": null, "run": {"config": null, "tag": null}, "metrics": metrics, "resources": null, "raw": raw})
}

pub fn ingest(archive: &Path, out: &Path) -> Result<()> {
    let mut z = zip::ZipArchive::new(fs::File::open(archive)?)?;
    let inv: Vec<Value> = serde_json::from_slice(&read(&mut z, "inventory.json")?)?;
    let prov: Value = serde_json::from_slice(&read(&mut z, "provenance.json")?)?;
    let label = prov["label"].as_str().unwrap_or("unknown").to_string();
    // 1. verify everything before writing anything
    let mut bad = Vec::new();
    for e in &inv {
        let name = e["archive_path"].as_str().unwrap_or("");
        match read(&mut z, name) {
            Ok(b) => {
                if format!("{:x}", Sha256::digest(&b)) != e["sha256"].as_str().unwrap_or("")
                    || b.len() as u64 != e["bytes"].as_u64().unwrap_or(u64::MAX)
                {
                    bad.push(name.to_string());
                }
            }
            Err(_) => bad.push(name.to_string()),
        }
    }
    if !bad.is_empty() {
        bail!(
            "archive failed verification ({} of {} files mismatch or missing), e.g. {:?}",
            bad.len(),
            inv.len(),
            &bad[..bad.len().min(3)]
        );
    }
    fs::create_dir(out).context("ingest output directory must be new")?;
    let (rec_dir, ev_dir) = (out.join("records"), out.join("evidence"));
    fs::create_dir(&rec_dir)?;
    fs::create_dir(&ev_dir)?;
    let meta = out.join("_meta.json");
    fs::write(
        &meta,
        serde_json::to_vec(
            &json!({"collector": prov, "note": "context copied from the collector provenance; not independently verified"}),
        )?,
    )?;
    let (mut n_rec, mut catalog) = (0usize, Vec::new());
    let mut claims_by_src: std::collections::HashMap<String, Value> = Default::default();
    for i in 0..z.len() {
        let name = z.by_index(i)?.name().to_string();
        if name.starts_with("claims/") {
            let v: Value = serde_json::from_slice(&read(&mut z, &name)?)?;
            if let Some(p) = v["archive_path"].as_str() {
                claims_by_src.insert(p.to_string(), v);
            }
        }
    }
    for (idx, e) in inv.iter().enumerate() {
        let (arc, sha, kind) = (
            e["archive_path"].as_str().unwrap_or(""),
            e["sha256"].as_str().unwrap_or(""),
            e["kind"].as_str().unwrap_or(""),
        );
        let src_name_owned = safe_name(e["source_name"].as_str().unwrap_or("file"));
        let src_name = src_name_owned.as_str();
        let bytes = read(&mut z, arc)?;
        let ev = ev_dir.join(format!("{idx:04}-{src_name}"));
        fs::write(&ev, &bytes)?;
        let recs_path = rec_dir.join(format!("{idx:04}-{src_name}.records.jsonl"));
        let mut class = "evidence_only";
        match kind {
            "jsonl" => {
                records::import(&ev, &recs_path, Some(&meta))?;
                class = "jsonl_records";
            }
            "json" => {
                if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                    let mut m = Map::new();
                    flatten_numbers(&v, "", 0, &mut m, 300);
                    let top = match &v {
                        Value::Object(o) => o.keys().take(40).cloned().collect::<Vec<_>>(),
                        _ => vec![],
                    };
                    let r = record(
                        "json_document",
                        "not_verified",
                        src_name,
                        sha,
                        &label,
                        m,
                        json!({"top_level_keys": top, "bytes": bytes.len()}),
                    );
                    let mut f = fs::File::create(&recs_path)?;
                    writeln!(f, "{}", serde_json::to_string(&r)?)?;
                    n_rec += 1;
                    class = "json_numbers";
                }
            }
            "prose" => {
                if let Some(c) = claims_by_src.get(arc) {
                    let r = record(
                        "prose_report",
                        "unverified_claim",
                        src_name,
                        sha,
                        &label,
                        Map::new(),
                        json!({"claims": c["claims"], "claims_status": c["status"], "claims_source": "archive claims/ entry; not covered by the inventory hashes"}),
                    );
                    let mut f = fs::File::create(&recs_path)?;
                    writeln!(f, "{}", serde_json::to_string(&r)?)?;
                    n_rec += 1;
                    class = "prose_claims";
                }
            }
            _ => {}
        }
        catalog.push(json!({"archive_path": arc, "sha256": sha, "bytes": e["bytes"], "kind": kind, "ingest_class": class, "evidence_copy": ev.file_name().and_then(|f| f.to_str())}));
    }
    fs::write(
        out.join("catalog.json"),
        serde_json::to_string_pretty(&catalog)?,
    )?;
    // count JSONL-derived records from the files themselves (the importer prints its own per-file counts)
    let total: usize = fs::read_dir(&rec_dir)?
        .filter_map(|e| e.ok())
        .map(|e| {
            fs::read_to_string(e.path())
                .map(|s| s.lines().count())
                .unwrap_or(0)
        })
        .sum();
    println!("ingested {} files from {} (label {label}); {total} records ({n_rec} json/prose summary records); catalog.json written", inv.len(), archive.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flatten_keeps_paths_and_skips_text() {
        let mut m = Map::new();
        flatten_numbers(
            &json!({"a": {"tok_s": 12.5, "name": "x"}, "b": [1, 2]}),
            "",
            0,
            &mut m,
            100,
        );
        assert_eq!(m["a.tok_s"], 12.5);
        assert_eq!(m["b[1]"], 2);
        assert!(!m.contains_key("a.name"));
    }
    #[test]
    fn flatten_is_capped() {
        let mut m = Map::new();
        flatten_numbers(&json!({"a":1,"b":2,"c":3}), "", 0, &mut m, 2);
        assert_eq!(m.len(), 2);
    }
    #[test]
    fn archive_names_cannot_escape() {
        for (i, o) in [
            ("x\\..\\..\\Startup\\a.bat", "a.bat"),
            ("../../etc/passwd", "passwd"),
            ("..", "file"),
            ("", "file"),
            ("ok name.json", "ok_name.json"),
            ("C:\\x\\y.txt", "y.txt"),
        ] {
            assert_eq!(safe_name(i), o, "{i}");
        }
    }
}
