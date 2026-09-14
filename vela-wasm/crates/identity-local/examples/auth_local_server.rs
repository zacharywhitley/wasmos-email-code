//! `auth-local-server` — the axum backend for the `examples/auth-local`
//! Vite frontend.
//!
//! Small enough (~200 LOC) that it ships as an example binary on the
//! identity-local crate rather than as its own workspace member. Run
//! via:
//!
//! ```sh
//! cargo run --example auth-local-server -p identity-local
//! ```
//!
//! Listens on `127.0.0.1:8090`. Vite (`examples/auth-local/vite.config.mjs`)
//! proxies `/identity/*` and `/demo/*` to this port. `dev_mode = true`
//! so `POST /identity/local/register` is enabled and the `dev_login`
//! seeding path is used at startup to pre-create `alice`.
//!
//! Not a production server — the session cookie is `Secure = false`
//! (see `insecure_for_local_dev`) so it works over plaintext http on
//! localhost. The registered `require!` policy at
//! `POST /demo/protected` is what the frontend's "Do the protected
//! thing" button hits.

use std::sync::Arc;

use axum::{
    extract::Extension,
    http::{HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde_json::json;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use identity_local::{dev_login, install_local, InMemoryStore, LocalConfig, LocalIdentityStore};
use wasmos_auth::{
    require,
    session::{SessionLayer, SigningKey, SESSION_COOKIE_NAME},
    DevProvider, Principal, SharedAuth,
};

const LISTEN_ADDR: &str = "127.0.0.1:8090";
/// The seeded user the frontend nudges the visitor toward on first
/// load. Written into the InMemoryStore at boot; also the target of
/// the `vela dev --as alice` short-circuit example route below.
const SEED_USER: &str = "alice";
const SEED_PASSWORD: &str = "sekret";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let store = Arc::new(InMemoryStore::default());
    // Seed the default user so a fresh clone can log in without
    // registering first. Idempotent — a duplicate returns AlreadyExists
    // which we swallow.
    match store.create_user(SEED_USER, SEED_PASSWORD).await {
        Ok(_) => tracing::info!(user = SEED_USER, "seeded default user"),
        Err(identity_local::IdentityError::AlreadyExists(_)) => {}
        Err(e) => return Err(format!("failed to seed default user: {e}").into()),
    }

    let layer = SessionLayer::new(SigningKey::generate()).insecure_for_local_dev();
    let auth: SharedAuth = Arc::new(DevProvider::new());

    let config = LocalConfig {
        store: store.clone(),
        layer: layer.clone(),
        dev_mode: true,
    };

    // Application routes — installed BEFORE `install_local` so the
    // session middleware wraps them too. `install_local` calls `.layer`
    // on the merged router, so any route added upstream picks up the
    // session extension.
    let app_routes = Router::new()
        .route("/demo/protected", get(protected_handler))
        .route("/demo/whoami", get(whoami_handler))
        .route(
            &format!("/demo/dev-login-as/{}", SEED_USER),
            axum::routing::post(dev_login_seed_handler),
        )
        .layer(Extension(auth));

    let router = install_local(app_routes, config)
        .layer(cors_for_local_vite())
        .layer(Extension(store))
        .layer(Extension(layer));

    let listener = TcpListener::bind(LISTEN_ADDR).await?;
    tracing::info!("auth-local-server listening on http://{LISTEN_ADDR}");
    tracing::info!("seeded user: {SEED_USER} / {SEED_PASSWORD}");
    axum::serve(listener, router).await?;
    Ok(())
}

/// Handler for the protected demo route. Wired through the
/// `wasmos_auth::require!` macro so an unauthenticated caller gets a
/// 401 (from the `Principal` extractor) and an authenticated one who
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

/// Public read of the current principal, if any. The frontend uses
/// this on load to render the "signed in as …" vs "sign in" state.
async fn whoami_handler(principal: Option<Extension<wasmos_auth::types::PrincipalRecord>>) -> Response {
    match principal {
        Some(Extension(p)) => Json(json!({ "principal": p })).into_response(),
        None => (StatusCode::NO_CONTENT, "").into_response(),
    }
}

/// The `vela dev --as <name>` short-circuit, exposed as a POST so the
/// frontend can trigger it with a single click. Bakes the session
/// cookie via `identity_local::dev_login`. Enabled unconditionally on
/// this dev server; a real app gates it behind `dev_mode`.
async fn dev_login_seed_handler(
    Extension(store): Extension<Arc<InMemoryStore>>,
    Extension(layer): Extension<SessionLayer>,
) -> Response {
    match dev_login(&*store, &layer, SEED_USER).await {
        Ok(cookie) => {
            let mut resp = Json(json!({
                "signed_in_as": SEED_USER,
                "cookie_name": SESSION_COOKIE_NAME,
            }))
            .into_response();
            resp.headers_mut()
                .append(axum::http::header::SET_COOKIE, cookie);
            resp
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// Permissive CORS for the Vite dev server on `http://localhost:5301`.
/// Credentials on — the session cookie MUST cross the origin boundary
/// for the demo to work; matches the SameSite=Strict cookie only when
/// the fetch is same-origin, which is why the frontend proxies through
/// Vite in the primary flow. This CORS layer covers the case where a
/// developer opens the raw server (curl / a different origin) during
/// debugging.
fn cors_for_local_vite() -> tower_http::cors::CorsLayer {
    tower_http::cors::CorsLayer::new()
        .allow_origin("http://localhost:5301".parse::<HeaderValue>().unwrap())
        .allow_credentials(true)
        .allow_headers(tower_http::cors::AllowHeaders::mirror_request())
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
}
