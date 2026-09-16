//! Integration tests for fc-jwt-bridge.
//!
//! Covers every code path in the wrap / unwrap / project / verify_wrapped
//! quadrant plus the error surfaces FC-0027 v0.1 pins. Uses a real
//! Ed25519 signer + a real signed FC cookie with FC-0025 static_grants
//! so every path exercises real crypto — no mocked signatures, no
//! stubbed base64.

use std::collections::BTreeMap;

use fc_jwt_bridge::{
    project, unwrap, verify_wrapped, wrap, JwtClaims, ProjectError, UnwrapError,
    VerifyWrappedError, WrapError,
};
use fc_manifest::{InterfaceId, Manifest, Principal, StaticGrant, MANIFEST_VERSION};
use fc_signer_software::Ed25519Signer;
use fc_verify::{Verifier, VerifierError};

const SIGNER_SEED: [u8; 32] = [0x33; 32];
const ISSUED_AT: i64 = 1_700_000_000;
const EXPIRES_AT: i64 = 1_900_000_000;
const ADMISSION_TIME: i64 = 1_800_000_000;

fn signer() -> Ed25519Signer {
    Ed25519Signer::from_seed(SIGNER_SEED, Principal::did_web("test.example"))
}

fn iface() -> InterfaceId {
    InterfaceId::new("wasi", "filesystem", "types", "0.2.6")
}

fn build_cookie_with_static_grants() -> Vec<u8> {
    let mut grants = BTreeMap::new();
    grants.insert(
        iface(),
        StaticGrant {
            operations: vec!["read".into(), "stat".into()],
            constraints: vec![],
            resource: None,
            expires_at: None,
        },
    );
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: Principal::did_web("test.example"),
        issued: ISSUED_AT,
        not_before: None,
        expires: Some(EXPIRES_AT),
        nonce: None,
        components: vec![],
        graph: None,
        delegation: None,
        metadata: Default::default(),
        delegation_constraints: Default::default(),
        static_grants: Some(grants),
        security_model_id: None,
    };
    fc_issuer::issue(&manifest, &Default::default(), &signer()).expect("sign envelope")
}

fn build_cookie_without_static_grants() -> Vec<u8> {
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: Principal::did_web("test.example"),
        issued: ISSUED_AT,
        not_before: None,
        expires: Some(EXPIRES_AT),
        nonce: None,
        components: vec![],
        graph: None,
        delegation: None,
        metadata: Default::default(),
        delegation_constraints: Default::default(),
        static_grants: None,
        security_model_id: None,
    };
    fc_issuer::issue(&manifest, &Default::default(), &signer()).expect("sign envelope")
}

fn build_verifier() -> Verifier {
    use fc_signature::PublicKey;
    let s = signer();
    let pubkey = PublicKey::Ed25519(s.public_key_bytes());
    Verifier::builder()
        .trusted_signer_key(Principal::did_web("test.example"), pubkey)
        .now(ADMISSION_TIME)
        .build()
        .expect("verifier")
}

// ─── Wrapping ─────────────────────────────────────────────────────────────

#[test]
fn wrap_unwrap_roundtrip_preserves_envelope_bytes() {
    let envelope = build_cookie_with_static_grants();
    let jwt = wrap(&envelope, JwtClaims::default(), &signer()).expect("wrap");
    let back = unwrap(&jwt).expect("unwrap");
    assert_eq!(back, envelope, "wrapping is byte-exact");
}

#[test]
fn wrap_rejects_caller_supplied_fc_envelope_claim() {
    let envelope = build_cookie_with_static_grants();
    let mut claims = JwtClaims::default();
    claims.custom.insert(
        "fc-envelope".to_string(),
        serde_json::Value::String("attacker-controlled".into()),
    );
    let err = wrap(&envelope, claims, &signer()).unwrap_err();
    assert!(matches!(err, WrapError::ReservedClaim("fc-envelope")));
}

#[test]
fn unwrap_rejects_missing_envelope_claim() {
    // A JWT without an fc-envelope claim — build one manually.
    // Payload = {"iss": "test"} with no fc-envelope.
    let claims = JwtClaims {
        iss: Some("test".into()),
        ..Default::default()
    };
    // Use encode via wrap for a random envelope, then extract the
    // header + signature and swap in a payload without fc-envelope.
    // Simpler: sign a JWT via a small ad hoc path.
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","typ":"JWT"}"#);
    let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
    let signing_input = format!("{}.{}", header, payload);
    use fc_issuer::Signer;
    let sig = URL_SAFE_NO_PAD.encode(signer().sign(signing_input.as_bytes()).unwrap());
    let jwt = format!("{}.{}", signing_input, sig);

    let err = unwrap(&jwt).unwrap_err();
    assert!(matches!(err, UnwrapError::MissingEnvelope));
}

#[test]
fn unwrap_rejects_malformed_jwt() {
    // Missing dots — not a JWS compact triple.
    assert!(matches!(
        unwrap("just-one-part"),
        Err(UnwrapError::MalformedJwt)
    ));
    assert!(matches!(
        unwrap("only.two-parts"),
        Err(UnwrapError::MalformedJwt)
    ));
    assert!(matches!(
        unwrap("too.many.parts.here"),
        Err(UnwrapError::MalformedJwt)
    ));
}

#[test]
fn unwrap_rejects_non_canonical_base64_envelope() {
    // Encode the payload with a base64url string that contains a
    // padding character; the JSON is otherwise well-formed.
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;
    let bogus_payload = URL_SAFE_NO_PAD.encode(
        br#"{"fc-envelope":"AAAA="}"#, // trailing = is non-canonical
    );
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","typ":"JWT"}"#);
    let jwt = format!("{}.{}.xxxx", header, bogus_payload);
    let err = unwrap(&jwt).unwrap_err();
    assert!(matches!(err, UnwrapError::NonCanonicalBase64));
}

// ─── verify_wrapped ───────────────────────────────────────────────────────

#[test]
fn verify_wrapped_happy_path() {
    let envelope = build_cookie_with_static_grants();
    let jwt = wrap(&envelope, JwtClaims::default(), &signer()).unwrap();
    let verification = verify_wrapped(&jwt, &build_verifier()).expect("verify_wrapped");
    assert!(verification.manifest.static_grants.is_some());
    let grants = verification.manifest.static_grants.as_ref().unwrap();
    assert!(grants.contains_key(&iface()));
}

#[test]
fn verify_wrapped_surfaces_fc_verify_errors() {
    let envelope = build_cookie_with_static_grants();
    let jwt = wrap(&envelope, JwtClaims::default(), &signer()).unwrap();

    // Verifier with NO trusted signers — verification should fail
    // with NoTrustedSignature or NoVerifiedSignature.
    let empty_verifier = Verifier::builder().now(ADMISSION_TIME).build().unwrap();
    let err = verify_wrapped(&jwt, &empty_verifier).unwrap_err();
    let VerifyWrappedError::Verify(inner) = err else {
        panic!("expected Verify inner error");
    };
    // Either "no trusted signature" or "no verified signature" is
    // acceptable — the exact variant depends on whether the empty
    // verifier considers structural or keyed trust first.
    assert!(
        matches!(inner, VerifierError::NoTrustedSignature { .. })
            || matches!(inner, VerifierError::NoVerifiedSignature { .. }),
        "expected trust-related error, got {inner:?}",
    );
}

// ─── Projection ───────────────────────────────────────────────────────────

#[test]
fn project_populates_standard_and_fc_claims() {
    let envelope = build_cookie_with_static_grants();
    let verifier = build_verifier();
    let verification = verifier.verify(&envelope).unwrap();

    let jwt = project(&verification, Some("api.example"), &signer()).expect("project");

    // Decode the payload and inspect.
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;
    let payload_b64 = jwt.split('.').nth(1).unwrap();
    let payload: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload_b64).unwrap()).unwrap();

    // Standard claims: iss, iat, exp, aud, jti.
    assert_eq!(payload["iss"], "did:web:test.example");
    assert_eq!(payload["iat"], ISSUED_AT);
    assert_eq!(payload["exp"], EXPIRES_AT);
    assert_eq!(payload["aud"], "api.example");
    assert!(
        payload["jti"].as_str().unwrap().starts_with("sha256:"),
        "jti is the sha256 hex form of the cookie id"
    );

    // scope: the sole interface's canonical form.
    assert_eq!(payload["scope"], iface().canonical());

    // fc.grants: array of one entry with operations preserved.
    let fc_grants = payload["fc.grants"].as_array().unwrap();
    assert_eq!(fc_grants.len(), 1);
    assert_eq!(fc_grants[0]["interface"], iface().canonical());
    let ops = fc_grants[0]["operations"].as_array().unwrap();
    assert_eq!(ops.len(), 2);
    assert!(ops.iter().any(|o| o == "read"));
    assert!(ops.iter().any(|o| o == "stat"));

    // fc.cookie-id matches jti.
    assert_eq!(payload["fc.cookie-id"], payload["jti"]);

    // fc.chain empty for a root cookie.
    assert!(payload["fc.chain"].as_array().unwrap().is_empty());
}

#[test]
fn project_rejects_cookie_without_static_grants() {
    let envelope = build_cookie_without_static_grants();
    let verifier = build_verifier();
    let verification = verifier.verify(&envelope).unwrap();

    let err = project(&verification, None, &signer()).unwrap_err();
    assert!(matches!(err, ProjectError::NoStaticGrants));
}

#[test]
fn project_omits_aud_when_none_supplied() {
    let envelope = build_cookie_with_static_grants();
    let verifier = build_verifier();
    let verification = verifier.verify(&envelope).unwrap();

    let jwt = project(&verification, None, &signer()).unwrap();

    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;
    let payload_b64 = jwt.split('.').nth(1).unwrap();
    let payload: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload_b64).unwrap()).unwrap();

    // aud absent = key not in payload (skip_serializing_if honoured).
    assert!(payload.get("aud").is_none());
}

// ─── Determinism ──────────────────────────────────────────────────────────

#[test]
fn wrap_twice_produces_identical_jwts_when_seeded() {
    // Same envelope, same claims, same signer → same JWT.
    // Ed25519 is deterministic per RFC 8032, so signatures match.
    let envelope = build_cookie_with_static_grants();
    let jwt_a = wrap(&envelope, JwtClaims::default(), &signer()).unwrap();
    let jwt_b = wrap(&envelope, JwtClaims::default(), &signer()).unwrap();
    assert_eq!(
        jwt_a, jwt_b,
        "Ed25519 signing is deterministic → JWTs match"
    );
}

#[test]
fn scope_is_sorted_across_multiple_interfaces() {
    let mut grants = BTreeMap::new();
    // Insert in a non-sorted order to prove BTreeMap's sort gives
    // the deterministic scope FC-0027 §Variant 2 §`scope` derivation
    // specifies.
    grants.insert(
        InterfaceId::new("wasi", "http", "outgoing-handler", "0.2.0"),
        StaticGrant {
            operations: vec!["send".into()],
            constraints: vec![],
            resource: None,
            expires_at: None,
        },
    );
    grants.insert(
        InterfaceId::new("wasi", "filesystem", "types", "0.2.6"),
        StaticGrant {
            operations: vec!["read".into()],
            constraints: vec![],
            resource: None,
            expires_at: None,
        },
    );
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: Principal::did_web("test.example"),
        issued: ISSUED_AT,
        not_before: None,
        expires: Some(EXPIRES_AT),
        nonce: None,
        components: vec![],
        graph: None,
        delegation: None,
        metadata: Default::default(),
        delegation_constraints: Default::default(),
        static_grants: Some(grants),
        security_model_id: None,
    };
    let envelope = fc_issuer::issue(&manifest, &Default::default(), &signer()).unwrap();
    let verification = build_verifier().verify(&envelope).unwrap();

    let jwt = project(&verification, None, &signer()).unwrap();

    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;
    let payload_b64 = jwt.split('.').nth(1).unwrap();
    let payload: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload_b64).unwrap()).unwrap();

    // wasi:filesystem sorts before wasi:http lexicographically.
    let expected = "wasi:filesystem/types@0.2.6 wasi:http/outgoing-handler@0.2.0";
    assert_eq!(payload["scope"], expected);
}
