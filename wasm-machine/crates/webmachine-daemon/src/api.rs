//! HTTP API — axum-based control plane.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Json,
    routing::{get, post, delete},
    Router,
};
use serde_json::{json, Value};

use crate::daemon::DaemonState;
use webmachine_types::admission::StartRequest;
use webmachine_types::transport::MachineTransportManifest;

pub fn router(state: DaemonState) -> Router {
    Router::new()
        // Machine lifecycle
        .route("/machines", post(start_machine))
        .route("/machines", get(list_machines))
        .route("/machines/{id}", get(get_machine))
        .route("/machines/{id}", delete(stop_machine))
        .route("/machines/{id}/events", get(get_events))
        // Transport
        .route("/transport/negotiate", post(transport_negotiate))
        .route("/transport/push/{digest}", post(transport_push))
        .route("/transport/admit", post(transport_admit))
        // Cache
        .route("/cache", get(cache_status))
        // Peers
        .route("/peers", get(list_peers))
        .route("/peers", post(add_peer))
        // Health
        .route("/health", get(health))
        .route("/daemon/status", get(daemon_status))
        .with_state(state)
}

// ---- Machine endpoints ----

async fn start_machine(
    State(state): State<DaemonState>,
    Json(req): Json<StartRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mut mgr = state.manager.lock().await;
    match mgr.start_machine(req).await {
        Ok(resp) => Ok(Json(json!({
            "instance_id": resp.instance_id,
            "machine_id": resp.machine_id,
            "status": resp.status,
        }))),
        Err(e) => Err((StatusCode::BAD_REQUEST, Json(json!({"error": e})))),
    }
}

async fn list_machines(State(state): State<DaemonState>) -> Json<Value> {
    let mgr = state.manager.lock().await;
    Json(json!(mgr.list()))
}

async fn get_machine(
    State(state): State<DaemonState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    let mgr = state.manager.lock().await;
    mgr.get(&id)
        .map(|info| Json(json!(info)))
        .ok_or(StatusCode::NOT_FOUND)
}

async fn stop_machine(
    State(state): State<DaemonState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mut mgr = state.manager.lock().await;
    match mgr.stop_machine(&id).await {
        Ok(()) => Ok(Json(json!({"stopped": id}))),
        Err(e) => Err((StatusCode::NOT_FOUND, Json(json!({"error": e})))),
    }
}

async fn get_events(
    State(state): State<DaemonState>,
    Path(id): Path<String>,
) -> Json<Value> {
    let mgr = state.manager.lock().await;
    let events: Vec<_> = mgr.events(&id);
    Json(json!(events))
}

// ---- Transport endpoints ----

async fn transport_negotiate(
    State(state): State<DaemonState>,
    Json(manifest): Json<MachineTransportManifest>,
) -> Json<Value> {
    let response = state.transport.negotiate(&manifest);
    Json(json!(response))
}

async fn transport_push(
    State(state): State<DaemonState>,
    Path(digest): Path<String>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    match state.transport.receive_blob(&digest, &body) {
        Ok(()) => Ok(Json(json!({"stored": digest}))),
        Err(e) => Err((StatusCode::BAD_REQUEST, Json(json!({"error": e})))),
    }
}

async fn transport_admit(
    State(state): State<DaemonState>,
    Json(manifest): Json<MachineTransportManifest>,
) -> Json<Value> {
    // Admission check on the incoming machine spec
    let outcome = webmachine_types::admission::admit(
        &StartRequest {
            spec: manifest.spec,
            restore_from: None,
            target: None,
        },
        &webmachine_types::admission::HostPolicy::local_dev(),
        0,
    );
    Json(json!(outcome))
}

// ---- Cache endpoints ----

async fn cache_status(State(state): State<DaemonState>) -> Json<Value> {
    Json(json!(state.cache.status()))
}

// ---- Peer endpoints ----

async fn list_peers(State(state): State<DaemonState>) -> Json<Value> {
    let registry = state.peers.lock().await;
    let peers: Vec<_> = registry.list().into_iter().cloned().collect();
    Json(json!(peers))
}

async fn add_peer(
    State(state): State<DaemonState>,
    Json(peer): Json<crate::peers::DaemonPeer>,
) -> Json<Value> {
    let mut registry = state.peers.lock().await;
    let id = peer.id.clone();
    registry.add(peer);
    Json(json!({"added": id}))
}

// ---- Health ----

async fn health() -> Json<Value> {
    Json(json!({"status": "ok"}))
}

async fn daemon_status(State(state): State<DaemonState>) -> Json<Value> {
    let mgr = state.manager.lock().await;
    let instances = mgr.list();
    Json(json!({
        "daemon_id": state.config.daemon.id,
        "listen": state.config.daemon.listen,
        "instances": instances.len(),
        "cache": state.cache.status(),
        "wireguard": state.config.wireguard.as_ref().map(|w| json!({
            "enabled": w.enabled,
            "address": w.address,
            "listen_port": w.listen_port,
        })),
    }))
}
