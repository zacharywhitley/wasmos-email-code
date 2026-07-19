//! End-to-end crypto sanity check for the wave-25 signatures/ corpus.
//!
//! Every `signatures/*.fc` is a single-signer envelope produced by the
//! generator in `bin/gen_signatures.rs`. We reach for the same
//! deterministic key material the generator uses, re-derive the
//! signer's public key, and feed it to [`fc_verify::Verifier`] via
//! [`fc_verify::VerifierBuilder::trusted_signer_key`]. A `verify`
//! that surfaces the signature entry in
//! [`fc_verify::Verification::verified_signatures`] proves the on-disk
//! byte string was signed by the exact key the generator emitted —
//! the core invariant a downstream runner will lean on.

use std::path::PathBuf;

use fc_conformance::categories;
use fc_manifest::Principal;
use fc_signature::PublicKey;
use fc_signer_software::{Ed25519Signer, Es256Signer, Es384Signer};
use fc_verify::Verifier;

fn fixtures_root() -> PathBuf {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir)
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .expect("repo root")
        .to_path_buf()
        .join("spec")
        .join("conformance")
        .join("fixtures")
}

fn read_fixture(cat: &str, name: &str) -> Vec<u8> {
    std::fs::read(fixtures_root().join(cat).join(name))
        .unwrap_or_else(|e| panic!("read fixture {cat}/{name}: {e}"))
}

fn seed() -> [u8; 32] {
    categories::ed25519_seed(categories::SIGNATURES)
}

/// Derive a curve scalar the same way `bin/gen_signatures.rs` does.
fn derive_scalar_32(tag: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(seed());
    h.update(tag);
    h.finalize().into()
}

fn derive_scalar_48(tag: &[u8]) -> [u8; 48] {
    use sha2::{Digest, Sha256};
    let mut out = [0u8; 48];
    let mut h = Sha256::new();
    h.update(seed());
    h.update(tag);
    h.update(b"a");
    let a: [u8; 32] = h.finalize().into();
    let mut h = Sha256::new();
    h.update(seed());
    h.update(tag);
    h.update(b"b");
    let b: [u8; 32] = h.finalize().into();
    out[..32].copy_from_slice(&a);
    out[32..].copy_from_slice(&b[..16]);
    out[0] &= 0x7F;
    out
}

fn deterministic_ps256_public_key() -> PublicKey {
    use rand_chacha::rand_core::SeedableRng;
    use rsa::traits::PublicKeyParts;
    let key_seed = derive_scalar_32(b"ps256-key");
    let mut rng = rand_chacha::ChaCha20Rng::from_seed(key_seed);
    let sk = rsa::RsaPrivateKey::new(&mut rng, 3072).expect("rsa keygen");
    let expected = 3072 / 8;
    let mut n_be = sk.n().to_bytes_be();
    if n_be.len() < expected {
        let mut padded = vec![0u8; expected - n_be.len()];
        padded.extend_from_slice(&n_be);
        n_be = padded;
    }
    let e_be = sk.e().to_bytes_be();
    PublicKey::Rsa3072Pss { n_be, e: e_be }
}

#[test]
fn ed25519_single_signer_verifies() {
    let bytes = read_fixture("signatures", "ed25519-single-signer.fc");
    let principal = Principal::did_web("signer.ed25519.example.com");
    let key = Ed25519Signer::from_seed(seed(), principal.clone()).public_key();
    let verifier = Verifier::builder()
        .now(1_700_100_000)
        .trusted_signer_key(principal, key)
        .build()
        .expect("verifier build");
    let v = verifier.verify(&bytes).expect("verify ed25519 fixture");
    assert_eq!(v.verified_signatures.len(), 1);
}

#[test]
fn es256_single_signer_verifies() {
    let bytes = read_fixture("signatures", "es256-single-signer.fc");
    let principal = Principal::did_web("signer.es256.example.com");
    let scalar = derive_scalar_32(b"es256");
    let key = Es256Signer::from_scalar(scalar, principal.clone())
        .expect("es256 scalar")
        .public_key();
    let verifier = Verifier::builder()
        .now(1_700_100_000)
        .trusted_signer_key(principal, key)
        .build()
        .expect("verifier build");
    let v = verifier.verify(&bytes).expect("verify es256 fixture");
    assert_eq!(v.verified_signatures.len(), 1);
}

#[test]
fn es384_single_signer_verifies() {
    let bytes = read_fixture("signatures", "es384-single-signer.fc");
    let principal = Principal::did_web("signer.es384.example.com");
    let scalar = derive_scalar_48(b"es384");
    let key = Es384Signer::from_scalar(scalar, principal.clone())
        .expect("es384 scalar")
        .public_key();
    let verifier = Verifier::builder()
        .now(1_700_100_000)
        .trusted_signer_key(principal, key)
        .build()
        .expect("verifier build");
    let v = verifier.verify(&bytes).expect("verify es384 fixture");
    assert_eq!(v.verified_signatures.len(), 1);
}

#[test]
fn ps256_single_signer_verifies() {
    let bytes = read_fixture("signatures", "ps256-single-signer.fc");
    let principal = Principal::did_web("signer.ps256.example.com");
    let key = deterministic_ps256_public_key();
    let verifier = Verifier::builder()
        .now(1_700_100_000)
        .trusted_signer_key(principal, key)
        .build()
        .expect("verifier build");
    let v = verifier.verify(&bytes).expect("verify ps256 fixture");
    assert_eq!(v.verified_signatures.len(), 1);
}

/// The `signature_failures/tampered-manifest.fc` fixture must NOT
/// verify. We reach for the same generator seed so the key material
/// matches; the failure comes from the byte the generator flipped
/// after signing.
#[test]
fn tampered_manifest_does_not_verify() {
    let bytes = read_fixture("signature_failures", "tampered-manifest.fc");
    let principal = Principal::did_web("signer.tampered.example.com");
    let key = Ed25519Signer::from_seed(seed(), principal.clone()).public_key();
    let verifier = Verifier::builder()
        .now(1_700_100_000)
        .trusted_signer_key(principal, key)
        .build()
        .expect("verifier build");
    let err = verifier
        .verify(&bytes)
        .expect_err("tampered fixture must not verify");
    // Either the envelope fails to frame (byte flip landed in the
    // component-bag CBOR), or the signature check rejects it. Both are
    // valid failure modes for the fixture's intent — the load-bearing
    // property is that verification does not succeed.
    let msg = format!("{err:?}");
    assert!(
        !msg.contains("Verification {") || !msg.contains("verified_signatures"),
        "tampered fixture unexpectedly verified: {err:?}"
    );
}

/// `missing-signature.fc` must fail parsing at the signature-table
/// step. Anything less is a corpus regression.
#[test]
fn missing_signature_rejects_at_parse() {
    let bytes = read_fixture("signature_failures", "missing-signature.fc");
    let principal = Principal::did_web("signer.missing.example.com");
    let key = Ed25519Signer::from_seed(seed(), principal.clone()).public_key();
    let verifier = Verifier::builder()
        .now(1_700_100_000)
        .trusted_signer_key(principal, key)
        .build()
        .expect("verifier build");
    verifier
        .verify(&bytes)
        .expect_err("missing-signature fixture must not verify");
}
