//! Focused gating tests for `POST /v1/machines/admit`.
//!
//! Deliberately separate from `auth_extractor.rs` so a failure here is
//! attributed to the route wiring (extractor is bound to the handler, admit
//! returns the signed ExecutionRequest shape), not extractor internals.

mod common;

use axum_test::TestServer;
use base64::Engine as _;
use common::{
    build_control_state_with_auth, mint_session_directly, mk_router, mk_start_request,
};
use ed25519_dalek::Verifier as _;
use webmachine_types::execution::ExecutionRequest;

#[tokio::test]
async fn admit_without_authorization_header_returns_401() {
    let (state, _auth) = build_control_state_with_auth("localhost", "http://localhost:9090", 60);
    let server = TestServer::new(mk_router(state)).unwrap();

    let resp = server.post("/v1/machines/admit").json(&mk_start_request()).await;
    resp.assert_status_unauthorized();
}

#[tokio::test]
async fn admit_with_directly_minted_session_returns_200_and_signed_execution_request() {
    let (state, auth) = build_control_state_with_auth("localhost", "http://localhost:9090", 60);
    let expected_vk = state.signing_key.verifying_key();
    let token = mint_session_directly(&auth, "alice").await;
    let server = TestServer::new(mk_router(state)).unwrap();

    let resp = server
        .post("/v1/machines/admit")
        .authorization_bearer(&token)
        .json(&mk_start_request())
        .await;
    resp.assert_status_ok();

    let body: serde_json::Value = resp.json();
    assert_eq!(body["status"], "admitted");
    assert_eq!(body["caller"], "alice");
    assert_eq!(body["execution_request"]["caller"], "alice");

    // The verifying key returned in the ExecutionRequest must be the same key
    // controld holds — this is what execd cross-checks.
    let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let vk_b64 = body["execution_request"]["signing_key"].as_str().unwrap();
    let vk_bytes = enc.decode(vk_b64).unwrap();
    assert_eq!(vk_bytes.as_slice(), expected_vk.to_bytes().as_slice());

    // Reconstruct the signed admission tuple and verify the signature.
    let machine_id = body["execution_request"]["machine_id"].as_str().unwrap();
    let machine_spec_digest = body["execution_request"]["machine_spec_digest"]
        .as_str()
        .unwrap();
    let sig_b64 = body["execution_request"]["signature"].as_str().unwrap();
    let sig_bytes = enc.decode(sig_b64).unwrap();
    let sig = ed25519_dalek::Signature::from_slice(&sig_bytes).unwrap();
    let payload = ExecutionRequest::admission_tuple_bytes(
        machine_id,
        machine_spec_digest,
        Some("alice"),
        Some(token.as_str()),
    );

    expected_vk
        .verify(&payload, &sig)
        .expect("admission tuple must verify against controld verifying key");
}
