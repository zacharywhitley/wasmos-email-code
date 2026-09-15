//! End-to-end integration tests for fc-issuer-server.
//!
//! Uses `axum-test` to drive the composed router in-process. Passkey
//! sessions are minted via `AuthState::mint_session` (the same
//! shortcut passkey-server's own extractor tests use) rather than
//! running the full WebAuthn ceremony — the ceremony itself is
//! passkey-server's responsibility to test, and this suite is
//! focused on the fc-side wiring (auth gate → signer → verifiable
//! envelope).

use std::collections::BTreeMap;
use std::sync::Arc;

use axum_test::TestServer;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use fc_issuer_server::{build_router, AppState, IssuerService, SignerConfig};
use fc_manifest::{Manifest, Principal, MANIFEST_VERSION};
use fc_signature::{PublicKey, SignatureTable};
use fc_verify::Verifier;
use passkey_server::{now_ms, InMemorySessionBackend, PasskeyConfig, PasskeyState, SessionBackend};

const FIXED_SEED: [u8; 32] = [7u8; 32];
const NOW_POSIX: i64 = 1_800_000_000;

fn mk_state(session_ttl_secs: u64) -> AppState {
    let pcfg = PasskeyConfig::new(
        "localhost",
        "http://localhost:8080",
        "Test Issuer",
        session_ttl_secs,
    );
    let backend: Arc<dyn SessionBackend> = Arc::new(InMemorySessionBackend::new());
    let passkey = PasskeyState::build(&pcfg, backend).expect("PasskeyState");

    let signer_cfg = SignerConfig {
        seed_hex: Some(hex::encode(FIXED_SEED)),
        seed_path: None,
        signer_principal: Principal::did_web("issuer.example.com"),
        kid_hint: b"test-kid".to_vec(),
    };
    let issuer = Arc::new(IssuerService::from_config(&signer_cfg).expect("IssuerService"));

    AppState { passkey, issuer }
}

fn minimal_manifest_bytes() -> Vec<u8> {
    let m = Manifest {
        version: MANIFEST_VERSION,
        issuer: Principal::did_web("issuer.example.com"),
        issued: NOW_POSIX - 60,
        not_before: None,
        expires: Some(NOW_POSIX + 3600),
        nonce: None,
        components: vec![],
        graph: None,
        delegation: None,
        metadata: BTreeMap::new(),
        delegation_constraints: BTreeMap::new(),
        static_grants: None,
        security_model_id: None,
    };
    m.write().expect("canonical manifest")
}

async fn mint_session(state: &AppState, subject: &str) -> String {
    let (sid, _p) = state
        .passkey
        .mint_session(subject, None, now_ms())
        .await
        .expect("mint");
    sid.as_str().to_string()
}

#[tokio::test]
async fn sign_without_bearer_returns_401() {
    let state = mk_state(3600);
    let server = TestServer::new(build_router(state)).unwrap();

    let resp = server
        .post("/sign")
        .bytes(minimal_manifest_bytes().into())
        .await;
    resp.assert_status_unauthorized();
}

#[tokio::test]
async fn sign_with_valid_session_returns_verifiable_envelope() {
    let state = mk_state(3600);
    let token = mint_session(&state, "alice").await;
    let signer_pubkey = ed25519_public_key_bytes(&FIXED_SEED);
    let server = TestServer::new(build_router(state)).unwrap();

    let resp = server
        .post("/sign")
        .authorization_bearer(&token)
        .bytes(minimal_manifest_bytes().into())
        .await;
    resp.assert_status_ok();

    let body: serde_json::Value = resp.json();
    assert_eq!(body["signed_by"], "alice");
    let envelope_b64 = body["envelope_b64"].as_str().expect("envelope_b64 present");
    let envelope = STANDARD.decode(envelope_b64).expect("base64 decode");
    assert_eq!(
        body["envelope_bytes"].as_u64().unwrap() as usize,
        envelope.len()
    );

    // Round-trip: the emitted envelope MUST verify under a trust
    // list keyed on the deterministic public key derived from
    // FIXED_SEED. That closes the loop end-to-end.
    let verifier = Verifier::builder()
        .trusted_signer_key(
            Principal::did_web("issuer.example.com"),
            PublicKey::Ed25519(signer_pubkey),
        )
        .now(NOW_POSIX)
        .build()
        .expect("verifier");
    let out = verifier.verify(&envelope).expect("verify");
    assert_eq!(out.verified_signatures, vec![0]);

    // Evidence surface: this is Shape B, so there is NO passkey
    // evidence attached to the FC signature. The trust binding is
    // "server operator vouches for the artifact"; the passkey
    // session only authorised the request. Emitted signatures
    // carry only the standard alg / kid / fc.signer headers, no
    // additional protected-header entries.
    let env = fc_artifact::Envelope::parse(&envelope).expect("frame");
    let table = SignatureTable::parse(&env.cose_sign_bytes).expect("table");
    assert_eq!(table.entries.len(), 1);
    assert!(
        table.entries[0].evidence.is_empty(),
        "Shape B produces no protected-header evidence, got {:?}",
        table.entries[0].evidence
    );
}

#[tokio::test]
async fn sign_with_empty_body_returns_400() {
    let state = mk_state(3600);
    let token = mint_session(&state, "alice").await;
    let server = TestServer::new(build_router(state)).unwrap();

    let resp = server
        .post("/sign")
        .authorization_bearer(&token)
        .bytes(vec![].into())
        .await;
    resp.assert_status_bad_request();
    let body: serde_json::Value = resp.json();
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("empty request body"),
        "unexpected error: {body:?}"
    );
}

#[tokio::test]
async fn sign_with_garbage_body_returns_400() {
    let state = mk_state(3600);
    let token = mint_session(&state, "alice").await;
    let server = TestServer::new(build_router(state)).unwrap();

    let resp = server
        .post("/sign")
        .authorization_bearer(&token)
        .bytes(b"not-canonical-cbor".to_vec().into())
        .await;
    resp.assert_status_bad_request();
    let body: serde_json::Value = resp.json();
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("manifest parse"),
        "unexpected error: {body:?}"
    );
}

#[tokio::test]
async fn sign_after_revoke_returns_401() {
    let state = mk_state(3600);
    let token = mint_session(&state, "alice").await;
    let revoked = state.passkey.revoke(&token).await;
    assert!(revoked, "revoke() should return true for a live session");

    let server = TestServer::new(build_router(state)).unwrap();
    let resp = server
        .post("/sign")
        .authorization_bearer(&token)
        .bytes(minimal_manifest_bytes().into())
        .await;
    resp.assert_status_unauthorized();
}

#[tokio::test]
async fn health_endpoint_needs_no_auth() {
    let state = mk_state(3600);
    let server = TestServer::new(build_router(state)).unwrap();

    let resp = server.get("/health").await;
    resp.assert_status_ok();
    resp.assert_text("ok");
}

#[tokio::test]
async fn passkey_routes_are_reachable_at_expected_paths() {
    // Smoke check: the four passkey routes are mounted under
    // `/passkey/*` per build_router's shape. Hit register/begin
    // with a bogus body — the shape check is that we get 4xx
    // (route exists, request body invalid) rather than 404
    // (route missing).
    let state = mk_state(3600);
    let server = TestServer::new(build_router(state)).unwrap();
    let resp = server
        .post("/passkey/register/begin")
        .json(&serde_json::json!({}))
        .await;
    assert!(
        resp.status_code().is_client_error(),
        "expected 4xx from missing username, got {}",
        resp.status_code()
    );
    assert_ne!(
        resp.status_code(),
        axum::http::StatusCode::NOT_FOUND,
        "route should be mounted"
    );
}

// ---- test helpers ----------------------------------------------------

fn ed25519_public_key_bytes(seed: &[u8; 32]) -> [u8; 32] {
    use ed25519_dalek::SigningKey;
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}
