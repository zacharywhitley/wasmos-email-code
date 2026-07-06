//! Integration tests for `POST /v1/consent/request`.
//!
//! Drives the axum router in-process via `axum_test::TestServer`, mints
//! sessions directly on the AuthState, and attaches synthetic "browser tabs"
//! to the ConsentRegistry so a spawned reply task can auto-approve /
//! auto-reject / stall. This exercises the full path: extractor → session
//! precheck → registry → HTTP mapping.

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum_test::TestServer;
use common::{
    build_control_state_with_auth, build_control_state_with_auth_and_consent_timeout,
    mint_session_directly, mk_router, register_execd_host,
};
use tokio::sync::mpsc;
use webmachine_controld::consent_ws::{
    BrowserTab, ClientMessage, ConsentRegistry, DelegatedAssertion, ServerMessage, WebauthnError,
};
use webmachine_types::principal::SessionId;

const HOST_ID: &str = "exec-test-1";
const HOST_TOKEN: &str = "shared-secret-for-tests";

/// Attach a synthetic browser tab for `session_id`. Returns the tab_id and
/// the mpsc receiver the caller polls to read outgoing `ServerMessage`s.
async fn attach_tab(
    reg: &Arc<ConsentRegistry>,
    session_id: &SessionId,
) -> (String, mpsc::UnboundedReceiver<ServerMessage>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let tab_id = uuid::Uuid::new_v4().to_string();
    let tab = BrowserTab {
        tab_id: tab_id.clone(),
        session_id: session_id.clone(),
        tx,
        connected_at_ms: 0,
    };
    reg.attach(tab).await;
    (tab_id, rx)
}

/// Extract the req_id from the first ConsentPrompt frame on `rx`.
async fn next_req_id(rx: &mut mpsc::UnboundedReceiver<ServerMessage>) -> String {
    let msg = rx.recv().await.expect("prompt frame");
    match msg {
        ServerMessage::ConsentPrompt { req_id, .. } => req_id,
        other => panic!("expected ConsentPrompt, got {:?}", other),
    }
}

fn sample_body(session_token: &str) -> serde_json::Value {
    serde_json::json!({
        "session_id": session_token,
        "machine_id": "m-abc",
        "relying_party": "example.com",
        "allowed_origins": ["https://example.com"],
        "challenge": "Y2hhbGxlbmdlLTMy",
        "origin": "https://example.com",
        "purpose": "sign-in as alice",
    })
}

fn approve_message(req_id: String) -> ClientMessage {
    ClientMessage::ConsentApprove {
        req_id,
        credential_id: "cred-b64".into(),
        signature: "sig-b64".into(),
        client_data_json: "cdj-b64".into(),
        authenticator_data: "ad-b64".into(),
        authenticator_attachment: Some("platform".into()),
    }
}

#[tokio::test]
async fn controld_consent_request_happy_path() {
    let (state, auth) = build_control_state_with_auth("localhost", "http://localhost:9090", 60);
    let token = mint_session_directly(&auth, "alice").await;
    let sid = SessionId::new(token.clone());
    register_execd_host(&state, HOST_ID, HOST_TOKEN).await;

    let reg = state.consent.clone();
    let (_tab_id, mut rx) = attach_tab(&reg, &sid).await;

    // Auto-approve when the prompt arrives.
    let reg_for_reply = reg.clone();
    tokio::spawn(async move {
        let req_id = next_req_id(&mut rx).await;
        match approve_message(req_id.clone()) {
            ClientMessage::ConsentApprove {
                credential_id,
                signature,
                client_data_json,
                authenticator_data,
                authenticator_attachment,
                ..
            } => {
                let assertion = DelegatedAssertion {
                    credential_id,
                    signature,
                    client_data_json,
                    authenticator_data,
                    authenticator_attachment,
                    issued_at_ms: 42,
                };
                reg_for_reply.resolve(&req_id, Ok(assertion)).await;
            }
            _ => unreachable!(),
        }
    });

    let server = TestServer::new(mk_router(state)).unwrap();
    let resp = server
        .post("/v1/consent/request")
        .authorization_bearer(HOST_TOKEN)
        .add_header("x-execd-host-id", HOST_ID)
        .json(&sample_body(&token))
        .await;

    resp.assert_status_ok();
    let body: DelegatedAssertion = resp.json();
    assert_eq!(body.credential_id, "cred-b64");
    assert_eq!(body.signature, "sig-b64");
    assert_eq!(body.authenticator_attachment.as_deref(), Some("platform"));
}

#[tokio::test]
async fn controld_consent_request_unauthed_401() {
    let (state, auth) = build_control_state_with_auth("localhost", "http://localhost:9090", 60);
    let token = mint_session_directly(&auth, "alice").await;
    // Deliberately do NOT register any execd host.
    let reg = state.consent.clone();

    let server = TestServer::new(mk_router(state)).unwrap();

    // Case 1: missing bearer + missing header.
    let resp = server.post("/v1/consent/request").json(&sample_body(&token)).await;
    resp.assert_status_unauthorized();

    // Case 2: bearer present but host_id unknown.
    let resp = server
        .post("/v1/consent/request")
        .authorization_bearer("bogus")
        .add_header("x-execd-host-id", "never-registered")
        .json(&sample_body(&token))
        .await;
    resp.assert_status_unauthorized();

    // Extractor rejection must NOT have created any pending registry entry
    // for this session.
    let (_live, pending) = reg.status_for(&SessionId::new(token.clone())).await;
    assert_eq!(pending, 0);
}

#[tokio::test]
async fn controld_consent_request_bad_session_id_410() {
    let (state, _auth) = build_control_state_with_auth("localhost", "http://localhost:9090", 60);
    register_execd_host(&state, HOST_ID, HOST_TOKEN).await;
    let reg = state.consent.clone();

    let server = TestServer::new(mk_router(state)).unwrap();
    let mut body = sample_body("session-that-was-never-minted");
    body["session_id"] = serde_json::Value::String("session-that-was-never-minted".into());

    let resp = server
        .post("/v1/consent/request")
        .authorization_bearer(HOST_TOKEN)
        .add_header("x-execd-host-id", HOST_ID)
        .json(&body)
        .await;
    assert_eq!(resp.status_code().as_u16(), 410);
    let body: serde_json::Value = resp.json();
    assert_eq!(body["kind"], "session_revoked");
    assert_eq!(body["session_id"], "session-that-was-never-minted");
    // Precheck rejected -> registry untouched.
    let (_live, pending) = reg
        .status_for(&SessionId::new("session-that-was-never-minted"))
        .await;
    assert_eq!(pending, 0);
}

#[tokio::test]
async fn controld_consent_request_no_browser_424() {
    let (state, auth) = build_control_state_with_auth("localhost", "http://localhost:9090", 60);
    register_execd_host(&state, HOST_ID, HOST_TOKEN).await;
    let token = mint_session_directly(&auth, "bob").await;
    // No attach_tab call -> no live browser.

    let server = TestServer::new(mk_router(state)).unwrap();
    let resp = server
        .post("/v1/consent/request")
        .authorization_bearer(HOST_TOKEN)
        .add_header("x-execd-host-id", HOST_ID)
        .json(&sample_body(&token))
        .await;
    assert_eq!(resp.status_code().as_u16(), 424);
    let body: serde_json::Value = resp.json();
    assert_eq!(body["kind"], "no_live_browser");
}

#[tokio::test]
async fn controld_consent_request_user_declined_403() {
    let (state, auth) = build_control_state_with_auth("localhost", "http://localhost:9090", 60);
    register_execd_host(&state, HOST_ID, HOST_TOKEN).await;
    let token = mint_session_directly(&auth, "carol").await;
    let sid = SessionId::new(token.clone());
    let reg = state.consent.clone();
    let (_tab_id, mut rx) = attach_tab(&reg, &sid).await;

    let reg_for_reply = reg.clone();
    tokio::spawn(async move {
        let req_id = next_req_id(&mut rx).await;
        reg_for_reply.resolve(&req_id, Err(WebauthnError::UserDeclined)).await;
    });

    let server = TestServer::new(mk_router(state)).unwrap();
    let resp = server
        .post("/v1/consent/request")
        .authorization_bearer(HOST_TOKEN)
        .add_header("x-execd-host-id", HOST_ID)
        .json(&sample_body(&token))
        .await;
    assert_eq!(resp.status_code().as_u16(), 403);
    let body: serde_json::Value = resp.json();
    assert_eq!(body["kind"], "user_declined");
}

#[tokio::test]
async fn controld_consent_request_session_revoked_410() {
    let (state, auth) = build_control_state_with_auth("localhost", "http://localhost:9090", 60);
    register_execd_host(&state, HOST_ID, HOST_TOKEN).await;
    let token = mint_session_directly(&auth, "dave").await;
    let sid = SessionId::new(token.clone());
    let reg = state.consent.clone();
    let (_tab_id, mut rx) = attach_tab(&reg, &sid).await;

    // Spawn a task that drains the prompt then revokes the session mid-flight.
    let reg_for_reply = reg.clone();
    let sid_for_reply = sid.clone();
    tokio::spawn(async move {
        let _req_id = next_req_id(&mut rx).await;
        // Simulate a mid-ceremony revoke.
        reg_for_reply.on_session_revoked(&sid_for_reply).await;
    });

    let server = TestServer::new(mk_router(state)).unwrap();
    let resp = server
        .post("/v1/consent/request")
        .authorization_bearer(HOST_TOKEN)
        .add_header("x-execd-host-id", HOST_ID)
        .json(&sample_body(&token))
        .await;
    assert_eq!(resp.status_code().as_u16(), 410);
    let body: serde_json::Value = resp.json();
    assert_eq!(body["kind"], "session_revoked");
    assert_eq!(body["session_id"], token);
}

#[tokio::test(start_paused = true)]
async fn controld_consent_request_timeout_408() {
    // 1s consent timeout so `tokio::time::advance` past the deadline fires.
    let (state, auth) = build_control_state_with_auth_and_consent_timeout(
        "localhost",
        "http://localhost:9090",
        60,
        1,
    );
    register_execd_host(&state, HOST_ID, HOST_TOKEN).await;
    let token = mint_session_directly(&auth, "erin").await;
    let sid = SessionId::new(token.clone());
    let reg = state.consent.clone();
    let (_tab_id, _rx) = attach_tab(&reg, &sid).await;

    let body = sample_body(&token);
    let server = TestServer::new(mk_router(state)).unwrap();
    let request = server
        .post("/v1/consent/request")
        .authorization_bearer(HOST_TOKEN)
        .add_header("x-execd-host-id", HOST_ID)
        .json(&body);

    // Fire the request; drive the paused clock past the ceremony deadline.
    let resp_fut = request;
    let advance_fut = async {
        // Yield once so the handler enters `tokio::time::timeout`.
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(3)).await;
    };
    let (resp, _) = tokio::join!(resp_fut, advance_fut);
    assert_eq!(resp.status_code().as_u16(), 408);
    let body: serde_json::Value = resp.json();
    assert_eq!(body["kind"], "timeout");
}

#[tokio::test]
async fn controld_consent_request_unauthed_bearer_mismatch() {
    // Registered host_id with token A, caller supplies token B -> 401.
    let (state, auth) = build_control_state_with_auth("localhost", "http://localhost:9090", 60);
    register_execd_host(&state, HOST_ID, HOST_TOKEN).await;
    let token = mint_session_directly(&auth, "alice").await;

    let server = TestServer::new(mk_router(state)).unwrap();
    let resp = server
        .post("/v1/consent/request")
        .authorization_bearer("mallory-forged-this")
        .add_header("x-execd-host-id", HOST_ID)
        .json(&sample_body(&token))
        .await;
    resp.assert_status_unauthorized();
}
