//! Integration tests for the `AuthedPrincipal` FromRequestParts extractor.
//!
//! These drive the extractor through the live axum router on the gated
//! `/v1/machines/admit` route so both the extractor's rejection paths and its
//! wiring on that route are exercised. Focused route-wiring tests live in
//! `admit_gating.rs`.

mod common;

use axum_test::TestServer;
use common::{
    build_control_state_no_auth, build_control_state_with_auth, mint_expired_session, mk_router,
    mk_start_request,
};

#[tokio::test]
async fn extractor_missing_authorization_header_returns_401() {
    let (state, _auth) = build_control_state_with_auth("localhost", "http://localhost:9090", 60);
    let server = TestServer::new(mk_router(state)).unwrap();

    let resp = server.post("/v1/machines/admit").json(&mk_start_request()).await;
    resp.assert_status_unauthorized();
    let body: serde_json::Value = resp.json();
    assert_eq!(body["error"], "missing Authorization header");
}

#[tokio::test]
async fn extractor_missing_bearer_prefix_returns_401() {
    let (state, _auth) = build_control_state_with_auth("localhost", "http://localhost:9090", 60);
    let server = TestServer::new(mk_router(state)).unwrap();

    let resp = server
        .post("/v1/machines/admit")
        .add_header("authorization", "Token abc")
        .json(&mk_start_request())
        .await;
    resp.assert_status_unauthorized();
    let body: serde_json::Value = resp.json();
    assert_eq!(body["error"], "expected 'Bearer <token>'");
}

#[tokio::test]
async fn extractor_bearer_without_trailing_space_returns_401() {
    // `strip_prefix("Bearer ")` requires the trailing space; a header with
    // just `Bearer` and nothing else must reject through the prefix branch.
    let (state, _auth) = build_control_state_with_auth("localhost", "http://localhost:9090", 60);
    let server = TestServer::new(mk_router(state)).unwrap();

    let resp = server
        .post("/v1/machines/admit")
        .add_header("authorization", "Bearer")
        .json(&mk_start_request())
        .await;
    resp.assert_status_unauthorized();
    let body: serde_json::Value = resp.json();
    assert_eq!(body["error"], "expected 'Bearer <token>'");
}

#[tokio::test]
async fn extractor_unknown_session_returns_401() {
    let (state, _auth) = build_control_state_with_auth("localhost", "http://localhost:9090", 60);
    let server = TestServer::new(mk_router(state)).unwrap();

    let resp = server
        .post("/v1/machines/admit")
        .authorization_bearer("deadbeef-never-minted")
        .json(&mk_start_request())
        .await;
    resp.assert_status_unauthorized();
    let body: serde_json::Value = resp.json();
    assert_eq!(body["error"], "invalid or expired session");
}

#[tokio::test]
async fn extractor_expired_session_returns_401() {
    // Mint a session with expiry in the distant past (see
    // `mint_expired_session` docs) so `lookup_session` hits its `is_expired`
    // branch without needing a `sleep`.
    let (state, auth) = build_control_state_with_auth("localhost", "http://localhost:9090", 1);
    let token = mint_expired_session(&auth, "alice").await;
    let server = TestServer::new(mk_router(state)).unwrap();

    let resp = server
        .post("/v1/machines/admit")
        .authorization_bearer(&token)
        .json(&mk_start_request())
        .await;
    resp.assert_status_unauthorized();
    let body: serde_json::Value = resp.json();
    assert_eq!(body["error"], "invalid or expired session");
}

#[tokio::test]
async fn extractor_dev_mode_no_auth_state_returns_synthetic_principal() {
    // Dev-mode fallback: `state.auth == None` → extractor short-circuits and
    // hands the handler a `dev` principal without inspecting headers at all.
    let state = build_control_state_no_auth();
    let server = TestServer::new(mk_router(state)).unwrap();

    let resp = server.post("/v1/machines/admit").json(&mk_start_request()).await;
    resp.assert_status_ok();
    let body: serde_json::Value = resp.json();
    assert_eq!(body["status"], "admitted");
    assert_eq!(body["caller"], "dev");
    assert_eq!(body["execution_request"]["caller"], "dev");
}
