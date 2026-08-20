//! G4 audit integration tests.
//!
//! Same shape as `tests/procedures.rs` — direct calls to the
//! `call_procedure` handler backed by a live `bootstrap::init`
//! runtime, no HTTP transport. Each test exercises exactly one
//! observable G4 invariant so a regression names the failing axis.
//!
//! The tests do NOT open a file-backed SecureLog SQLite — we plug an
//! in-memory backend into the daemon-side auditor and assert on the
//! captured [`AppendRequest`] entries directly. The runtime
//! bootstrap's own scoped sinks land on whatever the operator's
//! `WASMOS_AUDIT_STORAGE_PATH` env var pointed to (a tempdir in
//! these tests; the file gets discarded when the tempdir drops).

// std::env::{set,remove}_var (2024-edition unsafe wrappers) for env
// setup. See workspace Cargo.toml [workspace.lints.rust] block.
#![allow(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value as JsonValue;
use wasmos_audit::{
    AuditSink, InMemoryBackend, SecureLogBackend, SecureLogSink,
};
use wasmos_daemon::audit::{
    hash_args_body, RequestAuditor, AUDIT_PATH_ENV_VAR, DAEMON_COMPONENT_ID,
    DEFAULT_TENANT, REQUEST_EVENT_KIND,
};
use wasmos_daemon::procedures::call_procedure;
use wasmos_daemon::server::AppState;
use wasmos_runtime::audit_boot::stream_id;
use wasmos_runtime::bootstrap;
use wasmos_sql_types::procedures::{InvocationContext, ProcedureResult};
use wasmos_sql_types::Value;

/// Build a fresh runtime + wrap it in an `AppState` with a daemon
/// auditor backed by [`InMemoryBackend`]. Returns both the state and
/// a handle to the backend so a test can enumerate the sealed
/// entries.
///
/// **ENV_LOCK is grabbed for the whole `bootstrap::init()` call** —
/// G4a reorders bootstrap so `build_audit_wiring` runs early and reads
/// `WASMOS_AUDIT_STORAGE_PATH`. If a sibling test in this file is
/// mid-set on that env var (`null_sink_warning_...` or
/// `resolve_audit_path_precedence_...`), bootstrap here would see the
/// mid-test value and either open a stale tempdir path or hit
/// `table secure_log already exists` on the sibling test's fresh DB.
/// Serialize instead.
async fn fresh_state_with_capturing_auditor(
) -> (AppState, Arc<InMemoryBackend>) {
    let _env_guard = ENV_LOCK.lock().expect("ENV_LOCK poisoned");
    let system = bootstrap::init()
        .await
        .expect("wasmos-runtime bootstrap must succeed in test env");
    drop(_env_guard);
    let backend = Arc::new(InMemoryBackend::new());
    let sink = SecureLogSink::new(
        Arc::clone(&backend) as Arc<dyn SecureLogBackend>,
        DEFAULT_TENANT.to_string(),
        stream_id(DEFAULT_TENANT, DAEMON_COMPONENT_ID),
        DAEMON_COMPONENT_ID.to_string(),
    );
    let auditor = RequestAuditor::from_sink(
        Arc::new(sink) as Arc<dyn AuditSink>,
        stream_id(DEFAULT_TENANT, DAEMON_COMPONENT_ID),
    );
    (AppState::with_auditor(system, auditor), backend)
}

fn bearer(token: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(
        axum::http::header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    h
}

/// Mint a grant against a live authority — mirrors the helper in
/// `tests/auth.rs`. Runs under the bootstrap-paradox principal so
/// the check passes even with `enforce=true`.
fn mint_grant(state: &AppState, principal_wire: &str, capability: &str) -> String {
    let ctx = InvocationContext {
        principal: "service:wasmos-runtime".into(),
        capabilities: vec!["wasmos:capability-authority/admin".into()],
        correlation_id: "audit-test-mint".into(),
        operation_id: None,
        cancel: Default::default(),
    };
    let guard = state.system().lock().expect("system mutex");
    let result = guard
        .sql()
        .dispatch_procedure(
            "wasmos.capabilities",
            "grant",
            &[
                Value::String(principal_wire.into()),
                Value::String(capability.into()),
                Value::String("[]".into()),
            ],
            &ctx,
        )
        .expect("grant dispatch");
    let ProcedureResult::Rows(rows) = result else {
        panic!("grant returned non-Rows");
    };
    let Value::String(id) = &rows[0] else {
        panic!("grant returned non-String id");
    };
    id.clone()
}

async fn read_json(resp: axum::response::Response) -> (StatusCode, JsonValue) {
    let status = resp.status();
    let body = resp
        .into_body()
        .collect()
        .await
        .expect("body collect")
        .to_bytes();
    let parsed: JsonValue = serde_json::from_slice(&body).unwrap_or_else(|e| {
        panic!("body not JSON ({e}): {}", String::from_utf8_lossy(&body))
    });
    (status, parsed)
}

#[tokio::test]
async fn emits_audit_record_for_authenticated_procedure_call() {
    let (state, backend) = fresh_state_with_capturing_auditor().await;
    let grant_id = mint_grant(&state, "user:alice", "wasmos:component-manager/read");
    // `wasmos.components.list` — zero-arg, read-scope; a good
    // baseline procedure for the happy-path audit assertion.
    let body_bytes = Bytes::from_static(b"{\"args\":[]}");
    let resp = call_procedure(
        State(state.clone()),
        Path("wasmos.components.list".to_string()),
        bearer(&grant_id),
        body_bytes.clone(),
    )
    .await;
    let (status, envelope) = read_json(resp).await;
    assert_eq!(status, StatusCode::OK, "unexpected status: {envelope}");
    // Response envelope shape stability check — G4 must not have
    // changed the wire contract while adding audit emission.
    assert!(envelope.get("ok").is_some(), "missing `ok` field: {envelope}");

    let entries = backend.entries();
    assert!(
        !entries.is_empty(),
        "no audit entries captured — auditor was not invoked",
    );
    // Exactly one entry per request today (bootstrap record is
    // emitted only by `server::serve`, which this test bypasses).
    assert_eq!(entries.len(), 1, "unexpected entry count: {entries:?}");
    let entry = &entries[0];
    assert_eq!(entry.event_type, REQUEST_EVENT_KIND);
    assert_eq!(
        entry.stream_id,
        format!("{DEFAULT_TENANT}:audit:{DAEMON_COMPONENT_ID}"),
    );
    assert_eq!(entry.producer, DAEMON_COMPONENT_ID);
    // Payload is canonical CBOR — spot-check the well-known
    // key/value pairs rather than decoding the full envelope here.
    let expected_args_hash = hash_args_body(&body_bytes);
    assert!(
        entry
            .payload
            .windows(expected_args_hash.len())
            .any(|w| w == expected_args_hash.as_bytes()),
        "args-hash absent from CBOR payload",
    );
    assert!(
        entry.payload.windows(10).any(|w| w == b"user:alice"),
        "resolved principal absent from CBOR payload",
    );
    assert!(
        entry.payload.windows(grant_id.len()).any(|w| w == grant_id.as_bytes()),
        "grant-id absent from CBOR payload",
    );
    assert!(
        entry
            .payload
            .windows("wasmos.components.list".len())
            .any(|w| w == b"wasmos.components.list"),
        "procedure name absent from CBOR payload",
    );
}

#[tokio::test]
async fn emits_audit_record_for_denied_request_carrying_status() {
    // 401 path — bearer token that doesn't parse. G4 must still
    // record the attempt so operators see the failed-auth surface
    // on the audit chain.
    let (state, backend) = fresh_state_with_capturing_auditor().await;
    let resp = call_procedure(
        State(state.clone()),
        Path("wasmos.components.list".to_string()),
        bearer("garbage-not-a-uuid"),
        Bytes::from_static(b""),
    )
    .await;
    let (status, _envelope) = read_json(resp).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let entries = backend.entries();
    assert_eq!(entries.len(), 1, "auditor must emit even on 401");
    let entry = &entries[0];
    assert_eq!(entry.event_type, REQUEST_EVENT_KIND);
    // Severity mapping for Outcome::Denied is Warning per ADR-0016.
    assert!(
        matches!(entry.severity, wasmos_audit::Severity::Warning),
        "denied request must map to Severity::Warning; got {:?}",
        entry.severity,
    );
    // No resolved token → subject reads as "anonymous" and no
    // grant-id field lands in the CBOR payload.
    assert!(
        entry.payload.windows(9).any(|w| w == b"anonymous"),
        "anonymous subject absent from CBOR payload on unauthenticated path",
    );
}

#[tokio::test]
async fn appstate_without_auditor_still_dispatches() {
    // Backwards compatibility with the G3 shape: an `AppState::new`
    // (no auditor) must still dispatch requests — the finalize path
    // skips emission when `state.auditor()` is `None`.
    //
    // ENV_LOCK is grabbed for the whole `bootstrap::init()` call —
    // same reasoning as `fresh_state_with_capturing_auditor` above.
    // Bootstrap's `build_audit_wiring` reads `WASMOS_AUDIT_STORAGE_PATH`
    // and, when set (by the sibling `null_sink_warning_...` test
    // mid-execution), opens a `SecureLogAdapter` against whatever
    // sqlite file the env var points at. Without the lock this test
    // can pick up the sibling test's tempdir path and race it on the
    // same DB — the sibling then trips `NullSecureLogInitFailed
    // ("sqlite (5/5): database is locked")` or, under a different
    // interleave, `table secure_log already exists`. The assertion
    // failure in the sibling poisons ENV_LOCK, cascading every other
    // env-guarded test to `PoisonError`. Serialize instead.
    let _env_guard = ENV_LOCK.lock().expect("ENV_LOCK poisoned");
    let system = bootstrap::init()
        .await
        .expect("wasmos-runtime bootstrap must succeed in test env");
    drop(_env_guard);
    let state = AppState::new(system);
    // Anonymous request → 401 (no auth); we don't need a live grant.
    let resp = call_procedure(
        State(state),
        Path("wasmos.components.list".to_string()),
        HeaderMap::new(),
        Bytes::from_static(b""),
    )
    .await;
    let status = resp.status();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// Serialize every env-var-manipulating test in this file so
/// cargo's parallel harness doesn't race them across a shared
/// `WASMOS_AUDIT_STORAGE_PATH`. Poisoning is fatal (indicates a
/// prior assertion tore down under the lock) — treat it as a real
/// failure rather than papering over.
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn resolve_audit_path_precedence_env_over_cli() {
    let _guard = ENV_LOCK.lock().expect("ENV_LOCK poisoned");
    let previous = std::env::var(AUDIT_PATH_ENV_VAR).ok();
    // SAFETY: guarded by ENV_LOCK — no sibling test in this file
    // reads / writes this variable while we hold the mutex.
    unsafe {
        std::env::set_var(AUDIT_PATH_ENV_VAR, "/from/env.db");
    }
    let resolved = wasmos_daemon::audit::resolve_audit_path(Some(
        PathBuf::from("/from/cli.db"),
    ));
    assert_eq!(resolved, PathBuf::from("/from/env.db"));
    unsafe {
        match previous {
            Some(v) => std::env::set_var(AUDIT_PATH_ENV_VAR, v),
            None => std::env::remove_var(AUDIT_PATH_ENV_VAR),
        }
    }
}

/// G4 verification — confirm that setting
/// [`AUDIT_PATH_ENV_VAR`](wasmos_daemon::audit::AUDIT_PATH_ENV_VAR)
/// quiets the runtime's `no [audit].storage_path configured` WARN.
///
/// The three other NullAuditSink WARNs the daemon boot originally
/// emitted (capability-authority, component-manager, SqlService
/// central-check) were quieted by G4a — the runtime bootstrap now
/// reorders `build_audit_wiring` above the authority / component-
/// manager / SqlService constructions and threads the per-consumer
/// scoped sink into each via `open_authority_with_metrics_and_audit`
/// / `build_component_manager_with_metrics_and_audit` /
/// `SqlService::with_extensions_and_audit`. This test still asserts
/// on the audit_boot-side WARN — the one the daemon owns via its
/// env-var precedence — and passes independently of that plumb-
/// through work.
///
/// The runtime bootstrap is heavyweight (spawns tokio tasks, opens
/// wasmtime, materialises DuckDB); rather than driving it here
/// under a captured tracing subscriber, this test exercises the
/// audit_boot helper directly with the env var set — a focused
/// unit-level verification that the WARN we care about lands only
/// on the "no path" branch.
#[test]
fn null_sink_warning_from_audit_boot_goes_quiet_when_audit_path_is_set() {
    use tempfile::tempdir;
    use wasmos_runtime::audit_boot::{
        build_audit_wiring, AuditSinkSource, AUDIT_STORAGE_PATH_ENV_VAR,
    };
    use wasmos_runtime::configuration::SystemConfiguration;

    let _guard = ENV_LOCK.lock().expect("ENV_LOCK poisoned");
    let previous = std::env::var(AUDIT_STORAGE_PATH_ENV_VAR).ok();
    let tmp = tempdir().expect("tempdir");
    let path = tmp.path().join("audit.sqlite3");
    // SAFETY: guarded by ENV_LOCK — the sibling env-var test in
    // this file cannot race us on the same variable.
    unsafe {
        std::env::set_var(AUDIT_STORAGE_PATH_ENV_VAR, &path);
    }

    // Empty config body forces the env-var fallback path — the
    // exact resolution `wasmos_runtime::bootstrap::init` performs
    // when it calls `build_audit_wiring(&cfg)`.
    let cfg = SystemConfiguration {
        configuration_id: "g4-verify".into(),
        version: "1.0.0".into(),
        digest: "sha256:test".into(),
        body_content_type: "application/json".into(),
        body: br#"{"metadata":{"profile":"default"}}"#.to_vec(),
        provenance: Vec::new(),
    };
    let wiring = build_audit_wiring(&cfg);
    unsafe {
        match previous {
            Some(v) => std::env::set_var(AUDIT_STORAGE_PATH_ENV_VAR, v),
            None => std::env::remove_var(AUDIT_STORAGE_PATH_ENV_VAR),
        }
    }
    assert_eq!(
        wiring.source,
        AuditSinkSource::SecureLogSqlite,
        "with env var set, runtime must land on the SecureLog SQLite path (not NullNoConfig)"
    );
    assert!(
        wiring.backend.is_some(),
        "SecureLog backend must be attached; got None",
    );
}
