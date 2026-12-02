//! ib-mock: synthetic OpenAI-compatible streaming server for tests and for measuring the benchmark client itself.
//! It never represents real model performance. Raw HTTP/1.1 over tokio, no web framework.
//!   ib-mock --port 0 [--tokens 64] [--interval-us 0] [--burst 1] [--reasoning 0] [--key SECRET] [--ttft-ms 0] [--hang]
//! Prints `LISTENING <port>` on stdout once bound. Chat replies are `--tokens` content tokens ("t0 t1 ...") after `--reasoning` reasoning deltas;
//! `--burst N` packs N tokens per SSE event; the final events carry finish_reason, usage and llama.cpp-style timings. `--hang` never answers (timeout tests).
use std::sync::Arc;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

#[derive(Clone)]
struct Cfg {
    tokens: usize,
    interval_us: u64,
    burst: usize,
    reasoning: usize,
    /// `--code`: every content token is a python comment line, so the whole output is valid Python (exercises python_exec grading)
    code: bool,
    key: Option<String>,
    ttft_ms: u64,
    hang: bool,
}

fn arg<T: std::str::FromStr>(a: &[String], k: &str, d: T) -> T {
    a.iter()
        .position(|x| x == k)
        .and_then(|i| a.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(d)
}

async fn handle(mut s: TcpStream, c: Arc<Cfg>) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    let head_end = loop {
        let n = s.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let len: usize = head
        .lines()
        .find_map(|l| {
            l.to_lowercase()
                .strip_prefix("content-length:")
                .and_then(|v| v.trim().parse().ok())
        })
        .unwrap_or(0);
    while buf.len() < head_end + len {
        let n = s.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
    let auth_ok = c
        .key
        .as_ref()
        .map(|k| head.contains(&format!("Bearer {k}")))
        .unwrap_or(true);
    let json = |code: &str, body: &str| {
        format!("HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
    };
    if !auth_ok {
        return s.write_all(json("401 Unauthorized", r#"{"error":{"message":"invalid or missing API key","type":"authentication_error"}}"#).as_bytes()).await;
    }
    if path == "/health" {
        return s
            .write_all(json("200 OK", r#"{"status":"ok","loaded":true}"#).as_bytes())
            .await;
    }
    if path.ends_with("/models") {
        return s
            .write_all(json("200 OK", r#"{"object":"list","data":[{"id":"mock"}]}"#).as_bytes())
            .await;
    }
    if !path.ends_with("/chat/completions") {
        return s
            .write_all(json("404 Not Found", r#"{"error":{"message":"not found"}}"#).as_bytes())
            .await;
    }
    if c.hang {
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
        return Ok(());
    }
    let req: serde_json::Value =
        serde_json::from_slice(&buf[head_end..head_end + len]).unwrap_or_default();
    let n = (req["max_tokens"].as_u64().unwrap_or(u64::MAX) as usize).min(c.tokens);
    s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n")
        .await?;
    if c.ttft_ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(c.ttft_ms)).await;
    }
    let ev = |d: serde_json::Value| {
        format!(
            "data: {}\n\n",
            serde_json::json!({"id": "m", "object": "chat.completion.chunk", "choices": [d]})
        )
    };
    s.write_all(
        ev(serde_json::json!({"index": 0, "delta": {"role": "assistant"}, "finish_reason": null}))
            .as_bytes(),
    )
    .await?;
    let t0 = std::time::Instant::now();
    for i in 0..c.reasoning {
        s.write_all(ev(serde_json::json!({"index": 0, "delta": {"reasoning_content": format!("r{i} ")}, "finish_reason": null})).as_bytes()).await?;
    }
    let mut i = 0;
    while i < n {
        let k = c.burst.min(n - i);
        let text: String = (i..i + k)
            .map(|j| {
                if c.code {
                    format!("# t{j}\n")
                } else {
                    format!("t{j} ")
                }
            })
            .collect();
        if s.write_all(
            ev(serde_json::json!({"index": 0, "delta": {"content": text}, "finish_reason": null}))
                .as_bytes(),
        )
        .await
        .is_err()
        {
            return Ok(());
        } // client cancelled
        i += k;
        if c.interval_us > 0 {
            tokio::time::sleep(std::time::Duration::from_micros(c.interval_us)).await;
        }
    }
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    s.write_all(ev(serde_json::json!({"index": 0, "delta": {}, "finish_reason": if n < c.tokens { "length" } else { "stop" }})).as_bytes()).await?;
    let fin = serde_json::json!({"id": "m", "object": "chat.completion.chunk", "choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": n, "prompt_tokens_details": {"cached_tokens": 0}},
        "timings": {"prompt_n": 10, "predicted_n": n, "predicted_ms": ms, "predicted_per_second": n as f64 / (ms / 1000.0).max(1e-9), "prompt_per_second": 1000.0}});
    s.write_all(format!("data: {fin}\n\ndata: [DONE]\n\n").as_bytes())
        .await
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let c = Arc::new(Cfg {
        tokens: arg(&a, "--tokens", 64),
        interval_us: arg(&a, "--interval-us", 0),
        burst: arg(&a, "--burst", 1usize).max(1),
        reasoning: arg(&a, "--reasoning", 0),
        code: a.iter().any(|x| x == "--code"),
        key: a
            .iter()
            .position(|x| x == "--key")
            .and_then(|i| a.get(i + 1))
            .cloned(),
        ttft_ms: arg(&a, "--ttft-ms", 0),
        hang: a.iter().any(|x| x == "--hang"),
    });
    let l = TcpListener::bind(("127.0.0.1", arg(&a, "--port", 0u16))).await?;
    println!("LISTENING {}", l.local_addr()?.port());
    loop {
        let (s, _) = l.accept().await?;
        let c = c.clone();
        tokio::spawn(async move {
            let _ = handle(s, c).await;
        });
    }
}
