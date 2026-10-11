//! Bearer-token auth middleware for the compat server.
//!
//! # Scope
//!
//! Applies to `/v1/*` (OpenAI) and `/api/*` (Ollama) routes.
//! `/health` is exempt so load balancers can probe without a
//! token. The check runs BEFORE any handler; a rejected
//! request never reaches the model catalog and never spends
//! engine time.
//!
//! # Policies
//!
//! - [`AuthPolicy::Open`] — no auth required. Default.
//!   Suitable for local development and behind-VPN
//!   deployments where the network is the boundary.
//! - [`AuthPolicy::Bearer`] — a static allowlist of accepted
//!   bearer tokens. Comparison is constant-time to avoid
//!   timing oracles against short prefixes.
//! - [`AuthPolicy::Callback`] — hand off to a caller-supplied
//!   closure that returns Ok on accept. Use for dynamic
//!   lookups (DB, KMS, JWT verification).
//!
//! # What this module does NOT do
//!
//! - JWT parsing / signature verification. Callers who want
//!   JWT wire it via `AuthPolicy::Callback` with their own
//!   verifier.
//! - Rate limiting. Distinct policy layer; add via
//!   `tower_http::limit` etc.
//! - Multi-tenant token → model-catalog mapping. Tokens
//!   currently gate access uniformly.
//!
//! # Error shape
//!
//! Rejected requests return HTTP 401 with the OpenAI-style
//! error envelope:
//!
//! ```json
//! {
//!   "error": {
//!     "message": "invalid or missing API key",
//!     "type": "invalid_request_error",
//!     "code": "invalid_api_key"
//!   }
//! }
//! ```

use std::collections::HashSet;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Json, Response};

/// Auth policy stored on [`crate::ServerState`].
#[derive(Clone)]
pub enum AuthPolicy {
    /// No auth check. Default.
    Open,
    /// Token must be present in the allowlist.
    Bearer { allowed: Arc<HashSet<String>> },
    /// Caller-supplied validator. Return `Ok(())` on accept,
    /// `Err(reason)` on reject (reason is surfaced verbatim
    /// in the 401 response for debugging).
    Callback(Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>),
}

impl std::fmt::Debug for AuthPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthPolicy::Open => f.write_str("AuthPolicy::Open"),
            AuthPolicy::Bearer { allowed } => f
                .debug_struct("AuthPolicy::Bearer")
                .field("allowed_count", &allowed.len())
                .finish(),
            AuthPolicy::Callback(_) => f.write_str("AuthPolicy::Callback(<opaque>)"),
        }
    }
}

impl Default for AuthPolicy {
    fn default() -> Self {
        Self::Open
    }
}

impl AuthPolicy {
    pub fn bearer(tokens: impl IntoIterator<Item = String>) -> Self {
        Self::Bearer {
            allowed: Arc::new(tokens.into_iter().collect()),
        }
    }

    pub fn callback<F>(f: F) -> Self
    where
        F: Fn(&str) -> Result<(), String> + Send + Sync + 'static,
    {
        Self::Callback(Arc::new(f))
    }

    /// Whether this policy is completely open (no check).
    pub fn is_open(&self) -> bool {
        matches!(self, AuthPolicy::Open)
    }

    /// Check whether a bearer token is acceptable.
    /// Returns `Ok(())` on accept.
    pub fn check_token(&self, token: &str) -> Result<(), String> {
        match self {
            AuthPolicy::Open => Ok(()),
            AuthPolicy::Bearer { allowed } => {
                if allowed_contains(allowed, token) {
                    Ok(())
                } else {
                    Err("bearer token not recognized".into())
                }
            }
            AuthPolicy::Callback(f) => f(token),
        }
    }
}

/// Constant-time membership check to avoid a short-prefix
/// timing oracle. HashSet::contains itself doesn't leak set
/// membership timing at short prefixes (hash lookup is
/// bounded), but comparing the returned candidate string to
/// the input via `==` on `String` short-circuits. We iterate
/// the set + subtle-compare each candidate.
///
/// Set sizes are expected to be small (dozens of API keys),
/// so O(n) with constant-time compare is fine. If tenants
/// grow into the thousands, a bucketed prefix-hash approach
/// wins.
fn allowed_contains(set: &HashSet<String>, token: &str) -> bool {
    let mut hit = false;
    for entry in set.iter() {
        if constant_time_eq(entry.as_bytes(), token.as_bytes()) {
            hit = true;
        }
    }
    hit
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// axum middleware. Extracts `Authorization: Bearer <token>`
/// and applies the policy on the request's ServerState.
pub async fn require_auth(
    request: Request<Body>,
    next: Next,
) -> Response {
    let path = request.uri().path();
    // Exemption: /health always open so load balancers can
    // probe without a token.
    if path == "/health" {
        return next.run(request).await;
    }
    let state = match request.extensions().get::<Arc<crate::ServerState>>() {
        Some(s) => Arc::clone(s),
        None => {
            // Impossible if the router was built via `router()`;
            // fail closed if it happens.
            return unauthorized("server state missing", "server_error");
        }
    };
    if state.auth.is_open() {
        return next.run(request).await;
    }
    let auth_header = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let token = match auth_header {
        Some(h) if h.starts_with("Bearer ") => &h[7..],
        Some(_) => {
            return unauthorized(
                "Authorization header must use the Bearer scheme",
                "invalid_api_key",
            );
        }
        None => {
            return unauthorized(
                "missing Authorization header",
                "invalid_api_key",
            );
        }
    };
    match state.auth.check_token(token) {
        Ok(()) => next.run(request).await,
        Err(reason) => unauthorized(reason, "invalid_api_key"),
    }
}

fn unauthorized(message: impl Into<String>, code: &str) -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({
            "error": {
                "message": message.into(),
                "type": "invalid_request_error",
                "code": code,
            }
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_policy_accepts_any_token() {
        let p = AuthPolicy::Open;
        assert!(p.check_token("").is_ok());
        assert!(p.check_token("anything").is_ok());
        assert!(p.is_open());
    }

    #[test]
    fn bearer_policy_accepts_allowlisted_and_rejects_others() {
        let p = AuthPolicy::bearer(["sk-alpha".into(), "sk-beta".into()]);
        assert!(p.check_token("sk-alpha").is_ok());
        assert!(p.check_token("sk-beta").is_ok());
        assert!(p.check_token("sk-gamma").is_err());
        assert!(p.check_token("").is_err());
        assert!(!p.is_open());
    }

    #[test]
    fn callback_policy_dispatches() {
        let p = AuthPolicy::callback(|token| {
            if token.starts_with("valid-") {
                Ok(())
            } else {
                Err("must start with valid-".into())
            }
        });
        assert!(p.check_token("valid-anything").is_ok());
        let err = p.check_token("invalid").unwrap_err();
        assert!(err.contains("must start with valid-"));
    }

    #[test]
    fn constant_time_eq_matches_only_identical() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(constant_time_eq(b"", b""));
    }
}
