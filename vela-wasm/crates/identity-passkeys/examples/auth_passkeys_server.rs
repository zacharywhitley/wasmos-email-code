//! `auth-passkeys-server` — the axum backend for the
//! `examples/auth-passkeys` Vite frontend.
//!
//! Small enough (~230 LOC) that it ships as an example binary on the
//! identity-passkeys crate rather than as its own workspace member —
//! same shape as `identity-local::examples::auth_local_server`. Run
//! via:
//!
//! ```sh
//! cargo run --example auth-passkeys-server -p identity-passkeys
//! ```
//!
//! Listens on `127.0.0.1:8091`. Vite
//! (`examples/auth-passkeys/vite.config.mjs`) proxies `/identity/*`
//! and `/demo/*` to this port. WebAuthn RP identifier is hardcoded to
//! `localhost` and RP origin to `http://localhost:5302` (the Vite dev
//! origin the browser sees) — a fresh clone runs out-of-the-box; a
//! deployment with a different host wires its own binary.
//!
//! Not a production server — the session cookie is `Secure = false`
//! (see `insecure_for_local_dev`) so it works over plaintext http on
//! localhost. The registered `require!` policy at
//! `POST /demo/protected` is what the frontend's "Do the protected
//! thing" button hits.
//!
//! # The one wrinkle: bridging the passkey `session_token` into the
//! # wasmos-auth `vela.sid` cookie
//!
//! `passkey-server::assert_finish` returns the newly-minted
//! `session_token` in the JSON response body — the passkey-server
//! shape is bearer-token-carried (`Authorization: Bearer …`) rather
//! than cookie-carried. Vela's session middleware, on the other hand,
//! reads a signed `vela.sid` cookie.
//!
//! Because the [`SessionBridgeStore`] parks passkey sessions in the
//! same [`SessionStore`] the [`SessionLayer`] reads from, the two
//! views are already looking at ONE table. What's still missing is the
//! wire hop that hands the browser a signed `vela.sid` cookie so the
//! session middleware finds the row on the next request. The
//! [`passkey_cookie_bridge_mw`] middleware below closes that gap:
//! after `POST /identity/passkeys/assert/finish` succeeds, it sniffs
//! the JSON body's `session_token`, signs it under the layer's
//! `SigningKey` via [`SessionCookie::sign`], and appends a
//! `Set-Cookie: vela.sid=…` header to the response. Downstream calls
//! carry the cookie and get authenticated principals exactly as if
//! they had gone through the local password flow.
//!
//! No modifications to the `identity-passkeys` crate itself — the
//! bridge is a piece of example-server-specific glue. A production
//! deployment that wants a different session-carrier shape (JWT,
//! opaque bearer) wires its own equivalent.

use std::sync::Arc;

use axum::{
    body::{to_bytes, Body},
    extract::{Extension, Request, State},
    http::{header::SET_COOKIE, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::json;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use identity_passkeys::{
    install_passkeys, PasskeyAdapter, PasskeyAdapterConfig, PasskeyConfig, PasskeyState,
};
use wasmos_auth::{
    require,
    session::{
        session_mw, MemorySessionStore, SessionCookie, SessionId as WasmosSessionId,
        SessionLayer, SigningKey, SESSION_COOKIE_NAME,
    },
    types::PrincipalRecord,
    DevProvider, Principal, SharedAuth,
};

const LISTEN_ADDR: &str = "127.0.0.1:8091";
/// The RP identifier the WebAuthn engine is scoped to. `"localhost"`
/// is the special-cased dev value that lets a plaintext-http origin
/// participate in the ceremony (browsers otherwise refuse WebAuthn on
/// non-`https:` origins).
const RP_ID: &str = "localhost";
/// Origin the browser must actually be on when running the ceremony —
/// matches the Vite dev server the frontend runs on. WebAuthn's
/// origin check will refuse a mismatch, so a deployment that moves the
/// Vite port has to update this constant too.
const RP_ORIGIN: &str = "http://localhost:5302";
const RP_NAME: &str = "Vela auth-passkeys example";
/// Passkey + session TTL in seconds. One hour is comfortable for a
/// demo; production is a policy call.
const SESSION_TTL_SECS: u64 = 3_600;
/// The Vite dev origin — used for the CORS layer so a developer
/// hitting the backend from a browser tab on 5302 (rather than via
/// the proxy) still gets sensible headers.
const CORS_ORIGIN: &str = "http://localhost:5302";
/// Cap on the buffered assert/finish response body. Well above the
/// ~200-byte JSON payload the route actually emits.
const ASSERT_FINISH_BODY_LIMIT: usize = 64 * 1024;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    // One in-memory session store shared between the wasmos-auth
    // session middleware and the passkey adapter's SessionBridgeStore.
    // The passkey ceremony's mint / lookup / revoke all end up
    // reading/writing THIS map, so a cookie the session_mw resolves is
    // the same row the passkey extractor would find.
    let session_store: Arc<dyn wasmos_auth::SessionStore> =
        Arc::new(MemorySessionStore::default());

    let layer = SessionLayer::new(SigningKey::generate())
        .with_store(Arc::clone(&session_store))
        .with_ttl_secs(SESSION_TTL_SECS)
        .insecure_for_local_dev();

    let adapter = PasskeyAdapter::build(PasskeyAdapterConfig {
        passkey: PasskeyConfig::new(RP_ID, RP_ORIGIN, RP_NAME, SESSION_TTL_SECS),
        session_store: Arc::clone(&session_store),
    })?;

    let auth: SharedAuth = Arc::new(DevProvider::new());

    // Demo + logout routes carry no state; the passkey routes carry
    // `PasskeyState`. Both merge into the outer stateless router.
    let app_routes = Router::new()
        .route("/demo/protected", post(protected_handler))
        .route("/demo/current", get(current_handler))
        .route("/identity/passkeys/logout", post(logout_handler))
        .layer(Extension(auth))
        .layer(Extension(layer.clone()));

    let passkey_routes = install_passkeys(Router::<PasskeyState>::new())
        .with_state(adapter.state.clone());

    // Layer order is inside-out — the LAST layer added is the
    // OUTERMOST. We want:
    //   request:  cors -> session_mw -> cookie_bridge -> handler
    //   response: handler -> cookie_bridge -> session_mw -> cors
    // so session_mw's CSRF cookie stamp sees the cookie_bridge's
    // vela.sid stamp already on the response and just appends alongside.
    let router = app_routes
        .merge(passkey_routes)
        .layer(axum::middleware::from_fn_with_state(
            layer.clone(),
            passkey_cookie_bridge_mw,
        ))
        .layer(axum::middleware::from_fn_with_state(
            layer.clone(),
            session_mw,
        ))
        .layer(cors_for_local_vite());

    let listener = TcpListener::bind(LISTEN_ADDR).await?;
    tracing::info!("auth-passkeys-server listening on http://{LISTEN_ADDR}");
    tracing::info!("RP id: {RP_ID}, RP origin: {RP_ORIGIN}");
    axum::serve(listener, router).await?;
    Ok(())
}

/// Handler for the protected demo route. Wired through the
/// `wasmos_auth::require!` macro so an unauthenticated caller gets a
/// 401 (from the [`Principal`] extractor) and an authenticated one who
/// somehow fails the authz policy gets a 403 (from the macro). The
/// `DevProvider` is permissive by default so any authenticated caller
/// passes; the point of the example is to show the *shape*, not to
/// exercise a deny path.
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

/// Public read of the current principal, if any. The frontend calls
/// this on load so a page refresh with a live session cookie re-hydrates
/// the "signed in" panel without re-running the WebAuthn ceremony.
///
/// Uses `Option<Extension<PrincipalRecord>>` rather than the
/// `MaybePrincipal` extractor because the latter isn't re-exported at
/// the crate root; the extension form matches auth-local-server's
/// `whoami` shape.
async fn current_handler(principal: Option<Extension<PrincipalRecord>>) -> Response {
    match principal {
        Some(Extension(p)) => Json(json!({ "principal": p })).into_response(),
        None => (StatusCode::NO_CONTENT, "").into_response(),
    }
}

/// Explicit logout — revokes the current session in the shared
/// [`SessionStore`] and instructs the browser to drop the `vela.sid`
/// cookie via a `Max-Age=0` re-issue. Idempotent: hitting it without
/// a session still returns 204 and still emits the expiry cookie.
async fn logout_handler(
    Extension(layer): Extension<SessionLayer>,
    sid: Option<Extension<WasmosSessionId>>,
) -> Response {
    if let Some(Extension(sid)) = sid {
        layer.store.revoke(&sid).await;
    }
    let expire = expire_session_cookie(&layer);
    let mut resp = (StatusCode::NO_CONTENT, "").into_response();
    resp.headers_mut().append(SET_COOKIE, expire);
    resp
}

/// Bridge middleware — after `POST /identity/passkeys/assert/finish`
/// succeeds, sniff the JSON `session_token`, sign it under the
/// [`SessionLayer`]'s key, and append a `Set-Cookie: vela.sid=…` header
/// so subsequent requests carry a cookie the wasmos-auth [`session_mw`]
/// can resolve.
///
/// Only intercepts the one route + only on success + only when the
/// body decodes as JSON with a `session_token` string. Every other
/// response passes through unchanged.
async fn passkey_cookie_bridge_mw(
    State(layer): State<SessionLayer>,
    req: Request,
    next: Next,
) -> Response {
    let is_assert_finish = req.method() == Method::POST
        && req.uri().path() == "/identity/passkeys/assert/finish";
    let resp = next.run(req).await;
    if !is_assert_finish || !resp.status().is_success() {
        return resp;
    }
    let (parts, body) = resp.into_parts();
    let bytes = match to_bytes(body, ASSERT_FINISH_BODY_LIMIT).await {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(error = %e, "assert/finish body too large / read failed");
            return Response::from_parts(parts, Body::empty());
        }
    };
    let token_opt = serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|v| {
            v.get("session_token")
                .and_then(|x| x.as_str().map(str::to_owned))
        });
    let mut resp = Response::from_parts(parts, Body::from(bytes));
    if let Some(token) = token_opt {
        let sid = WasmosSessionId(token);
        let cookie_value = build_session_cookie(&layer, &sid);
        match HeaderValue::from_str(&cookie_value) {
            Ok(hv) => {
                resp.headers_mut().append(SET_COOKIE, hv);
                tracing::debug!("assert/finish → set vela.sid session cookie");
            }
            Err(e) => tracing::warn!(error = %e, "assert/finish cookie header build failed"),
        }
    } else {
        tracing::debug!("assert/finish response had no session_token — skipping cookie bridge");
    }
    resp
}

/// Build the `Set-Cookie` value for a fresh session. Mirrors the
/// format `SessionLayer::mint_session` emits so a downstream deployment
/// that swaps out the mint path stays consistent.
fn build_session_cookie(layer: &SessionLayer, sid: &WasmosSessionId) -> String {
    format!(
        "{}={}; Path={}; HttpOnly; SameSite=Strict{}{}; Max-Age={}",
        SESSION_COOKIE_NAME,
        SessionCookie::sign(sid, &layer.key),
        layer.cookie_path,
        if layer.cookie_secure { "; Secure" } else { "" },
        match &layer.cookie_domain {
            Some(d) => format!("; Domain={d}"),
            None => String::new(),
        },
        layer.session_ttl_secs,
    )
}

/// Build a `Set-Cookie` value that expires the session cookie
/// client-side. Same attributes as the mint path so the browser
/// matches the record (per RFC 6265 §5.3, an expiring cookie must
/// match Path + Domain + Secure).
fn expire_session_cookie(layer: &SessionLayer) -> HeaderValue {
    let cookie = format!(
        "{}=; Path={}; HttpOnly; SameSite=Strict{}{}; Max-Age=0",
        SESSION_COOKIE_NAME,
        layer.cookie_path,
        if layer.cookie_secure { "; Secure" } else { "" },
        match &layer.cookie_domain {
            Some(d) => format!("; Domain={d}"),
            None => String::new(),
        },
    );
    HeaderValue::from_str(&cookie).expect("cookie chars are ASCII")
}

/// Permissive CORS for the Vite dev server on `http://localhost:5302`.
/// Credentials on — the session cookie MUST cross the origin boundary
/// for the demo to work; matches the SameSite=Strict cookie only when
/// the fetch is same-origin, which is why the frontend proxies through
/// Vite in the primary flow. This CORS layer covers the case where a
/// developer opens the raw server (curl, a different origin) during
/// debugging.
fn cors_for_local_vite() -> tower_http::cors::CorsLayer {
    tower_http::cors::CorsLayer::new()
        .allow_origin(CORS_ORIGIN.parse::<HeaderValue>().unwrap())
        .allow_credentials(true)
        .allow_headers(tower_http::cors::AllowHeaders::mirror_request())
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
}
