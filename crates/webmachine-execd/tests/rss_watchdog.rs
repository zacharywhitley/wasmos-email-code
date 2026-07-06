//! Phase 3 Stage 3 sign-off checklist item #6 — aggregate-RSS
//! watchdog admission control.
//!
//! Contract under test:
//!
//! * When `execution.aggregate_rss_soft_limit_bytes > 0` and the
//!   execd's own process RSS is above that threshold, `CellManager::prepare`
//!   returns a structured `capacity exceeded` error string (matching
//!   what the watchdog in `cell.rs` produces).
//! * Already-running cells are NOT touched by the watchdog — the
//!   threshold applies at admission time only.  This test starts a
//!   baseline cell A, tightens the soft limit below the current RSS,
//!   then attempts to admit cell B; A must remain `Running`.
//!
//! # Fixture
//!
//! Reuses the `webauthn-hello-broker` wasip2 guest that
//! `tests/isolation.rs` bakes in via `build.rs`.  Embedded backend
//! only — the subprocess backend is out of scope for the CI-fast
//! isolation-policy tests (per the parity file's `#[ignore]` note).

use std::sync::Arc;

use webmachine_execd::cache::ArtifactCache;
use webmachine_execd::cell::CellManager;
use webmachine_execd::config::ExecConfig;
use webmachine_types::capability::{
    CapabilityManifest, CredentialSource, WebauthnGrant, WebauthnMode,
};
use webmachine_types::execution::{
    CellResourceLimits, CellState, ExecutionRequest, RuntimeBackend,
};
use webmachine_types::machine::{CapabilityProfile, MachineSpec};

const HELLO_BROKER_WASM: &[u8] = include_bytes!(env!("WEBAUTHN_HELLO_BROKER_WASM"));

fn hello_broker_capabilities() -> CapabilityManifest {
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

fn test_execution_request(machine_id: &str, caps: CapabilityManifest) -> ExecutionRequest {
    ExecutionRequest {
        machine_id: machine_id.into(),
        machine_spec_digest: "blake3:rss-watchdog".into(),
        spec: MachineSpec {
            schema_version: "1".into(),
            name: "rss-watchdog".into(),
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
        caller_session_id: Some("sess-rss".into()),
        signature: String::new(),
        signing_key: String::new(),
    }
}

fn stage_wasm(tmpdir: &tempfile::TempDir) -> String {
    let path = tmpdir.path().join("hello-broker.wasm");
    std::fs::write(&path, HELLO_BROKER_WASM).expect("write wasm");
    path.to_string_lossy().into_owned()
}

/// Start cell A with the watchdog disabled, then tighten the soft
/// limit to (current process RSS + 100 KiB).  Attempt to admit cell
/// B — must fail with a `capacity` error string.  Poll cell A — must
/// still be `Running` (or, if the guest finished on its own between
/// the two admissions, at least NOT `Failed`; the watchdog does not
/// kill live cells).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rss_watchdog_admission_control_rejects_past_soft_limit() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let component_path = stage_wasm(&tmp);

    // Watchdog OFF for the admission of cell A.  Setting the soft
    // limit to 0 disables the check entirely — the on-limit path is
    // only exercised after we tighten it below.
    let mut cfg = ExecConfig {
        data_dir: tmp.path().to_string_lossy().into_owned(),
        component_path,
        interactive: false,
        ..ExecConfig::default()
    };
    cfg.execution.mode = "embedded".into();
    cfg.execution.aggregate_rss_soft_limit_bytes = 0;

    let cache = Arc::new(ArtifactCache::new(tmp.path().join("cache")));
    let mut mgr = CellManager::new(cfg, cache);

    // Admit cell A while the watchdog is OFF.
    let req_a = test_execution_request("m-rss-a", hello_broker_capabilities());
    let prepared_a = mgr.prepare(&req_a).await.expect("prepare A (watchdog off)");
    mgr.start(&prepared_a.cell_id).await.expect("start A");

    // Cell A is now running.  Read the current process RSS and pin
    // the soft limit at `rss - 100 KiB` — so the next admission MUST
    // trip.  Note the sign: the watchdog condition is
    // `rss > soft_limit`; setting the limit BELOW current RSS is what
    // guarantees a refusal (the phase3-isolation-design task brief's
    // "rss + 100 KiB" example is inverted — the intent is a "very low
    // value" that current RSS already exceeds).  The 100 KiB gap is
    // wide enough to swallow the sysinfo sampling jitter between the
    // `__current_process_rss_bytes` call and the watchdog's own read
    // at `prepare` time.
    let rss = mgr.__current_process_rss_bytes();
    assert!(
        rss > 200 * 1024,
        "sysinfo returned {} bytes for current process RSS — watchdog can't be exercised on this system",
        rss
    );
    let low_limit = rss - 100 * 1024;
    mgr.__set_aggregate_rss_soft_limit_bytes(low_limit);
    eprintln!(
        "rss_watchdog: current_rss={} bytes, soft_limit={} bytes",
        rss, low_limit
    );

    // Admit cell B — must be rejected.
    let req_b = test_execution_request("m-rss-b", hello_broker_capabilities());
    let err = mgr
        .prepare(&req_b)
        .await
        .expect_err("cell B admission must fail — RSS above soft limit");
    assert!(
        err.contains("capacity"),
        "admission-refusal error string should mention `capacity`; got: {}",
        err
    );
    assert!(
        err.contains(&low_limit.to_string()),
        "admission-refusal error should include the soft limit value ({}); got: {}",
        low_limit, err
    );

    // Cell A must NOT have been killed by the watchdog.  We accept
    // any state OTHER than `Failed` — the guest may have already
    // exited (`Stopped`) on its own during the tempfile+prepare
    // above, but the watchdog itself does not touch live cells.  In
    // practice this is `Running` while the wasm is executing, or
    // `Stopped` after the guest's `credential-id=` print completes.
    // Poll_exit to give poll_exit a chance to observe termination
    // and mark the state honestly.
    let _ = mgr.poll_exit(&prepared_a.cell_id);
    let info_a = mgr
        .get(&prepared_a.cell_id)
        .expect("cell A still tracked");
    assert!(
        !matches!(info_a.state, CellState::Failed),
        "watchdog must not have killed cell A; state={:?}",
        info_a.state
    );
}

/// Companion negative test: with the watchdog DISABLED
/// (`aggregate_rss_soft_limit_bytes == 0`), even an execd whose RSS
/// is above the (nonexistent) limit admits new cells without a
/// capacity refusal.  Pins the `0 → disabled` contract from the
/// config docstring.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rss_watchdog_disabled_admits_freely() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let component_path = stage_wasm(&tmp);
    let mut cfg = ExecConfig {
        data_dir: tmp.path().to_string_lossy().into_owned(),
        component_path,
        interactive: false,
        ..ExecConfig::default()
    };
    cfg.execution.mode = "embedded".into();
    cfg.execution.aggregate_rss_soft_limit_bytes = 0;

    let cache = Arc::new(ArtifactCache::new(tmp.path().join("cache")));
    let mut mgr = CellManager::new(cfg, cache);

    let req = test_execution_request("m-rss-disabled", hello_broker_capabilities());
    mgr.prepare(&req)
        .await
        .expect("prepare should succeed when watchdog is disabled");
}
