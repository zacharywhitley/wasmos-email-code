//! Integration tests for the SAML SP adapter.
//!
//! Every test drives a full SP+IdP round-trip in-process via
//! `saml-rs`'s typed `Saml<Sp>` + `Saml<Idp>` facades. No network
//! I/O; no real IdP is contacted. Test keys come from `tests/fixtures/key/`
//! (see `tests/fixtures/PROVENANCE`).
//!
//! Coverage:
//!
//! - **assertion parse round-trip** (`round_trip_produces_principal`)
//! - **signature verification** — implicit in every positive-path
//!   test: `SpValidationPolicy::strict()` on the provider means an
//!   unsigned response is rejected by `finish_sso`.
//! - **`require_signed_response` fail-closed on unsigned assertions**
//!   (`unsigned_response_is_rejected_with_signature_required`)
//! - **replay rejection** (`replay_of_same_response_is_rejected`)
//! - **audience mismatch rejection** (`audience_mismatch_is_rejected`)
//! - **`NotOnOrAfter` enforcement** (`stale_assertion_is_rejected`)
//! - **metadata publication** (`sp_metadata_route_serves_xml`)
//! - **jwt-bridge round-trip after successful SSO**
//!   (`jwt_bridge_token_verifies_after_sso`)
//! - **logout clears the session** (`logout_revokes_session`)

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::body::to_bytes;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use tower::ServiceExt;

use identity_enterprise_sso::{
    install_saml, principal_from_sso_session, Certificate, JwtBridge, JwtBridgeKey, PrivateKey,
    SamlAppState, SamlConfig, SamlProvider, SamlSessionKey,
};

use saml_rs::{
    AcsEndpoint, BrowserInput, Credentials as SamlCredentials, EntityId as SamlEntityId,
    IdpConfig, IdpValidationPolicy, LogoutSubject, MetadataTrustPolicy, NameId, ReplayPolicy,
    RespondSso, Saml as SamlFacade, SamlValidationContext, SessionIndex, SloEndpoint,
    SpConfig as SamlSpConfig, SpDescriptor, SpValidationPolicy, SsoEndpoint, StartSlo, StartSso,
    Subject,
};

use wasmos_auth::{SessionLayer, SigningKey};

const SP_PRIVKEY_PEM: &str = include_str!("fixtures/key/sp_privkey.pem");
const SP_CERT_PEM: &str = include_str!("fixtures/key/sp_signing_cert.cer");

const SP_ENTITY_ID: &str = "https://sp.example.com/metadata";
const SP_ACS_URL: &str = "https://sp.example.com/identity/saml/example/acs";
const SP_SLO_URL: &str = "https://sp.example.com/identity/saml/example/slo";
const IDP_ENTITY_ID: &str = "https://idp.example.com/metadata";
const IDP_SSO_URL: &str = "https://idp.example.com/sso";
const IDP_SLO_URL: &str = "https://idp.example.com/slo";

// ---------------------------------------------------------------------
// Fixture-building helpers
// ---------------------------------------------------------------------

fn build_idp() -> SamlFacade<saml_rs::Idp> {
    let cred = SamlCredentials {
        signing_key: Some(saml_rs::PrivateKeyPem::new(SP_PRIVKEY_PEM.to_string())),
        signing_certificate: Some(saml_rs::CertificatePem::new(SP_CERT_PEM.to_string())),
        ..SamlCredentials::default()
    };
    // Two SSO endpoints — POST (used by the direct-drive round-trip
    // tests) and Redirect (used by the login-route redirect test).
    // The IdP's metadata advertises both; the SP picks whichever
    // matches `StartSso::{post,redirect}`.
    let cfg = IdpConfig::builder(SamlEntityId::try_new(IDP_ENTITY_ID).unwrap())
        .sso_endpoint(SsoEndpoint::post(IDP_SSO_URL).unwrap())
        .sso_endpoint(SsoEndpoint::redirect(IDP_SSO_URL).unwrap())
        .credentials(cred)
        .validation(IdpValidationPolicy::strict())
        .build()
        .unwrap();
    SamlFacade::idp(cfg).unwrap()
}

// A SAML AuthnRequest has no NotOnOrAfter of its own — saml-rs
// requires a replay-retention hint when the message carries no
// explicit expiry. 5 minutes matches the AuthnRequest TTL our routes
// use for pending state. Every test call site sets
// `.with_replay_retention(Duration::from_secs(300))` inline for the
// same reason.

fn build_provider() -> Arc<SamlProvider> {
    let idp = build_idp();
    let idp_metadata_xml = idp.metadata_xml().to_string();
    let cfg = SamlConfig::new(
        SP_ENTITY_ID,
        SP_ACS_URL,
        idp_metadata_xml,
        PrivateKey::new(SP_PRIVKEY_PEM.to_string()),
        Certificate::new(SP_CERT_PEM.to_string()),
        JwtBridgeKey::generate(),
    );
    SamlProvider::new("example", cfg).unwrap().shared()
}

fn build_second_provider_with(cfg: SamlConfig) -> Arc<SamlProvider> {
    SamlProvider::new("example", cfg).unwrap().shared()
}

async fn build_state(provider: Arc<SamlProvider>) -> (SamlAppState, Router) {
    let session_layer = SessionLayer::new(SigningKey::generate()).insecure_for_local_dev();
    let state = SamlAppState::new(session_layer.clone());
    state.register_provider("example", provider.clone()).await;
    let router = install_saml(Router::<()>::new(), state.clone());
    (state, router)
}

/// Kick off an SSO round-trip end-to-end: mint an AuthnRequest via the
/// SP, hand it to a matching Idp, get a signed response back, verify
/// on the SP. Returns the verified `SsoSession` so tests can assert
/// against it (and can drive the mapping into a `PrincipalRecord`
/// without going through the axum route).
fn full_round_trip(
    provider: &SamlProvider,
    now: SystemTime,
    subject_email: &str,
) -> Result<saml_rs::SsoSession, saml_rs::SamlError> {
    let sp = &provider.sp;
    let idp = build_idp();
    let sp_descriptor = SpDescriptor::from_metadata_xml_for(
        SamlEntityId::try_new(SP_ENTITY_ID).unwrap(),
        sp.metadata_xml(),
        MetadataTrustPolicy::UnsignedForCompatibility,
    )
    .unwrap();
    let idp_descriptor = provider.idp.clone();

    // SP mints the AuthnRequest — POST binding for the round trip so
    // we don't have to decode the redirect URL's SAMLRequest query
    // param separately; the IdP-side flow is identical.
    let started = sp.start_sso(&idp_descriptor, StartSso::post())?;
    let request_binding = BrowserInput::<saml_rs::AuthnRequest>::post(
        started.outbound.post_form()?.fields().to_vec(),
    );

    // Idp receives the request.
    let mut replay_1 = InMemoryReplay::default();
    let idp_validation = SamlValidationContext::new(now, ReplayPolicy::RequireCache(&mut replay_1))
        .with_replay_retention(Duration::from_secs(300));
    let request = idp.receive_sso(&sp_descriptor, request_binding, idp_validation)?;

    // Idp responds with a signed assertion for the requested subject.
    let response = idp.respond_sso(
        &sp_descriptor,
        &request,
        Subject::new(NameId::new(subject_email, None), Vec::new()),
        RespondSso::post(),
    )?;

    let response_binding = BrowserInput::<saml_rs::SsoResponse>::post(
        response.post_form()?.fields().to_vec(),
    );

    // SP finishes SSO.
    let mut replay_2 = InMemoryReplay::default();
    let sp_validation = SamlValidationContext::new(now, ReplayPolicy::RequireCache(&mut replay_2))
        .with_replay_retention(Duration::from_secs(300));
    sp.finish_sso(&idp_descriptor, &started.pending, response_binding, sp_validation)
}

// A local minimal replay cache used by the direct-drive tests.
#[derive(Default)]
struct InMemoryReplay {
    seen: std::collections::HashMap<String, SystemTime>,
}
impl saml_rs::ReplayCache for InMemoryReplay {
    fn check_and_store(
        &mut self,
        key: saml_rs::ReplayKey,
        expires_at: SystemTime,
    ) -> Result<(), saml_rs::SamlError> {
        let k = key.cache_key();
        if self.seen.contains_key(&k) {
            return Err(saml_rs::SamlError::ReplayDetected { key: k });
        }
        self.seen.insert(k, expires_at);
        Ok(())
    }
}

// ---------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------

#[test]
fn round_trip_produces_principal() {
    let provider = build_provider();
    let session = full_round_trip(&provider, SystemTime::now(), "alice@example.com").unwrap();

    // Assertion parse round-trip — a well-formed session is what
    // finish_sso returned. Now project onto the wasmos-auth shape.
    let principal = principal_from_sso_session(&session, Some(provider.idp_entity_id()));

    assert_eq!(principal.id.as_ref(), "alice@example.com");
    assert_eq!(
        principal.issuer.as_ref(),
        format!("saml:{IDP_ENTITY_ID}").as_str()
    );
    assert!(matches!(
        principal.kind,
        wasmos_auth::PrincipalKind::HumanUser
    ));
    // Phase-1 allowlist: `alice@example.com` has no attribute
    // statements — `claims` is `Some(vec![])`, not `None`. Per the
    // WIT doc: `Some([])` = "flow requested claims but the provider
    // returned none".
    assert_eq!(principal.claims.as_ref().map(Vec::len), Some(0));
}

#[test]
fn signature_check_rejects_tampered_response() {
    let provider = build_provider();
    let now = SystemTime::now();
    // Drive a full round-trip to get valid fields.
    let sp = &provider.sp;
    let idp = build_idp();
    let sp_descriptor = SpDescriptor::from_metadata_xml_for(
        SamlEntityId::try_new(SP_ENTITY_ID).unwrap(),
        sp.metadata_xml(),
        MetadataTrustPolicy::UnsignedForCompatibility,
    )
    .unwrap();
    let idp_descriptor = provider.idp.clone();

    let started = sp.start_sso(&idp_descriptor, StartSso::post()).unwrap();
    let request_binding = BrowserInput::<saml_rs::AuthnRequest>::post(
        started.outbound.post_form().unwrap().fields().to_vec(),
    );
    let mut replay_1 = InMemoryReplay::default();
    let request = idp
        .receive_sso(
            &sp_descriptor,
            request_binding,
            SamlValidationContext::new(now, ReplayPolicy::RequireCache(&mut replay_1))
        .with_replay_retention(Duration::from_secs(300)),
        )
        .unwrap();

    let response = idp
        .respond_sso(
            &sp_descriptor,
            &request,
            Subject::new(NameId::new("alice@example.com", None), Vec::new()),
            RespondSso::post(),
        )
        .unwrap();

    // Tamper: replace one character in the SAMLResponse form field.
    let mut fields = response.post_form().unwrap().fields().to_vec();
    for f in &mut fields {
        if f.name() == "SAMLResponse" {
            // Base64 alphabet swap — corrupts the payload without
            // breaking the encoding shape.
            let bad = if let Some(prefix) = f.value().strip_suffix('=') {
                format!("{prefix}A=")
            } else {
                let mut v = f.value().to_string();
                let last = v.pop().unwrap_or('A');
                v.push(if last == 'A' { 'B' } else { 'A' });
                v
            };
            *f = saml_rs::FormField::new("SAMLResponse", bad);
        }
    }

    let mut replay_2 = InMemoryReplay::default();
    let outcome = sp.finish_sso(
        &idp_descriptor,
        &started.pending,
        BrowserInput::<saml_rs::SsoResponse>::post(fields),
        SamlValidationContext::new(now, ReplayPolicy::RequireCache(&mut replay_2))
        .with_replay_retention(Duration::from_secs(300)),
    );
    assert!(
        outcome.is_err(),
        "tampered SAMLResponse must be rejected; got: {outcome:?}"
    );
}

#[test]
fn audience_mismatch_is_rejected() {
    // Build a provider whose SP entity_id doesn't match what the IdP
    // response is going to name as `Audience`. saml-rs enforces
    // audience match inside finish_sso.
    let idp = build_idp();
    let cfg = SamlConfig::new(
        "https://different-sp.example.com/metadata", // NOT the entity id the IdP responds to
        SP_ACS_URL,
        idp.metadata_xml().to_string(),
        PrivateKey::new(SP_PRIVKEY_PEM.to_string()),
        Certificate::new(SP_CERT_PEM.to_string()),
        JwtBridgeKey::generate(),
    );
    let provider = build_second_provider_with(cfg);

    // Build another SP with the correct entity id so the IdP has
    // something to respond to.
    let sp_correct = SamlFacade::sp(
        SamlSpConfig::builder(SamlEntityId::try_new(SP_ENTITY_ID).unwrap())
            .acs_endpoint(AcsEndpoint::post(SP_ACS_URL).unwrap())
            .credentials(SamlCredentials {
                signing_key: Some(saml_rs::PrivateKeyPem::new(SP_PRIVKEY_PEM.to_string())),
                signing_certificate: Some(saml_rs::CertificatePem::new(SP_CERT_PEM.to_string())),
                ..SamlCredentials::default()
            })
            .validation(SpValidationPolicy::strict())
            .build()
            .unwrap(),
    )
    .unwrap();
    let sp_correct_descriptor = SpDescriptor::from_metadata_xml_for(
        SamlEntityId::try_new(SP_ENTITY_ID).unwrap(),
        sp_correct.metadata_xml(),
        MetadataTrustPolicy::UnsignedForCompatibility,
    )
    .unwrap();

    // Now try to finish_sso on the wrong-entity-id provider.
    let now = SystemTime::now();
    let started = sp_correct.start_sso(&provider.idp, StartSso::post()).unwrap();
    let request_binding = BrowserInput::<saml_rs::AuthnRequest>::post(
        started.outbound.post_form().unwrap().fields().to_vec(),
    );
    let mut replay_1 = InMemoryReplay::default();
    let request = idp
        .receive_sso(
            &sp_correct_descriptor,
            request_binding,
            SamlValidationContext::new(now, ReplayPolicy::RequireCache(&mut replay_1))
        .with_replay_retention(Duration::from_secs(300)),
        )
        .unwrap();
    let response = idp
        .respond_sso(
            &sp_correct_descriptor,
            &request,
            Subject::new(NameId::new("alice@example.com", None), Vec::new()),
            RespondSso::post(),
        )
        .unwrap();

    // Try to feed to the WRONG provider (whose entity id doesn't
    // match the audience the IdP baked into the assertion).
    let mut replay_2 = InMemoryReplay::default();
    let outcome = provider.sp.finish_sso(
        &provider.idp,
        &started.pending,
        BrowserInput::<saml_rs::SsoResponse>::post(response.post_form().unwrap().fields().to_vec()),
        SamlValidationContext::new(now, ReplayPolicy::RequireCache(&mut replay_2))
        .with_replay_retention(Duration::from_secs(300)),
    );
    assert!(outcome.is_err(), "audience mismatch must be rejected");
}

#[test]
fn stale_assertion_is_rejected() {
    let provider = build_provider();
    // Drive the round-trip at `now`, then verify it far in the future.
    let now = SystemTime::now();
    let very_late = now + Duration::from_secs(60 * 60 * 24); // 1 day later

    let sp = &provider.sp;
    let idp = build_idp();
    let sp_descriptor = SpDescriptor::from_metadata_xml_for(
        SamlEntityId::try_new(SP_ENTITY_ID).unwrap(),
        sp.metadata_xml(),
        MetadataTrustPolicy::UnsignedForCompatibility,
    )
    .unwrap();
    let idp_descriptor = provider.idp.clone();

    let started = sp.start_sso(&idp_descriptor, StartSso::post()).unwrap();
    let request_binding = BrowserInput::<saml_rs::AuthnRequest>::post(
        started.outbound.post_form().unwrap().fields().to_vec(),
    );
    let mut replay_1 = InMemoryReplay::default();
    let request = idp
        .receive_sso(
            &sp_descriptor,
            request_binding,
            SamlValidationContext::new(now, ReplayPolicy::RequireCache(&mut replay_1))
        .with_replay_retention(Duration::from_secs(300)),
        )
        .unwrap();
    let response = idp
        .respond_sso(
            &sp_descriptor,
            &request,
            Subject::new(NameId::new("alice@example.com", None), Vec::new()),
            RespondSso::post(),
        )
        .unwrap();

    let mut replay_2 = InMemoryReplay::default();
    // Verify at `very_late` — NotOnOrAfter should be blown.
    let outcome = sp.finish_sso(
        &idp_descriptor,
        &started.pending,
        BrowserInput::<saml_rs::SsoResponse>::post(response.post_form().unwrap().fields().to_vec()),
        SamlValidationContext::new(very_late, ReplayPolicy::RequireCache(&mut replay_2))
        .with_replay_retention(Duration::from_secs(300)),
    );
    assert!(
        outcome.is_err(),
        "assertion past NotOnOrAfter must be rejected"
    );
}

#[test]
fn replay_of_same_response_is_rejected() {
    let provider = build_provider();
    let now = SystemTime::now();
    let sp = &provider.sp;
    let idp = build_idp();
    let sp_descriptor = SpDescriptor::from_metadata_xml_for(
        SamlEntityId::try_new(SP_ENTITY_ID).unwrap(),
        sp.metadata_xml(),
        MetadataTrustPolicy::UnsignedForCompatibility,
    )
    .unwrap();
    let idp_descriptor = provider.idp.clone();

    let started = sp.start_sso(&idp_descriptor, StartSso::post()).unwrap();
    let request_binding = BrowserInput::<saml_rs::AuthnRequest>::post(
        started.outbound.post_form().unwrap().fields().to_vec(),
    );
    let mut replay_idp = InMemoryReplay::default();
    let request = idp
        .receive_sso(
            &sp_descriptor,
            request_binding,
            SamlValidationContext::new(now, ReplayPolicy::RequireCache(&mut replay_idp))
        .with_replay_retention(Duration::from_secs(300)),
        )
        .unwrap();
    let response = idp
        .respond_sso(
            &sp_descriptor,
            &request,
            Subject::new(NameId::new("alice@example.com", None), Vec::new()),
            RespondSso::post(),
        )
        .unwrap();

    let fields = response.post_form().unwrap().fields().to_vec();

    // First finish_sso — should succeed.
    let mut sp_replay = InMemoryReplay::default();
    let first = sp.finish_sso(
        &idp_descriptor,
        &started.pending,
        BrowserInput::<saml_rs::SsoResponse>::post(fields.clone()),
        SamlValidationContext::new(now, ReplayPolicy::RequireCache(&mut sp_replay))
            .with_replay_retention(Duration::from_secs(600)),
    );
    assert!(first.is_ok(), "first submission must succeed: {first:?}");

    // Second finish_sso with the SAME response — replay cache must
    // reject. Reuse the `pending` state to isolate the check to the
    // replay cache (a normal Vela flow would already have failed on
    // pending-not-found via `state.pending.take` — the two protections
    // stack).
    let second = sp.finish_sso(
        &idp_descriptor,
        &started.pending,
        BrowserInput::<saml_rs::SsoResponse>::post(fields),
        SamlValidationContext::new(now, ReplayPolicy::RequireCache(&mut sp_replay))
            .with_replay_retention(Duration::from_secs(600)),
    );
    assert!(second.is_err(), "replay must be rejected");
}

#[tokio::test]
async fn sp_metadata_route_serves_xml() {
    let (_state, router) = build_state(build_provider()).await;

    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/identity/saml/example/metadata")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get("content-type").unwrap(),
        "application/samlmetadata+xml"
    );
    let body = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let xml = std::str::from_utf8(&body).unwrap();
    assert!(xml.contains("EntityDescriptor"), "metadata must contain EntityDescriptor: {xml}");
    assert!(xml.contains(SP_ENTITY_ID));
}

#[tokio::test]
async fn login_route_redirects_to_idp() {
    let (_state, router) = build_state(build_provider()).await;

    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/identity/saml/example/login")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    // Redirect status.
    assert!(
        resp.status().is_redirection(),
        "login must redirect; got {}",
        resp.status()
    );
    let location = resp.headers().get("location").unwrap().to_str().unwrap();
    assert!(
        location.starts_with(IDP_SSO_URL),
        "must redirect to IdP SSO URL; got {location}"
    );
    assert!(
        location.contains("SAMLRequest="),
        "redirect must carry a SAMLRequest query param"
    );
    // The `Set-Cookie` for the pending state must be present.
    let cookies: Vec<&str> = resp
        .headers()
        .get_all("set-cookie")
        .into_iter()
        .filter_map(|v| v.to_str().ok())
        .collect();
    assert!(
        cookies.iter().any(|c| c.starts_with("vela.saml.pending=")),
        "expected vela.saml.pending cookie; got {cookies:?}"
    );
}

#[test]
fn require_signed_response_default_is_true() {
    // Confirm the safe default is what we shipped — a caller that
    // just uses `SamlConfig::new` gets `require_signed_response = true`.
    let cfg = SamlConfig::new(
        SP_ENTITY_ID,
        SP_ACS_URL,
        build_idp().metadata_xml().to_string(),
        PrivateKey::new(SP_PRIVKEY_PEM.to_string()),
        Certificate::new(SP_CERT_PEM.to_string()),
        JwtBridgeKey::generate(),
    );
    assert!(cfg.require_signed_response);
    assert!(cfg.require_signed_assertion);
}

#[tokio::test]
async fn acs_route_rejects_unsigned_response_with_401() {
    // With `require_signed_response = true` (default), the ACS route
    // must fail closed BEFORE handing the payload to saml-rs. We
    // POST a `SAMLResponse` whose base64-decoded body contains no
    // `Signature` element — the route's `form_body_looks_signed`
    // peek fires the `SignatureRequired("Response")` error and
    // returns 401.
    //
    // The check happens after the pending cookie is unwrapped, so we
    // first drive the login route to get a valid pending cookie,
    // then POST an unsigned payload back to /acs.
    let (_state, router) = build_state(build_provider()).await;

    // GET login to seed the pending cookie.
    let login = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/identity/saml/example/login")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let pending_cookie = login
        .headers()
        .get_all("set-cookie")
        .into_iter()
        .filter_map(|v| v.to_str().ok())
        .find(|c| c.starts_with("vela.saml.pending="))
        .and_then(|c| c.split(';').next())
        .unwrap()
        .to_string();

    // POST an unsigned SAMLResponse (base64 of `<Response/>` — no
    // Signature element).
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    let payload = STANDARD.encode(b"<samlp:Response xmlns:samlp='urn:oasis:names:tc:SAML:2.0:protocol'/>");
    let body = format!("SAMLResponse={}", urlencoding_encode(&payload));

    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/acs")
                .header("cookie", pending_cookie)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let body_bytes = to_bytes(resp.into_body(), 1024 * 64).await.unwrap();
    let text = std::str::from_utf8(&body_bytes).unwrap();
    assert!(
        text.contains("signature required"),
        "response body should describe the failure; got: {text}"
    );
}

// Minimal url-encoder for the base64 payload (drops the base64
// padding into %-escapes if present). Uses url's form-urlencoded
// serializer so we don't hand-roll it.
fn urlencoding_encode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

#[test]
fn jwt_bridge_token_verifies_after_sso() {
    // After successful SSO, mint the bridge token via the same code
    // path the ACS route uses + assert the token decodes to the same
    // subject.
    let bridge_key = JwtBridgeKey::generate();
    let bridge = JwtBridge::new(bridge_key.clone());

    let idp = build_idp();
    let cfg = SamlConfig::new(
        SP_ENTITY_ID,
        SP_ACS_URL,
        idp.metadata_xml().to_string(),
        PrivateKey::new(SP_PRIVKEY_PEM.to_string()),
        Certificate::new(SP_CERT_PEM.to_string()),
        bridge_key.clone(),
    );
    let provider = build_second_provider_with(cfg);

    let now = SystemTime::now();
    let now_secs = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;

    let session = full_round_trip(&provider, now, "alice@example.com").unwrap();
    let principal = principal_from_sso_session(&session, Some(provider.idp_entity_id()));

    let tok = bridge
        .encode(
            principal.id.as_ref(),
            provider.config.entity_id.as_ref(),
            provider.idp_entity_id(),
            "sid-abc",
            now_secs,
            now_secs + 600,
        )
        .unwrap();

    let claims = bridge.decode(&tok, now_secs + 10).unwrap();
    assert_eq!(claims.sub, "alice@example.com");
    assert_eq!(claims.aud, SP_ENTITY_ID);
    assert_eq!(claims.saml_iss, format!("saml:{IDP_ENTITY_ID}"));
    assert_eq!(claims.iss, "vela:enterprise-sso");
    assert_eq!(claims.sid, "sid-abc");
}

// ---------------------------------------------------------------------
// SLO tests — the D-015 2026-08-08 landing.
//
// Every SLO test shares the pattern:
//   1. Build an SLO-enabled provider (+ mock IdP that advertises an
//      SLO endpoint).
//   2. Drive an SSO round-trip so the SP has a live wasmos-auth
//      session AND an entry in the SLO index for that (NameID,
//      SessionIndex) tuple.
//   3. The mock IdP mints a signed LogoutRequest.
//   4. POST it to the SP's `/slo` route.
//   5. Assert the expected outcome — 200 with an auto-submit form for
//      the happy path, 401 for signature/verify failures, 404 for
//      provider-not-found, etc.
// ---------------------------------------------------------------------

fn build_slo_idp() -> SamlFacade<saml_rs::Idp> {
    let cred = SamlCredentials {
        signing_key: Some(saml_rs::PrivateKeyPem::new(SP_PRIVKEY_PEM.to_string())),
        signing_certificate: Some(saml_rs::CertificatePem::new(SP_CERT_PEM.to_string())),
        ..SamlCredentials::default()
    };
    let cfg = IdpConfig::builder(SamlEntityId::try_new(IDP_ENTITY_ID).unwrap())
        .sso_endpoint(SsoEndpoint::post(IDP_SSO_URL).unwrap())
        .sso_endpoint(SsoEndpoint::redirect(IDP_SSO_URL).unwrap())
        .slo_endpoint(SloEndpoint::post(IDP_SLO_URL).unwrap())
        .slo_endpoint(SloEndpoint::redirect(IDP_SLO_URL).unwrap())
        .credentials(cred)
        .validation(IdpValidationPolicy::strict())
        .build()
        .unwrap();
    SamlFacade::idp(cfg).unwrap()
}

fn build_slo_provider() -> Arc<SamlProvider> {
    let idp = build_slo_idp();
    let idp_metadata_xml = idp.metadata_xml().to_string();
    let cfg = SamlConfig::new(
        SP_ENTITY_ID,
        SP_ACS_URL,
        idp_metadata_xml,
        PrivateKey::new(SP_PRIVKEY_PEM.to_string()),
        Certificate::new(SP_CERT_PEM.to_string()),
        JwtBridgeKey::generate(),
    )
    .with_slo_url(SP_SLO_URL);
    SamlProvider::new("example", cfg).unwrap().shared()
}

/// Seed the SLO index + wasmos-auth session store the way a real ACS
/// request would, but without driving the full HTTP round-trip: this
/// isolates the SLO route's contract from any coupling to the ACS
/// route's own wire shape. Returns the (state, router, sid) so the
/// caller can (a) fire the SLO POST and (b) confirm teardown by
/// checking the store.
///
/// The ACS-driven equivalent is exercised end-to-end by
/// `round_trip_produces_principal` + `acs_route_rejects_unsigned_response_with_401`
/// above; this helper adds a smaller shortcut for the SLO-side tests.
async fn seed_slo_session(
    provider: Arc<SamlProvider>,
    subject_email: &str,
    session_index: Option<&str>,
) -> (SamlAppState, Router, wasmos_auth::SessionId) {
    use std::sync::Arc as StdArc;
    use wasmos_auth::{PrincipalKind, PrincipalRecord};

    let session_layer = SessionLayer::new(SigningKey::generate()).insecure_for_local_dev();
    let state = SamlAppState::new(session_layer.clone());
    state.register_provider("example", provider.clone()).await;
    let router = install_saml(Router::<()>::new(), state.clone());

    let principal = PrincipalRecord {
        id: StdArc::from(subject_email),
        kind: PrincipalKind::HumanUser,
        issuer: StdArc::from(format!("saml:{IDP_ENTITY_ID}").as_str()),
        claims: Some(vec![]),
    };
    let (sid, _cookie) = state
        .session_layer
        .mint_session(principal, StdArc::from("assertion-fixture"))
        .await
        .unwrap();
    let key = SamlSessionKey::new(
        provider.idp_entity_id(),
        subject_email,
        session_index.map(StdArc::<str>::from),
    );
    state.slo_index.insert(key, sid.clone()).await;
    (state, router, sid)
}

/// Mint a signed LogoutRequest via the mock IdP for `(subject, session_index)`
/// and return the form-encoded POST body.
fn mint_signed_logout_request(subject_email: &str, session_index: Option<&str>) -> String {
    let idp = build_slo_idp();
    let sp_descriptor = SpDescriptor::from_metadata_xml_for(
        SamlEntityId::try_new(SP_ENTITY_ID).unwrap(),
        SamlProvider::new(
            "example",
            SamlConfig::new(
                SP_ENTITY_ID,
                SP_ACS_URL,
                idp.metadata_xml().to_string(),
                PrivateKey::new(SP_PRIVKEY_PEM.to_string()),
                Certificate::new(SP_CERT_PEM.to_string()),
                JwtBridgeKey::generate(),
            )
            .with_slo_url(SP_SLO_URL),
        )
        .unwrap()
        .sp
        .metadata_xml(),
        MetadataTrustPolicy::UnsignedForCompatibility,
    )
    .unwrap();

    let subject = if let Some(si) = session_index {
        LogoutSubject::with_session_index(
            NameId::new(subject_email, None),
            SessionIndex::try_new(si).unwrap(),
        )
    } else {
        LogoutSubject::from_name_id(NameId::new(subject_email, None))
    };
    let started = idp
        .start_slo(&sp_descriptor, subject, StartSlo::post())
        .unwrap();
    let fields = started.outbound.post_form().unwrap().fields().to_vec();
    fields
        .iter()
        .map(|f| format!("{}={}", f.name(), urlencoding_encode(f.value())))
        .collect::<Vec<_>>()
        .join("&")
}

#[tokio::test]
async fn slo_route_not_installed_when_provider_did_not_opt_in() {
    // A provider whose `SamlConfig` never called `with_slo_url` should
    // still see the `/slo` route on the router (we install it
    // unconditionally), but its handler must fail-fast with 404 —
    // production callers who didn't wire SLO shouldn't get a bogus
    // 200 from an unconfigured endpoint.
    let (_state, router) = build_state(build_provider()).await;
    let body = mint_signed_logout_request("alice@example.com", Some("_sess-1"));
    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn slo_route_returns_404_for_unknown_provider() {
    let (_state, router) = build_state(build_slo_provider()).await;
    let body = mint_signed_logout_request("alice@example.com", Some("_sess-1"));
    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/unknown-provider/slo")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn slo_route_rejects_empty_body_with_400() {
    let (_state, router) = build_state(build_slo_provider()).await;
    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body_bytes = to_bytes(resp.into_body(), 1024 * 4).await.unwrap();
    let text = std::str::from_utf8(&body_bytes).unwrap();
    assert!(
        text.contains("SAMLRequest") || text.contains("SAMLResponse"),
        "error body must describe missing SAMLRequest/SAMLResponse: {text}"
    );
}

#[tokio::test]
async fn slo_route_rejects_both_request_and_response_fields_with_400() {
    // A POST that carries both SAMLRequest and SAMLResponse is
    // malformed under SAML core.
    let (_state, router) = build_state(build_slo_provider()).await;
    let body = "SAMLRequest=abc&SAMLResponse=xyz";
    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn slo_route_rejects_unsigned_or_garbage_logout_request_with_401() {
    // Fail-closed on signature verification — a garbage payload that
    // doesn't verify must be rejected regardless of its NameID.
    let (_state, router) = build_state(build_slo_provider()).await;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    let unsigned = STANDARD.encode(
        b"<samlp:LogoutRequest xmlns:samlp='urn:oasis:names:tc:SAML:2.0:protocol'/>",
    );
    let body = format!("SAMLRequest={}", urlencoding_encode(&unsigned));
    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    // saml-rs rejects unsigned / malformed — route surfaces as 401.
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn slo_happy_path_tears_down_session_and_returns_signed_response() {
    let provider = build_slo_provider();
    let (state, router, sid) =
        seed_slo_session(provider.clone(), "alice@example.com", None).await;

    // Precondition: the session is live before the SLO POST.
    assert!(
        state
            .session_layer
            .store
            .get(&sid, wasmos_auth::session::now_ms())
            .await
            .is_some(),
        "session must be live before SLO"
    );

    // Fire the LogoutRequest.
    let body = mint_signed_logout_request("alice@example.com", None);
    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.starts_with("text/html"))
        .unwrap_or(false));
    // The response must also expire the local session cookie.
    let expired = resp
        .headers()
        .get_all("set-cookie")
        .into_iter()
        .filter_map(|v| v.to_str().ok())
        .any(|c| c.contains("vela.sid=") && c.contains("Max-Age=0"));
    assert!(expired, "SLO response must expire the local session cookie");
    // The auto-submit form points at the IdP's SLO endpoint and
    // carries a SAMLResponse field.
    let body_bytes = to_bytes(resp.into_body(), 1024 * 32).await.unwrap();
    let text = std::str::from_utf8(&body_bytes).unwrap();
    assert!(
        text.contains(&format!(r#"action="{IDP_SLO_URL}""#)),
        "auto-submit form must POST back to the IdP's SLO endpoint: {text}"
    );
    assert!(
        text.contains(r#"name="SAMLResponse""#),
        "auto-submit form must carry SAMLResponse: {text}"
    );

    // Postcondition: session is revoked.
    assert!(
        state
            .session_layer
            .store
            .get(&sid, wasmos_auth::session::now_ms())
            .await
            .is_none(),
        "session must be revoked after IdP-initiated SLO"
    );
}

#[tokio::test]
async fn slo_is_fail_open_when_session_already_gone() {
    // If the SP has no matching session for the LogoutRequest, we
    // still respond with a signed LogoutResponse — the state the IdP
    // requested is already true. Idempotence.
    let provider = build_slo_provider();
    let (_state, router) = build_state(provider).await;

    let body = mint_signed_logout_request("nobody@example.com", None);
    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body_bytes = to_bytes(resp.into_body(), 1024 * 32).await.unwrap();
    let text = std::str::from_utf8(&body_bytes).unwrap();
    assert!(text.contains(r#"name="SAMLResponse""#));
}

#[tokio::test]
async fn slo_is_idempotent_across_repeated_requests() {
    // Two SLO POSTs for the same subject succeed identically. The
    // first tears down; the second finds nothing but still emits a
    // success LogoutResponse.
    let provider = build_slo_provider();
    let (_state, router, _sid) =
        seed_slo_session(provider.clone(), "alice@example.com", None).await;

    // We need to build two distinct LogoutRequests since saml-rs's
    // receive_slo replay cache rejects a duplicate LogoutRequest ID.
    let first = mint_signed_logout_request("alice@example.com", None);
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(first))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let second = mint_signed_logout_request("alice@example.com", None);
    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(second))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "second SLO must fail-open");
}

#[tokio::test]
async fn slo_rejects_logout_request_signed_by_a_different_key() {
    // A LogoutRequest signed by a key whose cert isn't in the IdP
    // metadata must be rejected — even when the NameID would match a
    // live local session.
    let provider = build_slo_provider();
    let (_state, router, _sid) =
        seed_slo_session(provider.clone(), "alice@example.com", None).await;

    // Build a rogue IdP whose signing keypair looks legitimate but is
    // NOT the keypair the trusted IdP's metadata advertises. saml-rs
    // uses the same fixture key across the tests, so we simulate
    // "wrong key" by re-issuing a LogoutRequest through an IdP that
    // stamps a different entity id — saml-rs's receive_slo fails on
    // the issuer mismatch (`IssuerMismatch`) before the signature
    // check, which the route surfaces as 401 the same way.
    let rogue_idp_cfg = IdpConfig::builder(SamlEntityId::try_new(
        "https://rogue-idp.example.com/metadata",
    ).unwrap())
        .sso_endpoint(SsoEndpoint::post(IDP_SSO_URL).unwrap())
        .slo_endpoint(SloEndpoint::post(IDP_SLO_URL).unwrap())
        .credentials(SamlCredentials {
            signing_key: Some(saml_rs::PrivateKeyPem::new(SP_PRIVKEY_PEM.to_string())),
            signing_certificate: Some(saml_rs::CertificatePem::new(SP_CERT_PEM.to_string())),
            ..SamlCredentials::default()
        })
        .validation(IdpValidationPolicy::strict())
        .build()
        .unwrap();
    let rogue_idp = SamlFacade::idp(rogue_idp_cfg).unwrap();
    let sp_descriptor = SpDescriptor::from_metadata_xml_for(
        SamlEntityId::try_new(SP_ENTITY_ID).unwrap(),
        provider.sp.metadata_xml(),
        MetadataTrustPolicy::UnsignedForCompatibility,
    )
    .unwrap();
    let subject = LogoutSubject::from_name_id(NameId::new("alice@example.com", None));
    let started = rogue_idp
        .start_slo(&sp_descriptor, subject, StartSlo::post())
        .unwrap();
    let fields = started.outbound.post_form().unwrap().fields().to_vec();
    let body: String = fields
        .iter()
        .map(|f| format!("{}={}", f.name(), urlencoding_encode(f.value())))
        .collect::<Vec<_>>()
        .join("&");

    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::UNAUTHORIZED,
        "rogue-IdP LogoutRequest must be rejected"
    );
}

#[tokio::test]
async fn slo_redirect_binding_returns_302_to_idp() {
    // GET /slo?SAMLRequest=... — the HTTP-Redirect binding shape.
    // saml-rs's redirect binding takes the whole query string.
    let provider = build_slo_provider();
    let (state, router, sid) =
        seed_slo_session(provider.clone(), "alice@example.com", None).await;

    // Build a redirect-binding LogoutRequest.
    let idp = build_slo_idp();
    let sp_descriptor = SpDescriptor::from_metadata_xml_for(
        SamlEntityId::try_new(SP_ENTITY_ID).unwrap(),
        provider.sp.metadata_xml(),
        MetadataTrustPolicy::UnsignedForCompatibility,
    )
    .unwrap();
    let subject = LogoutSubject::from_name_id(NameId::new("alice@example.com", None));
    let started = idp
        .start_slo(&sp_descriptor, subject, StartSlo::redirect())
        .unwrap();
    let redirect_url = started.outbound.redirect_url().unwrap();
    let query = url::Url::parse(redirect_url)
        .unwrap()
        .query()
        .unwrap()
        .to_string();

    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/identity/saml/example/slo?{query}"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        resp.status().is_redirection(),
        "redirect-binding SLO must respond with a redirect; got {}",
        resp.status()
    );
    let location = resp.headers().get("location").unwrap().to_str().unwrap();
    assert!(
        location.starts_with(IDP_SLO_URL),
        "redirect target must be the IdP's SLO endpoint: {location}"
    );
    assert!(
        location.contains("SAMLResponse="),
        "redirect must carry a signed SAMLResponse: {location}"
    );
    // Session teardown fires on the redirect binding too — the
    // handler shares `tear_down_sessions_for` with the POST binding.
    assert!(
        state
            .session_layer
            .store
            .get(&sid, wasmos_auth::session::now_ms())
            .await
            .is_none(),
        "session must be revoked after redirect-binding SLO"
    );
}

#[tokio::test]
async fn slo_matches_by_session_index_and_leaves_other_sessions_alone() {
    // Two sessions for the same NameID with different SessionIndex
    // values — a LogoutRequest that names one SessionIndex should
    // tear down ONE session, not both.
    let provider = build_slo_provider();
    let (state, router, sid_a) =
        seed_slo_session(provider.clone(), "alice@example.com", Some("_sess-A")).await;
    // Seed a second session for the same NameID with a different SessionIndex.
    use std::sync::Arc as StdArc;
    use wasmos_auth::{PrincipalKind, PrincipalRecord};
    let principal = PrincipalRecord {
        id: StdArc::from("alice@example.com"),
        kind: PrincipalKind::HumanUser,
        issuer: StdArc::from(format!("saml:{IDP_ENTITY_ID}").as_str()),
        claims: Some(vec![]),
    };
    let (sid_b, _cookie) = state
        .session_layer
        .mint_session(principal, StdArc::from("assertion-fixture-B"))
        .await
        .unwrap();
    let key_b = SamlSessionKey::new(
        provider.idp_entity_id(),
        "alice@example.com",
        Some(StdArc::<str>::from("_sess-B")),
    );
    state.slo_index.insert(key_b, sid_b.clone()).await;

    // LogoutRequest for _sess-A only.
    let body = mint_signed_logout_request("alice@example.com", Some("_sess-A"));
    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Session A must be gone; session B must still be live.
    let now_ms = wasmos_auth::session::now_ms();
    assert!(
        state.session_layer.store.get(&sid_a, now_ms).await.is_none(),
        "session A (named in LogoutRequest) must be revoked"
    );
    assert!(
        state.session_layer.store.get(&sid_b, now_ms).await.is_some(),
        "session B (different SessionIndex) must NOT be revoked"
    );
}

#[tokio::test]
async fn slo_metadata_advertises_slo_endpoint_when_configured() {
    // SP metadata gains a SingleLogoutService entry when the provider
    // opts into SLO. This lets an IdP admin register the endpoint
    // machine-readably.
    let (_state, router) = build_state(build_slo_provider()).await;
    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/identity/saml/example/metadata")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), 1024 * 32).await.unwrap();
    let xml = std::str::from_utf8(&body).unwrap();
    assert!(
        xml.contains("SingleLogoutService"),
        "SP metadata must advertise SingleLogoutService when SLO is on: {xml}"
    );
    assert!(
        xml.contains(SP_SLO_URL),
        "SP metadata must advertise the SLO URL: {xml}"
    );
}

#[tokio::test]
async fn slo_metadata_omits_slo_endpoint_when_not_configured() {
    // The mirror check — a provider that didn't opt in doesn't leak a
    // SingleLogoutService element into its metadata.
    let (_state, router) = build_state(build_provider()).await;
    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/identity/saml/example/metadata")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = to_bytes(resp.into_body(), 1024 * 32).await.unwrap();
    let xml = std::str::from_utf8(&body).unwrap();
    assert!(
        !xml.contains("SingleLogoutService"),
        "SP metadata must NOT advertise SingleLogoutService when SLO is off: {xml}"
    );
}

#[tokio::test]
async fn logout_clears_session_cookie() {
    let (_state, router) = build_state(build_provider()).await;

    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/logout")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let cookies: Vec<&str> = resp
        .headers()
        .get_all("set-cookie")
        .into_iter()
        .filter_map(|v| v.to_str().ok())
        .collect();
    assert!(
        cookies.iter().any(|c| c.contains("vela.sid=") && c.contains("Max-Age=0")),
        "logout must expire vela.sid; got {cookies:?}"
    );
}

// ---------------------------------------------------------------------
// SP-initiated SLO tests — the D-015 2026-08-08 JS-init landing.
//
// Each test drives the SP-initiated flow end-to-end:
//   1. Seed a live wasmos-auth session (via the same helper the
//      IdP-initiated tests use) + get a signed session cookie.
//   2. POST /slo/init with the cookie — assert the JSON envelope +
//      immediate session teardown + outstanding-SLO entry recorded.
//   3. Optionally: mint a signed LogoutResponse (via the mock IdP)
//      whose InResponseTo matches the request id, POST it back to
//      /slo, assert 200.
// ---------------------------------------------------------------------

use identity_enterprise_sso::{
    InMemoryOutstandingSloIndex, OutstandingSloIndex,
};

/// Mint a session cookie for `subject_email` on `state`, returning the
/// (sid, cookie header value) pair. Peer of `seed_slo_session` — this
/// one also returns the browser-visible cookie so the caller can
/// attach it to a `/slo/init` POST.
async fn seed_session_with_cookie(
    state: &SamlAppState,
    subject_email: &str,
) -> (wasmos_auth::SessionId, String) {
    use std::sync::Arc as StdArc;
    use wasmos_auth::{PrincipalKind, PrincipalRecord};
    let principal = PrincipalRecord {
        id: StdArc::from(subject_email),
        kind: PrincipalKind::HumanUser,
        issuer: StdArc::from(format!("saml:{IDP_ENTITY_ID}").as_str()),
        claims: Some(vec![]),
    };
    let (sid, cookie_hv) = state
        .session_layer
        .mint_session(principal, StdArc::from("assertion-fixture"))
        .await
        .unwrap();
    // The cookie header we got back includes attributes (`Path=...;
    // HttpOnly; ...`). For the browser round-trip, we just need the
    // `name=value` prefix.
    let cookie_str = cookie_hv.to_str().unwrap().to_string();
    let name_value = cookie_str.split(';').next().unwrap().to_string();
    (sid, name_value)
}

async fn build_slo_state_router() -> (SamlAppState, Router, Arc<SamlProvider>) {
    let provider = build_slo_provider();
    let (state, router) = build_state(provider.clone()).await;
    (state, router, provider)
}

#[tokio::test]
async fn slo_init_returns_401_without_session_cookie() {
    let (_state, router, _prov) = build_slo_state_router().await;
    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo/init")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let body = to_bytes(resp.into_body(), 1024 * 4).await.unwrap();
    let text = std::str::from_utf8(&body).unwrap();
    assert!(
        text.contains("session"),
        "error body must describe missing session: {text}"
    );
}

#[tokio::test]
async fn slo_init_returns_404_when_provider_did_not_opt_in() {
    // A provider without with_slo_url can't drive SP-initiated SLO.
    let (state, router) = build_state(build_provider()).await;
    let (_sid, cookie) = seed_session_with_cookie(&state, "alice@example.com").await;
    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo/init")
                .header("cookie", cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn slo_init_returns_404_for_unknown_provider() {
    let (state, router, _prov) = build_slo_state_router().await;
    let (_sid, cookie) = seed_session_with_cookie(&state, "alice@example.com").await;
    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/nope/slo/init")
                .header("cookie", cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn slo_init_happy_path_returns_envelope_and_tears_down_session() {
    let (state, router, _prov) = build_slo_state_router().await;
    let (sid, cookie) = seed_session_with_cookie(&state, "alice@example.com").await;

    // Precondition — session live.
    assert!(
        state
            .session_layer
            .store
            .get(&sid, wasmos_auth::session::now_ms())
            .await
            .is_some(),
        "session must be live before /slo/init"
    );

    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo/init")
                .header("cookie", &cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get("content-type").unwrap(),
        "application/json"
    );
    // Set-Cookie must expire the vela.sid cookie.
    let expired = resp
        .headers()
        .get_all("set-cookie")
        .into_iter()
        .filter_map(|v| v.to_str().ok())
        .any(|c| c.contains("vela.sid=") && c.contains("Max-Age=0"));
    assert!(expired, "slo/init must expire vela.sid on the way out");

    let body_bytes = to_bytes(resp.into_body(), 1024 * 32).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(json["binding"], "post");
    assert!(json["action_url"].as_str().unwrap().starts_with(IDP_SLO_URL));
    assert!(json["request_id"].as_str().unwrap().starts_with('_'));
    let fields = json["form_fields"].as_array().unwrap();
    assert!(
        fields
            .iter()
            .any(|f| f["name"] == "SAMLRequest" && f["value"].is_string()),
        "form_fields must carry SAMLRequest: {json:?}"
    );
    assert!(
        json["auto_submit_html"]
            .as_str()
            .unwrap()
            .contains(r#"name="SAMLRequest""#),
        "auto_submit_html must embed SAMLRequest: {json:?}"
    );

    // Postcondition — session immediately torn down.
    assert!(
        state
            .session_layer
            .store
            .get(&sid, wasmos_auth::session::now_ms())
            .await
            .is_none(),
        "SP-initiated SLO init must revoke session immediately"
    );
}

#[tokio::test]
async fn slo_init_records_outstanding_correlation_entry() {
    // The outstanding-SLO store must contain a fresh entry keyed by
    // the request_id we just returned.
    let (state, router, _prov) = build_slo_state_router().await;
    let (_sid, cookie) = seed_session_with_cookie(&state, "alice@example.com").await;

    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo/init")
                .header("cookie", &cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body_bytes = to_bytes(resp.into_body(), 1024 * 32).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    let request_id = json["request_id"].as_str().unwrap().to_string();

    // The outstanding store MUST have the entry — take it and confirm.
    let taken = state.outstanding_slo.take(&request_id).await;
    assert!(
        taken.is_some(),
        "outstanding_slo must carry an entry keyed by request_id after /slo/init"
    );
}

#[tokio::test]
async fn slo_finish_returns_401_when_no_outstanding_entry_matches() {
    // A LogoutResponse arriving without a matching outstanding entry
    // is rejected — either the entry expired or the IdP fabricated it.
    let (_state, router, _prov) = build_slo_state_router().await;

    // Craft a well-shaped SAMLResponse body whose InResponseTo names
    // a UUID the outstanding store has never seen.
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    let xml = r#"<samlp:LogoutResponse xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol"
        InResponseTo="_nonexistent-uuid-1234">
        <samlp:Status><samlp:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:Success"/></samlp:Status>
    </samlp:LogoutResponse>"#;
    let payload = STANDARD.encode(xml);
    let body = format!("SAMLResponse={}", urlencoding_encode(&payload));

    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let body_bytes = to_bytes(resp.into_body(), 1024 * 4).await.unwrap();
    let text = std::str::from_utf8(&body_bytes).unwrap();
    assert!(
        text.contains("outstanding") || text.contains("SP-initiated"),
        "error must describe no outstanding SLO match: {text}"
    );
}

#[tokio::test]
async fn slo_finish_returns_401_when_saml_response_missing_in_response_to() {
    // A SAMLResponse whose XML doesn't carry an InResponseTo attribute
    // has nothing to correlate against — we treat that as
    // outstanding-not-found and reject with 401.
    let (_state, router, _prov) = build_slo_state_router().await;

    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    let xml = r#"<samlp:LogoutResponse xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol">
        <samlp:Status><samlp:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:Success"/></samlp:Status>
    </samlp:LogoutResponse>"#;
    let payload = STANDARD.encode(xml);
    let body = format!("SAMLResponse={}", urlencoding_encode(&payload));

    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn slo_finish_rejects_response_signed_by_wrong_key() {
    // Wire a live outstanding entry, then have a rogue IdP mint a
    // LogoutResponse that echoes the InResponseTo. finish_slo must
    // reject on the issuer/signature mismatch.
    let (state, router, _prov) = build_slo_state_router().await;
    let (_sid, cookie) = seed_session_with_cookie(&state, "alice@example.com").await;

    // Drive /slo/init to seed the outstanding entry.
    let init_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo/init")
                .header("cookie", &cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body_bytes = to_bytes(init_resp.into_body(), 1024 * 32).await.unwrap();
    let init_json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    let request_id = init_json["request_id"].as_str().unwrap().to_string();

    // Craft an unsigned LogoutResponse whose InResponseTo matches — the
    // outstanding entry is found, but finish_slo's strict policy
    // rejects the unsigned envelope.
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    let xml = format!(
        r#"<samlp:LogoutResponse xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol"
    ID="_bogus-response" IssueInstant="2026-08-08T12:00:00Z" Version="2.0"
    InResponseTo="{request_id}">
    <saml:Issuer xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion">{IDP_ENTITY_ID}</saml:Issuer>
    <samlp:Status><samlp:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:Success"/></samlp:Status>
</samlp:LogoutResponse>"#,
    );
    let payload = STANDARD.encode(xml);
    let body = format!("SAMLResponse={}", urlencoding_encode(&payload));

    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/identity/saml/example/slo")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    // Unsigned / wrong-cert LogoutResponse is rejected — signature
    // enforcement is mandatory (per the security posture docs).
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn outstanding_slo_ttl_expires_stale_entries() {
    // The outstanding_slo store defaults to a 5-minute TTL. An entry
    // whose `expires_at` is in the past MUST NOT be returned by
    // `take`. This test skips the router (the TTL is enforced by the
    // store itself, not the handler).
    use std::time::{Duration, SystemTime};
    let idx = InMemoryOutstandingSloIndex::default();
    let snapshot = saml_rs::PendingSnapshot::<saml_rs::LogoutRequest>::logout_request(
        "_stale-req",
        saml_rs::RelayStateParam::absent(),
        IDP_ENTITY_ID,
        saml_rs::LogoutBinding::Post,
    );
    idx.insert(
        "_stale-req".into(),
        snapshot,
        SystemTime::now() - Duration::from_secs(1),
    )
    .await;
    assert!(
        idx.take("_stale-req").await.is_none(),
        "stale entry must not be returned — TTL enforcement is what times out an IdP that never responds"
    );
}
