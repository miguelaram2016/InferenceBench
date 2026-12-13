//! The committed dataset must validate with the public tool, and its card must state the true counts and checksums.
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf, process::Command};

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("datasets/ledger-consolidated-2026-12-06")
}

fn sha(f: &str) -> String {
    Sha256::digest(fs::read(dir().join(f)).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn dataset_validates_and_card_matches() {
    let out = Command::new(env!("CARGO_BIN_EXE_inferencebench"))
        .args(["ledger", "validate"])
        .arg(dir().join("ledger.jsonl"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let card = fs::read_to_string(dir().join("README.md")).unwrap();
    for f in ["ledger.jsonl", "methodologies.json"] {
        assert!(
            card.contains(&sha(f)),
            "README sha256 for {f} is stale: {}",
            sha(f)
        );
    }
    let rows: Vec<serde_json::Value> = fs::read_to_string(dir().join("ledger.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let n = |c: &str| rows.iter().filter(|r| r["evidence_class"] == c).count();
    let line = format!(
        "| Entries | {} (measured {}, experimental {}, invalidated {}, inherited {}, external {}) |",
        rows.len(),
        n("measured"),
        n("experimental"),
        n("invalidated"),
        n("inherited"),
        n("external")
    );
    assert!(
        card.contains(&line),
        "README counts are stale; expected: {line}"
    );
    assert!(dir().join("LICENSE-CC-BY-4.0.txt").exists());
}

#[test]
fn validate_rejects_a_corrupted_copy() {
    let d = std::env::temp_dir().join(format!("ib-ledger-bad-{}", std::process::id()));
    fs::create_dir_all(&d).unwrap();
    fs::copy(
        dir().join("methodologies.json"),
        d.join("methodologies.json"),
    )
    .unwrap();
    let text = fs::read_to_string(dir().join("ledger.jsonl")).unwrap();
    let first = text.lines().next().unwrap().replacen(
        "\"evidence_class\":\"measured\"",
        "\"evidence_class\":\"guess\"",
        1,
    );
    fs::write(d.join("ledger.jsonl"), format!("{first}\n")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_inferencebench"))
        .args(["ledger", "validate"])
        .arg(d.join("ledger.jsonl"))
        .output()
        .unwrap();
    fs::remove_dir_all(&d).ok();
    assert!(!out.status.success());
}
