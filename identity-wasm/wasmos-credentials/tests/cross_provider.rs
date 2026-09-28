//! Cross-provider integration test.
//!
//! Design §32 Slice C acceptance criterion: "prove that the same
//! calling code can use software and hardware-backed credentials".
//!
//! Slice C proves this against two software-tier providers
//! (`SoftwareProvider` + `FileProvider`) because hardware adapters
//! (`wasmos-credentials-pkcs11`, `wasmos-credentials-tpm`) land in
//! their own follow-on slices. When those adapters land, they extend
//! this test's provider list; the test body (`run_signature_flow`)
//! does not change.

use std::sync::Arc;

use ed25519_dalek::{Signature as EdSignature, VerifyingKey};
use tempfile::tempdir;

use wasmos_credentials::{
    CredentialHandle, CredentialProvider, CredentialReference, CredentialRegistry, FileProvider,
    SignatureAlgorithm, SoftwareProvider,
};

/// Fixed 32-byte Ed25519 seed so both providers agree on the same key
/// and both signatures round-trip through the same VerifyingKey.
const TEST_SEED: [u8; 32] = [
    0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
    0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
];

const TEST_MESSAGE: &[u8] = b"wasmos slice C end-to-end discriminator";

/// The one signature-flow body every provider iteration runs.
///
/// Any behavioural divergence between providers must show up as a
/// test failure here — that's the whole point of Slice C's shape.
async fn run_signature_flow(handle: CredentialHandle) {
    assert_eq!(handle.algorithm(), SignatureAlgorithm::Ed25519);

    let public = handle.public_key().await.expect("public_key");
    assert_eq!(public.algorithm, SignatureAlgorithm::Ed25519);
    assert_eq!(public.raw.len(), 32, "Ed25519 public key must be 32 bytes");

    let sig = handle.sign(TEST_MESSAGE).await.expect("sign");
    assert_eq!(sig.algorithm, SignatureAlgorithm::Ed25519);
    assert_eq!(sig.raw.len(), 64, "Ed25519 signature must be 64 bytes");

    let pk_bytes: [u8; 32] = public.raw.as_ref().try_into().expect("public key bytes");
    let vk = VerifyingKey::from_bytes(&pk_bytes).expect("verifying key");
    let sig_bytes: [u8; 64] = sig.raw.as_ref().try_into().expect("signature bytes");
    let ed_sig = EdSignature::from_bytes(&sig_bytes);
    vk.verify_strict(TEST_MESSAGE, &ed_sig)
        .expect("signature verifies against public key");

    // Attest is Unsupported for both software-tier providers.
    let attest_err = handle.attest(b"nonce").await.expect_err("must not attest");
    assert!(
        matches!(attest_err, wasmos_credentials::CredentialError::Unsupported),
        "software providers surface CredentialError::Unsupported for attest, got {attest_err:?}"
    );
}

#[tokio::test]
async fn same_calling_code_across_software_providers() {
    // Software provider — plant the deterministic seed.
    let software = SoftwareProvider::new();
    software.insert_test_key("test-key", TEST_SEED).await;

    // File provider — write the same seed to disk.
    let tmp = tempdir().expect("tempdir");
    let file_provider = FileProvider::new(tmp.path());
    file_provider
        .write_ed25519("test-key", &TEST_SEED)
        .await
        .expect("write_ed25519");

    // Registry fans out.
    let registry = CredentialRegistry::new(vec![
        Arc::new(software) as Arc<dyn CredentialProvider>,
        Arc::new(file_provider) as Arc<dyn CredentialProvider>,
    ]);
    assert_eq!(registry.provider_count(), 2);

    for reference_str in ["memory:test-key", "file:test-key"] {
        let reference = CredentialReference::parse(reference_str).expect("parse");
        let handle = registry
            .open(&reference)
            .await
            .unwrap_or_else(|e| panic!("open {reference_str}: {e}"));
        run_signature_flow(handle).await;
    }
}

#[tokio::test]
async fn missing_credential_surfaces_not_found() {
    let software = SoftwareProvider::new();
    let registry =
        CredentialRegistry::new(vec![Arc::new(software) as Arc<dyn CredentialProvider>]);
    let reference = CredentialReference::parse("memory:unknown").expect("parse");
    let err = registry.open(&reference).await.expect_err("expected err");
    assert!(matches!(
        err,
        wasmos_credentials::CredentialError::NotFound
    ));
}

#[tokio::test]
async fn unknown_scheme_surfaces_not_found() {
    let software = SoftwareProvider::new();
    let registry =
        CredentialRegistry::new(vec![Arc::new(software) as Arc<dyn CredentialProvider>]);
    let reference = CredentialReference::parse("tpm:some-key").expect("parse");
    let err = registry.open(&reference).await.expect_err("expected err");
    assert!(matches!(
        err,
        wasmos_credentials::CredentialError::NotFound
    ));
}

#[tokio::test]
async fn file_provider_rejects_wrong_magic() {
    let tmp = tempdir().expect("tempdir");
    let provider = FileProvider::new(tmp.path());
    // Write a file with bogus contents at the expected path.
    let bad_path = tmp.path().join("badkey.wcred");
    std::fs::write(&bad_path, b"nope-not-a-wcred-file").expect("write bogus");
    let registry =
        CredentialRegistry::new(vec![Arc::new(provider) as Arc<dyn CredentialProvider>]);
    let reference = CredentialReference::parse("file:badkey").expect("parse");
    let err = registry.open(&reference).await.expect_err("expected err");
    assert!(
        matches!(err, wasmos_credentials::CredentialError::Internal(_)),
        "expected Internal, got {err:?}"
    );
}
