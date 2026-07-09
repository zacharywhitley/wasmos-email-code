//! Integration tests for the embedded wasmtime CellBackend.
//!
//! These build a tiny component in WAT, ingest it into a temp
//! ArtifactCache, and drive the WasmBackend through its lifecycle to
//! assert observed exit codes / stop reasons.

use std::sync::Arc;

use webmachine_execd::backend::wasm::WasmBackend;
use webmachine_execd::backend::CellBackend;
use webmachine_execd::cache::ArtifactCache;
use webmachine_execd::config::ExecConfig;
use webmachine_types::artifact::ArtifactRef;
use webmachine_types::capability::CapabilityManifest;
use webmachine_types::execution::{
    AdmittedArtifact, CellResourceLimits, ExecutionRequest, RuntimeBackend, StopReason,
};
use webmachine_types::machine::{CapabilityProfile, DiskAttachment, DiskMode, MachineSpec};

const COMPONENT_WAT: &str = r#"
    (component
        (core module $m
            (func (export "run")))
        (core instance $i (instantiate $m))
        (func (export "run")
            (canon lift (core func $i "run"))))
"#;

/// Build (bytes, digest) for a tiny component-model component that
/// exports a no-op `run: func()`.
fn build_component() -> (Vec<u8>, String) {
    let bytes = wat::parse_str(COMPONENT_WAT).expect("parse component WAT");
    let digest = format!("blake3:{}", blake3::hash(&bytes).to_hex());
    (bytes, digest)
}

/// Assemble the minimum ExecutionRequest the WasmBackend actually reads:
/// admitted_artifacts + spec.capability_profile + environment. The rest
/// of the fields are populated with zero/default values.
fn make_request(digest: String, profile: CapabilityProfile) -> ExecutionRequest {
    ExecutionRequest {
        machine_id: "test-machine".into(),
        machine_spec_digest: "blake3:test".into(),
        spec: MachineSpec {
            schema_version: "1.0".into(),
            name: "test".into(),
            machine_id: "test-machine".into(),
            capability_profile: profile,
            kernel_ref: ArtifactRef {
                digest: digest.clone(),
                size: 0,
                media_type: "application/wasm".into(),
                sources: vec![],
            },
            rootfs_ref: None,
            disk_refs: vec![],
            snapshot_refs: vec![],
            tool_refs: vec![],
            restore_policy: None,
            vtpm_binding: None,
            network_attachments: vec![],
            network_policy: None,
            deployment_hints: Default::default(),
            policy_ref: None,
        },
        admitted_artifacts: vec![AdmittedArtifact {
            digest,
            size: 0,
            role: "component".into(),
        }],
        capabilities: CapabilityManifest::default(),
        runtime_backend: RuntimeBackend::Wasmtime,
        resource_limits: CellResourceLimits {
            memory_bytes: 64 * 1024 * 1024,
            cpus: 1.0,
            disk_bytes: 0,
            network_bps: 0,
        },
        environment: vec![],
        restore_from: None,
        caller: None,
        caller_session_id: None,
        signature: String::new(),
        signing_key: String::new(),
    }
}

fn strict_profile() -> CapabilityProfile {
    CapabilityProfile {
        trust_mode: "strict".into(),
        filesystem: false,
        network: false,
        compute: false,
        repository: false,
        memory_bytes: 64 * 1024 * 1024,
        cpus: 1,
    }
}

async fn wait_for_exit(backend: &mut WasmBackend) -> i32 {
    for _ in 0..200 {
        if let Some(code) = backend.poll_exit() {
            return code;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("run task did not finish within 2s");
}

/// Baseline: a no-op component reaches ExitCode(0) through the whole
/// prepare → start → poll_exit path.
#[tokio::test]
async fn embedded_backend_runs_noop_component_to_exit_zero() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = Arc::new(ArtifactCache::new(tmp.path().to_path_buf()));
    let (bytes, digest) = build_component();
    cache.put_verified(&digest, &bytes).expect("cache put");

    let req = make_request(digest, strict_profile());

    let mut backend = WasmBackend::new(ExecConfig::default(), cache).unwrap();
    backend.prepare(&req).await.expect("prepare");
    backend.start().await.expect("start");
    let code = wait_for_exit(&mut backend).await;

    let reason = backend.stop_reason();
    assert_eq!(code, 0, "expected clean exit — stop_reason={:?}", reason);
    assert!(matches!(reason, Some(StopReason::ExitCode(0))));
    assert!(!backend.is_interactive());
}

/// The prepare stage must refuse an admitted set with no component
/// artifact — that's how admission failures surface at the backend
/// boundary.
#[tokio::test]
async fn embedded_backend_rejects_missing_component_artifact() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = Arc::new(ArtifactCache::new(tmp.path().to_path_buf()));

    // Request with an empty admitted_artifacts list.
    let mut req = make_request("blake3:absent".into(), strict_profile());
    req.admitted_artifacts.clear();

    let mut backend = WasmBackend::new(ExecConfig::default(), cache).unwrap();
    let err = backend.prepare(&req).await.expect_err("must reject");
    assert!(err.contains("no component/kernel"), "unexpected: {err}");
}

/// A disk with a mount_point but whose cache entry is a plain FILE
/// (raw disk image, single-file rom) must be rejected clearly. The
/// embedded backend can't mount block devices; admission or a prep step
/// has to extract before invocation.
#[tokio::test]
async fn embedded_backend_rejects_file_form_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = Arc::new(ArtifactCache::new(tmp.path().to_path_buf()));
    let (bytes, digest) = build_component();
    cache.put_verified(&digest, &bytes).expect("cache put");

    // Reuse the component bytes as a "disk image" — it's a file in the
    // cache, that's the shape the test is asserting against.
    let disk_digest = digest.clone();

    let mut req = make_request(digest, strict_profile());
    req.spec.disk_refs.push(DiskAttachment {
        name: "data".into(),
        artifact: ArtifactRef {
            digest: disk_digest,
            size: bytes.len() as u64,
            media_type: "application/octet-stream".into(),
            sources: vec![],
        },
        mode: DiskMode::ReadOnly,
        mount_point: Some("/data".into()),
    });

    let mut backend = WasmBackend::new(ExecConfig::default(), cache).unwrap();
    let err = backend.prepare(&req).await.expect_err("must reject");
    assert!(
        err.contains("file, not a directory"),
        "unexpected: {err}"
    );
}

/// A disk pointing at a real DIRECTORY in the cache preopens cleanly.
/// Uses a scratch dir manually staged into the cache root — bypasses
/// `put_verified` since we can't blake3 a directory.
#[tokio::test]
async fn embedded_backend_accepts_directory_form_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let cache_root = tmp.path().to_path_buf();
    let cache = Arc::new(ArtifactCache::new(cache_root.clone()));
    let (bytes, digest) = build_component();
    cache.put_verified(&digest, &bytes).expect("cache put");

    // Stage a directory-form artifact at the content-addressed path a
    // real directory-materializer would produce. We compute the path
    // via `cache_path` so the layout matches the cache convention.
    let disk_digest = format!("blake3:{}", "d".repeat(64));
    let disk_path = webmachine_types::cache::cache_path(&cache_root, &disk_digest)
        .expect("valid digest");
    std::fs::create_dir_all(&disk_path).expect("mk disk dir");
    std::fs::write(disk_path.join("hello.txt"), b"hi").expect("write inside disk");

    let mut req = make_request(digest, strict_with_fs_profile());
    req.spec.disk_refs.push(DiskAttachment {
        name: "data".into(),
        artifact: ArtifactRef {
            digest: disk_digest,
            size: 0,
            media_type: "application/vnd.webmachine.directory".into(),
            sources: vec![],
        },
        mode: DiskMode::ReadOnly,
        mount_point: Some("/data".into()),
    });

    let mut backend = WasmBackend::new(ExecConfig::default(), cache).unwrap();
    backend.prepare(&req).await.expect("prepare with directory disk");
    // Not launching — the noop component doesn't touch /data. The point
    // is that WasiCtxBuilder::preopened_dir doesn't reject this shape.
}

fn strict_with_fs_profile() -> CapabilityProfile {
    CapabilityProfile {
        trust_mode: "strict".into(),
        filesystem: true,
        network: false,
        compute: false,
        repository: false,
        memory_bytes: 64 * 1024 * 1024,
        cpus: 1,
    }
}

const SPIN_COMPONENT_WAT: &str = r#"
    (component
        (core module $m
            (func (export "run") (loop br 0)))
        (core instance $i (instantiate $m))
        (func (export "run")
            (canon lift (core func $i "run"))))
"#;

/// A spinning guest is interrupted cleanly by `stop()` — proves the
/// epoch bumper is actually incrementing and the store is in
/// yield-and-update mode. Without the bumper this test would hang
/// (or exhaust fuel — either way, not `Interrupt`).
///
/// Requires `multi_thread` — the guest task is CPU-bound between
/// yields, so on a current-thread runtime it would monopolize the
/// scheduler and starve the epoch bumper. Production execd runs
/// multi-threaded so this reflects real behavior.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn embedded_backend_stops_spinning_guest() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = Arc::new(ArtifactCache::new(tmp.path().to_path_buf()));
    let bytes = wat::parse_str(SPIN_COMPONENT_WAT).expect("parse spin WAT");
    let digest = format!("blake3:{}", blake3::hash(&bytes).to_hex());
    cache.put_verified(&digest, &bytes).expect("cache put");

    let req = make_request(digest, strict_profile());
    let mut backend = WasmBackend::new(ExecConfig::default(), cache).unwrap();
    backend.prepare(&req).await.expect("prepare");
    backend.start().await.expect("start");

    // Let it spin for a few epoch ticks, then interrupt.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    backend.stop().await.expect("stop");

    // Wait for the abort to propagate + state to settle.
    for _ in 0..100 {
        if backend.poll_exit().is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        matches!(backend.stop_reason(), Some(StopReason::Interrupt)),
        "expected Interrupt, got {:?}",
        backend.stop_reason()
    );
}

/// write_input must return the exact byte-parity string that cell.rs
/// uses on non-interactive cells — client-side error sniffing depends
/// on it.
#[tokio::test]
async fn embedded_backend_write_input_returns_parity_error() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = Arc::new(ArtifactCache::new(tmp.path().to_path_buf()));
    let backend = WasmBackend::new(ExecConfig::default(), cache).unwrap();
    let err = backend.write_input(b"hi").expect_err("must reject");
    assert_eq!(err, "cell is not interactive (no stdin channel)");
}
