//! Signature verification hooks — Phase 4 of the Trust /
//! Integrity / Attestation Component.
//!
//! Defines [`SignatureVerifier`] trait + a built-in
//! [`NullVerifier`] that accepts any signature (for dev/test).
//! A concrete Ed25519 verifier can be plugged in later without
//! changing the trust evaluation pipeline.
//!
//! §19.10 lock-in confirmed: `ed25519-dalek` compiles cleanly on
//! wasm32-wasip1.  The dep will be added when an Ed25519 verifier
//! is wired into main.rs.

use super::signing::{SignatureEntry, SignedEnvelope};

// ----------------------------------------------------------------
// SignatureVerifier trait
// ----------------------------------------------------------------

/// Pluggable signature verification.  The trust evaluation engine
/// calls `verify_envelope` to check that a [`SignedEnvelope`]'s
/// signatures are valid.
///
/// Implementations:
/// - [`NullVerifier`] — accepts everything (dev/test default)
/// - Future: `Ed25519Verifier` backed by `ed25519-dalek`
pub trait SignatureVerifier {
    /// Verify all signatures on the envelope against its
    /// `content_digest`.  Returns a [`VerifyResult`] per
    /// signature.
    fn verify_envelope(
        &self,
        envelope: &SignedEnvelope,
    ) -> Vec<SignatureVerifyResult>;

    /// Verify a single detached signature over the given digest.
    fn verify_detached(
        &self,
        entry: &SignatureEntry,
        content_digest: &str,
    ) -> SignatureVerifyResult;
}

// ----------------------------------------------------------------
// SignatureVerifyResult
// ----------------------------------------------------------------

/// Outcome of verifying a single signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureVerifyResult {
    /// Signature is valid.
    Valid {
        signer_id: String,
    },
    /// Signature bytes don't match the content.
    Invalid {
        signer_id: String,
        reason: String,
    },
    /// The verifier doesn't support this algorithm.
    UnsupportedAlgorithm {
        signer_id: String,
        algorithm: String,
    },
    /// The verifier doesn't know this signer's public key.
    UnknownSigner {
        signer_id: String,
    },
}

impl SignatureVerifyResult {
    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Valid { .. })
    }

    pub fn signer_id(&self) -> &str {
        match self {
            Self::Valid { signer_id }
            | Self::Invalid { signer_id, .. }
            | Self::UnsupportedAlgorithm { signer_id, .. }
            | Self::UnknownSigner { signer_id } => signer_id,
        }
    }
}

// ----------------------------------------------------------------
// NullVerifier
// ----------------------------------------------------------------

/// Dev/test verifier that accepts any signature as valid.
///
/// This is the default when no concrete verifier is configured.
/// It should NEVER be used in trust-enforced deployments — the
/// policy engine's `allow_unsigned_dev_mode` flag is the correct
/// control point for relaxing signature requirements.
#[derive(Debug, Default)]
pub struct NullVerifier;

impl SignatureVerifier for NullVerifier {
    fn verify_envelope(
        &self,
        envelope: &SignedEnvelope,
    ) -> Vec<SignatureVerifyResult> {
        envelope
            .signatures
            .iter()
            .map(|s| SignatureVerifyResult::Valid {
                signer_id: s.signer_id.clone(),
            })
            .collect()
    }

    fn verify_detached(
        &self,
        entry: &SignatureEntry,
        _content_digest: &str,
    ) -> SignatureVerifyResult {
        SignatureVerifyResult::Valid {
            signer_id: entry.signer_id.clone(),
        }
    }
}

// ----------------------------------------------------------------
// EnvelopeBuilder
// ----------------------------------------------------------------

/// Helper for constructing a [`SignedEnvelope`] with the correct
/// content digest computed from the measurement refs + metadata.
///
/// This does NOT perform actual signing — it computes the digest
/// that a signer would sign.  The caller then calls
/// `with_signature` on the returned envelope with the actual
/// crypto output.
pub struct EnvelopeBuilder;

impl EnvelopeBuilder {
    /// Build an unsigned envelope with the content digest computed
    /// from sorted-key JSON of the measurement refs + metadata.
    pub fn build_unsigned(
        envelope_type: impl Into<String>,
        measurement_refs: Vec<String>,
        metadata: std::collections::BTreeMap<String, String>,
    ) -> Result<SignedEnvelope, serde_json::Error> {
        let signable = serde_json::json!({
            "measurement_refs": measurement_refs,
            "metadata": metadata,
        });
        let content_digest =
            super::canonicalize::digest_json(&signable)?;
        let mut env = SignedEnvelope::new(
            envelope_type,
            measurement_refs,
            content_digest,
        );
        env.metadata = metadata;
        Ok(env)
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::signing::SignatureEntry;
    use crate::trust::types::SignatureAlgorithm;

    fn sample_envelope() -> SignedEnvelope {
        SignedEnvelope::new(
            "test",
            vec!["sha256:aaa".into()],
            "sha256:content",
        )
        .with_signature(SignatureEntry {
            signer_id: "op-1".into(),
            algorithm: SignatureAlgorithm::Ed25519,
            signature: "deadbeef".into(),
        })
    }

    #[test]
    fn null_verifier_accepts_everything() {
        let v = NullVerifier;
        let env = sample_envelope();
        let results = v.verify_envelope(&env);
        assert_eq!(results.len(), 1);
        assert!(results[0].is_valid());
        assert_eq!(results[0].signer_id(), "op-1");
    }

    #[test]
    fn null_verifier_detached_accepts() {
        let v = NullVerifier;
        let entry = SignatureEntry {
            signer_id: "op-1".into(),
            algorithm: SignatureAlgorithm::Ed25519,
            signature: "cafebabe".into(),
        };
        let result = v.verify_detached(&entry, "sha256:whatever");
        assert!(result.is_valid());
    }

    #[test]
    fn verify_result_invalid_is_not_valid() {
        let r = SignatureVerifyResult::Invalid {
            signer_id: "op-1".into(),
            reason: "bad sig".into(),
        };
        assert!(!r.is_valid());
        assert_eq!(r.signer_id(), "op-1");
    }

    #[test]
    fn verify_result_unknown_signer() {
        let r = SignatureVerifyResult::UnknownSigner {
            signer_id: "mystery".into(),
        };
        assert!(!r.is_valid());
    }

    #[test]
    fn verify_result_unsupported_algorithm() {
        let r = SignatureVerifyResult::UnsupportedAlgorithm {
            signer_id: "op-1".into(),
            algorithm: "rsa4096".into(),
        };
        assert!(!r.is_valid());
    }

    #[test]
    fn envelope_builder_computes_content_digest() {
        let env = EnvelopeBuilder::build_unsigned(
            "manifest-envelope",
            vec!["sha256:aaa".into()],
            std::collections::BTreeMap::new(),
        )
        .unwrap();
        assert!(env.content_digest.starts_with("sha256:"));
        assert!(!env.is_signed());
    }

    #[test]
    fn envelope_builder_with_metadata() {
        let mut meta = std::collections::BTreeMap::new();
        meta.insert("machine_id".into(), "m0".into());
        let env = EnvelopeBuilder::build_unsigned(
            "test",
            vec!["sha256:bbb".into()],
            meta,
        )
        .unwrap();
        assert_eq!(env.metadata.get("machine_id").unwrap(), "m0");
    }

    #[test]
    fn envelope_builder_digest_is_deterministic() {
        let refs = vec!["sha256:aaa".into()];
        let meta = std::collections::BTreeMap::new();
        let e1 = EnvelopeBuilder::build_unsigned(
            "test",
            refs.clone(),
            meta.clone(),
        )
        .unwrap();
        let e2 =
            EnvelopeBuilder::build_unsigned("test", refs, meta).unwrap();
        assert_eq!(e1.content_digest, e2.content_digest);
    }
}
