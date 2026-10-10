//! BuildProvenance record + ed25519 signing (follow-up plan track I,
//! design brief §11).
//!
//! Captures the five digests + worker/provider identity that an audit
//! or supply-chain tool needs to reproduce a build:
//!
//! | Field | Source |
//! |---|---|
//! | source_digest | `wasmos-cargo-staging::stage_source` return |
//! | dependency_digest | Stage A snapshot digest (track H) |
//! | toolchain_digest | sha256 of the rustc binary |
//! | policy_digest | sha256 of the authorized ExecutionPlan JSON |
//! | worker_id | WorkerLease.worker_id |
//! | provider_id | MxcProvider::name() |
//! | output_digests | each exported artifact's sha256 |
//!
//! Signing uses ed25519 (matches wasmos's existing identity-wasm +
//! fortunecookie choice). The host-side worker holds the signing key;
//! consumers verify with the public key published through
//! TegmentumIAM.

use base64::Engine;
use ed25519_dalek::{Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Per-build provenance record. Design brief §11.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BuildProvenance {
    pub job_id: String,
    pub source_digest: String,
    pub dependency_digest: String,
    pub toolchain_digest: String,
    pub policy_digest: String,
    pub worker_id: String,
    pub provider_id: String,
    pub output_digests: Vec<(String, String)>,
}

/// Signed envelope — payload JSON + ed25519 signature. Base64
/// (standard, no padding) so it rides through logs + metrics labels
/// cleanly.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SignedProvenance {
    pub payload: BuildProvenance,
    /// base64(no-pad) of the ed25519 signature over `canonical_payload_bytes`.
    pub signature: String,
    /// base64(no-pad) of the ed25519 public key. Operators publish
    /// this through TegmentumIAM; consumers verify a signature by
    /// looking the key up there.
    pub public_key: String,
}

/// Deterministic bytes for signing. `serde_json::to_vec` is NOT
/// canonical (field order follows the struct declaration, which is
/// stable, so this is good enough for our use — we never serialise
/// via a BTreeMap-shaped Value where order could differ).
fn canonical_payload_bytes(p: &BuildProvenance) -> Vec<u8> {
    serde_json::to_vec(p).expect("BuildProvenance serializes")
}

impl BuildProvenance {
    /// Compute `policy_digest` from the authorized plan's canonical
    /// bytes (SHA-256, hex-prefixed). Helper so callers don't
    /// re-roll the hash shape.
    pub fn digest_bytes(bytes: &[u8]) -> String {
        format!("sha256:{:x}", Sha256::digest(bytes))
    }

    /// Sign + wrap into a SignedProvenance.
    pub fn sign(self, key: &SigningKey) -> SignedProvenance {
        let bytes = canonical_payload_bytes(&self);
        let sig = key.sign(&bytes);
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        SignedProvenance {
            payload: self,
            signature: b64.encode(sig.to_bytes()),
            public_key: b64.encode(key.verifying_key().as_bytes()),
        }
    }
}

/// I-full — sign through an identity-wasm `CredentialHandle` rather
/// than a bare `ed25519-dalek::SigningKey`. Lets the provenance
/// pipeline route through the production credential-provider path
/// (Software, PKCS#11, TPM) that the rest of the IAM stack uses.
///
/// This function stays abstract — it takes `signature_bytes` +
/// `public_key_bytes` so a caller can drive any backend
/// (identity-wasm's SoftwareProvider, a HSM, etc.) and still land
/// in the same `SignedProvenance` wire shape. Callers that have an
/// identity-wasm `CredentialHandle` grab `handle.sign(bytes).await`
/// and `handle.public_key().await`, then hand the two `Bytes`
/// payloads here. Keeps this crate from depending on identity-wasm
/// in its public lib surface — the IAM pairing lives in the
/// `tests/provenance_iam_live.rs` integration test.
pub fn sign_with_iam_bytes(
    provenance: BuildProvenance,
    signature_bytes: &[u8],
    public_key_bytes: &[u8],
) -> Result<SignedProvenance, ProvenanceError> {
    if signature_bytes.len() != 64 {
        return Err(ProvenanceError::BadSignatureLength(signature_bytes.len()));
    }
    if public_key_bytes.len() != 32 {
        return Err(ProvenanceError::BadKeyLength(public_key_bytes.len()));
    }
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    Ok(SignedProvenance {
        payload: provenance,
        signature: b64.encode(signature_bytes),
        public_key: b64.encode(public_key_bytes),
    })
}

/// Canonical bytes the IAM-signer path must sign. Exposed so a
/// test or real IAM caller can hand them to a `CredentialHandle`
/// without needing to serialise + join around this crate's internal
/// helper.
pub fn provenance_signing_bytes(p: &BuildProvenance) -> Vec<u8> {
    canonical_payload_bytes(p)
}

impl SignedProvenance {
    /// Verify the signature against the embedded public key. Returns
    /// Err if base64 decode fails, the signature is wrong length, or
    /// the verification itself fails.
    pub fn verify(&self) -> Result<(), ProvenanceError> {
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let sig_bytes = b64
            .decode(&self.signature)
            .map_err(|e| ProvenanceError::BadBase64(e.to_string()))?;
        let pk_bytes = b64
            .decode(&self.public_key)
            .map_err(|e| ProvenanceError::BadBase64(e.to_string()))?;
        if pk_bytes.len() != 32 {
            return Err(ProvenanceError::BadKeyLength(pk_bytes.len()));
        }
        if sig_bytes.len() != 64 {
            return Err(ProvenanceError::BadSignatureLength(sig_bytes.len()));
        }
        let pk_arr: [u8; 32] = pk_bytes.try_into().unwrap();
        let sig_arr: [u8; 64] = sig_bytes.try_into().unwrap();
        let pk = VerifyingKey::from_bytes(&pk_arr)
            .map_err(|e| ProvenanceError::BadKey(e.to_string()))?;
        let sig = ed25519_dalek::Signature::from_bytes(&sig_arr);
        pk.verify(&canonical_payload_bytes(&self.payload), &sig)
            .map_err(|e| ProvenanceError::Verify(e.to_string()))
    }

    /// Verify against an explicit public key (e.g. one looked up from
    /// TegmentumIAM rather than the embedded one). Guards against a
    /// substitution attack where an attacker swapped both the key +
    /// signature with their own.
    pub fn verify_with_key(&self, pk: &VerifyingKey) -> Result<(), ProvenanceError> {
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let sig_bytes = b64
            .decode(&self.signature)
            .map_err(|e| ProvenanceError::BadBase64(e.to_string()))?;
        if sig_bytes.len() != 64 {
            return Err(ProvenanceError::BadSignatureLength(sig_bytes.len()));
        }
        let sig_arr: [u8; 64] = sig_bytes.try_into().unwrap();
        let sig = ed25519_dalek::Signature::from_bytes(&sig_arr);
        pk.verify(&canonical_payload_bytes(&self.payload), &sig)
            .map_err(|e| ProvenanceError::Verify(e.to_string()))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProvenanceError {
    #[error("base64 decode: {0}")]
    BadBase64(String),
    #[error("wrong public key length (expected 32, got {0})")]
    BadKeyLength(usize),
    #[error("wrong signature length (expected 64, got {0})")]
    BadSignatureLength(usize),
    #[error("bad public key: {0}")]
    BadKey(String),
    #[error("signature verification failed: {0}")]
    Verify(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk() -> BuildProvenance {
        BuildProvenance {
            job_id: "job-123".into(),
            source_digest: "sha256:aaaa".into(),
            dependency_digest: "sha256:bbbb".into(),
            toolchain_digest: "sha256:cccc".into(),
            policy_digest: "sha256:dddd".into(),
            worker_id: "worker-01".into(),
            provider_id: "mxc-bubblewrap".into(),
            output_digests: vec![
                ("release/myapp".into(), "sha256:1111".into()),
                ("release/myapp.d".into(), "sha256:2222".into()),
            ],
        }
    }

    fn mk_key() -> SigningKey {
        use rand_core::OsRng;
        SigningKey::generate(&mut OsRng)
    }

    #[test]
    fn sign_then_verify_roundtrips() {
        let key = mk_key();
        let signed = mk().sign(&key);
        signed.verify().expect("round-trip verify");
    }

    #[test]
    fn tampered_payload_fails_verify() {
        let key = mk_key();
        let mut signed = mk().sign(&key);
        signed.payload.worker_id = "evil-worker".into();
        let err = signed.verify().unwrap_err();
        assert!(matches!(err, ProvenanceError::Verify(_)));
    }

    #[test]
    fn tampered_signature_fails_verify() {
        let key = mk_key();
        let mut signed = mk().sign(&key);
        // Flip a byte in the signature.
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let mut sig = b64.decode(&signed.signature).unwrap();
        sig[0] ^= 0xff;
        signed.signature = b64.encode(sig);
        let err = signed.verify().unwrap_err();
        assert!(matches!(err, ProvenanceError::Verify(_)));
    }

    #[test]
    fn verify_with_explicit_key_fails_on_wrong_key() {
        let key1 = mk_key();
        let key2 = mk_key();
        let signed = mk().sign(&key1);
        let err = signed.verify_with_key(&key2.verifying_key()).unwrap_err();
        assert!(matches!(err, ProvenanceError::Verify(_)));
    }

    #[test]
    fn verify_with_explicit_matching_key_passes() {
        let key = mk_key();
        let signed = mk().clone().sign(&key);
        signed
            .verify_with_key(&key.verifying_key())
            .expect("matching key verifies");
    }

    #[test]
    fn digest_bytes_shape() {
        let d = BuildProvenance::digest_bytes(b"hello");
        assert_eq!(
            d,
            "sha256:2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }

    #[test]
    fn signed_envelope_json_roundtrip() {
        let key = mk_key();
        let signed = mk().sign(&key);
        let j = serde_json::to_string(&signed).unwrap();
        let back: SignedProvenance = serde_json::from_str(&j).unwrap();
        assert_eq!(back, signed);
        back.verify().unwrap();
    }

    #[test]
    fn bad_base64_signature_errors_cleanly() {
        let key = mk_key();
        let mut signed = mk().sign(&key);
        signed.signature = "not valid base64!!!".into();
        let err = signed.verify().unwrap_err();
        assert!(matches!(err, ProvenanceError::BadBase64(_)));
    }
}
