//! Distribution statistics. Empty input gives null, never zero.
use serde_json::{json, Value};

pub fn percentile(mut v: Vec<f64>, p: f64) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let rank = ((p * v.len() as f64).ceil() as usize).clamp(1, v.len());
    Some(v[rank - 1])
}

/// Two-sided 97.5% Student-t quantile for `df` degrees of freedom (exact table to 30, then interpolated tail to the normal 1.96).
fn t975(df: usize) -> f64 {
    const T: [f64; 30] = [
        12.706, 4.303, 3.182, 2.776, 2.571, 2.447, 2.365, 2.306, 2.262, 2.228, 2.201, 2.179, 2.160,
        2.145, 2.131, 2.120, 2.110, 2.101, 2.093, 2.086, 2.080, 2.074, 2.069, 2.064, 2.060, 2.056,
        2.052, 2.048, 2.045, 2.042,
    ];
    match df {
        0 => f64::NAN,
        1..=30 => T[df - 1],
        31..=60 => 2.042 - (2.042 - 2.000) * (df - 30) as f64 / 30.0,
        61..=120 => 2.000 - (2.000 - 1.980) * (df - 60) as f64 / 60.0,
        _ => 1.96,
    }
}

/// n, mean, sample std, min/p50/p95/p99/max and a Student-t 95% CI of the mean (CI only for n >= 2).
pub fn dist(v: &[f64]) -> Value {
    let n = v.len();
    if n == 0 {
        return json!({"n": 0});
    }
    let mean = v.iter().sum::<f64>() / n as f64;
    let std = (n > 1)
        .then(|| (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1) as f64).sqrt());
    let ci = std.map(|s| t975(n - 1) * s / (n as f64).sqrt());
    json!({"n": n, "mean": mean, "std": std, "ci95_halfwidth": ci, "ci95_method": "student-t (two-sided, df=n-1)",
           "min": percentile(v.to_vec(), 0.0), "p50": percentile(v.to_vec(), 0.5), "p95": percentile(v.to_vec(), 0.95),
           "p99": percentile(v.to_vec(), 0.99), "max": v.iter().cloned().fold(f64::MIN, f64::max)})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nearest_rank() {
        assert_eq!(percentile(vec![4., 1., 2., 3.], 0.5), Some(2.));
        assert_eq!(percentile(vec![], 0.95), None);
    }
    #[test]
    fn dist_values() {
        let d = dist(&[1., 2., 3., 4.]);
        assert_eq!(d["n"], 4);
        assert_eq!(d["mean"], 2.5);
        assert!((d["std"].as_f64().unwrap() - 1.2909944).abs() < 1e-6);
        assert!(dist(&[5.])["std"].is_null());
        assert_eq!(dist(&[])["n"], 0);
    }

    #[test]
    fn ci_uses_student_t_for_small_n() {
        let d = dist(&[1.0, 2.0, 3.0]); // n=3: t(0.975, 2) = 4.303, std = 1
        let ci = d["ci95_halfwidth"].as_f64().unwrap();
        assert!((ci - 4.303 / 3f64.sqrt()).abs() < 1e-9, "{ci}");
        assert!(
            dist(
                &vec![1.0; 500]
                    .iter()
                    .enumerate()
                    .map(|(i, x)| x + i as f64)
                    .collect::<Vec<_>>()
            )["ci95_halfwidth"]
                .as_f64()
                .unwrap()
                > 0.0
        );
    }
}
