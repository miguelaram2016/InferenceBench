//! Micro-benchmark of the SSE hot path only (no network, no runtime): framing + JSON extraction per event, with allocation counts.
//! `cargo run --release --example ssemicro`. Compares the original pipeline (per-line Vec + String per event + generic serde_json::Value)
//! against the current one (in-place framing + typed borrowing parse), and each half separately.
use inferencebench::{chunk, sse::Sse};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

struct Counting;
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(l.size() as u64, Relaxed);
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(n as u64, Relaxed);
        System.realloc(p, l, n)
    }
}
#[global_allocator]
static A: Counting = Counting;

/// The original framing, verbatim from the baseline commit.
#[derive(Default)]
struct OldSse {
    pending: Vec<u8>,
    data: Vec<String>,
}
impl OldSse {
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some(i) = self.pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=i).collect();
            let s = std::str::from_utf8(&line)
                .unwrap()
                .trim_end_matches(['\r', '\n']);
            if s.is_empty() {
                if !self.data.is_empty() {
                    events.push(self.data.join("\n"));
                    self.data.clear();
                }
            } else if let Some(d) = s.strip_prefix("data:") {
                self.data.push(d.strip_prefix(' ').unwrap_or(d).to_owned());
            }
        }
        events
    }
}

fn wire(n: usize) -> Vec<Vec<u8>> {
    (0..n).map(|i| format!("data: {{\"id\":\"chatcmpl-bench\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"bench\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"tok{i} \\\"q\\\"\"}},\"finish_reason\":null}}]}}\n\n").into_bytes()).collect()
}

fn run(name: &str, chunks: &[Vec<u8>], reps: usize, f: &mut dyn FnMut(&[u8]) -> usize) {
    let mut best = f64::MAX;
    let (mut a, mut b) = (0, 0);
    let mut sink = 0;
    for _ in 0..reps {
        let (a0, b0) = (ALLOCS.load(Relaxed), BYTES.load(Relaxed));
        let t = Instant::now();
        for c in chunks {
            sink += f(c);
        }
        let e = t.elapsed().as_secs_f64();
        if e < best {
            best = e;
            a = ALLOCS.load(Relaxed) - a0;
            b = BYTES.load(Relaxed) - b0;
        }
    }
    println!(
        "{name:<44} {:>7.0} ns/event  {:>5.1} allocs/event  {:>6.0} B/event  (sink {sink})",
        best * 1e9 / chunks.len() as f64,
        a as f64 / chunks.len() as f64,
        b as f64 / chunks.len() as f64
    );
}

fn main() {
    let chunks = wire(100_000);
    let reps = 7;
    run("old framing only", &chunks, reps, &mut {
        let mut s = OldSse::default();
        move |c| s.push(c).len()
    });
    run("new framing only", &chunks, reps, &mut {
        let mut s = Sse::default();
        move |c| {
            let mut n = 0;
            s.feed(c, |_| {
                n += 1;
                Ok(false)
            })
            .unwrap();
            n
        }
    });
    run(
        "old: framing + generic Value extraction",
        &chunks,
        reps,
        &mut {
            let mut s = OldSse::default();
            move |c| {
                let mut n = 0;
                for e in s.push(c) {
                    let v: serde_json::Value = serde_json::from_str(&e).unwrap();
                    n += chunk::from_value(&v).content.map_or(0, |x| x.len());
                }
                n
            }
        },
    );
    run(
        "new: framing + typed borrowing parse",
        &chunks,
        reps,
        &mut {
            let mut s = Sse::default();
            move |c| {
                let mut n = 0;
                s.feed(c, |e| {
                    n += chunk::parse(e).unwrap().content.map_or(0, |x| x.len());
                    Ok(false)
                })
                .unwrap();
                n
            }
        },
    );
    run(
        "typed parse only (event strings prebuilt)",
        &chunks,
        reps,
        &mut {
            move |c| {
                let e = std::str::from_utf8(&c[6..c.len() - 2]).unwrap();
                chunk::parse(e).unwrap().content.map_or(0, |x| x.len())
            }
        },
    );
    run("generic Value parse only", &chunks, reps, &mut {
        move |c| {
            let e = std::str::from_utf8(&c[6..c.len() - 2]).unwrap();
            let v: serde_json::Value = serde_json::from_str(e).unwrap();
            chunk::from_value(&v).content.map_or(0, |x| x.len())
        }
    });
}
