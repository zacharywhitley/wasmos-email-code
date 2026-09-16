//! Passkey / bearer-session extractor for controld.
//!
//! Delegates the ceremony implementation to the `passkey-server` crate;
//! this module keeps only the controld-specific glue:
//!
//! * an `AuthedPrincipal` extractor that respects `state.auth.is_none()`
//!   as the dev-mode short circuit (synthetic `dev` principal), and
//!   otherwise walks `PasskeyState::lookup_session` for the bearer token
//!   in the `Authorization: Bearer ...` header.
//!
//! When `state.auth` is `Some(_)`, every gated `/v1/*` route requires a
//! session token minted by the passkey-server sub-router mounted at
//! `/v1/auth`. Dev mode remains available so `webmachine-controld`
//! stays usable without setting up a full passkey RP.

use axum::extract::FromRequestParts;
use axum::http::{header::AUTHORIZATION, request::Parts, StatusCode};
use axum::response::Json;
use serde_json::{json, Value};

// Re-exports from passkey-server so import sites elsewhere in the crate
// (and old integrations) keep using `webmachine_controld::auth::...`
// without dragging `passkey_server::` into every module.
pub use passkey_server::{
    now_ms, InMemorySessionBackend, PasskeyConfig, PasskeyState, Principal, PrincipalId,
    RevocationHook, SessionBackend, SessionId,
};

use crate::ControlState;

/// The "principal" identity axum injects into gated handlers. When
/// `ControlState.auth` is `Some(_)` the bearer token from the
/// `Authorization` header is resolved against `PasskeyState`; when
/// `None` (dev mode), a synthetic `dev` principal is handed to the
/// handler so gated routes keep working without a configured RP.
pub struct AuthedPrincipal(pub Principal);

impl FromRequestParts<ControlState> for AuthedPrincipal {
    type Rejection = (StatusCode, Json<Value>);

    async fn from_request_parts(
        parts: &mut Parts,
        state: &ControlState,
    ) -> Result<Self, Self::Rejection> {
        let Some(auth) = state.auth.as_ref() else {
            return Ok(AuthedPrincipal(Principal::new(
                "dev",
                "-",
                u64::MAX,
            )));
        };
        let header = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| {
                (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"error": "missing Authorization header"})),
                )
            })?;
        let token = header.strip_prefix("Bearer ").ok_or_else(|| {
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "expected 'Bearer <token>'"})),
            )
        })?;
        let p = auth
            .lookup_session(token, now_ms())
            .await
            .ok_or_else(|| {
                (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"error": "invalid or expired session"})),
                )
            })?;
        Ok(AuthedPrincipal(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn dev_config() -> PasskeyConfig {
        PasskeyConfig::new(
            "localhost",
            "http://localhost:9090",
            "WebMachine dev",
            60,
        )
    }

    #[tokio::test]
    async fn build_from_valid_config() {
        let backend = Arc::new(InMemorySessionBackend::new());
        let s = PasskeyState::build(&dev_config(), backend).unwrap();
        assert_eq!(s.session_ttl_secs, 60);
    }

    #[tokio::test]
    async fn mint_and_lookup_session() {
        let backend = Arc::new(InMemorySessionBackend::new());
        let s = PasskeyState::build(&dev_config(), backend).unwrap();
        let (sid, p) = s
            .mint_session("alice", Some("cred-1".into()), 1000)
            .await
            .unwrap();
        let looked = s.lookup_session(sid.as_str(), 1500).await.unwrap();
        assert_eq!(looked.id, p.id);
        assert_eq!(looked.credential_id.as_deref(), Some("cred-1"));
    }

    #[tokio::test]
    async fn expired_session_lookup_returns_none() {
        let backend = Arc::new(InMemorySessionBackend::new());
        let s = PasskeyState::build(&dev_config(), backend).unwrap();
        let (sid, _) = s.mint_session("alice", None, 1000).await.unwrap();
        // 60s TTL → 60_001 ms past mint is expired.
        assert!(s
            .lookup_session(sid.as_str(), 1000 + 60_001)
            .await
            .is_none());
    }

    #[tokio::test]
    async fn revoke_removes_session() {
        let backend = Arc::new(InMemorySessionBackend::new());
        let s = PasskeyState::build(&dev_config(), backend).unwrap();
        let (sid, _) = s.mint_session("alice", None, 1000).await.unwrap();
        assert!(s.revoke(sid.as_str()).await);
        assert!(s.lookup_session(sid.as_str(), 1500).await.is_none());
    }

    #[tokio::test]
    async fn invalid_origin_rejected() {
        let backend = Arc::new(InMemorySessionBackend::new());
        let bad = PasskeyConfig::new("localhost", "not a url at all", "x", 60);
        assert!(PasskeyState::build(&bad, backend).is_err());
    }
}
