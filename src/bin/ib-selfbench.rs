//! ib-selfbench: measures InferenceBench itself against the synthetic `ib-mock` server. Nothing here is a model benchmark.
//!   ib-selfbench --out data/selfbench/run1.json [--python python] [--reps 5]
//! Scenarios: startup latency, executable size, idle RSS, SSE processing cost (Rust client vs the minimal Python reference client
//! parity/sse_client.py on identical event streams), concurrency scaling, client-added latency/variance, telemetry on/off.
//! CPU time and RSS come from sysinfo, polled every 10 ms; the final sample precedes process exit, so CPU is a slight underestimate.
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

struct Mock {
    child: Child,
    port: u16,
}
impl Mock {
    fn start(exe: &Path, args: &[&str]) -> Mock {
        let mut child = Command::new(exe)
            .args(args)
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn ib-mock");
        let mut l = String::new();
        BufReader::new(child.stdout.as_mut().unwrap())
            .read_line(&mut l)
            .unwrap();
        Mock {
            port: l
                .trim()
                .strip_prefix("LISTENING ")
                .unwrap()
                .parse()
                .unwrap(),
            child,
        }
    }
}
impl Drop for Mock {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Clone, Debug)]
struct M {
    wall_ms: f64,
    cpu_ms: f64,
    rss_peak_mib: f64,
}
/// Wall time, summed CPU time and peak summed RSS of the child AND its descendants (the Windows `python` launcher re-spawns the real
/// interpreter, so measuring only the first pid would report a few ms). Descendants are rediscovered every 100 ms; known pids are polled every 10 ms.
fn measure(mut cmd: Command) -> M {
    let mut sys = System::new();
    let t0 = Instant::now();
    let mut child = cmd
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn");
    let root = Pid::from_u32(child.id());
    let mut tree: Vec<Pid> = vec![root];
    let mut cpu: std::collections::HashMap<Pid, f64> = Default::default();
    let mut rss_peak = 0.0f64;
    let mut tick = 0u32;
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        if tick.is_multiple_of(10) {
            sys.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::everything(),
            );
            let mut grew = true;
            while grew {
                grew = false;
                for (pid, p) in sys.processes() {
                    if let Some(par) = p.parent() {
                        if tree.contains(&par) && !tree.contains(pid) {
                            tree.push(*pid);
                            grew = true;
                        }
                    }
                }
            }
        } else {
            sys.refresh_processes_specifics(
                ProcessesToUpdate::Some(&tree),
                true,
                ProcessRefreshKind::everything(),
            );
        }
        let mut rss = 0.0;
        for pid in &tree {
            if let Some(p) = sys.process(*pid) {
                let e = cpu.entry(*pid).or_insert(0.0);
                *e = e.max(p.accumulated_cpu_time() as f64);
                rss += p.memory() as f64 / 1048576.0;
            }
        }
        rss_peak = rss_peak.max(rss);
        tick += 1;
        std::thread::sleep(Duration::from_millis(10));
    }
    M {
        wall_ms: t0.elapsed().as_secs_f64() * 1000.0,
        cpu_ms: cpu.values().sum(),
        rss_peak_mib: rss_peak,
    }
}
fn stats(v: &[f64]) -> Value {
    if v.is_empty() {
        return json!({"n": 0});
    }
    let n = v.len() as f64;
    let m = v.iter().sum::<f64>() / n;
    let sd = if v.len() > 1 {
        (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (n - 1.0)).sqrt()
    } else {
        0.0
    };
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    json!({"n": v.len(), "mean": m, "std": sd, "cv": if m != 0.0 { sd / m } else { 0.0 }, "min": s[0], "p50": s[s.len() / 2], "max": s[s.len() - 1]})
}
fn col(ms: &[M], f: impl Fn(&M) -> f64) -> Value {
    stats(&ms.iter().map(f).collect::<Vec<_>>())
}

fn cfg(port: u16, req: usize, conc: usize, tokens: usize, telemetry: bool) -> Value {
    let mut c = json!({"runtime": "mock-not-real-inference", "endpoint": format!("http://127.0.0.1:{port}/v1"), "model": "mock", "timeout_secs": 120, "min_decode_tokens": 64,
        "workloads": [{"name": "w", "prompt": "hi", "requests": req, "concurrency": conc, "max_tokens": tokens}]});
    if telemetry {
        c["gpu_sample_ms"] = json!(100);
    }
    c
}
fn run_ib(exe: &Path, work: &Path, tag: &str, c: &Value) -> (M, Value) {
    let d = work.join(tag);
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    let cp = d.join("c.json");
    fs::write(&cp, c.to_string()).unwrap();
    let mut cmd = Command::new(exe);
    if let Ok(x) = std::env::var("IB_SELFBENCH_EXTRA") {
        cmd.args(x.split_whitespace());
    }
    cmd.args([
        "run",
        "--config",
        cp.to_str().unwrap(),
        "--out",
        d.join("out").to_str().unwrap(),
    ]);
    let m = measure(cmd);
    let s: Vec<Value> =
        serde_json::from_slice(&fs::read(d.join("out/summary.json")).expect("summary")).unwrap();
    (m, s[0].clone())
}

/// A/B mode: `ib-selfbench --ab label=path/to/inferencebench[.exe] ... [--reps N] [--out f.json]`. Runs the same scenarios against several builds of the
/// runner, interleaved and with the order rotated every rep (so drift and thermal state hit every variant equally), against one shared mock.
fn ab(a: &[String]) {
    let get = |k: &str, d: &str| {
        a.iter()
            .position(|x| x == k)
            .and_then(|i| a.get(i + 1))
            .cloned()
            .unwrap_or(d.to_string())
    };
    let reps: usize = get("--reps", "10").parse().unwrap();
    let out = PathBuf::from(get("--out", "data/selfbench/ab.json"));
    // label=path[|extra global args], e.g. new16=target/release/inferencebench.exe|--workers 16
    let vars: Vec<(String, PathBuf, String)> = a
        .iter()
        .filter_map(|x| {
            x.split_once('=')
                .filter(|(l, _)| !l.starts_with('-'))
                .and_then(|(l, p)| {
                    let (p, extra) = p.split_once('|').unwrap_or((p, ""));
                    Path::new(p)
                        .exists()
                        .then(|| (l.to_string(), PathBuf::from(p), extra.to_string()))
                })
        })
        .collect();
    assert!(vars.len() >= 2, "need at least two label=path variants");
    let me = std::env::current_exe().unwrap();
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let mock = me.parent().unwrap().join(format!("ib-mock{ext}"));
    let work = std::env::temp_dir().join(format!("ib-ab-{}", std::process::id()));
    fs::create_dir_all(&work).unwrap();
    let m = Mock::start(&mock, &["--tokens", "5000"]);
    let mp = Mock::start(&mock, &["--tokens", "1000", "--interval-us", "200"]); // mp: paced like a real server (~5k tok/s per stream)
    let scen: Vec<(&str, usize, usize, usize)> = vec![
        ("sse_100k_events_c4", 20, 4, 5000),
        ("sse_100k_events_c1", 20, 1, 5000),
        ("fixed_cost_1req_5tok", 1, 1, 5),
        ("paced_200us_c1_x6", 6, 1, 1000),
        ("paced_200us_c8_x32", 32, 8, 1000),
    ];
    type Acc<'a> = std::collections::BTreeMap<(String, &'a str), Vec<(M, f64, f64)>>;
    let mut acc: Acc = Default::default();
    for (si, (name, req, conc, tok)) in scen.iter().enumerate() {
        if let Some(o) = a
            .iter()
            .position(|x| x == "--only")
            .and_then(|i| a.get(i + 1))
        {
            if !name.contains(o.as_str()) {
                continue;
            }
        }
        std::env::set_var("IB_SELFBENCH_EXTRA", &vars[0].2);
        let _ = run_ib(
            &vars[0].1,
            &work,
            "warm",
            &cfg(
                if name.starts_with("paced") {
                    mp.port
                } else {
                    m.port
                },
                *req,
                *conc,
                *tok,
                false,
            ),
        ); // warm file cache / mock
        for r in 0..reps {
            for k in 0..vars.len() {
                let (label, exe, extra) = &vars[(k + r + si) % vars.len()];
                std::env::set_var("IB_SELFBENCH_EXTRA", extra);
                let (mm, s) = run_ib(
                    exe,
                    &work,
                    &format!("{label}-{si}-{r}"),
                    &cfg(
                        if name.starts_with("paced") {
                            mp.port
                        } else {
                            m.port
                        },
                        *req,
                        *conc,
                        *tok,
                        false,
                    ),
                );
                acc.entry((label.clone(), name)).or_default().push((
                    mm,
                    s["wall_seconds"].as_f64().unwrap_or(0.0) * 1000.0,
                    s["aggregate_output_tokens_per_second"]
                        .as_f64()
                        .unwrap_or(0.0),
                ));
            }
        }
    }
    let mut res = json!({"reps": reps, "variants": vars.iter().map(|(l, p, _)| json!({"label": l, "exe_bytes": fs::metadata(p).map(|m| m.len()).ok()})).collect::<Vec<_>>(), "results": {}});
    println!("| scenario | variant | wall ms | cpu ms | peak RSS MiB | in-process workload ms | workload tok/s |
|---|---|---|---|---|---|---|");
    for ((label, name), v) in &acc {
        let f = |g: &dyn Fn(&(M, f64, f64)) -> f64| stats(&v.iter().map(g).collect::<Vec<_>>());
        let (w, c, r, wl, t) = (
            f(&|x| x.0.wall_ms),
            f(&|x| x.0.cpu_ms),
            f(&|x| x.0.rss_peak_mib),
            f(&|x| x.1),
            f(&|x| x.2),
        );
        res["results"][format!("{name}/{label}")] =
            json!({"wall_ms": w, "cpu_ms": c, "rss_mib": r, "workload_ms": wl, "tok_s": t});
        let ms = |s: &Value| {
            format!(
                "{:.1} ± {:.1}",
                s["mean"].as_f64().unwrap_or(f64::NAN),
                s["std"].as_f64().unwrap_or(f64::NAN)
            )
        };
        println!(
            "| {name} | {label} | {} | {} | {} | {} | {} |",
            ms(&w),
            ms(&c),
            ms(&r),
            ms(&wl),
            ms(&t)
        );
    }
    fs::create_dir_all(out.parent().unwrap()).ok();
    fs::write(&out, serde_json::to_string_pretty(&res).unwrap()).unwrap();
    eprintln!("wrote {}", out.display());
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.iter().any(|x| x == "--ab") {
        ab(&a);
        return;
    }
    let get = |k: &str, d: &str| {
        a.iter()
            .position(|x| x == k)
            .and_then(|i| a.get(i + 1))
            .cloned()
            .unwrap_or(d.to_string())
    };
    let out = PathBuf::from(get("--out", "data/selfbench/run.json"));
    let py = get("--python", "python");
    let reps: usize = get("--reps", "5").parse().unwrap();
    let me = std::env::current_exe().unwrap();
    let dir = me.parent().unwrap();
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let (ib, mock) = (
        dir.join(format!("inferencebench{ext}")),
        dir.join(format!("ib-mock{ext}")),
    );
    let work = std::env::temp_dir().join(format!("ib-selfbench-{}", std::process::id()));
    fs::create_dir_all(&work).unwrap();
    let pyclient = PathBuf::from(get("--pyclient", "reference/python/parity/sse_client.py"));
    assert!(
        pyclient.exists(),
        "python reference client not found: {}",
        pyclient.display()
    );
    let mut res = json!({"host": {"os": System::name(), "os_version": System::os_version(), "cpu": System::new_all().cpus().first().map(|c| c.brand().trim().to_string()), "logical_cpus": System::new_all().cpus().len()},
        "exe_size_bytes": {"inferencebench": fs::metadata(&ib).map(|m| m.len()).ok(), "ib-mock": fs::metadata(&mock).map(|m| m.len()).ok()}, "reps": reps});

    // A. startup latency (process spawn to exit), 20 runs each
    let st = |mk: &dyn Fn() -> Command| -> Value {
        let v: Vec<f64> = (0..20)
            .map(|_| {
                let t = Instant::now();
                let _ = mk().stdout(Stdio::null()).stderr(Stdio::null()).status();
                t.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        stats(&v)
    };
    res["startup_ms"] = json!({"inferencebench --version": st(&|| { let mut c = Command::new(&ib); c.arg("--version"); c }), "python -c pass (interpreter alone)": st(&|| { let mut c = Command::new(&py); c.args(["-c", "pass"]); c }),
        "python reference client --help": st(&|| { let mut c = Command::new(&py); c.args([pyclient.to_str().unwrap(), "--help"]); c })});

    // B. SSE cost: identical streams (5000 tokens x 20 requests, concurrency 4, max rate), Rust runner vs Python reference client
    let m = Mock::start(&mock, &["--tokens", "5000"]);
    let (mut rust, mut python, mut r_tps, mut p_tps, mut rust_wl) =
        (vec![], vec![], vec![], vec![], vec![]);
    for i in 0..reps {
        let (mr, s) = run_ib(
            &ib,
            &work,
            &format!("b{i}"),
            &cfg(m.port, 20, 4, 5000, false),
        );
        r_tps.push(
            s["aggregate_output_tokens_per_second"]
                .as_f64()
                .unwrap_or(0.0),
        );
        rust_wl.push(s["wall_seconds"].as_f64().unwrap_or(0.0) * 1000.0);
        rust.push(mr);
        let mut c = Command::new(&py);
        c.args([
            pyclient.to_str().unwrap(),
            "--port",
            &m.port.to_string(),
            "--requests",
            "20",
            "--concurrency",
            "4",
            "--tokens",
            "5000",
        ]);
        let mp = measure(c);
        p_tps.push(100000.0 / (mp.wall_ms / 1000.0));
        python.push(mp);
    }
    res["sse_cost_100k_events"] = json!({"rust": {"wall_ms": col(&rust, |m| m.wall_ms), "cpu_ms": col(&rust, |m| m.cpu_ms), "rss_peak_mib": col(&rust, |m| m.rss_peak_mib), "workload_wall_ms_in_process": stats(&rust_wl), "aggregate_tokens_per_s_workload_only": stats(&r_tps)},
        "python_reference": {"wall_ms": col(&python, |m| m.wall_ms), "cpu_ms": col(&python, |m| m.cpu_ms), "rss_peak_mib": col(&python, |m| m.rss_peak_mib), "tokens_per_s_incl_startup": stats(&p_tps)}, "note": "same mock, same 100000 events; Python client is the minimal stdlib reference, not a tuned one"});
    drop(m);

    // B2. fixed cost of one run (process start + provenance + files) with a 1-request, 5-token workload
    let m = Mock::start(&mock, &["--tokens", "5"]);
    let mut fixed = vec![];
    for i in 0..reps {
        fixed.push(run_ib(&ib, &work, &format!("fx{i}"), &cfg(m.port, 1, 1, 5, false)).0);
    }
    res["fixed_cost_tiny_run"] = json!({"wall_ms": col(&fixed, |m| m.wall_ms), "cpu_ms": col(&fixed, |m| m.cpu_ms), "rss_peak_mib": col(&fixed, |m| m.rss_peak_mib)});
    drop(m);

    // C. concurrency scaling (Rust): 1000 tokens/request at 200 us/token, 4 x concurrency requests
    let m = Mock::start(&mock, &["--tokens", "1000", "--interval-us", "200"]);
    let mut sc = vec![];
    for c in [1usize, 2, 4, 8, 16, 32, 64] {
        let (mm, s) = run_ib(
            &ib,
            &work,
            &format!("c{c}"),
            &cfg(m.port, 4 * c, c, 1000, false),
        );
        sc.push(json!({"concurrency": c, "aggregate_tokens_per_s": s["aggregate_output_tokens_per_second"], "client_decode_tps_mean": s["client_decode_tps"]["mean"], "server_decode_tps_mean": s["server_decode_tps"]["mean"], "e2e_ms_p50": s["e2e_ms"]["p50"], "cpu_ms": mm.cpu_ms, "rss_peak_mib": mm.rss_peak_mib, "wall_ms": mm.wall_ms}));
    }
    res["concurrency_scaling"] = json!(sc);

    // D. measurement variance added by the client: sequential requests against a server with a known 300-token x 1 ms stream
    let m2 = Mock::start(&mock, &["--tokens", "300", "--interval-us", "1000"]);
    let mut diffs = vec![];
    let mut ratio = vec![];
    for i in 0..reps.max(3) {
        let (_, _) = run_ib(
            &ib,
            &work,
            &format!("d{i}"),
            &cfg(m2.port, 10, 1, 300, false),
        );
        for l in fs::read_to_string(work.join(format!("d{i}/out/requests.jsonl")))
            .unwrap()
            .lines()
        {
            let r: Value = serde_json::from_str(l).unwrap();
            if let (Some(e), Some(sd), Some(cd)) = (
                r["end_to_end_ms"].as_f64(),
                r["server_timings"]["predicted_ms"].as_f64(),
                r["client_decode_tps"].as_f64(),
            ) {
                diffs.push(e - sd);
                if let Some(st) = r["server_decode_tps"].as_f64() {
                    ratio.push(cd / st);
                }
            }
        }
    }
    res["client_added_latency"] = json!({"e2e_minus_server_stream_ms": stats(&diffs), "client_decode_over_server_decode": stats(&ratio), "note": "mock stream is 300 tokens at ~1 ms spacing; e2e includes connect + first-event wait that the server's own stream timer excludes"});
    drop(m2);

    // E. telemetry on/off (NVML 100 ms + RAM), alternating pairs, same stream as B
    let m = Mock::start(&mock, &["--tokens", "5000"]);
    let (mut on, mut off, mut on_t, mut off_t) = (vec![], vec![], vec![], vec![]);
    for i in 0..reps {
        for tel in if i % 2 == 0 {
            [true, false]
        } else {
            [false, true]
        } {
            let (mm, s) = run_ib(
                &ib,
                &work,
                &format!("e{i}{tel}"),
                &cfg(m.port, 20, 4, 5000, tel),
            );
            let t = s["aggregate_output_tokens_per_second"]
                .as_f64()
                .unwrap_or(0.0);
            if tel {
                on.push(mm);
                on_t.push(t)
            } else {
                off.push(mm);
                off_t.push(t)
            }
        }
    }
    res["telemetry_overhead"] = json!({"on": {"wall_ms": col(&on, |m| m.wall_ms), "cpu_ms": col(&on, |m| m.cpu_ms), "tokens_per_s": stats(&on_t)}, "off": {"wall_ms": col(&off, |m| m.wall_ms), "cpu_ms": col(&off, |m| m.cpu_ms), "tokens_per_s": stats(&off_t)},
        "note": "telemetry runs on its own OS thread; a difference smaller than the spread is not overhead"});
    drop(m);

    // F. idle RSS: client waiting on a server that delays its first token by 4 s
    let m = Mock::start(&mock, &["--tokens", "10", "--ttft-ms", "4000"]);
    let (_, _) = (0, 0);
    let d = work.join("f");
    fs::create_dir_all(&d).unwrap();
    let cp = d.join("c.json");
    fs::write(&cp, cfg(m.port, 1, 1, 10, false).to_string()).unwrap();
    let mut cmd = Command::new(&ib);
    cmd.args([
        "run",
        "--config",
        cp.to_str().unwrap(),
        "--out",
        d.join("out").to_str().unwrap(),
    ]);
    let idle = measure(cmd);
    res["idle_while_waiting_4s"] = json!({"rss_peak_mib": idle.rss_peak_mib, "cpu_ms_total": idle.cpu_ms, "wall_ms": idle.wall_ms});
    fs::create_dir_all(out.parent().unwrap_or(Path::new("."))).ok();
    fs::write(&out, serde_json::to_string_pretty(&res).unwrap()).unwrap();
    let _ = fs::remove_dir_all(&work);
    println!("{}", serde_json::to_string_pretty(&res).unwrap());
}
