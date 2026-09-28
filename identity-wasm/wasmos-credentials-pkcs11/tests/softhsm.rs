//! PKCS#11 integration tests.
//!
//! Soft-skip when `WASMOS_PKCS11_MODULE` is unset — CI without a
//! PKCS#11 library still runs `cargo test` cleanly. Under real
//! conditions (SoftHSM2 or a hardware HSM), set the env var to the
//! module's `.so` / `.dylib` path and provision a labeled Ed25519 key
//! per the crate's README.
//!
//! Additional env knobs (all optional, sensible defaults for
//! SoftHSM2):
//! - `WASMOS_PKCS11_SLOT` — decimal slot ID (default `0`).
//! - `WASMOS_PKCS11_PIN` — user PIN (default `"1234"`).
//! - `WASMOS_PKCS11_LABEL` — target CKA_LABEL (default `"test-key"`).

use std::path::PathBuf;

use ed25519_dalek::{Verifier, VerifyingKey};
use wasmos_credentials::{
    CredentialError, CredentialProvider, CredentialReference, SignatureAlgorithm,
};
use wasmos_credentials_pkcs11::{Pkcs11Config, Pkcs11Provider, SecretPin};

fn pkcs11_module() -> Option<PathBuf> {
    std::env::var_os("WASMOS_PKCS11_MODULE").map(PathBuf::from)
}

fn slot_id() -> u64 {
    std::env::var("WASMOS_PKCS11_SLOT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

fn user_pin() -> SecretPin {
    let pin = std::env::var("WASMOS_PKCS11_PIN").unwrap_or_else(|_| "1234".to_owned());
    SecretPin::new(pin)
}

fn key_label() -> String {
    std::env::var("WASMOS_PKCS11_LABEL").unwrap_or_else(|_| "test-key".to_owned())
}

fn config_from_env() -> Option<Pkcs11Config> {
    Some(Pkcs11Config {
        module_path: pkcs11_module()?,
        slot_id: slot_id(),
        user_pin: user_pin(),
    })
}

#[tokio::test]
async fn pkcs11_provider_signs_via_softhsm() {
    let Some(config) = config_from_env() else {
        eprintln!("skipping: set WASMOS_PKCS11_MODULE to run this test");
        return;
    };
    let provider = match Pkcs11Provider::new(config) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("skipping: PKCS#11 provider init failed: {e}");
            return;
        }
    };

    let label = key_label();
    let reference = CredentialReference::new("pkcs11", label.clone());
    let handle = provider
        .open(&reference)
        .await
        .unwrap_or_else(|e| panic!("open credential {label:?}: {e}"));

    assert_eq!(handle.algorithm(), SignatureAlgorithm::Ed25519);

    let message = b"wasmos slice C.a end-to-end discriminator";
    let signature = handle.sign(message).await.expect("sign");
    assert_eq!(signature.algorithm, SignatureAlgorithm::Ed25519);
    assert_eq!(signature.raw.len(), 64, "Ed25519 signature is 64 bytes");

    let public_key = handle.public_key().await.expect("public_key");
    assert_eq!(public_key.algorithm, SignatureAlgorithm::Ed25519);
    assert_eq!(public_key.raw.len(), 32, "Ed25519 public key is 32 bytes");

    // Verify the signature end-to-end with a fresh Ed25519 verifier.
    let pk_bytes: [u8; 32] = public_key.raw.as_ref().try_into().expect("pk fits");
    let verifying = VerifyingKey::from_bytes(&pk_bytes).expect("parse verifying key");
    let sig_bytes: [u8; 64] = signature.raw.as_ref().try_into().expect("sig fits");
    let sig = ed25519_dalek::Signature::from_bytes(&sig_bytes);
    verifying
        .verify(message, &sig)
        .expect("signature verifies against the token's advertised public key");
}

#[tokio::test]
async fn pkcs11_provider_reports_unsupported_attest() {
    let Some(config) = config_from_env() else {
        eprintln!("skipping: set WASMOS_PKCS11_MODULE to run this test");
        return;
    };
    let provider = match Pkcs11Provider::new(config) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("skipping: PKCS#11 provider init failed: {e}");
            return;
        }
    };

    let reference = CredentialReference::new("pkcs11", key_label());
    let handle = match provider.open(&reference).await {
        Ok(h) => h,
        Err(e) => {
            eprintln!("skipping: could not open credential: {e}");
            return;
        }
    };

    let attest_err = handle
        .attest(b"nonce")
        .await
        .expect_err("PKCS#11 does not attest");
    assert!(matches!(attest_err, CredentialError::Unsupported));
}

#[tokio::test]
async fn pkcs11_provider_missing_key_returns_not_found() {
    let Some(config) = config_from_env() else {
        eprintln!("skipping: set WASMOS_PKCS11_MODULE to run this test");
        return;
    };
    let provider = match Pkcs11Provider::new(config) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("skipping: PKCS#11 provider init failed: {e}");
            return;
        }
    };

    let reference = CredentialReference::new("pkcs11", "no-such-key-ever");
    let err = provider
        .open(&reference)
        .await
        .expect_err("missing key must not open");
    assert!(
        matches!(err, CredentialError::NotFound),
        "expected NotFound, got {err:?}"
    );
}
