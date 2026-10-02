//! Mock OIDC authorization server for Campaign IX Slice 1
//! commit 4 acceptance tests.
//!
//! Binds `127.0.0.1:0` and exposes:
//!
//! - `GET /.well-known/openid-configuration` (used only via the
//!   discovery-override test seam, since Issuer parse requires
//!   https — the mock lives on http://127.0.0.1).
//! - `POST /token`  grant_type=authorization_code  — verifies the
//!   `code_verifier` by independently recomputing SHA-256(verifier)
//!   base64url-no-pad and comparing against the challenge that
//!   was handed back during the authorization step.
//! - `POST /token`  grant_type=refresh_token      — issues a new
//!   access_token; optionally rotates refresh_token.
//!
//! Adversarial toggles:
//!
//! - `reject_pkce` — token exchange refuses even when verifier
//!   matches, surfacing a 400 `invalid_grant`.
//! - `reject_refresh` — refresh exchanges return 400
//!   `invalid_grant` (terminal — exercises `ReLoginRequired`).

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Form, Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use url::Url;
use wasmos_oidc::DiscoveryDocument;

/// Context the mock browser hands to the mock AS before firing
/// the loopback callback — captures what the AS should expect
/// at the subsequent token exchange.
#[derive(Debug, Clone)]
pub struct IssuedCode {
    /// Expected `code_challenge` (S256; raw base64url-no-pad).
    pub code_challenge: String,
    /// Scopes the code was issued for.
    pub scope: Vec<String>,
    /// Audience the eventual token should carry.
    #[allow(dead_code)]
    pub audience: Option<String>,
}

#[derive(Debug)]
struct Inner {
    /// Codes the mock has issued but not yet redeemed.
    issued_codes: Mutex<HashMap<String, IssuedCode>>,
    /// Refresh tokens still valid (rotation tracking).
    valid_refresh_tokens: Mutex<HashSet<String>>,
    /// If true, every subsequent refresh grant rotates (replaces
    /// the refresh_token).
    rotate_refresh: AtomicBool,
    /// If true, token-exchange returns `invalid_grant` even when
    /// the PKCE verifier would otherwise match.
    reject_pkce: AtomicBool,
    /// If true, refresh grants return `invalid_grant`.
    reject_refresh: AtomicBool,
    /// Monotonic counter for naming issued tokens.
    counter: Mutex<u64>,
    /// Observed token-request bodies (for assertions).
    observed_token_requests: Mutex<Vec<TokenReq>>,
}

/// The handle tests use to configure + observe the mock.
#[derive(Clone)]
pub struct MockAs {
    inner: Arc<Inner>,
    pub token_endpoint: Url,
    pub authorization_endpoint: Url,
    #[allow(dead_code)]
    pub bound_addr: SocketAddr,
}

impl MockAs {
    /// Spin up the mock on an ephemeral port. The returned
    /// handle owns the shared state the mock browser uses.
    pub async fn start() -> MockAs {
        let inner = Arc::new(Inner {
            issued_codes: Mutex::new(HashMap::new()),
            valid_refresh_tokens: Mutex::new(HashSet::new()),
            rotate_refresh: AtomicBool::new(false),
            reject_pkce: AtomicBool::new(false),
            reject_refresh: AtomicBool::new(false),
            counter: Mutex::new(0),
            observed_token_requests: Mutex::new(Vec::new()),
        });

        let app = Router::new()
            .route("/token", post(token_handler))
            .with_state(inner.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bound_addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://{}", bound_addr);
        MockAs {
            inner,
            token_endpoint: Url::parse(&format!("{base}/token")).unwrap(),
            authorization_endpoint: Url::parse(&format!("{base}/authorize")).unwrap(),
            bound_addr,
        }
    }

    /// Build the discovery document the login flow will consume
    /// via `LoginFlow::discovery_document(..)`. The AS lives on
    /// plain http:// (loopback), so the real `discover()` /
    /// `Issuer::parse(https)` path can't be used in tests.
    pub fn discovery(&self) -> DiscoveryDocument {
        DiscoveryDocument {
            issuer: self.authorization_endpoint.as_str().trim_end_matches("/authorize").to_string(),
            authorization_endpoint: Some(self.authorization_endpoint.clone()),
            token_endpoint: self.token_endpoint.clone(),
            jwks_uri: self.token_endpoint.clone(), // unused by the slice-1 code
            response_types_supported: vec!["code".into()],
            grant_types_supported: vec!["authorization_code".into(), "refresh_token".into()],
            id_token_signing_alg_values_supported: vec!["EdDSA".into()],
        }
    }

    /// Mock-browser handshake: tell the AS what code it will
    /// hand back to the loopback + what PKCE challenge the AS
    /// should enforce at the token endpoint.
    pub fn register_code(&self, code: &str, ctx: IssuedCode) {
        self.inner
            .issued_codes
            .lock()
            .unwrap()
            .insert(code.to_string(), ctx);
    }

    pub fn set_rotate_refresh(&self, on: bool) {
        self.inner.rotate_refresh.store(on, Ordering::SeqCst);
    }

    #[allow(dead_code)]
    pub fn set_reject_pkce(&self, on: bool) {
        self.inner.reject_pkce.store(on, Ordering::SeqCst);
    }

    pub fn set_reject_refresh(&self, on: bool) {
        self.inner.reject_refresh.store(on, Ordering::SeqCst);
    }

    /// Snapshot of token-endpoint requests the mock has seen.
    pub fn observed_token_requests(&self) -> Vec<TokenReq> {
        self.inner.observed_token_requests.lock().unwrap().clone()
    }

    /// Whether the given refresh_token is currently valid in the
    /// mock's bookkeeping.
    pub fn is_refresh_valid(&self, rt: &str) -> bool {
        self.inner.valid_refresh_tokens.lock().unwrap().contains(rt)
    }

}

/// A record of what the AS saw at the token endpoint.
#[derive(Debug, Clone, Deserialize)]
pub struct TokenReq {
    pub grant_type: String,
    pub code: Option<String>,
    pub code_verifier: Option<String>,
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    pub audience: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    pub client_id: Option<String>,
}

async fn token_handler(
    State(inner): State<Arc<Inner>>,
    Form(form): Form<TokenReq>,
) -> Response {
    inner.observed_token_requests.lock().unwrap().push(form.clone());

    match form.grant_type.as_str() {
        "authorization_code" => authorization_code(inner, form).await,
        "refresh_token" => refresh_token(inner, form).await,
        other => (
            axum::http::StatusCode::BAD_REQUEST,
            Json(json!({"error":"unsupported_grant_type","error_description":other})),
        )
            .into_response(),
    }
}

async fn authorization_code(inner: Arc<Inner>, form: TokenReq) -> Response {
    let code = match form.code.as_deref() {
        Some(c) => c,
        None => return oauth_error("invalid_request", "missing code"),
    };
    let verifier = match form.code_verifier.as_deref() {
        Some(v) => v,
        None => return oauth_error("invalid_grant", "missing code_verifier"),
    };

    // Pop the issued code — single-use.
    let ctx = match inner.issued_codes.lock().unwrap().remove(code) {
        Some(c) => c,
        None => return oauth_error("invalid_grant", "unknown or already-redeemed code"),
    };

    // Independently recompute the PKCE challenge. Deliberately
    // does NOT share wasmos_oidc::PkceVerifier::challenge_s256 —
    // if the mock used the production helper, the same bug could
    // prove itself correct on both sides.
    let hash = Sha256::digest(verifier.as_bytes());
    let computed_challenge = URL_SAFE_NO_PAD.encode(hash);
    if computed_challenge != ctx.code_challenge {
        return oauth_error("invalid_grant", "pkce verifier mismatch");
    }

    if inner.reject_pkce.load(Ordering::SeqCst) {
        return oauth_error("invalid_grant", "pkce rejected (test toggle)");
    }

    // Mint fresh tokens.
    let access = {
        let mut g = inner.counter.lock().unwrap();
        *g += 1;
        format!("acc-{}", *g)
    };
    let refresh = {
        let mut g = inner.counter.lock().unwrap();
        *g += 1;
        format!("ref-{}", *g)
    };
    inner.valid_refresh_tokens.lock().unwrap().insert(refresh.clone());

    Json(json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": 60,
        "refresh_token": refresh,
        "scope": ctx.scope.join(" "),
    }))
    .into_response()
}

async fn refresh_token(inner: Arc<Inner>, form: TokenReq) -> Response {
    if inner.reject_refresh.load(Ordering::SeqCst) {
        return oauth_error("invalid_grant", "refresh rejected (test toggle)");
    }
    let presented = match form.refresh_token.as_deref() {
        Some(v) => v,
        None => return oauth_error("invalid_request", "missing refresh_token"),
    };
    // Validate the presented refresh_token is current. Rotation
    // invalidates the old token.
    let is_valid = inner
        .valid_refresh_tokens
        .lock()
        .unwrap()
        .contains(presented);
    if !is_valid {
        return oauth_error("invalid_grant", "unknown or rotated refresh_token");
    }

    // Mint new access; optionally rotate refresh.
    let new_access = {
        let mut g = inner.counter.lock().unwrap();
        *g += 1;
        format!("acc-{}", *g)
    };
    let mut body = json!({
        "access_token": new_access,
        "token_type": "Bearer",
        "expires_in": 60,
        "scope": form.scope.unwrap_or_default(),
    });
    if inner.rotate_refresh.load(Ordering::SeqCst) {
        let new_refresh = {
            let mut g = inner.counter.lock().unwrap();
            *g += 1;
            format!("ref-{}", *g)
        };
        let mut set = inner.valid_refresh_tokens.lock().unwrap();
        set.remove(presented);
        set.insert(new_refresh.clone());
        body["refresh_token"] = serde_json::Value::String(new_refresh);
    }
    // Non-rotating case: existing refresh stays valid.
    Json(body).into_response()
}

fn oauth_error(code: &str, description: &str) -> Response {
    (
        axum::http::StatusCode::BAD_REQUEST,
        Json(json!({"error": code, "error_description": description})),
    )
        .into_response()
}
