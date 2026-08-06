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
    SamlAppState, SamlConfig, SamlProvider,
};

use saml_rs::{
    AcsEndpoint, BrowserInput, Credentials as SamlCredentials, EntityId as SamlEntityId,
    IdpConfig, IdpValidationPolicy, MetadataTrustPolicy, NameId, ReplayPolicy, RespondSso,
    Saml as SamlFacade, SamlValidationContext, SpConfig as SamlSpConfig, SpDescriptor,
    SpValidationPolicy, SsoEndpoint, StartSso, Subject,
};

use wasmos_auth::{SessionLayer, SigningKey};

const SP_PRIVKEY_PEM: &str = include_str!("fixtures/key/sp_privkey.pem");
const SP_CERT_PEM: &str = include_str!("fixtures/key/sp_signing_cert.cer");

const SP_ENTITY_ID: &str = "https://sp.example.com/metadata";
const SP_ACS_URL: &str = "https://sp.example.com/identity/saml/example/acs";
const IDP_ENTITY_ID: &str = "https://idp.example.com/metadata";
const IDP_SSO_URL: &str = "https://idp.example.com/sso";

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
