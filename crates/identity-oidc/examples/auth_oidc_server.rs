//! `auth-oidc-server` — axum backend for the `examples/auth-oidc`
//! Vite frontend, paired with a small in-process mock OpenID Provider
//! so the showcase runs fully offline.
//!
//! Two axum services are spawned in one process:
//!
//! - **Mock OP** on `127.0.0.1:8192`. Publishes
//!   `.well-known/openid-configuration`, a JWKS with a boot-time
//!   Ed25519 (EdDSA) key, a fake `GET /authorize` login screen (one
//!   button: "Sign in as alice@example.com"), and `POST /token`
//!   returning a signed id_token. No password prompt — the ceremony
//!   demonstrated is the redirect chain, not real IdP UX.
//! - **Vela SP** on `127.0.0.1:8092`. Runs `install_oidc(...)` pointed
//!   at the mock OP's discovery URL under the short name `mock`, plus
//!   `GET /demo/current` returning the current principal and
//!   `POST /demo/protected` gated by `require!` on `demo.protected`.
//!
//! Run via:
//!
//! ```sh
//! cargo run --example auth-oidc-server -p identity-oidc
//! ```
//!
//! # Why EdDSA rather than RS256
//!
//! RS256 is what the two reference OPs (Google, Auth0) publish. For a
//! test-key-generated-at-boot mock, Ed25519 is cheaper (32-byte seed +
//! `SigningKey::from_bytes` versus a 2048-bit RSA keygen on every
//! process start) and jwt-wasm's vendored subset supports EdDSA end
//! to end. See `crates/identity-oidc/src/jwt.rs` for the vendored
//! primitives.
//!
//! # Swapping in a real OP (Google / Auth0)
//!
//! Replace the mock-OP registration below with an `OidcConfig` whose
//! `issuer_url` is the real discovery endpoint:
//!
//! ```ignore
//! let google = OidcConfig::new(
//!     "https://accounts.google.com",
//!     std::env::var("GOOGLE_CLIENT_ID")?,
//!     "http://localhost:5303/identity/oidc/google/callback",
//! )
//! .with_client_secret(std::env::var("GOOGLE_CLIENT_SECRET")?);
//! registry.register(OidcProvider { name: "google".into(), config: google, discovery, jwks, http });
//! ```
//!
//! Register the redirect URI (`http://localhost:5303/identity/oidc/google/callback`)
//! with the OP's console. Auth0 wiring is the same shape. See
//! `crates/identity-oidc/examples/reference-configs.rs` for the
//! reference `OidcConfig` values.
//!
//! Not a production server — sessions are `Secure = false` (see
//! `insecure_for_local_dev`) so they work over plaintext HTTP on
//! localhost.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    extract::{Extension, Query, State},
    http::{HeaderValue, Method, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::SigningKey;
use rand::RngCore;
use serde::Deserialize;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::RwLock;
use tracing_subscriber::EnvFilter;

use identity_oidc::{
    install_oidc, DiscoveryFetcher, JwksFetcher, OidcConfig, OidcProvider,
    OidcProviderRegistry,
};
use wasmos_auth::{
    extractor::MaybePrincipal,
    require,
    session::{session_mw, SessionLayer, SigningKey as SessionSigningKey},
    DevProvider, Principal, SharedAuth,
};

/// Bind for the Vela SP backend. Vite proxies `/identity/*` +
/// `/demo/*` here from port 5303.
const SP_LISTEN: &str = "127.0.0.1:8092";
/// Bind for the mock OpenID Provider.
const OP_LISTEN: &str = "127.0.0.1:8192";
/// Short-name registered with `install_oidc`. Shows up in the
/// public route path `/identity/oidc/mock/authorize`.
const PROVIDER_NAME: &str = "mock";
/// Client id shared between the mock OP and the SP. Real OPs issue
/// this; for the mock we hard-code it so the browser flow needs no
/// configuration.
const CLIENT_ID: &str = "vela-mock-client";
/// The seeded subject the mock OP signs into. Matches the button
/// label on the fake login page.
const SEED_SUBJECT: &str = "alice@example.com";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    // --- generate the mock OP's Ed25519 signing key at boot ---
    let mut seed = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut seed);
    let mock_key = Arc::new(MockOpKey {
        signing: SigningKey::from_bytes(&seed),
        kid: "mock-op-1".into(),
    });

    // --- mock OP setup ---
    let op_issuer = format!("http://{OP_LISTEN}");
    let op_state = MockOpState {
        issuer: op_issuer.clone(),
        key: mock_key.clone(),
        codes: Arc::new(RwLock::new(Vec::new())),
        // The SP's callback URL is what the OP redirects to after
        // "sign in". The browser lives at http://localhost:5303, so
        // the redirect URI is same-origin-with-the-frontend.
        redirect_uri: "http://localhost:5303/identity/oidc/mock/callback".into(),
    };
    let op_router = mock_op_router(op_state.clone());

    // --- SP setup ---
    let http = reqwest::Client::builder().build()?;
    let discovery = Arc::new(DiscoveryFetcher::new(http.clone()));
    let jwks = Arc::new(JwksFetcher::new(http.clone()));
    let mut oidc_config = OidcConfig::new(
        op_issuer.clone(),
        CLIENT_ID,
        "http://localhost:5303/identity/oidc/mock/callback",
    );
    // Metadata + JWKS caching is fine to leave at the defaults, but
    // shorten it so a mock-OP restart during development is picked
    // up promptly.
    oidc_config.metadata_ttl_secs = 30;
    oidc_config.jwks_min_ttl_secs = 30;
    oidc_config.jwks_max_ttl_secs = 60;

    let mut registry = OidcProviderRegistry::new();
    registry.register(OidcProvider {
        name: PROVIDER_NAME.into(),
        config: oidc_config,
        discovery,
        jwks,
        http,
    });

    let session_layer = SessionLayer::new(SessionSigningKey::generate())
        .insecure_for_local_dev();
    let auth: SharedAuth = Arc::new(DevProvider::new());

    // Application routes installed BEFORE `install_oidc` so the
    // session middleware `install_oidc` layers on the merged router
    // wraps them too.
    let app_routes = Router::new()
        .route("/demo/current", get(current_handler))
        .route("/demo/protected", post(protected_handler))
        .layer(Extension(auth));

    let sp_router = install_oidc(app_routes, registry, session_layer.clone())
        .layer(axum::middleware::from_fn_with_state(
            session_layer.clone(),
            session_mw,
        ))
        .layer(cors_for_local_vite());

    // --- serve both concurrently ---
    let sp_listener = TcpListener::bind(SP_LISTEN).await?;
    let op_listener = TcpListener::bind(OP_LISTEN).await?;
    tracing::info!("mock OP     listening on http://{OP_LISTEN}");
    tracing::info!("auth-oidc SP listening on http://{SP_LISTEN}");
    tracing::info!("seeded subject: {SEED_SUBJECT}");

    let op_handle = tokio::spawn(async move {
        if let Err(e) = axum::serve(op_listener, op_router).await {
            tracing::error!("mock OP server exited: {e}");
        }
    });
    let sp_handle = tokio::spawn(async move {
        if let Err(e) = axum::serve(sp_listener, sp_router).await {
            tracing::error!("SP server exited: {e}");
        }
    });
    // Wait on either. If one exits, exit the process — dev-only, so
    // failing loud is preferable to running with half the world.
    tokio::select! {
        r = op_handle => { r?; }
        r = sp_handle => { r?; }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// SP handlers
// ---------------------------------------------------------------------

/// Public read of the current principal, if any. The frontend uses
/// this on load + after callback to render the signed-in view.
async fn current_handler(MaybePrincipal(principal): MaybePrincipal) -> Response {
    match principal {
        Some(p) => Json(json!({ "principal": p })).into_response(),
        None => (StatusCode::NO_CONTENT, "").into_response(),
    }
}

/// Handler for the protected demo route. Wired through the
/// `wasmos_auth::require!` macro — 401 from the `Principal` extractor
/// on no session, 403 from `require!` if a policy denies (the
/// `DevProvider` is permissive by default so any authed caller
/// passes; the point is to demonstrate the shape).
async fn protected_handler(
    principal: Principal,
    Extension(auth): Extension<SharedAuth>,
) -> Response {
    require!(auth, principal.0, "demo.protected", "read");
    Json(json!({
        "message": "hello from the protected route",
        "principal": *principal,
    }))
    .into_response()
}

// ---------------------------------------------------------------------
// Mock OpenID Provider
// ---------------------------------------------------------------------

/// EdDSA key + kid the mock OP signs id_tokens with.
struct MockOpKey {
    signing: SigningKey,
    kid: String,
}

/// Router state shared across the mock OP endpoints.
#[derive(Clone)]
struct MockOpState {
    issuer: String,
    key: Arc<MockOpKey>,
    /// One-shot codes minted by `/authorize`, consumed by `/token`.
    /// A real OP persists these with per-user bindings and a short
    /// TTL; the mock is single-user (`alice@example.com`) so a
    /// straight list is enough.
    codes: Arc<RwLock<Vec<PendingCode>>>,
    redirect_uri: String,
}

/// One outstanding authorization code. `code_challenge` is stashed so
/// `/token` can verify the caller's PKCE `code_verifier` per RFC 7636.
#[derive(Clone, Debug)]
struct PendingCode {
    code: String,
    nonce: Option<String>,
    code_challenge: String,
    subject: String,
    client_id: String,
}

fn mock_op_router(state: MockOpState) -> Router {
    Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(op_discovery_handler),
        )
        .route("/jwks", get(op_jwks_handler))
        .route("/authorize", get(op_authorize_page_handler))
        .route("/authorize/consent", get(op_authorize_consent_handler))
        .route("/token", post(op_token_handler))
        .with_state(state)
}

async fn op_discovery_handler(State(st): State<MockOpState>) -> Response {
    let doc = json!({
        "issuer": st.issuer,
        "authorization_endpoint": format!("{}/authorize", st.issuer),
        "token_endpoint": format!("{}/token", st.issuer),
        "jwks_uri": format!("{}/jwks", st.issuer),
        "response_types_supported": ["code"],
        "id_token_signing_alg_values_supported": ["EdDSA"],
        "subject_types_supported": ["public"],
        "code_challenge_methods_supported": ["S256"],
        "grant_types_supported": ["authorization_code"],
        "scopes_supported": ["openid", "profile", "email"],
    });
    Json(doc).into_response()
}

async fn op_jwks_handler(State(st): State<MockOpState>) -> Response {
    let pub_bytes = st.key.signing.verifying_key().to_bytes();
    let x_b64 = URL_SAFE_NO_PAD.encode(pub_bytes);
    let jwks = json!({
        "keys": [{
            "kty": "OKP",
            "crv": "Ed25519",
            "alg": "EdDSA",
            "use": "sig",
            "kid": st.key.kid.clone(),
            "x": x_b64,
        }]
    });
    Json(jwks).into_response()
}

/// The wire query for `GET /authorize`. Only the fields the mock
/// needs to echo into the "consent" page are captured; extras are
/// ignored to keep the mock forgiving.
#[derive(Debug, Deserialize)]
struct AuthorizeParams {
    #[serde(default)]
    response_type: Option<String>,
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    redirect_uri: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    nonce: Option<String>,
    #[serde(default)]
    code_challenge: Option<String>,
    #[serde(default)]
    code_challenge_method: Option<String>,
}

/// Render a tiny HTML "IdP" page. One button: "Sign in as
/// alice@example.com". Clicking it POSTs (well, GETs) the same query
/// string to `/authorize/consent`, which mints the code + issues the
/// redirect.
async fn op_authorize_page_handler(
    State(_): State<MockOpState>,
    Query(params): Query<AuthorizeParams>,
) -> Response {
    // Basic sanity — this is a mock, not a validator, but a
    // malformed request should still yield a clear error rather
    // than a signed-in browser lost in the redirect chain.
    let client_id = match &params.client_id {
        Some(v) => v.as_str(),
        None => {
            return (StatusCode::BAD_REQUEST, "missing client_id").into_response();
        }
    };
    let redirect_uri = params.redirect_uri.as_deref().unwrap_or("");
    let state = params.state.as_deref().unwrap_or("");
    let scope = params.scope.as_deref().unwrap_or("");

    // Reflect the query string on the consent link so the second
    // request has the full set of parameters we need to mint the
    // code + call back.
    let consent_query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair(
            "response_type",
            params.response_type.as_deref().unwrap_or("code"),
        )
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", scope)
        .append_pair("state", state)
        .append_pair("nonce", params.nonce.as_deref().unwrap_or(""))
        .append_pair(
            "code_challenge",
            params.code_challenge.as_deref().unwrap_or(""),
        )
        .append_pair(
            "code_challenge_method",
            params.code_challenge_method.as_deref().unwrap_or("S256"),
        )
        .finish();

    let body = format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Mock OP — sign in</title>
<style>
  body {{ font-family: system-ui, -apple-system, sans-serif; max-width: 32rem; margin: 3rem auto; padding: 0 1rem; color: #222; }}
  .card {{ border: 1px solid #ccc; border-radius: 0.5rem; padding: 1.5rem; }}
  h1 {{ margin-top: 0; font-size: 1.25rem; }}
  a.btn {{ display: inline-block; padding: 0.6rem 1rem; background: #2563eb; color: white; border-radius: 0.25rem; text-decoration: none; }}
  code {{ font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 0.85rem; }}
</style>
</head>
<body>
  <div class="card">
    <h1>Mock OpenID Provider</h1>
    <p>
      Client <code>{client_id}</code> is asking to sign you in
      with scope <code>{scope}</code>.
    </p>
    <p>
      This is a mock IdP running in-process for the
      <code>examples/auth-oidc</code> showcase. No real credentials
      are checked; clicking below signs you in as
      <code>{SEED_SUBJECT}</code>.
    </p>
    <p>
      <a class="btn" data-testid="mock-op-consent" href="/authorize/consent?{consent_query}">
        Sign in as {SEED_SUBJECT}
      </a>
    </p>
  </div>
</body>
</html>
"#
    );
    Html(body).into_response()
}

/// Mint a fresh code, stash the PKCE challenge + nonce, and redirect
/// back to the SP's `redirect_uri` with `?code=<code>&state=<state>`.
async fn op_authorize_consent_handler(
    State(st): State<MockOpState>,
    Query(params): Query<AuthorizeParams>,
) -> Response {
    let redirect_uri = match &params.redirect_uri {
        Some(v) if !v.is_empty() => v.clone(),
        _ => {
            return (StatusCode::BAD_REQUEST, "missing redirect_uri").into_response();
        }
    };
    // The mock hard-codes the expected redirect URI — any other
    // value is an open-redirect attempt.
    if redirect_uri != st.redirect_uri {
        return (
            StatusCode::BAD_REQUEST,
            format!(
                "unregistered redirect_uri {redirect_uri:?}; expected {:?}",
                st.redirect_uri
            ),
        )
            .into_response();
    }
    let client_id = params.client_id.clone().unwrap_or_default();
    let code_challenge = params.code_challenge.clone().unwrap_or_default();
    if code_challenge.is_empty() {
        return (StatusCode::BAD_REQUEST, "missing code_challenge (mock requires PKCE)")
            .into_response();
    }
    let code = random_token();
    let state = params.state.clone().unwrap_or_default();

    st.codes.write().await.push(PendingCode {
        code: code.clone(),
        nonce: params.nonce.clone(),
        code_challenge,
        subject: SEED_SUBJECT.to_string(),
        client_id,
    });

    let sep = if redirect_uri.contains('?') { '&' } else { '?' };
    let location = format!(
        "{redirect_uri}{sep}code={}&state={}",
        urlencoding_encode(&code),
        urlencoding_encode(&state)
    );
    let mut resp = Response::new(axum::body::Body::empty());
    *resp.status_mut() = StatusCode::FOUND;
    resp.headers_mut()
        .insert(axum::http::header::LOCATION, HeaderValue::from_str(&location).unwrap());
    resp
}

/// Request body for `POST /token`. Sent as
/// `application/x-www-form-urlencoded` per RFC 6749.
#[derive(Debug, Deserialize)]
struct TokenRequest {
    grant_type: String,
    code: String,
    redirect_uri: String,
    client_id: String,
    code_verifier: String,
}

async fn op_token_handler(
    State(st): State<MockOpState>,
    axum::Form(req): axum::Form<TokenRequest>,
) -> Response {
    if req.grant_type != "authorization_code" {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "unsupported_grant_type"})),
        )
            .into_response();
    }
    if req.redirect_uri != st.redirect_uri {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid_grant", "error_description": "redirect_uri mismatch"})),
        )
            .into_response();
    }

    // Take-out the pending code (single-use).
    let pending = {
        let mut codes = st.codes.write().await;
        let idx = codes.iter().position(|c| c.code == req.code);
        idx.map(|i| codes.swap_remove(i))
    };
    let pending = match pending {
        Some(p) => p,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "invalid_grant", "error_description": "unknown code"})),
            )
                .into_response();
        }
    };

    if pending.client_id != req.client_id {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid_client"})),
        )
            .into_response();
    }

    // Verify PKCE (S256): base64url(sha256(verifier)) == stashed challenge.
    if !verify_pkce_s256(&req.code_verifier, &pending.code_challenge) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid_grant", "error_description": "PKCE verification failed"})),
        )
            .into_response();
    }

    // --- issue tokens ---
    let now = now_secs();
    let mut claims = serde_json::Map::new();
    claims.insert("iss".into(), json!(st.issuer));
    claims.insert("sub".into(), json!(pending.subject));
    claims.insert("aud".into(), json!(req.client_id));
    claims.insert("iat".into(), json!(now));
    claims.insert("exp".into(), json!(now + 300));
    if let Some(n) = &pending.nonce {
        claims.insert("nonce".into(), json!(n));
    }
    // Reference OIDC-standard profile claims — the SP maps these
    // onto `PrincipalClaim` per D-016's opt-in policy.
    claims.insert("email".into(), json!(pending.subject));
    claims.insert("email_verified".into(), json!(true));
    claims.insert("name".into(), json!("Alice Example"));
    claims.insert("preferred_username".into(), json!("alice"));

    let claims_json = serde_json::Value::Object(claims).to_string();
    let mut header_extra = serde_json::Map::new();
    header_extra.insert("kid".into(), json!(st.key.kid.clone()));
    let seed = st.key.signing.to_bytes();
    let id_token = identity_oidc::jwt::encode_with_header(
        identity_oidc::jwt::Algorithm::EdDsa,
        &header_extra,
        &claims_json,
        &seed,
    )
    .expect("sign id_token");
    let access_token = random_token();

    let body = json!({
        "access_token": access_token,
        "token_type": "Bearer",
        "expires_in": 300,
        "id_token": id_token,
        "scope": "openid profile email",
    });
    Json(body).into_response()
}

// ---------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn random_token() -> String {
    let mut b = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut b);
    URL_SAFE_NO_PAD.encode(b)
}

fn verify_pkce_s256(verifier: &str, challenge: &str) -> bool {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(verifier.as_bytes());
    let want = URL_SAFE_NO_PAD.encode(h.finalize());
    want == challenge
}

fn urlencoding_encode(s: &str) -> String {
    // Minimal — url::form_urlencoded is what the crate uses in the
    // real code. For the mock's redirect location we build a simple
    // query using its byte serializer.
    let mut out = String::new();
    for byte in s.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Permissive CORS for the Vite dev server on `http://localhost:5303`.
/// Credentials on — the session cookie MUST cross the origin boundary
/// for the demo to work when a developer hits the raw backend origin
/// (curl / a different origin) during debugging. The primary browser
/// flow proxies through Vite so it's same-origin.
fn cors_for_local_vite() -> tower_http::cors::CorsLayer {
    tower_http::cors::CorsLayer::new()
        .allow_origin("http://localhost:5303".parse::<HeaderValue>().unwrap())
        .allow_credentials(true)
        .allow_headers(tower_http::cors::AllowHeaders::mirror_request())
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
}
