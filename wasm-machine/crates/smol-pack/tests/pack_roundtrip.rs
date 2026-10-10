//! P.3 — smol-pack round-trip test (gated on `smolvm` binary present).
//!
//! Builds a tiny stage directory (1 KiB kernel stub + 1 MiB rootfs) and
//! runs `create` -> `inspect`. Skips cleanly if `smolvm` is not on PATH
//! and `$SMOLVM` isn't overridden, matching the "skip-with-reason, not
//! fail" pattern for optional-tool paths.

use std::path::PathBuf;

use smol_pack::{create, inspect, PackMeta, StageDir};

/// Returns `None` with a reason when `smolvm` isn't resolvable.
fn preflight() -> Option<&'static str> {
    let bin = std::env::var_os("SMOLVM").unwrap_or_else(|| "smolvm".into());
    match std::process::Command::new(&bin).arg("--version").output() {
        Ok(out) if out.status.success() => None,
        _ => Some("smolvm binary not resolvable (set $SMOLVM or add to PATH)"),
    }
}

#[test]
fn pack_roundtrip_create_then_inspect() {
    if let Some(reason) = preflight() {
        eprintln!("SKIP pack_roundtrip_create_then_inspect: {reason}");
        return;
    }

    let stage_dir = tempfile::tempdir().unwrap();
    let kernel = stage_dir.path().join("kernel");
    std::fs::write(&kernel, vec![0u8; 1024]).unwrap();
    let rootfs = stage_dir.path().join("rootfs.img");
    std::fs::write(&rootfs, vec![0u8; 1024 * 1024]).unwrap();

    let stage = StageDir {
        root: stage_dir.path().to_path_buf(),
        kernel: kernel.clone(),
        rootfs: Some(rootfs.clone()),
        disks: Vec::new(),
        spec_digest: "blake3:test".into(),
    };
    let out = stage_dir.path().join("test.smolmachine");

    let meta = PackMeta {
        name: Some("wasmos-roundtrip".into()),
        tag: Some("test".into()),
        arch: None,
        description: Some("smol-pack roundtrip test".into()),
    };

    create(&stage, &out, meta).expect("pack create failed");
    assert!(out.exists(), "pack file was not produced at {out:?}");

    let inspection = inspect(&out).expect("pack inspect failed");
    assert_eq!(inspection.path, out);
    assert!(inspection.size_bytes > 0);
    eprintln!(
        "pack roundtrip OK: size={} bytes, digest={:?}, arch={:?}",
        inspection.size_bytes, inspection.digest, inspection.arch
    );
}

#[test]
fn pack_roundtrip_nonexistent_stage_rejected() {
    // Doesn't need smolvm — exercises the pre-shell-out guard.
    let err = create(
        &StageDir {
            root: PathBuf::from("/nonexistent/stage-dir-really-missing"),
            kernel: PathBuf::from("/nonexistent/stage-dir-really-missing/kernel"),
            rootfs: None,
            disks: Vec::new(),
            spec_digest: "blake3:x".into(),
        },
        &PathBuf::from("/tmp/wont-be-written.smolmachine"),
        PackMeta::default(),
    )
    .unwrap_err();
    assert!(matches!(err, smol_pack::PackError::FileNotFound(_)));
}
