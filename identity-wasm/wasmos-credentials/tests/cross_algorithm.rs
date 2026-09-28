//! Cross-algorithm end-to-end test (Slice D.b).
//!
//! Signs a fixed message with Ed25519, ES256, and RS256 SoftwareProvider
//! keys, wraps each signature in a JWS-serialised JWT, and verifies via
//! `wasmos-oidc::verify_jwt` against a matching JWKS. The same
//! calling code (`run_verify`) runs against every algorithm — the
//! §32 Slice D.b acceptance that says the abstraction is
//! algorithm-neutral once each verify path is wired.

use std::sync::LazyLock;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rsa::pkcs1::EncodeRsaPrivateKey;
use rsa::RsaPrivateKey;
use serde_json::json;

use wasmos_credentials::{
    CredentialProvider, CredentialReference, PublicKey, SignatureAlgorithm, SoftwareProvider,
};
use wasmos_oidc::{verify_jwt, Jwk, Jwks, OidcError, VerifyOptions};

/// Fixed Ed25519 seed — same value the cross_provider test uses so
/// downstream diagnostics stay consistent.
const ED25519_SEED: [u8; 32] = [
    0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
    0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
];

/// Fixed P-256 secret scalar. Any 32-byte value < the curve order is a
/// valid scalar; this one is well inside the range.
const P256_SEED: [u8; 32] = [
    0x2a, 0x2b, 0x2c, 0x2d, 0x2e, 0x2f, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39,
    0x3a, 0x3b, 0x3c, 0x3d, 0x3e, 0x3f, 0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
];

const TEST_ISSUER: &str = "https://mock.example.test";
const TEST_AUDIENCE: &str = "wasmos-slice-d.b-test";
const NOW: u64 = 1_700_000_000;

/// 2048-bit RSA key generated once and shared across tests. Cost is
/// paid on first access (~200 ms in release, ~500 ms in debug).
static RSA_KEY: LazyLock<RsaPrivateKey> = LazyLock::new(|| {
    let mut rng = rand::rngs::OsRng;
    RsaPrivateKey::new(&mut rng, 2048).expect("rsa key gen")
});

/// Build a base64url-encoded JWS from a signing handle + header.
async fn build_jwt(
    provider: &SoftwareProvider,
    reference: &CredentialReference,
    header_alg: &str,
    kid: &str,
) -> String {
    let handle = provider.open(reference).await.expect("open");
    let header = json!({ "alg": header_alg, "kid": kid, "typ": "JWT" });
    let claims = json!({
        "iss": TEST_ISSUER,
        "aud": TEST_AUDIENCE,
        "sub": "test-client",
        "iat": NOW - 100,
        "exp": NOW + 300,
    });
    let h_b64 = URL_SAFE_NO_PAD.encode(header.to_string().as_bytes());
    let c_b64 = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
    let signing_input = format!("{h_b64}.{c_b64}");
    let sig = handle
        .sign(signing_input.as_bytes())
        .await
        .expect("sign");
    let s_b64 = URL_SAFE_NO_PAD.encode(&sig.raw);
    format!("{signing_input}.{s_b64}")
}

/// Reconstruct a JWK for a given public key + algorithm + kid.
fn jwk_from_public(pub_key: &PublicKey, kid: &str) -> Jwk {
    match pub_key.algorithm {
        SignatureAlgorithm::Ed25519 => Jwk {
            kid: Some(kid.into()),
            alg: Some("EdDSA".into()),
            kty: "OKP".into(),
            crv: Some("Ed25519".into()),
            x: Some(URL_SAFE_NO_PAD.encode(&pub_key.raw)),
            y: None,
            n: None,
            e: None,
            use_: Some("sig".into()),
        },
        SignatureAlgorithm::Es256 => {
            // pub_key.raw is 0x04 || X (32) || Y (32).
            assert_eq!(
                pub_key.raw.len(),
                65,
                "ES256 SoftwareProvider public key must be 65-byte SEC1 uncompressed"
            );
            assert_eq!(pub_key.raw[0], 0x04, "SEC1 uncompressed prefix");
            let x = &pub_key.raw[1..33];
            let y = &pub_key.raw[33..65];
            Jwk {
                kid: Some(kid.into()),
                alg: Some("ES256".into()),
                kty: "EC".into(),
                crv: Some("P-256".into()),
                x: Some(URL_SAFE_NO_PAD.encode(x)),
                y: Some(URL_SAFE_NO_PAD.encode(y)),
                n: None,
                e: None,
                use_: Some("sig".into()),
            }
        }
        SignatureAlgorithm::Rs256 => {
            // pub_key.raw is `| n_len:u32 | n | e_len:u32 | e |`.
            let raw = &pub_key.raw;
            assert!(raw.len() >= 8, "RS256 public-key blob too short");
            let n_len =
                u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
            let n = &raw[4..4 + n_len];
            let e_start = 4 + n_len;
            let e_len = u32::from_be_bytes([
                raw[e_start],
                raw[e_start + 1],
                raw[e_start + 2],
                raw[e_start + 3],
            ]) as usize;
            let e = &raw[e_start + 4..e_start + 4 + e_len];
            Jwk {
                kid: Some(kid.into()),
                alg: Some("RS256".into()),
                kty: "RSA".into(),
                crv: None,
                x: None,
                y: None,
                n: Some(URL_SAFE_NO_PAD.encode(n)),
                e: Some(URL_SAFE_NO_PAD.encode(e)),
                use_: Some("sig".into()),
            }
        }
    }
}

fn opts() -> VerifyOptions {
    VerifyOptions::new(TEST_ISSUER).with_audience(TEST_AUDIENCE)
}

#[tokio::test]
async fn all_three_algorithms_sign_and_verify() {
    let provider = SoftwareProvider::new();
    provider.insert_test_key("ed", ED25519_SEED).await;
    provider
        .insert_test_key_es256("es", P256_SEED)
        .await
        .expect("insert es256");
    provider
        .insert_test_key_rs256("rs", RSA_KEY.clone())
        .await;

    // Assemble JWKS.
    let mut keys = Vec::new();
    for (id, kid, alg) in [
        ("ed", "test-ed25519", "EdDSA"),
        ("es", "test-es256", "ES256"),
        ("rs", "test-rs256", "RS256"),
    ] {
        let reference = CredentialReference::new("memory", id);
        let handle = provider.open(&reference).await.expect("open");
        let public = handle.public_key().await.expect("public_key");
        keys.push(jwk_from_public(&public, kid));
        // Sanity: the public-key encoding matches the expected shape.
        match alg {
            "EdDSA" => assert_eq!(public.raw.len(), 32),
            "ES256" => assert_eq!(public.raw.len(), 65),
            "RS256" => {
                // 2048-bit key → 256-byte modulus + 8 length bytes +
                // 3-byte exponent (65537). Plus a bit of slack.
                assert!(
                    public.raw.len() > 256,
                    "RS256 encoded length sanity, got {}",
                    public.raw.len()
                );
                // Also confirm the RsaPrivateKey re-serialises through
                // PKCS#1 without error — makes the `EncodeRsaPrivateKey`
                // trait import land visibly.
                let _der = RSA_KEY.to_pkcs1_der().expect("pkcs1");
            }
            _ => unreachable!(),
        }
    }
    let jwks = Jwks { keys };

    // Sign + verify for each algorithm.
    for (id, kid, alg) in [
        ("ed", "test-ed25519", "EdDSA"),
        ("es", "test-es256", "ES256"),
        ("rs", "test-rs256", "RS256"),
    ] {
        let reference = CredentialReference::new("memory", id);
        let jwt = build_jwt(&provider, &reference, alg, kid).await;
        assert_eq!(
            jwt.matches('.').count(),
            2,
            "JWT must be b64.b64.b64 for alg={alg}"
        );
        // Happy path.
        let verified = verify_jwt(&jwt, &jwks, &opts(), NOW)
            .unwrap_or_else(|e| panic!("verify_jwt {alg}: {e}"));
        assert_eq!(verified.header.alg, alg);
        assert_eq!(verified.kid.as_deref(), Some(kid));

        // Negative — corrupt one byte of the signature segment.
        let mut parts: Vec<&str> = jwt.split('.').collect();
        let mut sig_bytes = URL_SAFE_NO_PAD.decode(parts[2]).expect("b64");
        sig_bytes[0] ^= 0x01;
        let bad_sig_b64 = URL_SAFE_NO_PAD.encode(&sig_bytes);
        parts[2] = &bad_sig_b64;
        let bad_jwt = parts.join(".");
        let err = verify_jwt(&bad_jwt, &jwks, &opts(), NOW).unwrap_err();
        assert!(
            matches!(err, OidcError::SignatureInvalid),
            "corrupted {alg} signature should be SignatureInvalid, got {err:?}"
        );
    }
}

#[tokio::test]
async fn ed25519_signature_rejects_es256_alg_header() {
    let provider = SoftwareProvider::new();
    provider.insert_test_key("ed", ED25519_SEED).await;
    let reference = CredentialReference::new("memory", "ed");
    let handle = provider.open(&reference).await.expect("open");
    let public = handle.public_key().await.expect("public_key");

    // Sign with Ed25519 but forge the header to claim ES256.
    let header = json!({ "alg": "ES256", "kid": "test-ed25519", "typ": "JWT" });
    let claims = json!({
        "iss": TEST_ISSUER,
        "aud": TEST_AUDIENCE,
        "iat": NOW - 100,
        "exp": NOW + 300,
    });
    let h_b64 = URL_SAFE_NO_PAD.encode(header.to_string().as_bytes());
    let c_b64 = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
    let signing_input = format!("{h_b64}.{c_b64}");
    let sig = handle
        .sign(signing_input.as_bytes())
        .await
        .expect("sign");
    let s_b64 = URL_SAFE_NO_PAD.encode(&sig.raw);
    let forged = format!("{signing_input}.{s_b64}");

    // JWKS advertises the key as EdDSA/OKP.
    let jwk = jwk_from_public(&public, "test-ed25519");
    let jwks = Jwks { keys: vec![jwk] };
    let err = verify_jwt(&forged, &jwks, &opts(), NOW).unwrap_err();
    assert!(
        matches!(err, OidcError::SignatureInvalid),
        "forged alg header must fail with SignatureInvalid, got {err:?}"
    );
}

#[tokio::test]
async fn unknown_kid_returns_unknown_key() {
    let provider = SoftwareProvider::new();
    provider.insert_test_key("ed", ED25519_SEED).await;
    let reference = CredentialReference::new("memory", "ed");
    let handle = provider.open(&reference).await.expect("open");
    let public = handle.public_key().await.expect("public_key");

    // JWKS has kid `real-kid`; we mint a JWT claiming kid `unknown-key-1`.
    let jwk = jwk_from_public(&public, "real-kid");
    let jwks = Jwks { keys: vec![jwk] };

    let header = json!({ "alg": "EdDSA", "kid": "unknown-key-1", "typ": "JWT" });
    let claims = json!({
        "iss": TEST_ISSUER,
        "aud": TEST_AUDIENCE,
        "iat": NOW - 100,
        "exp": NOW + 300,
    });
    let h_b64 = URL_SAFE_NO_PAD.encode(header.to_string().as_bytes());
    let c_b64 = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
    let signing_input = format!("{h_b64}.{c_b64}");
    let sig = handle
        .sign(signing_input.as_bytes())
        .await
        .expect("sign");
    let s_b64 = URL_SAFE_NO_PAD.encode(&sig.raw);
    let jwt = format!("{signing_input}.{s_b64}");

    let err = verify_jwt(&jwt, &jwks, &opts(), NOW).unwrap_err();
    match err {
        OidcError::UnknownKey { kid } => {
            assert_eq!(kid.as_deref(), Some("unknown-key-1"));
        }
        other => panic!("expected UnknownKey, got {other:?}"),
    }
}

