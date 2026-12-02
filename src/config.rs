//! Run configuration (JSON). Everything beyond runtime/endpoint/model/workloads is optional provenance.
use crate::workloads::Workload;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

fn yes() -> bool {
    true
}
fn min_tokens() -> u64 {
    crate::transport::MIN_DECODE_TOKENS
}
fn timeout_default() -> u64 {
    300
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Config {
    pub runtime: String,
    pub endpoint: String,
    pub model: String,
    #[serde(default)]
    pub runtime_version: Option<String>,
    #[serde(default)]
    pub runtime_build: Option<String>,
    #[serde(default)]
    pub model_revision: Option<String>,
    #[serde(default)]
    pub quantization: Option<String>,
    #[serde(default)]
    pub context_window: Option<u64>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub suite: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default = "yes")]
    pub stream_usage: bool,
    #[serde(default = "timeout_default")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub gpu_sample_ms: Option<u64>,
    #[serde(default)]
    pub gpu_indices: Option<String>,
    /// Local path of the model artifact; its size (and sha256 when `hash_model`) is recorded.
    #[serde(default)]
    pub model_file: Option<PathBuf>,
    #[serde(default)]
    pub hash_model: bool,
    /// How the server was launched (as the operator started it; the tool never launches servers). Credentials are redacted.
    #[serde(default)]
    pub launch_args: Vec<String>,
    /// Native endpoints to snapshot before the run, relative to the server root: "/health", "/props", "/metrics"...
    #[serde(default)]
    pub probes: Vec<String>,
    #[serde(default)]
    pub cache: Value,
    #[serde(default)]
    pub speculative: Value,
    /// Declared reasoning mode of the model for this run: "off", "on", "effort:<level>" or "unknown" (default). It is part of the
    /// comparability key: TTFT, decode and answer throughput are not comparable between a thinking and a non-thinking run.
    #[serde(default)]
    pub reasoning_mode: Option<String>,
    /// Sampling sent with every request unless a workload overrides it (temperature, top_p, seed, reasoning_effort, ...).
    #[serde(default)]
    pub sampling: Value,
    /// Client decode estimates are unavailable below this many output tokens (default 128; see docs/METHODOLOGY.md).
    #[serde(default = "min_tokens")]
    pub min_decode_tokens: u64,
    /// Runtime-native per-request metrics (JSON), e.g. Basalt: {"path":"/metrics","rows_pointer":"/requests","time_field":"time","sum_fields":["drafts_offered","drafts_accepted"]}
    #[serde(default)]
    pub native: Option<Native>,
    /// How (and whether) model-generated code may run. Default: disabled (fail closed). See src/sandbox.rs.
    #[serde(default)]
    pub code_exec: crate::sandbox::CodeExec,
    pub workloads: Vec<Workload>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Native {
    pub path: String,
    pub rows_pointer: String,
    pub time_field: String,
    #[serde(default)]
    pub sum_fields: Vec<String>,
}
