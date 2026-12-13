//! Read-only tooling for `ib.ledger/1` datasets (see `docs/LEDGER.md`).
//!
//! `validate` checks shape, unique ids, methodology references and privacy; `report`, `filter` and
//! `compare` refuse to run on a file that does not validate. Nothing here writes a ledger: there is
//! no importer or exporter in the public tool.

use crate::sanitize;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

pub const SCHEMA: &str = "ib.ledger/1";
const CLASSES: [&str; 5] = [
    "measured",
    "experimental",
    "invalidated",
    "inherited",
    "external",
];
const OBJECTS: [&str; 6] = [
    "hardware", "engine", "model", "config", "workload", "metrics",
];
/// Sections whose differences define an experiment; metrics are the outcome, not a condition.
const CONDITIONS: [&str; 5] = ["hardware", "engine", "model", "config", "workload"];

pub struct Ledger {
    pub entries: Vec<Value>,
    pub methodologies: Map<String, Value>,
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

/// `methodologies.json` next to the ledger unless given.
fn methodologies_path(file: &Path, given: Option<&Path>) -> PathBuf {
    given
        .map(Path::to_path_buf)
        .unwrap_or_else(|| file.with_file_name("methodologies.json"))
}

fn parse(file: &Path, methodologies: Option<&Path>) -> Result<(Ledger, Vec<String>)> {
    let text = fs::read_to_string(file).with_context(|| format!("read {}", file.display()))?;
    let mut errors = Vec::new();
    let mut entries = Vec::new();
    for (i, l) in text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
    {
        match serde_json::from_str::<Value>(l) {
            Ok(v) if v.is_object() => entries.push(v),
            Ok(_) => errors.push(format!("line {}: not a JSON object", i + 1)),
            Err(e) => errors.push(format!("line {}: invalid JSON: {e}", i + 1)),
        }
    }
    let mp = methodologies_path(file, methodologies);
    let methodologies = match fs::read_to_string(&mp) {
        Ok(t) => match serde_json::from_str::<Value>(&t) {
            Ok(Value::Object(o)) => o,
            _ => {
                errors.push(format!("{}: not a JSON object", mp.display()));
                Map::new()
            }
        },
        Err(e) => {
            errors.push(format!("{}: {e}", mp.display()));
            Map::new()
        }
    };
    Ok((
        Ledger {
            entries,
            methodologies,
        },
        errors,
    ))
}

fn valid_date(d: &str) -> bool {
    let b = d.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
        && matches!(d[5..7].parse::<u8>(), Ok(1..=12))
        && matches!(d[8..10].parse::<u8>(), Ok(1..=31))
}

fn valid_sha(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

fn string_array(v: &Value, k: &str, id: &str, errors: &mut Vec<String>) {
    if let Some(a) = v.get(k) {
        if !a.as_array().is_some_and(|a| a.iter().all(Value::is_string)) {
            errors.push(format!("{id}: {k} must be an array of strings"));
        }
    }
}

/// All findings for a ledger; empty means valid. `deny` are extra private words that must not appear.
pub fn validate(l: &Ledger, deny: &[String]) -> Vec<String> {
    let mut errors = Vec::new();
    let mut seen = BTreeSet::new();
    let mut policy = sanitize::Policy::from_env(&[], true);
    policy.deny = deny.iter().filter(|d| d.len() >= 3).cloned().collect();

    for (k, m) in &l.methodologies {
        match m.get("comparable_with").and_then(Value::as_array) {
            Some(a) => {
                for x in a.iter().filter_map(Value::as_str) {
                    if !l.methodologies.contains_key(x) {
                        errors.push(format!("methodology {k}: comparable_with unknown id {x}"));
                    }
                }
            }
            None => errors.push(format!("methodology {k}: comparable_with must be an array")),
        }
    }
    for (n, v) in l.entries.iter().enumerate() {
        let id = s(v, "ledger_id").unwrap_or_default();
        let tag = if id.is_empty() {
            format!("entry #{}", n + 1)
        } else {
            id.to_string()
        };
        if id.is_empty() {
            errors.push(format!("{tag}: ledger_id missing"));
        } else if !seen.insert(id.to_string()) {
            errors.push(format!("{tag}: duplicate ledger_id"));
        }
        if s(v, "schema") != Some(SCHEMA) {
            errors.push(format!("{tag}: schema must be {SCHEMA}"));
        }
        let class = s(v, "evidence_class").unwrap_or_default();
        if !CLASSES.contains(&class) {
            errors.push(format!(
                "{tag}: evidence_class {class:?} is not one of {CLASSES:?}"
            ));
        }
        if s(v, "class_reason").is_none_or(str::is_empty) {
            errors.push(format!("{tag}: class_reason missing"));
        }
        match s(v, "methodology_id") {
            Some(m) if l.methodologies.contains_key(m) => {}
            Some(m) => errors.push(format!("{tag}: methodology_id {m} is not defined")),
            None => errors.push(format!("{tag}: methodology_id missing")),
        }
        if let Some(d) = v.get("date").filter(|d| !d.is_null()) {
            if !d.as_str().is_some_and(valid_date) {
                errors.push(format!("{tag}: date must be YYYY-MM-DD"));
            }
        }
        for o in OBJECTS {
            if !v.get(o).is_some_and(Value::is_object) {
                errors.push(format!("{tag}: {o} must be an object"));
            }
        }
        if let Some(m) = v.get("metrics").and_then(Value::as_object) {
            if m.get("decode_tps").is_some_and(|x| !x.is_null())
                && !m.contains_key("decode_tps_stat")
            {
                errors.push(format!("{tag}: decode_tps without decode_tps_stat"));
            }
        }
        match v.get("evidence").and_then(Value::as_array) {
            Some(ev) => {
                if ev.is_empty() && matches!(class, "measured" | "experimental") {
                    errors.push(format!("{tag}: {class} entry has no evidence"));
                }
                for e in ev {
                    if s(e, "path").is_none_or(str::is_empty) {
                        errors.push(format!("{tag}: evidence path missing"));
                    }
                    if !s(e, "sha256").is_some_and(valid_sha) {
                        errors.push(format!("{tag}: evidence sha256 must be 64 lowercase hex"));
                    }
                    if e.get("locator").is_some_and(|x| !x.is_string()) {
                        errors.push(format!("{tag}: evidence locator must be a string"));
                    }
                }
            }
            None => errors.push(format!("{tag}: evidence must be an array")),
        }
        string_array(v, "limitations", &tag, &mut errors);
        string_array(v, "profile_ids", &tag, &mut errors);
        if class == "invalidated"
            && !v
                .get("invalidation")
                .is_some_and(|i| s(i, "reason").is_some_and(|r| !r.is_empty()))
        {
            errors.push(format!(
                "{tag}: invalidated entry needs invalidation.reason"
            ));
        }
        for leak in sanitize::leaks(&v.to_string(), &policy) {
            errors.push(format!("{tag}: privacy: {leak}"));
        }
    }
    errors
}

/// Load and validate; any finding is an error so read-only commands never act on bad data.
pub fn open(file: &Path, methodologies: Option<&Path>, deny: &[String]) -> Result<Ledger> {
    let (l, mut errors) = parse(file, methodologies)?;
    if errors.is_empty() {
        errors = validate(&l, deny);
    }
    if !errors.is_empty() {
        let shown = errors
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n  ");
        bail!(
            "{}: {} validation error(s)\n  {shown}{}",
            file.display(),
            errors.len(),
            if errors.len() > 20 { "\n  ..." } else { "" }
        );
    }
    Ok(l)
}

pub fn read_deny_file(f: Option<&Path>) -> Result<Vec<String>> {
    Ok(match f {
        Some(f) => fs::read_to_string(f)
            .with_context(|| format!("read {}", f.display()))?
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect(),
        None => Vec::new(),
    })
}

pub fn run_validate(file: &Path, methodologies: Option<&Path>, deny: &[String]) -> Result<String> {
    let l = open(file, methodologies, deny)?;
    Ok(format!(
        "{}: {} entries, {} methodologies defined: valid",
        file.display(),
        l.entries.len(),
        l.methodologies.len()
    ))
}

fn count_by<'a>(
    entries: &'a [Value],
    key: impl Fn(&'a Value) -> String,
) -> BTreeMap<String, usize> {
    let mut m = BTreeMap::new();
    for e in entries {
        *m.entry(key(e)).or_insert(0) += 1;
    }
    m
}

pub fn report(l: &Ledger) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "{} entries", l.entries.len());
    let sect = |o: &mut String, title: &str, m: BTreeMap<String, usize>| {
        let _ = writeln!(o, "\n{title}");
        for (k, n) in m {
            let _ = writeln!(o, "  {n:>5}  {k}");
        }
    };
    sect(
        &mut o,
        "by evidence_class",
        count_by(&l.entries, |e| s(e, "evidence_class").unwrap_or("?").into()),
    );
    sect(
        &mut o,
        "by model.family",
        count_by(&l.entries, |e| {
            e.pointer("/model/family")
                .and_then(Value::as_str)
                .unwrap_or("(none)")
                .into()
        }),
    );
    sect(
        &mut o,
        "by methodology_id",
        count_by(&l.entries, |e| s(e, "methodology_id").unwrap_or("?").into()),
    );
    let dates: Vec<&str> = l.entries.iter().filter_map(|e| s(e, "date")).collect();
    if let (Some(a), Some(b)) = (dates.iter().min(), dates.iter().max()) {
        let _ = writeln!(o, "\ndates: {a} .. {b}");
    }
    let _ = writeln!(
        o,
        "\nOnly measured/experimental entries carry maintainer-run numbers; compare only within one methodology (see the dataset README)."
    );
    o
}

#[derive(Default)]
pub struct Filter {
    pub class: Option<String>,
    pub methodology: Option<String>,
    pub family: Option<String>,
    pub profile: Option<String>,
    pub ctx: Option<u64>,
}

impl Filter {
    fn matches(&self, e: &Value) -> bool {
        self.class
            .as_deref()
            .is_none_or(|c| s(e, "evidence_class") == Some(c))
            && self
                .methodology
                .as_deref()
                .is_none_or(|m| s(e, "methodology_id") == Some(m))
            && self
                .family
                .as_deref()
                .is_none_or(|f| e.pointer("/model/family").and_then(Value::as_str) == Some(f))
            && self.profile.as_deref().is_none_or(|p| {
                e.get("profile_ids")
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(p)))
            })
            && self.ctx.is_none_or(|c| {
                e.pointer("/config/ctx_allocated").and_then(Value::as_u64) == Some(c)
            })
    }
}

/// Matching entries as JSON lines, in file order.
pub fn filter(l: &Ledger, f: &Filter) -> Vec<String> {
    l.entries
        .iter()
        .filter(|e| f.matches(e))
        .map(Value::to_string)
        .collect()
}

fn flatten(prefix: &str, v: &Value, out: &mut BTreeMap<String, String>) {
    match v {
        Value::Object(o) if !o.is_empty() => {
            for (k, x) in o {
                flatten(&format!("{prefix}.{k}"), x, out);
            }
        }
        _ => {
            out.insert(prefix.to_string(), v.to_string());
        }
    }
}

fn conditions(e: &Value) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    for c in CONDITIONS {
        if let Some(v) = e.get(c) {
            flatten(c, v, &mut m);
        }
    }
    m
}

fn find<'a>(l: &'a Ledger, id: &str) -> Result<&'a Value> {
    l.entries
        .iter()
        .find(|e| s(e, "ledger_id") == Some(id))
        .ok_or_else(|| anyhow!("no entry with ledger_id {id}"))
}

/// Controlled A/B comparison: both entries must differ in exactly the one named condition.
/// `vary` is a dotted path inside hardware/engine/model/config/workload (a prefix covers its children).
pub fn compare(l: &Ledger, a: &str, b: &str, vary: &str) -> Result<String> {
    if a == b {
        bail!("A and B are the same entry");
    }
    let (ea, eb) = (find(l, a)?, find(l, b)?);
    let section = vary.split('.').next().unwrap_or_default();
    if !CONDITIONS.contains(&section) || !vary.contains('.') {
        bail!("--vary must be a dotted path inside one of {CONDITIONS:?}, e.g. config.spec_method");
    }
    let (ca, cb) = (s(ea, "evidence_class"), s(eb, "evidence_class"));
    if ca != cb || !matches!(ca, Some("measured" | "experimental")) {
        bail!("refused: both entries must be measured or both experimental (A: {ca:?}, B: {cb:?}); inherited, external and invalidated entries are never compared");
    }
    let (ma, mb) = (
        s(ea, "methodology_id").unwrap_or_default(),
        s(eb, "methodology_id").unwrap_or_default(),
    );
    let mutual = |x: &str, y: &str| {
        l.methodologies
            .get(x)
            .and_then(|m| m.get("comparable_with"))
            .and_then(Value::as_array)
            .is_some_and(|c| c.iter().any(|z| z.as_str() == Some(y)))
    };
    if ma != mb && !(mutual(ma, mb) && mutual(mb, ma)) {
        bail!("refused: methodologies {ma} and {mb} are not mutually comparable");
    }
    let (fa, fb) = (conditions(ea), conditions(eb));
    let keys: BTreeSet<&String> = fa.keys().chain(fb.keys()).collect();
    let differing: Vec<&String> = keys
        .into_iter()
        .filter(|k| fa.get(*k) != fb.get(*k))
        .collect();
    let own = |k: &str| k == vary || k.starts_with(&format!("{vary}."));
    if !differing.iter().any(|k| own(k)) {
        bail!("refused: {vary} does not differ between A and B");
    }
    let extra: Vec<&&String> = differing.iter().filter(|k| !own(k)).collect();
    if !extra.is_empty() {
        let list = extra
            .iter()
            .map(|k| k.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        bail!("refused: not a controlled comparison; besides {vary}, these also differ: {list}");
    }
    let mut o = String::new();
    let _ = writeln!(o, "A/B on {vary} ({})", ca.unwrap_or_default());
    for k in differing {
        let _ = writeln!(
            o,
            "  {k}: A={} B={}",
            fa.get(k).map_or("(absent)", String::as_str),
            fb.get(k).map_or("(absent)", String::as_str)
        );
    }
    let (ma, mb) = (
        ea.get("metrics").and_then(Value::as_object),
        eb.get("metrics").and_then(Value::as_object),
    );
    if let (Some(ma), Some(mb)) = (ma, mb) {
        for (k, va) in ma {
            if let (Some(x), Some(y)) = (va.as_f64(), mb.get(k).and_then(Value::as_f64)) {
                let ratio = if x != 0.0 {
                    format!("{:.3}x", y / x)
                } else {
                    "n/a".into()
                };
                let _ = writeln!(
                    o,
                    "  metric {k}: A={x} B={y} delta={:+} ratio={ratio}",
                    y - x
                );
            }
        }
    }
    let _ = writeln!(
        o,
        "note: one pair of single-run numbers is an observation, not a significance test; do not report a difference smaller than the methodology's run-to-run noise."
    );
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(id: &str, class: &str, spec: &str, tps: f64) -> Value {
        json!({
            "schema": SCHEMA, "ledger_id": id, "evidence_class": class,
            "class_reason": "unit test", "methodology_id": "m", "date": "2026-12-01",
            "hardware": {"gpu": "g"}, "engine": {"name": "e"}, "model": {"family": "f"},
            "config": {"ctx_allocated": 8192, "spec_method": spec, "kv_type": "int8"},
            "workload": {"n": 1}, "metrics": {"decode_tps": tps, "decode_tps_stat": "median"},
            "evidence": [{"path": "<evidence>/abc", "sha256": "a".repeat(64)}],
            "profile_ids": ["p"]
        })
    }

    fn ledger(entries: Vec<Value>) -> Ledger {
        let mut m = Map::new();
        m.insert("m".into(), json!({"comparable_with": ["m"]}));
        Ledger {
            entries,
            methodologies: m,
        }
    }

    #[test]
    fn valid_ledger_has_no_findings() {
        let l = ledger(vec![entry("a", "measured", "none", 1.0)]);
        assert!(validate(&l, &[]).is_empty());
    }

    #[test]
    fn validate_catches_each_structural_problem() {
        let mut bad = entry("a", "measured", "none", 1.0);
        bad["evidence_class"] = json!("guess");
        bad["date"] = json!("12/01/2026");
        bad["methodology_id"] = json!("nope");
        bad["evidence"] = json!([{"path": "x", "sha256": "ABC"}]);
        bad["metrics"] = json!({"decode_tps": 1.0});
        let dup = entry("a", "measured", "none", 1.0);
        let mut inv = entry("c", "invalidated", "none", 1.0);
        inv.as_object_mut().unwrap().remove("invalidation");
        let e = validate(&ledger(vec![bad, dup, inv]), &[]).join("\n");
        for needle in [
            "evidence_class",
            "date must be",
            "not defined",
            "sha256",
            "decode_tps_stat",
            "duplicate ledger_id",
            "invalidation.reason",
        ] {
            assert!(e.contains(needle), "{needle} missing from:\n{e}");
        }
    }

    #[test]
    fn validate_flags_paths_and_denied_words() {
        let mut e = entry("a", "measured", "none", 1.0);
        e["limitations"] = json!([concat!("see C", ":/private/run.log"), "ask zebra-admin"]);
        let f = validate(&ledger(vec![e]), &["zebra-admin".to_string()]).join("\n");
        assert!(f.contains("absolute path"), "{f}");
        assert!(f.contains("denied word"), "{f}");
    }

    #[test]
    fn filter_matches_class_ctx_and_profile() {
        let l = ledger(vec![
            entry("a", "measured", "none", 1.0),
            entry("b", "experimental", "none", 1.0),
        ]);
        let f = Filter {
            class: Some("experimental".into()),
            ctx: Some(8192),
            profile: Some("p".into()),
            ..Default::default()
        };
        let out = filter(&l, &f);
        assert_eq!(out.len(), 1);
        assert!(out[0].contains("\"b\""));
        let none = Filter {
            ctx: Some(1),
            ..Default::default()
        };
        assert!(filter(&l, &none).is_empty());
    }

    #[test]
    fn compare_accepts_exactly_one_variable() {
        let l = ledger(vec![
            entry("a", "measured", "none", 100.0),
            entry("b", "measured", "dflash2", 150.0),
        ]);
        let out = compare(&l, "a", "b", "config.spec_method").unwrap();
        assert!(out.contains("ratio=1.500x"), "{out}");
    }

    #[test]
    fn compare_refuses_second_variable_class_mismatch_and_non_difference() {
        let a = entry("a", "measured", "none", 100.0);
        let mut b = entry("b", "measured", "dflash2", 150.0);
        b["config"]["kv_type"] = json!("fp8");
        let l = ledger(vec![a.clone(), b]);
        let e = compare(&l, "a", "b", "config.spec_method")
            .unwrap_err()
            .to_string();
        assert!(e.contains("config.kv_type"), "{e}");

        let l = ledger(vec![a.clone(), entry("b", "experimental", "dflash2", 1.0)]);
        assert!(compare(&l, "a", "b", "config.spec_method")
            .unwrap_err()
            .to_string()
            .contains("both"));

        let l = ledger(vec![a.clone(), entry("b", "measured", "none", 1.0)]);
        assert!(compare(&l, "a", "b", "config.spec_method")
            .unwrap_err()
            .to_string()
            .contains("does not differ"));

        let l = ledger(vec![
            entry("a", "inherited", "none", 1.0),
            entry("b", "inherited", "x", 1.0),
        ]);
        assert!(compare(&l, "a", "b", "config.spec_method").is_err());
        assert!(compare(&l, "a", "b", "metrics.decode_tps").is_err());
    }
}
