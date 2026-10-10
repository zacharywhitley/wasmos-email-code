//! C — POST /v1/machines/smol dispatch tests.
//!
//! Covers the HTTP marshaling + error mapping around
//! `smol_realizer::deploy`. The SDK is not actually driven (no
//! SMOL_CLOUD_TOKEN in CI); instead we exercise the shapes that fail
//! early (invalid reference, missing pack path) and assert on the
//! status codes the handler maps them to.

#![cfg(feature = "smol")]

mod common;

use axum_test::TestServer;
use serde_json::json;

#[tokio::test]
async fn smol_route_rejects_invalid_reference_with_400() {
    let state = common::build_control_state_no_auth();
    let server = TestServer::new(common::mk_router(state)).unwrap();

    let resp = server
        .post("/v1/machines/smol")
        .json(&json!({
            "registry_ref": "no-namespace-no-tag"
        }))
        .await;

    resp.assert_status_bad_request();
    let body: serde_json::Value = resp.json();
    let err = body.get("error").and_then(|v| v.as_str()).unwrap_or("");
    assert!(
        err.contains("missing namespace") || err.contains("missing tag") || err.contains("invalid"),
        "body did not look like an invalid-reference error: {body}"
    );
}

#[tokio::test]
async fn smol_route_rejects_missing_pack_file_with_400() {
    let state = common::build_control_state_no_auth();
    let server = TestServer::new(common::mk_router(state)).unwrap();

    let resp = server
        .post("/v1/machines/smol")
        .json(&json!({
            "registry_ref": "library/go:latest",
            "pack_path": "/does/not/exist/anywhere.smolmachine",
        }))
        .await;

    resp.assert_status_bad_request();
    let body: serde_json::Value = resp.json();
    assert!(body.get("error").is_some(), "no error field: {body}");
}

#[tokio::test]
async fn smol_route_accepts_authless_request_in_dev_mode() {
    // Dev mode: AuthedPrincipal short-circuits to a synthetic `dev`
    // principal (see controld auth::AuthedPrincipal). This verifies the
    // extractor path reaches our handler without requiring a webauthn
    // round trip.
    let state = common::build_control_state_no_auth();
    let server = TestServer::new(common::mk_router(state)).unwrap();

    // Minimal body with a valid reference. The SDK dispatch will fail
    // without a token / live cloud; we just want to prove the request
    // reached the handler (status != 401/404/405/415).
    let resp = server
        .post("/v1/machines/smol")
        .json(&json!({"registry_ref": "library/go:latest"}))
        .await;

    let status = resp.status_code();
    assert!(
        status != 401 && status != 404 && status != 405 && status != 415,
        "handler was not reached in dev mode; status = {status}, body = {}",
        resp.text()
    );
}
