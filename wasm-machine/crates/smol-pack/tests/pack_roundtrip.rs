//! P.3 — smol-pack create/inspect semantics against real smolvm.
//!
//! Updated 2026-10-10 after live smolvm 1.26.1 execution revealed:
//! `smolvm pack create` has no bare-stage-dir entry point. The only
//! two source modes are `--image <OCI_REF>` and `--from-vm <VM_NAME>`;
//! `--rootfs-dir` is an overlay modifier that still requires
//! `--image`. Documented in the design doc as the verified answer to
//! Q1 (`wasm-machine/docs/design/smol-target.md`).
//!
//! Consequently P.3 ships two tests:
//!
//! 1. `create_without_base_image_returns_oci_image_required` runs in
//!    CI regardless of whether smolvm is installed. It proves
//!    `create()` cleanly surfaces the empirically-verified upstream
//!    gap when the caller hasn't supplied an OCI base image.
//!
//! 2. `pack_roundtrip_with_base_image` is gated on `smolvm` on PATH
//!    AND `SMOL_PACK_BASE_IMAGE` in env (default `alpine:latest`).
//!    It shells out to smolvm's real `pack create --image ... --rootfs-dir`
//!    path, which pulls an image from a registry and builds a VM —
//!    long-running + network-dependent, so skip-with-reason by
//!    default. Run manually with:
//!
//!    ```
//!    SMOL_PACK_BASE_IMAGE=alpine:latest \
//!      cargo test -p smol-pack --test pack_roundtrip \
//!        pack_roundtrip_with_base_image -- --nocapture --ignored
//!    ```

use std::path::PathBuf;

use smol_pack::{create, inspect, PackMeta, StageDir};

fn preflight_smolvm() -> Option<&'static str> {
    let bin = std::env::var_os("SMOLVM").unwrap_or_else(|| "smolvm".into());
    match std::process::Command::new(&bin).arg("--version").output() {
        Ok(out) if out.status.success() => None,
        _ => Some("smolvm binary not resolvable (set $SMOLVM or add to PATH)"),
    }
}

#[test]
fn create_without_base_image_returns_oci_image_required() {
    let stage_dir = tempfile::tempdir().unwrap();
    let kernel = stage_dir.path().join("kernel");
    std::fs::write(&kernel, vec![0u8; 1024]).unwrap();

    let stage = StageDir {
        root: stage_dir.path().to_path_buf(),
        kernel: kernel.clone(),
        rootfs: None,
        disks: Vec::new(),
        spec_digest: "blake3:test".into(),
    };
    let out = stage_dir.path().join("test.smolmachine");

    let err = create(&stage, &out, PackMeta::default()).unwrap_err();
    match err {
        smol_pack::PackError::OciImageRequired { stage_dir: sd } => {
            assert_eq!(sd, stage_dir.path().to_path_buf());
        }
        other => panic!(
            "expected OciImageRequired (empirically verified smolvm 1.26.1 gap); got {other:?}"
        ),
    }
}

#[test]
fn pack_roundtrip_nonexistent_stage_rejected() {
    let err = create(
        &StageDir {
            root: PathBuf::from("/nonexistent/stage-dir-really-missing"),
            kernel: PathBuf::from("/nonexistent/stage-dir-really-missing/kernel"),
            rootfs: None,
            disks: Vec::new(),
            spec_digest: "blake3:x".into(),
        },
        &PathBuf::from("/tmp/wont-be-written.smolmachine"),
        PackMeta {
            base_image: Some("alpine:latest".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, smol_pack::PackError::FileNotFound(_)));
}

/// Live roundtrip against smolvm's real `--image` + `--rootfs-dir`
/// pipeline. Pulls a real OCI image, builds a pack VM, and inspects
/// the result. Long-running + network-dependent — `--ignored` by
/// default; run manually as documented in the module header.
#[test]
#[ignore = "live smolvm pack build: network + heavy; run with --ignored"]
fn pack_roundtrip_with_base_image() {
    if let Some(reason) = preflight_smolvm() {
        eprintln!("SKIP pack_roundtrip_with_base_image: {reason}");
        return;
    }
    let base_image =
        std::env::var("SMOL_PACK_BASE_IMAGE").unwrap_or_else(|_| "alpine:latest".to_string());

    let stage_dir = tempfile::tempdir().unwrap();
    let kernel = stage_dir.path().join("kernel");
    std::fs::write(&kernel, vec![0u8; 1024]).unwrap();
    let rootfs_dir = stage_dir.path().join("rootfs-overlay");
    std::fs::create_dir(&rootfs_dir).unwrap();
    std::fs::write(rootfs_dir.join("marker"), b"wasmos-pack-test").unwrap();

    let stage = StageDir {
        root: rootfs_dir.clone(),
        kernel,
        rootfs: None,
        disks: Vec::new(),
        spec_digest: "blake3:test".into(),
    };
    let out = stage_dir.path().join("test.smolmachine");

    let meta = PackMeta {
        base_image: Some(base_image.clone()),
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
        "pack roundtrip OK: base_image={base_image} size={} bytes, digest={:?}",
        inspection.size_bytes, inspection.digest
    );
}
