//! `identity-local` — first-party local username/password identity
//! provider for Vela.
//!
//! # Central position
//!
//! Per [D-015](../../../docs/decisions.md#d-015) and PLAN.md §14.4.B,
//! Vela ships four first-party identity provider adapters together:
//! `@vela/identity-local` (this crate + `packages/identity-local`),
//! `@vela/identity-passkeys`, `@vela/identity-oidc`,
//! `@vela/identity-enterprise-sso`. Local is the **dev-friendly
//! baseline** — no external dependencies, no upstream IdP, minimum
//! ceremony to get a working `vela init` app that authenticates a
//! human.
//!
//! # Wiring
//!
//! The crate mounts three axum routes and installs the session
//! middleware from `wasmos-auth`:
//!
//! ```ignore
//! use identity_local::{install_local, InMemoryStore, LocalConfig};
//! use std::sync::Arc;
//! use wasmos_auth::session::{SessionLayer, SigningKey};
//!
//! let store = Arc::new(InMemoryStore::default());
//! let layer = SessionLayer::new(SigningKey::generate());
//! let router = install_local(
//!     axum::Router::new(),
//!     LocalConfig {
//!         store,
//!         layer,
//!         dev_mode: true,
//!     },
//! );
//! ```
//!
//! `install_local` returns the router with `/identity/local/register`
//! (dev-only, guarded by `dev_mode`), `/identity/local/login`, and
//! `/identity/local/logout` mounted, plus the session middleware
//! layered so downstream routes can extract [`wasmos_auth::Principal`].
//!
//! # Password storage
//!
//! Argon2id via the [`argon2`] crate at defaults. Never store
//! plaintext. `LocalIdentityStore::create_user` hashes at write time;
//! `verify` recomputes and constant-time-compares via the argon2
//! machinery.
//!
//! # `dev_login` shortcut
//!
//! `vela dev --as <name>` short-circuits the login flow — no password
//! is required. [`dev_login`] mints a session for the named user (auto-
//! creating a `HumanUser` principal record if one doesn't exist).
//! Behind the `dev_mode` flag; production wiring MUST leave `dev_mode =
//! false`.

#![deny(rust_2018_idioms)]

pub mod routes;
pub mod store;

pub use routes::{install_local, LocalConfig, LoginRequest, RegisterRequest};
pub use store::{IdentityError, InMemoryStore, LocalIdentityStore};

use std::sync::Arc;

use axum::http::header::{HeaderValue, SET_COOKIE};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use wasmos_auth::session::SessionLayer;
use wasmos_auth::types::{PrincipalKind, PrincipalRecord};

/// Short-circuit login for `vela dev --as <name>`. Mints a session for
/// the named user, auto-creating the principal record if the store
/// doesn't already carry one. Returns the `Set-Cookie` header the
/// caller stamps on its response.
///
/// Behind the `dev_mode` flag on [`LocalConfig`]. Passing `dev_mode =
/// false` and calling `dev_login` is a bug — this helper does not
/// re-check the flag; the caller (`install_local`'s route wiring, the
/// CLI harness) is responsible.
pub async fn dev_login<S: LocalIdentityStore + ?Sized>(
    store: &S,
    layer: &SessionLayer,
    name: &str,
) -> Result<HeaderValue, DevLoginError> {
    // Look for an existing record; fall through to constructing one on
    // the fly. The dev-shortcut deliberately does NOT persist the
    // principal — a subsequent `verify(name, password)` would still
    // reject it because no password hash exists. Production sessions
    // are always minted through the password path.
    let principal = match store.get(name).await {
        Some(p) => p,
        None => PrincipalRecord::new(
            Arc::<str>::from(name),
            PrincipalKind::HumanUser,
            Arc::<str>::from("vela:local"),
        ),
    };
    let revocation_id: Arc<str> = Arc::from(format!("local:dev:{name}"));
    let (_sid, cookie) = layer
        .mint_session(principal, revocation_id)
        .await
        .map_err(|e| DevLoginError::Session(e.to_string()))?;
    Ok(cookie)
}

/// Errors [`dev_login`] can surface.
#[derive(Debug, thiserror::Error)]
pub enum DevLoginError {
    #[error("session mint failed: {0}")]
    Session(String),
}

impl IntoResponse for DevLoginError {
    fn into_response(self) -> Response {
        (StatusCode::INTERNAL_SERVER_ERROR, self.to_string()).into_response()
    }
}

/// Convenience: mint a session for `principal`, packaging the
/// `Set-Cookie` header onto a fresh `Response`. Used by the login
/// route + a caller who wants to drive a session mint outside of the
/// mounted routes (a headless test harness, a CLI integration).
pub(crate) async fn respond_with_session_cookie(
    layer: &SessionLayer,
    principal: PrincipalRecord,
    revocation_id: Arc<str>,
    body: impl IntoResponse,
) -> Response {
    match layer.mint_session(principal, revocation_id).await {
        Ok((_sid, cookie)) => {
            let mut resp = body.into_response();
            resp.headers_mut().append(SET_COOKIE, cookie);
            resp
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("session mint failed: {e}"),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod dev_login_tests {
    use super::*;
    use std::sync::Arc;
    use wasmos_auth::session::{SessionLayer, SigningKey};

    #[tokio::test]
    async fn dev_login_mints_for_unknown_name() {
        let store = InMemoryStore::default();
        let layer = SessionLayer::new(SigningKey::generate());
        let cookie = dev_login(&store, &layer, "alice").await.unwrap();
        let s = cookie.to_str().unwrap();
        assert!(s.starts_with("vela.sid="));
        assert!(s.contains("HttpOnly"));
        assert!(s.contains("SameSite=Strict"));
    }

    #[tokio::test]
    async fn dev_login_uses_existing_principal_when_present() {
        let store = InMemoryStore::default();
        let _p = store
            .create_user("alice", "correct-horse-battery-staple")
            .await
            .unwrap();
        let layer = SessionLayer::new(SigningKey::generate());
        let cookie = dev_login(&store, &layer, "alice").await.unwrap();
        assert!(cookie.to_str().unwrap().starts_with("vela.sid="));
        // Wall-clock sanity — the store's `alice` was created, but
        // dev_login MUST succeed even if no password verify was done.
        let _ = Arc::new(store);
    }
}
