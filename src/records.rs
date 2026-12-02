//! ib.record/1: one envelope for controlled runs and historical imports.
//! Historical imports are never marked comparable; metrics are copied, never computed or filled in.
use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub const SCHEMA: &str = "ib.record/1";
const NON_METRIC: [&str; 3] = ["wall0", "wall1", "ts"];

// Light redaction for the private store (account name only). Publishing goes through `export` (src/sanitize.rs).
/// Replace the account name that follows `Users\`, `Users\\` (JSON-escaped), `Users/` or `/home/` with `<user>`, and the current OS
/// account name wherever it appears. Generic on purpose: no account name may be hard-coded in source (the publication scan forbids it).
pub fn redact_user(s: &str) -> String {
    redact_user_as(s, "<user>")
}

/// Same, with a caller-chosen replacement (the path pass in `sanitize` needs one without angle brackets, which end a path).
pub fn redact_user_as(s: &str, tok: &str) -> String {
    let mut out = s.to_string();
    for marker in ["Users\\\\", "Users\\", "Users/", "/home/"] {
        let mut from = 0;
        while let Some(i) = out[from..].find(marker) {
            let a = from + i + marker.len();
            let end_at = |chars: &[char]| {
                out[a..]
                    .find(|c: char| chars.contains(&c))
                    .map(|k| a + k)
                    .unwrap_or(out.len())
            };
            // A profile directory may contain spaces ("John Smith"): accept up to two spaces when a path separator follows, else stop at the first space.
            let wide = end_at(&['\\', '/', '"', '\'', '\n', ')', ',', ';']);
            let narrow = end_at(&['\\', '/', '"', '\'', '\n', ')', ',', ';', ' ']);
            let b = if wide > narrow
                && out[a..wide].matches(' ').count() <= 2
                && matches!(out[wide..].chars().next(), Some('\\') | Some('/'))
            {
                wide
            } else {
                narrow
            };
            if b > a && !out[a..b].starts_with('<') && &out[a..b] != "Public" {
                out.replace_range(a..b, tok);
                from = a + tok.len();
            } else {
                from = a.max(b);
            }
        }
    }
    if let Ok(u) = std::env::var("USERNAME").or_else(|_| std::env::var("USER")) {
        if u.len() >= 3 && out.contains(&u) {
            out = out.replace(&u, tok);
        }
    }
    out
}

fn redact(v: &mut Value) {
    match v {
        Value::String(s) => {
            let n = redact_user(s);
            if n != *s {
                *s = n;
            }
        }
        Value::Array(a) => a.iter_mut().for_each(redact),
        Value::Object(o) => o.values_mut().for_each(redact),
        _ => {}
    }
}

/// Split one source row into numeric metrics, resource-monitor data and everything else.
pub fn split(row: &Map<String, Value>) -> (Map<String, Value>, Value, Map<String, Value>) {
    let (mut metrics, mut raw, mut res) = (Map::new(), Map::new(), Value::Null);
    for (k, v) in row {
        match (k.as_str(), v) {
            ("mon", _) => res = v.clone(),
            (k, Value::Number(_)) if !NON_METRIC.contains(&k) => {
                metrics.insert(k.into(), v.clone());
            }
            _ => {
                raw.insert(k.clone(), v.clone());
            }
        }
    }
    // cached tokens only if the server reported them; absent stays absent.
    if let Some(c) = Value::Object(row.clone())
        .pointer("/usage/prompt_tokens_details/cached_tokens")
        .filter(|c| c.is_number())
    {
        metrics.insert("cached_prompt_tokens".into(), c.clone());
    }
    (metrics, res, raw)
}

pub fn import(input: &Path, out: &Path, meta: Option<&Path>) -> Result<()> {
    let bytes = fs::read(input)?;
    let sha = format!("{:x}", Sha256::digest(&bytes));
    let context: Value = match meta {
        Some(m) => serde_json::from_slice(&fs::read(m)?)?,
        None => Value::Null,
    };
    let mut run_cfg = Value::Null;
    let mut file = fs::File::create_new(out).context("output file must not exist")?;
    let (mut n, mut skipped) = (0, 0);
    for (i, line) in String::from_utf8_lossy(&bytes)
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
    {
        let Ok(Value::Object(row)) = serde_json::from_str::<Value>(line) else {
            skipped += 1;
            continue;
        };
        let kind = row
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or(if row.contains_key("args") {
                "config"
            } else {
                "unknown"
            })
            .to_string();
        if kind == "config" {
            run_cfg = Value::Object(row);
            continue;
        }
        let (metrics, res, raw) = split(&row);
        let mut rec = json!({
            "schema": SCHEMA, "kind": kind,
            "provenance": {"class": "historical_import", "source_file": input.file_name().and_then(|f| f.to_str()),
                           "source_sha256": sha, "source_line": i + 1},
            "comparability": {"status": "not_verified", "caveats": [
                "historical import: conditions are only what the source recorded",
                "no controlled re-run; check run.config and context before comparing across files"]},
            "context": context, "run": {"config": run_cfg, "tag": row.get("tag")},
            "metrics": metrics, "resources": res, "raw": raw,
        });
        redact(&mut rec);
        serde_json::to_writer(&mut file, &rec)?;
        writeln!(file)?;
        n += 1;
    }
    println!(
        "{}: {n} records, {skipped} unparseable lines skipped, source sha256 {sha}",
        input.display()
    );
    Ok(())
}

/// Fields that must match for two controlled runs to be compared directly. `reasoning_mode` is declared (config, or derived from
/// `sampling.reasoning_effort`) and cross-checked against what the stream actually contained.
pub fn comparability(run_cfg: &Value, summary: &Value) -> Value {
    let declared = run_cfg["reasoning_mode"]
        .as_str()
        .map(str::to_string)
        .or_else(|| {
            run_cfg
                .pointer("/sampling/reasoning_effort")
                .and_then(Value::as_str)
                .map(|e| format!("effort:{e}"))
        })
        .unwrap_or_else(|| "unknown".into());
    let observed = summary["reasoning_observed"].as_bool();
    let mut caveats: Vec<String> = vec![];
    if declared == "unknown" {
        caveats.push("reasoning mode not declared: TTFT and answer throughput are only comparable with runs of the same mode".into());
    }
    if declared == "off" && observed == Some(true) {
        caveats.push(
            "declared reasoning_mode=off but reasoning output was observed in the stream".into(),
        );
    }
    if (declared.starts_with("effort:") || declared == "on") && observed == Some(false) {
        caveats.push("declared reasoning on but no reasoning output was observed".into());
    }
    let pick = |p: &str| run_cfg.pointer(p).cloned().unwrap_or(Value::Null);
    json!({"status": "controlled", "caveats": caveats,
        "key": {"runtime": pick("/runtime"), "runtime_version": pick("/runtime_version"), "model": pick("/model"), "quantization": pick("/quantization"),
                "context_window": pick("/context_window"), "suite": pick("/suite"), "reasoning_mode": declared, "reasoning_observed": observed,
                "sampling": {"temperature": pick("/sampling/temperature"), "top_p": pick("/sampling/top_p"), "seed": pick("/sampling/seed"), "reasoning_effort": pick("/sampling/reasoning_effort")}}})
}

pub fn controlled(
    w: &mut impl Write,
    run_cfg: &Value,
    name: &str,
    summary: &Value,
    cfg_hash: &str,
    provenance: &Value,
    telemetry: &Value,
) {
    let rec = json!({"schema": SCHEMA, "kind": "workload_summary",
        "provenance": {"class": "controlled_run", "config_sha256": cfg_hash, "tool": concat!("inferencebench/", env!("CARGO_PKG_VERSION"))},
        "comparability": comparability(run_cfg, summary),
        "context": provenance, "run": {"config": run_cfg, "tag": name}, "metrics": summary, "resources": telemetry, "raw": {}});
    if serde_json::to_writer(&mut *w, &rec).is_ok() {
        let _ = writeln!(w);
    }
}

pub fn validate(files: &[PathBuf]) -> Result<()> {
    let mut bad = 0;
    for f in files {
        for (i, l) in fs::read_to_string(f)?.lines().enumerate() {
            let v: Value = serde_json::from_str(l)
                .with_context(|| format!("{}:{} not JSON", f.display(), i + 1))?;
            let class = v.pointer("/provenance/class").and_then(Value::as_str);
            let ok = v["schema"] == SCHEMA && v["kind"].is_string() && v["metrics"].is_object()
                && matches!(class, Some("historical_import" | "controlled_run"))
                // a historical import may never claim to be controlled
                && (class == Some("controlled_run") || v.pointer("/comparability/status") != Some(&json!("controlled")));
            if !ok {
                bad += 1;
                eprintln!("{}:{} invalid record", f.display(), i + 1);
            }
        }
    }
    if bad > 0 {
        bail!("{bad} invalid records");
    }
    println!("all records valid");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_keeps_absent_absent() {
        let r = json!({"elapsed_s": 1.5, "ttft_s": null, "wall0": 9.0, "mon": {"n": 1}, "finish": "stop"});
        let (m, res, raw) = split(r.as_object().unwrap());
        assert_eq!(m.len(), 1);
        assert!(!m.contains_key("cached_prompt_tokens"));
        assert_eq!(res["n"], 1);
        assert!(raw.contains_key("wall0") && raw.contains_key("ttft_s"));
    }
    #[test]
    fn redacts_user() {
        for (i, o) in [
            ("C:\\Users\\zed99\\x", "C:\\Users\\<user>\\x"),
            ("C:\\Users\\zed99\\x", "C:\\Users\\<user>\\x"),
            ("/Users/zed99/Documents", "/Users/<user>/Documents"),
            ("see /home/zed99/m.gguf now", "see /home/<user>/m.gguf now"),
            ("C:\\Users\\John Smith\\x.txt", "C:\\Users\\<user>\\x.txt"),
            ("cd /home/zed99 now", "cd /home/<user> now"),
            ("C:\\Users\\Public\\x", "C:\\Users\\Public\\x"),
            ("nothing here", "nothing here"),
        ] {
            assert_eq!(redact_user(i), o, "{i}");
        }
        let mut v = json!({"p": ["C:\\Users\\zed99\\a"]});
        redact(&mut v);
        assert_eq!(v["p"][0], "C:\\Users\\<user>\\a");
    }
    #[test]
    fn import_never_controlled() {
        let d = std::env::temp_dir().join(format!("ib-t-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let i = d.join("a.jsonl");
        fs::write(&i, "{\"args\":{\"ctx\":1},\"kind\":\"config\"}\n{\"kind\":\"decode\",\"elapsed_s\":2.0}\nnot json\n").unwrap();
        let o = d.join("o.jsonl");
        import(&i, &o, None).unwrap();
        validate(std::slice::from_ref(&o)).unwrap();
        let v: Value =
            serde_json::from_str(fs::read_to_string(&o).unwrap().lines().next().unwrap()).unwrap();
        assert_eq!(v["comparability"]["status"], "not_verified");
        assert_eq!(v["run"]["config"]["args"]["ctx"], 1);
        fs::remove_dir_all(d).ok();
    }
    #[test]
    fn validate_rejects_forged_controlled() {
        let d = std::env::temp_dir().join(format!("ib-v-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let f = d.join("x.jsonl");
        fs::write(&f, r#"{"schema":"ib.record/1","kind":"k","metrics":{},"provenance":{"class":"historical_import"},"comparability":{"status":"controlled"}}"#).unwrap();
        assert!(validate(&[f]).is_err());
        fs::remove_dir_all(d).ok();
    }
}
