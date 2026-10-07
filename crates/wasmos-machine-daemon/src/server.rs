//! Axum router over UDS. Three endpoints — see `wire` for schemas.
//!
//! The daemon does no auth beyond unix-domain socket peer
//! credentials: the socket lives under the state root and is
//! only writable by its owner. If the host's user model does
//! not already protect state_root, that is a wasmmachine
//! problem, not a daemon problem.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};

use crate::manager::Manager;
use crate::wire::{
    DaemonError, DaemonMeta, MachineState, RealizeRequest,
    StartCapabilityRequest, SCHEMA_VERSION,
};

pub struct ServerState {
    pub manager: Arc<Manager>,
    pub daemon_pid: i32,
    pub state_root_display: String,
    pub started_at_unix: u64,
}

pub fn router(state: Arc<ServerState>) -> Router {
    Router::new()
        .route("/_meta", get(get_meta))
        .route("/machines/{urn}/realize", post(post_realize))
        .route("/machines/{urn}", get(get_machine))
        .route(
            "/machines/{urn}/capabilities/{cap}/start",
            post(post_start_capability),
        )
        .route(
            "/machines/{urn}/capabilities/{cap}",
            get(get_capability),
        )
        .with_state(state)
}

async fn get_meta(State(state): State<Arc<ServerState>>) -> Json<DaemonMeta> {
    Json(DaemonMeta {
        schema: SCHEMA_VERSION.to_string(),
        daemon_pid: state.daemon_pid,
        state_root: state.state_root_display.clone(),
        platform: std::env::consts::OS.to_string(),
        started_at_unix: state.started_at_unix,
    })
}

async fn post_realize(
    State(state): State<Arc<ServerState>>,
    Path(urn): Path<String>,
    body: Option<Json<RealizeRequest>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let durable = req.machine_durable_dir.as_deref().map(std::path::Path::new);
    match state.manager.realize(&urn, durable).await {
        Ok(ms) => (StatusCode::OK, Json(ms)).into_response(),
        Err(e) => err_response(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn get_machine(
    State(state): State<Arc<ServerState>>,
    Path(urn): Path<String>,
) -> Response {
    match state.manager.observe(&urn).await {
        Some(ms) => (StatusCode::OK, Json(ms)).into_response(),
        None => err_response(
            StatusCode::NOT_FOUND,
            format!("no live realization for '{urn}'"),
        ),
    }
}

async fn post_start_capability(
    State(state): State<Arc<ServerState>>,
    Path((urn, cap)): Path<(String, String)>,
    Json(req): Json<StartCapabilityRequest>,
) -> Response {
    let artifact = std::path::Path::new(&req.artifact_path);
    match state
        .manager
        .start_capability(&urn, &cap, artifact)
        .await
    {
        Ok(cs) => (StatusCode::OK, Json(cs)).into_response(),
        Err(e) => err_response(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn get_capability(
    State(state): State<Arc<ServerState>>,
    Path((urn, cap)): Path<(String, String)>,
) -> Response {
    match state.manager.observe_capability(&urn, &cap).await {
        Some(cs) => (StatusCode::OK, Json(cs)).into_response(),
        None => err_response(
            StatusCode::NOT_FOUND,
            format!("no capability '{cap}' in realization of '{urn}'"),
        ),
    }
}

fn err_response(status: StatusCode, message: String) -> Response {
    (
        status,
        Json(DaemonError {
            message,
            substrate_gap: None,
        }),
    )
        .into_response()
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// Keep MachineState referenced so the module compiles cleanly
// against unused-import lints when axum re-exports move around.
#[allow(dead_code)]
const _: fn() -> Option<MachineState> = || None;
