//! Axum routes for the local identity provider.
//!
//! Three routes:
//!
//! - `POST /identity/local/register` — dev-only (guarded by
//!   `LocalConfig::dev_mode`). Creates a new user record. Returns
//!   `201 Created` with a JSON body `{"principal": {...}}`.
//! - `POST /identity/local/login` — verifies credentials; on success
//!   mints a session via [`SessionLayer::mint_session`] and returns
//!   `200 OK` with the principal JSON in the body AND the
//!   `Set-Cookie: vela.sid=...` header the browser must echo.
//! - `POST /identity/local/logout` — revokes the session (if any) and
//!   returns `204 No Content`. Idempotent.
//!
//! # Wiring
//!
//! Call [`install_local`] with a mounted axum router; it mounts the
//! three routes above and layers on the [`session_mw`] middleware so
//! downstream routes can extract [`wasmos_auth::Principal`].
//!
//! # Response shape choice
//!
//! Bodies are minimal JSON envelopes — a downstream deployment that
//! wants a richer error/success shape wraps the store trait directly
//! and mounts its own routes. The default shape is chosen to be
//! easily consumable by `@vela/identity-local`'s browser-side
//! adapter.

use std::sync::Arc;

use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use wasmos_auth::session::{
    session_mw, SessionId, SessionLayer, SESSION_COOKIE_NAME,
};
use wasmos_auth::types::PrincipalRecord;

use crate::respond_with_session_cookie;
use crate::store::{IdentityError, LocalIdentityStore};

/// Config bundle passed to [`install_local`]. Cheap to clone —
/// `store` is `Arc`-wrapped; `SessionLayer` is already clone-cheap.
///
/// `dev_mode = true` unlocks the `/register` route (dev signup) and
/// authorises `dev_login`. Production deployments MUST set it `false`;
/// a signup flow on a production identity provider is a separate route
/// (rate-limited, email-verified) not shipped here.
#[derive(Clone)]
pub struct LocalConfig {
    pub store: Arc<dyn LocalIdentityStore>,
    pub layer: SessionLayer,
    pub dev_mode: bool,
}

impl std::fmt::Debug for LocalConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalConfig")
            .field("dev_mode", &self.dev_mode)
            .field("layer", &"SessionLayer{..}")
            .field("store", &"Arc<dyn LocalIdentityStore>")
            .finish()
    }
}

/// Mount the local identity provider's routes on `router` and layer on
/// the session middleware. Returns the composed router. Chain-friendly:
///
/// ```ignore
/// let router = install_local(Router::new(), config)
///     .route("/protected", get(protected));
/// ```
///
/// The session middleware is attached with `.layer(...)`, so every
/// route on the returned router (including any added downstream) has
/// its `Principal` extractor populated.
#[must_use]
pub fn install_local(router: Router, config: LocalConfig) -> Router {
    let layer = config.layer.clone();
    // Build the identity-local sub-router with `LocalConfig` state,
    // then merge it into the caller's router (which is `Router<()>`).
    // The session middleware wraps the merged whole so every route on
    // the returned router — including any the caller adds downstream —
    // sees a populated `Principal` extension when a live session is
    // present.
    let local_routes: Router = Router::new()
        .route("/identity/local/register", post(register_handler))
        .route("/identity/local/login", post(login_handler))
        .route("/identity/local/logout", post(logout_handler))
        .route(
            "/identity/local/current",
            axum::routing::get(current_handler),
        )
        .with_state(config);
    router
        .merge(local_routes)
        .layer(axum::middleware::from_fn_with_state(layer, session_mw))
}

/// Request body for `/identity/local/register`.
#[derive(Debug, Clone, Deserialize)]
pub struct RegisterRequest {
    pub username: String,
    pub password: String,
}

/// Request body for `/identity/local/login`.
#[derive(Debug, Clone, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

/// Response body for `/register` and `/login` — the fresh principal.
#[derive(Debug, Clone, Serialize)]
pub struct PrincipalEnvelope {
    pub principal: PrincipalRecord,
}

async fn register_handler(
    State(config): State<LocalConfig>,
    Json(req): Json<RegisterRequest>,
) -> Response {
    if !config.dev_mode {
        return (
            StatusCode::NOT_FOUND,
            "register is disabled outside dev_mode",
        )
            .into_response();
    }
    if req.username.is_empty() || req.password.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            "username and password must be non-empty",
        )
            .into_response();
    }
    match config.store.create_user(&req.username, &req.password).await {
        Ok(principal) => (
            StatusCode::CREATED,
            Json(PrincipalEnvelope { principal }),
        )
            .into_response(),
        Err(IdentityError::AlreadyExists(_)) => (
            StatusCode::CONFLICT,
            "user already exists",
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("register failed: {e}"),
        )
            .into_response(),
    }
}

async fn login_handler(
    State(config): State<LocalConfig>,
    Json(req): Json<LoginRequest>,
) -> Response {
    if req.username.is_empty() || req.password.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            "username and password must be non-empty",
        )
            .into_response();
    }
    match config.store.verify(&req.username, &req.password).await {
        Ok(principal) => {
            let revocation_id: Arc<str> =
                Arc::from(format!("local:{}", principal.id));
            respond_with_session_cookie(
                &config.layer,
                principal.clone(),
                revocation_id,
                (StatusCode::OK, Json(PrincipalEnvelope { principal })),
            )
            .await
        }
        // Collapse UnknownUser + WrongPassword into a single 401 on
        // the wire so response timing / body content doesn't leak
        // which of the two failed.
        Err(IdentityError::UnknownUser(_) | IdentityError::WrongPassword) => {
            (StatusCode::UNAUTHORIZED, "invalid credentials").into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("login failed: {e}"),
        )
            .into_response(),
    }
}

async fn logout_handler(
    State(config): State<LocalConfig>,
    sid: Option<Extension<SessionId>>,
) -> Response {
    // `Option<Extension<SessionId>>` is `Some` iff `session_mw` found a
    // live session on the incoming request. Revoke it server-side so
    // any parallel tab with the same cookie can't continue using it.
    if let Some(Extension(sid)) = sid {
        config.layer.store.revoke(&sid).await;
    }
    // Also expire the client's cookie by re-issuing with Max-Age=0 so
    // even if server-side revocation races, the browser stops
    // presenting it.
    let expire = expire_session_cookie(&config.layer);
    let mut resp = (StatusCode::NO_CONTENT, "").into_response();
    resp.headers_mut()
        .append(axum::http::header::SET_COOKIE, expire);
    resp
}

/// GET /identity/local/current — returns the current principal (or
/// `204 No Content` when unauthenticated). Used by the browser-side
/// `@vela/identity-local` package on init to hydrate the cached
/// principal.
async fn current_handler(
    principal: Option<Extension<PrincipalRecord>>,
) -> Response {
    match principal {
        Some(Extension(p)) => (
            StatusCode::OK,
            Json(PrincipalEnvelope { principal: p }),
        )
            .into_response(),
        None => (StatusCode::NO_CONTENT, "").into_response(),
    }
}

/// Build a `Set-Cookie` value that expires the session cookie
/// client-side. Same attributes as the mint path so the browser
/// matches the record (per RFC 6265 §5.3, an expiring cookie must
/// match Path + Domain + Secure).
fn expire_session_cookie(layer: &SessionLayer) -> axum::http::HeaderValue {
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
    axum::http::HeaderValue::from_str(&cookie).expect("cookie chars are ASCII")
}

// Note: axum's `Option<Extension<T>>` is the extractor used above so
// unauthenticated requests to `/logout` and `/current` don't fault the
// route with a 500. `Extension<Option<T>>` is a different shape (an
// extension that carries an `Option`) and would require the middleware
// to always insert one; the `Option<Extension<_>>` form matches the
// actual insertion pattern in `wasmos_auth::session::session_mw`.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::InMemoryStore;

    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;
    use wasmos_auth::session::SigningKey;

    fn make_router(dev_mode: bool) -> (Router, Arc<InMemoryStore>) {
        let store = Arc::new(InMemoryStore::default());
        let layer = SessionLayer::new(SigningKey::generate())
            .insecure_for_local_dev();
        let config = LocalConfig {
            store: store.clone(),
            layer,
            dev_mode,
        };
        (install_local(Router::new(), config), store)
    }

    async fn call(
        router: &Router,
        method: &str,
        uri: &str,
        body: &str,
    ) -> Response {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(body.to_owned()))
            .unwrap();
        router.clone().oneshot(req).await.unwrap()
    }

    #[tokio::test]
    async fn register_creates_user_when_dev_mode() {
        let (router, store) = make_router(true);
        let resp = call(
            &router,
            "POST",
            "/identity/local/register",
            r#"{"username":"alice","password":"sekret"}"#,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        assert!(store.get("alice").await.is_some());
    }

    #[tokio::test]
    async fn register_returns_404_when_not_dev_mode() {
        let (router, store) = make_router(false);
        let resp = call(
            &router,
            "POST",
            "/identity/local/register",
            r#"{"username":"alice","password":"sekret"}"#,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert!(store.get("alice").await.is_none());
    }

    #[tokio::test]
    async fn register_duplicate_returns_409() {
        let (router, _) = make_router(true);
        let _ = call(
            &router,
            "POST",
            "/identity/local/register",
            r#"{"username":"alice","password":"sekret"}"#,
        )
        .await;
        let resp = call(
            &router,
            "POST",
            "/identity/local/register",
            r#"{"username":"alice","password":"sekret"}"#,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn login_success_sets_session_cookie() {
        let (router, _) = make_router(true);
        let _ = call(
            &router,
            "POST",
            "/identity/local/register",
            r#"{"username":"alice","password":"sekret"}"#,
        )
        .await;
        let resp = call(
            &router,
            "POST",
            "/identity/local/login",
            r#"{"username":"alice","password":"sekret"}"#,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let cookie = resp
            .headers()
            .get_all(axum::http::header::SET_COOKIE)
            .into_iter()
            .find(|hv| {
                hv.to_str()
                    .ok()
                    .is_some_and(|s| s.starts_with("vela.sid="))
            })
            .expect("session cookie missing");
        let s = cookie.to_str().unwrap();
        assert!(s.contains("HttpOnly"));
        assert!(s.contains("SameSite=Strict"));
    }

    #[tokio::test]
    async fn login_wrong_password_returns_401() {
        let (router, _) = make_router(true);
        let _ = call(
            &router,
            "POST",
            "/identity/local/register",
            r#"{"username":"alice","password":"sekret"}"#,
        )
        .await;
        let resp = call(
            &router,
            "POST",
            "/identity/local/login",
            r#"{"username":"alice","password":"nope"}"#,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn login_unknown_user_returns_401() {
        let (router, _) = make_router(true);
        let resp = call(
            &router,
            "POST",
            "/identity/local/login",
            r#"{"username":"nobody","password":"sekret"}"#,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn login_missing_fields_returns_400() {
        let (router, _) = make_router(true);
        let resp = call(
            &router,
            "POST",
            "/identity/local/login",
            r#"{"username":"","password":""}"#,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn logout_returns_204_and_expires_cookie() {
        let (router, _) = make_router(true);
        let resp = call(&router, "POST", "/identity/local/logout", "").await;
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
        let cookie = resp
            .headers()
            .get_all(axum::http::header::SET_COOKIE)
            .into_iter()
            .find(|hv| {
                hv.to_str()
                    .ok()
                    .is_some_and(|s| s.starts_with("vela.sid="))
            })
            .expect("expiry cookie missing");
        assert!(cookie.to_str().unwrap().contains("Max-Age=0"));
    }

    #[tokio::test]
    async fn current_returns_204_when_unauthenticated() {
        let (router, _) = make_router(true);
        let resp = call(&router, "GET", "/identity/local/current", "").await;
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    }
}
