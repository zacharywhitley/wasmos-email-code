//! Control plane HTTP API.

use axum::{extract::State, http::StatusCode, response::Json, routing::{get, post}, Router};
use tower_http::cors::CorsLayer;
use serde_json::{json, Value};
use webauthn_rs::prelude::*;

use crate::auth::{now_ms, AuthState, AuthedPrincipal, PendingAuthentication, PendingRegistration};
use crate::consent_http;
use crate::consent_ws;
use crate::ControlState;
use webmachine_types::admission::StartRequest;
use webmachine_types::execution::HostCapacity;

pub fn router(state: ControlState) -> Router {
    let cors = CorsLayer::permissive();

    Router::new()
        .route("/v1/machines/admit", post(admit_machine))
        .route("/v1/machines/schedule", post(schedule_machine))
        .route("/v1/hosts", get(list_hosts))
        .route("/v1/hosts/register", post(register_host))
        .route("/v1/hosts/capacity", post(update_capacity))
        .route("/v1/auth/register/begin", post(auth_register_begin))
        .route("/v1/auth/register/finish", post(auth_register_finish))
        .route("/v1/auth/assert/begin", post(auth_assert_begin))
        .route("/v1/auth/assert/finish", post(auth_assert_finish))
        .route("/v1/consent/ws", get(consent_ws::consent_ws_upgrade))
        .route("/v1/consent/request", post(consent_http::consent_request))
        .route("/v1/consent/status", get(consent_status))
        .route("/health", get(health))
        .layer(cors)
        .with_state(state)
}

fn require_auth(state: &ControlState) -> Result<&std::sync::Arc<AuthState>, (StatusCode, Json<Value>)> {
    state.auth.as_ref().ok_or_else(||
        (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": "webauthn not configured on this controld"}))))
}

fn err(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({"error": msg.into()})))
}

// ================================================================
// WebAuthn auth endpoints
// ================================================================

#[derive(serde::Deserialize)]
struct UsernameOnly {
    username: String,
}

#[derive(serde::Serialize)]
struct RegisterBeginResponse {
    reg_challenge_id: String,
    challenge: CreationChallengeResponse,
}

async fn auth_register_begin(
    State(state): State<ControlState>,
    Json(body): Json<UsernameOnly>,
) -> Result<Json<RegisterBeginResponse>, (StatusCode, Json<Value>)> {
    let auth = require_auth(&state)?;
    let user_uuid = Uuid::new_v4();
    let exclude = auth.credentials.lock().await
        .get(&body.username)
        .map(|passkeys| passkeys.iter().map(|p| p.cred_id().clone()).collect::<Vec<_>>());
    let (ccr, reg_state) = auth.webauthn
        .start_passkey_registration(user_uuid, &body.username, &body.username, exclude)
        .map_err(|e| err(StatusCode::BAD_REQUEST, format!("start_passkey_registration: {}", e)))?;

    let reg_challenge_id = uuid::Uuid::new_v4().to_string();
    auth.reg_states.lock().await.insert(reg_challenge_id.clone(), PendingRegistration {
        username: body.username.clone(),
        user_uuid,
        state: reg_state,
    });
    Ok(Json(RegisterBeginResponse { reg_challenge_id, challenge: ccr }))
}

#[derive(serde::Deserialize)]
struct RegisterFinishRequest {
    reg_challenge_id: String,
    credential: RegisterPublicKeyCredential,
}

async fn auth_register_finish(
    State(state): State<ControlState>,
    Json(body): Json<RegisterFinishRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let auth = require_auth(&state)?;
    let pending = auth.reg_states.lock().await.remove(&body.reg_challenge_id)
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "unknown or expired reg_challenge_id"))?;
    let passkey = auth.webauthn
        .finish_passkey_registration(&body.credential, &pending.state)
        .map_err(|e| err(StatusCode::BAD_REQUEST, format!("finish_passkey_registration: {}", e)))?;

    auth.credentials.lock().await
        .entry(pending.username.clone())
        .or_default()
        .push(passkey);

    Ok(Json(json!({"status": "registered", "username": pending.username})))
}

#[derive(serde::Serialize)]
struct AssertBeginResponse {
    auth_challenge_id: String,
    challenge: RequestChallengeResponse,
}

async fn auth_assert_begin(
    State(state): State<ControlState>,
    Json(body): Json<UsernameOnly>,
) -> Result<Json<AssertBeginResponse>, (StatusCode, Json<Value>)> {
    let auth = require_auth(&state)?;
    let passkeys = auth.credentials.lock().await
        .get(&body.username)
        .cloned()
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "no credentials for username"))?;
    if passkeys.is_empty() {
        return Err(err(StatusCode::NOT_FOUND, "no credentials for username"));
    }
    let (rcr, auth_state) = auth.webauthn
        .start_passkey_authentication(&passkeys)
        .map_err(|e| err(StatusCode::BAD_REQUEST, format!("start_passkey_authentication: {}", e)))?;

    let auth_challenge_id = uuid::Uuid::new_v4().to_string();
    auth.auth_states.lock().await.insert(auth_challenge_id.clone(), PendingAuthentication {
        username: body.username.clone(),
        state: auth_state,
    });
    Ok(Json(AssertBeginResponse { auth_challenge_id, challenge: rcr }))
}

#[derive(serde::Deserialize)]
struct AssertFinishRequest {
    auth_challenge_id: String,
    credential: PublicKeyCredential,
}

#[derive(serde::Serialize)]
struct AssertFinishResponse {
    session_token: String,
    expires_at_ms: u64,
    principal_id: String,
}

async fn auth_assert_finish(
    State(state): State<ControlState>,
    Json(body): Json<AssertFinishRequest>,
) -> Result<Json<AssertFinishResponse>, (StatusCode, Json<Value>)> {
    let auth = require_auth(&state)?;
    let pending = auth.auth_states.lock().await.remove(&body.auth_challenge_id)
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "unknown or expired auth_challenge_id"))?;
    let result = auth.webauthn
        .finish_passkey_authentication(&body.credential, &pending.state)
        .map_err(|e| err(StatusCode::UNAUTHORIZED, format!("finish_passkey_authentication: {}", e)))?;

    // Update counter / backup state on the matched credential.
    if let Some(passkeys) = auth.credentials.lock().await.get_mut(&pending.username) {
        for pk in passkeys.iter_mut() {
            let _ = pk.update_credential(&result);
        }
    }

    let credential_id = base64_url_encode(result.cred_id().as_ref());
    let (session_id, principal) = auth
        .mint_session(&pending.username, Some(credential_id), now_ms())
        .await;
    Ok(Json(AssertFinishResponse {
        session_token: session_id.as_str().to_string(),
        expires_at_ms: principal.expires_at_ms,
        principal_id: principal.id.as_str().to_string(),
    }))
}

fn base64_url_encode(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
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
    // Optional shared-secret registration for the execd→controld
    // `/v1/consent/request` endpoint. When the caller supplies
    // `execd_auth_token`, controld records `(host_id → token)` so the
    // `ExecHostPrincipal` extractor can validate future consent calls.
    let token_registered = if let Some(token) = body["execd_auth_token"].as_str() {
        consent_http::register_execd(&state, id, token).await;
        true
    } else {
        false
    };
    Json(json!({
        "registered": id,
        "execd_token_registered": token_registered,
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

/// Diagnostic — live tab count and pending-challenge count for the caller's
/// session. Frontend uses it to show a "consent bridge disconnected" banner.
async fn consent_status(
    State(state): State<ControlState>,
    AuthedPrincipal(principal): AuthedPrincipal,
) -> Json<Value> {
    let (live_tabs, pending) = state.consent.status_for(&principal.session_id).await;
    Json(json!({
        "session_id_short": principal.session_id.as_str().chars().take(8).collect::<String>(),
        "live_tabs": live_tabs,
        "pending_challenges": pending,
        "heartbeat_secs": consent_ws::HEARTBEAT_SECS,
        "default_timeout_secs": state.consent.default_timeout_secs,
    }))
}
