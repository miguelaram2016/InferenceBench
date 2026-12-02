//! One streaming chat request against an OpenAI-compatible endpoint, with client-side timing.
//! Metrics are labelled by source: `client_*` are measured here, `server_*` are copied from what the server reported.
use crate::grade::Check;
use crate::{chunk, sse::Sse};
use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use serde::Serialize;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
pub struct Case {
    pub id: String,
    pub messages: Vec<Value>,
    pub tools: Option<Value>,
    pub max_tokens: u64,
    pub check: Option<Check>,
    pub cancel_after_ms: Option<u64>,
    pub extra: Value, // sampling and other body fields: temperature, seed, reasoning_effort, ...
    pub meta: Value,  // free labels copied into the row (group, level, role, ...)
}

#[derive(Debug, Default, Serialize, Clone)]
pub struct Row {
    pub id: usize,
    pub workload: String,
    pub phase: String,
    pub case_id: String,
    pub trial: usize,
    pub ok: bool,
    pub cancelled: bool,
    pub error: Option<String>,
    pub http_status: Option<u16>,
    pub ttft_ms: Option<f64>, // client: dispatch -> first visible content
    pub first_event_ms: Option<f64>, // client: dispatch -> first SSE data event of any kind (even an empty role delta)
    pub first_token_ms: Option<f64>, // client: dispatch -> first delta of any kind (reasoning, content, tool call)
    pub end_to_end_ms: f64,
    pub client_decode_window_ms: Option<f64>,
    pub client_decode_tps: Option<f64>, // (server completion_tokens - 1) / (first token -> last token). Approximate; includes reasoning tokens
    pub request_tps: Option<f64>, // server completion_tokens / whole request time (includes prefill and queueing)
    pub content_chunks: u64,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>, // server-reported usage.completion_tokens_details.reasoning_tokens, if any
    pub draft_n: Option<u64>, // server-reported speculative drafts proposed / accepted (llama.cpp-style `timings`), if any
    pub draft_accepted: Option<u64>,
    pub cached_prompt_tokens: Option<u64>,
    pub server_prefill_tps: Option<f64>, // server-reported (llama.cpp `timings`), null if the server does not report it
    pub server_decode_tps: Option<f64>,
    pub server_timings: Option<Value>,
    pub finish_reason: Option<String>,
    pub truncated: bool,     // finish_reason == "length"
    pub check_skipped: bool, // grader could not run (optional dependency missing); neither pass nor fail
    pub has_check: bool, // a grader was attached (so a failed request still counts as a failed check)
    pub check_pass: Option<bool>,
    pub check_detail: Option<String>,
    pub output: String,
    pub reasoning_chars: u64,
    pub tool_calls: Vec<Value>,
    pub usage: Option<Value>,
    pub meta: Value,
    /// Grader (and the tool calls it needs) attached to this row but NOT yet run: grading happens after the measured window closes
    /// (see `workloads::grade_deferred`), so a slow grader can neither stall other streams nor inflate the workload wall time.
    #[serde(skip)]
    pub deferred: Option<(Check, Vec<Value>)>,
}

/// Default for `min_decode_tokens`. Measured (docs/METHODOLOGY.md): client/server decode ratio is 1.01 at 200 tokens but 1.08-1.24 at 32-61 tokens.
// Tool-call streams are unavailable too: servers buffer call deltas, so the window is not a decode rate (saw 105 vs 66 tok/s server).
pub const MIN_DECODE_TOKENS: u64 = 128;

/// Client decode estimate: (tokens-1) over the first->last streamed-token window. Unavailable (None) for short outputs,
/// degenerate windows and tool-call streams (servers buffer call deltas).
pub fn decode_tps(
    tokens: Option<u64>,
    window_ms: Option<f64>,
    min_tokens: u64,
    has_tool_calls: bool,
) -> Option<f64> {
    tokens
        .zip(window_ms)
        .filter(|(t, w)| *t >= min_tokens.max(2) && *w > 1.0 && !has_tool_calls)
        .map(|(t, w)| (t - 1) as f64 / (w / 1000.0))
}
fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}
pub fn url(endpoint: &str) -> String {
    format!("{}/chat/completions", endpoint.trim_end_matches('/'))
}

pub struct Ctx {
    pub min_decode_tokens: u64,
    pub client: reqwest::Client,
    pub endpoint: String,
    pub model: String,
    pub stream_usage: bool,
    pub key: Option<String>,
    pub timeout: Duration,
}

pub async fn send(
    cx: &Ctx,
    case: &Case,
    workload: &str,
    phase: &str,
    id: usize,
    trial: usize,
) -> Row {
    let mut r = Row {
        id,
        workload: workload.into(),
        phase: phase.into(),
        case_id: case.id.clone(),
        trial,
        meta: case.meta.clone(),
        has_check: case.check.is_some(),
        ..Default::default()
    };
    let mut body = json!({"model": cx.model, "messages": case.messages, "max_tokens": case.max_tokens, "temperature": 0, "stream": true});
    if cx.stream_usage {
        body["stream_options"] = json!({"include_usage": true});
    }
    if let Some(t) = &case.tools {
        body["tools"] = t.clone();
    }
    if let Some(o) = case.extra.as_object() {
        for (k, v) in o {
            body[k] = v.clone();
        }
    }
    let mut b = cx.client.post(url(&cx.endpoint)).json(&body);
    if let Some(k) = &cx.key {
        b = b.bearer_auth(k);
    }
    let start = Instant::now();
    let (mut first, mut first_any, mut last_any, mut first_event) = (
        None::<Instant>,
        None::<Instant>,
        None::<Instant>,
        None::<Instant>,
    );
    let mut cancelled = false;
    let mut calls: Vec<(String, String, String)> = Vec::new(); // id, name, arguments by index
    let work = async {
        // The cancel deadline is absolute from request start and also covers the wait for response headers (prefill can take seconds).
        let cancel = case.cancel_after_ms.map(Duration::from_millis);
        let deadline = cancel.map(|c| tokio::time::Instant::from_std(start + c));
        let resp = match deadline {
            Some(d) => match tokio::time::timeout_at(d, b.send()).await {
                Ok(x) => x.context("HTTP request")?,
                Err(_) => {
                    cancelled = true;
                    return Ok(());
                }
            },
            None => b.send().await.context("HTTP request")?,
        };
        let status = resp.status();
        r.http_status = Some(status.as_u16());
        if !status.is_success() {
            let mut resp = resp;
            let mut b = Vec::new();
            while b.len() < 4096 {
                match resp.chunk().await {
                    Ok(Some(c)) => b.extend_from_slice(&c),
                    _ => break,
                }
            }
            let t = String::from_utf8_lossy(&b);
            bail!("HTTP {status}: {}", t.chars().take(300).collect::<String>());
        }
        let mut stream = resp.bytes_stream();
        let (mut p, mut done) = (Sse::default(), false);
        'read: loop {
            // a stream that is always ready would never let the timeout below fire: check the deadline explicitly as well
            if cancel.is_some_and(|c| start.elapsed() >= c) {
                cancelled = true;
                break 'read;
            }
            let next = match cancel {
                Some(c) => {
                    match tokio::time::timeout(c.saturating_sub(start.elapsed()), stream.next())
                        .await
                    {
                        Ok(n) => n,
                        Err(_) => {
                            cancelled = true;
                            break 'read;
                        }
                    }
                }
                None => stream.next().await,
            };
            let Some(chunk) = next else { break };
            let arrival = Instant::now(); // one timestamp per received chunk: parse time of earlier events in the chunk must not skew later ones
            let stop = p.feed(&chunk?, |ev| {
                if ev == "[DONE]" {
                    done = true;
                    return Ok(true);
                }
                let ev = chunk::parse(ev)?;
                first_event.get_or_insert(arrival);
                if let Some(e) = &ev.error {
                    bail!(
                        "server stream error: {}",
                        e.to_string().chars().take(300).collect::<String>()
                    );
                }
                if let Some(u) = &ev.usage {
                    r.prompt_tokens = u["prompt_tokens"].as_u64();
                    r.completion_tokens = u["completion_tokens"].as_u64();
                    r.cached_prompt_tokens = u
                        .pointer("/prompt_tokens_details/cached_tokens")
                        .and_then(Value::as_u64);
                    r.reasoning_tokens = u
                        .pointer("/completion_tokens_details/reasoning_tokens")
                        .and_then(Value::as_u64);
                    r.usage = Some(u.clone());
                }
                if let Some(t) = &ev.timings {
                    r.server_prefill_tps = t["prompt_per_second"].as_f64();
                    r.server_decode_tps = t["predicted_per_second"].as_f64();
                    r.draft_n = t["draft_n"].as_u64();
                    r.draft_accepted = t["draft_n_accepted"].as_u64();
                    r.server_timings = Some(t.clone());
                }
                if !ev.has_choice {
                    return Ok(false);
                }
                let now = arrival;
                if let Some(s) = &ev.reasoning {
                    r.reasoning_chars += s.chars().count() as u64;
                }
                if let Some(s) = &ev.content {
                    first.get_or_insert(now);
                    r.content_chunks += 1;
                    r.output.push_str(s);
                }
                if let Some(tcs) = &ev.tool_calls {
                    for tc in tcs.iter().filter(|tc| tc.index < chunk::MAX_TOOL_INDEX) {
                        while calls.len() <= tc.index {
                            calls.push(Default::default());
                        }
                        if let Some(s) = &tc.id {
                            calls[tc.index].0 = s.to_string();
                        }
                        if let Some(s) = &tc.name {
                            calls[tc.index].1.push_str(s);
                        }
                        if let Some(s) = &tc.arguments {
                            calls[tc.index].2.push_str(s);
                        }
                    }
                }
                if chunk::generated(&ev) {
                    first_any.get_or_insert(now);
                    last_any = Some(now);
                }
                if let Some(s) = &ev.finish_reason {
                    r.finish_reason = Some(s.to_string());
                }
                Ok(false)
            })?;
            if stop {
                break 'read;
            }
        }
        if !cancelled {
            if !done && r.finish_reason.is_none() {
                bail!("stream ended without DONE or finish_reason");
            }
            if first_any.is_none() {
                bail!("no generated text received");
            }
        }
        Ok(())
    };
    let res: Result<()> = match tokio::time::timeout(cx.timeout, work).await {
        Ok(x) => x,
        Err(_) => Err(anyhow::anyhow!("request timeout after {:?}", cx.timeout)),
    };
    r.end_to_end_ms = ms(start.elapsed());
    r.cancelled = cancelled;
    r.ttft_ms = first.map(|t| ms(t.duration_since(start)));
    r.first_event_ms = first_event.map(|t| ms(t.duration_since(start)));
    r.first_token_ms = first_any.map(|t| ms(t.duration_since(start)));
    r.client_decode_window_ms = first_any
        .zip(last_any)
        .map(|(f, l)| ms(l.duration_since(f)));
    r.tool_calls = calls
        .iter()
        .map(|(i, n, a)| json!({"id": i, "name": n, "arguments": a}))
        .collect();
    r.ok = res.is_ok();
    r.error = res.err().map(|e| format!("{e:#}"));
    if r.ok && !cancelled {
        r.truncated = r.finish_reason.as_deref() == Some("length");
        r.request_tps = r
            .completion_tokens
            .map(|t| t as f64 / (r.end_to_end_ms / 1000.0).max(1e-9));
        // needs >= 2 tokens and a non-degenerate window, otherwise unavailable rather than inflated
        r.client_decode_tps = decode_tps(
            r.completion_tokens,
            r.client_decode_window_ms,
            cx.min_decode_tokens,
            !calls.is_empty(),
        );
        if let Some(c) = &case.check {
            r.deferred = Some((c.clone(), r.tool_calls.clone()));
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_outputs_have_no_decode_rate() {
        assert_eq!(decode_tps(Some(35), Some(100.0), 128, false), None);
        assert!(decode_tps(Some(200), Some(1000.0), 128, false).is_some());
    }
    #[test]
    fn tool_call_streams_have_no_decode_rate() {
        assert_eq!(decode_tps(Some(500), Some(1000.0), 128, true), None);
    }
    #[test]
    fn decode_rate_value_and_threshold_is_configurable() {
        assert_eq!(decode_tps(Some(101), Some(1000.0), 50, false), Some(100.0));
        assert_eq!(decode_tps(Some(1), Some(1000.0), 0, false), None);
    }
    #[test]
    fn missing_inputs_stay_missing() {
        assert_eq!(decode_tps(None, Some(10.0), 2, false), None);
        assert_eq!(decode_tps(Some(500), None, 2, false), None);
        assert_eq!(decode_tps(Some(500), Some(0.5), 2, false), None);
    }
}
