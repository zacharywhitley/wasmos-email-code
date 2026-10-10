//! Control plane HTTP API.

use axum::{
    extract::State,
    http::StatusCode,
    response::Json,
    routing::{get, post},
    Router,
};
use serde_json::{json, Value};
use tower_http::cors::CorsLayer;

use crate::auth::AuthedPrincipal;
use crate::ControlState;
use webmachine_types::admission::StartRequest;
use webmachine_types::execution::HostCapacity;

#[cfg(feature = "smol")]
use smol_realizer::{SmolDeploySpec, SmolError, SmolMachineHandle};

pub fn router(state: ControlState) -> Router {
    let cors = CorsLayer::permissive();

    #[allow(unused_mut)]
    let mut router = Router::new()
        .route("/v1/machines/admit", post(admit_machine))
        .route("/v1/machines/schedule", post(schedule_machine))
        .route("/v1/hosts", get(list_hosts))
        .route("/v1/hosts/register", post(register_host))
        .route("/v1/hosts/capacity", post(update_capacity))
        .route("/health", get(health));

    #[cfg(feature = "smol")]
    {
        router = router.route("/v1/machines/smol", post(deploy_smol));
    }

    // Passkey ceremony sub-router — only mounted when auth is
    // configured. Dev mode (state.auth == None) leaves `/v1/auth/*`
    // unrouted so requests 404 loudly instead of masquerading as
    // successful ceremony calls against a permissive backend.
    if state.auth.is_some() {
        router = router.nest("/v1/auth", passkey_server::router::<ControlState>());
    }

    router.layer(cors).with_state(state)
}

async fn admit_machine(
    State(state): State<ControlState>,
    AuthedPrincipal(principal): AuthedPrincipal,
    Json(req): Json<StartRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let caller = principal.id.as_str();
    let session_id = principal.session_id.as_str();
    let mut ctrl = state.admission.lock().await;
    match ctrl.admit(&req, Some(caller), Some(session_id), &state.signing_key) {
        Ok(exec_req) => Ok(Json(json!({
            "status": "admitted",
            "machine_id": exec_req.machine_id,
            "caller": caller,
            "execution_request": exec_req,
        }))),
        Err(e) => Err((StatusCode::FORBIDDEN, Json(json!({"error": e})))),
    }
}

async fn schedule_machine(
    State(state): State<ControlState>,
    AuthedPrincipal(principal): AuthedPrincipal,
    Json(req): Json<StartRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let caller = principal.id.as_str().to_string();
    let session_id = principal.session_id.as_str().to_string();
    // Admit
    let exec_req = {
        let mut ctrl = state.admission.lock().await;
        ctrl.admit(&req, Some(&caller), Some(&session_id), &state.signing_key)
            .map_err(|e| (StatusCode::FORBIDDEN, Json(json!({"error": e}))))?
    };

    // Place
    let placement = state.placement.lock().await;
    let (host_id, host_endpoint) = placement.select_host(&exec_req)
        .ok_or_else(|| (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": "no available execution host"}))))?;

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
                "caller": caller,
                "cell": body,
            })))
        }
        Err(e) => Err((StatusCode::BAD_GATEWAY, Json(json!({"error": format!("execd: {}", e)})))),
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
    AuthedPrincipal(_principal): AuthedPrincipal,
    Json(body): Json<Value>,
) -> Json<Value> {
    let id = body["id"].as_str().unwrap_or("unknown");
    let endpoint = body["endpoint"].as_str().unwrap_or("");
    {
        let mut placement = state.placement.lock().await;
        placement.register_host(id, endpoint);
    }
    Json(json!({
        "registered": id,
    }))
}

async fn update_capacity(
    State(state): State<ControlState>,
    AuthedPrincipal(_principal): AuthedPrincipal,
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

// -----------------------------------------------------------------------------
// POST /v1/machines/smol — deploy a sealed MachineSpec onto smolfleet.
//
// The body is a SmolDeploySpec (defined in smol-realizer) carrying the
// registry reference, resources, env, and optional pack path. The handler
// dispatches to `smol_realizer::deploy` which drives the smolmachines SDK
// under the hood. Authentication rides on the normal AuthedPrincipal flow;
// no extra admission step beyond the authenticated principal — the smol
// control plane applies its own admission against the SMOL_CLOUD_TOKEN
// scopes.
// -----------------------------------------------------------------------------

#[cfg(feature = "smol")]
async fn deploy_smol(
    State(_state): State<ControlState>,
    AuthedPrincipal(_principal): AuthedPrincipal,
    Json(spec): Json<SmolDeploySpec>,
) -> Result<Json<SmolMachineHandle>, (StatusCode, Json<Value>)> {
    smol_realizer::deploy(spec).await.map(Json).map_err(|e| {
        let (code, msg) = match &e {
            SmolError::InvalidReference(_) | SmolError::PackNotFound(_) => {
                (StatusCode::BAD_REQUEST, e.to_string())
            }
            SmolError::NotYetImplemented => {
                (StatusCode::NOT_IMPLEMENTED, e.to_string())
            }
            SmolError::Sdk(_) | SmolError::PackPublish(_) => {
                (StatusCode::BAD_GATEWAY, e.to_string())
            }
        };
        (code, Json(json!({"error": msg})))
    })
}
