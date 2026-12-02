//! End-to-end tests of the real `inferencebench` binary against the synthetic `ib-mock` server. No Python, no network, no GPU.
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

struct Mock {
    child: Child,
    port: u16,
}
impl Mock {
    fn start(args: &[&str]) -> Mock {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ib-mock"))
            .args(args)
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn ib-mock");
        let mut line = String::new();
        BufReader::new(child.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        Mock {
            port: line
                .trim()
                .strip_prefix("LISTENING ")
                .expect("port line")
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

static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "ib-e2e-{}-{name}-{}",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}
fn run(cfg: Value, extra_env: &[(&str, &str)]) -> (std::process::Output, PathBuf) {
    let d = tmp("run");
    let c = d.join("c.json");
    fs::write(&c, cfg.to_string()).unwrap();
    let out = d.join("out");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_inferencebench"));
    cmd.args([
        "run",
        "--config",
        c.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    (cmd.output().unwrap(), out)
}
fn cfg(port: u16, workloads: Value) -> Value {
    json!({"runtime": "mock-not-real-inference", "endpoint": format!("http://127.0.0.1:{port}/v1"), "model": "mock", "timeout_secs": 5, "workloads": workloads})
}
fn summary(out: &Path) -> Vec<Value> {
    serde_json::from_slice(&fs::read(out.join("summary.json")).unwrap()).unwrap()
}

#[test]
fn chat_streaming_counts_tokens_and_has_provenance() {
    let m = Mock::start(&[
        "--tokens",
        "200",
        "--interval-us",
        "200",
        "--reasoning",
        "3",
    ]);
    let (o, out) = run(
        cfg(
            m.port,
            json!([{"name": "w", "prompt": "hi", "requests": 4, "warmup": 1, "concurrency": 2, "max_tokens": 1000}]),
        ),
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let s = &summary(&out)[0];
    assert_eq!(s["successful"], 4);
    assert_eq!(s["failed"], 0);
    assert_eq!(s["completion_tokens_successful"], 800);
    assert_eq!(s["error_rate"], 0.0);
    assert!(
        s["client_decode_tps"]["n"] == 4 && s["server_decode_tps"]["n"] == 4,
        "200-token answers must have both decode rates"
    );
    assert!(
        s["cache"]["observations"] == 4 && s["reasoning_tokens"]["n"] == 0,
        "absent reasoning_tokens stays absent, not zero"
    );
    let rows: Vec<Value> = fs::read_to_string(out.join("requests.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 5);
    assert!(rows
        .iter()
        .all(|r| r["reasoning_chars"].as_u64().unwrap() > 0 && r["first_event_ms"].is_number()));
    assert_eq!(rows.iter().filter(|r| r["phase"] == "warmup").count(), 1);
    let p: Value = serde_json::from_slice(&fs::read(out.join("provenance.json")).unwrap()).unwrap();
    assert!(
        p["system"]["os"].is_object()
            && p["system"]["host_id"].as_str().unwrap().len() == 12
            && p["model"]["file"]["unavailable"].is_string()
            && p["grader_version"].is_string()
    );
    let v = Command::new(env!("CARGO_BIN_EXE_inferencebench"))
        .args(["validate", out.join("records.jsonl").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(v.status.success());
}

#[test]
fn short_outputs_have_no_client_decode_rate() {
    let m = Mock::start(&["--tokens", "10"]);
    let (o, out) = run(
        cfg(
            m.port,
            json!([{"name": "w", "prompt": "hi", "requests": 3, "max_tokens": 1000}]),
        ),
        &[],
    );
    assert!(o.status.success());
    let s = &summary(&out)[0];
    assert_eq!(s["client_decode_tps"]["n"], 0);
    assert_eq!(s["server_decode_tps"]["n"], 3);
}

#[test]
fn min_decode_tokens_is_configurable() {
    let m = Mock::start(&["--tokens", "40", "--interval-us", "500"]);
    let mut c = cfg(
        m.port,
        json!([{"name": "w", "prompt": "hi", "requests": 2, "max_tokens": 1000}]),
    );
    c["min_decode_tokens"] = json!(20);
    let (o, out) = run(c, &[]);
    assert!(o.status.success());
    assert_eq!(summary(&out)[0]["client_decode_tps"]["n"], 2);
}

#[test]
fn bad_key_unreachable_and_timeout_fail_cleanly() {
    let m = Mock::start(&["--key", "right"]);
    let mut c = cfg(
        m.port,
        json!([{"name": "w", "prompt": "hi", "requests": 2, "max_tokens": 8}]),
    );
    c["api_key_env"] = json!("IB_TEST_KEY");
    let (o, out) = run(c.clone(), &[("IB_TEST_KEY", "wrong")]);
    assert!(!o.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(out.join("status.json")).unwrap()).unwrap()
            ["status"],
        "failed"
    );
    assert!(fs::read_to_string(out.join("requests.jsonl"))
        .unwrap()
        .contains("HTTP 401"));
    let (o, out) = run(c, &[("IB_TEST_KEY", "right")]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(summary(&out)[0]["successful"], 2);
    let (o, out) = run(
        cfg(
            9,
            json!([{"name": "w", "prompt": "hi", "requests": 1, "max_tokens": 8}]),
        ),
        &[],
    );
    assert!(!o.status.success());
    assert!(fs::read_to_string(out.join("requests.jsonl"))
        .unwrap()
        .contains("HTTP request"));
    let h = Mock::start(&["--hang"]);
    let mut c = cfg(
        h.port,
        json!([{"name": "w", "prompt": "hi", "requests": 1, "max_tokens": 8}]),
    );
    c["timeout_secs"] = json!(1);
    let (o, out) = run(c, &[]);
    assert!(!o.status.success());
    assert!(fs::read_to_string(out.join("requests.jsonl"))
        .unwrap()
        .contains("timeout"));
}

#[test]
fn cancellation_is_not_a_failure_and_server_recovers() {
    let m = Mock::start(&["--tokens", "100000", "--interval-us", "1000"]);
    let (o, out) = run(
        cfg(
            m.port,
            json!([{"name": "w", "prompt": "hi", "requests": 3, "max_tokens": 100000, "cancel_after_ms": 150}]),
        ),
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let s = &summary(&out)[0];
    assert_eq!(s["cancelled"], 3);
    assert_eq!(s["failed"], 0);
    assert_eq!(s["post_cancel_followup_ok"], true);
    assert!(s["error_rate"].is_null() || s["error_rate"] == 0.0);
}

#[test]
fn grading_context_and_tasks_run_end_to_end() {
    let m = Mock::start(&["--tokens", "20"]);
    let w = json!([{"name": "t", "kind": "tasks", "trials": 2, "max_tokens": 50, "tasks": [{"id": "a", "prompt": "x", "check": {"type": "contains", "value": "t3"}}, {"id": "b", "prompt": "y", "check": {"type": "exact", "value": "nope"}}]},
        {"name": "ctx", "kind": "context_scale", "context_levels": [300, 600], "max_tokens": 2048}]);
    let (o, out) = run(cfg(m.port, w), &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let s = summary(&out);
    assert_eq!(s[0]["check"]["passed"], 2);
    assert_eq!(s[0]["check"]["expected"], 4);
    assert_eq!(s[0]["check"]["pass_rate_all_attempts"], 0.5);
    assert_eq!(s[1]["requests"], 6);
    assert!(s[1]["groups"]["L300/cold"].is_object());
}

#[test]
fn python_exec_is_skipped_gracefully_without_python() {
    let m = Mock::start(&["--tokens", "20"]);
    let w = json!([{"name": "code", "kind": "tasks", "max_tokens": 50, "tasks": [{"id": "c", "prompt": "x", "check": {"type": "python_exec", "test": "assert True"}}]}]);
    let (o, out) = run(
        cfg(m.port, w),
        &[("IB_PYTHON", "definitely-not-a-python-binary")],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let s = &summary(&out)[0];
    assert_eq!(s["check"]["expected"], 0);
    assert_eq!(s["check"]["skipped"], 1);
    assert_eq!(s["successful"], 1);
}

#[test]
fn ingest_round_trip_with_exclusions_and_tamper_detection() {
    let exe = env!("CARGO_BIN_EXE_inferencebench");
    let t = tmp("ingest");
    let src = t.join("exp");
    fs::create_dir_all(src.join("results")).unwrap();
    fs::write(
        src.join("results/raw-run.jsonl"),
        "{\"kind\":\"decode\",\"elapsed_s\":1.5,\"decode_tps\":100.0,\"tag\":\"x\"}\n",
    )
    .unwrap();
    fs::write(
        src.join("REPORT.md"),
        "# R\nDecode was 123.4 tok/s on the card.\nNo number here.\n",
    )
    .unwrap();
    fs::write(
        src.join("results/summary.json"),
        r#"{"a":{"tok_s":12.5,"name":"x"}}"#,
    )
    .unwrap();
    fs::write(src.join("api_key.txt"), "sk-AAAAAAAAAAAAAAAAAAAAAAAAAAAA").unwrap();
    fs::write(
        src.join("results/bench-notes.txt"),
        "token: sk-BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB",
    )
    .unwrap();
    fs::write(
        src.join("results/bench-chat.jsonl"),
        "{\"messages\":[{\"role\":\"user\",\"content\":\"my private chat\"}]}\n",
    )
    .unwrap();
    fs::write(src.join("model.gguf"), vec![0u8; 100]).unwrap();
    let z = t.join("a.zip");
    let o = Command::new(exe)
        .args([
            "collect",
            "--label",
            "t",
            "--root",
            src.to_str().unwrap(),
            "--out",
            z.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let ar = zip::ZipArchive::new(fs::File::open(&z).unwrap()).unwrap();
    assert!(ar.file_names().all(|n| !n.contains("api_key")
        && !n.contains("bench-notes")
        && !n.contains("bench-chat")
        && !n.ends_with(".gguf")));
    let out = t.join("out");
    let o = Command::new(exe)
        .args([
            "ingest",
            "--archive",
            z.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let recs: Vec<Value> = fs::read_dir(out.join("records"))
        .unwrap()
        .flat_map(|e| {
            fs::read_to_string(e.unwrap().path())
                .unwrap()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect::<Vec<Value>>()
        })
        .collect();
    assert!(recs
        .iter()
        .any(|r| r["kind"] == "decode" && r["metrics"]["decode_tps"] == 100.0));
    assert!(recs
        .iter()
        .all(|r| r["comparability"]["status"] != "controlled"));
    let prose = recs.iter().find(|r| r["kind"] == "prose_report").unwrap();
    assert_eq!(prose["raw"]["claims"].as_array().unwrap().len(), 1);
    assert_eq!(
        recs.iter().find(|r| r["kind"] == "json_document").unwrap()["metrics"],
        json!({"a.tok_s": 12.5})
    );
    // tamper with one stored file: ingest must refuse and write nothing
    let bad = t.join("bad.zip");
    {
        let mut zi = zip::ZipArchive::new(fs::File::open(&z).unwrap()).unwrap();
        let mut zo = zip::ZipWriter::new(fs::File::create(&bad).unwrap());
        let opt = zip::write::SimpleFileOptions::default();
        for i in 0..zi.len() {
            let mut f = zi.by_index(i).unwrap();
            let name = f.name().to_string();
            let mut b = Vec::new();
            std::io::Read::read_to_end(&mut f, &mut b).unwrap();
            if name.ends_with("REPORT.md") {
                b.push(b'x');
            }
            zo.start_file(name, opt).unwrap();
            std::io::Write::write_all(&mut zo, &b).unwrap();
        }
        zo.finish().unwrap();
    }
    let out2 = t.join("out2");
    let o = Command::new(exe)
        .args([
            "ingest",
            "--archive",
            bad.to_str().unwrap(),
            "--out",
            out2.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        !o.status.success()
            && String::from_utf8_lossy(&o.stderr).contains("failed verification")
            && !out2.exists()
    );
}

#[test]
fn failures_exit_nonzero_at_the_cli() {
    let exe = env!("CARGO_BIN_EXE_inferencebench");
    let d = tmp("exit");
    // validate: a forged "controlled" import, a non-JSON line, and a missing file must all fail the process
    let forged = d.join("forged.jsonl");
    fs::write(&forged, r#"{"schema":"ib.record/1","kind":"k","metrics":{},"provenance":{"class":"historical_import"},"comparability":{"status":"controlled"}}"#).unwrap();
    let junk = d.join("junk.jsonl");
    fs::write(&junk, "not json\n").unwrap();
    for f in [forged, junk, d.join("missing.jsonl")] {
        assert!(
            !Command::new(exe)
                .args(["validate", f.to_str().unwrap()])
                .output()
                .unwrap()
                .status
                .success(),
            "{f:?}"
        );
    }
    // hermes verify: aggregates that disagree with the report must fail; an empty record file must not pass silently
    let rec = d.join("r.jsonl");
    fs::write(&rec, "").unwrap();
    let sum = d.join("s.json");
    fs::write(&sum, "{}").unwrap();
    let o = Command::new(exe)
        .args([
            "hermes",
            "verify",
            sum.to_str().unwrap(),
            rec.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!o.status.success(), "empty input must not report success");
    // export must fail (and leave nothing behind) when a leak survives, and refuse an existing output directory
    let out = d.join("exp");
    fs::create_dir(&out).unwrap();
    assert!(!Command::new(exe)
        .args([
            "export",
            "--out",
            out.to_str().unwrap(),
            rec.to_str().unwrap()
        ])
        .output()
        .unwrap()
        .status
        .success());
}

#[test]
fn cancel_fires_before_response_headers_arrive() {
    // `--hang` never answers, not even headers: the old code only started the cancel clock after headers, so this ran to the full timeout.
    let h = Mock::start(&["--hang"]);
    let mut c = cfg(
        h.port,
        json!([{"name": "w", "prompt": "hi", "requests": 1, "max_tokens": 8, "cancel_after_ms": 300}]),
    );
    c["timeout_secs"] = json!(30);
    c["timeout_secs"] = json!(8);
    // the harness's post-cancel follow-up probe legitimately waits out the hang, so judge the cancelled request row itself
    let (_o, out) = run(c, &[]);
    let rows: Vec<serde_json::Value> = fs::read_to_string(out.join("requests.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let r = rows
        .iter()
        .find(|r| r["cancelled"] == true)
        .expect("a cancelled row");
    assert!(
        r["end_to_end_ms"].as_f64().unwrap() < 3000.0,
        "cancel took {} ms (timeout is 8000)",
        r["end_to_end_ms"]
    );
}

#[test]
fn timeouts_are_reported_as_censored_not_hidden() {
    let h = Mock::start(&["--hang"]);
    let mut c = cfg(
        h.port,
        json!([{"name": "w", "prompt": "hi", "requests": 2, "max_tokens": 8}]),
    );
    c["timeout_secs"] = json!(1);
    let (_o, out) = run(c, &[]);
    let s = &summary(&out)[0];
    assert_eq!(s["failed"], 2);
    assert_eq!(s["failures"]["timeouts"], 2);
    assert_eq!(s["censored_observations"], 2);
    assert_eq!(
        s["e2e_ms_all_attempts"]["n"], 2,
        "failed attempts must stay visible in the all-attempts distribution"
    );
    assert_eq!(
        s["e2e_ms"]["n"], 0,
        "success-only distribution stays empty, and says so"
    );
    assert!(s["latency_scope"].as_str().unwrap().contains("SUCCESSFUL"));
}

fn records(out: &std::path::Path) -> Vec<serde_json::Value> {
    fs::read_to_string(out.join("records.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn reasoning_mode_is_part_of_the_comparability_key() {
    let m = Mock::start(&["--tokens", "20", "--reasoning", "5"]);
    // declared off, but the stream carries reasoning deltas: the record must say so
    let mut c = cfg(
        m.port,
        json!([{"name": "w", "prompt": "hi", "requests": 2, "max_tokens": 64}]),
    );
    c["reasoning_mode"] = json!("off");
    let (o, out) = run(c, &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let r = &records(&out)[0];
    assert_eq!(r["comparability"]["key"]["reasoning_mode"], "off");
    assert_eq!(r["comparability"]["key"]["reasoning_observed"], true);
    assert!(
        r["comparability"]["caveats"]
            .to_string()
            .contains("declared reasoning_mode=off"),
        "{}",
        r["comparability"]
    );
    // undeclared: derived from sampling.reasoning_effort, else 'unknown' with a caveat
    let mut c2 = cfg(
        m.port,
        json!([{"name": "w", "prompt": "hi", "requests": 1, "max_tokens": 64}]),
    );
    c2["sampling"] = json!({"reasoning_effort": "low"});
    let (_o, out2) = run(c2, &[]);
    assert_eq!(
        records(&out2)[0]["comparability"]["key"]["reasoning_mode"],
        "effort:low"
    );
    let (_o, out3) = run(
        cfg(
            m.port,
            json!([{"name": "w", "prompt": "hi", "requests": 1, "max_tokens": 64}]),
        ),
        &[],
    );
    let k = &records(&out3)[0]["comparability"];
    assert_eq!(k["key"]["reasoning_mode"], "unknown");
    assert!(k["caveats"].to_string().contains("not declared"));
}

#[test]
fn context_scale_repeats_give_independent_cold_requests() {
    let m = Mock::start(&["--tokens", "8"]);
    let w = json!([{"name": "ctx", "kind": "context_scale", "context_levels": [500, 1000], "max_tokens": 1024, "repeats": 3}]);
    let (o, out) = run(cfg(m.port, w), &[]);
    let rows: Vec<serde_json::Value> = fs::read_to_string(out.join("requests.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let measured: Vec<&serde_json::Value> =
        rows.iter().filter(|r| r["phase"] == "measured").collect();
    assert_eq!(
        measured.len(),
        2 * 3 * 3,
        "levels x repeats x (cold, warm, prefix_reuse); stderr: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    for rep in 0..3 {
        assert_eq!(
            measured
                .iter()
                .filter(|r| r["meta"]["repeat"] == rep && r["meta"]["role"] == "cold")
                .count(),
            2
        );
    }
    let s = &summary(&out)[0];
    assert_eq!(s["concurrency"], 1);
    let g = s["groups"].to_string();
    assert!(
        g.contains("L500/cold") && g.contains("L1000/prefix_reuse"),
        "{g}"
    );
}

#[test]
fn grading_runs_after_the_measured_window() {
    // a python_exec check that sleeps 3 s must not appear in the workload's wall time
    let py = if cfg!(windows) { "python" } else { "python3" };
    if !std::process::Command::new(py)
        .arg("-c")
        .arg("pass")
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
    {
        return;
    }
    let m = Mock::start(&["--tokens", "10", "--code"]);
    let w = json!([{"name": "code", "kind": "tasks", "max_tokens": 32, "trials": 2, "tasks": [{"id": "slow", "prompt": "x", "check": {"type": "python_exec", "test": "import time\ntime.sleep(3)\nassert True"}}]}]);
    let mut c = cfg(m.port, w);
    c["code_exec"] = json!({"mode": "trusted", "i_understand_unrestricted": true, "timeout_s": 20});
    let t0 = std::time::Instant::now();
    let (o, out) = run(c, &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let s = &summary(&out)[0];
    let wall = s["wall_seconds"].as_f64().unwrap();
    assert!(
        wall < 2.0,
        "wall_seconds {wall} must exclude the 2 x 3 s of grading"
    );
    assert!(
        t0.elapsed().as_secs_f64() > 5.5,
        "grading did run (after the window)"
    );
    assert_eq!(s["check"]["passed"], 2, "{}", s["check"]);
}

fn scan(dir: &Path, extra: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_inferencebench"))
        .arg("scan")
        .args(extra)
        .arg(dir)
        .output()
        .unwrap()
}

#[test]
fn scan_fails_closed() {
    let d = tmp("scan");
    fs::create_dir_all(d.join("data")).unwrap();
    fs::write(d.join("ok.txt"), "nothing here").unwrap();
    // a secret under a directory the default scan skips: the strict gate must still see it
    fs::write(
        d.join("data/leak.txt"),
        "Authorization: Bearer abcdef1234567890", // ib-fixture: fake token
    )
    .unwrap();
    assert!(
        scan(&d, &[]).status.success(),
        "default mode skips data/ by design (and says so)"
    );
    let o = scan(&d, &["--strict"]);
    assert!(
        !o.status.success(),
        "strict must find the bearer token in data/: {}",
        String::from_utf8_lossy(&o.stdout)
    );
    fs::remove_dir_all(d.join("data")).unwrap();
    // non-UTF-8 file: not scanned => strict refuses to report clean
    fs::write(d.join("blob.bin"), [0xff, 0xfe, 0x00, 0x80]).unwrap();
    let o = scan(&d, &["--strict"]);
    assert!(
        !o.status.success() && String::from_utf8_lossy(&o.stdout).contains("NOT-SCANNED"),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    fs::remove_file(d.join("blob.bin")).unwrap();
    // a synthetic-listed fixture may hold fake paths but never a bearer token
    fs::write(
        d.join("fix.rs"),
        "let t = \"Bearer abcdef0123456789abcdef\";", // ib-fixture: fake token
    )
    .unwrap();
    fs::write(d.join("syn.txt"), "fix.rs\n").unwrap();
    let o = scan(&d, &["--synthetic", d.join("syn.txt").to_str().unwrap()]);
    assert!(
        !o.status.success(),
        "a listed fixture must not hide a bearer token"
    );
    fs::remove_file(d.join("fix.rs")).unwrap();
    assert!(scan(
        &d,
        &[
            "--strict",
            "--synthetic",
            d.join("syn.txt").to_str().unwrap()
        ]
    )
    .status
    .success());
}

#[test]
fn fetch_and_pack_are_off_unless_experimental() {
    let exe = env!("CARGO_BIN_EXE_inferencebench");
    for args in [
        &["pack", "prove", "--pack", "a", "--tensors", "b"][..],
        &[
            "fetch",
            "--repo",
            "x/y",
            "--file",
            "f",
            "--out",
            "o",
            "--dry-run",
            "--keys-file",
            "k",
        ][..],
    ] {
        let o = Command::new(exe)
            .args(args)
            .env_remove("IB_EXPERIMENTAL")
            .output()
            .unwrap();
        assert!(
            !o.status.success() && String::from_utf8_lossy(&o.stderr).contains("EXPERIMENTAL"),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
}
