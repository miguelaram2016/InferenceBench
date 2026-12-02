//! Hermes agentic-suite importer: converts native `hermes-<tag>.jsonl` (written by toolkits/hermes-suite/hermes_workloads.py) into ib.record/1,
//! one `agentic_task_trial` record per trial, and verifies that the imported records reproduce the original aggregates.
//! CLI: `inferencebench hermes import <src> <out> [--meta M]` / `hermes verify <summary.json> <records>...`.
//! Rules: raw files are never modified; sessions are whitelisted field by field (the store holds account SIDs and local paths); missing stays missing.
use crate::records;

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

const IMPORTER: &str = "ib-hermes-import/1";
const SESSION_KEEP: [&str; 15] = [
    "id",
    "model",
    "started_at",
    "ended_at",
    "end_reason",
    "message_count",
    "tool_call_count",
    "api_call_count",
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "cache_write_tokens",
    "system_prompt_hash",
    "tool_names",
    "billing_provider",
];
const MSG_KEEP: [&str; 6] = [
    "role",
    "content",
    "tool_calls",
    "tool_name",
    "finish_reason",
    "timestamp",
];

fn sha_hex(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn redact(v: &mut Value) {
    match v {
        Value::String(s) => {
            let n = records::redact_user(s);
            if n != *s {
                *s = n;
            }
        }
        Value::Array(a) => a.iter_mut().for_each(redact),
        Value::Object(o) => o.values_mut().for_each(redact),
        _ => {}
    }
}
fn n(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 9e15 {
        json!(x as i64)
    } else {
        json!(x)
    }
}
fn f(v: &Value, k: &str) -> Option<f64> {
    v.get(k).and_then(Value::as_f64)
}
const WS: [char; 4] = [' ', '\n', '\t', '\r'];
/// text following each occurrence of `key`, leading whitespace skipped
fn after<'a>(s: &'a str, key: &str) -> Vec<&'a str> {
    s.match_indices(key)
        .map(|(i, _)| s[i + key.len()..].trim_start_matches(WS))
        .collect()
}

/// Tool-layer failure: JSON result with non-zero exit_code / non-empty error / success:false. Truncated (unparseable) results fall back to a prefix scan. APPROXIMATE.
pub fn tool_err(c: &str) -> bool {
    match serde_json::from_str::<Value>(c) {
        Ok(Value::Object(o)) => {
            o.get("exit_code")
                .is_some_and(|v| !v.is_null() && *v != json!(0))
                || o.get("error")
                    .is_some_and(|v| !(v.is_null() || *v == json!("") || *v == json!(false)))
                || o.get("success") == Some(&json!(false))
        }
        Ok(_) => false,
        Err(_) => {
            let s: String = c.chars().take(400).collect();
            after(&s, "\"exit_code\":")
                .iter()
                .any(|r| r.starts_with(|c: char| ('1'..='9').contains(&c)))
                || after(&s, "\"success\":")
                    .iter()
                    .any(|r| r.starts_with("false"))
                || after(&s, "\"error\":").iter().any(|r| r.starts_with('"'))
        }
    }
}

/// (tool name, first 150 chars of arguments) of the first call visible in a truncated tool_calls string.
pub fn signature(tc: &str) -> (String, String) {
    for r in after(tc, "\"name\":") {
        let Some(r) = r.strip_prefix('"') else {
            continue;
        };
        let name: String = r
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() {
            continue;
        }
        let Some(r) = r[name.len()..].strip_prefix("\",") else {
            continue;
        };
        let Some(r) = r.trim_start_matches(WS).strip_prefix("\"arguments\":") else {
            continue;
        };
        let Some(r) = r.trim_start_matches(WS).strip_prefix('"') else {
            continue;
        };
        return (
            name,
            r.chars().take_while(|c| *c != '\n').take(150).collect(),
        );
    }
    ("?".into(), tc.chars().take(100).collect())
}

#[derive(Default)]
struct Derived {
    visible: usize,
    tool_msgs: usize,
    tool_errs: usize,
    dups: usize,
}
fn derive(msgs: &[Value]) -> Derived {
    let (mut d, mut sigs) = (
        Derived::default(),
        BTreeMap::<(String, String), usize>::new(),
    );
    for m in msgs {
        match m.get("role").and_then(Value::as_str) {
            Some("assistant") => {
                if let Some(tc) = m
                    .get("tool_calls")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    d.visible += 1;
                    *sigs.entry(signature(tc)).or_default() += 1;
                }
            }
            Some("tool") => {
                d.tool_msgs += 1;
                d.tool_errs +=
                    tool_err(m.get("content").and_then(Value::as_str).unwrap_or("")) as usize;
            }
            _ => {}
        }
    }
    d.dups = sigs.values().map(|v| v - 1).sum();
    d
}

fn pick(src: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .filter_map(|k| src.get(*k).map(|v| (k.to_string(), v.clone())))
            .collect(),
    )
}

struct Src<'a> {
    file: &'a str,
    sha: &'a str,
    line: usize,
    cfg: &'a Value,
    meta: &'a Value,
    extra_caveats: &'a [String],
}

fn trial(row: &Map<String, Value>, s: &Src) -> Result<Value> {
    let v = Value::Object(row.clone());
    let task = v["task"].as_str().context("task id")?.to_string();
    let rep = v["rep"].as_i64().context("rep")?;
    let tag = v["tag"]
        .as_str()
        .or(s.cfg["tag"].as_str())
        .context("tag")?
        .to_string();
    let sess = &v["session"];
    let have_sess = sess.get("id").is_some();
    let msgs: Vec<Value> = sess
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let d = derive(&msgs);
    let rows: Vec<Value> = v["server_rows"].as_array().cloned().unwrap_or_default();
    let mut m = Map::new();
    if let Some(w) = f(&v, "wall_s") {
        m.insert("wall_s".into(), n(w));
    }
    m.insert(
        "success".into(),
        json!(v["ok"].as_bool().unwrap_or(false) as i32),
    );
    if have_sess {
        for (k, src) in [
            ("input_tokens", "input_tokens"),
            ("output_tokens", "output_tokens"),
            ("api_calls", "api_call_count"),
            ("tool_calls_session", "tool_call_count"),
            ("session_messages", "message_count"),
        ] {
            if let Some(x) = f(sess, src) {
                m.insert(k.into(), n(x));
            }
        }
        m.insert("tool_calls_visible".into(), json!(d.visible));
        m.insert("tool_result_messages".into(), json!(d.tool_msgs));
        m.insert("tool_result_errors".into(), json!(d.tool_errs));
        m.insert("tool_call_dups".into(), json!(d.dups));
    }
    let measured = !rows.is_empty();
    if measured {
        let sum = |k: &str| rows.iter().filter_map(|r| f(r, k)).sum::<f64>();
        m.insert("server_requests".into(), json!(rows.len()));
        m.insert("server_prompt_tokens".into(), n(sum("prompt_tokens")));
        m.insert("server_reused_tokens".into(), n(sum("reused")));
        if rows.iter().any(|r| f(r, "drafts_offered").is_some()) {
            m.insert("server_drafts_offered".into(), n(sum("drafts_offered")));
            m.insert("server_drafts_accepted".into(), n(sum("drafts_accepted")));
        }
        if let Some(x) = f(sess, "cache_read_tokens") {
            m.insert("session_cache_read_tokens".into(), n(x));
        }
    }
    let run_meta = s
        .meta
        .pointer(&format!("/runs/{tag}"))
        .cloned()
        .unwrap_or(Value::Null);
    let suite = if s.meta["suite"].is_null() {
        s.cfg["suite"].clone()
    } else {
        s.meta["suite"].clone()
    };
    // context uses InferenceBench's export-allowlist vocabulary (machine/runtime/model/sampling/speculative/cache/note) so sanitized exports keep it
    let mut ctx = Map::new();
    ctx.insert("suite".into(), suite.clone());
    // hardware goes under `machine`: sanitize.rs treats the key `system` as private prompt text and blanks it (reported to the InferenceBench lead)
    if !s.meta["machine"].is_null() {
        ctx.insert("machine".into(), s.meta["machine"].clone());
    }
    if let Some(c) = s.cfg.get("ctx") {
        ctx.insert("context_window".into(), c.clone());
    }
    ctx.insert(
        "cache".into(),
        json!({"reuse": if measured { "measured_per_request_server_rows" } else { "unavailable" }}),
    );
    if let Some(o) = run_meta.as_object() {
        for (k, x) in o {
            if k != "caveats" && k != "note" {
                ctx.insert(k.clone(), x.clone());
            }
        }
    }
    ctx.insert(
        "note".into(),
        json!({"harness": s.meta["harness"], "run": run_meta["note"]}),
    );
    let mut caveats = vec![
        "historical import: conditions are only what the source recorded".to_string(),
        "no controlled re-run; check context and run.config before comparing across files".to_string(),
        "tool-call and tool-result payloads were stored truncated at 400 chars: tool_calls_visible (first call per assistant message only), tool_result_errors and tool_call_dups are APPROXIMATE importer-derived metrics".to_string(),
        "reasoning tokens: the session store reported a constant 0 (thinking not requested); 0 vs not-reported is indistinguishable, so it is imported as missing (raw.session.reasoning_tokens_reported)".to_string(),
        "sampling parameters were not recorded by the harness; see context.run.sampling".to_string(),
        if measured { "cache reuse MEASURED from per-request server rows (server_prompt_tokens / server_reused_tokens)".to_string() }
        else { "cache reuse UNAVAILABLE: the endpoint exposed no per-request reuse rows; the session store's cache counter is not trusted and is not imported (missing, not zero)".to_string() },
    ];
    caveats.extend(s.extra_caveats.iter().cloned());
    if let Some(c) = s.meta["caveats"].as_array() {
        caveats.extend(c.iter().filter_map(|x| x.as_str().map(String::from)));
    }
    if let Some(c) = run_meta["caveats"].as_array() {
        caveats.extend(c.iter().filter_map(|x| x.as_str().map(String::from)));
    }
    let mut session = pick(sess, &SESSION_KEEP);
    if let Some(r) = sess.get("reasoning_tokens") {
        session["reasoning_tokens_reported"] = r.clone();
    }
    let id = &sha_hex(format!("{}:{}", s.sha, s.line).as_bytes())[..32];
    let mut rec = json!({
        "schema": records::SCHEMA, "kind": "agentic_task_trial", "id": id,
        "provenance": {"class": "historical_import", "source_file": s.file, "source_sha256": s.sha, "source_line": s.line, "importer": IMPORTER},
        "comparability": {"status": "not_verified", "caveats": caveats},
        "suite": suite,
        "task": {"id": task, "rep": rep, "fixture_seed": 1000 * (rep + 1) + task.len() as i64},
        "context": Value::Object(ctx),
        "run": {"config": s.cfg, "tag": tag},
        "metrics": m, "resources": Value::Null,
        "raw": {"case_id": format!("{task}#{rep}"), "rep": rep, "ok": v["ok"], "rc": v["rc"], "err": v["err"], "wall0_ts": v["ts"], "session": session,
                "messages": msgs.iter().map(|x| pick(x, &MSG_KEEP)).collect::<Vec<_>>(), "payload_truncated_at_chars": 400,
                "server_requests": rows,
                "cache": {"status": if measured { "measured" } else { "unavailable" }},
                "stdout_tail": v["out_tail"], "stderr_tail": v["err_tail"]},
    });
    redact(&mut rec);
    Ok(rec)
}

/// All records of one source file as JSONL text + count. Strict: every non-empty line must be a JSON object of a known kind.
pub fn build(input: &Path, meta: &Value) -> Result<(String, usize)> {
    let bytes = fs::read(input)?;
    let sha = sha_hex(&bytes);
    let file = input
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or("?")
        .to_string();
    let lines: Vec<(usize, &str)> = std::str::from_utf8(&bytes)
        .context("source is not UTF-8")?
        .lines()
        .enumerate()
        .map(|(i, l)| (i + 1, l))
        .filter(|(_, l)| !l.trim().is_empty())
        .collect();
    let mut cfg = Value::Null;
    let (mut out, mut count) = (String::new(), 0);
    let saw_done = lines.iter().any(|(_, l)| l.contains("\"kind\": \"done\""));
    let extra: Vec<String> = if saw_done {
        vec![]
    } else {
        vec!["source has no 'done' row: the run may be incomplete".into()]
    };
    for (line, text) in lines {
        let Ok(Value::Object(row)) = serde_json::from_str::<Value>(text) else {
            bail!("{file}:{line} is not a JSON object")
        };
        match row.get("kind").and_then(Value::as_str) {
            Some("config") => cfg = Value::Object(row),
            Some("task") => {
                out += &serde_json::to_string(&trial(
                    &row,
                    &Src {
                        file: &file,
                        sha: &sha,
                        line,
                        cfg: &cfg,
                        meta,
                        extra_caveats: &extra,
                    },
                )?)?;
                out.push('\n');
                count += 1;
            }
            Some("done") => {}
            k => bail!("{file}:{line} unknown kind {k:?}"),
        }
    }
    if count == 0 {
        bail!("{file}: no task rows");
    }
    Ok((out, count))
}

/// Idempotent: identical output already on disk is a no-op; different output refuses to overwrite (the source changed).
pub fn import(input: &Path, out: &Path, meta: Option<&Path>) -> Result<&'static str> {
    let meta: Value = match meta {
        Some(m) => serde_json::from_slice(&fs::read(m)?)?,
        None => Value::Null,
    };
    let (text, _) = build(input, &meta)?;
    if out.exists() {
        return if fs::read_to_string(out)? == text {
            Ok("unchanged")
        } else {
            bail!("{} exists and differs from a fresh import (source or meta changed); imports are immutable, write a new file", out.display())
        };
    }
    fs::write(out, text)?;
    Ok("written")
}

fn load(files: &[PathBuf]) -> Result<Vec<Value>> {
    let mut v = vec![];
    for f in files {
        for l in fs::read_to_string(f)?
            .lines()
            .filter(|l| !l.trim().is_empty())
        {
            v.push(serde_json::from_str(l)?);
        }
    }
    Ok(v)
}

/// Recompute the original report's per-candidate aggregates from imported trial records; returns (report lines, mismatches).
pub fn verify_aggregates(recs: &[Value], summary: &Value) -> (Vec<String>, Vec<String>) {
    let mut by: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    for r in recs {
        by.entry(r["run"]["tag"].as_str().unwrap_or("?").into())
            .or_default()
            .push(r);
    }
    let mut best: BTreeMap<String, f64> = BTreeMap::new(); // best successful tool-call count per task, across all candidates (report's "excess" baseline)
    for r in recs
        .iter()
        .filter(|r| f(&r["metrics"], "success") == Some(1.0))
    {
        let (t, c) = (
            r["task"]["id"].as_str().unwrap_or("?").to_string(),
            f(&r["metrics"], "tool_calls_session").unwrap_or(0.0),
        );
        best.entry(t).and_modify(|b| *b = b.min(c)).or_insert(c);
    }
    let (mut lines, mut bad) = (vec![], vec![]);
    for (tag, rs) in &by {
        let sum = |k: &str| {
            rs.iter()
                .map(|r| f(&r["metrics"], k).unwrap_or(0.0))
                .sum::<f64>()
        };
        let tools: f64 = rs
            .iter()
            .map(|r| {
                let v = f(&r["metrics"], "tool_calls_visible").unwrap_or(0.0);
                if v > 0.0 {
                    v
                } else {
                    f(&r["metrics"], "tool_calls_session").unwrap_or(0.0)
                }
            })
            .sum();
        let excess: f64 = rs
            .iter()
            .filter(|r| f(&r["metrics"], "success") == Some(1.0))
            .map(|r| {
                (f(&r["metrics"], "tool_calls_session").unwrap_or(0.0)
                    - best[r["task"]["id"].as_str().unwrap_or("?")])
                .max(0.0)
            })
            .sum();
        let cache_all = rs
            .iter()
            .all(|r| f(&r["metrics"], "session_cache_read_tokens").is_some());
        let (pt, ru) = (sum("server_prompt_tokens"), sum("server_reused_tokens"));
        let mut got: Vec<(&str, Option<f64>)> = vec![
            ("n", Some(rs.len() as f64)),
            ("ok", Some(sum("success"))),
            ("wall", Some(sum("wall_s") / rs.len() as f64)),
            ("inp", Some(sum("input_tokens"))),
            ("out", Some(sum("output_tokens"))),
            ("api", Some(sum("api_calls"))),
            ("tools", Some(tools)),
            (
                "err_pct",
                Some(100.0 * sum("tool_result_errors") / sum("tool_result_messages").max(1.0)),
            ),
            ("dups", Some(sum("tool_call_dups"))),
            ("excess", Some(excess)),
            (
                "reuse",
                if pt > 0.0 {
                    Some(100.0 * ru / pt)
                } else {
                    None
                },
            ),
            (
                "timeouts",
                Some(rs.iter().filter(|r| r["raw"]["rc"] == "timeout").count() as f64),
            ),
            (
                "cache",
                if cache_all {
                    Some(sum("session_cache_read_tokens"))
                } else {
                    None
                },
            ),
        ];
        got.sort_by_key(|(k, _)| *k);
        for (k, g) in got {
            let want = summary
                .pointer(&format!("/{tag}/{k}"))
                .and_then(Value::as_f64);
            let line = format!("{tag:11} {k:9} imported={g:?} report={want:?}");
            // report values are rounded to 1 decimal (Python half-even): compare the unrounded import within half a unit
            let ok = match (g, want) {
                (Some(a), Some(b)) => (a - b).abs() <= 0.05 + 1e-6,
                (None, None) => true,
                _ => false,
            };
            // by design: an endpoint with no per-request reuse rows has cache = missing here, while the original aggregator printed its untrusted 0
            let by_design = k == "cache" && g.is_none() && want == Some(0.0);
            lines.push(format!(
                "{} {line}{}",
                if ok || by_design { "ok " } else { "BAD" },
                if by_design {
                    "   (by design: unavailable, not zero)"
                } else {
                    ""
                }
            ));
            if !ok && !by_design {
                bad.push(line);
            }
        }
        let reas = summary
            .pointer(&format!("/{tag}/reas"))
            .and_then(Value::as_f64);
        lines.push(format!("ok  {tag:11} reas      imported=missing report={reas:?}   (by design: constant 0 not trusted)"));
    }
    (lines, bad)
}

pub fn verify(summary: &Path, files: &[PathBuf]) -> Result<()> {
    records::validate(files)?;
    let recs = load(files)?;
    if recs.is_empty() {
        bail!(
            "no trial records in {} file(s): nothing to verify",
            files.len()
        );
    }
    let mut ids = std::collections::BTreeSet::new();
    for r in &recs {
        if !ids.insert(r["id"].as_str().unwrap_or("").to_string()) {
            bail!("duplicate record id {}", r["id"]);
        }
    }
    let (lines, bad) = verify_aggregates(&recs, &serde_json::from_slice(&fs::read(summary)?)?);
    lines.iter().for_each(|l| println!("{l}"));
    if !bad.is_empty() {
        bail!("{} aggregate(s) do not reproduce the report", bad.len());
    }
    println!(
        "{} trial records, ids unique, all aggregates reproduce the original report",
        recs.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(dir: &Path) -> PathBuf {
        let sess = |calls: i64, cache: i64| {
            json!({"id": "s1", "user_id": "sid:S-1-5-21-1-2-3", "origin_json": "{\"u\":\"x\"}", "cwd": "C:\\\\Users\\\\zed99\\\\w", "model": "m", "tool_call_count": calls, "api_call_count": 3,
            "input_tokens": 100, "output_tokens": 10, "cache_read_tokens": cache, "reasoning_tokens": 0, "message_count": 4, "tool_names": "h",
            "messages": [{"role": "assistant", "tool_calls": "[{\"function\": {\"name\": \"terminal\", \"arguments\": \"{\\\"command\\\": \\\"ls\\\"}\"}}]", "content": ""},
                         {"role": "tool", "content": "{\"output\": \"x\", \"exit_code\": 1}"}, {"role": "assistant", "tool_calls": "[{\"function\": {\"name\": \"terminal\", \"arguments\": \"{\\\"command\\\": \\\"ls\\\"}\"}}]"},
                         {"role": "tool", "content": "{\"output\": \"ok\", \"exit_code\": 0}"}]})
        };
        let rows = [
            json!({"kind": "config", "tag": "t", "port": 1, "hermes": "C:\\\\Users\\\\zed99\\\\h.exe"}),
            json!({"kind": "task", "task": "repo", "rep": 0, "ok": true, "wall_s": 6.2, "rc": 0, "err": null, "ts": 1.0, "tag": "t", "session": sess(2, 50), "out_tail": "", "err_tail": "",
                   "server_rows": [{"prompt_tokens": 80, "reused": 40, "drafts_offered": 10, "drafts_accepted": 7}]}),
            json!({"kind": "task", "task": "memory", "rep": 1, "ok": false, "wall_s": 4.0, "rc": 0, "err": null, "ts": 2.0, "tag": "t", "session": sess(1, 0), "out_tail": "", "err_tail": "", "server_rows": []}),
            json!({"kind": "done", "tag": "t"}),
        ];
        let p = dir.join("hermes-t.jsonl");
        fs::write(
            &p,
            rows.iter()
                .map(|r| r.to_string())
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        p
    }
    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ib-hermes-{name}-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn import_is_idempotent_valid_and_scrubbed() {
        let d = tmp("idem");
        let src = fixture(&d);
        let out = d.join("o.jsonl");
        assert_eq!(import(&src, &out, None).unwrap(), "written");
        let first = fs::read(&out).unwrap();
        assert_eq!(import(&src, &out, None).unwrap(), "unchanged");
        assert_eq!(fs::read(&out).unwrap(), first);
        records::validate(std::slice::from_ref(&out)).unwrap();
        let text = String::from_utf8(first).unwrap();
        assert!(
            !text.contains("S-1-5")
                && !text.contains("zed99")
                && !text.contains("origin_json")
                && !text.contains("\"cwd\""),
            "session identifiers must not leak"
        );
        assert_eq!(text.lines().count(), 2);
        fs::write(
            &src,
            fs::read_to_string(&src).unwrap().replace("6.2", "6.3"),
        )
        .unwrap();
        assert!(
            import(&src, &out, None).is_err(),
            "changed source must not silently overwrite"
        );
        fs::remove_dir_all(d).ok();
    }
    #[test]
    fn missing_stays_missing_and_cache_status_is_explicit() {
        let d = tmp("miss");
        let src = fixture(&d);
        let (text, _) = build(&src, &Value::Null).unwrap();
        let recs: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let (a, b) = (&recs[0], &recs[1]);
        assert_eq!(a["raw"]["case_id"], "repo#0");
        assert_eq!(
            a["context"]["cache"]["reuse"],
            "measured_per_request_server_rows"
        );
        assert_eq!(a["raw"]["cache"]["status"], "measured");
        assert_eq!(a["metrics"]["server_reused_tokens"], 40);
        assert_eq!(a["metrics"]["server_drafts_accepted"], 7);
        assert_eq!(b["raw"]["cache"]["status"], "unavailable");
        assert_eq!(b["context"]["cache"]["reuse"], "unavailable");
        for k in [
            "server_prompt_tokens",
            "server_reused_tokens",
            "session_cache_read_tokens",
            "server_drafts_offered",
        ] {
            assert!(
                b["metrics"].get(k).is_none(),
                "{k} must be absent, not zero"
            );
        }
        for r in &recs {
            assert!(r["metrics"].get("reasoning_tokens").is_none());
            assert_eq!(r["raw"]["session"]["reasoning_tokens_reported"], 0);
        }
        assert_eq!(a["metrics"]["success"], 1);
        assert_eq!(b["metrics"]["success"], 0);
        assert_eq!(a["task"]["fixture_seed"], 1000 + 4);
        assert_eq!(a["metrics"]["tool_call_dups"], 1);
        assert_eq!(a["metrics"]["tool_result_errors"], 1);
        fs::remove_dir_all(d).ok();
    }
    #[test]
    fn tool_error_heuristic() {
        assert!(tool_err(r#"{"output": "x", "exit_code": 1}"#));
        assert!(!tool_err(
            r#"{"output": "x", "exit_code": 0, "error": null}"#
        ));
        assert!(tool_err(r#"{"error": "boom"}"#));
        assert!(tool_err(
            r#"{"output": "cut off mid-str", "exit_code": 2, "err"#
        ));
        assert!(!tool_err(r#"{"output": "cut off", "exit_code": 0, "er"#));
        assert!(tool_err(r#"{"success": false}"#));
    }
    #[test]
    fn call_signature() {
        let (nm, args) = signature(
            r#"[{"id": "c1", "function": {"name": "terminal", "arguments": "{\"command\": \"ls\"}"}}]"#,
        );
        assert_eq!(nm, "terminal");
        assert!(args.starts_with("{\\\"command"));
        assert_eq!(signature("garbage").0, "?");
        let (n2, a2) =
            signature(r#"[{"function": {"name": "read_file", "arguments": "{\"path\": \"a\"}"}}]"#);
        assert_eq!(n2, "read_file");
        assert_ne!(a2, args);
    }
    #[test]
    fn aggregates_reproduce_and_mismatch_is_caught() {
        let d = tmp("agg");
        let src = fixture(&d);
        let (text, _) = build(&src, &Value::Null).unwrap();
        let recs: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        // n=2 ok=1 wall=(6.2+4)/2=5.1 inp=200 out=20 api=6 tools=visible 2+2=4 err 2/4=50% dups 2 excess: ok trial calls 2, best 2 -> 0; reuse 40/80=50
        let good = json!({"t": {"n": 2, "ok": 1, "wall": 5.1, "inp": 200, "out": 20, "reas": 0, "cache": 0, "api": 6, "tools": 4, "err_pct": 50.0, "dups": 2, "excess": 0, "reuse": 50.0, "timeouts": 0}});
        let (_, bad) = verify_aggregates(&recs, &good);
        assert!(bad.is_empty(), "{bad:?}");
        let mut worse = good.clone();
        worse["t"]["ok"] = json!(2);
        worse["t"]["reuse"] = json!(null);
        assert_eq!(verify_aggregates(&recs, &worse).1.len(), 2);
        fs::remove_dir_all(d).ok();
    }
}
