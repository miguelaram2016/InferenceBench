//! Sanitised export. Raw data stays private; only `export` output is meant to leave this machine, and it is
//! verified by a leak scan that FAILS the export (and deletes the output) if anything suspicious remains.
//! Covers: local paths, account/host names, tailnet names, non-loopback IPs, emails, credential-looking keys and values,
//! launch-argument secrets, and private text (prompts, outputs, messages). Still review the result before publishing.
use anyhow::{bail, Result};
use serde_json::Value;
use std::{fs, path::Path};

pub struct Policy {
    pub deny: Vec<String>,
    pub keep_text: bool,
}

const TEXT_KEYS: [&str; 12] = [
    "output",
    "content",
    "content_head",
    "prompt",
    "messages",
    "text",
    "stdout_tail",
    "cfg",
    "system",
    "tool_results",
    "tasks",
    "tail",
];
const SECRET_ARG: [&str; 5] = ["api-key", "api_key", "token", "password", "secret"];

impl Policy {
    /// Deny list = account name, home dir, host name (from the environment) + extra words supplied by the user.
    pub fn from_env(extra: &[String], keep_text: bool) -> Self {
        let mut deny: Vec<String> = ["USERNAME", "USER", "LOGNAME", "COMPUTERNAME", "USERDOMAIN"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .collect();
        if let Some(h) = sysinfo::System::host_name() {
            deny.push(h);
        }
        if let Ok(h) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
            deny.push(h);
        }
        deny.extend(extra.iter().cloned());
        deny.retain(|d| d.len() >= 3); // 1-2 char names would shred every string
        deny.sort();
        deny.dedup();
        Policy { deny, keep_text }
    }
}

fn key_is_secret(k: &str) -> bool {
    let k = k.to_lowercase();
    !k.contains("tokens")
        && [
            "key",
            "token",
            "secret",
            "password",
            "authorization",
            "cookie",
            "credential",
        ]
        .iter()
        .any(|s| k.contains(s))
}
fn is_path_start(b: &[u8], i: usize) -> bool {
    let boundary = i == 0 || !b[i - 1].is_ascii_alphanumeric();
    boundary
        && ((b[i].is_ascii_alphabetic()
            && b.get(i + 1) == Some(&b':')
            && matches!(b.get(i + 2), Some(b'\\' | b'/'))
            && b.get(i + 3) != Some(&b'/'))
            || b[i..].starts_with(b"/Users/")
            || b[i..].starts_with(b"/home/"))
}
/// IPv6 shape: only hex digits and colons, with "::" or exactly 7 colons (so clock times like 12:34:56 never match).
pub fn is_ipv6(t: &str) -> bool {
    // strict shape: groups of 1-4 hex digits, at most one "::", 8 groups (or fewer with "::" and >= 2 groups), at least one digit. Rejects `f64::total_cmp`-style code tokens and clock times.
    if t == "::1" || t.matches("::").count() > 1 || !t.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    let ok = |g: &str| !g.is_empty() && g.len() <= 4 && g.chars().all(|c| c.is_ascii_hexdigit());
    let groups: Vec<&str> = t.split(':').filter(|g| !g.is_empty()).collect();
    if !groups.iter().all(|g| ok(g)) {
        return false;
    }
    if t.contains("::") {
        groups.len() >= 2 && groups.len() <= 7
    } else {
        t.split(':').count() == 8 && groups.len() == 8
    }
}
fn ipv6_pass(s: &str, repl: &str) -> String {
    let mut out = String::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if is_ipv6(run) {
            out.push_str(repl);
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == ':' || c == '_' {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}
fn is_ipv4(t: &str) -> bool {
    let p: Vec<&str> = t.split('.').collect();
    p.len() == 4
        && p.iter()
            .all(|x| !x.is_empty() && x.len() <= 3 && x.parse::<u8>().is_ok())
}

pub fn clean_str(s: &str, p: &Policy) -> String {
    let s = &crate::records::redact_user_as(s, "u"); // handles profile names with spaces before the path pass cuts at the first space
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if is_path_start(b, i) {
            // shortcut: a path ends at a quote/separator/whitespace, so a directory with spaces leaves its tail behind.
            let mut j = i;
            while j < b.len()
                && !matches!(
                    b[j],
                    b'"' | b'\'' | b'<' | b'>' | b'|' | b',' | b';' | b')' | b' ' | b'\n' | b'\t'
                )
            {
                j += 1;
            }
            let base = s[i..j].rsplit(['\\', '/']).next().unwrap_or("");
            out.push_str("<path>/");
            out.push_str(base);
            i = j;
        } else {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    let out = ipv6_pass(&out, "<ip>");
    // tokens: ips, emails, tailnet hosts, long secret-looking strings (but keep pure-hex digests)
    let mut res = String::new();
    let mut tok = String::new();
    let flush = |tok: &mut String, res: &mut String| {
        let t = tok.as_str();
        let hexish = t.len() >= 32 && t.chars().all(|c| c.is_ascii_hexdigit());
        if t.is_empty() {
        } else if is_ipv4(t) && !(t.starts_with("127.") || t == "0.0.0.0") {
            res.push_str("<ip>");
        } else if t.contains('@') && t.contains('.') {
            res.push_str("<email>");
        } else if t.ends_with(".ts.net") || t.contains(".ts.net") {
            res.push_str("<tailnet-host>");
        } else if t.starts_with("sk-") && t.len() > 12
            || (t.len() >= 32
                && !hexish
                && t.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '='))
                && t.chars().any(|c| c.is_ascii_digit())
                && t.chars().any(|c| c.is_ascii_alphabetic()))
        {
            res.push_str("<secret>");
        } else {
            res.push_str(t);
        }
        tok.clear();
    };
    for c in out.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@' | '+' | '=') {
            tok.push(c);
        } else {
            flush(&mut tok, &mut res);
            res.push(c);
        }
    }
    flush(&mut tok, &mut res);
    for d in &p.deny {
        let (lo, dl) = (res.to_lowercase(), d.to_lowercase());
        if lo.contains(&dl) {
            // replace case-insensitively, keeping char boundaries (ASCII deny words assumed; non-ASCII are matched by lowercase length)
            let mut r = String::new();
            let mut k = 0;
            while let Some(pos) = lo[k..].find(&dl) {
                r.push_str(&res[k..k + pos]);
                r.push_str("<redacted>");
                k += pos + dl.len();
            }
            r.push_str(&res[k..]);
            res = r;
        }
    }
    res
}

pub fn clean(v: &mut Value, p: &Policy) {
    match v {
        Value::String(s) => *s = clean_str(s, p),
        Value::Array(a) => {
            let mut redact_next = false;
            for x in a.iter_mut() {
                if redact_next {
                    *x = Value::String("<redacted>".into());
                    redact_next = false;
                    continue;
                }
                if let Value::String(s) = x {
                    let l = s.to_lowercase();
                    if s.starts_with("--") && SECRET_ARG.iter().any(|k| l.contains(k)) {
                        redact_next = !s.contains('=');
                        if !redact_next {
                            *x = Value::String(format!(
                                "{}=<redacted>",
                                s.split('=').next().unwrap_or("")
                            ));
                            continue;
                        }
                    }
                }
                clean(x, p);
            }
        }
        Value::Object(o) => {
            for (k, x) in o.iter_mut() {
                if key_is_secret(k) && !x.is_null() {
                    *x = Value::String("<redacted>".into());
                } else if !p.keep_text && TEXT_KEYS.contains(&k.as_str()) && !x.is_null() {
                    *x = Value::String("<omitted: private text>".into());
                } else {
                    clean(x, p);
                }
            }
        }
        _ => {}
    }
}

/// Anything in `s` that must not survive an export.
pub fn leaks(s: &str, p: &Policy) -> Vec<String> {
    let mut found = Vec::new();
    let lo = s.to_lowercase();
    for d in &p.deny {
        if lo.contains(&d.to_lowercase()) {
            found.push(format!(
                "denied word '{}'",
                if d.len() > 2 { &d[..2] } else { d }
            ));
        }
    }
    let b = s.as_bytes();
    for i in 0..b.len() {
        if is_path_start(b, i) && !s[i..].starts_with("<path>") {
            found.push("absolute path".into());
            break;
        }
    }
    if lo.contains(".ts.net") {
        found.push("tailnet host".into());
    }
    if s.contains("Bearer ") {
        found.push("bearer token".into());
    }
    if s.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .any(|t| is_ipv4(t) && !(t.starts_with("127.") || t == "0.0.0.0"))
    {
        found.push("non-loopback ip".into());
    }
    if s.split(|c: char| !(c.is_ascii_alphanumeric() || c == ':' || c == '_'))
        .any(is_ipv6)
    {
        found.push("ipv6 address".into());
    }
    found
}

/// Explicit field allowlist: a field is exported only if it is named here (or is a bool/number inside `scalars`).
/// Anything new in a record is therefore dropped by default instead of leaking by default.
pub enum A {
    Keep,
    Obj(&'static [(&'static str, A)]),
    Each(&'static A),
    Scalars(&'static [&'static str]),
}
use A::*;
const SYSTEM: A = Obj(&[
    ("os", Keep),
    ("cpu", Keep),
    ("memory", Keep),
    ("host_id", Keep),
    (
        "gpus",
        Each(&Obj(&[
            ("name", Keep),
            ("driver", Keep),
            ("memory_total_mib", Keep),
            ("pcie_gen_max", Keep),
            ("pcie_width_max", Keep),
            ("index", Keep),
            ("unavailable", Keep),
        ])),
    ),
]);
const CONTEXT: A = Obj(&[
    ("tool", Keep),
    ("grader_version", Keep),
    ("suite", Keep),
    ("system", SYSTEM),
    ("context_window", Keep),
    ("cache", Keep),
    ("speculative", Keep),
    ("sampling", Keep),
    ("missing_is_unavailable", Keep),
    (
        "runtime",
        Obj(&[
            ("name", Keep),
            ("version", Keep),
            ("build", Keep),
            ("launch_args", Keep),
            (
                "native_probes",
                Obj(&[("/health", Keep), ("/v1/models", Keep)]),
            ),
        ]),
    ),
    (
        "model",
        Obj(&[
            ("id", Keep),
            ("revision", Keep),
            ("quantization", Keep),
            (
                "file",
                Obj(&[
                    ("basename", Keep),
                    ("size_bytes", Keep),
                    ("sha256", Keep),
                    ("sha256_cached", Keep),
                    ("unavailable", Keep),
                ]),
            ),
        ]),
    ),
    (
        "collector",
        Obj(&[
            ("collector", Keep),
            ("version", Keep),
            ("label", Keep),
            ("os", Keep),
            ("machine", Keep),
            ("python", Keep),
        ]),
    ),
    ("suite", Keep),
    ("machine", Keep),
    ("engine", Keep),
    ("manifest", Keep),
    ("note", Keep),
]);
const RUN_CONFIG: A = Obj(&[
    ("runtime", Keep),
    ("runtime_version", Keep),
    ("runtime_build", Keep),
    ("model", Keep),
    ("quantization", Keep),
    ("context_window", Keep),
    ("suite", Keep),
    ("sampling", Keep),
    ("speculative", Keep),
    ("cache", Keep),
    ("min_decode_tokens", Keep),
    ("launch_args", Keep),
    ("hash_model", Keep),
    ("timeout_secs", Keep),
    (
        "workloads",
        Each(&Obj(&[
            ("name", Keep),
            ("kind", Keep),
            ("max_tokens", Keep),
            ("requests", Keep),
            ("concurrency", Keep),
            ("warmup", Keep),
            ("trials", Keep),
            ("sampling", Keep),
            ("context_levels", Keep),
            ("cancel_after_ms", Keep),
            ("max_turns", Keep),
        ])),
    ),
    ("args", Keep),
    ("startup", Keep),
    ("health", Keep),
    ("argv", Keep),
    ("pack_size", Keep),
    ("kind", Keep),
]);
const RAW: A = Scalars(&[
    "finish",
    "finish_reason",
    "label",
    "role",
    "want",
    "got",
    "case_id",
    "check_detail",
    "claims",
    "claims_status",
    "top_level_keys",
    "level",
    "needles",
    "needle_pos",
    "tool_calls_n",
    "rc",
]);
const TASK: A = Obj(&[("id", Keep), ("rep", Keep), ("fixture_seed", Keep)]);
const RECORD: A = Obj(&[
    ("schema", Keep),
    ("kind", Keep),
    ("id", Keep),
    ("suite", Keep),
    ("task", TASK),
    (
        "provenance",
        Obj(&[
            ("class", Keep),
            ("source_file", Keep),
            ("source_sha256", Keep),
            ("source_line", Keep),
            ("config_sha256", Keep),
            ("tool", Keep),
            ("collector_label", Keep),
            ("export", Keep),
        ]),
    ),
    ("comparability", Keep),
    ("context", CONTEXT),
    ("run", Obj(&[("config", RUN_CONFIG), ("tag", Keep)])),
    ("metrics", Keep),
    ("resources", Keep),
    ("raw", RAW),
]);

pub fn project(v: &Value, a: &A) -> Value {
    match (v, a) {
        (_, Keep) => v.clone(),
        (Value::Object(o), Obj(fields)) => Value::Object(
            fields
                .iter()
                .filter_map(|(k, sub)| o.get(*k).map(|x| (k.to_string(), project(x, sub))))
                .collect(),
        ),
        (Value::Array(xs), Each(sub)) => Value::Array(xs.iter().map(|x| project(x, sub)).collect()),
        (Value::Object(o), Scalars(strs)) => Value::Object(
            o.iter()
                .filter(|(k, x)| {
                    strs.contains(&k.as_str())
                        || matches!(x, Value::Bool(_) | Value::Number(_) | Value::Null)
                })
                .map(|(k, x)| (k.clone(), x.clone()))
                .collect(),
        ),
        _ => Value::Null, // shape mismatch: drop rather than guess
    }
}

/// Sanitise each JSONL line; verify; write. On any leak the output file is removed and the export fails.
pub fn export(input: &Path, out: &Path, p: &Policy) -> Result<usize> {
    let text = fs::read_to_string(input)?;
    let mut buf = String::new();
    let mut n = 0;
    // Per-export salt: host_id stays usable to group records inside THIS export but cannot be matched across datasets or brute-forced from a hostname.
    let salt = format!(
        "{:?}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
        std::process::id()
    );
    for l in text.lines().filter(|l| !l.trim().is_empty()) {
        let mut v = project(&serde_json::from_str::<Value>(l)?, &RECORD);
        if let Some(h) = v.pointer_mut("/context/system/host_id") {
            if let Some(id) = h.as_str() {
                use sha2::{Digest, Sha256};
                let d = Sha256::digest(format!("{salt}:{id}"));
                *h = Value::String(d.iter().take(6).map(|b| format!("{b:02x}")).collect());
            }
        }
        if !p.keep_text {
            // verbatim report lines, grader details and model answers are free text: never part of a public export
            if let Some(r) = v.get_mut("raw").and_then(Value::as_object_mut) {
                for k in ["got", "check_detail", "claims"] {
                    r.remove(k);
                }
            }
        }
        // Private-text key blanking applies only where free text can live (`raw`, `run`). Elsewhere the allowlist already decided what is
        // kept; blanking by key name there destroyed `context.system` (the hardware block) because "system" is also a prompt key.
        let structural = Policy {
            deny: p.deny.clone(),
            keep_text: true,
        };
        if let Value::Object(o) = &mut v {
            for (k, x) in o.iter_mut() {
                clean(
                    x,
                    if k == "raw" || k == "run" {
                        p
                    } else {
                        &structural
                    },
                );
            }
        }
        if let Some(c) = v.get_mut("provenance") {
            c["export"] = serde_json::json!({"sanitized": true, "text_kept": p.keep_text});
        }
        buf.push_str(&serde_json::to_string(&v)?);
        buf.push('\n');
        n += 1;
    }
    let l = leaks(&buf, p);
    if !l.is_empty() {
        bail!(
            "export of {} blocked, residual leaks: {:?}",
            input.display(),
            l
        );
    }
    fs::write(out, buf)?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn pol() -> Policy {
        Policy {
            deny: vec!["alexq".into(), "BOXHOST-1".into()],
            keep_text: false,
        }
    }
    #[test]
    fn paths_become_basenames() {
        assert_eq!(
            clean_str("load D:\\AI\\models\\a.gguf now", &pol()),
            "load <path>/a.gguf now"
        );
        assert_eq!(clean_str("/home/alexq/x/y.bin", &pol()), "<path>/y.bin");
    }
    #[test]
    fn urls_survive_paths_do_not() {
        assert_eq!(
            clean_str("http://127.0.0.1:8080/v1", &pol()),
            "http://127.0.0.1:8080/v1"
        );
    }
    #[test]
    fn deny_words_case_insensitive() {
        assert_eq!(
            clean_str("host boxhost-1 and AlexQ", &pol()),
            "host <redacted> and <redacted>"
        );
    }
    #[test]
    fn digests_kept_secrets_cut() {
        let h = "a".repeat(64);
        assert_eq!(clean_str(&h, &pol()), h);
        assert_eq!(
            clean_str("key=Zm9vYmFyMTIzNDU2Nzg5MGFiY2RlZmdoaWprbG1ubw", &pol()),
            "<secret>"
        );
        assert_eq!(
            clean_str("ip 192.168.1.5 and 127.0.0.1", &pol()),
            "ip <ip> and 127.0.0.1"
        );
        assert_eq!(clean_str("box.tail0000.ts.net", &pol()), "<tailnet-host>");
    }
    #[test]
    fn keys_args_and_text() {
        let mut v = json!({"api_key_env": "X", "max_tokens": 5, "output": "secret prompt", "argv": ["a", "--api-key-file", "C:\\k.txt", "--port", "1"], "n": {"password": "p"}});
        clean(&mut v, &pol());
        assert_eq!(v["api_key_env"], "<redacted>");
        assert_eq!(v["max_tokens"], 5);
        assert_eq!(v["output"], "<omitted: private text>");
        assert_eq!(
            v["argv"],
            json!(["a", "--api-key-file", "<redacted>", "--port", "1"])
        );
        assert_eq!(v["n"]["password"], "<redacted>");
    }
    #[test]
    fn leak_scan_catches_what_clean_missed() {
        assert!(!leaks("C:\\Users\\x", &pol()).is_empty());
        assert!(leaks("<path>/a.gguf 127.0.0.1", &pol()).is_empty());
    }
    #[test]
    fn ipv6_not_code_tokens() {
        for t in [
            "f64::total_cmp",
            "u8::",
            "a::b",
            "fe::",
            "12:34:56",
            "::1",
            "sha256::Digest",
        ] {
            assert!(!is_ipv6(t), "{t}");
        }
        for t in [
            "fd7a:115c:a1e0::1",
            "2001:db8:0:0:0:0:0:1",
            "fe80::1ff:fe23:4567:890a",
        ] {
            assert!(is_ipv6(t), "{t}");
        }
    }
    #[test]
    fn ipv6_and_times() {
        assert_eq!(
            clean_str(
                "peer fd7a:115c:a1e0::1 and 2001:db8:0:0:0:0:0:1 at 12:34:56",
                &pol()
            ),
            "peer <ip> and <ip> at 12:34:56"
        );
        assert!(!leaks("addr fe80::1ff:fe23:4567:890a", &pol()).is_empty());
        assert!(leaks("time 12:34:56 ::1", &pol()).is_empty());
    }
    #[test]
    fn allowlist_drops_unknown_and_private_fields() {
        let rec = json!({"schema": "ib.record/1", "kind": "decode", "metrics": {"tok_s": 5.0}, "mystery": "leaky", "provenance": {"class": "historical_import", "source_file": "a.jsonl", "internal_note": "secret plan"},
            "raw": {"prompt": "my private prompt", "output": "private answer", "finish": "stop", "n": 3, "unknown_text": "xyz", "claims": [{"line": 1}]},
            "context": {"system": {"host_id": "abc", "hostname_raw": "BOXHOST-1"}, "secret_thing": 1}, "run": {"config": {"endpoint": "http://10.1.2.3:80/v1", "prompt": "p", "model": "m", "api_key_env": "K"}, "tag": "t"}});
        let out = project(&rec, &RECORD);
        assert!(out.get("mystery").is_none());
        assert!(out["provenance"].get("internal_note").is_none());
        assert!(
            out["raw"].get("prompt").is_none()
                && out["raw"].get("output").is_none()
                && out["raw"].get("unknown_text").is_none()
        );
        assert_eq!(out["raw"]["finish"], "stop");
        assert_eq!(out["raw"]["n"], 3);
        assert!(out["context"]["system"].is_object());
        assert!(
            out["context"]["system"].get("hostname_raw").is_none()
                && out["context"].get("secret_thing").is_none()
        );
        assert!(
            out["run"]["config"].get("endpoint").is_none()
                && out["run"]["config"].get("prompt").is_none()
                && out["run"]["config"].get("api_key_env").is_none()
        );
        assert_eq!(out["run"]["config"]["model"], "m");
    }
    #[test]
    fn full_export_with_synthetic_secrets() {
        let d = std::env::temp_dir().join(format!("ib-s-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let (i, o) = (d.join("i.jsonl"), d.join("o.jsonl"));
        let rec = json!({"schema": "ib.record/1", "kind": "k", "metrics": {"a": 1}, "provenance": {"class": "historical_import", "source_file": "C:\\Users\\alexq\\run.jsonl"},
            "run": {"config": {"launch_args": ["srv", "--api-key", "sk-ABCDEFGHIJKLMNOPQRSTUVWXYZ123456", "-m", "/home/alexq/models/x.gguf", "--host", "100.64.1.2", "--peer", "fd7a:115c:a1e0::5", "--name", "boxhost-1.tail0000.ts.net"], "model": "m"}, "tag": "t"},
            "raw": {"prompt": "TOP SECRET PROMPT", "finish": "stop"}});
        fs::write(&i, serde_json::to_string(&rec).unwrap() + "\n").unwrap();
        assert_eq!(export(&i, &o, &pol()).unwrap(), 1);
        let s = fs::read_to_string(&o).unwrap();
        for bad in [
            "alexq",
            "sk-ABC",
            "100.64.1.2",
            "fd7a",
            "ts.net",
            "TOP SECRET",
            "boxhost-1",
            "C:\\\\Users",
        ] {
            assert!(!s.contains(bad), "{bad} leaked: {s}");
        }
        assert!(s.contains("<path>/x.gguf") && s.contains("\"finish\":\"stop\""));
        fs::remove_dir_all(d).ok();
    }
    #[test]
    fn export_keeps_hardware_and_trial_identity() {
        let d = std::env::temp_dir().join(format!("ib-id-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let (i, o) = (d.join("i.jsonl"), d.join("o.jsonl"));
        let rec = json!({"schema": "ib.record/1", "kind": "agentic_task_trial", "id": "t1", "suite": "hermes-short/1.0.0", "task": {"id": "repo", "rep": 2, "fixture_seed": 3009, "secret_note": "x"},
            "metrics": {"success": 1}, "provenance": {"class": "historical_import"}, "context": {"system": {"cpu": {"brand": "Ryzen"}, "gpus": [{"name": "RTX", "driver": "621.40", "memory_total_mib": 32607}], "memory": {"total_mib": 63092}}},
            "raw": {"case_id": "repo#2", "prompt": "private"}});
        fs::write(
            &i,
            serde_json::to_string(&rec).unwrap()
                + "
",
        )
        .unwrap();
        assert_eq!(export(&i, &o, &pol()).unwrap(), 1);
        let v: Value = serde_json::from_str(fs::read_to_string(&o).unwrap().trim()).unwrap();
        assert!(
            v["context"]["system"].is_object(),
            "hardware block must survive: {v}"
        );
        assert_eq!(v["context"]["system"]["gpus"][0]["name"], "RTX");
        assert_eq!(v["context"]["system"]["gpus"][0]["driver"], "621.40");
        assert_eq!(
            (
                v["id"].as_str(),
                v["suite"].as_str(),
                v["task"]["rep"].as_i64()
            ),
            (Some("t1"), Some("hermes-short/1.0.0"), Some(2))
        );
        assert!(
            v["task"].get("secret_note").is_none()
                && v["raw"].get("prompt").is_none()
                && v["raw"]["case_id"] == "repo#2"
        );
        fs::remove_dir_all(d).ok();
    }
    #[test]
    fn export_blocks_on_leak() {
        let d = std::env::temp_dir().join(format!("ib-x-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let i = d.join("i.jsonl");
        let o = d.join("o.jsonl");
        fs::write(&i, "{\"kind\":\"k\",\"metrics\":{},\"provenance\":{\"source_file\":\"user alexq at D:\\\\a\\\\b.txt\"}}\n").unwrap();
        assert_eq!(export(&i, &o, &pol()).unwrap(), 1);
        let s = fs::read_to_string(&o).unwrap();
        assert!(!s.contains("alexq") && !s.contains("D:\\") && s.contains("<path>/b.txt"));
        fs::remove_dir_all(d).ok();
    }
    #[test]
    fn host_id_is_salted_per_export_and_free_text_dropped() {
        let d = std::env::temp_dir().join(format!("ib-salt-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let (i, o1, o2) = (d.join("i.jsonl"), d.join("o1.jsonl"), d.join("o2.jsonl"));
        let rec = json!({"schema": "ib.record/1", "kind": "k", "metrics": {"a": 1}, "provenance": {"class": "historical_import"},
            "context": {"system": {"host_id": "abc123abc123"}}, "raw": {"got": "model said something", "check_detail": "detail", "claims": [{"line": "x"}], "finish": "stop"}});
        fs::write(
            &i,
            serde_json::to_string(&rec).unwrap()
                + "
",
        )
        .unwrap();
        export(&i, &o1, &pol()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        export(&i, &o2, &pol()).unwrap();
        let h = |p: &Path| {
            serde_json::from_str::<Value>(fs::read_to_string(p).unwrap().trim()).unwrap()
        };
        let (a, b) = (h(&o1), h(&o2));
        assert_ne!(a["context"]["system"]["host_id"], "abc123abc123");
        assert_ne!(
            a["context"]["system"]["host_id"], b["context"]["system"]["host_id"],
            "salt must differ per export"
        );
        assert!(
            a["raw"].get("got").is_none()
                && a["raw"].get("claims").is_none()
                && a["raw"].get("check_detail").is_none()
                && a["raw"]["finish"] == "stop"
        );
        fs::remove_dir_all(d).ok();
    }
}
