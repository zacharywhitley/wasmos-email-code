//! Execution host HTTP API.
//!
//! Called by controld with signed execution requests.

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Json},
    routing::{get, post},
    Router,
};
use tower_http::cors::CorsLayer;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::ExecState;
use webmachine_types::execution::ExecutionRequest;

pub fn router(state: ExecState) -> Router {
    let cors = CorsLayer::permissive();

    let mut router = Router::new()
        .route("/v1/cells/prepare", post(prepare_cell))
        .route("/v1/cells/{id}/start", post(start_cell))
        .route("/v1/cells/{id}/stop", post(stop_cell))
        .route("/v1/cells/{id}/pause", post(pause_cell))
        .route("/v1/cells/{id}/resume", post(resume_cell))
        .route("/v1/cells/{id}", get(get_cell))
        // Interactive cell stream protocol: write stdin to the pty master,
        // poll output (the bytes the tool writes) from an advancing offset.
        .route("/v1/cells/{id}/input", post(cell_input))
        .route("/v1/cells/{id}/output", get(cell_output))
        .route("/v1/cells", get(list_cells))
        .route("/v1/capacity", get(capacity))
        .route("/health", get(health));

    // Phase 3 Stage 3 — opt-in debug endpoint.  Config-gated: iff
    // `execution.debug_endpoint == true` the route is registered.
    // Otherwise the axum surface has no such route (404).  This
    // matches the "off by default in prod" contract from
    // phase3-isolation-design "operator_facing_config".
    if state.config.execution.debug_endpoint {
        router = router.route("/v1/cells/{id}/debug", get(cell_debug));
    }

    router.layer(cors).with_state(state)
}

async fn prepare_cell(
    State(state): State<ExecState>,
    Json(req): Json<ExecutionRequest>,
) -> Result<Json<Value>, (axum::http::StatusCode, Json<Value>)> {
    // TODO: verify signature from controld
    let mut mgr = state.cell_manager.lock().await;
    match mgr.prepare(&req).await {
        Ok(prepared) => {
            // Auto-start after prepare
            let cell_id = prepared.cell_id.clone();
            match mgr.start(&cell_id).await {
                Ok(started) => Ok(Json(json!({
                    "prepared": prepared,
                    "started": started,
                }))),
                Err(e) => Err((axum::http::StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e})))),
            }
        }
        Err(e) => Err((axum::http::StatusCode::TOO_MANY_REQUESTS, Json(json!({"error": e})))),
    }
}

async fn start_cell(
    State(state): State<ExecState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, Json<Value>)> {
    let mut mgr = state.cell_manager.lock().await;
    match mgr.start(&id).await {
        Ok(started) => Ok(Json(json!(started))),
        Err(e) => Err((axum::http::StatusCode::NOT_FOUND, Json(json!({"error": e})))),
    }
}

async fn stop_cell(
    State(state): State<ExecState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, Json<Value>)> {
    let mut mgr = state.cell_manager.lock().await;
    match mgr.stop(&id).await {
        Ok(()) => Ok(Json(json!({"stopped": id}))),
        Err(e) => Err((axum::http::StatusCode::NOT_FOUND, Json(json!({"error": e})))),
    }
}

async fn pause_cell(
    State(state): State<ExecState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, Json<Value>)> {
    let mut mgr = state.cell_manager.lock().await;
    match mgr.pause(&id).await {
        Ok(()) => Ok(Json(json!({"paused": id}))),
        Err(e) => Err((axum::http::StatusCode::NOT_FOUND, Json(json!({"error": e})))),
    }
}

async fn resume_cell(
    State(state): State<ExecState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (axum::http::StatusCode, Json<Value>)> {
    let mut mgr = state.cell_manager.lock().await;
    match mgr.resume(&id).await {
        Ok(()) => Ok(Json(json!({"resumed": id}))),
        Err(e) => Err((axum::http::StatusCode::NOT_FOUND, Json(json!({"error": e})))),
    }
}

async fn get_cell(
    State(state): State<ExecState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, axum::http::StatusCode> {
    let mgr = state.cell_manager.lock().await;
    mgr.get(&id).map(|info| Json(json!(info))).ok_or(axum::http::StatusCode::NOT_FOUND)
}

/// Deliver client input to an interactive cell's stdin (raw request body →
/// the pty master). The REPL reads it as typed keystrokes.
async fn cell_input(
    State(state): State<ExecState>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mgr = state.cell_manager.lock().await;
    match mgr.write_input(&id, &body) {
        Ok(n) => Ok(Json(json!({"written": n}))),
        Err(e) => Err((StatusCode::BAD_REQUEST, Json(json!({"error": e})))),
    }
}

#[derive(Deserialize)]
struct OutputQuery {
    #[serde(default)]
    from: usize,
}

/// Poll cell output starting at byte offset `from`. The new bytes are the raw
/// response body; `X-Cell-Total` is the new offset to poll from next and
/// `X-Cell-Exit` carries the exit code once the child has exited.
async fn cell_output(
    State(state): State<ExecState>,
    Path(id): Path<String>,
    Query(q): Query<OutputQuery>,
) -> Result<impl IntoResponse, (StatusCode, Json<Value>)> {
    let mut mgr = state.cell_manager.lock().await;
    let exit = mgr.poll_exit(&id);
    match mgr.read_output(&id, q.from) {
        Ok((data, total)) => {
            let mut headers = HeaderMap::new();
            // These parse() calls take always-ASCII payloads
            // ("application/octet-stream", stringified integers) that
            // are guaranteed valid HeaderValue bytes.  On the
            // impossible failure path, `?` bubbles a 500 rather than
            // panicking — the clippy gate forbids unwrap in the
            // hot-serving path.
            if let Ok(v) = "application/octet-stream".parse() {
                headers.insert(header::CONTENT_TYPE, v);
            }
            if let Ok(v) = total.to_string().parse() {
                headers.insert("X-Cell-Total", v);
            }
            if let Some(code) = exit {
                if let Ok(v) = code.to_string().parse() {
                    headers.insert("X-Cell-Exit", v);
                }
            }
            Ok((headers, data))
        }
        Err(e) => Err((StatusCode::NOT_FOUND, Json(json!({"error": e})))),
    }
}

async fn list_cells(State(state): State<ExecState>) -> Json<Value> {
    let mgr = state.cell_manager.lock().await;
    Json(json!(mgr.list()))
}

async fn capacity(State(state): State<ExecState>) -> Json<Value> {
    let mgr = state.cell_manager.lock().await;
    Json(json!(mgr.capacity()))
}

async fn health() -> Json<Value> {
    Json(json!({"status": "ok", "role": "execd"}))
}

#[derive(Deserialize, Default)]
struct DebugQuery {
    /// Include a formatted trap backtrace if the cell has one.  Passed
    /// through to [`crate::backend::CellBackend::debug_info`].  Falls
    /// back to `false` if absent.
    #[serde(default)]
    backtrace: u8,
}

/// GET /v1/cells/{id}/debug — Phase 3 Stage 3 debug endpoint.
///
/// Config-gated: registered iff
/// `ExecConfig.execution.debug_endpoint == true`.  Authenticated via
/// the existing `execd_auth_token` — the shared bearer secret the
/// controld ↔ execd control plane already uses.  No separate operator
/// token (see phase3-isolation-design "operator_facing_config").
///
/// Behavior:
///
/// * Missing / mismatched `Authorization: Bearer <token>` header when
///   `execd_auth_token` is set → 401.
/// * Unknown cell → 404.
/// * Otherwise: JSON body composed from CellInfo (with `stop_reason`
///   mirrored in) plus backend-specific fields from
///   `CellBackend::debug_info(?backtrace=1)`.
async fn cell_debug(
    State(state): State<ExecState>,
    Path(id): Path<String>,
    Query(q): Query<DebugQuery>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    // Auth gate: when execd_auth_token is set, require it as the
    // Bearer token.  Absent-token config means auth is off (dev mode).
    if let Some(expected) = state.config.execd_auth_token.as_deref() {
        let ok = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(|t| t == expected)
            .unwrap_or(false);
        if !ok {
            return Err((
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "missing or invalid Authorization Bearer token"})),
            ));
        }
    }
    let backtrace = q.backtrace != 0;
    let mgr = state.cell_manager.lock().await;
    mgr.debug(&id, backtrace)
        .map(Json)
        .ok_or((StatusCode::NOT_FOUND, Json(json!({"error": "cell not found"}))))
}
