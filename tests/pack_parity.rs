//! Parity harness for the Rust port of the Basalt-pack tooling.
//!
//! These tests need the real packs (tens of GB) and the Python reference dumps, so they are
//! opt-in: set `IB_PACK_PARITY=1` to run them. They never write to the production packs.
//!
//!   IB_PACK_PARITY=1 cargo test --test pack_parity -- --nocapture --test-threads=1
//!
//! Paths can be overridden with IB_PACK, IB_TENSORS_BASE, IB_TENSORS_EDIT, IB_SCRATCH.
use std::path::PathBuf;

use inferencebench::pack;

use pack::Pack;
use sha2::{Digest, Sha256};

fn env_path(key: &str, default: &str) -> PathBuf {
    PathBuf::from(std::env::var(key).unwrap_or_else(|_| default.to_string()))
}

fn enabled() -> bool {
    std::env::var("IB_PACK_PARITY").is_ok_and(|v| v == "1")
}

fn sha256_hex(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}

/// Prove parity: the Rust and Python reports must agree, and both must be 337/337.
#[test]
fn prove_parity() {
    if !enabled() {
        eprintln!("skipped: set IB_PACK_PARITY=1 to run the pack parity tests");
        return;
    }
    let pack_path = env_path("IB_PACK", "<models>/Inkling-2-Mini-NVFP4-q8.basalt");
    let tensors = env_path("IB_TENSORS_BASE", "<workspace>/study/models/base_t");
    let scratch = env_path("IB_SCRATCH", "<repo>/data/scratch");

    let t0 = std::time::Instant::now();
    let (compared, identical, differing) = pack::prove(&pack_path, &tensors).expect("rust prove");
    let wall = t0.elapsed().as_secs_f64();
    println!(
        "RUST prove: compared {compared} identical {identical} differ {}  wall {wall:.1}s",
        differing.len()
    );
    assert_eq!(
        differing,
        Vec::<String>::new(),
        "rust prove found differences: {differing:?}"
    );
    assert_eq!((compared, identical), (337, 337), "unexpected prove counts");

    // compare against the Python reference dump, if it is there
    let py = scratch.join("prove_python.json");
    if py.exists() {
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&py).unwrap()).unwrap();
        assert_eq!(v["compared"].as_u64().unwrap() as usize, compared);
        assert_eq!(v["identical"].as_u64().unwrap() as usize, identical);
        assert_eq!(v["differ"].as_u64().unwrap() as usize, differing.len());
        println!("prove matches the Python reference dump {}", py.display());
    } else {
        eprintln!(
            "no Python prove dump at {}; ran the Rust side only",
            py.display()
        );
    }
}

/// expected() parity: every tensor's bytes must hash identically to the Python reference.
#[test]
fn expected_parity() {
    if !enabled() {
        eprintln!("skipped: set IB_PACK_PARITY=1 to run the pack parity tests");
        return;
    }
    let pack_path = env_path("IB_PACK", "<models>/Inkling-2-Mini-NVFP4-q8.basalt");
    let tensors = env_path("IB_TENSORS_EDIT", "<workspace>/study/models/study_t");
    let scratch = env_path("IB_SCRATCH", "<repo>/data/scratch");
    let py = scratch.join("expected_study_t.json");

    let p = Pack::open(&pack_path).expect("open pack");
    let exp = pack::expected(&tensors, &p).expect("expected");
    println!("RUST expected: {} tensors", exp.len());
    assert_eq!(exp.len(), 337, "unexpected tensor count");

    if !py.exists() {
        eprintln!("no Python dump at {}; ran the Rust side only", py.display());
        return;
    }
    let pv: serde_json::Value = serde_json::from_slice(&std::fs::read(&py).unwrap()).unwrap();
    let pv = pv.as_object().expect("python dump is an object");
    assert_eq!(pv.len(), exp.len(), "tensor count differs from Python");
    for (name, bytes) in &exp {
        let want = pv
            .get(name)
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| panic!("python dump has no tensor {name}"));
        assert_eq!(
            &sha256_hex(bytes),
            want,
            "tensor {name} differs from the Python reference"
        );
    }
    println!(
        "all {} expected tensors are sha256-identical to the Python reference",
        exp.len()
    );
}

/// Byte-identical reconstruction: rebuild a pack from its spec and compare the full-file
/// sha256 with the recorded one. Writes a temp file into IB_SCRATCH and deletes it again.
#[test]
fn rebuild_byte_identical() {
    if !enabled() {
        eprintln!("skipped: set IB_PACK_PARITY=1 to run the pack parity tests");
        return;
    }
    let scratch = env_path("IB_SCRATCH", "<repo>/data/scratch");
    let spec = scratch.join("rebuild_spec.json");
    if !spec.exists() {
        eprintln!("no rebuild spec at {}; skipped", spec.display());
        return;
    }
    for name in ["Study-2-mini-p3-NVFP4-q8", "Study-2-mini-p4-NVFP4-q8"] {
        let t0 = std::time::Instant::now();
        let ok = pack::rebuild_verify(&spec, name, &scratch, true).expect("rebuild_verify");
        println!(
            "RUST rebuild {name}: wall {:.1}s",
            t0.elapsed().as_secs_f64()
        );
        assert!(ok, "{name} did not reproduce the recorded sha256");
    }
}

/// The section digests of the production pack must all verify (read-only).
#[test]
fn production_pack_digests_ok() {
    if !enabled() {
        eprintln!("skipped: set IB_PACK_PARITY=1 to run the pack parity tests");
        return;
    }
    let pack_path = env_path("IB_PACK", "<models>/Inkling-2-Mini-NVFP4-q8.basalt");
    let p = Pack::open(&pack_path).expect("open pack");
    let mut f = std::fs::File::open(&pack_path).unwrap();
    for (name, sec) in &p.sections {
        let got = pack::section_digest(&mut f, name).expect("section_digest");
        assert_eq!(
            got,
            sec.digest
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            "section {name} digest mismatch"
        );
    }
    println!(
        "all {} section digests of the production pack verify",
        p.sections.len()
    );
}

/// verify(): the patched copy must have exactly the edited tensors changed, holding the
/// expected bytes, with every section digest still matching the header.
#[test]
fn verify_patched_pack() {
    if !enabled() {
        eprintln!("skipped: set IB_PACK_PARITY=1 to run the pack parity tests");
        return;
    }
    let pack_path = env_path("IB_PACK", "<models>/Inkling-2-Mini-NVFP4-q8.basalt");
    let tensors = env_path("IB_TENSORS_EDIT", "<workspace>/study/models/study_t");
    let scratch = env_path("IB_SCRATCH", "<repo>/data/scratch");
    let patched = scratch.join("_verify_verify_test.tmp");
    let _ = std::fs::remove_file(&patched);
    let report = pack::patch_copy(&pack_path, &patched, Some(&tensors), None).expect("patch_copy");
    println!(
        "RUST patch_copy: rewrote {}/{} tensors, gguf digest {}",
        report.tensors_rewritten, report.tensors_total, report.gguf_digest
    );
    assert_eq!(report.tensors_rewritten, 337);
    assert!(
        pack::verify(&pack_path, &patched, &tensors).expect("verify"),
        "verify said no"
    );
    println!("RUST verify: the patched pack verifies against the original and the expected bytes");
    let _ = std::fs::remove_file(&patched);
}

/// The guards must refuse unsafe destinations.
#[test]
fn guards_refuse() {
    let dir = std::env::temp_dir().join(format!("ib-pack-guard-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src.bin");
    std::fs::write(&src, b"xxxxxxxxxx").unwrap();
    assert!(
        pack::guard_dst(&src, &dir.join("new.bin"), false).is_err(),
        "no --write"
    );
    assert!(pack::guard_dst(&src, &src, true).is_err(), "dst is src");
    std::fs::write(dir.join("exists.bin"), b"y").unwrap();
    assert!(
        pack::guard_dst(&src, &dir.join("exists.bin"), true).is_err(),
        "dst exists"
    );
    assert!(
        pack::guard_dst(&src, &dir.join("fresh.bin"), true).is_ok(),
        "fresh dst"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// patch_copy must not touch the source, and must refuse to overwrite an existing dst.
#[test]
fn patch_copy_guards() {
    let dir = std::env::temp_dir().join(format!("ib-pack-copy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src.bin");
    std::fs::write(&src, b"hello world").unwrap();
    let dst = dir.join("dst.bin");
    let before = std::fs::metadata(&src).unwrap().len();
    pack::patch_copy(&src, &dst, None, None).expect("patch_copy");
    assert_eq!(std::fs::read(&dst).unwrap(), b"hello world");
    assert_eq!(std::fs::metadata(&src).unwrap().len(), before);
    assert!(
        pack::patch_copy(&src, &dst, None, None).is_err(),
        "second patch_copy overwrote dst"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The write gate must refuse without an explicit write request, and leave nothing behind.
#[test]
fn patch_copy_guarded_refuses_without_write() {
    let dir = std::env::temp_dir().join(format!("ib-pack-gate-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src.bin");
    std::fs::write(&src, b"hello world").unwrap();
    let dst = dir.join("dst.bin");
    assert!(
        pack::patch_copy_guarded(&src, &dst, None, None, false).is_err(),
        "wrote without --write"
    );
    assert!(!dst.exists(), "refused run still created the destination");
    let _ = std::fs::remove_dir_all(&dir);
}
