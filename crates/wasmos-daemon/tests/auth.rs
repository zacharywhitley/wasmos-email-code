//! G3 auth integration tests.
//!
//! Same shape as `tests/procedures.rs` — direct calls to the
//! [`call_procedure`] handler with a live `bootstrap::init` runtime,
//! no HTTP transport. Each test names one auth failure axis so a
//! regression on the 401 vs 403 split, the missing-header shape, or
//! the revoked-grant path fires exactly one focused test.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use http_body_util::BodyExt;
use serde_json::Value as JsonValue;
use wasmos_daemon::procedures::call_procedure;
use wasmos_daemon::server::{health, AppState};
use wasmos_runtime::bootstrap;
use wasmos_sql_types::procedures::{InvocationContext, ProcedureResult};
use wasmos_sql_types::Value;

async fn fresh_state() -> AppState {
    let system = bootstrap::init()
        .await
        .expect("wasmos-runtime bootstrap must succeed in test env");
    AppState::new(system)
}

async fn read_json(resp: axum::response::Response) -> (StatusCode, JsonValue) {
    let status = resp.status();
    let body = resp
        .into_body()
        .collect()
        .await
        .expect("body collect")
        .to_bytes();
    let parsed: JsonValue = serde_json::from_slice(&body)
        .unwrap_or_else(|e| panic!("body not JSON ({e}): {}", String::from_utf8_lossy(&body)));
    (status, parsed)
}

fn bearer(token: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(
        axum::http::header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    h
}

/// Mint a grant via the CALL surface — same code path
/// `tests/procedures.rs` uses. Returns the grant-id string.
fn mint_grant(state: &AppState, principal_wire: &str, capability: &str) -> String {
    let ctx = InvocationContext {
        principal: "service:wasmos-runtime".into(),
        capabilities: vec!["wasmos:capability-authority/admin".into()],
        correlation_id: "auth-test-mint".into(),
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

/// Revoke a grant via the CALL surface so a follow-up call from the
/// same token lands on the RevokedToken path.
fn revoke_grant(state: &AppState, grant_id: &str) {
    let ctx = InvocationContext {
        principal: "service:wasmos-runtime".into(),
        capabilities: vec!["wasmos:capability-authority/admin".into()],
        correlation_id: "auth-test-revoke".into(),
        operation_id: None,
        cancel: Default::default(),
    };
    let guard = state.system().lock().expect("system mutex");
    guard
        .sql()
        .dispatch_procedure(
            "wasmos.capabilities",
            "revoke",
            &[Value::String(grant_id.into())],
            &ctx,
        )
        .expect("revoke dispatch");
}

// ---------------------------------------------------------------------
// 401 axes
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_without_authorization_header_returns_401() {
    let state = fresh_state().await;
    let resp = call_procedure(
        State(state),
        Path("wasmos.components.list".into()),
        HeaderMap::new(),
        axum::body::Bytes::from_static(b"{\"args\":[]}"),
    )
    .await
    .into_response();
    let (status, body) = read_json(resp).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert_eq!(
        body.get("error")
            .and_then(|e| e.get("code"))
            .and_then(JsonValue::as_str),
        Some("unauthenticated"),
        "body: {body}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_with_bearer_garbage_returns_401() {
    let state = fresh_state().await;
    let resp = call_procedure(
        State(state),
        Path("wasmos.components.list".into()),
        bearer("garbage-not-a-uuid"),
        axum::body::Bytes::from_static(b"{\"args\":[]}"),
    )
    .await
    .into_response();
    let (status, body) = read_json(resp).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert_eq!(
        body.get("error")
            .and_then(|e| e.get("code"))
            .and_then(JsonValue::as_str),
        Some("unauthenticated"),
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_with_unknown_uuid_returns_401() {
    // Well-formed UUIDv7 that names no live grant — the parse
    // succeeds so this exercises the RevokedToken/UnknownToken
    // branch of the projection scan, not the parse branch.
    let state = fresh_state().await;
    let random = uuid::Uuid::now_v7().to_string();
    let resp = call_procedure(
        State(state),
        Path("wasmos.components.list".into()),
        bearer(&random),
        axum::body::Bytes::from_static(b"{\"args\":[]}"),
    )
    .await
    .into_response();
    let (status, body) = read_json(resp).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert_eq!(
        body.get("error")
            .and_then(|e| e.get("code"))
            .and_then(JsonValue::as_str),
        Some("invalid-token"),
    );
}

// ---------------------------------------------------------------------
// 200 — happy path
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_with_valid_token_and_matching_grant_returns_200() {
    let state = fresh_state().await;
    let token = mint_grant(&state, "user:test-caller", "wasmos:component-manager/read");
    let resp = call_procedure(
        State(state),
        Path("wasmos.components.list".into()),
        bearer(&token),
        axum::body::Bytes::from_static(b"{\"args\":[]}"),
    )
    .await
    .into_response();
    let (status, body) = read_json(resp).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    // Fresh registry → empty rows.
    assert_eq!(body, serde_json::json!({ "ok": [] }));
}

// ---------------------------------------------------------------------
// 403 — token authentic + live but wrong scope
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_with_valid_token_but_wrong_capability_returns_403() {
    // Token covers `read` but the target procedure requires `load`.
    let state = fresh_state().await;
    let token = mint_grant(&state, "user:test-caller", "wasmos:component-manager/read");
    let resp = call_procedure(
        State(state),
        Path("wasmos.components.load".into()),
        bearer(&token),
        axum::body::Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "args": ["demo", "AAA=", "{}"]
            }))
            .expect("serialize call body"),
        ),
    )
    .await
    .into_response();
    let (status, body) = read_json(resp).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(
        body.get("error")
            .and_then(|e| e.get("code"))
            .and_then(JsonValue::as_str),
        Some("forbidden"),
    );
    // Message must name both caps so the operator can see the diff
    // without a follow-up `CALL wasmos.capabilities.list`.
    let msg = body
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(JsonValue::as_str)
        .expect("message");
    assert!(msg.contains("wasmos:component-manager/load"), "msg: {msg}");
    assert!(msg.contains("wasmos:component-manager/read"), "msg: {msg}");
}

// ---------------------------------------------------------------------
// 401 — token was live at issue-time then revoked; a follow-up call
// with the same token surfaces on the RevokedToken path.
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revoked_token_returns_401() {
    let state = fresh_state().await;
    let token = mint_grant(&state, "user:test-caller", "wasmos:component-manager/read");
    // Sanity: token works before revoke.
    let ok = call_procedure(
        State(state.clone()),
        Path("wasmos.components.list".into()),
        bearer(&token),
        axum::body::Bytes::from_static(b"{\"args\":[]}"),
    )
    .await
    .into_response();
    assert_eq!(ok.status(), StatusCode::OK);

    revoke_grant(&state, &token);

    let resp = call_procedure(
        State(state),
        Path("wasmos.components.list".into()),
        bearer(&token),
        axum::body::Bytes::from_static(b"{\"args\":[]}"),
    )
    .await
    .into_response();
    let (status, body) = read_json(resp).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert_eq!(
        body.get("error")
            .and_then(|e| e.get("code"))
            .and_then(JsonValue::as_str),
        Some("invalid-token"),
    );
    // Message must specifically call out "revoked" so an operator
    // distinguishes revoke from an unknown-id typo without a code
    // hierarchy expansion.
    let msg = body
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(JsonValue::as_str)
        .expect("message");
    assert!(msg.contains("revoked"), "revoked message: {msg}");
}

// ---------------------------------------------------------------------
// Health endpoint stays unauthenticated. Regression guard so a
// future auth-middleware refactor doesn't accidentally wrap `GET /`.
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn health_endpoint_does_not_require_auth() {
    let state = fresh_state().await;
    // Health takes only `State<AppState>` — no headers, no body. If
    // the signature ever grows a HeaderMap extractor with an auth
    // check, this call site fails to compile and the test is the
    // canary.
    let body = health(State(state)).await;
    let resp = body.into_response();
    assert_eq!(resp.status(), StatusCode::OK);
    let (status, body) = read_json(resp).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body.get("status").and_then(JsonValue::as_str), Some("ok"));
}
