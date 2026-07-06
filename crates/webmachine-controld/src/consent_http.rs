//! HTTP endpoint for execd → controld UserConsent broker requests.
//!
//! Task #22 follow-up: `POST /v1/consent/request`.
//!
//! Flow:
//!   1. `ExecHostPrincipal` extractor validates the calling execd via the
//!      shared bearer + `X-Execd-Host-Id` pair. Dev-mode (no `AuthState`)
//!      accepts unconditionally.
//!   2. Body is decoded (`ConsentRequestBody`).
//!   3. If auth is on, the body's `session_id` MUST resolve to a live,
//!      non-expired Principal in `AuthState.sessions`. Guards against a
//!      "bearer-of-marker" attack where a compromised execd tries to request
//!      consent on behalf of a session it was never given.
//!   4. The request is handed to `ConsentRegistry::request_user_consent`,
//!      which fans a `ConsentPrompt` out to every live browser tab of that
//!      session and awaits the first reply (or the ceremony deadline).
//!   5. `Ok(DelegatedAssertion)` → 200 body (matches the browser wire type
//!      so execd's HTTP client can decode it directly).
//!   6. Error variants map to distinct HTTP statuses + kebab-case bodies so
//!      the guest-facing `WebauthnError` variants remain distinguishable
//!      end-to-end (UserDeclined vs Timeout vs NoLiveBrowser vs …).

use axum::{extract::State, http::StatusCode, response::Json};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use webmachine_types::principal::SessionId;

use crate::auth::{now_ms, ExecHostPrincipal};
use crate::consent_ws::{
    AllowCredential, DelegatedAssertion as WireDelegatedAssertion, WebauthnError,
};
use crate::ControlState;

/// Wire body for `POST /v1/consent/request`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsentRequestBody {
    /// Opaque session token of the admitting principal — the same value
    /// used to open the consent WebSocket. Must resolve to a live session
    /// in controld's `AuthState` when auth is enabled.
    pub session_id: String,
    pub machine_id: String,
    pub relying_party: String,
    pub allowed_origins: Vec<String>,
    /// Base64url-encoded 32-byte challenge.
    pub challenge: String,
    /// The Origin the browser must reflect back in clientDataJSON.
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_credentials: Option<Vec<AllowCredential>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_verification: Option<String>,
}

/// Uniform error body shape. `kind` is kebab-case (`no_live_browser`,
/// `user_declined`, `timeout`, `session_revoked`, `broker_error`).
#[derive(Debug, Clone, Serialize)]
pub struct ConsentErrorBody {
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

/// axum handler.
pub async fn consent_request(
    State(state): State<ControlState>,
    _host: ExecHostPrincipal,
    Json(body): Json<ConsentRequestBody>,
) -> Result<Json<WireDelegatedAssertion>, (StatusCode, Json<Value>)> {
    // Anti-spoof gate: the body's session_id must correspond to a live
    // session controld actually admitted (skipped in dev mode).
    if let Some(auth) = state.auth.as_ref() {
        if auth.lookup_session(&body.session_id, now_ms()).await.is_none() {
            let body = ConsentErrorBody {
                kind: "session_revoked",
                detail: None,
                session_id: Some(body.session_id.clone()),
            };
            return Err((StatusCode::GONE, Json(serde_json::to_value(body).unwrap())));
        }
    }

    let outcome = state
        .consent
        .request_user_consent(
            SessionId::new(body.session_id.clone()),
            body.machine_id,
            body.relying_party,
            body.allowed_origins,
            body.challenge,
            body.purpose,
            body.allow_credentials,
            body.user_verification,
        )
        .await;

    match outcome {
        Ok(assertion) => Ok(Json(assertion)),
        Err(err) => Err(map_webauthn_error(err)),
    }
}

/// Convert a `consent_ws::WebauthnError` into an HTTP status + JSON body.
fn map_webauthn_error(err: WebauthnError) -> (StatusCode, Json<Value>) {
    fn body(kind: &'static str, detail: Option<String>, session_id: Option<String>) -> Json<Value> {
        Json(serde_json::to_value(ConsentErrorBody { kind, detail, session_id }).unwrap())
    }
    match err {
        WebauthnError::BrokerError { detail } => {
            // The "no browser attached" variant is semantically an upstream
            // dependency (the browser tab) being missing; 424 rather than a
            // generic 502 keeps guests able to distinguish
            // `NoLiveBrowser` from any other broker failure.
            if detail.contains("no browser") {
                (
                    StatusCode::FAILED_DEPENDENCY,
                    body("no_live_browser", Some(detail), None),
                )
            } else {
                (StatusCode::BAD_GATEWAY, body("broker_error", Some(detail), None))
            }
        }
        WebauthnError::UserDeclined => (
            StatusCode::FORBIDDEN,
            body("user_declined", None, None),
        ),
        WebauthnError::Timeout => (
            StatusCode::REQUEST_TIMEOUT,
            body("timeout", None, None),
        ),
        WebauthnError::SessionRevoked { session_id } => (
            StatusCode::GONE,
            body("session_revoked", None, Some(session_id)),
        ),
    }
}

/// Public helper used by the `/v1/hosts/register` handler — extend the
/// exec-host registry with a new host_id → shared secret entry.
pub async fn register_execd(state: &ControlState, host_id: &str, token: &str) {
    let mut hosts = state.exec_hosts.lock().await;
    hosts.insert(host_id.to_string(), token.to_string());
}

#[allow(dead_code)]
pub(crate) fn _ensure_json_error_shape() {
    // Compile-time reminder: whenever WebauthnError gains a new variant,
    // extend `map_webauthn_error` above. Kept as a no-op fn so a
    // `#[non_exhaustive]` match check would surface here first.
    let _ = json!({"error": "n/a"});
}
