//! Execution host HTTP API.
//!
//! Called by controld with signed execution requests.

use axum::{extract::{Path, State}, response::Json, routing::{get, post}, Router};
use tower_http::cors::CorsLayer;
use serde_json::{json, Value};

use crate::ExecState;
use wasmmachine_types::execution::ExecutionRequest;

pub fn router(state: ExecState) -> Router {
    let cors = CorsLayer::permissive();

    Router::new()
        .route("/v1/cells/prepare", post(prepare_cell))
        .route("/v1/cells/{id}/start", post(start_cell))
        .route("/v1/cells/{id}/stop", post(stop_cell))
        .route("/v1/cells/{id}/pause", post(pause_cell))
        .route("/v1/cells/{id}/resume", post(resume_cell))
        .route("/v1/cells/{id}", get(get_cell))
        .route("/v1/cells", get(list_cells))
        .route("/v1/capacity", get(capacity))
        .route("/health", get(health))
        .layer(cors)
        .with_state(state)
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
