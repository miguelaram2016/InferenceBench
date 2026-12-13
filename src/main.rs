use anyhow::{bail, Context, Result};
use clap::Parser;
use config::Config;
use inferencebench::{
    collect, config, fetch, hermes, ingest, ledger, pack, provenance, records, report, sanitize,
    transport, workloads,
};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{sync::Semaphore, task::JoinSet};
use transport::{Case, Ctx, Row};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// async worker threads (0 = auto: 1 for `run`, all cores for `fetch`). CPU cost of the client grows with idle workers; see docs/SELFBENCH.md
    #[arg(long, global = true, default_value_t = 0)]
    workers: usize,
    #[command(subcommand)]
    cmd: Cmd,
}
#[derive(clap::Subcommand)]
enum Cmd {
    /// Run a controlled benchmark against an OpenAI-compatible endpoint (never starts or stops servers)
    Run {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Import a historical JSONL result file into ib.record/1 (never claims it is controlled)
    Import {
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        meta: Option<PathBuf>,
    },
    /// Validate ib.record/1 JSONL files
    Validate { files: Vec<PathBuf> },
    /// Collect benchmark evidence from directories you name into one verifiable zip (excludes credentials/conversations/weights; --dry-run lists first)
    Collect {
        #[arg(long)]
        label: String,
        #[arg(long = "root", required = true)]
        roots: Vec<PathBuf>,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long, default_value_t = 50)]
        max_mb: u64,
        #[arg(long = "exclude")]
        excludes: Vec<String>,
    },
    /// Selective HTTP range download of named tensors from a remote safetensors file (sha256 manifest; --dry-run prints the byte cost)
    Fetch {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        file: String,
        #[arg(long, default_value = "main")]
        revision: String,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        keys_file: Option<PathBuf>,
        #[arg(long)]
        edit_report: Option<PathBuf>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long, default_value_t = 4)]
        jobs: usize,
        #[arg(long)]
        url: Option<String>,
    },
    /// Compact view of run directories (--markdown: one validation-table row per run)
    Report {
        dirs: Vec<PathBuf>,
        #[arg(long)]
        markdown: bool,
    },
    /// Basalt pack tooling (model transformation; separate from benchmarking): prove | verify | patch | rebuild-verify
    #[command(subcommand)]
    Pack(PackCmd),
    /// Hermes agentic-suite results: import native hermes-<tag>.jsonl as trial records, verify aggregates against the original report
    #[command(subcommand)]
    Hermes(HermesCmd),
    /// Read-only `ib.ledger/1` dataset tools: validate | report | filter | compare (experimental, unreleased)
    #[command(subcommand)]
    Ledger(LedgerCmd),
    /// Pre-publication scan: list files (text only) that still contain paths, account/host names, tailnet names, IPs or bearer tokens. Exit 1 if any.
    Scan {
        #[arg(long = "deny")]
        deny: Vec<String>,
        /// file with one private word per line (keep it OUTSIDE the repo)
        #[arg(long)]
        deny_file: Option<PathBuf>,
        /// files whose test fixtures intentionally contain fake paths/tokens: only denied words are enforced there
        #[arg(long)]
        synthetic: Option<PathBuf>,
        #[arg(long)]
        verbose: bool,
        /// release gate: skip NOTHING (data/, target/ ... included) and fail on any non-UTF-8 file as well as unreadable ones
        #[arg(long)]
        strict: bool,
        paths: Vec<PathBuf>,
    },
    /// Build a clean public-release snapshot: copies git-tracked files into a NEW directory (no git history), scans it, deletes it if anything is found
    Snapshot {
        out: PathBuf,
        #[arg(long = "deny-file")]
        deny_file: Option<PathBuf>,
        #[arg(long)]
        synthetic: Option<PathBuf>,
    },
    /// Import every raw-*.jsonl of the sources listed in a JSON file ([{"dir","manifest","suite"}]); existing imports are never overwritten
    ImportBatch { sources: PathBuf, out: PathBuf },
    /// Markdown inventory (counts only) of a directory of imported ib.record/1 files
    Inventory { dir: PathBuf },
    /// Client-vs-server decode-rate ratio by output length from recorded runs (evidence for min_decode_tokens); markdown table
    DecodeBias { dirs: Vec<PathBuf> },
    /// Telemetry on/off A/B against a live endpoint (needs the API key env the config names)
    TelemetryOverhead {
        config: PathBuf,
        out: PathBuf,
        #[arg(long, default_value_t = 3)]
        pairs: usize,
    },
    /// Verify a collector archive (tools/collect/ib_collect.py) and import it as historical, unverified ib.record/1 data
    Ingest {
        #[arg(long)]
        archive: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Write sanitised copies of record files to a new directory; fails (and writes nothing) if a leak scan finds residue
    Export {
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        keep_text: bool,
        #[arg(long = "deny")]
        deny: Vec<String>,
        files: Vec<PathBuf>,
    },
}

#[derive(clap::Subcommand)]
enum LedgerCmd {
    /// Check shape, unique ids, methodology references, evidence hashes and privacy. Exit 1 on any finding.
    Validate {
        file: PathBuf,
        /// default: methodologies.json next to the ledger file
        #[arg(long)]
        methodologies: Option<PathBuf>,
        /// file with one private word per line that must not appear
        #[arg(long)]
        deny_file: Option<PathBuf>,
    },
    /// Counts by evidence class, model family and methodology (validates first).
    Report {
        file: PathBuf,
        #[arg(long)]
        methodologies: Option<PathBuf>,
    },
    /// Print matching entries as JSON lines (validates first).
    Filter {
        file: PathBuf,
        #[arg(long)]
        methodologies: Option<PathBuf>,
        #[arg(long)]
        class: Option<String>,
        #[arg(long)]
        methodology: Option<String>,
        #[arg(long)]
        family: Option<String>,
        #[arg(long)]
        profile: Option<String>,
        /// config.ctx_allocated
        #[arg(long)]
        ctx: Option<u64>,
    },
    /// Controlled A/B comparison: refuses unless exactly the `--vary` condition differs.
    Compare {
        file: PathBuf,
        a: String,
        b: String,
        /// dotted path of the single changed condition, e.g. config.spec_method
        #[arg(long)]
        vary: String,
        #[arg(long)]
        methodologies: Option<PathBuf>,
    },
}

#[derive(clap::Subcommand)]
enum HermesCmd {
    Import {
        input: PathBuf,
        out: PathBuf,
        #[arg(long)]
        meta: Option<PathBuf>,
    },
    Verify {
        summary: PathBuf,
        files: Vec<PathBuf>,
    },
}

#[derive(clap::Subcommand)]
enum PackCmd {
    /// Read-only: do the transformed checkpoint tensors equal the pack's own bytes?
    Prove {
        #[arg(long)]
        pack: PathBuf,
        #[arg(long)]
        tensors: PathBuf,
    },
    /// Read-only: changed tensors == edited set, bytes == expected, every section digest valid
    Verify {
        #[arg(long)]
        orig: PathBuf,
        #[arg(long)]
        patched: PathBuf,
        #[arg(long)]
        tensors: PathBuf,
    },
    /// Writes a NEW file (streamed copy of --src, then patched). Refuses without --write; never overwrites; source size+mtime re-checked.
    Patch {
        #[arg(long)]
        src: PathBuf,
        #[arg(long)]
        dst: PathBuf,
        #[arg(long)]
        tensors: Option<PathBuf>,
        #[arg(long)]
        passes: Option<u32>,
        #[arg(long, default_value = "5,23,41")]
        mid: String,
        #[arg(long)]
        write: bool,
    },
    /// Rebuild a recorded pack into a temp file under --workdir, compare its full sha256 with the spec, delete only that temp
    RebuildVerify {
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        name: String,
        #[arg(long)]
        workdir: PathBuf,
        #[arg(long)]
        write: bool,
    },
}

/// fetch/pack are not release-hardened (see docs/KNOWN-LIMITATIONS.md): off unless explicitly opted in.
fn experimental(what: &str) -> Result<()> {
    if std::env::var("IB_EXPERIMENTAL").as_deref() == Ok("1") {
        return Ok(());
    }
    bail!("`{what}` is EXPERIMENTAL and unsupported in v0.2 (unbounded range reads, same-length files trusted). Set IB_EXPERIMENTAL=1 to use it anyway")
}

fn ledger_cmd(c: LedgerCmd) -> Result<()> {
    match c {
        LedgerCmd::Validate {
            file,
            methodologies,
            deny_file,
        } => {
            let deny = ledger::read_deny_file(deny_file.as_deref())?;
            println!(
                "{}",
                ledger::run_validate(&file, methodologies.as_deref(), &deny)?
            );
        }
        LedgerCmd::Report {
            file,
            methodologies,
        } => {
            print!(
                "{}",
                ledger::report(&ledger::open(&file, methodologies.as_deref(), &[])?)
            );
        }
        LedgerCmd::Filter {
            file,
            methodologies,
            class,
            methodology,
            family,
            profile,
            ctx,
        } => {
            let l = ledger::open(&file, methodologies.as_deref(), &[])?;
            let f = ledger::Filter {
                class,
                methodology,
                family,
                profile,
                ctx,
            };
            for line in ledger::filter(&l, &f) {
                println!("{line}");
            }
        }
        LedgerCmd::Compare {
            file,
            a,
            b,
            vary,
            methodologies,
        } => {
            let l = ledger::open(&file, methodologies.as_deref(), &[])?;
            print!("{}", ledger::compare(&l, &a, &b, &vary)?);
        }
    }
    Ok(())
}

fn pack_cmd(c: PackCmd) -> Result<()> {
    experimental("pack")?;
    match c {
        PackCmd::Prove { pack, tensors } => {
            let (n, same, bad) = pack::prove(&pack, &tensors)?;
            println!(
                "tensors compared {n}  identical to pack {same}  differ {}",
                bad.len()
            );
            if !bad.is_empty() {
                bail!(
                    "pack does not match the transformed tensors: {:?}",
                    &bad[..bad.len().min(5)]
                );
            }
            Ok(())
        }
        PackCmd::Verify {
            orig,
            patched,
            tensors,
        } => {
            if pack::verify(&orig, &patched, &tensors)? {
                println!("verified");
                Ok(())
            } else {
                bail!("verification failed")
            }
        }
        PackCmd::Patch {
            src,
            dst,
            tensors,
            passes,
            mid,
            write,
        } => {
            let m: Vec<u32> = mid
                .split(',')
                .filter_map(|x| x.trim().parse().ok())
                .collect();
            if m.len() != 3 {
                bail!("--mid needs 3 comma-separated layer numbers");
            }
            let r = pack::patch_copy_guarded(
                &src,
                &dst,
                tensors.as_deref(),
                passes.map(|n| (n, [m[0], m[1], m[2]])),
                write,
            )?;
            println!(
                "rewrote {}/{} tensors; gguf digest {}; passes {:?}",
                r.tensors_rewritten, r.tensors_total, r.gguf_digest, r.passes
            );
            Ok(())
        }
        PackCmd::RebuildVerify {
            spec,
            name,
            workdir,
            write,
        } => {
            if pack::rebuild_verify(&spec, &name, &workdir, write)? {
                println!("VERIFY {name}: IDENTICAL");
                Ok(())
            } else {
                bail!("VERIFY {name}: MISMATCH")
            }
        }
    }
}

fn write_json(path: &Path, v: &impl Serialize) -> Result<()> {
    fs::write(path, serde_json::to_string_pretty(v)?)?;
    Ok(())
}
fn write_rows(w: &mut BufWriter<fs::File>, rows: &[Row]) -> Result<()> {
    for r in rows {
        serde_json::to_writer(&mut *w, r)?;
        writeln!(w)?;
    }
    w.flush()?;
    Ok(())
}

fn validate(c: &Config) -> Result<()> {
    let url = reqwest::Url::parse(&c.endpoint)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        bail!("endpoint must be an HTTP(S) base URL without credentials, query or fragment");
    }
    if c.workloads.is_empty() || c.timeout_secs == 0 || c.gpu_sample_ms.is_some_and(|x| x < 100) {
        bail!("invalid workloads, timeout or telemetry interval (minimum 100 ms)");
    }
    let mut names = std::collections::HashSet::new();
    for w in &c.workloads {
        if !names.insert(&w.name) {
            bail!("duplicate workload name {}", w.name);
        }
        workloads::validate(w)?;
    }
    Ok(())
}

async fn run_workload(
    cx: &Arc<Ctx>,
    cfg: &Config,
    w: &workloads::Workload,
    raw: &mut BufWriter<fs::File>,
) -> Result<(Value, u128, u128)> {
    let samp = &cfg.sampling;
    if w.warmup > 0 && w.kind == "chat" {
        let wc: Vec<Case> = workloads::cases(samp, w)?
            .into_iter()
            .cycle()
            .take(w.warmup)
            .map(|mut c| {
                c.cancel_after_ms = None;
                c
            })
            .collect();
        let (rows, _) = workloads::batch(cx, w, wc, "warmup", 1).await;
        write_rows(raw, &rows)?; // warmups are logged but never summarised
    }
    let begin = provenance::epoch_ms();
    let t0 = Instant::now();
    let rows: Vec<Row> = match w.kind.as_str() {
        "chat" | "tasks" => {
            workloads::batch(cx, w, workloads::cases(samp, w)?, "measured", w.concurrency)
                .await
                .0
        }
        "context_scale" => workloads::context_scale(cx, w, samp).await,
        _ => {
            // agent
            let sem = Arc::new(Semaphore::new(w.concurrency));
            let mut js = JoinSet::new();
            for id in 0..w.requests {
                let p = sem.clone().acquire_owned().await?;
                let (cx, w, s) = (cx.clone(), w.clone(), samp.clone());
                js.spawn(async move {
                    let _p = p;
                    workloads::agent_episode(&cx, &w, &s, id).await
                });
            }
            let mut v = Vec::new();
            while let Some(r) = js.join_next().await {
                v.push(r?);
            }
            v.sort_by_key(|r| r.id);
            v
        }
    };
    let wall = t0.elapsed().as_secs_f64();
    let end = provenance::epoch_ms();
    let mut rows = rows;
    workloads::grade_deferred(&mut rows); // after the window: wall/end above exclude grading
    write_rows(raw, &rows)?;
    let mut s = workloads::summarize_groups(&rows, wall);
    if w.cancel_after_ms.is_some() {
        // cancellation is only proven if the server still serves a normal request afterwards
        let mut c = workloads::cases(samp, w)?.remove(0);
        c.cancel_after_ms = None;
        c.max_tokens = c.max_tokens.min(16);
        let f = transport::send(cx, &c, &w.name, "post_cancel_check", 0, 0).await;
        s["post_cancel_followup_ok"] = json!(f.ok);
        if !f.ok {
            s["post_cancel_followup_error"] = json!(f.error);
        }
    }
    if let Some(n) = &cfg.native {
        s["native"] = provenance::native_rows(
            &cx.client,
            &cfg.endpoint,
            &cx.key,
            n,
            begin as f64 / 1000.0,
            s["requests"].as_u64().unwrap_or(0),
        )
        .await;
    }
    s["workload"] = json!(w.name);
    s["kind"] = json!(w.kind);
    s["concurrency"] = json!(if w.kind == "context_scale" {
        1
    } else {
        w.concurrency
    }); // context_scale is strictly sequential
    Ok((s, begin, end))
}

async fn run(config: PathBuf, out: PathBuf) -> Result<()> {
    let bytes = fs::read(&config)?;
    let cfg: Config = serde_json::from_slice(&bytes)?;
    validate(&cfg)?;
    inferencebench::sandbox::set_policy(cfg.code_exec.clone());
    let key = cfg
        .api_key_env
        .as_ref()
        .map(std::env::var)
        .transpose()
        .context("API key environment variable missing")?;
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .build()?;
    let cx = Arc::new(Ctx {
        min_decode_tokens: cfg.min_decode_tokens,
        client: client.clone(),
        endpoint: cfg.endpoint.clone(),
        model: cfg.model.clone(),
        stream_usage: cfg.stream_usage,
        key: key.clone(),
        timeout: Duration::from_secs(cfg.timeout_secs),
    });
    fs::create_dir(&out).context("output directory must be new (parent must exist)")?; // never overwrite
    let cfg_hash = format!("{:x}", Sha256::digest(&bytes));
    let prov = provenance::collect(&cfg, &client, &key).await;
    let mut cfg_json = serde_json::to_value(&cfg)?;
    sanitize::clean(
        &mut cfg_json,
        &sanitize::Policy {
            deny: vec![],
            keep_text: true,
        },
    ); // credentials never reach disk
    write_json(&out.join("provenance.json"), &prov)?;
    write_json(
        &out.join("manifest.json"),
        &json!({"version": env!("CARGO_PKG_VERSION"), "started_epoch_ms": provenance::epoch_ms(), "config_sha256": cfg_hash, "config": cfg_json, "telemetry_scope": "benchmark client host only", "status": "running"}),
    )?;
    let telemetry = cfg
        .gpu_sample_ms
        .map(|i| {
            provenance::Telemetry::start(out.join("telemetry.jsonl"), i, cfg.gpu_indices.clone())
        })
        .transpose()?;
    let mut raw = BufWriter::new(fs::File::create(out.join("requests.jsonl"))?);
    let (mut summary, mut windows) = (Vec::new(), Vec::new());
    let mut run_err = None;
    for w in &cfg.workloads {
        match run_workload(&cx, &cfg, w, &mut raw).await {
            Ok((s, b, e)) => {
                println!("{}: {}", w.name, s);
                windows.push(json!({"workload": w.name, "start_epoch_ms": b, "end_epoch_ms": e}));
                summary.push(s);
            }
            Err(e) => {
                run_err = Some(format!("{e:#}"));
                break;
            }
        }
    }
    if let Some(t) = telemetry {
        if let Err(e) = t.stop() {
            eprintln!("telemetry error: {e:#}");
        }
    }
    let samples: Vec<Value> = fs::read_to_string(out.join("telemetry.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let mut recs = BufWriter::new(fs::File::create(out.join("records.jsonl"))?);
    for (s, win) in summary.iter().zip(&windows) {
        let tel = if cfg.gpu_sample_ms.is_some() {
            provenance::window(
                &samples,
                win["start_epoch_ms"].as_u64().unwrap_or(0) as u128,
                win["end_epoch_ms"].as_u64().unwrap_or(0) as u128,
            )
        } else {
            json!({"unavailable": "telemetry disabled (gpu_sample_ms not set)"})
        };
        records::controlled(
            &mut recs,
            &cfg_json,
            s["workload"].as_str().unwrap_or(""),
            s,
            &cfg_hash,
            &prov,
            &tel,
        );
    }
    recs.flush()?;
    write_json(&out.join("summary.json"), &summary)?;
    write_json(&out.join("windows.json"), &windows)?;
    write_json(
        &out.join("code_exec.json"),
        &inferencebench::sandbox::describe(&inferencebench::sandbox::policy()),
    )?;
    let failed = summary.iter().any(|v| {
        v["failed"].as_u64().unwrap_or(0) > 0 || v["post_cancel_followup_ok"] == json!(false)
    });
    write_json(
        &out.join("status.json"),
        &json!({"finished_epoch_ms": provenance::epoch_ms(), "status": if run_err.is_some() || failed { "failed" } else { "complete" }, "error": run_err}),
    )?;
    if let Some(e) = run_err {
        bail!(e);
    }
    if failed {
        bail!("one or more measured requests failed; inspect requests.jsonl");
    }
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let workers = if cli.workers > 0 {
        cli.workers
    } else if matches!(cli.cmd, Cmd::Fetch { .. }) {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
    } else {
        1
    };
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()?
        .block_on(amain(cli.cmd))
}

async fn amain(cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::Run { config, out } => run(config, out).await,
        Cmd::Import { input, out, meta } => records::import(&input, &out, meta.as_deref()),
        Cmd::Validate { files } => records::validate(&files),
        Cmd::Collect {
            label,
            roots,
            out,
            dry_run,
            max_mb,
            excludes,
        } => collect::run(&label, &roots, out.as_deref(), dry_run, max_mb, &excludes),
        Cmd::Fetch {
            repo,
            file,
            revision,
            out,
            keys_file,
            edit_report,
            dry_run,
            jobs,
            url,
        } => {
            experimental("fetch")?;
            fetch::run(fetch::Opts {
                repo,
                file,
                revision,
                out,
                keys_file,
                edit_report,
                dry_run,
                jobs,
                url,
            })
            .await
        }
        Cmd::Report { dirs, markdown } => report::run(&dirs, markdown),
        Cmd::Scan {
            mut deny,
            deny_file,
            synthetic,
            verbose,
            strict,
            paths,
        } => {
            if let Some(f) = deny_file {
                deny.extend(
                    fs::read_to_string(f)?
                        .lines()
                        .map(|l| l.trim().to_string())
                        .filter(|l| !l.is_empty()),
                );
            }
            let syn: Vec<String> = match synthetic {
                Some(f) => fs::read_to_string(f)?
                    .lines()
                    .map(|l| l.trim().replace('\\', "/"))
                    .filter(|l| !l.is_empty())
                    .collect(),
                None => vec![],
            };
            let p = sanitize::Policy::from_env(&deny, true);
            let (mut bad, mut n) = (0, 0);
            let re = regex::Regex::new(r"Bearer\s+[A-Za-z0-9._~+/=-]{16,}").unwrap();
            let (mut unreadable, mut binary, mut skipped) = (0, 0, 0);
            let mut stack: Vec<(PathBuf, PathBuf)> =
                paths.into_iter().map(|p| (p.clone(), p)).collect();
            while let Some((root, x)) = stack.pop() {
                if x.is_dir() {
                    match fs::read_dir(&x) {
                        Ok(rd) => stack.extend(rd.flatten().map(|e| (root.clone(), e.path()))),
                        Err(e) => {
                            unreadable += 1;
                            println!("UNREADABLE directory {}: {e}", x.display());
                        }
                    }
                    continue;
                }
                if !strict
                    && x.strip_prefix(&root).unwrap_or(&x).components().any(|c| {
                        matches!(
                            c.as_os_str().to_str(),
                            Some(".git" | "target" | "target-dev" | "data" | "_incoming")
                        )
                    })
                {
                    skipped += 1;
                    continue;
                }
                let t = match fs::read(&x) {
                    Ok(b) => match String::from_utf8(b) {
                        Ok(t) => t,
                        Err(_) => {
                            binary += 1;
                            println!("NOT-SCANNED (non-UTF-8) {}", x.display());
                            continue;
                        }
                    },
                    Err(e) => {
                        unreadable += 1;
                        println!("UNREADABLE {}: {e}", x.display());
                        continue;
                    }
                };
                n += 1;
                let mut l = sanitize::leaks(&t, &p);
                let rel = x
                    .strip_prefix(&root)
                    .unwrap_or(&x)
                    .to_string_lossy()
                    .replace('\\', "/");
                let rel = rel.trim_start_matches("./");
                if syn.iter().any(|s| s == rel) {
                    // Fixtures may hold fake paths/IPs/hosts and code that BUILDS an auth header. A denied word is never exempt;
                    // a long literal token is exempt only on a line carrying the marker `ib-fixture` (exact line, never the whole file).
                    let lit = t
                        .lines()
                        .filter(|l| !l.contains("ib-fixture"))
                        .any(|l| re.is_match(l));
                    l.retain(|k| k.starts_with("denied word") || (k == "bearer token" && lit));
                }
                if !l.is_empty() {
                    bad += 1;
                    println!("LEAK {} {:?}", x.display(), l);
                    if verbose {
                        for (i, ln) in t.lines().enumerate() {
                            let k = sanitize::leaks(ln, &p);
                            if !k.is_empty() {
                                println!(
                                    "  {}: {:?} {}",
                                    i + 1,
                                    k,
                                    ln.chars().take(110).collect::<String>()
                                );
                            }
                        }
                    }
                }
            }
            println!(
                "scanned {n} text files, {bad} with findings; {unreadable} unreadable, {binary} non-UTF-8 not scanned, {skipped} skipped in excluded directories{}",
                if strict { " (strict)" } else { "" }
            );
            if bad > 0 {
                bail!("{bad} files contain private identifiers");
            }
            if unreadable > 0 || (strict && binary > 0) {
                bail!("scan incomplete: {unreadable} unreadable, {binary} non-UTF-8 files: refusing to report clean");
            }
            Ok(())
        }
        Cmd::Snapshot {
            out,
            deny_file,
            synthetic,
        } => {
            if out.exists() {
                bail!("snapshot directory must be new: {}", out.display());
            }
            let ls = std::process::Command::new("git")
                .args(["ls-files", "-z"])
                .output()
                .context("git ls-files")?;
            if !ls.status.success() {
                bail!("git ls-files failed");
            }
            let mut n = 0;
            for f in String::from_utf8_lossy(&ls.stdout)
                .split('\0')
                .filter(|s| !s.is_empty())
            {
                let dst = out.join(f);
                if let Some(d) = dst.parent() {
                    fs::create_dir_all(d)?;
                }
                fs::copy(f, &dst)?;
                n += 1;
            }
            let mut args = vec!["scan".to_string(), "--strict".to_string()];
            if let Some(d) = deny_file {
                args.extend(["--deny-file".into(), d.display().to_string()]);
            }
            if let Some(s) = synthetic {
                args.extend(["--synthetic".into(), s.display().to_string()]);
            }
            args.push(out.display().to_string());
            let st = std::process::Command::new(std::env::current_exe()?)
                .args(&args)
                .status()?;
            if !st.success() {
                let _ = fs::remove_dir_all(&out);
                bail!("snapshot removed: scan found private identifiers");
            }
            println!(
                "snapshot of {n} tracked files written to {} (no git history); scan clean",
                out.display()
            );
            Ok(())
        }
        Cmd::ImportBatch { sources, out } => {
            inferencebench::tools::import_batch(&sources, &out).map(|_| ())
        }
        Cmd::DecodeBias { dirs } => {
            print!("{}", inferencebench::tools::decode_bias(&dirs)?);
            Ok(())
        }
        Cmd::Inventory { dir } => {
            print!("{}", inferencebench::tools::inventory(&dir)?);
            Ok(())
        }
        Cmd::TelemetryOverhead { config, out, pairs } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&inferencebench::tools::telemetry_overhead(
                    &config, &out, pairs
                )?)?
            );
            Ok(())
        }
        Cmd::Pack(c) => pack_cmd(c),
        Cmd::Ledger(c) => ledger_cmd(c),
        Cmd::Hermes(HermesCmd::Import { input, out, meta }) => {
            let r = hermes::import(&input, &out, meta.as_deref())?;
            println!("{}: {r}", out.display());
            Ok(())
        }
        Cmd::Hermes(HermesCmd::Verify { summary, files }) => hermes::verify(&summary, &files),
        Cmd::Ingest { archive, out } => ingest::ingest(&archive, &out),
        Cmd::Export {
            out,
            keep_text,
            deny,
            files,
        } => {
            let p = sanitize::Policy::from_env(&deny, keep_text);
            fs::create_dir(&out).context("export directory must be new")?;
            for f in &files {
                let dest = out.join(f.file_name().context("file name")?);
                match sanitize::export(f, &dest, &p) {
                    Ok(n) => println!("{}: {n} records exported", dest.display()),
                    Err(e) => {
                        let _ = fs::remove_dir_all(&out);
                        return Err(e);
                    }
                }
            }
            Ok(())
        }
    }
}
