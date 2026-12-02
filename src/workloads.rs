//! Workload definitions, execution and summaries. All kinds share one HTTP transport (transport.rs).
//! kinds: chat (repeat one prompt) | tasks (graded task set x trials) | context_scale (needle at several context sizes,
//! cold / warm / prefix-reuse) | agent (scripted multi-turn tool loop).
use crate::grade::{Check, Output};
use crate::stats::dist;
use crate::transport::{send, Case, Ctx, Row};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Instant};
use tokio::{sync::Semaphore, task::JoinSet};

fn one() -> usize {
    1
}
fn chat() -> String {
    "chat".into()
}
fn yes_u() -> usize {
    6
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Task {
    pub id: String,
    pub prompt: String,
    #[serde(default)]
    pub system: Option<String>,
    #[serde(default)]
    pub check: Option<Check>,
    #[serde(default)]
    pub max_tokens: Option<u64>,
    #[serde(default)]
    pub tools: Option<Value>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Workload {
    pub name: String,
    #[serde(default = "chat")]
    pub kind: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default = "one")]
    pub repeat_prompt: usize,
    #[serde(default = "one")]
    pub concurrency: usize,
    #[serde(default = "one")]
    pub requests: usize,
    #[serde(default)]
    pub warmup: usize,
    #[serde(default = "one")]
    pub trials: usize,
    pub max_tokens: u64,
    #[serde(default)]
    pub expected_exact: Option<String>,
    #[serde(default)]
    pub check: Option<Check>,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default)]
    pub sampling: Value,
    #[serde(default)]
    pub system: Option<String>,
    #[serde(default)]
    pub cancel_after_ms: Option<u64>,
    #[serde(default)]
    pub tools: Option<Value>,
    #[serde(default)]
    pub tasks: Vec<Task>,
    #[serde(default)]
    pub tasks_file: Option<PathBuf>,
    #[serde(default)]
    pub context_levels: Vec<u64>,
    /// context_scale only: independent repetitions of every (level, role) cell. Each repeat uses its own nonce, so every cold request is cold.
    #[serde(default = "one")]
    pub repeats: usize,
    #[serde(default)]
    pub tool_results: BTreeMap<String, String>,
    #[serde(default = "yes_u")]
    pub max_turns: usize,
}

pub fn validate(w: &Workload) -> Result<()> {
    if w.name.is_empty()
        || w.requests == 0
        || w.concurrency == 0
        || w.max_tokens == 0
        || w.repeat_prompt == 0
        || w.trials == 0
    {
        bail!("invalid workload: {}", w.name);
    }
    match w.kind.as_str() {
        "chat" | "agent" if w.prompt.is_empty() => bail!("workload {} needs a prompt", w.name),
        "tasks" if w.tasks.is_empty() && w.tasks_file.is_none() => bail!("workload {} needs tasks or tasks_file", w.name),
        "context_scale" if w.repeats == 0 || w.repeats > 100 => bail!("workload {}: repeats must be 1..=100", w.name),
        "context_scale" if w.context_levels.is_empty() => bail!("workload {} needs context_levels", w.name),
        // Study lesson, reproduced live on Basalt: with a small cap the model spends it all reasoning and never answers.
        "context_scale" if w.max_tokens < 1024 => bail!("workload {}: context_scale needs max_tokens >= 1024 (retrieval answers get truncated inside reasoning otherwise)", w.name),
        "chat" | "agent" | "tasks" | "context_scale" => {}
        k => bail!("unknown workload kind {k}"),
    }
    if w.prompt.len().saturating_mul(w.repeat_prompt) > 16_000_000
        || w.context_levels.iter().any(|l| *l > 4_000_000)
    {
        bail!("prompt exceeds safety limit");
    }
    Ok(())
}

/// Sampling forwarded to the server: config-level, then workload-level, then legacy `seed`.
pub fn sampling(base: &Value, w: &Workload) -> Value {
    let mut m: Map<String, Value> = base.as_object().cloned().unwrap_or_default();
    if let Some(o) = w.sampling.as_object() {
        m.extend(o.clone());
    }
    if let Some(s) = w.seed {
        m.insert("seed".into(), json!(s));
    }
    Value::Object(m)
}

fn msgs(system: &Option<String>, user: String) -> Vec<Value> {
    let mut v = Vec::new();
    if let Some(s) = system {
        v.push(json!({"role": "system", "content": s}));
    }
    v.push(json!({"role": "user", "content": user}));
    v
}

fn load_tasks(w: &Workload) -> Result<Vec<Task>> {
    let mut t = w.tasks.clone();
    if let Some(f) = &w.tasks_file {
        for l in std::fs::read_to_string(f)
            .with_context(|| format!("tasks_file {}", f.display()))?
            .lines()
            .filter(|l| !l.trim().is_empty())
        {
            t.push(serde_json::from_str(l)?);
        }
    }
    Ok(t)
}

/// Deterministic pseudo-text (xorshift) so the filler is not degenerate repetition.
fn filler(chars: usize, mut s: u64) -> String {
    const W: [&str; 16] = [
        "river", "stone", "lamp", "orbit", "cedar", "ledger", "harbor", "violet", "anchor",
        "meadow", "copper", "signal", "winter", "pocket", "marble", "engine",
    ];
    let mut out = String::with_capacity(chars + 16);
    while out.len() < chars {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        out.push_str(W[(s % 16) as usize]);
        out.push(if s.is_multiple_of(11) { '.' } else { ' ' });
    }
    out.truncate(chars);
    out
}

pub fn cases(cfg_sampling: &Value, w: &Workload) -> Result<Vec<Case>> {
    let extra = sampling(cfg_sampling, w);
    let check = w
        .check
        .clone()
        .or_else(|| w.expected_exact.clone().map(|v| Check::Exact { value: v }));
    let mut out = Vec::new();
    match w.kind.as_str() {
        "chat" => {
            for _ in 0..w.requests {
                out.push(Case {
                    id: w.name.clone(),
                    messages: msgs(&w.system, w.prompt.repeat(w.repeat_prompt)),
                    tools: w.tools.clone(),
                    max_tokens: w.max_tokens,
                    check: check.clone(),
                    cancel_after_ms: w.cancel_after_ms,
                    extra: extra.clone(),
                    meta: Value::Null,
                })
            }
        }
        "tasks" => {
            for t in load_tasks(w)? {
                for _ in 0..w.trials {
                    out.push(Case {
                        id: t.id.clone(),
                        messages: msgs(&t.system.clone().or(w.system.clone()), t.prompt.clone()),
                        tools: t.tools.clone().or(w.tools.clone()),
                        max_tokens: t.max_tokens.unwrap_or(w.max_tokens),
                        check: t.check.clone(),
                        cancel_after_ms: None,
                        extra: extra.clone(),
                        meta: Value::Null,
                    })
                }
            }
        }
        k => bail!("kind {k} is not a flat case workload"),
    }
    Ok(out)
}

pub async fn batch(
    cx: &Arc<Ctx>,
    w: &Workload,
    cs: Vec<Case>,
    phase: &'static str,
    concurrency: usize,
) -> (Vec<Row>, f64) {
    let sem = Arc::new(Semaphore::new(concurrency));
    let mut tasks = JoinSet::new();
    let start = Instant::now();
    let trials_per = if w.kind == "tasks" { w.trials } else { 1 };
    for (id, c) in cs.into_iter().enumerate() {
        let permit = sem.clone().acquire_owned().await.expect("semaphore");
        let (cx, name) = (cx.clone(), w.name.clone());
        tasks.spawn(async move {
            let _p = permit;
            send(&cx, &c, &name, phase, id, id % trials_per).await
        });
    }
    let mut rows = Vec::new();
    while let Some(r) = tasks.join_next().await {
        match r {
            Ok(r) => rows.push(r),
            // a panicked or cancelled task must not silently shrink the run: record it as a failed row so the run reports failure
            Err(e) => rows.push(Row {
                ok: false,
                error: Some(format!("task failed: {e}")),
                ..Default::default()
            }),
        }
    }
    rows.sort_by_key(|r| r.id);
    (rows, start.elapsed().as_secs_f64())
}

/// needle-in-filler prompt of about `tokens` tokens; `cpt` = chars per token estimate (recalibrated from server usage).
fn context_prompt(tokens: u64, cpt: f64, nonce: &str, code: &str) -> String {
    let n = (tokens as f64 * cpt) as usize;
    let (a, b) = (filler(n / 2, 7 ^ tokens), filler(n / 2, 13 ^ tokens));
    format!("[{nonce}] {a} The vault access code is {code}. {b}\n\n")
}

/// Haystack goes in the SYSTEM message, the question in the user message: runtimes that only reuse a shared system-role
/// prefix (Basalt) and ones that reuse any common prefix (llama.cpp) can both be measured with the same prompt shape.
pub fn level_messages(base: &str, question: &str) -> Vec<Value> {
    vec![
        json!({"role": "system", "content": base}),
        json!({"role": "user", "content": question}),
    ]
}

pub async fn context_scale(cx: &Arc<Ctx>, w: &Workload, cfg_sampling: &Value) -> Vec<Row> {
    let extra = sampling(cfg_sampling, w);
    let epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let (mut cpt, mut rows, mut id) = (3.5f64, Vec::new(), 0usize);
    let mut levels = w.context_levels.clone();
    levels.sort();
    'sweep: for l in levels {
        let code = format!("K{:05}", (l * 7919) % 99991);
        let q = "What is the vault access code? Answer with the code only.";
        for rep in 0..w.repeats.max(1) {
            // a fresh nonce per repeat: the repeat's cold request cannot hit the cache of an earlier repeat
            let nonce = format!("{epoch:x}-{rep}");
            // cold and warm MUST be byte-identical; prefix_reuse shares the prefix and changes only the question
            let base = context_prompt(l, cpt, &nonce, &code);
            for (role, question) in [
                ("cold", q),
                ("warm", q),
                (
                    "prefix_reuse",
                    "Name any one word from the passage, nothing else.",
                ),
            ] {
                let c = Case {
                    id: format!("L{l}"),
                    messages: level_messages(&base, question),
                    tools: None,
                    max_tokens: w.max_tokens,
                    check: (role != "prefix_reuse").then(|| Check::Contains {
                        value: code.clone(),
                    }),
                    cancel_after_ms: None,
                    extra: extra.clone(),
                    meta: json!({"group": format!("L{l}/{role}"), "role": role, "target_prompt_tokens": l, "chars_per_token_used": cpt, "repeat": rep}),
                };
                let r = send(cx, &c, &w.name, "measured", id, rep).await;
                id += 1;
                if role == "cold" {
                    if let Some(p) = r.prompt_tokens.filter(|p| *p > 0) {
                        // Calibrate chars/token from the server's own count, but clamp: a server that reports nonsense usage (or none that
                        // scales with the prompt) must not make later prompts grow without bound.
                        cpt = (base.len() as f64 / p as f64).clamp(1.0, 8.0);
                    }
                }
                let failed = !r.ok;
                rows.push(r);
                if failed {
                    break 'sweep; // a level that errors (e.g. over the server's context) ends the sweep for larger levels too
                }
            }
        }
    }
    rows
}

/// One scripted agent episode: model calls tools, harness answers from `tool_results`, ends on a plain answer or max_turns.
pub async fn agent_episode(cx: &Arc<Ctx>, w: &Workload, cfg_sampling: &Value, id: usize) -> Row {
    let extra = sampling(cfg_sampling, w);
    let mut m = msgs(&w.system, w.prompt.clone());
    let mut agg = Row {
        id,
        workload: w.name.clone(),
        phase: "measured".into(),
        case_id: w.name.clone(),
        ..Default::default()
    };
    let (mut turns, mut ncalls, mut valid_calls) = (0u64, 0u64, 0u64);
    let t0 = Instant::now();
    let mut final_row: Option<Row> = None;
    for _ in 0..w.max_turns {
        let c = Case {
            id: w.name.clone(),
            messages: m.clone(),
            tools: w.tools.clone(),
            max_tokens: w.max_tokens,
            check: None,
            cancel_after_ms: None,
            extra: extra.clone(),
            meta: Value::Null,
        };
        let r = send(cx, &c, &w.name, "measured", id, 0).await;
        turns += 1;
        if turns == 1 {
            agg.ttft_ms = r.ttft_ms;
            agg.first_token_ms = r.first_token_ms;
        }
        agg.prompt_tokens = Some(agg.prompt_tokens.unwrap_or(0) + r.prompt_tokens.unwrap_or(0));
        agg.completion_tokens =
            Some(agg.completion_tokens.unwrap_or(0) + r.completion_tokens.unwrap_or(0));
        agg.reasoning_chars += r.reasoning_chars;
        if !r.ok {
            agg.error = r.error.clone();
            agg.http_status = r.http_status;
            final_row = Some(r);
            break;
        }
        if r.tool_calls.is_empty() {
            final_row = Some(r);
            break;
        }
        let calls: Vec<Value> = r.tool_calls.iter().map(|t| json!({"id": t["id"], "type": "function", "function": {"name": t["name"], "arguments": t["arguments"]}})).collect();
        m.push(json!({"role": "assistant", "content": r.output, "tool_calls": calls}));
        for t in &r.tool_calls {
            ncalls += 1;
            if serde_json::from_str::<Value>(t["arguments"].as_str().unwrap_or(""))
                .map(|v| v.is_object())
                .unwrap_or(false)
            {
                valid_calls += 1;
            }
            let res = w
                .tool_results
                .get(t["name"].as_str().unwrap_or(""))
                .cloned()
                .unwrap_or_else(|| "ok".into());
            m.push(json!({"role": "tool", "tool_call_id": t["id"], "content": res}));
        }
        final_row = Some(r);
    }
    agg.end_to_end_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let f = final_row.unwrap_or_default();
    agg.ok = agg.error.is_none() && f.tool_calls.is_empty(); // ran out of turns while still calling tools = not completed
    if agg.ok {
        agg.error = None;
    } else if agg.error.is_none() {
        agg.error = Some("did not finish within max_turns".into());
    }
    agg.output = f.output.clone();
    agg.finish_reason = f.finish_reason.clone();
    agg.truncated = f.truncated;
    if agg.ok {
        if let Some(c) = w.check.clone() {
            agg.deferred = Some((c, f.tool_calls.clone())); // graded after the measured window
        }
    }
    agg.has_check = w.check.is_some();
    agg.meta = json!({"turns": turns, "tool_calls": ncalls, "valid_tool_calls": valid_calls});
    agg
}

/// Run every deferred grader. Called once the measured window is closed, so grading cost never lands inside it.
pub fn grade_deferred(rows: &mut [Row]) {
    for r in rows.iter_mut() {
        let Some((c, calls)) = r.deferred.take() else {
            continue;
        };
        let g = crate::grade::grade(
            &c,
            &Output {
                text: &r.output,
                tool_calls: &calls,
            },
        );
        r.check_detail = Some(g.detail);
        if g.skipped {
            r.check_skipped = true;
            r.has_check = false;
        } else {
            r.check_pass = Some(g.pass);
        }
    }
}

fn d(rows: &[&Row], f: impl Fn(&Row) -> Option<f64>) -> Value {
    dist(&rows.iter().filter_map(|r| f(r)).collect::<Vec<_>>())
}

/// Summary over measured rows. Missing measurements stay absent (n = 0), never zero.
pub fn summarize(rows: &[Row], wall: f64) -> Value {
    let real: Vec<&Row> = rows.iter().filter(|r| !r.cancelled).collect();
    let ok: Vec<&Row> = real.iter().cloned().filter(|r| r.ok).collect();
    let complete_usage = !ok.is_empty() && ok.iter().all(|r| r.completion_tokens.is_some());
    let tokens: Option<u64> =
        complete_usage.then(|| ok.iter().filter_map(|r| r.completion_tokens).sum());
    let scored: Vec<&Row> = ok
        .iter()
        .cloned()
        .filter(|r| r.check_pass.is_some())
        .collect();
    let pass = scored.iter().filter(|r| r.check_pass == Some(true)).count();
    let (cp, pp): (u64, u64) =
        ok.iter()
            .filter(|r| r.cached_prompt_tokens.is_some())
            .fold((0, 0), |a, r| {
                (
                    a.0 + r.cached_prompt_tokens.unwrap_or(0),
                    a.1 + r.prompt_tokens.unwrap_or(0),
                )
            });
    let failed: Vec<&Row> = real.iter().cloned().filter(|r| !r.ok).collect();
    let timeouts = failed
        .iter()
        .filter(|r| r.error.as_deref().is_some_and(|e| e.contains("timeout")))
        .count();
    let expected = real.iter().filter(|r| r.has_check).count();
    let n = real.len().max(1) as f64;
    json!({
        "requests": rows.len(), "cancelled": rows.len() - real.len(), "successful": ok.len(), "failed": real.len() - ok.len(), "wall_seconds": wall,
        "error_rate": (!real.is_empty()).then(|| (real.len() - ok.len()) as f64 / n),
        "truncation_rate": (!ok.is_empty()).then(|| ok.iter().filter(|r| r.truncated).count() as f64 / ok.len() as f64),
        "completion_rate": (!real.is_empty()).then(|| ok.iter().filter(|r| !r.truncated).count() as f64 / n),
        "check": {"scored": scored.len(), "passed": pass, "skipped": real.iter().filter(|r| r.check_skipped).count(), "pass_rate_of_scored": (!scored.is_empty()).then(|| pass as f64 / scored.len() as f64),
                  "expected": expected, "pass_rate_all_attempts": (expected > 0).then(|| pass as f64 / expected as f64)},
        "completion_token_usage_complete_for_successes": complete_usage, "completion_tokens_successful": tokens,
        "aggregate_output_tokens_per_second": tokens.map(|t| t as f64 / wall.max(1e-9)),   // includes ramp-up, drain, prefill
        "successful_requests_per_second": ok.len() as f64 / wall.max(1e-9),
        "cache": {"observations": ok.iter().filter(|r| r.cached_prompt_tokens.is_some()).count(), "cached_prompt_tokens": cp, "prompt_tokens_with_cache_info": pp},
        "reasoning_observed": ok.iter().any(|r| r.reasoning_chars > 0 || r.reasoning_tokens.unwrap_or(0) > 0),
        "latency_scope": "ttft/first_token/e2e/decode distributions are over SUCCESSFUL requests only; see `failures` and `e2e_ms_all_attempts` for the rest",
        "failures": {"count": real.len() - ok.len(), "timeouts": timeouts, "e2e_ms": d(&failed, |r| Some(r.end_to_end_ms)),
                     "note": "a timed-out request's e2e is a lower bound on its true latency (right-censored)"},
        "censored_observations": timeouts,
        "e2e_ms_all_attempts": d(&real, |r| Some(r.end_to_end_ms)),
        "ttft_ms": d(&ok, |r| r.ttft_ms), "first_token_ms": d(&ok, |r| r.first_token_ms), "first_event_ms": d(&ok, |r| r.first_event_ms),
        "reasoning_tokens": d(&ok, |r| r.reasoning_tokens.map(|x| x as f64)), "draft_n": d(&ok, |r| r.draft_n.map(|x| x as f64)), "draft_accepted": d(&ok, |r| r.draft_accepted.map(|x| x as f64)), "e2e_ms": d(&ok, |r| Some(r.end_to_end_ms)),
        "client_decode_tps": d(&ok, |r| r.client_decode_tps), "request_tps": d(&ok, |r| r.request_tps),
        "server_decode_tps": d(&ok, |r| r.server_decode_tps), "server_prefill_tps": d(&ok, |r| r.server_prefill_tps),
        "prompt_tokens": d(&ok, |r| r.prompt_tokens.map(|x| x as f64)), "completion_tokens": d(&ok, |r| r.completion_tokens.map(|x| x as f64)),
        "metric_sources": {"client_measured": ["ttft_ms", "first_token_ms", "first_event_ms", "e2e_ms", "client_decode_tps", "request_tps", "aggregate_output_tokens_per_second"],
                           "server_reported": ["server_decode_tps", "server_prefill_tps", "reasoning_tokens", "draft_n", "draft_accepted", "prompt_tokens", "completion_tokens", "cache.cached_prompt_tokens"]},
    })
}

/// Summary plus per-group breakdown (task id, or context level/role).
pub fn summarize_groups(rows: &[Row], wall: f64) -> Value {
    let mut s = summarize(rows, wall);
    let mut g: BTreeMap<String, Vec<Row>> = BTreeMap::new();
    for r in rows {
        let k = r.meta["group"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| r.case_id.clone());
        g.entry(k).or_default().push(r.clone());
    }
    if g.len() > 1 {
        s["groups"] = Value::Object(
            g.iter()
                .map(|(k, v)| (k.clone(), summarize(v, wall)))
                .collect(),
        );
    }
    if rows.iter().any(|r| r.meta.get("turns").is_some()) {
        let t: Vec<f64> = rows
            .iter()
            .filter_map(|r| r.meta["turns"].as_f64())
            .collect();
        let (c, v): (f64, f64) = rows.iter().fold((0., 0.), |a, r| {
            (
                a.0 + r.meta["tool_calls"].as_f64().unwrap_or(0.),
                a.1 + r.meta["valid_tool_calls"].as_f64().unwrap_or(0.),
            )
        });
        s["agent"] = json!({"turns": dist(&t), "tool_calls": c, "valid_tool_calls": v, "tool_call_validity": (c > 0.).then(|| v / c)});
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(ok: bool, tps: Option<f64>, trunc: bool) -> Row {
        Row {
            ok,
            client_decode_tps: tps,
            truncated: trunc,
            completion_tokens: Some(10),
            end_to_end_ms: 100.0,
            ..Default::default()
        }
    }
    #[test]
    fn missing_decode_is_unavailable_not_zero() {
        let s = summarize(&[row(true, None, false)], 1.0);
        assert_eq!(s["client_decode_tps"]["n"], 0);
        assert!(s["client_decode_tps"].get("mean").is_none());
    }
    #[test]
    fn rates() {
        let s = summarize(
            &[
                row(true, Some(5.), true),
                row(true, Some(7.), false),
                row(false, None, false),
                Row {
                    cancelled: true,
                    ok: true,
                    ..Default::default()
                },
            ],
            2.0,
        );
        assert_eq!(s["cancelled"], 1);
        assert_eq!(s["failed"], 1);
        assert!((s["error_rate"].as_f64().unwrap() - 1. / 3.).abs() < 1e-9);
        assert_eq!(s["truncation_rate"], 0.5);
        assert_eq!(s["client_decode_tps"]["mean"], 6.0);
    }
    #[test]
    fn filler_is_deterministic_and_sized() {
        assert_eq!(filler(100, 3), filler(100, 3));
        assert_eq!(filler(100, 3).len(), 100);
        assert_ne!(filler(100, 3), filler(100, 4));
    }
    // regressions from live validation ------------------------------------------------------------------------------
    #[test]
    fn cold_and_warm_prompts_are_identical_and_prefix_reuse_shares_the_prefix() {
        let base = context_prompt(500, 3.5, "n", "K1");
        let (cold, warm, reuse) = (
            level_messages(&base, "Q"),
            level_messages(&base, "Q"),
            level_messages(&base, "other"),
        );
        assert_eq!(cold, warm);
        assert_eq!(cold[0], reuse[0]);
        assert_ne!(cold[1], reuse[1]);
        assert!(base.contains("K1"));
    }
    #[test]
    fn failed_requests_still_count_against_the_check_denominator() {
        let ok = Row {
            ok: true,
            has_check: true,
            check_pass: Some(true),
            ..Default::default()
        };
        let failed = Row {
            ok: false,
            has_check: true,
            ..Default::default()
        };
        let unscored = Row {
            ok: true,
            has_check: false,
            ..Default::default()
        }; // e.g. prefix_reuse probe: not part of the check
        let s = summarize(&[ok, failed, unscored], 1.0);
        assert_eq!(s["check"]["expected"], 2);
        assert_eq!(s["check"]["pass_rate_all_attempts"], 0.5);
    }
    #[test]
    fn context_scale_rejects_small_token_cap() {
        let w: Workload = serde_json::from_value(json!({"name": "c", "kind": "context_scale", "context_levels": [1000], "max_tokens": 32})).unwrap();
        assert!(validate(&w).unwrap_err().to_string().contains("1024"));
        let w: Workload = serde_json::from_value(json!({"name": "c", "kind": "context_scale", "context_levels": [1000], "max_tokens": 2048})).unwrap();
        assert!(validate(&w).is_ok());
    }
    #[test]
    fn validation() {
        let w: Workload =
            serde_json::from_value(json!({"name": "a", "kind": "tasks", "max_tokens": 5})).unwrap();
        assert!(validate(&w).is_err());
        let w: Workload =
            serde_json::from_value(json!({"name": "a", "prompt": "x", "max_tokens": 5})).unwrap();
        assert!(validate(&w).is_ok());
    }
}
