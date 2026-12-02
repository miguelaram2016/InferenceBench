//! `report`: compact human view of controlled run directories (summary.json + requests.jsonl). Reads numbers, computes none except the
//! client/server decode ratio. Replaces scripts/summarize_run.py and scripts/validation_table.py (kept as references).
use anyhow::{Context, Result};
use serde_json::Value;
use std::{fs, path::PathBuf};

fn r1(v: &Value) -> String {
    v.as_f64()
        .map(|x| format!("{x:.1}"))
        .unwrap_or_else(|| "n/a".into())
}
fn load<T: serde::de::DeserializeOwned>(p: &PathBuf) -> Result<T> {
    Ok(serde_json::from_slice(
        &fs::read(p).with_context(|| p.display().to_string())?,
    )?)
}

/// First controlled record's comparability key in a run directory (None for dirs without records).
fn key_of(d: &std::path::Path) -> Option<Value> {
    let t = fs::read_to_string(d.join("records.jsonl")).ok()?;
    t.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|r| r.pointer("/comparability/key").cloned())
}

/// Human-readable list of key fields that differ between runs (empty when comparable on every recorded field).
pub fn key_differences(keys: &[(String, Value)]) -> Vec<String> {
    let mut out = vec![];
    let Some((_, first)) = keys.first() else {
        return out;
    };
    for f in [
        "runtime",
        "runtime_version",
        "model",
        "quantization",
        "context_window",
        "suite",
        "reasoning_mode",
        "sampling",
    ] {
        let vals: Vec<String> = keys.iter().map(|(_, k)| k[f].to_string()).collect();
        if vals.iter().any(|v| v != &first[f].to_string())
            && f != "runtime"
            && f != "runtime_version"
            && f != "model"
        {
            out.push(format!(
                "{f}: {}",
                keys.iter()
                    .zip(&vals)
                    .map(|((n, _), v)| format!("{n}={v}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    out
}

pub fn run(dirs: &[PathBuf], markdown: bool) -> Result<()> {
    let keys: Vec<(String, Value)> = dirs
        .iter()
        .filter_map(|d| {
            key_of(d).map(|k| {
                (
                    d.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    k,
                )
            })
        })
        .collect();
    let diffs = key_differences(&keys);
    if keys.len() > 1 && !diffs.is_empty() {
        let rm = keys
            .iter()
            .any(|(_, k)| k["reasoning_mode"] != keys[0].1["reasoning_mode"]);
        eprintln!(
            "WARNING: these runs differ in comparability fields: {}",
            diffs.join("; ")
        );
        if rm {
            eprintln!("WARNING: reasoning mode differs: TTFT, decode and answer throughput are NOT comparable across thinking and non-thinking runs.");
        }
    }
    if keys.len() < dirs.len() && dirs.len() > 1 {
        eprintln!("note: {} of {} runs have no comparability key (recorded before it existed); mode and sampling equality is unverified for them", dirs.len() - keys.len(), dirs.len());
    }
    if markdown {
        println!("| run | client decode tok/s (n) | server decode tok/s | client/server | request tok/s | cold -> warm TTFT at largest context level (cached/prompt tokens) | draft acceptance | checks passed/expected | cancel follow-up ok |\n|---|---|---|---|---|---|---|---|---|");
    }
    for d in dirs {
        let s: Vec<Value> = load(&d.join("summary.json"))?;
        let rows: Vec<Value> = fs::read_to_string(d.join("requests.jsonl"))?
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        if markdown {
            let by = |n: &str| s.iter().find(|w| w["workload"] == n);
            let Some(i) = by("interactive") else { continue };
            let (cd, sd) = (
                i["client_decode_tps"]["mean"].as_f64(),
                i["server_decode_tps"]["mean"].as_f64(),
            );
            let ratio = cd
                .zip(sd)
                .map(|(a, b)| format!("{:.3}", a / b))
                .unwrap_or_else(|| "n/a".into());
            let lv: Vec<&Value> = rows
                .iter()
                .filter(|x| {
                    x["workload"] == "context-scaling"
                        && x["ok"] == true
                        && x["meta"]["group"].is_string()
                })
                .collect();
            let top = lv
                .iter()
                .filter_map(|x| x["meta"]["target_prompt_tokens"].as_u64())
                .max();
            let pick = |role: &str| {
                top.and_then(|t| {
                    lv.iter()
                        .find(|x| x["meta"]["group"] == format!("L{t}/{role}"))
                })
            };
            let cache = match (pick("cold"), pick("warm")) {
                (Some(c), Some(w)) => format!(
                    "{} ms -> {} ms ({}/{})",
                    r1(&c["ttft_ms"]),
                    r1(&w["ttft_ms"]),
                    if w["cached_prompt_tokens"].is_null() {
                        "cache info unavailable".into()
                    } else {
                        w["cached_prompt_tokens"].to_string()
                    },
                    w["prompt_tokens"]
                ),
                _ => "n/a".into(),
            };
            let acc = i["native"]["draft_acceptance_rate"].as_f64().or_else(|| {
                i["draft_accepted"]["mean"]
                    .as_f64()
                    .zip(i["draft_n"]["mean"].as_f64())
                    .map(|(a, n)| a / n)
            });
            let ck: Vec<String> = ["math", "structured", "coding", "tool-call"]
                .iter()
                .filter_map(|n| by(n))
                .map(|w| format!("{}/{}", w["check"]["passed"], w["check"]["expected"]))
                .collect();
            println!(
                "| {} | {} (n={}) | {} | {} | {} | {} | {} | {} | {} |",
                d.file_name().unwrap_or_default().to_string_lossy(),
                r1(&i["client_decode_tps"]["mean"]),
                i["client_decode_tps"]["n"],
                r1(&i["server_decode_tps"]["mean"]),
                ratio,
                r1(&i["request_tps"]["mean"]),
                cache,
                acc.map(|a| format!("{a:.2}"))
                    .unwrap_or_else(|| "n/a".into()),
                ck.join(", "),
                by("cancel")
                    .map(|c| c["post_cancel_followup_ok"].to_string())
                    .unwrap_or_else(|| "n/a".into())
            );
            continue;
        }
        println!("== {}", d.display());
        for w in &s {
            println!("{:16} ok {}/{} canc {} trunc {} chk {}/{} skip {} ttft_p50 {} first_tok_p50 {} cdec {}(n={}) sdec {} spre {} reqtps {} pcf {}", w["workload"].as_str().unwrap_or(""), w["successful"], w["requests"], w["cancelled"], w["truncation_rate"],
                w["check"]["passed"], w["check"]["expected"], w["check"]["skipped"], r1(&w["ttft_ms"]["p50"]), r1(&w["first_token_ms"]["p50"]), r1(&w["client_decode_tps"]["mean"]), w["client_decode_tps"]["n"], r1(&w["server_decode_tps"]["mean"]),
                r1(&w["server_prefill_tps"]["mean"]), r1(&w["request_tps"]["mean"]), w["post_cancel_followup_ok"]);
        }
        for x in rows.iter().filter(|x| x["error"].is_string()) {
            println!("  ERROR {} {}", x["workload"], x["error"]);
        }
        println!(
            "{}",
            fs::read_to_string(d.join("status.json"))?.replace('\n', " ")
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differing_reasoning_mode_is_reported() {
        let k = |m: &str| serde_json::json!({"runtime": "r", "model": "m", "quantization": "q", "context_window": 1, "suite": "s", "reasoning_mode": m, "sampling": {}});
        let same = key_differences(&[("a".into(), k("off")), ("b".into(), k("off"))]);
        assert!(same.is_empty(), "{same:?}");
        let diff = key_differences(&[("a".into(), k("off")), ("b".into(), k("effort:high"))]);
        assert_eq!(diff.len(), 1);
        assert!(
            diff[0].starts_with("reasoning_mode")
                && diff[0].contains("a=")
                && diff[0].contains("effort:high"),
            "{diff:?}"
        );
    }
}
