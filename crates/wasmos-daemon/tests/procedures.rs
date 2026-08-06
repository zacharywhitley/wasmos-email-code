//! G2 integration test — drive the procedure handler against a live
//! `bootstrap::init` runtime without spinning an HTTP listener.
//!
//! The handler is the axum callback [`call_procedure`]; the async fn
//! composes onto `Router::route(...).with_state(...)` for the real
//! transport but is directly callable from a test with the same
//! [`State`] + [`Path`] + `HeaderMap` + `Option<Json<..>>` extractors
//! axum would inject at request time. That's cheaper than binding a
//! Unix socket and issuing curls from the same process, and it
//! exercises the exact dispatch path the wire handler runs — the
//! difference is only header parsing / hyper framing, which is not
//! what G2 owns.
//!
//! # G3
//!
//! Every request the G3 daemon accepts requires a valid bearer token
//! naming a live grant that covers the target procedure's
//! `required_capability`. These tests mint a grant per fixture via
//! `mint_grant` (uses the CALL surface with the bootstrap-paradox
//! principal) and pass its id in an `Authorization: Bearer <uuid>`
//! header the same way `curl -H 'Authorization: Bearer $TOKEN'`
//! would. See `tests/auth.rs` for the auth-focused coverage.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use base64::Engine as _;
use http_body_util::BodyExt;
use serde_json::{json, Value as JsonValue};
use wasmos_daemon::procedures::call_procedure;
use wasmos_daemon::server::AppState;
use wasmos_runtime::bootstrap;

/// Build an [`AppState`] from a fresh `bootstrap::init` runtime. The
/// heavy lift — DuckDB open, projection registration, provider
/// enumeration, capability pinning — happens exactly once per test
/// function.
async fn fresh_state() -> AppState {
    let system = bootstrap::init()
        .await
        .expect("wasmos-runtime bootstrap must succeed in test env");
    AppState::new(system)
}

/// Consume an [`axum::Response`] into (status, JSON body). Panics on
/// non-JSON bodies — every handler in G2 emits a JSON envelope.
async fn read_json(resp: axum::response::Response) -> (StatusCode, JsonValue) {
    let status = resp.status();
    let body = resp
        .into_body()
        .collect()
        .await
        .expect("body collect")
        .to_bytes();
    let parsed: JsonValue = serde_json::from_slice(&body).unwrap_or_else(|e| {
        panic!(
            "response body not JSON ({e}): {}",
            String::from_utf8_lossy(&body)
        )
    });
    (status, parsed)
}

/// `wat::parse_str("(component)")` — the 10-byte minimum-viable
/// wasm-component the loader accepts through its bytes-branch.
fn tiny_component_b64() -> String {
    let bytes = wat::parse_str("(component)").expect("wat parses empty component");
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Mint a grant for `principal_wire` covering `capability` via the
/// authority's CALL surface. Runs as the bootstrap-paradox principal
/// (`service:wasmos-runtime`), which the authority blanket-permits
/// for `wasmos:capability-authority/*` capabilities, so no
/// pre-existing grant is required to bootstrap the fixture. Returns
/// the grant-id as a bearer-ready string.
fn mint_grant(state: &AppState, principal_wire: &str, capability: &str) -> String {
    use wasmos_sql_types::procedures::{InvocationContext, ProcedureResult};
    use wasmos_sql_types::Value;

    let ctx = InvocationContext {
        principal: "service:wasmos-runtime".into(),
        capabilities: vec!["wasmos:capability-authority/admin".into()],
        correlation_id: "test-mint".into(),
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

/// Build a `Bearer <token>` header map matching what a curl -H would
/// send.
fn bearer(token: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(
        axum::http::header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    h
}

/// Fire the handler with the given FQN + `{"args": [...]}` body and a
/// bearer token whose grant covers `capability`. The mint is done
/// inline so each test is self-contained.
async fn call_with_cap(
    state: AppState,
    name: &str,
    capability: &str,
    args: Vec<JsonValue>,
) -> (StatusCode, JsonValue) {
    let token = mint_grant(&state, "user:test-caller", capability);
    let body = axum::body::Bytes::from(
        serde_json::to_vec(&json!({ "args": args })).expect("serialize call body"),
    );
    let resp = call_procedure(
        State(state),
        Path(name.to_string()),
        bearer(&token),
        body,
    )
    .await
    .into_response();
    read_json(resp).await
}

// ---------------------------------------------------------------------
// Envelope shape — `list()` on a fresh registry returns an `ok`
// envelope carrying an empty array. Same shape SqlService's
// procedure_result_to_query_result produces via `ProcedureResult::Rows`.
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_list_on_fresh_registry_returns_ok_empty_array() {
    let state = fresh_state().await;
    let (status, body) = call_with_cap(
        state,
        "wasmos.components.list",
        "wasmos:component-manager/read",
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body, json!({ "ok": [] }));
}

// ---------------------------------------------------------------------
// Lifecycle — load → list → stop end-to-end. Proves the handler
// actually drives the ComponentManager's registry through the
// SqlService dispatch layer, not just parses arguments.
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_load_then_list_shows_the_new_component() {
    let state = fresh_state().await;

    // 1. Load a real component — bytes-branch of the loader accepts
    //    base64 through `Value::String`. Requires a token for the
    //    `load` capability, which is distinct from `read`.
    let (status, body) = call_with_cap(
        state.clone(),
        "wasmos.components.load",
        "wasmos:component-manager/load",
        vec![
            json!("demo"),
            json!(tiny_component_b64()),
            json!("{}"),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "load body: {body}");

    // Envelope shape: `{"ok": ["<uuid-v7>"]}` — Rows(vec![String(id)])
    // renders as a one-element array under the `ok` key.
    let arr = body
        .get("ok")
        .and_then(JsonValue::as_array)
        .expect("ok is array");
    assert_eq!(arr.len(), 1, "load returns one scalar");
    let handle = arr[0].as_str().expect("handle is string").to_owned();
    assert_eq!(handle.len(), 36, "uuid string: {handle}");

    // 2. List — the row must reference the fabricated handle. Since
    //    the handler unwraps `Value::Json` cells, each row is a real
    //    JSON object, not a doubly-quoted string. Uses the `read`
    //    capability — one token per capability per the G3 model.
    let (status, body) = call_with_cap(
        state.clone(),
        "wasmos.components.list",
        "wasmos:component-manager/read",
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "list body: {body}");
    let rows = body
        .get("ok")
        .and_then(JsonValue::as_array)
        .expect("ok is array");
    assert_eq!(rows.len(), 1, "one component loaded");
    let row = &rows[0];
    assert_eq!(row.get("id").and_then(JsonValue::as_str), Some(handle.as_str()));
    assert_eq!(row.get("name").and_then(JsonValue::as_str), Some("demo"));
}

// ---------------------------------------------------------------------
// Unknown procedure → 404 with a stable envelope shape. Prevents a
// caller from having to string-search the message for "not found".
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_unknown_procedure_returns_404_not_found_envelope() {
    let state = fresh_state().await;
    // Bearer is present but the target procedure doesn't exist —
    // the handler surfaces `NotFound` before running the scope
    // check so this reports 404 rather than 403. See the handler's
    // "procedure lookup before auth-scope" ordering note.
    let token = mint_grant(
        &state,
        "user:test-caller",
        "wasmos:component-manager/read",
    );
    let resp = call_procedure(
        State(state),
        Path("wasmos.components.nope".into()),
        bearer(&token),
        axum::body::Bytes::from_static(b"{\"args\":[]}"),
    )
    .await
    .into_response();
    let (status, body) = read_json(resp).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body.get("error").and_then(|e| e.get("code")).and_then(JsonValue::as_str),
        Some("not-found")
    );
}

// ---------------------------------------------------------------------
// Malformed FQN (no schema) → 400 with a `bad-request` code, before
// any dispatch fires.
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_bare_name_without_schema_returns_400_bad_request() {
    let state = fresh_state().await;
    let resp = call_procedure(
        State(state),
        Path("bare-name".into()),
        // No auth needed — the FQN parse rejects before auth runs.
        HeaderMap::new(),
        axum::body::Bytes::from_static(b"{\"args\":[]}"),
    )
    .await
    .into_response();
    let (status, body) = read_json(resp).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body.get("error").and_then(|e| e.get("code")).and_then(JsonValue::as_str),
        Some("bad-request")
    );
}

// ---------------------------------------------------------------------
// Invalid argument shape — `load` expects three string arguments; a
// caller that passes two must land on the InvalidArgument path (HTTP
// 400 with the `invalid-argument` code). Confirms the daemon does NOT
// swallow provider-side arg-decode errors as `bad-request`.
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_load_with_wrong_arity_surfaces_invalid_argument() {
    let state = fresh_state().await;
    let (status, body) = call_with_cap(
        state,
        "wasmos.components.load",
        "wasmos:component-manager/load",
        vec![json!("only-name")],
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body.get("error").and_then(|e| e.get("code")).and_then(JsonValue::as_str),
        Some("invalid-argument")
    );
}
