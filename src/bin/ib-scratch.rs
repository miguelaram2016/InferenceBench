//! ib-scratch: start/stop ISOLATED scratch inference servers for validation (Rust port of scripts/scratch_server.py).
//! This is deliberately a separate binary: the benchmark CLI never launches servers. It never uses a production port, uses a throwaway API key,
//! kills only the process tree it launched (state file), and the launch recipes come from a user config (see examples/scratch.example.json).
//!   ib-scratch --config scratch.json start <name> [ctx]      prints {"ready_s","port","key_file","health"} once /health is ok
//!   ib-scratch --config scratch.json stop <name>
//! Recipe argv templates may use {key_file} {port} {ctx} {config_file}. A recipe with "config_template" gets a generated config file (Basalt style).
use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// Windows: a child inherits every inheritable handle, including the pipe a calling shell reads our output through, which then never
/// reaches EOF while the server lives. Mark our own std handles non-inheritable before spawning (the child's stdio is set explicitly).
#[cfg(windows)]
fn uninherit_std_handles() {
    use std::os::windows::io::AsRawHandle;
    extern "system" {
        fn SetHandleInformation(h: *mut core::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    for h in [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ] {
        unsafe {
            SetHandleInformation(h as *mut _, 1, 0);
        }
    }
}
#[cfg(not(windows))]
fn uninherit_std_handles() {}

fn state_path(n: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ib-scratch-{n}.json"))
}
fn subst(s: &str, key_file: &str, port: u64, ctx: u64, cfg: &str) -> String {
    s.replace("{key_file}", key_file)
        .replace("{port}", &port.to_string())
        .replace("{ctx}", &ctx.to_string())
        .replace("{config_file}", cfg)
}
/// Throwaway local key: hash of high-resolution time, pid and a stack address. Not for anything but a loopback scratch server.
fn throwaway_key() -> String {
    use sha2::{Digest, Sha256};
    let x = 0u8;
    let mut h = Sha256::new();
    h.update(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
            .to_le_bytes(),
    );
    h.update(std::process::id().to_le_bytes());
    h.update((&x as *const u8 as usize).to_le_bytes());
    format!("{:x}", h.finalize())[..48].to_string()
}
/// Fill a config template: whole-string placeholders become JSON numbers ("{port}" -> 18183), embedded ones are text-substituted.
fn fill(v: &Value, key_file: &str, port: u64, ctx: u64, cfg: &str) -> Value {
    match v {
        Value::String(s) if s == "{port}" => json!(port),
        Value::String(s) if s == "{ctx}" => json!(ctx),
        Value::String(s) => Value::String(subst(s, key_file, port, ctx, cfg)),
        Value::Array(a) => Value::Array(
            a.iter()
                .map(|x| fill(x, key_file, port, ctx, cfg))
                .collect(),
        ),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (k.clone(), fill(x, key_file, port, ctx, cfg)))
                .collect(),
        ),
        _ => v.clone(),
    }
}

fn health(port: u64, key: &str) -> Result<Value, String> {
    let c = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|e| e.to_string())?;
    let r = c
        .get(format!("http://127.0.0.1:{port}/health"))
        .bearer_auth(key)
        .send()
        .map_err(|e| format!("{e:#}"))?;
    if !r.status().is_success() {
        return Err(format!("HTTP {}", r.status()));
    }
    let v: Value = r.json().map_err(|e| format!("health body: {e}"))?;
    if v["loaded"].as_bool().unwrap_or(true) && v["status"].as_str().unwrap_or("ok") == "ok" {
        Ok(v)
    } else {
        Err(format!("not ready: {v}"))
    }
}

fn start(cfg: &Value, name: &str, ctx: u64) -> Result<(), String> {
    let r = &cfg[name];
    let port = r["port"].as_u64().ok_or("recipe needs port")?;
    if port == 18080 {
        return Err("refusing production port 18080".into());
    }
    let key = throwaway_key();
    let kf = std::env::temp_dir().join(format!("ib-scratch-{name}.key"));
    fs::write(&kf, &key).map_err(|e| e.to_string())?;
    let kfs = kf.to_string_lossy().to_string();
    let cfgfile = std::env::temp_dir().join(format!("ib-scratch-{name}.cfg.json"));
    let cfgs = cfgfile.to_string_lossy().to_string();
    if let Some(t) = r.get("config_template") {
        fs::write(&cfgfile, fill(t, &kfs, port, ctx, &cfgs).to_string())
            .map_err(|e| e.to_string())?;
    }
    let argv: Vec<String> = r["argv"]
        .as_array()
        .ok_or("recipe needs argv")?
        .iter()
        .filter_map(|a| a.as_str())
        .map(|a| subst(a, &kfs, port, ctx, &cfgs))
        .collect();
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdout(Stdio::from(
            fs::File::create(state_path(name).with_extension("log")).map_err(|e| e.to_string())?,
        ))
        .stderr(Stdio::null());
    if let Some(d) = r["cwd"].as_str() {
        cmd.current_dir(d);
    }
    if let Some(env) = r["env"].as_object() {
        for (k, v) in env {
            cmd.env(k, v.as_str().unwrap_or(""));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    } // CREATE_NO_WINDOW
    uninherit_std_handles();
    let mut child = cmd.spawn().map_err(|e| format!("spawn {}: {e}", argv[0]))?;
    fs::write(
        state_path(name),
        json!({"pid": child.id(), "port": port, "key_file": kfs, "argv": argv, "ctx": ctx})
            .to_string(),
    )
    .map_err(|e| e.to_string())?;
    let t0 = Instant::now();
    let mut last = String::new();
    while t0.elapsed() < Duration::from_secs(r["ready_timeout_s"].as_u64().unwrap_or(420)) {
        if let Ok(Some(st)) = child.try_wait() {
            return Err(format!(
                "{name} exited early: {st}; see {}",
                state_path(name).with_extension("log").display()
            ));
        }
        if std::env::var("IB_DEBUG").is_ok() {
            eprintln!("probe t={:.1}s", t0.elapsed().as_secs_f64());
        }
        match health(port, &key) {
            Ok(h) => {
                println!(
                    "{}",
                    json!({"ready_s": (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0, "port": port, "health": h, "key_file": kfs})
                );
                return Ok(());
            }
            Err(e) => last = e,
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let _ = stop(name);
    Err(format!("timeout waiting for readiness; last probe: {last}"))
}

fn stop(name: &str) -> Result<(), String> {
    let s: Value = serde_json::from_slice(&fs::read(state_path(name)).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let pid = s["pid"].as_u64().ok_or("no pid")?;
    // kills only the tree this tool launched. There is no std API for tree-kill; taskkill /T on Windows, kill on Unix.
    #[cfg(windows)]
    let _ = Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .output();
    #[cfg(not(windows))]
    let _ = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .output();
    if let Some(k) = s["key_file"].as_str() {
        let _ = fs::remove_file(k);
    }
    println!("stopped {name} {pid}");
    Ok(())
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let ci = a
        .iter()
        .position(|x| x == "--config")
        .expect("--config scratch.json required");
    let cfg: Value =
        serde_json::from_slice(&fs::read(&a[ci + 1]).expect("read config")).expect("parse config");
    let rest: Vec<&String> = a
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != ci && *i != ci + 1)
        .map(|(_, x)| x)
        .collect();
    let r = match (rest.first().map(|s| s.as_str()), rest.get(1)) {
        (Some("start"), Some(n)) => start(
            &cfg,
            n,
            rest.get(2).and_then(|c| c.parse().ok()).unwrap_or(16384),
        ),
        (Some("stop"), Some(n)) => stop(n),
        _ => Err("usage: ib-scratch --config scratch.json start <name> [ctx] | stop <name>".into()),
    };
    if let Err(e) = r {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
