//! WebAuthn (FIDO2) authentication for controld.
//!
//! Doctrine:
//!   - AuthState is optional — when config.webauthn is None, controld runs
//!     in permissive dev mode and every route is open.
//!   - When Some, `/v1/auth/*` mints sessions; every other `/v1/*` route
//!     requires a bearer session token via the `Principal` axum extractor.
//!   - Sessions and pending-challenge state are in-memory only for the MVP;
//!     credential persistence is a follow-up (write-behind to `data_dir`).

use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;

use axum::extract::FromRequestParts;
use axum::http::{header::AUTHORIZATION, request::Parts, StatusCode};
use axum::response::Json;
use serde_json::{json, Value};
use webauthn_rs::prelude::*;
use webmachine_types::principal::{Principal, PrincipalId, SessionId};

use crate::config::WebauthnConfig;
use crate::ControlState;

/// Application user identifier (the "handle" WebAuthn attributes credentials to).
///
/// For the MVP this is the username the client passed to /register/begin.
/// A production deployment maps this to a stable id from an identity provider.
pub type UserId = String;

/// Server-side handle for a pending registration ceremony.
pub type RegChallengeId = String;

/// Server-side handle for a pending assertion ceremony.
pub type AuthChallengeId = String;

/// Hook fired when a session is revoked. Registered at startup by whoever
/// cares (currently the UserConsent WebSocket registry, so live browser
/// sockets for the revoked session can be closed and pending challenges
/// drained). Kept as a callback rather than a hard dep so `AuthState` does
/// not have to know about `ConsentRegistry`.
pub type RevocationHook = Arc<dyn Fn(SessionId) + Send + Sync>;

/// AuthState is the shared, mutable authentication state on controld.
pub struct AuthState {
    pub webauthn: Webauthn,
    pub session_ttl_secs: u64,
    pub sessions: Mutex<HashMap<SessionId, Principal>>,
    pub credentials: Mutex<HashMap<UserId, Vec<Passkey>>>,
    pub reg_states: Mutex<HashMap<RegChallengeId, PendingRegistration>>,
    pub auth_states: Mutex<HashMap<AuthChallengeId, PendingAuthentication>>,
    /// Callback fired on `revoke()`; wired at startup so the consent
    /// registry can close browser sockets for the revoked session.
    pub revocation_hook: Mutex<Option<RevocationHook>>,
}

pub struct PendingRegistration {
    pub username: UserId,
    pub user_uuid: Uuid,
    pub state: PasskeyRegistration,
}

pub struct PendingAuthentication {
    pub username: UserId,
    pub state: PasskeyAuthentication,
}

impl AuthState {
    /// Build AuthState from the WebauthnConfig. Fails if RP config is invalid
    /// (bad origin, empty rp_id, etc.).
    pub fn build(cfg: &WebauthnConfig) -> Result<Arc<Self>, String> {
        let rp_origin = url::Url::parse(&cfg.rp_origin)
            .map_err(|e| format!("invalid rp_origin '{}': {}", cfg.rp_origin, e))?;
        let webauthn = WebauthnBuilder::new(&cfg.rp_id, &rp_origin)
            .map_err(|e| format!("webauthn builder: {}", e))?
            .rp_name(&cfg.rp_name)
            .build()
            .map_err(|e| format!("webauthn build: {}", e))?;
        Ok(Arc::new(Self {
            webauthn,
            session_ttl_secs: cfg.session_ttl_secs,
            sessions: Mutex::new(HashMap::new()),
            credentials: Mutex::new(HashMap::new()),
            reg_states: Mutex::new(HashMap::new()),
            auth_states: Mutex::new(HashMap::new()),
            revocation_hook: Mutex::new(None),
        }))
    }

    /// Install (or replace) the revocation hook. Called once at startup from
    /// `main.rs` after `ConsentRegistry` exists.
    pub async fn install_revocation_hook(&self, hook: RevocationHook) {
        *self.revocation_hook.lock().await = Some(hook);
    }

    /// Mint a new session for `username` (already authenticated via WebAuthn).
    /// Returns the session token; caller stores it in the sessions table.
    pub async fn mint_session(&self, username: &str, credential_id: Option<String>, now_ms: u64) -> (SessionId, Principal) {
        let token = random_token();
        let session_id = SessionId::new(token);
        let principal = Principal {
            id: PrincipalId::new(username),
            session_id: session_id.clone(),
            expires_at_ms: now_ms + self.session_ttl_secs * 1000,
            credential_id,
        };
        self.sessions.lock().await.insert(session_id.clone(), principal.clone());
        (session_id, principal)
    }

    /// Look up a session; returns None if missing, expired, or revoked.
    pub async fn lookup_session(&self, token: &str, now_ms: u64) -> Option<Principal> {
        let sid = SessionId::new(token);
        let sessions = self.sessions.lock().await;
        let p = sessions.get(&sid)?;
        if p.is_expired(now_ms) {
            return None;
        }
        Some(p.clone())
    }

    /// Explicitly revoke a session. Fires the revocation hook so the
    /// consent registry can close live browser sockets and drain pending
    /// challenges with `WebauthnError::SessionRevoked`.
    pub async fn revoke(&self, token: &str) -> bool {
        let sid = SessionId::new(token);
        let removed = self.sessions.lock().await.remove(&sid).is_some();
        if removed {
            let hook = self.revocation_hook.lock().await.clone();
            if let Some(hook) = hook {
                hook(sid);
            }
        }
        removed
    }
}

/// Cryptographically-random 256-bit token, base64url-encoded (43 chars).
fn random_token() -> String {
    use base64::Engine;
    use rand_core::RngCore;
    let mut buf = [0u8; 32];
    rand_core::OsRng.fill_bytes(&mut buf);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The "principal" identity axum can inject into gated handlers. Populated from
/// a `Authorization: Bearer <session>` header via lookup on `ControlState.auth`.
///
/// When `ControlState.auth` is `None` (dev mode), the extractor returns a
/// synthetic `dev` principal so gated handlers keep working without WebAuthn
/// configuration. That is why binding the extractor is safe on every gated route
/// regardless of deployment mode.
pub struct AuthedPrincipal(pub Principal);

impl FromRequestParts<ControlState> for AuthedPrincipal {
    type Rejection = (StatusCode, Json<Value>);

    async fn from_request_parts(parts: &mut Parts, state: &ControlState) -> Result<Self, Self::Rejection> {
        let Some(auth) = state.auth.as_ref() else {
            return Ok(AuthedPrincipal(Principal {
                id: PrincipalId::new("dev"),
                session_id: SessionId::new("-"),
                expires_at_ms: u64::MAX,
                credential_id: None,
            }));
        };
        let header = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "missing Authorization header"})),
            ))?;
        let token = header.strip_prefix("Bearer ").ok_or_else(|| (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "expected 'Bearer <token>'"})),
        ))?;
        let p = auth
            .lookup_session(token, now_ms())
            .await
            .ok_or_else(|| (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "invalid or expired session"})),
            ))?;
        Ok(AuthedPrincipal(p))
    }
}

/// Identity of an execd host calling into controld (typed distinctly from
/// `AuthedPrincipal` — an execd is not a user, so it must not resolve into
/// the user-session table). Populated from
/// `Authorization: Bearer <execd_registration_token>` + `X-Execd-Host-Id:
/// <host_id>`, both matched against `ControlState.exec_hosts`.
///
/// Dev-mode short-circuit: when `state.auth` is `None`, the extractor accepts
/// the request unconditionally and reports `host_id = "dev-execd"` (mirrors
/// `AuthedPrincipal`'s dev doctrine). Production deployments always run with
/// `state.auth = Some(_)` and every consent request must pass the two-header
/// check.
pub struct ExecHostPrincipal {
    pub host_id: String,
}

impl FromRequestParts<ControlState> for ExecHostPrincipal {
    type Rejection = (StatusCode, Json<Value>);

    async fn from_request_parts(parts: &mut Parts, state: &ControlState) -> Result<Self, Self::Rejection> {
        if state.auth.is_none() {
            let host_id = parts
                .headers
                .get("x-execd-host-id")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("dev-execd")
                .to_string();
            return Ok(ExecHostPrincipal { host_id });
        }
        let bearer = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "))
            .ok_or_else(|| (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "missing execd Bearer token"})),
            ))?
            .to_string();
        let host_id = parts
            .headers
            .get("x-execd-host-id")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "missing X-Execd-Host-Id header"})),
            ))?
            .to_string();
        let hosts = state.exec_hosts.lock().await;
        let expected = hosts.get(&host_id).cloned().ok_or_else(|| (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unknown execd host_id"})),
        ))?;
        if expected != bearer {
            return Err((
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "execd token mismatch"})),
            ));
        }
        Ok(ExecHostPrincipal { host_id })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev_config() -> WebauthnConfig {
        WebauthnConfig {
            rp_id: "localhost".into(),
            rp_origin: "http://localhost:9090".into(),
            rp_name: "WebMachine dev".into(),
            session_ttl_secs: 60,
            consent_timeout_secs: 60,
        }
    }

    #[tokio::test]
    async fn build_from_valid_config() {
        let s = AuthState::build(&dev_config()).unwrap();
        assert_eq!(s.session_ttl_secs, 60);
    }

    #[tokio::test]
    async fn mint_and_lookup_session() {
        let s = AuthState::build(&dev_config()).unwrap();
        let (sid, p) = s.mint_session("alice", Some("cred-1".into()), 1000).await;
        let looked = s.lookup_session(sid.as_str(), 1500).await.unwrap();
        assert_eq!(looked.id, p.id);
        assert_eq!(looked.credential_id.as_deref(), Some("cred-1"));
    }

    #[tokio::test]
    async fn expired_session_lookup_returns_none() {
        let s = AuthState::build(&dev_config()).unwrap();
        let (sid, _) = s.mint_session("alice", None, 1000).await;
        // Session TTL is 60s = 60_000ms, so 60_001ms past mint is expired.
        assert!(s.lookup_session(sid.as_str(), 1000 + 60_001).await.is_none());
    }

    #[tokio::test]
    async fn revoke_removes_session() {
        let s = AuthState::build(&dev_config()).unwrap();
        let (sid, _) = s.mint_session("alice", None, 1000).await;
        assert!(s.revoke(sid.as_str()).await);
        assert!(s.lookup_session(sid.as_str(), 1500).await.is_none());
    }

    #[tokio::test]
    async fn invalid_origin_rejected() {
        let bad = WebauthnConfig {
            rp_id: "localhost".into(),
            rp_origin: "not a url at all".into(),
            rp_name: "x".into(),
            session_ttl_secs: 60,
            consent_timeout_secs: 60,
        };
        assert!(AuthState::build(&bad).is_err());
    }
}
