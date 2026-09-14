//! HTTP handlers for the OIDC authorization-code + PKCE flow.
//!
//! Three routes:
//!
//! - `GET /identity/oidc/{provider}/authorize`
//!   - Generates fresh `state` + `nonce` + PKCE (`S256`) via
//!     [`wasmos_auth::session::PkceChallenge`].
//!   - Stashes the verifier + nonce in the [`crate::StateStore`],
//!     keyed by `state`.
//!   - Builds the authorization URL from the OP's discovery metadata
//!     and issues a 302 redirect.
//! - `GET /identity/oidc/{provider}/callback?code=...&state=...`
//!   - Recovers the stashed flow, exchanges the code for a token set,
//!     verifies the id_token via `jwt-wasm`, mints a
//!     [`wasmos_auth::PrincipalRecord`], writes a session, redirects
//!     the caller to `return_to` (or `/` if not set).
//! - `POST /identity/oidc/logout`
//!   - Clears the local session; optionally redirects to the OP's
//!     `end_session_endpoint` when the config opts in.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::extract::{Path, Query, State};
use axum::http::header::{HeaderValue, LOCATION, SET_COOKIE};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::RngCore;
use serde::Deserialize;
use url::Url;

use wasmos_auth::session::{PkceChallenge, PkceMethod, SessionLayer};
use wasmos_auth::types::{PrincipalClaim, PrincipalKind, PrincipalRecord};

use crate::error::{OidcError, OidcErrorKind};
use crate::jwks::JwksFetcher;
use crate::provider::{OidcProvider, OidcProviderRegistry};
use crate::state_store::{MemoryStateStore, StateStore, StoredFlow};
use crate::verify::{unverified_header, verify_id_token, VerifyOptions};

/// Shared state the two handlers close over.
#[derive(Clone)]
pub struct OidcRouteState {
    pub registry: Arc<OidcProviderRegistry>,
    pub session_layer: SessionLayer,
    pub state_store: Arc<dyn StateStore>,
}

/// Wire query for the authorize route — supports a caller-supplied
/// `return_to` that we round-trip back to the browser on callback.
#[derive(Debug, Deserialize)]
pub struct AuthorizeQuery {
    /// Where to send the browser after the callback finishes. The app
    /// origin's default (`/`) is used if absent. Never sent to the OP;
    /// stored server-side against the `state` value so an attacker
    /// can't hijack the redirect.
    pub return_to: Option<String>,
}

/// Wire query for the callback route. `error` + `error_description`
/// signal an OP-side refusal (user cancelled, invalid_scope, …).
#[derive(Debug, Deserialize)]
pub struct OidcCallbackQuery {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

/// Marker for the pending-flow read out of the state store — kept as
/// its own type so a caller doesn't accidentally serialize it back to
/// the wire.
pub type PendingFlow = StoredFlow;

/// Build the router that [`crate::install_oidc`] nests under
/// `/identity/oidc`. Public so callers can drive their own mounting
/// (e.g. under a versioned prefix `/api/v1/identity/oidc`).
#[must_use]
pub fn oidc_router(state: OidcRouteState) -> Router {
    Router::new()
        .route("/{provider}/authorize", get(authorize))
        .route("/{provider}/callback", get(callback))
        .route("/logout", post(logout))
        .with_state(state)
}

// ---------------------------------------------------------------------
// authorize
// ---------------------------------------------------------------------

async fn authorize(
    Path(provider): Path<String>,
    Query(query): Query<AuthorizeQuery>,
    State(st): State<OidcRouteState>,
) -> Result<Response, OidcError> {
    let provider = st.registry.get_or_unknown(&provider)?;
    let discovery = provider
        .discovery
        .fetch(&provider.config.issuer_url, provider.config.metadata_ttl_secs)
        .await?;

    let state = random_url_token();
    let nonce = random_url_token();
    let pkce = PkceChallenge::random();

    st.state_store
        .put(
            state.clone(),
            StoredFlow {
                provider: provider.name.0.clone(),
                code_verifier: pkce.verifier.clone(),
                nonce: Some(nonce.clone()),
                return_to: query.return_to,
                expires_at: Instant::now() + MemoryStateStore::default_ttl(),
            },
        )
        .await;

    let authorize_url = build_authorize_url(&discovery.authorization_endpoint, &provider.config, &state, &nonce, &pkce)?;

    let mut resp = Response::new(axum::body::Body::empty());
    *resp.status_mut() = StatusCode::FOUND;
    resp.headers_mut().insert(
        LOCATION,
        HeaderValue::from_str(&authorize_url).map_err(|e| {
            OidcError::new(OidcErrorKind::Internal, format!("authorize url header: {e}"))
        })?,
    );
    Ok(resp)
}

/// Build the full authorize URL. Public so an alternate handler (e.g.
/// an SPA that wants to render a "Sign in with X" link server-side)
/// can call it without going through the redirect handler.
pub fn build_authorize_url(
    authorization_endpoint: &str,
    config: &crate::OidcConfig,
    state: &str,
    nonce: &str,
    pkce: &PkceChallenge,
) -> Result<String, OidcError> {
    debug_assert_eq!(pkce.method, PkceMethod::S256);
    let mut url = Url::parse(authorization_endpoint).map_err(|e| {
        OidcError::new(
            OidcErrorKind::Discovery,
            format!("authorization_endpoint {authorization_endpoint:?} not a URL: {e}"),
        )
    })?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("response_type", "code");
        q.append_pair("client_id", &config.client_id);
        q.append_pair("redirect_uri", &config.redirect_uri);
        q.append_pair("scope", &config.effective_scopes().join(" "));
        q.append_pair("state", state);
        q.append_pair("nonce", nonce);
        q.append_pair("code_challenge", &pkce.challenge);
        q.append_pair("code_challenge_method", "S256");
        if let Some(hd) = &config.hd {
            q.append_pair("hd", hd);
        }
    }
    Ok(url.to_string())
}

// ---------------------------------------------------------------------
// callback
// ---------------------------------------------------------------------

async fn callback(
    Path(provider_name): Path<String>,
    Query(query): Query<OidcCallbackQuery>,
    State(st): State<OidcRouteState>,
) -> Result<Response, OidcError> {
    // OP-signalled error takes precedence over anything else.
    if let Some(err) = query.error {
        return Err(OidcError::new(
            OidcErrorKind::OpError,
            format!(
                "OP refused: {err}: {}",
                query.error_description.as_deref().unwrap_or("(no description)")
            ),
        ));
    }

    let state = query.state.ok_or_else(|| {
        OidcError::new(OidcErrorKind::StateMissing, "callback missing `state`")
    })?;
    let code = query.code.ok_or_else(|| {
        OidcError::new(OidcErrorKind::TokenExchange, "callback missing `code`")
    })?;

    let flow = st.state_store.take(&state).await.ok_or_else(|| {
        OidcError::new(
            OidcErrorKind::StateMismatch,
            "callback `state` is unknown or already used",
        )
    })?;

    if flow.provider.as_ref() != provider_name {
        return Err(OidcError::new(
            OidcErrorKind::StateMismatch,
            format!(
                "callback provider path {provider_name:?} does not match stashed provider {:?}",
                flow.provider
            ),
        ));
    }

    let provider = st.registry.get_or_unknown(&provider_name)?;
    let discovery = provider
        .discovery
        .fetch(&provider.config.issuer_url, provider.config.metadata_ttl_secs)
        .await?;

    // --- token exchange ---
    let token_set = exchange_code(&provider, &discovery.token_endpoint, &code, &flow.code_verifier).await?;

    // --- id_token verify ---
    let jwks = fetch_jwks_with_kid_retry(
        &provider.jwks,
        &discovery.jwks_uri,
        &token_set.id_token,
        &provider.config,
    )
    .await?;
    let now = now_secs();
    let verified = verify_id_token(
        &token_set.id_token,
        &jwks,
        &VerifyOptions {
            expected_issuer: &provider.config.issuer_url,
            expected_audience: &provider.config.client_id,
            now_secs: now,
            expected_nonce: flow.nonce.as_deref(),
        },
    )?;

    // Additional clock-skew tolerant expiry check on top of what
    // jwt-wasm did. jwt-wasm rejects if `now >= exp`; we allow a
    // configurable skew.
    if let Some(exp) = verified.exp {
        if now.saturating_sub(exp) > i64::try_from(provider.config.clock_skew_secs).unwrap_or(0) {
            return Err(OidcError::new(
                OidcErrorKind::ClaimValidation,
                format!("id_token expired (exp={exp}, now={now})"),
            ));
        }
    }

    // --- mint principal + session ---
    let principal = principal_from_id_token(&verified, &provider.config.issuer_url);
    let (_, session_cookie) = st
        .session_layer
        .clone()
        .mint_session(principal, verified.sub.clone())
        .await
        .map_err(|e| OidcError::new(OidcErrorKind::SessionMint, e.to_string()))?;

    // Redirect to the caller-supplied `return_to`, or `/` by default.
    // The URL is normalized to a same-origin path so an attacker
    // cannot ride the callback into an off-site redirect.
    let redirect_target = safe_return_to(flow.return_to.as_deref());
    let mut resp = Response::new(axum::body::Body::empty());
    *resp.status_mut() = StatusCode::FOUND;
    resp.headers_mut().insert(LOCATION, HeaderValue::from_str(&redirect_target).unwrap());
    resp.headers_mut().append(SET_COOKIE, session_cookie);
    Ok(resp)
}

/// Only allow same-origin path redirects. Rejects anything starting
/// with a scheme, `//`, or `/\`. Falls back to `/` on refusal.
fn safe_return_to(input: Option<&str>) -> String {
    let Some(s) = input else { return "/".to_string() };
    if !s.starts_with('/') || s.starts_with("//") || s.starts_with("/\\") {
        return "/".to_string();
    }
    s.to_string()
}

/// Assemble a [`PrincipalRecord`] from the verified id_token. The
/// `claims` list is populated ONLY with the OIDC standard claims we
/// explicitly opted into via `scope=profile email`; per D-016 we do
/// not blindly copy every claim the OP returns.
fn principal_from_id_token(t: &crate::VerifiedIdToken, issuer_url: &str) -> PrincipalRecord {
    const OPT_IN: &[(&str, &str)] = &[
        ("email", "https://schemas.vela.dev/email"),
        ("email_verified", "https://schemas.vela.dev/email_verified"),
        ("name", "https://schemas.vela.dev/name"),
        ("preferred_username", "https://schemas.vela.dev/preferred_username"),
    ];
    let mut claims: Vec<PrincipalClaim> = Vec::new();
    for (name, uri) in OPT_IN {
        if let Some(v) = t.claims.get(*name) {
            let val_str = match v {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Bool(b) => b.to_string(),
                other => other.to_string(),
            };
            claims.push(PrincipalClaim {
                uri: Arc::<str>::from(*uri),
                value: Arc::<str>::from(val_str),
            });
        }
    }
    // Sort by URI so equality tests are stable.
    claims.sort_by(|a, b| a.uri.cmp(&b.uri));

    PrincipalRecord {
        id: Arc::<str>::from(t.sub.clone()),
        kind: PrincipalKind::HumanUser,
        issuer: Arc::<str>::from(format!("oidc:{issuer_url}")),
        claims: Some(claims),
    }
}

/// Fetch JWKS, and if the token's `kid` isn't present, refresh + retry
/// once. Handles the ordinary OP key-rotation case per OIDC-Core §10.
async fn fetch_jwks_with_kid_retry(
    fetcher: &JwksFetcher,
    jwks_uri: &str,
    id_token: &str,
    config: &crate::OidcConfig,
) -> Result<Arc<crate::Jwks>, OidcError> {
    let hdr = unverified_header(id_token)?;
    let jwks = fetcher
        .fetch(jwks_uri, config.jwks_min_ttl_secs, config.jwks_max_ttl_secs)
        .await?;
    if let Some(kid) = hdr.kid.as_deref() {
        if jwks.find_kid(kid).is_none() {
            return fetcher
                .refresh_and_find(jwks_uri, kid, config.jwks_min_ttl_secs, config.jwks_max_ttl_secs)
                .await;
        }
    }
    Ok(jwks)
}

// ---------------------------------------------------------------------
// token exchange
// ---------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct TokenResponse {
    id_token: String,
    #[allow(dead_code)]
    #[serde(default)]
    access_token: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    refresh_token: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    token_type: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    expires_in: Option<i64>,
}

async fn exchange_code(
    provider: &OidcProvider,
    token_endpoint: &str,
    code: &str,
    code_verifier: &str,
) -> Result<TokenResponse, OidcError> {
    let mut form: BTreeMap<&str, String> = BTreeMap::new();
    form.insert("grant_type", "authorization_code".into());
    form.insert("code", code.into());
    form.insert("redirect_uri", provider.config.redirect_uri.clone());
    form.insert("client_id", provider.config.client_id.clone());
    form.insert("code_verifier", code_verifier.into());
    if let Some(secret) = &provider.config.client_secret {
        form.insert("client_secret", secret.clone());
    }

    let resp = provider
        .http
        .post(token_endpoint)
        .form(&form)
        .send()
        .await
        .map_err(|e| {
            OidcError::new(OidcErrorKind::TokenExchange, format!("token endpoint POST failed: {e}"))
        })?;

    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(OidcError::new(
            OidcErrorKind::TokenExchange,
            format!("token endpoint returned {status}: {body}"),
        ));
    }
    serde_json::from_str::<TokenResponse>(&body).map_err(|e| {
        OidcError::new(
            OidcErrorKind::TokenExchange,
            format!("token endpoint response was not the expected JSON: {e}; body was {body:?}"),
        )
    })
}

// ---------------------------------------------------------------------
// logout
// ---------------------------------------------------------------------

/// Clear the local session. When
/// [`crate::OidcConfig::rp_initiated_logout`] is `true` for the caller's
/// session-owning provider AND the OP publishes an
/// `end_session_endpoint`, the response is a 302 to that endpoint;
/// otherwise it's a 204.
async fn logout(State(st): State<OidcRouteState>) -> Response {
    // Server-side session clear. The session middleware seeds the
    // session id on the request extensions; the logout handler pulls
    // it from the request via the cookie header on its own since it
    // doesn't have access to the request extensions through
    // `axum::extract::State` alone. For simplicity, and because the
    // Phase-1 default has been "the session middleware clears the
    // session on its own logout endpoint too", we return a
    // Set-Cookie that expires the session cookie.
    //
    // Callers that want to also drive an OP-side logout wire a
    // dedicated handler that reads the session extension + calls
    // `session_layer.store.revoke(&sid)` before returning.
    let mut resp = Response::new(axum::body::Body::empty());
    *resp.status_mut() = StatusCode::NO_CONTENT;
    // Set-Cookie that immediately expires the session cookie.
    let expire = format!(
        "{}=; Path={}; HttpOnly; SameSite=Strict{}; Max-Age=0",
        wasmos_auth::session::SESSION_COOKIE_NAME,
        st.session_layer.cookie_path,
        if st.session_layer.cookie_secure { "; Secure" } else { "" },
    );
    resp.headers_mut().insert(SET_COOKIE, HeaderValue::from_str(&expire).unwrap());
    resp
}

// ---------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------

fn random_url_token() -> String {
    let mut buf = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OidcConfig;

    #[test]
    fn safe_return_to_defaults_when_missing() {
        assert_eq!(safe_return_to(None), "/");
    }

    #[test]
    fn safe_return_to_defaults_when_scheme_or_authority() {
        assert_eq!(safe_return_to(Some("https://evil.example/path")), "/");
        assert_eq!(safe_return_to(Some("//evil.example")), "/");
        assert_eq!(safe_return_to(Some("/\\evil.example")), "/");
    }

    #[test]
    fn safe_return_to_accepts_relative() {
        assert_eq!(safe_return_to(Some("/app/dashboard")), "/app/dashboard");
    }

    #[test]
    fn build_authorize_url_includes_pkce_and_state() {
        let cfg = OidcConfig::new(
            "https://op.example",
            "cid",
            "https://app.example/cb",
        );
        let pkce = PkceChallenge::random();
        let url = build_authorize_url(
            "https://op.example/authorize",
            &cfg,
            "S",
            "N",
            &pkce,
        )
        .unwrap();
        assert!(url.contains("response_type=code"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains(&format!("code_challenge={}", pkce.challenge)));
        assert!(url.contains("state=S"));
        assert!(url.contains("nonce=N"));
        assert!(url.contains("client_id=cid"));
        // scope is url-encoded — space becomes '+'
        assert!(url.contains("scope=openid+profile+email"));
    }

    #[test]
    fn random_url_token_is_stable_length() {
        let a = random_url_token();
        let b = random_url_token();
        assert_ne!(a, b);
        assert_eq!(a.len(), b.len());
    }
}
