//! Floor measurement for the transport design question: how much CPU does merely *receiving* 100,000 SSE events cost with
//! (a) tokio sockets on the multi-thread runtime, (b) tokio current-thread, (c) plain blocking std sockets on threads, with no HTTP
//! stack, no parsing and no allocation per event. Compare with the full runner (see SELFBENCH.md). Needs a running `ib-mock --tokens 5000`.
//!   cargo run --release --example netfloor -- <port> [concurrency=4] [requests=20]
use std::{
    io::{Read, Write},
    time::Instant,
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

const BODY_FMT: &str = r#"{"model":"mock","stream":true,"max_tokens":5000,"messages":[{"role":"user","content":"hi"}]}"#;
fn req(port: u16) -> String {
    format!("POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", BODY_FMT.len(), BODY_FMT)
}
fn cpu_ms() -> f64 {
    let mut s = System::new();
    let p = Pid::from_u32(std::process::id());
    s.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[p]),
        true,
        ProcessRefreshKind::nothing().with_cpu(),
    );
    s.process(p)
        .map(|p| p.accumulated_cpu_time() as f64)
        .unwrap_or(f64::NAN)
}
fn count(buf: &[u8]) -> usize {
    buf.windows(6).filter(|w| *w == b"data: ").count()
}

fn blocking(port: u16, conc: usize, reqs: usize) -> usize {
    let hs: Vec<_> = (0..conc)
        .map(|_| {
            std::thread::spawn(move || {
                let mut n = 0;
                for _ in 0..reqs / conc {
                    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                    s.write_all(req(port).as_bytes()).unwrap();
                    let mut b = vec![0u8; 16384];
                    loop {
                        let k = s.read(&mut b).unwrap();
                        if k == 0 {
                            break;
                        }
                        n += count(&b[..k]);
                    }
                }
                n
            })
        })
        .collect();
    hs.into_iter().map(|h| h.join().unwrap()).sum()
}
async fn tok(port: u16, conc: usize, reqs: usize) -> usize {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let hs: Vec<_> = (0..conc)
        .map(|_| {
            tokio::spawn(async move {
                let mut n = 0;
                for _ in 0..reqs / conc {
                    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
                        .await
                        .unwrap();
                    s.write_all(req(port).as_bytes()).await.unwrap();
                    let mut b = vec![0u8; 16384];
                    loop {
                        let k = s.read(&mut b).await.unwrap();
                        if k == 0 {
                            break;
                        }
                        n += count(&b[..k]);
                    }
                }
                n
            })
        })
        .collect();
    let mut t = 0;
    for h in hs {
        t += h.await.unwrap();
    }
    t
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    // spawn the sibling ib-mock ourselves so the whole experiment is one command: netfloor spawn [conc] [reqs]
    let mut mock = std::process::Command::new(
        std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(if cfg!(windows) {
                "ib-mock.exe"
            } else {
                "ib-mock"
            }),
    )
    .args(["--tokens", "5000"])
    .stdout(std::process::Stdio::piped())
    .spawn()
    .expect("ib-mock");
    let mut l = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(mock.stdout.as_mut().unwrap()),
        &mut l,
    )
    .unwrap();
    let port: u16 = l
        .trim()
        .strip_prefix("LISTENING ")
        .unwrap()
        .parse()
        .unwrap();
    let conc: usize = a.get(2).map(|s| s.parse().unwrap()).unwrap_or(4);
    let reqs: usize = a.get(3).map(|s| s.parse().unwrap()).unwrap_or(20);
    for rep in 0..3 {
        let (c0, t0) = (cpu_ms(), Instant::now());
        let n = blocking(port, conc, reqs);
        println!(
            "rep{rep} blocking threads      : {n} events, wall {:.0} ms, cpu {:.0} ms",
            t0.elapsed().as_secs_f64() * 1e3,
            cpu_ms() - c0
        );
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let (c0, t0) = (cpu_ms(), Instant::now());
        let n = rt.block_on(tok(port, conc, reqs));
        println!(
            "rep{rep} tokio multi-thread    : {n} events, wall {:.0} ms, cpu {:.0} ms",
            t0.elapsed().as_secs_f64() * 1e3,
            cpu_ms() - c0
        );
        drop(rt);
        for w in [1usize, 2] {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(w)
                .enable_all()
                .build()
                .unwrap();
            let (c0, t0) = (cpu_ms(), Instant::now());
            let n = rt.block_on(tok(port, conc, reqs));
            println!(
                "rep{rep} tokio multi, {w} worker(s): {n} events, wall {:.0} ms, cpu {:.0} ms",
                t0.elapsed().as_secs_f64() * 1e3,
                cpu_ms() - c0
            );
            drop(rt);
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (c0, t0) = (cpu_ms(), Instant::now());
        let n = rt.block_on(tok(port, conc, reqs));
        println!(
            "rep{rep} tokio current-thread  : {n} events, wall {:.0} ms, cpu {:.0} ms",
            t0.elapsed().as_secs_f64() * 1e3,
            cpu_ms() - c0
        );
    }
    let _ = mock.kill();
    let _ = mock.wait();
}
