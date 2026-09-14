//! End-to-end route-boundary smoke tests.
//!
//! Wires the session middleware + a route protected by the `require!`
//! macro against the [`DevProvider`] and asserts the accept / reject
//! paths behave as documented. Uses `axum-test` for the transport
//! (same as `passkey-server`'s integration tests).

use std::sync::Arc;

use axum::extract::Extension;
use axum::http::StatusCode;
use axum::middleware;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use axum_test::TestServer;

use wasmos_auth::provider::{DevProvider, PolicyMap, SharedAuth};
use wasmos_auth::session::{
    session_mw, MemorySessionStore, SessionLayer, SigningKey, SESSION_COOKIE_NAME,
};
use wasmos_auth::types::{Effect, PrincipalKind, PrincipalRecord};
use wasmos_auth::{require, Principal};

async fn read_document(
    principal: Principal,
    Extension(auth): Extension<SharedAuth>,
) -> Result<String, Response> {
    require!(auth, principal, "document.read", "doc-42");
    Ok(format!("hello, {}", principal.id))
}

async fn write_document(
    principal: Principal,
    Extension(auth): Extension<SharedAuth>,
) -> Result<String, Response> {
    require!(auth, principal, "document.write", "doc-42");
    Ok(format!("wrote as {}", principal.id))
}

fn app(layer: SessionLayer, auth: SharedAuth) -> Router {
    Router::new()
        .route("/read", get(read_document))
        .route("/write", get(write_document))
        .layer(Extension(auth))
        .layer(middleware::from_fn_with_state(layer.clone(), session_mw))
        .with_state(())
}

/// Seed a session in the store and return the signed cookie value the
/// client should send.
async fn seed_session(layer: &SessionLayer, id: &str) -> String {
    let (sid, _hv) = layer
        .mint_session(
            PrincipalRecord::new(id, PrincipalKind::HumanUser, "vela:local"),
            "rev-1",
        )
        .await
        .expect("mint");
    // Re-derive the cookie value so we can echo it back on the request
    // (mint_session returns the Set-Cookie header value, not the raw
    // cookie value; both derive from the same sign).
    wasmos_auth::session::SessionCookie::sign(&sid, &layer.key)
}

#[tokio::test]
async fn no_session_returns_401() {
    let layer = SessionLayer::new(SigningKey::generate())
        .with_store(Arc::new(MemorySessionStore::default()));
    let auth: SharedAuth = Arc::new(DevProvider::new());
    let server = TestServer::new(app(layer, auth)).unwrap();

    let resp = server.get("/read").await;
    resp.assert_status(StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn session_with_permissive_dev_provider_allows() {
    let store = Arc::new(MemorySessionStore::default());
    let layer = SessionLayer::new(SigningKey::generate()).with_store(store.clone());
    let auth: SharedAuth = Arc::new(DevProvider::new());
    let cookie = seed_session(&layer, "alice").await;
    let server = TestServer::new(app(layer, auth)).unwrap();

    let resp = server
        .get("/read")
        .add_header(
            axum::http::header::COOKIE,
            format!("{SESSION_COOKIE_NAME}={cookie}"),
        )
        .await;
    resp.assert_status_ok();
    resp.assert_text("hello, alice");
}

#[tokio::test]
async fn dev_provider_deny_rule_returns_403() {
    let store = Arc::new(MemorySessionStore::default());
    let layer = SessionLayer::new(SigningKey::generate()).with_store(store.clone());
    let auth: SharedAuth = Arc::new(
        DevProvider::new().with_policy(
            PolicyMap::new().with_rule("document.write", "doc-42", Effect::Deny),
        ),
    );
    let cookie = seed_session(&layer, "alice").await;
    let server = TestServer::new(app(layer, auth)).unwrap();

    let resp = server
        .get("/write")
        .add_header(
            axum::http::header::COOKIE,
            format!("{SESSION_COOKIE_NAME}={cookie}"),
        )
        .await;
    resp.assert_status(StatusCode::FORBIDDEN);
    assert!(resp.text().contains("dev-policy-deny"));

    // The read path with no matching rule still allows (permissive
    // default).
    let resp = server
        .get("/read")
        .add_header(
            axum::http::header::COOKIE,
            format!("{SESSION_COOKIE_NAME}={cookie}"),
        )
        .await;
    resp.assert_status_ok();
}

#[tokio::test]
async fn tampered_cookie_is_ignored() {
    let store = Arc::new(MemorySessionStore::default());
    let layer = SessionLayer::new(SigningKey::generate()).with_store(store.clone());
    let auth: SharedAuth = Arc::new(DevProvider::new());
    let cookie = seed_session(&layer, "alice").await;
    // Flip the payload's first char.
    let mut tampered = cookie.clone();
    let bytes = unsafe { tampered.as_bytes_mut() };
    bytes[0] = if bytes[0] == b'a' { b'b' } else { b'a' };
    let server = TestServer::new(app(layer, auth)).unwrap();

    let resp = server
        .get("/read")
        .add_header(
            axum::http::header::COOKIE,
            format!("{SESSION_COOKIE_NAME}={tampered}"),
        )
        .await;
    // Tampered = middleware drops the session; the route's Principal
    // extractor then rejects with 401.
    resp.assert_status(StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn middleware_issues_csrf_cookie_when_absent() {
    let layer = SessionLayer::new(SigningKey::generate());
    let auth: SharedAuth = Arc::new(DevProvider::new());
    let server = TestServer::new(app(layer, auth)).unwrap();

    let resp = server.get("/read").await;
    // Even on a 401 the CSRF cookie should be issued.
    let set_cookie = resp.headers().get_all(axum::http::header::SET_COOKIE);
    let mut saw_csrf = false;
    for hv in set_cookie {
        let s = hv.to_str().unwrap_or("");
        if s.starts_with(&format!("{}=", wasmos_auth::session::CSRF_COOKIE_NAME)) {
            saw_csrf = true;
            assert!(
                s.contains("SameSite=Strict"),
                "CSRF cookie missing SameSite=Strict: {s}"
            );
        }
    }
    assert!(saw_csrf, "middleware did not issue a CSRF cookie");
}

#[tokio::test]
async fn dev_provider_derive_enforces_delegation_flag() {
    // Whitebox check that goes through the shared derive_impl via
    // the provider trait — a non-delegable grant refuses `derive`.
    use wasmos_auth::provider::RuntimeAuth;
    use wasmos_auth::types::{Authority, DelegationConstraints, Restriction};

    let source = Authority {
        subject: Arc::from("alice"),
        resource: Arc::from("doc-42"),
        operation: Arc::from("write"),
        scope: None,
        expires_at: None,
        delegation_constraints: DelegationConstraints::none(),
        issuer: Arc::from("vela:test"),
        audience: None,
        revocation_id: Arc::from("rev-1"),
        provenance: None,
        caveats: vec![],
    };
    let dev = DevProvider::new();
    let err = dev
        .derive(
            source,
            Restriction {
                operation: Some(Arc::from("read")),
                ..Restriction::default()
            },
        )
        .await
        .expect_err("non-delegable grant must refuse derive");
    let s = format!("{err}");
    assert!(s.contains("delegation refused"), "err was: {s}");
}
