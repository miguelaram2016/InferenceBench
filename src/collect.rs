//! `collect`: portable historical-data collector (Rust port of tools/collect/ib_collect.py; the Python version is kept as the reference).
//! Gathers benchmark evidence from directories you name into ONE zip with inventory.json (sha256 per file), excluded.json (with reasons),
//! provenance.json and claims/*.json (verbatim number-bearing lines of prose reports). Nothing is uploaded. `ingest` verifies and imports it.
//! Excluded by design: credentials (by name and by content), conversations, model weights/binaries, VCS/cache dirs, oversized or unrelated files.
use anyhow::{bail, Result};
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const KEEP_EXT: [&str; 7] = ["json", "jsonl", "csv", "md", "txt", "log", "tsv"];
const SKIP_DIRS: [&str; 41] = [
    ".git",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    "env",
    ".cache",
    "sessions",
    "session",
    "chat",
    "chats",
    "conversations",
    "conversation",
    "transcripts",
    "history",
    "histories",
    "memories",
    "memory",
    "inbox",
    "mail",
    "attachments",
    "cookies",
    "profiles",
    "AppData",
    "Library",
    "home",
    "cache",
    "site-packages",
    "dist-info",
    "uv",
    "installs",
    "logs-hermes",
    "plugins",
    "skills",
    "cron",
    "sandboxes",
    "target",
    ".idea",
    ".vscode",
    "tmp",
    "temp",
];
const EVIDENCE_DIRS: [&str; 7] = [
    "results",
    "result",
    "benchmarks",
    "benchmark",
    "bench-results",
    "evals",
    "measurements",
];

pub struct Rules {
    skip_name: Regex,
    evidence_name: Regex,
    secret: Regex,
    conv_a: Regex,
    conv_b: Regex,
    conv_c: Regex,
    num_unit: Regex,
}
impl Rules {
    pub fn new() -> Self {
        Rules {
        skip_name: Regex::new(r"(?i)((^|[\W_])keys?([\W_]|$)|secret|(access|auth|api|bearer|refresh|session|hf|github|gh)[-_]?tokens?|(^|[\W_])token(\.[a-z]+)?$|credential|passw|\.env$|\.pem$|\.key$|id_rsa|id_ed25519|auth.*\.json|cookies?|keychain|\.kdbx|api[-_]?key|inference\.key|\.p12$|\.pfx$)").unwrap(),
        evidence_name: Regex::new(r"(?i)(report|bench|result|manifest|summary|compar|^raw|[-_]raw|metrics|quality|latency|throughput|sweep|baseline|experiment|finding|handoff|mission|evaluation|analysis|speedtest|eval-)").unwrap(),
        secret: Regex::new(r#"(?i)(-----BEGIN [A-Z ]*PRIVATE KEY-----|sk-[A-Za-z0-9_\-]{20,}|Bearer\s+[A-Za-z0-9_\-\.=]{24,}|api[_-]?key["'\s:=]+[A-Za-z0-9_\-]{20,}|ghp_[A-Za-z0-9]{30,}|AKIA[0-9A-Z]{16}|xox[baprs]-[A-Za-z0-9-]{10,}|hf_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,}|glpat-[A-Za-z0-9_\-]{20,}|AIza[0-9A-Za-z_\-]{35}|eyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,})"#).unwrap(),
        conv_a: Regex::new(r#""messages"\s*:\s*\[\s*\{[^}]*"role""#).unwrap(),
        conv_b: Regex::new(r#""role"\s*:\s*"(user|assistant)"[^}]*"content""#).unwrap(),
        conv_c: Regex::new(r"(?im)^\s*(user|human|assistant|system)\s*:").unwrap(),
        num_unit: Regex::new(r"(?i)(\d[\d,]*\.?\d*)\s*(tok/s|tokens/s|tokens per second|ms|GiB|GB|MiB|MB|W|%|s\b|x\b|K tokens|tokens)").unwrap(),
    }
    }
}

impl Default for Rules {
    fn default() -> Self {
        Self::new()
    }
}

/// fnmatch-style `*` and `?` (case-sensitive, like Python's fnmatchcase on this host's names).
pub fn glob(p: &str, s: &str) -> bool {
    fn go(p: &[u8], s: &[u8]) -> bool {
        match (p.first(), s.first()) {
            (None, None) => true,
            (Some(b'*'), _) => go(&p[1..], s) || (!s.is_empty() && go(p, &s[1..])),
            (Some(b'?'), Some(_)) => go(&p[1..], &s[1..]),
            (Some(a), Some(b)) if a == b => go(&p[1..], &s[1..]),
            _ => false,
        }
    }
    go(p.as_bytes(), s.as_bytes())
}

pub fn sha256_file(p: &Path) -> Result<String> {
    let mut f = fs::File::open(p)?;
    let mut h = Sha256::new();
    let mut b = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut b)?;
        if n == 0 {
            break;
        }
        h.update(&b[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}

/// Content exclusions, applied to the discovered file and again to the exact bytes that get archived (a file can change in between).
pub fn content_exclusion(b: &[u8], rules: &Rules) -> Option<String> {
    let txt = String::from_utf8_lossy(b);
    if txt
        .lines()
        .take(2000)
        .any(|l| rules.conv_a.is_match(l) || rules.conv_b.is_match(l))
    {
        Some("conversation-shaped content".into())
    } else if rules.conv_c.find_iter(&txt).take(4).count() >= 4 {
        Some("transcript-shaped content".into())
    } else if rules.secret.is_match(&txt) {
        Some("content looks like a credential".into())
    } else {
        None
    }
}

/// Windows junctions and other reparse points are directories to `file_type()` on some toolchains; never traverse them.
fn is_reparse_point(p: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        fs::symlink_metadata(p)
            .map(|m| m.file_attributes() & 0x400 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        let _ = p;
        false
    }
}

pub struct Found {
    pub root: PathBuf,
    pub path: PathBuf,
    pub rel: String,
}

pub fn discover(
    roots: &[PathBuf],
    max_bytes: u64,
    excludes: &[String],
) -> (Vec<Found>, Vec<Value>) {
    let rules = Rules::new();
    let (mut inc, mut exc) = (Vec::new(), Vec::new());
    for root in roots {
        let root = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
        let root_name = root
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().to_string();
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_dir() && !ft.is_symlink() && !is_reparse_point(&p) {
                    if SKIP_DIRS.contains(&name.as_str()) || name.starts_with('.') {
                        exc.push(json!({"path": p.display().to_string(), "reason": "excluded directory"}));
                    } else {
                        stack.push(p);
                    }
                    continue;
                }
                if ft.is_symlink() || is_reparse_point(&p) {
                    exc.push(json!({"path": p.display().to_string(), "reason": "symlink or junction (never followed)"}));
                    continue;
                }
                if !ft.is_file() {
                    continue;
                }
                let rel = p
                    .strip_prefix(&root)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                let ext = p
                    .extension()
                    .map(|x| x.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                let dirs: BTreeSet<String> = rel
                    .rsplit_once('/')
                    .map(|(d, _)| d.split('/').map(str::to_lowercase).collect())
                    .unwrap_or_default();
                let why: Option<String> = if !KEEP_EXT.contains(&ext.as_str()) {
                    Some("not a data/report extension".into())
                } else if rules.skip_name.is_match(&name) {
                    Some("credential-like file name".into())
                } else if !(rules.evidence_name.is_match(&name)
                    || EVIDENCE_DIRS
                        .iter()
                        .any(|d| dirs.contains(*d) || root_name == *d))
                {
                    Some("name/location does not look like benchmark evidence".into())
                } else if excludes.iter().any(|g| glob(g, &name) || glob(g, &rel)) {
                    Some("matched --exclude".into())
                } else {
                    match fs::metadata(&p) {
                        Err(_) => Some("unreadable".into()),
                        Ok(m) if m.len() > max_bytes => {
                            Some(format!("larger than {} MiB", max_bytes >> 20))
                        }
                        Ok(_) => match fs::read(&p) {
                            Err(_) => Some("unreadable".into()),
                            Ok(b) => content_exclusion(&b, &rules),
                        },
                    }
                };
                match why {
                    Some(r) => exc.push(json!({"path": p.display().to_string(), "reason": r})),
                    None => inc.push(Found {
                        root: root.clone(),
                        path: p,
                        rel,
                    }),
                }
            }
        }
    }
    inc.sort_by(|a, b| a.path.cmp(&b.path));
    (inc, exc)
}

/// Verbatim lines that carry numbers with units. No interpretation.
pub fn claims_for(text: &str, r: &Rules) -> Vec<Value> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.len() >= 2000 {
            continue;
        }
        let nums: Vec<Value> = r
            .num_unit
            .captures_iter(line)
            .filter(|c| {
                let s = c.get(0).unwrap().start();
                !line[..s]
                    .chars()
                    .last()
                    .map(|ch| ch.is_alphanumeric() || ch == '_' || ch == '.')
                    .unwrap_or(false)
            })
            .map(|c| json!({"value": c[1].replace(',', ""), "unit": &c[2]}))
            .collect();
        if !nums.is_empty() {
            out.push(json!({"line": i + 1, "text": line, "numbers": nums}));
        }
    }
    out
}

pub fn run(
    label: &str,
    roots: &[PathBuf],
    out: Option<&Path>,
    dry_run: bool,
    max_mb: u64,
    excludes: &[String],
) -> Result<()> {
    if !dry_run && out.is_none() {
        bail!("--out is required unless --dry-run");
    }
    if let Some(o) = out {
        if o.exists() {
            bail!("--out exists; refusing to overwrite");
        }
    }
    let label = &label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_matches('.')
        .to_string();
    let label = label.as_str();
    let (inc, exc) = discover(roots, max_mb << 20, excludes);
    println!(
        "{} files would be included, {} excluded",
        inc.len(),
        exc.len()
    );
    for f in inc.iter().take(40) {
        println!("  + {}", f.path.display());
    }
    if inc.len() > 40 {
        println!("  ... {} more", inc.len() - 40);
    }
    let mut reasons = std::collections::BTreeMap::<String, usize>::new();
    for e in &exc {
        *reasons
            .entry(e["reason"].as_str().unwrap_or("").to_string())
            .or_default() += 1;
    }
    println!("excluded by reason: {}", json!(reasons));
    if dry_run {
        return Ok(());
    }
    let out = out.unwrap();
    let canon: Vec<PathBuf> = roots
        .iter()
        .map(|r| fs::canonicalize(r).unwrap_or_else(|_| r.clone()))
        .collect();
    let rules = Rules::new();
    let mut z = zip::ZipWriter::new(fs::File::options().write(true).create_new(true).open(out)?);
    let opt = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let (mut inventory, mut claims) = (Vec::new(), Vec::new());
    let mut late: Vec<Value> = Vec::new();
    for f in &inc {
        let ri = canon.iter().position(|r| *r == f.root).unwrap_or(0);
        let arc = format!("files/{label}/r{ri}/{}", f.rel);
        let bytes = fs::read(&f.path)?;
        if bytes.len() as u64 > max_mb << 20 {
            late.push(json!({"rel": format!("r{ri}/{}", f.rel), "reason": "grew past the size limit between scan and archive"}));
            continue;
        }
        if let Some(why) = content_exclusion(&bytes, &rules) {
            late.push(json!({"rel": format!("r{ri}/{}", f.rel), "reason": format!("{why} (found at archive time; file changed after the scan)")}));
            continue;
        }
        z.start_file(&arc, opt)?;
        z.write_all(&bytes)?;
        let ext = f
            .path
            .extension()
            .map(|x| x.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let kind = match ext.as_str() {
            "jsonl" => "jsonl",
            "md" | "txt" | "log" => "prose",
            "json" => "json",
            _ => "table",
        };
        let mtime = fs::metadata(&f.path)?
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        inventory.push(json!({"archive_path": arc, "source_name": f.path.file_name().map(|n| n.to_string_lossy().to_string()), "bytes": bytes.len(), "sha256": format!("{:x}", Sha256::digest(&bytes)), "mtime_epoch_s": mtime, "kind": kind}));
        if ext == "md" || ext == "txt" {
            let c = claims_for(&String::from_utf8_lossy(&bytes), &rules);
            if !c.is_empty() {
                claims.push((arc, c));
            }
        }
    }
    let ncl = claims.len();
    for (arc, c) in claims {
        z.start_file(
            format!(
                "claims/{:.16}.json",
                format!("{:x}", Sha256::digest(arc.as_bytes()))
            ),
            opt,
        )?;
        z.write_all(
            json!({"archive_path": arc, "status": "unverified_claims_verbatim", "claims": c})
                .to_string()
                .as_bytes(),
        )?;
    }
    let mut put = |name: &str, v: Value| -> Result<()> {
        z.start_file(name, opt)?;
        z.write_all(serde_json::to_string_pretty(&v)?.as_bytes())?;
        Ok(())
    };
    put("inventory.json", json!(inventory))?;
    // absolute paths are not stored: entries are relative to their root (r<N>/rel), exactly like the inventory
    let anon: Vec<Value> = exc
        .iter()
        .map(|e| {
            let p = PathBuf::from(e["path"].as_str().unwrap_or(""));
            let rel = canon
                .iter()
                .enumerate()
                .find_map(|(i, r)| {
                    p.strip_prefix(r)
                        .ok()
                        .map(|x| format!("r{i}/{}", x.to_string_lossy().replace('\\', "/")))
                })
                .unwrap_or_else(|| {
                    p.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default()
                });
            json!({"rel": rel, "reason": e["reason"]})
        })
        .chain(late.iter().cloned())
        .collect();
    put("excluded.json", json!(anon))?;
    put(
        "provenance.json",
        json!({"collector": "inferencebench collect (rust)", "version": env!("CARGO_PKG_VERSION"), "label": label,
        "created_epoch_s": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        "os": format!("{} {}", sysinfo::System::name().unwrap_or_default(), sysinfo::System::os_version().unwrap_or_default()), "machine": std::env::consts::ARCH,
        "roots": roots.iter().map(|r| r.file_name().map(|n| n.to_string_lossy().to_string())).collect::<Vec<_>>(), "args": {"max_mb": max_mb, "exclude": excludes},
        "note": "paths inside the archive are relative to each root; absolute paths are not stored in inventory"}),
    )?;
    z.finish()?;
    println!(
        "wrote {}: {} files, {ncl} prose files with verbatim claims, sha256 {}",
        out.display(),
        inventory.len(),
        sha256_file(out)?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn globbing() {
        assert!(glob("raw-*.jsonl", "raw-a.jsonl"));
        assert!(!glob("raw-*.jsonl", "x-raw-a.jsonl"));
        assert!(glob("*/out/?.md", "a/out/b.md"));
    }
    #[test]
    fn claims_keep_verbatim_and_skip_embedded_digits() {
        let r = Rules::new();
        let c = claims_for(
            "Decode 1,234.5 tok/s at 128K tokens.\nversion v2ms no\nplain text",
            &r,
        );
        assert_eq!(c.len(), 1);
        assert_eq!(c[0]["text"], "Decode 1,234.5 tok/s at 128K tokens.");
        assert_eq!(c[0]["numbers"][0]["value"], "1234.5");
    }
    #[test]
    fn name_rules() {
        let r = Rules::new();
        assert!(r.skip_name.is_match("key.txt"));
        assert!(r.skip_name.is_match("my_api_key.json"));
        assert!(!r.skip_name.is_match("monkey-report.md"));
        assert!(r.evidence_name.is_match("raw-p3.jsonl"));
        assert!(!r.evidence_name.is_match("SOUL.md"));
    }
    #[test]
    fn secrets_and_conversations() {
        let r = Rules::new();
        assert!(r
            .secret
            .is_match("x Bearer abcdefghijklmnopqrstuvwxyz012 y")); // ib-fixture: fake token
        assert!(r.secret.is_match("sk-AAAAAAAAAAAAAAAAAAAAAAAA"));
        assert!(!r.secret.is_match("decode 5 tok/s"));
        assert!(r
            .conv_a
            .is_match(r#"{"messages":[{"role":"user","content":"hi"}]}"#));
    }

    #[test]
    fn new_secret_formats_and_transcripts() {
        let r = Rules::new();
        for t in [
            "hf_abcdefghijklmnopqrstuvwxyzABCDEF123456",
            "github_pat_11ABCDEFG0123456789abcdefghijklmnopqrstuvwxyz",
            "AIzaSyA-1234567890abcdefghijklmnopqrstuvw",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijklmnopqrstuvwxyz",
        ] {
            assert!(content_exclusion(t.as_bytes(), &r).is_some(), "{t}");
        }
        let chat = "User: hi\nAssistant: hello\nUser: more\nAssistant: ok\n";
        assert_eq!(
            content_exclusion(chat.as_bytes(), &r).as_deref(),
            Some("transcript-shaped content")
        );
        assert!(content_exclusion(b"Decode 61 tok/s on RTX 5090, ctx 128K", &r).is_none());
    }
    #[test]
    fn evidence_named_with_token_is_kept_but_credentials_are_not() {
        let r = Rules::new();
        for ok in [
            "tokens-per-second-report.md",
            "token-budget-results.json",
            "monkey-report.md",
        ] {
            assert!(!r.skip_name.is_match(ok), "{ok}");
        }
        for bad in [
            "hf_token.txt",
            "access-token.json",
            "token.json",
            "api_key.json",
            "id_rsa",
            "github_token",
        ] {
            assert!(r.skip_name.is_match(bad), "{bad}");
        }
    }
    #[test]
    fn archive_time_recheck_and_no_absolute_paths_and_safe_label() {
        let d = std::env::temp_dir().join(format!("ib-col-{}", std::process::id()));
        let root = d.join("results");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("bench-a.json"), b"{\"decode_tok_s\": 12}").unwrap();
        let out = d.join("o.zip");
        run(
            "../evil/label",
            std::slice::from_ref(&root),
            Some(&out),
            false,
            25,
            &[],
        )
        .unwrap();
        let mut z = zip::ZipArchive::new(fs::File::open(&out).unwrap()).unwrap();
        let names: Vec<String> = (0..z.len())
            .map(|i| z.by_index(i).unwrap().name().to_string())
            .collect();
        assert!(
            names
                .iter()
                .all(|n| !n.contains("..") && !n.starts_with('/')),
            "{names:?}"
        );
        let mut ex = String::new();
        z.by_name("excluded.json")
            .unwrap()
            .read_to_string(&mut ex)
            .unwrap();
        assert!(
            !ex.contains(&d.to_string_lossy().to_string()) && !ex.contains(':'),
            "excluded.json must not carry absolute paths: {ex}"
        );
        fs::remove_dir_all(d).ok();
    }
    #[cfg(unix)]
    #[test]
    fn symlinks_are_not_followed() {
        let d = std::env::temp_dir().join(format!("ib-sym-{}", std::process::id()));
        let (root, outside) = (d.join("results"), d.join("outside"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("bench-secret.json"), b"{\"x\": 1}").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        std::os::unix::fs::symlink(
            outside.join("bench-secret.json"),
            root.join("bench-link.json"),
        )
        .unwrap();
        let (inc, exc) = discover(&[root], 1 << 20, &[]);
        assert!(
            inc.is_empty(),
            "{:?}",
            inc.iter().map(|f| &f.rel).collect::<Vec<_>>()
        );
        assert!(exc
            .iter()
            .any(|e| e["reason"].as_str().unwrap().contains("symlink")));
        fs::remove_dir_all(d).ok();
    }
}
