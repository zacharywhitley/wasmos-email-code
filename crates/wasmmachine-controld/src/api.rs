//! Control plane HTTP API.

use axum::{extract::State, response::Json, routing::{get, post}, Router};
use tower_http::cors::CorsLayer;
use serde_json::{json, Value};

use crate::ControlState;
use wasmmachine_types::admission::StartRequest;
use wasmmachine_types::execution::HostCapacity;

pub fn router(state: ControlState) -> Router {
    let cors = CorsLayer::permissive();

    Router::new()
        .route("/v1/machines/admit", post(admit_machine))
        .route("/v1/machines/schedule", post(schedule_machine))
        .route("/v1/hosts", get(list_hosts))
        .route("/v1/hosts/register", post(register_host))
        .route("/v1/hosts/capacity", post(update_capacity))
        .route("/health", get(health))
        .layer(cors)
        .with_state(state)
}

async fn admit_machine(
    State(state): State<ControlState>,
    Json(req): Json<StartRequest>,
) -> Result<Json<Value>, (axum::http::StatusCode, Json<Value>)> {
    let mut ctrl = state.admission.lock().await;
    match ctrl.admit(&req) {
        Ok(exec_req) => Ok(Json(json!({
            "status": "admitted",
            "machine_id": exec_req.machine_id,
            "execution_request": exec_req,
        }))),
        Err(e) => Err((axum::http::StatusCode::FORBIDDEN, Json(json!({"error": e})))),
    }
}

async fn schedule_machine(
    State(state): State<ControlState>,
    Json(req): Json<StartRequest>,
) -> Result<Json<Value>, (axum::http::StatusCode, Json<Value>)> {
    // Admit
    let exec_req = {
        let mut ctrl = state.admission.lock().await;
        ctrl.admit(&req).map_err(|e| (axum::http::StatusCode::FORBIDDEN, Json(json!({"error": e}))))?
    };

    // Place
    let placement = state.placement.lock().await;
    let (host_id, host_endpoint) = placement.select_host(&exec_req)
        .ok_or_else(|| (axum::http::StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": "no available execution host"}))))?;

    // Forward to execd
    let client = reqwest::Client::new();
    match client.post(format!("{}/v1/cells/prepare", host_endpoint))
        .json(&exec_req)
        .send().await
    {
        Ok(resp) => {
            let body: Value = resp.json().await.unwrap_or_default();
            Ok(Json(json!({
                "status": "scheduled",
                "host_id": host_id,
                "machine_id": exec_req.machine_id,
                "cell": body,
            })))
        }
        Err(e) => Err((axum::http::StatusCode::BAD_GATEWAY, Json(json!({"error": format!("execd: {}", e)})))),
    }
}

async fn list_hosts(State(state): State<ControlState>) -> Json<Value> {
    let placement = state.placement.lock().await;
    let hosts: Vec<Value> = placement.list_hosts().iter().map(|(id, ep, cap)| {
        json!({
            "id": id,
            "endpoint": ep,
            "capacity": cap,
        })
    }).collect();
    Json(json!(hosts))
}

async fn register_host(
    State(state): State<ControlState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let id = body["id"].as_str().unwrap_or("unknown");
    let endpoint = body["endpoint"].as_str().unwrap_or("");
    let mut placement = state.placement.lock().await;
    placement.register_host(id, endpoint);
    Json(json!({"registered": id}))
}

async fn update_capacity(
    State(state): State<ControlState>,
    Json(cap): Json<HostCapacity>,
) -> Json<Value> {
    let host_id = cap.host_id.clone();
    let mut placement = state.placement.lock().await;
    placement.update_capacity(&host_id, cap);
    Json(json!({"updated": true}))
}

async fn health() -> Json<Value> {
    Json(json!({"status": "ok", "role": "controld"}))
}
