//! I-full — BuildProvenance signed through identity-wasm's real
//! `CredentialProvider` path, not a bare `ed25519-dalek::SigningKey`.
//!
//! The sibling `provenance_iam_integration.rs` test covers the
//! wire-shape case: a wiremock HTTP endpoint returns a bare base64
//! public key, we verify. That's the mock-side verification path.
//!
//! This test covers the signing path — we drive a real
//! `wasmos_credentials::SoftwareProvider` (same crate the IAM stack
//! uses for memory-scheme ed25519 keys), open a `CredentialHandle`,
//! sign a `BuildProvenance` through the handle's `sign()` method,
//! and verify end-to-end against the handle's `public_key()`. If a
//! future hardware backend (PKCS#11 / TPM) swaps in via the same
//! `CredentialProvider` trait, this test's shape stays the same —
//! the sign + public_key calls are the production dispatch surface.
//!
//! Runs fully offline (no HTTP, no HSM, no network dep).

use base64::Engine;
use wasmos_credentials::{
    CredentialProvider, CredentialReference, SignatureAlgorithm, SoftwareProvider,
};
use wasmos_exec_provider_mxc::provenance::{
    provenance_signing_bytes, sign_with_iam_bytes, BuildProvenance, SignedProvenance,
};

const B64: base64::engine::general_purpose::GeneralPurpose =
    base64::engine::general_purpose::URL_SAFE_NO_PAD;

fn mk_provenance(worker_id: &str) -> BuildProvenance {
    BuildProvenance {
        job_id: "job-iam-live".into(),
        source_digest: "sha256:aa11".into(),
        dependency_digest: "sha256:bb22".into(),
        toolchain_digest: "sha256:cc33".into(),
        policy_digest: "sha256:dd44".into(),
        worker_id: worker_id.into(),
        provider_id: "mxc-bubblewrap".into(),
        output_digests: vec![("release/myapp".into(), "sha256:ee55".into())],
    }
}

async fn make_handle(provider: &SoftwareProvider, id: &str, seed_byte: u8) {
    let mut seed = [0u8; 32];
    seed[0] = seed_byte;
    provider.insert_test_key(id, seed).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signed_provenance_routes_through_real_software_provider() {
    let provider = SoftwareProvider::new();
    make_handle(&provider, "iam-live-worker-1", 0x11).await;
    let handle = provider
        .open(&CredentialReference::new("memory", "iam-live-worker-1"))
        .await
        .expect("open credential handle");
    assert_eq!(handle.algorithm(), SignatureAlgorithm::Ed25519);

    // Build + sign through the IAM handle.
    let provenance = mk_provenance("iam-live-worker-1");
    let bytes = provenance_signing_bytes(&provenance);
    let sig = handle.sign(&bytes).await.expect("iam sign");
    let pk = handle.public_key().await.expect("iam public_key");
    assert_eq!(sig.algorithm, SignatureAlgorithm::Ed25519);
    assert_eq!(pk.algorithm, SignatureAlgorithm::Ed25519);

    // Wrap into a SignedProvenance using the IAM-produced bytes.
    let signed = sign_with_iam_bytes(provenance, &sig.raw, &pk.raw)
        .expect("wrap into SignedProvenance");

    // Round-trip the wire shape — same as any other SignedProvenance.
    let wire = serde_json::to_string(&signed).expect("json serialise");
    let back: SignedProvenance = serde_json::from_str(&wire).expect("json parse");
    back.verify().expect("verify after IAM sign + json round-trip");

    // Public key the signed envelope carries matches what the IAM
    // handle reports — a consumer looking the key up via IAM finds
    // the same bytes the signer embedded.
    let embedded_pk = B64.decode(&back.public_key).unwrap();
    assert_eq!(embedded_pk, pk.raw.as_ref());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tampered_payload_fails_iam_signed_verify() {
    let provider = SoftwareProvider::new();
    make_handle(&provider, "iam-live-worker-2", 0x22).await;
    let handle = provider
        .open(&CredentialReference::new("memory", "iam-live-worker-2"))
        .await
        .unwrap();

    let provenance = mk_provenance("iam-live-worker-2");
    let bytes = provenance_signing_bytes(&provenance);
    let sig = handle.sign(&bytes).await.unwrap();
    let pk = handle.public_key().await.unwrap();
    let mut signed =
        sign_with_iam_bytes(provenance, &sig.raw, &pk.raw).expect("wrap");

    // Tamper with payload after signing — verify must reject.
    signed.payload.worker_id = "evil-worker".into();
    let err = signed.verify().expect_err("tampered payload should fail");
    let msg = format!("{err}");
    assert!(msg.contains("verification failed"), "{msg}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_credentials_produce_distinct_signatures() {
    // Install two independent memory keys, sign the same provenance
    // with each, and verify that neither signature validates under
    // the OTHER key's public bytes. Catches a bug where a shared
    // state leak lets handles cross-sign.
    let provider = SoftwareProvider::new();
    make_handle(&provider, "iam-live-a", 0x33).await;
    make_handle(&provider, "iam-live-b", 0x44).await;

    let handle_a = provider
        .open(&CredentialReference::new("memory", "iam-live-a"))
        .await
        .unwrap();
    let handle_b = provider
        .open(&CredentialReference::new("memory", "iam-live-b"))
        .await
        .unwrap();

    let provenance = mk_provenance("iam-live-a");
    let bytes = provenance_signing_bytes(&provenance);
    let sig_a = handle_a.sign(&bytes).await.unwrap();
    let pk_b = handle_b.public_key().await.unwrap();
    assert_ne!(sig_a.raw, handle_b.sign(&bytes).await.unwrap().raw);

    // Build a SignedProvenance claiming handle A's signature but
    // carrying handle B's public key. The embedded-pk `verify()`
    // path uses the stated public key, so this fails as a signature
    // mismatch, not a shape bug.
    let swapped =
        sign_with_iam_bytes(provenance, &sig_a.raw, &pk_b.raw).expect("wrap");
    let err = swapped
        .verify()
        .expect_err("A's sig must not verify under B's pk");
    assert!(format!("{err}").contains("verification failed"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sign_with_iam_bytes_rejects_wrong_shape_inputs() {
    let provenance = mk_provenance("iam-live-shape");
    // Wrong signature length.
    let err =
        sign_with_iam_bytes(provenance.clone(), &[0; 10], &[0; 32]).unwrap_err();
    assert!(format!("{err}").contains("signature length"));
    // Wrong public-key length.
    let err = sign_with_iam_bytes(provenance, &[0; 64], &[0; 16]).unwrap_err();
    assert!(format!("{err}").contains("public key length"));
}
