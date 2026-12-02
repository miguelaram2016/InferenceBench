//! Execution of model-generated code (only the `python_exec` grader needs it). FAIL CLOSED:
//!   - `disabled` (default): nothing is executed; the check is reported as skipped with the reason.
//!   - `container`: runs inside a throwaway container with no network, read-only root, read-only code mount, no capabilities, dropped
//!     privileges, memory/pid/cpu limits and a hard timeout. The container runtime and the LOCAL image are verified first (no pulls);
//!     if either is missing the check is skipped, never run unsandboxed.
//!   - `trusted`: runs the host interpreter. It restricts ONLY the environment (cleared, so no credentials leak in), the working
//!     directory (fresh temp dir) and wall time (hard kill). It does NOT restrict filesystem or network access. It needs the explicit
//!     `"i_understand_unrestricted": true` in the config, and should only be used for code you wrote or fully trust.
//!
//! Grading integrity: a pass needs exit code 0 AND a random completion marker printed after the last assert, so code that exits early
//! (`exit(0)`, `os._exit(0)`) cannot pass. A model that deliberately reads the script file to find the marker is NOT prevented by this
//! (the file is readable inside the sandbox); it only stops accidental and naive gaming.
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug, Deserialize, Serialize, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum CodeExec {
    #[default]
    Disabled,
    Container {
        #[serde(default = "image")]
        image: String,
        #[serde(default = "mem")]
        memory_mb: u64,
        #[serde(default = "tmo")]
        timeout_s: u64,
        #[serde(default = "rt")]
        runtime: String,
        /// Optional pin, `sha256:...`, matched against EITHER the local image ID (`docker image inspect --format {{.Id}}`: digest of the image
        /// config, a local identifier) OR any OCI manifest digest in `RepoDigests` (the registry identity; `repo@sha256:...` also accepted).
        /// The two are different things: an ID changes if the image is rebuilt locally, a manifest digest only identifies what the registry
        /// serves. If set and the local image matches neither, the check is skipped (fail closed). `code_exec.json` records which kind matched.
        #[serde(default)]
        image_digest: Option<String>,
    },
    Trusted {
        #[serde(default)]
        i_understand_unrestricted: bool,
        #[serde(default = "tmo")]
        timeout_s: u64,
        #[serde(default)]
        python: Option<String>,
    },
}
fn image() -> String {
    "python:3.12-slim".into()
}
fn mem() -> u64 {
    256
}
fn tmo() -> u64 {
    10
}
fn rt() -> String {
    "docker".into()
}

static POLICY: OnceLock<CodeExec> = OnceLock::new();
pub fn set_policy(p: CodeExec) {
    let _ = POLICY.set(p);
}
pub fn policy() -> CodeExec {
    POLICY.get().cloned().unwrap_or_default()
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Passed,
    Failed(String),
    Skipped(String),
}

/// Extra host-side time (container start-up on a cold Docker Desktop) on top of the in-container limit.
const START_SLACK_S: u64 = 30;

struct Done {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Read a pipe to EOF on its own thread, keeping only the last `cap` bytes (so a chatty child can neither fill the pipe and block
/// nor exhaust memory).
fn drain<R: Read + Send + 'static>(r: Option<R>, cap: usize) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let (mut tail, mut buf) = (Vec::<u8>::new(), [0u8; 8192]);
        if let Some(mut r) = r {
            while let Ok(n) = r.read(&mut buf) {
                if n == 0 {
                    break;
                }
                tail.extend_from_slice(&buf[..n]);
                if tail.len() > cap {
                    tail.drain(..tail.len() - cap);
                }
            }
        }
        String::from_utf8_lossy(&tail).into_owned()
    })
}

/// Kill the child AND everything it started. `Child::kill` only ends the direct child; a generated program that spawned a worker (or a
/// fork bomb) would otherwise outlive the timeout. Windows: `taskkill /T`. Unix: the child leads its own process group (see `spawn_group`),
/// so the whole group gets SIGKILL.
fn kill_tree(child: &mut std::process::Child) {
    let pid = child.id();
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{pid}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
}

/// Make the command lead a new process group on Unix so `kill_tree` can signal the whole tree. No-op elsewhere.
fn own_group(cmd: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd
}

/// Wait with a hard deadline; kills the child on expiry. Err("timeout") on expiry.
fn wait_deadline(mut child: std::process::Child, limit: Duration) -> Result<Done> {
    let (so, se) = (
        drain(child.stdout.take(), 4096),
        drain(child.stderr.take(), 4096),
    );
    let t0 = Instant::now();
    loop {
        if let Some(st) = child.try_wait()? {
            return Ok(Done {
                code: st.code(),
                stdout: so.join().unwrap_or_default(),
                stderr: se.join().unwrap_or_default(),
            });
        }
        if t0.elapsed() > limit {
            kill_tree(&mut child);
            let _ = child.wait();
            bail!("timeout");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn tail300(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    c[c.len().saturating_sub(300)..].iter().collect()
}

/// Random per-run marker. Printed by the harness after the last assert.
fn nonce() -> String {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let h = Sha256::digest(format!(
        "{t}-{}-{}",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    h.iter().take(12).map(|b| format!("{b:02x}")).collect()
}

fn with_marker(code_and_test: &str, marker: &str) -> String {
    format!("{code_and_test}\nprint(\"IB-DONE-{marker}\")\n")
}

fn judge(d: Done, marker: &str, what: &str) -> Outcome {
    match d.code {
        Some(0) if d.stdout.contains(&format!("IB-DONE-{marker}")) => Outcome::Passed,
        Some(0) => Outcome::Failed(
            "exited 0 before the tests completed (no completion marker): not a pass".into(),
        ),
        // docker's own errors (125 daemon/flag error, 126/127 cannot start) are infrastructure, not a model failure
        Some(125..=127) if what == "container" => {
            Outcome::Skipped(format!("container runtime error: {}", tail300(&d.stderr)))
        }
        _ => Outcome::Failed(tail300(&d.stderr)),
    }
}

/// A fresh, unpredictable, exclusively created directory (create_dir fails if it already exists, so a pre-created or symlinked path
/// cannot be reused by another user).
fn scratch_dir() -> Result<PathBuf> {
    for _ in 0..8 {
        let d = std::env::temp_dir().join(format!("ib-exec-{}-{}", std::process::id(), nonce()));
        match std::fs::create_dir(&d) {
            Ok(()) => return Ok(d),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    bail!("cannot create a scratch directory")
}

/// Is the container runtime reachable and the image present locally?
fn container_ready(rt: &str, image: &str) -> std::result::Result<(), String> {
    let ok = |args: &[&str]| {
        Command::new(rt)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    if !ok(&["info"]) {
        return Err(format!(
            "container runtime '{rt}' is not available (daemon not running or not installed)"
        ));
    }
    if !ok(&["image", "inspect", image]) {
        return Err(format!(
            "image '{image}' is not present locally (pulls are disabled)"
        ));
    }
    Ok(())
}

fn epoch_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Remove evaluation containers left behind by a killed client. Only containers older than 10 minutes (label `ib-exec-ts`), or not
/// running at all, are touched: a sweep must never kill a sibling evaluation that is still inside its own time limit.
pub fn sweep_stale(rt: &str) {
    let Ok(o) = Command::new(rt)
        .args([
            "ps",
            "-a",
            "--filter",
            "label=ib-exec=1",
            "--format",
            "{{.ID}} {{.State}} {{.Label \"ib-exec-ts\"}}",
        ])
        .output()
    else {
        return;
    };
    let now = epoch_s();
    for line in String::from_utf8_lossy(&o.stdout).lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        let (Some(id), Some(state)) = (f.first(), f.get(1)) else {
            continue;
        };
        let ts: u64 = f.get(2).and_then(|t| t.parse().ok()).unwrap_or(0);
        if *state != "running" || now.saturating_sub(ts) > 600 {
            let _ = Command::new(rt)
                .args(["rm", "-f", id])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

/// Local image ID: for a Docker image this is the digest of the image CONFIG blob (`docker image inspect --format {{.Id}}`), a local
/// identifier. It is NOT the OCI manifest digest. With Docker's containerd image store the ID can instead be the manifest/index digest,
/// so the pin is matched against both kinds (see `image_refs`).
pub fn image_id(rt: &str, image: &str) -> Option<String> {
    let o = Command::new(rt)
        .args(["image", "inspect", "--format", "{{.Id}}", image])
        .output()
        .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

/// OCI manifest digests the registry knows this image by (`RepoDigests`, the part after `@`). Locally built images have none.
pub fn repo_digests(rt: &str, image: &str) -> Vec<String> {
    let Ok(o) = Command::new(rt)
        .args([
            "image",
            "inspect",
            "--format",
            "{{range .RepoDigests}}{{println .}}{{end}}",
            image,
        ])
        .output()
    else {
        return vec![];
    };
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter_map(|l| l.trim().rsplit_once('@').map(|x| x.1.to_string()))
        .collect()
}

/// Everything a pin may legitimately name: the local image ID and every manifest digest.
pub fn image_refs(rt: &str, image: &str) -> Vec<String> {
    image_id(rt, image)
        .into_iter()
        .chain(repo_digests(rt, image))
        .collect()
}

/// Does `pin` (`sha256:...` or `repo@sha256:...`) name one of the image's identifiers?
pub fn pin_matches(pin: &str, refs: &[String]) -> bool {
    let want = pin.rsplit_once('@').map(|x| x.1).unwrap_or(pin);
    refs.iter().any(|r| r.eq_ignore_ascii_case(want))
}

/// `Some(reason)` when a pin is configured and the local image matches neither its ID nor any manifest digest (or cannot be read).
pub fn pin_mismatch(rt: &str, image: &str, pin: Option<&str>) -> Option<String> {
    let pin = pin?;
    let refs = image_refs(rt, image);
    if refs.is_empty() {
        return Some(format!(
            "cannot read the identifiers of image '{image}' to verify the pin; refusing to run"
        ));
    }
    (!pin_matches(pin, &refs)).then(|| {
        format!(
            "image '{image}' is {}, expected pinned {pin}; refusing to run",
            refs.join(" / ")
        )
    })
}

/// What the run recorded about code execution (written next to the results). The image identifiers make a mutable tag reproducible.
pub fn describe(p: &CodeExec) -> serde_json::Value {
    match p {
        CodeExec::Disabled => serde_json::json!({"mode": "disabled"}),
        CodeExec::Trusted { .. } => {
            serde_json::json!({"mode": "trusted", "isolation": "none (environment cleared, temp cwd, timeout, process-tree kill)"})
        }
        CodeExec::Container {
            image,
            runtime,
            image_digest,
            memory_mb,
            timeout_s,
        } => {
            let (id, digests) = (image_id(runtime, image), repo_digests(runtime, image));
            let refs: Vec<String> = id.iter().cloned().chain(digests.iter().cloned()).collect();
            let kind = image_digest.as_deref().map(|d| {
                let want = d.rsplit_once('@').map(|x| x.1).unwrap_or(d);
                if id.as_deref().is_some_and(|i| i.eq_ignore_ascii_case(want)) {
                    "local image id"
                } else if digests.iter().any(|x| x.eq_ignore_ascii_case(want)) {
                    "OCI manifest digest"
                } else {
                    "matches nothing"
                }
            });
            serde_json::json!({"mode": "container", "image": image, "image_id": id, "repo_digests": digests, "pinned": image_digest,
                "pin_verified": image_digest.as_deref().map(|d| pin_matches(d, &refs)), "pin_kind": kind,
                "memory_mb": memory_mb, "timeout_s": timeout_s, "runtime": runtime})
        }
    }
}

/// Docker argv for one run. Pure apart from the timestamp label, so the restrictions can be unit-tested without a daemon.
pub fn container_args(
    image: &str,
    mem_mb: u64,
    dir: &Path,
    name: &str,
    timeout_s: u64,
) -> Vec<String> {
    let mut a: Vec<String> = [
        "run",
        "--rm",
        "--name",
        name,
        "--pull",
        "never",
        "--entrypoint",
        "",
        "--network",
        "none",
        "--read-only",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        "--label",
        "ib-exec=1",
        "--user",
        "65534:65534",
        "--pids-limit",
        "64",
        "--cpus",
        "1",
        "--ipc",
        "none",
        "--tmpfs",
        "/tmp:rw,noexec,nosuid,size=16m",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    a.extend([
        "--label".into(),
        format!("ib-exec-ts={}", epoch_s()),
        "--memory".into(),
        format!("{mem_mb}m"),
        "--memory-swap".into(),
        format!("{mem_mb}m"),
        "-v".into(),
        format!("{}:/work:ro", dir.display()),
        "-w".into(),
        "/work".into(),
        "-e".into(),
        "PYTHONDONTWRITEBYTECODE=1".into(),
        image.into(),
        "timeout".into(),
        "-s".into(),
        "KILL".into(),
        (timeout_s + 2).to_string(),
        "python".into(),
        "-I".into(),
        "/work/t.py".into(),
    ]);
    a
}

/// `code` + `test` must exit 0 and print the completion marker. The policy decides how (or whether) it runs.
pub fn run_python(code_and_test: &str) -> Outcome {
    run_with(&policy(), code_and_test)
}

pub fn run_with(p: &CodeExec, code_and_test: &str) -> Outcome {
    let marker = nonce();
    let script = with_marker(code_and_test, &marker);
    match p.clone() {
        CodeExec::Disabled => Outcome::Skipped("python_exec disabled: set code_exec.mode to \"container\" (recommended) or \"trusted\" in the config".into()),
        CodeExec::Container { image, memory_mb, timeout_s, runtime, image_digest } => {
            if let Err(e) = container_ready(&runtime, &image) {
                return Outcome::Skipped(format!("no verified sandbox ({e}); refusing to run unsandboxed"));
            }
            if let Some(why) = pin_mismatch(&runtime, &image, image_digest.as_deref()) {
                return Outcome::Skipped(why);
            }
            // run the ID we just verified, not the mutable tag: a retag between check and run cannot substitute another image
            let image = image_id(&runtime, &image).unwrap_or(image);
            sweep_stale(&runtime);
            let Ok(dir) = scratch_dir() else { return Outcome::Skipped("cannot create scratch dir".into()) };
            if std::fs::write(dir.join("t.py"), &script).is_err() {
                return Outcome::Skipped("cannot write scratch file".into());
            }
            let name = format!("ib-exec-{}", dir.file_name().and_then(|n| n.to_str()).unwrap_or("x"));
            let child = Command::new(&runtime)
                .args(container_args(&image, memory_mb, &dir, &name, timeout_s))
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn();
            let out = match child {
                Ok(c) => match wait_deadline(c, Duration::from_secs(timeout_s + START_SLACK_S)) {
                    Ok(d) => judge(d, &marker, "container"),
                    Err(_) => {
                        let _ = Command::new(&runtime).args(["kill", &name]).stdout(Stdio::null()).stderr(Stdio::null()).status();
                        Outcome::Failed(format!("timeout after {}s", timeout_s + START_SLACK_S))
                    }
                },
                Err(e) => Outcome::Skipped(format!("cannot start {runtime}: {e}")),
            };
            let _ = std::fs::remove_dir_all(&dir);
            out
        }
        CodeExec::Trusted { i_understand_unrestricted, timeout_s, python } => {
            if !i_understand_unrestricted {
                return Outcome::Skipped("trusted mode needs \"i_understand_unrestricted\": true (it does NOT restrict filesystem or network)".into());
            }
            let Ok(dir) = scratch_dir() else { return Outcome::Skipped("cannot create scratch dir".into()) };
            let f = dir.join("t.py");
            if std::fs::write(&f, &script).is_err() {
                return Outcome::Skipped("cannot write scratch file".into());
            }
            let exe = python.or_else(|| std::env::var("IB_PYTHON").ok()).unwrap_or_else(|| (if cfg!(windows) { "python" } else { "python3" }).into());
            // env_clear: no credentials or tokens from this process reach the generated code. SYSTEMROOT is required for Python to start on Windows.
            let mut cmd = Command::new(&exe);
            cmd.arg("-I").arg(&f).current_dir(&dir).env_clear().stdout(Stdio::piped()).stderr(Stdio::piped());
            own_group(&mut cmd);
            if let Ok(s) = std::env::var("SYSTEMROOT") {
                cmd.env("SYSTEMROOT", s);
            }
            let out = match cmd.spawn() {
                Ok(c) => match wait_deadline(c, Duration::from_secs(timeout_s)) {
                    Ok(d) => judge(d, &marker, "trusted"),
                    Err(_) => Outcome::Failed(format!("timeout after {timeout_s}s")),
                },
                Err(e) => Outcome::Skipped(format!("python unavailable ({e})")),
            };
            let _ = std::fs::remove_dir_all(&dir);
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_policy_is_disabled_and_runs_nothing() {
        let marker = std::env::temp_dir().join(format!("ib-marker-{}", std::process::id()));
        let code = format!("open(r'{}', 'w').write('ran')", marker.display());
        assert!(matches!(run_python(&code), Outcome::Skipped(_)));
        assert!(!marker.exists());
    }
    #[test]
    fn container_args_carry_every_restriction() {
        let a = container_args("img", 128, Path::new("/tmp/x"), "n", 10).join(" ");
        for need in [
            "--network none",
            "--read-only",
            "--cap-drop ALL",
            "no-new-privileges",
            "--user 65534:65534",
            "--pids-limit 64",
            "--memory 128m",
            "--memory-swap 128m",
            "--pull never",
            "--entrypoint",
            ":/work:ro",
            "--ipc none",
            "--label ib-exec=1",
            "timeout -s KILL 12 python",
        ] {
            assert!(a.contains(need), "missing {need}: {a}");
        }
        assert!(
            !a.contains("--privileged")
                && !a.contains("-v /var/run")
                && !a.contains("--network host")
        );
    }
    #[test]
    fn container_mode_fails_closed_without_runtime() {
        assert!(container_ready("definitely-not-a-container-runtime", "x").is_err());
    }
    #[test]
    fn policy_parses_and_trusted_needs_explicit_ack() {
        let p: CodeExec = serde_json::from_str(r#"{"mode":"trusted"}"#).unwrap();
        match p {
            CodeExec::Trusted {
                i_understand_unrestricted,
                ..
            } => assert!(!i_understand_unrestricted),
            _ => panic!(),
        }
        assert!(matches!(
            serde_json::from_str::<CodeExec>(r#"{"mode":"container"}"#).unwrap(),
            CodeExec::Container { .. }
        ));
    }
    pub(super) fn trusted(t: u64) -> CodeExec {
        CodeExec::Trusted {
            i_understand_unrestricted: true,
            timeout_s: t,
            python: None,
        }
    }
    pub(super) fn have_python() -> bool {
        Command::new(if cfg!(windows) { "python" } else { "python3" })
            .arg("-c")
            .arg("pass")
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[test]
    fn early_exit_cannot_pass_the_tests() {
        if !have_python() {
            return;
        }
        for evil in [
            "raise SystemExit(0)\nassert False",
            "import os\nos._exit(0)\nassert False",
            "exit(0)",
        ] {
            let r = run_with(&trusted(10), evil);
            assert!(
                matches!(r, Outcome::Failed(ref m) if m.contains("marker")),
                "{evil}: {r:?}"
            );
        }
        assert_eq!(
            run_with(&trusted(10), "def f():\n    return 3\nassert f() == 3"),
            Outcome::Passed
        );
        assert!(matches!(
            run_with(&trusted(10), "assert 1 == 2"),
            Outcome::Failed(_)
        ));
    }
    #[test]
    fn chatty_stderr_does_not_deadlock() {
        if !have_python() {
            return;
        }
        let r = run_with(
            &trusted(20),
            "import sys\nsys.stderr.write('x' * 5_000_000)\nassert True",
        );
        assert_eq!(r, Outcome::Passed, "{r:?}");
    }
    #[test]
    fn scratch_dirs_are_unique_and_exclusive() {
        let (a, b) = (scratch_dir().unwrap(), scratch_dir().unwrap());
        assert_ne!(a, b);
        std::fs::remove_dir_all(a).ok();
        std::fs::remove_dir_all(b).ok();
    }
    #[test]
    fn trusted_without_ack_is_skipped() {
        assert!(matches!(
            run_with(
                &CodeExec::Trusted {
                    i_understand_unrestricted: false,
                    timeout_s: 5,
                    python: None
                },
                "pass"
            ),
            Outcome::Skipped(_)
        ));
    }
    #[test]
    fn trusted_enforces_timeout() {
        if !have_python() {
            return;
        }
        let t0 = Instant::now();
        let r = run_with(
            &trusted(1),
            "import time
time.sleep(30)",
        );
        assert!(
            matches!(r, Outcome::Failed(ref m) if m.contains("timeout")),
            "{r:?}"
        );
        assert!(t0.elapsed() < Duration::from_secs(10));
    }
    #[test]
    fn trusted_hides_credentials_from_generated_code() {
        if !have_python() {
            return;
        }
        std::env::set_var("IB_API_KEY", "sk-test-secret");
        std::env::set_var("HERMES_TOKEN", "tok");
        let r = run_with(
            &trusted(10),
            "import os
assert 'IB_API_KEY' not in os.environ and 'HERMES_TOKEN' not in os.environ, dict(os.environ)",
        );
        assert_eq!(r, Outcome::Passed, "{r:?}");
    }
    #[test]
    fn trusted_runs_in_a_fresh_working_dir() {
        if !have_python() {
            return;
        }
        let r = run_with(
            &trusted(10),
            "import os
assert not os.path.exists('Cargo.toml')",
        );
        assert_eq!(r, Outcome::Passed, "{r:?}");
    }
    // Real container tests. They need a running container runtime and the local image, so they are opt-in (IB_CONTAINER_TESTS=1) and
    // never start Docker themselves. Until they have been run on a machine, container isolation is NOT considered validated there.
    fn ctr(t: u64, mem: u64) -> Option<CodeExec> {
        if std::env::var("IB_CONTAINER_TESTS").is_err() {
            return None;
        }
        Some(CodeExec::Container {
            image: std::env::var("IB_CONTAINER_IMAGE").unwrap_or_else(|_| image()),
            memory_mb: mem,
            timeout_s: t,
            runtime: rt(),
            image_digest: None,
        })
    }
    #[test]
    fn container_no_network() {
        if let Some(p) = ctr(10, 256) {
            assert_eq!(
                run_with(
                    &p,
                    "import socket
try:
    socket.create_connection(('1.1.1.1', 53), 3)
    raise SystemExit(1)
except OSError:
    pass"
                ),
                Outcome::Passed
            );
        }
    }
    #[test]
    fn container_no_host_filesystem_or_writes() {
        if let Some(p) = ctr(10, 256) {
            let code = "import os
assert not os.path.exists('/Users') and not os.path.exists('/mnt/c') and not os.path.exists('/host')
try:
    open('/etc/ib_probe','w')
    raise SystemExit(1)
except OSError:
    pass
try:
    open('/work/x','w')
    raise SystemExit(1)
except OSError:
    pass";
            assert_eq!(run_with(&p, code), Outcome::Passed);
        }
    }
    #[test]
    fn container_no_credentials() {
        if let Some(p) = ctr(10, 256) {
            std::env::set_var("IB_API_KEY", "sk-test-secret");
            assert_eq!(
                run_with(
                    &p,
                    "import os
assert not any(k in os.environ for k in ('IB_API_KEY','HERMES_TOKEN','USERPROFILE'))
assert not os.path.exists(os.path.expanduser('~/.ssh'))"
                ),
                Outcome::Passed
            );
        }
    }
    #[test]
    fn container_memory_limit() {
        if let Some(p) = ctr(20, 64) {
            assert!(matches!(
                run_with(
                    &p,
                    "x = bytearray(512 * 1024 * 1024)
x[::4096] = b'a' * len(x[::4096])"
                ),
                Outcome::Failed(_)
            ));
        }
    }
    #[test]
    fn container_timeout_and_cleanup() {
        if let Some(p) = ctr(2, 128) {
            let t0 = Instant::now();
            let r = run_with(
                &p,
                "import time
time.sleep(60)",
            );
            assert!(matches!(r, Outcome::Failed(_)), "{r:?}");
            assert!(t0.elapsed() < Duration::from_secs(15));
            std::thread::sleep(Duration::from_secs(1));
            let o = Command::new(rt())
                .args(["ps", "-aq", "--filter", "label=ib-exec=1"])
                .output()
                .unwrap();
            assert!(
                String::from_utf8_lossy(&o.stdout).trim().is_empty(),
                "container left behind"
            );
        }
    }
    fn test_image() -> String {
        std::env::var("IB_CONTAINER_IMAGE").unwrap_or_else(|_| image())
    }
    fn labelled() -> String {
        let o = Command::new(rt())
            .args(["ps", "-aq", "--filter", "label=ib-exec=1"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }
    #[test]
    fn container_stale_sweeper_removes_labelled_leftovers() {
        if ctr(5, 64).is_none() {
            return;
        }
        let o = Command::new(rt())
            .args([
                "run",
                "-d",
                "--pull",
                "never",
                "--network",
                "none",
                "--label",
                "ib-exec=1",
                "--entrypoint",
                "",
                &test_image(),
                "sleep",
                "300",
            ])
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert!(!labelled().is_empty());
        sweep_stale(&rt());
        assert!(labelled().is_empty(), "sweeper left {}", labelled());
    }
    #[test]
    fn container_dies_when_client_is_killed_abruptly() {
        if ctr(5, 64).is_none() {
            return;
        }
        sweep_stale(&rt());
        let dir = scratch_dir().unwrap();
        std::fs::write(
            dir.join("t.py"),
            "import time
time.sleep(300)",
        )
        .unwrap();
        let args = container_args(&test_image(), 64, &dir, "ib-exec-killtest", 3);
        let mut c = Command::new(rt())
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(2500));
        assert!(!labelled().is_empty(), "container never started");
        c.kill().unwrap();
        let _ = c.wait(); // abrupt client death: no kill hook runs
        let t0 = Instant::now();
        while !labelled().is_empty() && t0.elapsed() < Duration::from_secs(15) {
            std::thread::sleep(Duration::from_millis(500));
        }
        let left = labelled();
        if !left.is_empty() {
            sweep_stale(&rt());
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            left.is_empty(),
            "in-container timer did not remove the container within 15 s (sweeper had to)"
        );
    }
}

#[cfg(test)]
mod pin_tests {
    use super::tests::{have_python, trusted};
    use super::*;
    #[test]
    fn pin_is_enforced_and_fails_closed() {
        // no pin: nothing to check
        assert!(pin_mismatch("any-runtime", "img", None).is_none());
        // a pin with an unreadable image (runtime absent) must refuse, never run
        assert!(pin_mismatch(
            "definitely-not-a-container-runtime",
            "img",
            Some("sha256:abc")
        )
        .is_some());
        let p: CodeExec =
            serde_json::from_str(r#"{"mode":"container","image_digest":"sha256:abc"}"#).unwrap();
        match p {
            CodeExec::Container { image_digest, .. } => {
                assert_eq!(image_digest.as_deref(), Some("sha256:abc"))
            }
            _ => panic!(),
        }
        assert_eq!(describe(&CodeExec::Disabled)["mode"], "disabled");
    }
    #[test]
    fn real_image_pin_roundtrip() {
        if std::env::var("IB_CONTAINER_TESTS").is_err() {
            return;
        }
        let img = std::env::var("IB_CONTAINER_IMAGE").unwrap_or_else(|_| "python:3.12-slim".into());
        let id = image_id("docker", &img).expect("image id");
        assert!(id.starts_with("sha256:"));
        assert!(pin_mismatch("docker", &img, Some(&id)).is_none());
        assert!(pin_mismatch("docker", &img, Some("sha256:0000"))
            .unwrap()
            .contains("expected pinned"));
        let p = CodeExec::Container {
            image: img,
            memory_mb: 128,
            timeout_s: 10,
            runtime: "docker".into(),
            image_digest: Some("sha256:0000".into()),
        };
        assert!(
            matches!(run_with(&p, "pass"), Outcome::Skipped(m) if m.contains("pinned")),
            "wrong pin must skip, not run"
        );
    }
    #[test]
    fn pin_accepts_image_id_or_manifest_digest_but_nothing_else() {
        let refs = vec!["sha256:AAA111".to_string(), "sha256:bbb222".to_string()];
        assert!(
            pin_matches("sha256:aaa111", &refs),
            "image id, case-insensitive"
        );
        assert!(pin_matches("sha256:bbb222", &refs), "manifest digest");
        assert!(
            pin_matches("python@sha256:bbb222", &refs),
            "repo@digest form"
        );
        assert!(!pin_matches("sha256:ccc333", &refs));
        assert!(
            !pin_matches("python:3.12-slim", &refs),
            "a tag is not a pin"
        );
        assert!(!pin_matches("sha256:aaa11", &refs), "prefix is not a match");
    }
    #[test]
    fn trusted_timeout_kills_the_whole_process_tree() {
        if !have_python() {
            return;
        }
        let pidfile =
            std::env::temp_dir().join(format!("ib-gc-{}-{}", std::process::id(), nonce()));
        // The trusted sandbox clears the environment, which leaves `sys.executable` empty on Linux: use a fixed binary there.
        let grandchild = if cfg!(windows) {
            "sys.executable, '-c', 'import time; time.sleep(120)'"
        } else {
            "'/bin/sleep', '120'"
        };
        let code = format!(
            "import subprocess, sys, time\nc = subprocess.Popen([{grandchild}])\nopen(r'{}', 'w').write(str(c.pid))\ntime.sleep(120)",
            pidfile.display()
        );
        let r = run_with(&trusted(6), &code);
        assert!(
            matches!(r, Outcome::Failed(ref m) if m.contains("timeout")),
            "{r:?}"
        );
        let pid: u32 = std::fs::read_to_string(&pidfile)
            .expect("grandchild pid file")
            .trim()
            .parse()
            .unwrap();
        std::fs::remove_file(&pidfile).ok();
        let alive = |pid: u32| -> bool {
            if cfg!(windows) {
                let o = Command::new("tasklist")
                    .args(["/FI", &format!("PID eq {pid}"), "/NH"])
                    .output()
                    .unwrap();
                String::from_utf8_lossy(&o.stdout).contains(&pid.to_string())
            } else if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
                // Linux: a killed orphan can linger as a zombie (state Z) when PID 1 does not reap it (containers, CI);
                // `kill -0` still succeeds on zombies, so read the state field after the last ')'.
                !stat
                    .rsplit(')')
                    .next()
                    .unwrap_or("")
                    .trim_start()
                    .starts_with('Z')
            } else {
                Command::new("kill")
                    .args(["-0", &pid.to_string()])
                    .stderr(Stdio::null())
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false)
            }
        };
        let t0 = Instant::now();
        while alive(pid) && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(200));
        }
        assert!(!alive(pid), "grandchild {pid} survived the timeout kill");
    }
}
