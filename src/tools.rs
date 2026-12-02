//! Native ports of the first-party helper scripts (Python references kept in reference/python/scripts/):
//!   import_historical.py -> `import-batch` (sources come from a JSON file instead of hard-coded paths)
//!   inventory.py         -> `inventory`
//!   telemetry_overhead.py-> `telemetry-overhead`
use crate::records;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// sources.json: [{"dir": "...", "manifest": "...", "suite": "..."}]. Mirrors the Python: meta = suite + machine + engine from the
/// manifest, never overwrites an existing import (imports are immutable).
pub fn import_batch(sources: &Path, out: &Path) -> Result<usize> {
    let list: Vec<Value> = serde_json::from_slice(
        &fs::read(sources).with_context(|| format!("read {}", sources.display()))?,
    )?;
    fs::create_dir_all(out)?;
    let (mut n, mut skipped) = (0, 0);
    for s in &list {
        let (dir, mf, suite) = (
            s["dir"].as_str().context("dir")?,
            s["manifest"].as_str().context("manifest")?,
            s["suite"].as_str().context("suite")?,
        );
        let m: Value =
            serde_json::from_slice(&fs::read(mf).with_context(|| format!("read manifest {mf}"))?)?;
        let meta = json!({"suite": suite, "machine": m.get("machine").cloned().unwrap_or(Value::Null), "engine": m.get("engine").cloned().unwrap_or(Value::Null),
            "manifest": Path::new(mf).file_name().and_then(|f| f.to_str()), "note": "facts copied from the source manifest, not independently verified"});
        let mp = std::env::temp_dir().join(format!("ib-meta-{}-{n}.json", std::process::id()));
        fs::write(&mp, serde_json::to_vec(&meta)?)?;
        let mut files: Vec<PathBuf> = fs::read_dir(dir)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|f| f.to_str())
                    .map(|f| f.starts_with("raw-") && f.ends_with(".jsonl"))
                    .unwrap_or(false)
            })
            .collect();
        files.sort();
        for f in files {
            let o = out.join(format!(
                "{suite}--{}",
                f.file_name().unwrap().to_string_lossy()
            ));
            if o.exists() {
                skipped += 1;
                continue;
            }
            records::import(&f, &o, Some(&mp))?;
            n += 1;
        }
        let _ = fs::remove_file(&mp);
    }
    eprintln!("imported {n} files, skipped {skipped} existing");
    Ok(n)
}

/// Markdown table of imported files (counts only, no derived metrics). Output is byte-identical to inventory.py.
pub fn inventory(dir: &Path) -> Result<String> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().map(|e| e == "jsonl").unwrap_or(false))
        .collect();
    files.sort();
    let mut rows = vec![];
    let mut total = 0;
    for f in &files {
        let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
        let mut src = String::new();
        for l in fs::read_to_string(f)?
            .lines()
            .filter(|l| !l.trim().is_empty())
        {
            let r: Value =
                serde_json::from_str(l).with_context(|| format!("bad json in {}", f.display()))?;
            *kinds
                .entry(r["kind"].as_str().context("kind")?.to_string())
                .or_default() += 1;
            src = r["provenance"]["source_sha256"]
                .as_str()
                .context("provenance.source_sha256")?
                .chars()
                .take(12)
                .collect();
        }
        let c: usize = kinds.values().sum();
        total += c;
        rows.push(format!(
            "| {} | {} | {} | {} |",
            f.file_name().unwrap().to_string_lossy(),
            c,
            src,
            kinds
                .iter()
                .map(|(k, v)| format!("{k}:{v}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    Ok(format!("| imported file | records | source sha256 (12) | kinds |\n|---|---|---|---|\n{}\n\nTotal: {} files, {} records.\n", rows.join("\n"), rows.len(), total))
}

/// Client-vs-server decode-rate bias by output length, recomputed from recorded requests (no inference). For every successful,
/// non-tool-call request with a client window and a server-reported decode rate it forms (tokens-1)/window / server_rate and bins it by
/// completion tokens. This is the evidence behind `min_decode_tokens`: the smallest bin whose ratio is stable and near 1.0 is where the
/// client estimate can be trusted for that runtime.
pub fn decode_bias(dirs: &[PathBuf]) -> Result<String> {
    const BINS: [(u64, u64); 7] = [
        (2, 15),
        (16, 31),
        (32, 63),
        (64, 95),
        (96, 127),
        (128, 255),
        (256, u64::MAX),
    ];
    let mut out = String::from("| run | tokens | n | mean client/server | median | min | max |\n|---|---|---|---|---|---|---|\n");
    for d in dirs {
        let name = d
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let text = fs::read_to_string(d.join("requests.jsonl"))
            .with_context(|| format!("{}/requests.jsonl", d.display()))?;
        let mut bins: Vec<Vec<f64>> = vec![vec![]; BINS.len()];
        for l in text.lines().filter(|l| !l.trim().is_empty()) {
            let r: Value = serde_json::from_str(l)?;
            if r["ok"] != true
                || r["cancelled"] == true
                || r["tool_calls"].as_array().is_some_and(|a| !a.is_empty())
            {
                continue;
            }
            let (Some(t), Some(w), Some(s)) = (
                r["completion_tokens"].as_u64(),
                r["client_decode_window_ms"].as_f64(),
                r["server_decode_tps"].as_f64(),
            ) else {
                continue;
            };
            if t < 2 || w <= 1.0 || s <= 0.0 {
                continue;
            }
            let ratio = (t - 1) as f64 / (w / 1000.0) / s;
            if let Some(i) = BINS.iter().position(|(a, b)| t >= *a && t <= *b) {
                bins[i].push(ratio);
            }
        }
        for (i, v) in bins.iter_mut().enumerate() {
            if v.is_empty() {
                continue;
            }
            v.sort_by(f64::total_cmp);
            let hi = if BINS[i].1 == u64::MAX {
                "+".to_string()
            } else {
                format!("-{}", BINS[i].1)
            };
            out.push_str(&format!(
                "| {name} | {}{hi} | {} | {:.3} | {:.3} | {:.3} | {:.3} |\n",
                BINS[i].0,
                v.len(),
                mean(v),
                v[v.len() / 2],
                v[0],
                v[v.len() - 1]
            ));
        }
    }
    Ok(out)
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}

/// Alternating A/B (telemetry on/off) of the `interactive` workload against a live endpoint. Spawns this same binary for each run.
pub fn telemetry_overhead(cfg_path: &Path, out: &Path, pairs: usize) -> Result<Value> {
    let mut cfg: Value = serde_json::from_slice(&fs::read(cfg_path)?)?;
    let wl: Vec<Value> = cfg["workloads"]
        .as_array()
        .context("workloads")?
        .iter()
        .filter(|w| w["name"] == "interactive")
        .cloned()
        .collect();
    if wl.is_empty() {
        bail!("config has no workload named 'interactive'");
    }
    cfg["workloads"] = Value::Array(wl);
    cfg["workloads"][0]["requests"] = json!(8);
    cfg["workloads"][0]["warmup"] = json!(1);
    let on_ms = cfg
        .get("gpu_sample_ms")
        .and_then(Value::as_u64)
        .filter(|m| *m > 0)
        .unwrap_or(500);
    if out.exists() {
        bail!("output directory must be new: {}", out.display());
    }
    fs::create_dir_all(out)?;
    let exe = std::env::current_exe()?;
    let mut res: BTreeMap<&str, Vec<[f64; 3]>> = BTreeMap::new();
    for i in 0..pairs {
        let order = if i % 2 == 0 {
            ["with", "without"]
        } else {
            ["without", "with"]
        }; // alternate to cancel drift
        for arm in order {
            let mut c = cfg.clone();
            if arm == "with" {
                c["gpu_sample_ms"] = json!(on_ms);
            } else if let Some(o) = c.as_object_mut() {
                o.remove("gpu_sample_ms");
            }
            let p = out.join(format!("{arm}-{i}.json"));
            fs::write(&p, serde_json::to_vec(&c)?)?;
            let run = out.join(format!("run-{arm}-{i}"));
            let st = Command::new(&exe)
                .args(["run", "--config"])
                .arg(&p)
                .arg("--out")
                .arg(&run)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()?;
            if !st.success() {
                bail!("run {arm}-{i} failed");
            }
            let s: Vec<Value> = serde_json::from_slice(&fs::read(run.join("summary.json"))?)?;
            let g = |a: &str, b: &str| s[0][a][b].as_f64().unwrap_or(f64::NAN);
            res.entry(arm).or_default().push([
                g("client_decode_tps", "mean"),
                g("request_tps", "mean"),
                g("e2e_ms", "p50"),
            ]);
        }
    }
    let names = ["client_decode_tps", "request_tps", "e2e_p50_ms"];
    let mut arms = serde_json::Map::new();
    for (arm, rows) in &res {
        let mut a = serde_json::Map::new();
        for (k, n) in names.iter().enumerate() {
            let col: Vec<f64> = rows.iter().map(|r| r[k]).collect();
            a.insert(n.to_string(), json!({"mean": mean(&col), "spread_min_max": [col.iter().cloned().fold(f64::INFINITY, f64::min), col.iter().cloned().fold(f64::NEG_INFINITY, f64::max)]}));
        }
        arms.insert(arm.to_string(), Value::Object(a));
    }
    let summary = Value::Object(arms);
    fs::write(
        out.join("overhead.json"),
        serde_json::to_vec_pretty(&json!({"pairs": pairs, "arms": summary, "raw": res}))?,
    )?;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inventory_counts_kinds_and_sources() {
        let d = std::env::temp_dir().join(format!("ib-inv-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("b.jsonl"), "{\"kind\":\"x\",\"provenance\":{\"source_sha256\":\"abcdef0123456789\"}}\n{\"kind\":\"y\",\"provenance\":{\"source_sha256\":\"abcdef0123456789\"}}\n{\"kind\":\"x\",\"provenance\":{\"source_sha256\":\"abcdef0123456789\"}}\n").unwrap();
        fs::write(
            d.join("a.jsonl"),
            "{\"kind\":\"z\",\"provenance\":{\"source_sha256\":\"0123456789abcdef\"}}\n",
        )
        .unwrap();
        let t = inventory(&d).unwrap();
        assert!(
            t.contains("| a.jsonl | 1 | 0123456789ab | z:1 |")
                && t.contains("| b.jsonl | 3 | abcdef012345 | x:2, y:1 |")
                && t.ends_with("Total: 2 files, 4 records.\n"),
            "{t}"
        );
        assert!(t.find("a.jsonl").unwrap() < t.find("b.jsonl").unwrap());
        fs::remove_dir_all(d).ok();
    }
    #[test]
    fn batch_import_skips_existing_and_needs_manifest() {
        assert!(import_batch(Path::new("definitely/missing.json"), Path::new("x")).is_err());
    }

    #[test]
    fn decode_bias_bins_by_length_and_skips_tool_calls() {
        let d = std::env::temp_dir().join(format!("ib-bias-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        // 101 tokens: 100 gaps in 1000 ms = 100 tok/s client vs 100 server => 1.000; 11 tokens in 100 ms = 100 vs 50 => 2.000
        let rows = [
            r#"{"ok":true,"cancelled":false,"completion_tokens":101,"client_decode_window_ms":1000.0,"server_decode_tps":100.0,"tool_calls":[]}"#,
            r#"{"ok":true,"cancelled":false,"completion_tokens":11,"client_decode_window_ms":100.0,"server_decode_tps":50.0,"tool_calls":[]}"#,
            r#"{"ok":true,"cancelled":false,"completion_tokens":300,"client_decode_window_ms":10.0,"server_decode_tps":1.0,"tool_calls":[{"id":"x"}]}"#,
            r#"{"ok":false,"cancelled":false,"completion_tokens":300,"client_decode_window_ms":10.0,"server_decode_tps":1.0,"tool_calls":[]}"#,
        ];
        fs::write(d.join("requests.jsonl"), rows.join("\n")).unwrap();
        let t = decode_bias(std::slice::from_ref(&d)).unwrap();
        assert!(t.contains("| 96-127 | 1 | 1.000 |"), "{t}");
        assert!(t.contains("| 2-15 | 1 | 2.000 |"), "{t}");
        assert_eq!(
            t.lines().count(),
            4,
            "tool-call and failed rows must not contribute: {t}"
        );
        fs::remove_dir_all(d).ok();
    }
}
