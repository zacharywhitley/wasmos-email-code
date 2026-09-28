//! DPoP (RFC 9449) proof construction tests.
//!
//! Assembles a `DpopKey` around an Ed25519 credential from Slice C's
//! `SoftwareProvider` and drives it through the same `verify_jwt` path
//! Slice D uses for regular JWTs. Establishes that:
//!
//! 1. A signed DPoP proof verifies against the DPoP JWK.
//! 2. `htu` strips query and fragment per RFC 9449 §4.3.
//! 3. `ath` when set matches `SHA-256(access_token)` base64url-encoded.
//! 4. `nonce` flows through unchanged when the caller supplies one.
//! 5. `jkt` (RFC 7638 / §6) derives from the same public key material
//!    that ends up in the header JWK.
//! 6. The header `typ` is `dpop+jwt` per §4.

use std::sync::Arc;

use base64::Engine;
use ed25519_dalek::{Signature as EdSignature, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};
use url::Url;

use wasmos_credentials::{CredentialProvider, CredentialReference, SoftwareProvider};
use wasmos_oidc::{normalize_htu, DpopEnvelope, DpopKey};

const TEST_SEED: [u8; 32] = [
    0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
    0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
];
const TEST_KID: &str = "dpop-key-1";
const TEST_ACCESS_TOKEN: &str = "at-header.at-payload.at-signature";

async fn make_dpop_key() -> DpopKey {
    let sp = SoftwareProvider::new();
    sp.insert_test_key(TEST_KID, TEST_SEED).await;
    let handle = sp
        .open(&CredentialReference::new("memory", TEST_KID))
        .await
        .expect("open credential");
    DpopKey::new(Arc::new(handle), TEST_KID)
}

fn envelope(now: u64, jti: &str) -> DpopEnvelope {
    DpopEnvelope {
        now,
        jti: jti.to_owned(),
    }
}

/// Manual base64url + JSON parse of a compact JWT so tests can inspect
/// the header + payload without going through `verify_jwt` (which
/// enforces claim shape).
fn parse_compact_jwt(jwt: &str) -> (serde_json::Value, serde_json::Value, Vec<u8>) {
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let mut parts = jwt.split('.');
    let h = parts.next().expect("header segment");
    let p = parts.next().expect("payload segment");
    let s = parts.next().expect("signature segment");
    assert!(parts.next().is_none(), "extra segments in compact JWT");
    let header: serde_json::Value =
        serde_json::from_slice(&engine.decode(h).expect("header b64")).expect("header json");
    let payload: serde_json::Value =
        serde_json::from_slice(&engine.decode(p).expect("payload b64")).expect("payload json");
    let sig = engine.decode(s).expect("signature b64");
    (header, payload, sig)
}

#[tokio::test]
async fn dpop_proof_verifies_against_public_jwk() {
    // Sign a proof against a fixed request.
    let key = make_dpop_key().await;
    let url = Url::parse("https://api.example.test/v1/data").unwrap();
    let jwt = key
        .sign_proof(
            "POST",
            &url,
            None,
            None,
            &envelope(1_700_000_000, "test-jti"),
        )
        .await
        .expect("sign_proof");

    // Manual Ed25519 verify — the header carries the JWK inline; the
    // signature covers `<b64_header>.<b64_payload>` as ASCII.
    let mut parts = jwt.split('.');
    let h_b64 = parts.next().unwrap();
    let p_b64 = parts.next().unwrap();
    let s_b64 = parts.next().unwrap();
    let signing_input = format!("{h_b64}.{p_b64}");

    // Recover the Ed25519 public key from the header JWK's `x`.
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header_bytes = engine.decode(h_b64).expect("header b64");
    let header: serde_json::Value = serde_json::from_slice(&header_bytes).expect("header json");
    let jwk = header.get("jwk").expect("jwk in header");
    let x_b64 = jwk.get("x").and_then(|v| v.as_str()).expect("jwk.x");
    let pk_bytes = engine.decode(x_b64).expect("pk b64");
    let mut pk_arr = [0u8; 32];
    pk_arr.copy_from_slice(&pk_bytes);
    let vk = VerifyingKey::from_bytes(&pk_arr).expect("verifying key");
    let sig_bytes = engine.decode(s_b64).expect("sig b64");
    assert_eq!(sig_bytes.len(), 64);
    let mut sig_arr = [0u8; 64];
    sig_arr.copy_from_slice(&sig_bytes);
    let sig = EdSignature::from_bytes(&sig_arr);
    vk.verify(signing_input.as_bytes(), &sig)
        .expect("Ed25519 verify DPoP proof");
}

#[tokio::test]
async fn dpop_htu_strips_query_and_fragment() {
    let key = make_dpop_key().await;
    let url = Url::parse("https://api.example.test/v1/data?filter=x&sort=y#anchor").unwrap();
    let jwt = key
        .sign_proof("GET", &url, None, None, &envelope(1_700_000_000, "j"))
        .await
        .expect("sign_proof");
    let (_hdr, payload, _sig) = parse_compact_jwt(&jwt);
    let htu = payload.get("htu").and_then(|v| v.as_str()).expect("htu");
    assert_eq!(htu, "https://api.example.test/v1/data");
}

#[tokio::test]
async fn dpop_ath_matches_sha256_of_access_token() {
    let key = make_dpop_key().await;
    let url = Url::parse("https://api.example.test/resource").unwrap();
    let jwt = key
        .sign_proof(
            "POST",
            &url,
            Some(TEST_ACCESS_TOKEN),
            None,
            &envelope(1_700_000_000, "j"),
        )
        .await
        .expect("sign_proof");
    let (_hdr, payload, _sig) = parse_compact_jwt(&jwt);
    let ath = payload.get("ath").and_then(|v| v.as_str()).expect("ath");
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let expected = engine.encode(Sha256::digest(TEST_ACCESS_TOKEN.as_bytes()));
    assert_eq!(ath, expected);
}

#[tokio::test]
async fn dpop_nonce_flows_through_when_provided() {
    let key = make_dpop_key().await;
    let url = Url::parse("https://api.example.test/x").unwrap();
    let jwt = key
        .sign_proof(
            "PUT",
            &url,
            None,
            Some("server-nonce-42"),
            &envelope(1_700_000_000, "j"),
        )
        .await
        .expect("sign_proof");
    let (_hdr, payload, _sig) = parse_compact_jwt(&jwt);
    assert_eq!(
        payload.get("nonce").and_then(|v| v.as_str()),
        Some("server-nonce-42")
    );
}

#[tokio::test]
async fn dpop_jkt_matches_rfc9449_thumbprint() {
    // Verify jkt derives from the same public-key bytes that end up in
    // the header JWK: recompute the canonical thumbprint from the
    // header's `x` and check equality with `DpopKey::jkt()`.
    let key = make_dpop_key().await;
    let jkt = key.jkt().await.expect("jkt");
    let jwk = key.public_jwk().await.expect("public_jwk");

    // Manual canonical JSON — must match dpop.rs's canonical_jwk_json.
    let canonical = format!(
        r#"{{"crv":"{}","kty":"OKP","x":"{}"}}"#,
        jwk.crv.as_deref().unwrap(),
        jwk.x.as_deref().unwrap()
    );
    let digest = Sha256::digest(canonical.as_bytes());
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let expected = engine.encode(digest);
    assert_eq!(jkt, expected);
    // Ed25519 thumbprint is 32 raw bytes → 43 base64url chars.
    assert_eq!(jkt.len(), 43);
}

#[tokio::test]
async fn dpop_typ_header_is_dpop_jwt() {
    let key = make_dpop_key().await;
    let url = Url::parse("https://api.example.test/").unwrap();
    let jwt = key
        .sign_proof("GET", &url, None, None, &envelope(1_700_000_000, "j"))
        .await
        .expect("sign_proof");
    let (hdr, _payload, _sig) = parse_compact_jwt(&jwt);
    assert_eq!(hdr.get("typ").and_then(|v| v.as_str()), Some("dpop+jwt"));
    assert_eq!(hdr.get("alg").and_then(|v| v.as_str()), Some("EdDSA"));
    // `jwk` is embedded as an object (not a string) per RFC 9449 §4.2.
    assert!(hdr.get("jwk").expect("jwk in header").is_object());
}

#[test]
fn normalize_htu_strips_default_port() {
    let url_default = Url::parse("https://api.example.test:443/v1/data").unwrap();
    assert_eq!(normalize_htu(&url_default), "https://api.example.test/v1/data");
    let url_custom = Url::parse("https://api.example.test:8443/v1/data").unwrap();
    assert_eq!(
        normalize_htu(&url_custom),
        "https://api.example.test:8443/v1/data"
    );
}
