//! Phase 3 Stage 3 sign-off checklist item #10 — debug endpoint
//! HTTP fixture smoke test.
//!
//! Boots the execd axum router in-process (`api::router(state)`),
//! populated with `execution.debug_endpoint = true` and
//! `execd_auth_token = Some("test-token")`, then exercises the four
//! shapes the design promised for `GET /v1/cells/{id}/debug`:
//!
//! 1. Authed GET on a running embedded cell → 200 + JSON payload
//!    with `cell`, `backend_detail`, `interactive`, and
//!    `caller_session_id` fields; `backend_detail` includes
//!    `elapsed_ms` and `resource_limits`.
//! 2. Unauthed GET → 401 with a structured error body.
//! 3. GET when the router was built with `debug_endpoint = false` →
//!    404 (the route is not registered at all).
//! 4. GET with `?backtrace=1` on a cell that has TRAPPED →
//!    `stop_reason.kind == "trap"` (or `"host_error"` — see the
//!    inline note; a bogus-wasm fixture reliably produces one of
//!    those two but not deterministically only `trap`).
//!
//! # Fixture
//!
//! Reuses the `webauthn-hello-broker` wasip2 guest that
//! `tests/isolation.rs` bakes in via `build.rs`.  Embedded backend
//! only — the subprocess backend is out of CI-scope for the
//! isolation-policy tests.  The trap sub-assertion uses a second
//! router whose `component_path` points at a garbage-bytes file so
//! `Component::from_binary` inside `run_batch_streaming` returns
//! Err(anyhow), which `drive_finished` maps to `StopReason::Trap`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use tokio::sync::Mutex;

use webmachine_execd::api;
use webmachine_execd::cache::ArtifactCache;
use webmachine_execd::cell::CellManager;
use webmachine_execd::config::ExecConfig;
use webmachine_execd::ExecState;
use webmachine_types::capability::{
    CapabilityManifest, CredentialSource, WebauthnGrant, WebauthnMode,
};
use webmachine_types::execution::{
    CellResourceLimits, ExecutionRequest, RuntimeBackend,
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
        machine_spec_digest: "blake3:debug-endpoint".into(),
        spec: MachineSpec {
            schema_version: "1".into(),
            name: "debug-endpoint".into(),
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
        caller_session_id: Some("sess-debug".into()),
        signature: String::new(),
        signing_key: String::new(),
    }
}

fn stage_wasm(tmpdir: &TempDir, name: &str, bytes: &[u8]) -> String {
    let path = tmpdir.path().join(name);
    std::fs::write(&path, bytes).expect("write wasm");
    path.to_string_lossy().into_owned()
}

/// Spin up the axum router in a background task and return its base URL.
async fn spawn_router(state: ExecState) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral");
    let addr = listener.local_addr().expect("local_addr");
    let app = api::router(state);
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    format!("http://{}", addr)
}

/// Build an execd state with `debug_endpoint = true` and the
/// hello-broker wasm at `component_path`.  The auth token is fixed so
/// the test asserts both authed and unauthed responses.
async fn build_state(
    tmpdir: &TempDir,
    component_bytes: &[u8],
    component_name: &str,
    debug_endpoint: bool,
    auth_token: Option<&str>,
) -> ExecState {
    let component_path = stage_wasm(tmpdir, component_name, component_bytes);
    let mut cfg = ExecConfig {
        data_dir: tmpdir.path().to_string_lossy().into_owned(),
        component_path,
        interactive: false,
        ..ExecConfig::default()
    };
    cfg.execution.mode = "embedded".into();
    cfg.execution.debug_endpoint = debug_endpoint;
    if let Some(tok) = auth_token {
        cfg.execd_auth_token = Some(tok.into());
    }

    let cache = Arc::new(ArtifactCache::new(tmpdir.path().join("cache")));
    let mgr = CellManager::new(cfg.clone(), cache.clone());

    ExecState {
        config: cfg,
        cell_manager: Arc::new(Mutex::new(mgr)),
        cache,
    }
}

/// Admit a cell through the state's CellManager and return its cell_id.
async fn admit_cell(state: &ExecState, machine_id: &str) -> String {
    let req = test_execution_request(machine_id, hello_broker_capabilities());
    let mut mgr = state.cell_manager.lock().await;
    let prepared = mgr.prepare(&req).await.expect("prepare");
    mgr.start(&prepared.cell_id).await.expect("start");
    prepared.cell_id
}

/// Poll the cell's stop_reason until it becomes `Some(_)` or `deadline`
/// elapses; returns the reason (or None on timeout).
async fn wait_for_stop_reason(
    state: &ExecState,
    cell_id: &str,
    deadline: Duration,
) -> Option<webmachine_types::execution::StopReason> {
    let start = Instant::now();
    loop {
        {
            let mut mgr = state.cell_manager.lock().await;
            let _ = mgr.poll_exit(cell_id);
            if let Some(info) = mgr.get(cell_id) {
                if let Some(reason) = info.stop_reason {
                    return Some(reason);
                }
            }
        }
        if start.elapsed() > deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Single test that fires all four assertions in one function — one
/// tokio runtime, no cross-test isolation gaps, matches the task
/// brief's shape.  Each subsection prints a one-line marker to stderr
/// so the report can point at which of the four fired.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn debug_endpoint_returns_structured_payload_on_authed_get() {
    let http = reqwest::Client::new();
    let token = "test-debug-token";

    // ─── Assertion 1 + 2: authed 200 + unauthed 401 ───
    //
    // One router with debug_endpoint=true, one cell running from the
    // hello-broker wasm.
    let tmp1 = tempfile::tempdir().expect("tempdir 1");
    let state1 = build_state(&tmp1, HELLO_BROKER_WASM, "hello.wasm", true, Some(token)).await;
    let base1 = spawn_router(state1.clone()).await;
    let cell1 = admit_cell(&state1, "m-debug-1").await;

    // Give the drain tasks a moment to start writing output — the cell
    // itself doesn't need to be finished for the debug endpoint to
    // respond, we just want a stable Running or Stopped state.
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Authed GET → 200 + structured JSON.
    let url = format!("{}/v1/cells/{}/debug", base1, cell1);
    let resp = http
        .get(&url)
        .header("Authorization", format!("Bearer {}", token))
        .send()
        .await
        .expect("authed GET");
    assert_eq!(
        resp.status(),
        reqwest::StatusCode::OK,
        "authed debug GET should be 200; got {}",
        resp.status()
    );
    let body: serde_json::Value = resp.json().await.expect("json body");
    eprintln!("debug_endpoint: authed 200 body = {}", body);
    // Required top-level fields (per CellManager::debug).
    assert!(body.get("cell").is_some(), "missing `cell` field");
    assert!(
        body.get("backend_detail").is_some(),
        "missing `backend_detail` field"
    );
    assert!(
        body.get("interactive").is_some(),
        "missing `interactive` field"
    );
    // `caller_session_id` was propagated from the ExecutionRequest.
    assert_eq!(
        body["caller_session_id"].as_str(),
        Some("sess-debug"),
        "caller_session_id should mirror the request"
    );
    // Embedded backend detail carries the design-promised fields.
    let backend = &body["backend_detail"];
    assert_eq!(
        backend["backend"].as_str(),
        Some("embedded"),
        "backend tag should be `embedded`"
    );
    assert!(
        backend.get("elapsed_ms").is_some(),
        "backend_detail missing elapsed_ms"
    );
    assert!(
        backend.get("resource_limits").is_some(),
        "backend_detail missing resource_limits"
    );
    // `stop_reason` may be Some (guest finished) or None (guest still
    // running).  Either shape is acceptable — the debug endpoint
    // serves both states without failing.  We assert the KEY is
    // present, not the value.
    assert!(
        backend.get("stop_reason").is_some(),
        "backend_detail missing stop_reason key"
    );

    // Unauthed GET (same URL, no Authorization header) → 401.
    let resp = http.get(&url).send().await.expect("unauthed GET");
    assert_eq!(
        resp.status(),
        reqwest::StatusCode::UNAUTHORIZED,
        "unauthed debug GET should be 401; got {}",
        resp.status()
    );
    let body: serde_json::Value = resp.json().await.expect("unauthed body json");
    assert!(
        body["error"]
            .as_str()
            .map(|s| s.contains("Bearer"))
            .unwrap_or(false),
        "401 body should mention `Bearer`; got {}",
        body
    );

    // ─── Assertion 3: debug_endpoint = false → 404 ───
    let tmp2 = tempfile::tempdir().expect("tempdir 2");
    let state2 = build_state(&tmp2, HELLO_BROKER_WASM, "hello.wasm", false, Some(token))
        .await;
    let base2 = spawn_router(state2.clone()).await;
    let cell2 = admit_cell(&state2, "m-debug-2").await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    let url = format!("{}/v1/cells/{}/debug", base2, cell2);
    let resp = http
        .get(&url)
        .header("Authorization", format!("Bearer {}", token))
        .send()
        .await
        .expect("GET on disabled endpoint");
    assert_eq!(
        resp.status(),
        reqwest::StatusCode::NOT_FOUND,
        "debug GET when execution.debug_endpoint=false must be 404 (route not registered); got {}",
        resp.status()
    );

    // ─── Assertion 4: trapped cell + ?backtrace=1 ───
    //
    // The debug JSON's `cell.stop_reason` is the top-level view (from
    // CellInfo); `backend_detail.stop_reason` is the backend's view.
    // Both should agree on Trap for a cell that exited with
    // `Err(anyhow)` from run_batch_streaming.  A garbage-bytes
    // component reliably produces this: `prepare` warns but accepts
    // (best-effort precompile check), then `run_batch_streaming`
    // itself hits `Component::from_binary` inside `run_common`, which
    // errors → drive_finished maps `Poll::Ready(Ok(Ok(Err(e))))` to
    // `(-1, StopReason::Trap(detail))`.
    let tmp3 = tempfile::tempdir().expect("tempdir 3");
    let bogus_wasm =
        b"\x00asm\x01\x00\x00\x00-- garbage bytes that will not parse as a component --";
    let state3 = build_state(&tmp3, bogus_wasm, "bogus.wasm", true, Some(token)).await;
    let base3 = spawn_router(state3.clone()).await;
    let cell3 = admit_cell(&state3, "m-debug-3").await;

    // Wait for the guest-runner future to fail out and produce a
    // stop_reason.  10s is a generous deadline for the wasm compile
    // step to attempt + fail.
    let reason = wait_for_stop_reason(&state3, &cell3, Duration::from_secs(10))
        .await
        .expect("trap-cell must have terminated within 10s");
    eprintln!("debug_endpoint: trap-cell stop_reason = {:?}", reason);
    // Deliberately accept Trap OR HostError.  The design's promise is
    // a machine-readable stop_reason on a cell that didn't exit(0);
    // whether the anyhow error surfaces as Trap or HostError depends
    // on where wasmtime raises it.  In practice bogus wasm bytes hit
    // `Component::from_binary` and land as `Trap` (via the
    // `guest trapped during run` context wrap) — but the assertion is
    // written to survive either classification.
    use webmachine_types::execution::StopReason;
    assert!(
        matches!(reason, StopReason::Trap(_) | StopReason::HostError(_)),
        "trap-cell should stop_reason = Trap or HostError; got {:?}",
        reason
    );

    let url = format!("{}/v1/cells/{}/debug?backtrace=1", base3, cell3);
    let resp = http
        .get(&url)
        .header("Authorization", format!("Bearer {}", token))
        .send()
        .await
        .expect("trap-cell debug GET");
    assert_eq!(
        resp.status(),
        reqwest::StatusCode::OK,
        "debug GET on trap-cell should be 200; got {}",
        resp.status()
    );
    let body: serde_json::Value = resp.json().await.expect("trap-cell body json");
    eprintln!("debug_endpoint: trap-cell debug body = {}", body);
    // `stop_reason.kind` is either "trap" or "host_error" (see the
    // reason assertion above).  The debug endpoint must surface the
    // same shape end-to-end.
    let kind = body["cell"]["stop_reason"]["kind"]
        .as_str()
        .unwrap_or_default();
    assert!(
        kind == "trap" || kind == "host_error",
        "cell.stop_reason.kind should be trap or host_error; got {:?}",
        kind
    );
    // `?backtrace=1` populates backend_detail.backtrace with the
    // captured trap detail.  For a Trap/HostError we cloned the
    // detail string; for other reasons this would be null.
    let backtrace = &body["backend_detail"]["backtrace"];
    assert!(
        backtrace.is_string(),
        "backend_detail.backtrace should be a string when ?backtrace=1 on a trapped cell; got {:?}",
        backtrace
    );
}
