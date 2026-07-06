//! Phase 3 Stage 2 pty tests for `EmbeddedBackend`.
//!
//! The phase3-pty-migration design's `test_strategy` names five
//! interactive-focused tests.  Phase 3 embedded is **batch-only**
//! (user-decision + design section "interactive_vs_batch"), so the
//! four interactive tests are `#[ignore]`d here — they are the
//! sibling agent's Phase 4 work.  What we DO ship in Stage 2:
//!
//! * `embedded_batch_streams_stdout_into_output` — the one test the
//!   pty design lists that doesn't require a pty allocation.  Runs
//!   by default against the hello-broker guest bundled via `build.rs`.
//!
//! * Four `#[ignore]`d interactive tests — documented placeholders
//!   the pty agent (Phase 4) will unignore when
//!   `EmbeddedBackend::start()` grows an interactive branch (pty
//!   allocation + `PtyStdin`/`PtyStdout`/`PtyStderr` wire-up).  They
//!   are included here so the file inventory matches the design.
//!
//! # Deliberate scope note
//!
//! The design's 5th test (`embedded_pty_interactive_repl_ducklink_parity`)
//! needs an external ducklink + DuckDB shell wasm, so it stays
//! `#[ignore]` in every phase.

use std::sync::Arc;

use tempfile::TempDir;

use webmachine_execd::backend::embedded::EmbeddedBackend;
use webmachine_execd::backend::CellBackend;
use webmachine_execd::config::ExecConfig;
use webmachine_runtime::Runtime;
use webmachine_types::capability::{
    CapabilityManifest, CredentialSource, WebauthnGrant, WebauthnMode,
};
use webmachine_types::execution::{
    CellResourceLimits, ExecutionRequest, RuntimeBackend,
};
use webmachine_types::machine::{CapabilityProfile, MachineSpec};
use webmachine_webauthn::{DeviceKeyBroker, user_consent::DenyingUserConsentClient};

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
        machine_spec_digest: "blake3:pty".into(),
        spec: MachineSpec {
            schema_version: "1".into(),
            name: "pty".into(),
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
        caller_session_id: Some("sess-pty".into()),
        signature: String::new(),
        signing_key: String::new(),
    }
}

fn stage_wasm(tmpdir: &TempDir) -> String {
    let path = tmpdir.path().join("hello-broker.wasm");
    std::fs::write(&path, HELLO_BROKER_WASM).expect("write wasm");
    path.to_string_lossy().into_owned()
}

/// Test 1 — Embedded batch streams stdout into `output`.
///
/// The `EmbeddedBackend` uses `Runtime::run_batch_streaming` with a
/// `tokio::io::duplex` sink; a drain task copies the read half into
/// the shared `output` buffer.  This test proves the plumbing works
/// end-to-end: after the guest exits, `read_output` returns the
/// guest's stdout AND `poll_exit` returns the exit code.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn embedded_batch_streams_stdout_into_output() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let component_path = stage_wasm(&tmp);

    let cfg = ExecConfig {
        data_dir: tmp.path().to_string_lossy().into_owned(),
        component_path,
        interactive: false,
        ..ExecConfig::default()
    };

    let runtime = Arc::new(Runtime::new().expect("runtime"));
    let device_key = Arc::new(DeviceKeyBroker::new(tmp.path().join("webauthn")));
    let user_consent = Arc::new(DenyingUserConsentClient);
    let mut backend = EmbeddedBackend::new(runtime, cfg, device_key, user_consent);

    let req = test_execution_request("m-pty-batch", hello_broker_capabilities());
    backend.prepare(&req).await.expect("prepare");
    let handle = backend.start().await.expect("start");
    assert!(
        handle.runtime_id.starts_with("task-"),
        "embedded runtime_id should start with task-, got: {}",
        handle.runtime_id
    );

    // Wait for the guest to complete.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while backend.poll_exit().is_none() {
        if std::time::Instant::now() > deadline {
            panic!("embedded batch cell did not exit within 30s");
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let exit = backend.poll_exit().unwrap();
    assert_eq!(exit, 0, "hello-broker guest should exit 0 under DeviceKey grant");

    // Give the drain task a moment to finish flushing.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let (bytes, total) = backend.read_output(0).unwrap();
    let s = String::from_utf8_lossy(&bytes).to_string();
    assert!(total > 0, "output should have received some bytes");
    assert!(
        s.contains("credential-id="),
        "expected hello-broker stdout to reach output buffer; got:\n{}",
        s
    );
}

/// Test 2 — `#[ignore]`d for Phase 3 (embedded is batch-only).  The
/// sibling pty agent will land the interactive path in Phase 4.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn embedded_interactive_echoes_via_line_discipline() {
    // Phase 4 work — needs `EmbeddedBackend` to grow an interactive
    // branch that allocates a pty and wires `PtyStdin`/`PtyStdout`/
    // `PtyStderr` into the WasiCtxBuilder.
}

/// Test 3 — `#[ignore]`d for Phase 3 (embedded is batch-only).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn embedded_interactive_cooked_backspace() {
    // Phase 4 work — same as test 2 plus a canonical-mode
    // backspace-echo assertion against the guest's stdout.
}

/// Test 4 — `#[ignore]`d for Phase 3 (embedded is batch-only).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn embedded_interactive_is_terminal_true() {
    // Phase 4 work — validates the `PtyStdin`/`PtyStdout` wrappers
    // (which the runtime crate already ships) reach the WasiCtx.
    // The runtime crate's `pty_stream.rs` integration tests already
    // pin the `is_terminal=true` load-bearing property in isolation.
}

/// Test 5 — `#[ignore]`d — needs external ducklink + DuckDB shell
/// wasm.  Stays `#[ignore]` in every phase.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn embedded_pty_interactive_repl_ducklink_parity() {
    // Same shape as cell.rs::pty_interactive_repl but through
    // EmbeddedBackend.  Waits for Phase 4 to land the interactive
    // branch AND for a ducklink-wasm bridge that doesn't exist yet.
}
