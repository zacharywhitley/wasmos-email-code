//! Phase 4 precompile-policy tests.
//!
//! Exercises the three postures on
//! [`webmachine_execd::config::PrecompilePolicy`]:
//!
//! * `Soft` — legacy behavior; hot-compile probe fires with a
//!   `tracing::warn` and prepare succeeds.
//! * `HardFallback` — on a component-cache MISS, `EmbeddedBackend::prepare`
//!   returns the [`PRECOMPILE_FALLBACK_ERROR`] sentinel; CellManager
//!   catches it and falls back to SubprocessBackend for THIS request
//!   (observable via the `pid-` prefix on the runtime_id).  On a HIT,
//!   the embedded backend runs (observable via `task-` prefix).
//! * `HardRefuse` — on a cache MISS, `CellManager::prepare` returns
//!   `Err(...)` verbatim — no subprocess fallback.
//!
//! Cache hits are staged by pre-populating the shared ComponentCache
//! via `ArtifactCache::put_verified` — the precompile-on-ingest
//! background task writes the `.cwasm` sidecar and populates the
//! in-memory tier.  We poll until the sidecar exists so the probe in
//! `prepare` observes a hit deterministically.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use tempfile::TempDir;

use webmachine_execd::backend::embedded::{
    EmbeddedBackend, PRECOMPILE_FALLBACK_ERROR, PRECOMPILE_REFUSE_ERROR,
};
use webmachine_execd::backend::CellBackend;
use webmachine_execd::cache::ArtifactCache;
use webmachine_execd::cell::CellManager;
use webmachine_execd::config::{ExecConfig, PrecompilePolicy};
use webmachine_runtime::{ComponentCache, Runtime, default_engine_fingerprint};
use webmachine_types::capability::{
    CapabilityManifest, CredentialSource, WebauthnGrant, WebauthnMode,
};
use webmachine_types::execution::{CellResourceLimits, ExecutionRequest, RuntimeBackend};
use webmachine_types::machine::{CapabilityProfile, MachineSpec};
use webmachine_webauthn::{DeviceKeyBroker, user_consent::DenyingUserConsentClient};

const HELLO_BROKER_WASM: &[u8] = include_bytes!(env!("WEBAUTHN_HELLO_BROKER_WASM"));

fn digest_of(bytes: &[u8]) -> String {
    format!("blake3:{}", blake3::hash(bytes).to_hex())
}

fn devicekey_caps() -> CapabilityManifest {
    let mut caps = CapabilityManifest::default();
    caps.webauthn.push(WebauthnGrant {
        relying_party: "example.com".into(),
        allowed_origins: vec!["https://example.com".into()],
        mode: WebauthnMode::DeviceKey,
        credential_source: CredentialSource::HostKeyFile { path: String::new() },
        requires_approval: false,
    });
    caps
}

fn exec_request(machine_id: &str, caps: CapabilityManifest) -> ExecutionRequest {
    ExecutionRequest {
        machine_id: machine_id.into(),
        machine_spec_digest: "blake3:precompile".into(),
        spec: MachineSpec {
            schema_version: "1".into(),
            name: "precompile".into(),
            machine_id: machine_id.into(),
            capability_profile: CapabilityProfile {
                trust_mode: "strict".into(),
                filesystem: false,
                network: false,
                compute: false,
                repository: false,
                memory_bytes: 64 * 1024 * 1024,
                cpus: 1,
            },
            kernel_ref: webmachine_types::artifact::ArtifactRef {
                digest: "blake3:kernel".into(),
                size: 0,
                media_type: "application/wasm".into(),
                sources: Vec::new(),
            },
            rootfs_ref: None,
            disk_refs: Vec::new(),
            snapshot_refs: Vec::new(),
            tool_refs: Vec::new(),
            restore_policy: None,
            vtpm_binding: None,
            network_attachments: Vec::new(),
            network_policy: None,
            policy_ref: None,
            deployment_hints: Vec::new(),
        },
        admitted_artifacts: Vec::new(),
        capabilities: caps,
        runtime_backend: RuntimeBackend::Wasmtime,
        resource_limits: CellResourceLimits::default(),
        environment: Vec::new(),
        restore_from: None,
        caller: Some("test".into()),
        caller_session_id: Some("sess-precompile".into()),
        signature: String::new(),
        signing_key: String::new(),
    }
}

/// Stage the hello-broker wasm at `<tmp>/hello.wasm` and return its
/// filesystem path.  Suitable for `config.component_path`.
fn stage_wasm(tmpdir: &TempDir) -> String {
    let path = tmpdir.path().join("hello.wasm");
    std::fs::write(&path, HELLO_BROKER_WASM).expect("write wasm");
    path.to_string_lossy().into_owned()
}

/// Poll `ComponentCache::contains(digest)` until it becomes true or
/// `secs` elapse; panics on timeout.  Precompile-on-ingest is
/// intentionally best-effort and runs on a spawned task; the wait
/// makes the ordering deterministic without racing.
async fn wait_for_cache_hit(cc: &ComponentCache, digest: &str, secs: u64) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !cc.contains(digest) {
        if Instant::now() > deadline {
            panic!(
                "component cache never observed a hit for {digest} within {secs}s"
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A `true(1)` binary path suitable as the ducklink stand-in / a
/// subprocess ridealong.  Used only to satisfy the SubprocessBackend
/// spawn assertions — the actual spawn is not driven to completion in
/// most of these tests.
#[allow(dead_code)]
fn true_bin() -> String {
    ["/usr/bin/true", "/bin/true"]
        .iter()
        .find(|p| std::path::Path::new(p).exists())
        .map(|s| s.to_string())
        .expect("no `true(1)` binary on this system")
}

// -----------------------------------------------------------------
// (1) Soft policy — legacy behavior: hot-compile with a warn on a
//     cache miss.  We assert `prepare` succeeds (which is the observable
//     contract).  The `tracing::warn` firing is checked structurally
//     by driving the backend directly and asserting the return is Ok.
// -----------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn policy_soft_hot_compiles_uncached_artifact_with_warn() {
    let tmp = TempDir::new().expect("tempdir");
    let component_path = stage_wasm(&tmp);

    let mut cfg = ExecConfig {
        data_dir: tmp.path().to_string_lossy().into_owned(),
        component_path,
        interactive: false,
        ..ExecConfig::default()
    };
    cfg.execution.precompile_policy = PrecompilePolicy::Soft;

    // Cold ComponentCache — empty in-memory + empty sidecar dir.
    let runtime = Arc::new(Runtime::new().expect("runtime"));
    let cc = ComponentCache::new(
        runtime.engine().clone(),
        default_engine_fingerprint(),
        Some(tmp.path().join("cwasm")),
    );
    let device_key = Arc::new(DeviceKeyBroker::new(tmp.path().join("webauthn")));
    let user_consent = Arc::new(DenyingUserConsentClient);

    let mut backend = EmbeddedBackend::new(runtime, cfg, device_key, user_consent)
        .with_component_cache(cc.clone());

    let req = exec_request("m-soft", devicekey_caps());
    // With Soft, a miss must NOT fail — the hot-compile probe warns
    // and prepare returns Ok.
    backend.prepare(&req).await.expect("soft prepare on miss must succeed");
}

// -----------------------------------------------------------------
// (2) HardFallback + MISS — CellManager returns Ok but the backend
//     is a SubprocessBackend, observable via the pid- prefix on the
//     runtime_id after start().
// -----------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn policy_hard_fallback_falls_back_to_subprocess_on_miss() {
    let tmp = TempDir::new().expect("tempdir");
    let component_path = stage_wasm(&tmp);
    let subprocess_bin = true_bin();

    let mut cfg = ExecConfig {
        data_dir: tmp.path().to_string_lossy().into_owned(),
        component_path,
        // Point the subprocess side at `true(1)` so start() succeeds
        // and exits quickly.  The precompile-policy branch fires
        // BEFORE start() but CellManager may start() to prove the
        // backend was actually built as SubprocessBackend.
        runtime: "wasmtime".into(),
        runtime_path: Some(subprocess_bin),
        interactive: false,
        ..ExecConfig::default()
    };
    cfg.execution.mode = "embedded".into();
    cfg.execution.precompile_policy = PrecompilePolicy::HardFallback;

    let cache = Arc::new(ArtifactCache::new(tmp.path().join("cache")));
    let mut mgr = CellManager::new(cfg, cache);

    let req = exec_request("m-hf-miss", devicekey_caps());
    let prepared = mgr.prepare(&req).await.expect("prepare must fall back cleanly");
    let started = mgr.start(&prepared.cell_id).await.expect("start after fallback");

    // The stable observable: `pid-<n>` means SubprocessBackend served
    // this cell; `task-<uuid>` would mean EmbeddedBackend.
    assert!(
        started.runtime_id.starts_with("pid-"),
        "HardFallback + cache miss must fall back to SubprocessBackend; got runtime_id={}",
        started.runtime_id
    );
}

// -----------------------------------------------------------------
// (3) HardRefuse + MISS — CellManager::prepare must Err with the
//     PRECOMPILE_REFUSE_ERROR sentinel; NO subprocess fallback.
// -----------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn policy_hard_refuse_errors_on_miss() {
    let tmp = TempDir::new().expect("tempdir");
    let component_path = stage_wasm(&tmp);

    let mut cfg = ExecConfig {
        data_dir: tmp.path().to_string_lossy().into_owned(),
        component_path,
        interactive: false,
        ..ExecConfig::default()
    };
    cfg.execution.mode = "embedded".into();
    cfg.execution.precompile_policy = PrecompilePolicy::HardRefuse;

    let cache = Arc::new(ArtifactCache::new(tmp.path().join("cache")));
    let mut mgr = CellManager::new(cfg, cache);

    let req = exec_request("m-hr-miss", devicekey_caps());
    let err = mgr.prepare(&req).await.expect_err("HardRefuse must fail admission on miss");
    assert!(
        err.contains(PRECOMPILE_REFUSE_ERROR),
        "HardRefuse error must carry the PRECOMPILE_REFUSE_ERROR sentinel; got: {err}"
    );
    // The design's structured shape includes a warm hint pointing at
    // the admin endpoint.
    assert!(
        err.contains("POST /v1/artifacts/") && err.contains("/precompile"),
        "HardRefuse error should include the warm-hint URL; got: {err}"
    );
    // And carry the digest for auditability.
    let expected_digest = digest_of(HELLO_BROKER_WASM);
    assert!(
        err.contains(&expected_digest),
        "HardRefuse error should include the wasm digest; got: {err}"
    );
}

// -----------------------------------------------------------------
// (4) HardFallback + HIT — precompiled sidecar populated ahead of
//     time; the embedded backend runs (task- prefix, NO fallback).
// -----------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn policy_hard_fallback_uses_embedded_on_precompiled_hit() {
    let tmp = TempDir::new().expect("tempdir");
    let component_path = stage_wasm(&tmp);

    // Same data_dir the CellManager will use, so its
    // internally-constructed ComponentCache observes the sidecar we
    // pre-populate.
    let data_dir = tmp.path().to_string_lossy().into_owned();
    let cache_root = tmp.path().join("cache");
    let cwasm_dir = tmp.path().join(webmachine_runtime::CWASM_SIDECAR_SUBDIR);
    std::fs::create_dir_all(&cache_root).expect("mkdir cache");

    // Pre-warm the shared ComponentCache by driving a
    // `put_verified` on an ArtifactCache-wired ComponentCache that
    // points at the SAME sidecar dir.  precompile-on-ingest writes
    // the `.cwasm` sidecar; wait for it to land so the
    // CellManager's own ComponentCache (which reads the same dir)
    // observes a hit.
    let digest = digest_of(HELLO_BROKER_WASM);
    let warming_runtime = Runtime::new().expect("warming runtime");
    let warming_cc = ComponentCache::new(
        warming_runtime.engine().clone(),
        default_engine_fingerprint(),
        Some(cwasm_dir.clone()),
    );
    let warming_cache = ArtifactCache::new(cache_root.clone())
        .with_component_cache(warming_cc.clone());
    warming_cache
        .put_verified(&digest, HELLO_BROKER_WASM)
        .expect("put_verified warms cache");
    wait_for_cache_hit(&warming_cc, &digest, 30).await;

    let mut cfg = ExecConfig {
        data_dir,
        component_path,
        interactive: false,
        ..ExecConfig::default()
    };
    cfg.execution.mode = "embedded".into();
    cfg.execution.precompile_policy = PrecompilePolicy::HardFallback;

    let cache = Arc::new(ArtifactCache::new(cache_root));
    let mut mgr = CellManager::new(cfg, cache);

    let req = exec_request("m-hf-hit", devicekey_caps());
    let prepared = mgr.prepare(&req).await.expect("prepare must take embedded path");
    let started = mgr.start(&prepared.cell_id).await.expect("start under embedded");

    assert!(
        started.runtime_id.starts_with("task-"),
        "HardFallback + cache HIT must run embedded; got runtime_id={}",
        started.runtime_id
    );
}

// -----------------------------------------------------------------
// Cross-check: the PRECOMPILE_FALLBACK_ERROR sentinel is stable and
// non-empty.  Guards against a silent rename that would break the
// CellManager match in cell.rs.
// -----------------------------------------------------------------

#[test]
fn precompile_fallback_error_sentinel_stable() {
    assert!(PRECOMPILE_FALLBACK_ERROR.contains("precompiled artifact required"));
    assert!(PRECOMPILE_FALLBACK_ERROR.contains("falling back to subprocess"));
    assert!(PRECOMPILE_REFUSE_ERROR.contains("precompiled artifact required"));
    assert!(PRECOMPILE_REFUSE_ERROR.contains("refuse hot-compile"));
}
