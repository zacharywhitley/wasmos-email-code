//! End-to-end WebAuthn ceremony over the live axum router.
//!
//! Register (SoftPasskey ↔ /v1/auth/register/*) → Assert
//! (SoftPasskey ↔ /v1/auth/assert/*) → use the returned bearer session
//! against the gated `/v1/machines/admit` route.
//!
//! Also asserts the returned `ExecutionRequest` signature verifies with the
//! controld verifying key — so the whole chain (WebAuthn ceremony → session
//! → gated route → signed admission tuple) is proven end-to-end and the
//! signed tuple binds the authenticated caller.

mod common;

use axum_test::TestServer;
use base64::Engine as _;
use common::{build_control_state_with_auth, mk_router, mk_start_request};
use ed25519_dalek::Verifier as _;
use webauthn_authenticator_rs::prelude::{
    CreationChallengeResponse, PublicKeyCredential, RegisterPublicKeyCredential,
    RequestChallengeResponse, Url, WebauthnAuthenticator,
};
use webauthn_authenticator_rs::softpasskey::SoftPasskey;
use webmachine_types::execution::ExecutionRequest;

const RP_ID: &str = "localhost";
const RP_ORIGIN: &str = "http://localhost:9090";

fn authenticator() -> WebauthnAuthenticator<SoftPasskey> {
    WebauthnAuthenticator::new(SoftPasskey::new(true))
}

fn origin_url() -> Url {
    Url::parse(RP_ORIGIN).unwrap()
}

/// Complete a registration ceremony against the live router, returning
/// nothing (the credential is now server-side for `username`).
async fn do_register(
    server: &TestServer,
    authenticator: &mut WebauthnAuthenticator<SoftPasskey>,
    username: &str,
) {
    #[derive(serde::Deserialize)]
    struct RegBegin {
        reg_challenge_id: String,
        challenge: CreationChallengeResponse,
    }

    let begin: RegBegin = server
        .post("/v1/auth/register/begin")
        .json(&serde_json::json!({"username": username}))
        .await
        .json();

    let credential: RegisterPublicKeyCredential = authenticator
        .do_registration(origin_url(), begin.challenge)
        .expect("SoftPasskey registration");

    let finish = server
        .post("/v1/auth/register/finish")
        .json(&serde_json::json!({
            "reg_challenge_id": begin.reg_challenge_id,
            "credential": credential,
        }))
        .await;
    finish.assert_status_ok();
    let body: serde_json::Value = finish.json();
    assert_eq!(body["status"], "registered");
    assert_eq!(body["username"], username);
}

/// Complete an assertion ceremony and return the minted session token.
async fn do_assert(
    server: &TestServer,
    authenticator: &mut WebauthnAuthenticator<SoftPasskey>,
    username: &str,
) -> (String, u64) {
    #[derive(serde::Deserialize)]
    struct AssertBegin {
        auth_challenge_id: String,
        challenge: RequestChallengeResponse,
    }
    #[derive(serde::Deserialize)]
    struct AssertFinish {
        session_token: String,
        expires_at_ms: u64,
        principal_id: String,
    }

    let begin: AssertBegin = server
        .post("/v1/auth/assert/begin")
        .json(&serde_json::json!({"username": username}))
        .await
        .json();

    let credential: PublicKeyCredential = authenticator
        .do_authentication(origin_url(), begin.challenge)
        .expect("SoftPasskey authentication");

    let finish = server
        .post("/v1/auth/assert/finish")
        .json(&serde_json::json!({
            "auth_challenge_id": begin.auth_challenge_id,
            "credential": credential,
        }))
        .await;
    finish.assert_status_ok();
    let body: AssertFinish = finish.json();
    assert_eq!(body.principal_id, username);
    assert!(!body.session_token.is_empty());
    (body.session_token, body.expires_at_ms)
}

#[tokio::test]
async fn full_webauthn_register_then_assert_round_trip_mints_session() {
    let (state, _auth) = build_control_state_with_auth(RP_ID, RP_ORIGIN, 3600);
    let server = TestServer::new(mk_router(state)).unwrap();
    let mut authn = authenticator();

    do_register(&server, &mut authn, "alice").await;
    let before_ms = now_ms();
    let (token, expires_at_ms) = do_assert(&server, &mut authn, "alice").await;

    // Expiry lands roughly `now + session_ttl_secs * 1000`. Allow a wide
    // window because CI clocks are noisy and `mint_session` reads its own
    // now_ms — we just want to make sure it's not stale.
    assert!(
        expires_at_ms >= before_ms + 3_600_000 - 5_000,
        "session expiry {} not close to now+ttl (before={})",
        expires_at_ms,
        before_ms,
    );
    assert!(!token.is_empty());
}

#[tokio::test]
async fn session_token_from_round_trip_gates_admit_and_returns_signed_execution_request() {
    let (state, _auth) = build_control_state_with_auth(RP_ID, RP_ORIGIN, 3600);
    let expected_vk = state.signing_key.verifying_key();
    let server = TestServer::new(mk_router(state)).unwrap();
    let mut authn = authenticator();

    do_register(&server, &mut authn, "alice").await;
    let (token, _expires) = do_assert(&server, &mut authn, "alice").await;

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

    // Verify the ed25519 signature end-to-end.
    let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let sig_bytes = enc
        .decode(body["execution_request"]["signature"].as_str().unwrap())
        .unwrap();
    let vk_bytes = enc
        .decode(body["execution_request"]["signing_key"].as_str().unwrap())
        .unwrap();
    assert_eq!(vk_bytes.as_slice(), expected_vk.to_bytes().as_slice());

    let machine_id = body["execution_request"]["machine_id"].as_str().unwrap();
    let machine_spec_digest = body["execution_request"]["machine_spec_digest"]
        .as_str()
        .unwrap();
    let sig = ed25519_dalek::Signature::from_slice(&sig_bytes).unwrap();
    let payload = ExecutionRequest::admission_tuple_bytes(
        machine_id,
        machine_spec_digest,
        Some("alice"),
        Some(token.as_str()),
    );
    expected_vk
        .verify(&payload, &sig)
        .expect("chain: WebAuthn ceremony → session → gated route → signed admission");
}

#[tokio::test]
async fn register_finish_replay_returns_400_on_second_use() {
    let (state, _auth) = build_control_state_with_auth(RP_ID, RP_ORIGIN, 3600);
    let server = TestServer::new(mk_router(state)).unwrap();
    let mut authn = authenticator();

    // Kick off a fresh register/begin so we can drive register/finish twice
    // with the same reg_challenge_id + credential.
    #[derive(serde::Deserialize)]
    struct RegBegin {
        reg_challenge_id: String,
        challenge: CreationChallengeResponse,
    }
    let begin: RegBegin = server
        .post("/v1/auth/register/begin")
        .json(&serde_json::json!({"username": "alice"}))
        .await
        .json();
    let credential: RegisterPublicKeyCredential = authn
        .do_registration(origin_url(), begin.challenge)
        .unwrap();

    let body = serde_json::json!({
        "reg_challenge_id": begin.reg_challenge_id,
        "credential": credential,
    });

    let first = server.post("/v1/auth/register/finish").json(&body).await;
    first.assert_status_ok();

    let second = server.post("/v1/auth/register/finish").json(&body).await;
    second.assert_status_bad_request();
    let err: serde_json::Value = second.json();
    assert_eq!(err["error"], "unknown or expired reg_challenge_id");
}

#[tokio::test]
async fn assert_finish_replay_returns_400_on_second_use() {
    let (state, _auth) = build_control_state_with_auth(RP_ID, RP_ORIGIN, 3600);
    let server = TestServer::new(mk_router(state)).unwrap();
    let mut authn = authenticator();

    do_register(&server, &mut authn, "alice").await;

    #[derive(serde::Deserialize)]
    struct AssertBegin {
        auth_challenge_id: String,
        challenge: RequestChallengeResponse,
    }
    let begin: AssertBegin = server
        .post("/v1/auth/assert/begin")
        .json(&serde_json::json!({"username": "alice"}))
        .await
        .json();
    let credential: PublicKeyCredential = authn
        .do_authentication(origin_url(), begin.challenge)
        .unwrap();
    let body = serde_json::json!({
        "auth_challenge_id": begin.auth_challenge_id,
        "credential": credential,
    });
    let first = server.post("/v1/auth/assert/finish").json(&body).await;
    first.assert_status_ok();

    let second = server.post("/v1/auth/assert/finish").json(&body).await;
    second.assert_status_bad_request();
    let err: serde_json::Value = second.json();
    assert_eq!(err["error"], "unknown or expired auth_challenge_id");
}

#[tokio::test]
async fn assert_begin_for_unregistered_user_returns_404() {
    let (state, _auth) = build_control_state_with_auth(RP_ID, RP_ORIGIN, 3600);
    let server = TestServer::new(mk_router(state)).unwrap();

    let resp = server
        .post("/v1/auth/assert/begin")
        .json(&serde_json::json!({"username": "ghost"}))
        .await;
    resp.assert_status_not_found();
    let err: serde_json::Value = resp.json();
    assert_eq!(err["error"], "no credentials for username");
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
