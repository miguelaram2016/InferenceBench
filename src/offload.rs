//! Resource summary for SSD-backed / expert-offloaded inference runs.
//!
//! Input: a Windows `typeperf` CSV (RAM, pagefile, paging, SSD read rate and latency, process working set)
//! and optionally an `nvidia-smi --query-gpu=timestamp,memory.used,utilization.gpu,power.draw` CSV.
//! Output: one JSON metrics block. A counter that is not in the CSV is `null`, never 0 (missing stays missing).
//! SSD rate/latency statistics only cover "active" samples (read rate above `ACTIVE_BPS`), so idle time between
//! requests does not dilute them.
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

const ACTIVE_BPS: f64 = 50e6;

fn split_csv(line: &str) -> Vec<String> {
    let (mut out, mut cur, mut q) = (Vec::new(), String::new(), false);
    for ch in line.chars() {
        match ch {
            '"' => q = !q,
            ',' if !q => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/// Numeric column whose header contains `needle` (case-insensitive); unparsable cells (typeperf writes " ") are skipped.
fn column(header: &[String], rows: &[Vec<String>], needle: &str) -> Option<Vec<f64>> {
    let i = header
        .iter()
        .position(|h| h.to_lowercase().contains(&needle.to_lowercase()))?;
    Some(
        rows.iter()
            .filter_map(|r| r.get(i)?.trim().parse::<f64>().ok())
            .collect(),
    )
}

fn pct(v: &[f64], p: f64) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    Some(s[(((s.len() - 1) as f64) * p).round() as usize])
}

fn parse(text: &str) -> Result<(Vec<String>, Vec<Vec<String>>)> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let header = split_csv(lines.next().context("empty csv")?);
    let rows: Vec<Vec<String>> = lines.map(split_csv).collect();
    if rows.is_empty() {
        bail!("csv has a header but no samples");
    }
    Ok((header, rows))
}

pub fn summarize(sys_csv: &str, gpu_csv: Option<&str>) -> Result<Value> {
    let (h, r) = parse(sys_csv)?;
    let col = |n: &str| column(&h, &r, n);
    let rate = col("Disk Read Bytes/sec");
    let lat = col("Avg. Disk sec/Read");
    let (mut rate_act, mut lat_act) = (Vec::new(), Vec::new());
    if let (Some(rt), Some(lt)) = (&rate, &lat) {
        // rows are aligned only when both parse on the same rows; typeperf keeps one row per sample so this holds
        for (a, b) in rt.iter().zip(lt.iter()) {
            if *a > ACTIVE_BPS {
                rate_act.push(*a);
                lat_act.push(*b);
            }
        }
    }
    let mx = |v: &Option<Vec<f64>>| v.as_ref().and_then(|x| pct(x, 1.0));
    let mn = |v: &Option<Vec<f64>>| v.as_ref().and_then(|x| pct(x, 0.0));
    let mean = |v: &[f64]| (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64);
    let mut out = json!({
        "samples": r.len(),
        "ram_available_min_mb": mn(&col("Available MBytes")),
        "pagefile_usage_pct_max": mx(&col("% Usage")),
        "pages_input_per_s_max": mx(&col("Pages Input/sec")),
        "process_working_set_peak_gb": mx(&col("Working Set")).map(|b| b / 1e9),
        "ssd_read_active_samples": rate_act.len(),
        "ssd_read_gbps_mean_active": mean(&rate_act).map(|b| b / 1e9),
        "ssd_read_gbps_p95_active": pct(&rate_act, 0.95).map(|b| b / 1e9),
        "ssd_read_gbps_max": mx(&rate).map(|b| b / 1e9),
        "ssd_read_latency_ms_mean_active": mean(&lat_act).map(|s| s * 1e3),
        "ssd_read_latency_ms_p95_active": pct(&lat_act, 0.95).map(|s| s * 1e3),
        "active_threshold_mb_s": ACTIVE_BPS / 1e6,
    });
    if let Some(g) = gpu_csv {
        let (gh, gr) = parse(g)?;
        let gm = |n: &str| column(&gh, &gr, n).and_then(|x| pct(&x, 1.0));
        out["vram_peak_mib"] = json!(gm("memory.used"));
        out["gpu_util_pct_max"] = json!(gm("utilization.gpu"));
        out["gpu_power_w_max"] = json!(gm("power.draw"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYS: &str = "\"(PDH-CSV 4.0)\",\"\\\\H\\Memory\\Available MBytes\",\"\\\\H\\Paging File(_Total)\\% Usage\",\"\\\\H\\PhysicalDisk(_Total)\\Disk Read Bytes/sec\",\"\\\\H\\PhysicalDisk(_Total)\\Avg. Disk sec/Read\"\n\
\"t1\",\"4000\",\"2.0\",\"0\",\"0.0001\"\n\
\"t2\",\"1200\",\"2.5\",\"4000000000\",\"0.0002\"\n\
\"t3\",\"1300\",\"2.4\",\"5000000000\",\"0.0004\"\n\
\"t4\",\" \",\"2.4\",\"0\",\"0.0001\"\n";

    #[test]
    fn summarizes_active_ssd_and_keeps_missing_null() {
        let v = summarize(
            SYS,
            Some("timestamp, memory.used [MiB], utilization.gpu [%]\nt,1000,5\nt,24581,33\n"),
        )
        .unwrap();
        assert_eq!(v["ram_available_min_mb"], 1200.0);
        assert_eq!(v["pagefile_usage_pct_max"], 2.5);
        assert_eq!(v["ssd_read_active_samples"], 2);
        assert!((v["ssd_read_gbps_mean_active"].as_f64().unwrap() - 4.5).abs() < 1e-9);
        assert!((v["ssd_read_latency_ms_mean_active"].as_f64().unwrap() - 0.3).abs() < 1e-9);
        assert_eq!(v["vram_peak_mib"], 24581.0);
        // not in the CSV: null, not 0
        assert!(v["process_working_set_peak_gb"].is_null());
        assert!(v["pages_input_per_s_max"].is_null());
        assert!(v["gpu_power_w_max"].is_null());
    }

    #[test]
    fn rejects_empty_input() {
        assert!(summarize("", None).is_err());
        assert!(summarize("a,b\n", None).is_err());
    }
}
