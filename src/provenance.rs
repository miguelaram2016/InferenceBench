//! Provenance and telemetry for controlled runs. Anything that cannot be determined is
//! `{"unavailable": "<reason>"}` or null, never zero. Telemetry is independently measured by this client;
//! it is only meaningful when the client runs on the server host.
use crate::config::Config;
use crate::sanitize::{clean, Policy};
use anyhow::Result;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufWriter, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub fn epoch_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}
fn unavailable(why: impl std::fmt::Display) -> Value {
    json!({"unavailable": why.to_string()})
}

pub fn system(indices: &Option<String>) -> Value {
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    sys.refresh_cpu_all();
    let host = sysinfo::System::host_name().unwrap_or_default();
    let gpus = crate::gpu::static_info(indices);
    json!({"os": {"name": sysinfo::System::name(), "version": sysinfo::System::os_version(), "kernel": sysinfo::System::kernel_version(), "arch": std::env::consts::ARCH},
           "cpu": {"brand": sys.cpus().first().map(|c| c.brand().trim().to_string()), "logical": sys.cpus().len(), "physical": sysinfo::System::physical_core_count()},
           "memory": {"total_mib": sys.total_memory() / (1024 * 1024)},
           "gpus": gpus,
           "host_id": format!("{:.12}", format!("{:x}", Sha256::digest(host.as_bytes())))})
    // hashed: a stable id without the host name
}

/// sha256 of a (large) file, cached by path+size+mtime so a 20 GB artifact is hashed once.
fn file_identity(path: &Path, hash: bool) -> Value {
    let Ok(m) = fs::metadata(path) else {
        return unavailable("model_file not readable");
    };
    let mtime = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    let mut v = json!({"basename": path.file_name().and_then(|f| f.to_str()), "size_bytes": m.len(), "mtime_epoch_s": mtime});
    if !hash {
        v["sha256"] = unavailable("hash_model is false");
        return v;
    }
    let cache_path: PathBuf = std::env::temp_dir().join("ib-hash-cache.json");
    let key = format!("{}|{}|{:?}", path.display(), m.len(), mtime);
    let mut cache: serde_json::Map<String, Value> = fs::read_to_string(&cache_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    if let Some(h) = cache.get(&key) {
        v["sha256"] = h.clone();
        v["sha256_cached"] = json!(true);
        return v;
    }
    let r = (|| -> Result<String> {
        let mut f = fs::File::open(path)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 8 << 20];
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        Ok(format!("{:x}", h.finalize()))
    })();
    match r {
        Ok(h) => {
            cache.insert(key, json!(h));
            let _ = fs::write(
                &cache_path,
                serde_json::to_string(&cache).unwrap_or_default(),
            );
            v["sha256"] = json!(h);
        }
        Err(e) => v["sha256"] = unavailable(e),
    }
    v
}

/// Probe native server endpoints (health, props, metrics, ...). Long strings are cut; the result is later sanitised on export.
async fn probe(client: &reqwest::Client, base: &str, path: &str, key: &Option<String>) -> Value {
    let mut b = client
        .get(format!("{}{}", base.trim_end_matches('/'), path))
        .timeout(Duration::from_secs(5));
    if let Some(k) = key {
        b = b.bearer_auth(k);
    }
    match b.send().await {
        Ok(r) if r.status().is_success() => {
            let t = r.text().await.unwrap_or_default();
            match serde_json::from_str::<Value>(&t) {
                Ok(mut v) => {
                    trim_strings(&mut v);
                    v
                }
                Err(_) => json!({"text_head": t.chars().take(400).collect::<String>()}),
            }
        }
        Ok(r) => unavailable(format!("HTTP {}", r.status())),
        Err(e) => unavailable(e),
    }
}
fn trim_strings(v: &mut Value) {
    match v {
        Value::String(s) if s.chars().count() > 300 => {
            *s = format!("{}...[cut]", s.chars().take(300).collect::<String>())
        }
        Value::Array(a) => {
            a.truncate(50);
            a.iter_mut().for_each(trim_strings)
        }
        Value::Object(o) => o.values_mut().for_each(trim_strings),
        _ => {}
    }
}

pub async fn collect(cfg: &Config, client: &reqwest::Client, key: &Option<String>) -> Value {
    let root = cfg
        .endpoint
        .trim_end_matches('/')
        .trim_end_matches("/v1")
        .to_string();
    let mut probes = serde_json::Map::new();
    for p in &cfg.probes {
        probes.insert(p.clone(), probe(client, &root, p, key).await);
    }
    let mut launch = json!(cfg.launch_args);
    clean(
        &mut launch,
        &Policy {
            deny: vec![],
            keep_text: true,
        },
    ); // always-on credential handling for argv; full redaction happens in `export`
    json!({
        "tool": concat!("inferencebench/", env!("CARGO_PKG_VERSION")), "grader_version": crate::grade::GRADER_VERSION,
        "suite": cfg.suite.clone().map(Value::from).unwrap_or_else(|| unavailable("no suite label in config")),
        "system": system(&cfg.gpu_indices),
        "runtime": {"name": cfg.runtime, "version": cfg.runtime_version, "build": cfg.runtime_build, "launch_args": launch, "native_probes": probes},
        "model": {"id": cfg.model, "revision": cfg.model_revision, "quantization": cfg.quantization,
                  "file": cfg.model_file.as_ref().map(|p| file_identity(p, cfg.hash_model)).unwrap_or_else(|| unavailable("no model_file in config"))},
        "context_window": cfg.context_window, "cache": cfg.cache, "speculative": cfg.speculative, "sampling": cfg.sampling,
        "missing_is_unavailable": true,
    })
}

/// Telemetry sampler on a dedicated OS thread (never on the tokio workers that carry requests): GPU memory/util/power/temp via NVML
/// and system RAM, one JSON object per line. Stop by dropping/calling `stop()`.
pub struct Telemetry {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<std::io::Result<()>>>,
}
impl Telemetry {
    pub fn start(path: PathBuf, interval_ms: u64, indices: Option<String>) -> Result<Self> {
        let f = fs::File::create(&path)?;
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let st = stop.clone();
        let handle = std::thread::Builder::new().name("ib-telemetry".into()).spawn(move || {
            let mut f = BufWriter::new(f);
            let gpus = crate::gpu::Gpus::open(&indices);
            let mut sys = sysinfo::System::new();
            let tick = Duration::from_millis(interval_ms);
            while !st.load(std::sync::atomic::Ordering::Relaxed) {
                let t0 = std::time::Instant::now();
                sys.refresh_memory();
                let g = match &gpus { Ok(g) => g.sample(), Err(e) => unavailable(e) };
                let v = json!({"epoch_ms": epoch_ms(), "ram_used_mib": sys.total_memory().saturating_sub(sys.available_memory()) / (1024 * 1024), "ram_total_mib": sys.total_memory() / (1024 * 1024), "gpus": g});
                serde_json::to_writer(&mut f, &v)?; writeln!(f)?; f.flush()?;
                if let Some(rest) = tick.checked_sub(t0.elapsed()) { std::thread::park_timeout(rest); } // unpark() from stop() ends the wait at once
            }
            Ok(())
        })?;
        Ok(Telemetry {
            stop,
            handle: Some(handle),
        })
    }
    pub fn stop(mut self) -> Result<()> {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            h.thread().unpark();
            h.join()
                .map_err(|_| anyhow::anyhow!("telemetry thread panicked"))??;
        }
        Ok(())
    }
}

/// Peak/mean per metric inside [start, end] ms. No samples -> unavailable.
pub fn window(samples: &[Value], start: u128, end: u128) -> Value {
    let w: Vec<&Value> = samples
        .iter()
        .filter(|s| {
            s["epoch_ms"]
                .as_u64()
                .map(|t| (t as u128) >= start && (t as u128) <= end)
                .unwrap_or(false)
        })
        .collect();
    if w.is_empty() {
        return unavailable("no telemetry samples in window (sampling disabled, or window shorter than the interval)");
    }
    let series = |f: &dyn Fn(&Value) -> Option<f64>| -> Value {
        let v: Vec<f64> = w.iter().filter_map(|s| f(s)).collect();
        if v.is_empty() {
            Value::Null
        } else {
            json!({"n": v.len(), "peak": v.iter().cloned().fold(f64::MIN, f64::max), "mean": v.iter().sum::<f64>() / v.len() as f64})
        }
    };
    let gpu = |k: &'static str| {
        move |s: &Value| {
            s["gpus"]
                .as_array()
                .and_then(|g| g.iter().filter_map(|x| x[k].as_f64()).reduce(f64::max))
        }
    };
    json!({"scope": "independently measured by the client host; per-GPU maximum at each sample", "samples": w.len(),
           "gpu_mem_used_mib": series(&gpu("mem_used_mib")), "gpu_util_pct": series(&gpu("util_pct")), "gpu_power_w": series(&gpu("power_w")), "gpu_temp_c": series(&gpu("temp_c")),
           "ram_used_mib": series(&|s| s["ram_used_mib"].as_f64())})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn window_unavailable_without_samples() {
        assert!(window(&[], 0, 10)["unavailable"].is_string());
    }
    #[test]
    fn window_stats_and_na() {
        let s = vec![
            json!({"epoch_ms": 5, "ram_used_mib": 100, "gpus": [{"mem_used_mib": 10.0, "power_w": null}]}),
            json!({"epoch_ms": 6, "ram_used_mib": 300, "gpus": [{"mem_used_mib": 30.0, "power_w": null}]}),
        ];
        let w = window(&s, 0, 10);
        assert_eq!(w["gpu_mem_used_mib"]["peak"], 30.0);
        assert_eq!(w["ram_used_mib"]["mean"], 200.0);
        assert!(w["gpu_power_w"].is_null());
    }
    #[test]
    fn missing_model_file() {
        assert!(file_identity(Path::new("Z:/nope.gguf"), true)["unavailable"].is_string());
    }
}

/// Runtime-native per-request rows recorded since `since_s` (epoch seconds), summed over `sum_fields`.
/// Native sources keep only a short history, so `rows` can be smaller than `workload_requests`: then the sums cover only part of the workload.
pub async fn native_rows(
    client: &reqwest::Client,
    endpoint: &str,
    key: &Option<String>,
    n: &crate::config::Native,
    since_s: f64,
    workload_requests: u64,
) -> Value {
    let root = endpoint
        .trim_end_matches('/')
        .trim_end_matches("/v1")
        .to_string();
    let v = probe(client, &root, &n.path, key).await;
    let Some(rows) = v.pointer(&n.rows_pointer).and_then(Value::as_array) else {
        return json!({"source": n.path, "unavailable": "rows not found at rows_pointer"});
    };
    let mine: Vec<&Value> = rows
        .iter()
        .filter(|r| {
            r[&n.time_field]
                .as_f64()
                .map(|t| t >= since_s - 1.0)
                .unwrap_or(false)
        })
        .collect();
    let mut sums = serde_json::Map::new();
    for f in &n.sum_fields {
        let vals: Vec<f64> = mine.iter().filter_map(|r| r[f].as_f64()).collect();
        if !vals.is_empty() {
            sums.insert(f.clone(), json!(vals.iter().sum::<f64>()));
        }
    }
    let acceptance = sums
        .get("drafts_accepted")
        .and_then(Value::as_f64)
        .zip(sums.get("drafts_offered").and_then(Value::as_f64))
        .filter(|(_, o)| *o > 0.0)
        .map(|(a, o)| a / o);
    json!({"source": n.path, "rows": mine.len(), "workload_requests": workload_requests, "complete": mine.len() as u64 >= workload_requests, "sums": sums, "draft_acceptance_rate": acceptance, "scope": "server-reported"})
}

#[cfg(test)]
mod native_tests {
    use super::*;
    #[test]
    fn warmup_free_sum_math() {
        let n = crate::config::Native {
            path: "/m".into(),
            rows_pointer: "/requests".into(),
            time_field: "time".into(),
            sum_fields: vec!["drafts_offered".into(), "drafts_accepted".into()],
        };
        let v = json!({"requests": [{"time": 1.0, "drafts_offered": 10, "drafts_accepted": 5}, {"time": 100.0, "drafts_offered": 20, "drafts_accepted": 15}, {"time": 101.0, "drafts_offered": 10}]});
        let rows = v.pointer(&n.rows_pointer).unwrap().as_array().unwrap();
        assert_eq!(
            rows.iter()
                .filter(|r| r[&n.time_field].as_f64().unwrap() >= 99.0)
                .count(),
            2
        );
    }
}
