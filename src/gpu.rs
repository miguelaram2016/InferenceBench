//! NVIDIA GPU discovery and telemetry through NVML, in-process (no `nvidia-smi` subprocess).
//! NVML is loaded dynamically at runtime, so a machine without an NVIDIA driver still runs everything else:
//! every call then yields `{"unavailable": "<reason>"}`, never zeros. NVML "not supported" values become null.
use serde_json::{json, Value};

pub fn unavailable(why: impl std::fmt::Display) -> Value {
    json!({"unavailable": why.to_string()})
}

/// "0,1" -> Some([0,1]); None / "" -> None (all GPUs).
pub fn parse_indices(s: &Option<String>) -> Option<Vec<u32>> {
    let v: Vec<u32> = s
        .as_deref()?
        .split(',')
        .filter_map(|x| x.trim().parse().ok())
        .collect();
    (!v.is_empty()).then_some(v)
}

pub struct Gpus {
    nvml: nvml_wrapper::Nvml,
    ids: Vec<u32>,
}

impl Gpus {
    pub fn open(indices: &Option<String>) -> Result<Self, String> {
        let nvml = nvml_wrapper::Nvml::init().map_err(|e| format!("NVML unavailable: {e}"))?;
        let n = nvml.device_count().map_err(|e| e.to_string())?;
        let ids = parse_indices(indices).unwrap_or_else(|| (0..n).collect());
        Ok(Gpus {
            nvml,
            ids: ids.into_iter().filter(|i| *i < n).collect(),
        })
    }

    pub fn static_info(&self) -> Value {
        let driver = self.nvml.sys_driver_version().ok();
        Value::Array(self.ids.iter().map(|i| match self.nvml.device_by_index(*i) {
            Ok(d) => json!({"index": i, "name": d.name().ok(), "driver": driver, "memory_total_mib": d.memory_info().ok().map(|m| m.total / (1 << 20)),
                            "pcie_gen_max": d.max_pcie_link_gen().ok(), "pcie_width_max": d.max_pcie_link_width().ok()}),
            Err(e) => unavailable(e),
        }).collect())
    }

    /// One reading per GPU. Fields NVML cannot supply are null.
    pub fn sample(&self) -> Value {
        Value::Array(self.ids.iter().map(|i| match self.nvml.device_by_index(*i) {
            Ok(d) => { let m = d.memory_info().ok();
                json!({"index": i, "mem_used_mib": m.as_ref().map(|m| m.used as f64 / (1u64 << 20) as f64), "mem_total_mib": m.as_ref().map(|m| m.total as f64 / (1u64 << 20) as f64),
                       "util_pct": d.utilization_rates().ok().map(|u| u.gpu), "power_w": d.power_usage().ok().map(|mw| mw as f64 / 1000.0),
                       "temp_c": d.temperature(nvml_wrapper::enum_wrappers::device::TemperatureSensor::Gpu).ok()}) }
            Err(e) => unavailable(e),
        }).collect())
    }
}

pub fn static_info(indices: &Option<String>) -> Value {
    Gpus::open(indices)
        .map(|g| g.static_info())
        .unwrap_or_else(unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn indices_parse() {
        assert_eq!(parse_indices(&Some("0, 1".into())), Some(vec![0, 1]));
        assert_eq!(parse_indices(&Some("".into())), None);
        assert_eq!(parse_indices(&None), None);
    }
    #[test]
    fn missing_driver_is_unavailable_not_zero() {
        let v = unavailable("x");
        assert!(v["unavailable"].is_string());
    }
}
