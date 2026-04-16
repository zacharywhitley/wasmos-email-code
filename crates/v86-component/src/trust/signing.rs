//! Signed envelope types — §8 of the design doc.
//!
//! A [`SignedEnvelope`] wraps one or more measurement references
//! and optional metadata with a cryptographic signature.  Phase 1
//! defines the data types only; actual signing and verification
//! behavior arrives in Phase 4.
//!
//! §19.10 lock-in: Ed25519 via `ed25519-dalek`, contingent on
//! wasm32-wasip2 compile verification.  If the crate doesn't
//! compile cleanly, Phase 4 is deferred and Phases 1-3 run
//! measurement-only.
//!
//! §17.2 lock-in: single signature per envelope in v1.
//! `SignedEnvelope::signatures` is a `Vec<SignatureEntry>` for
//! forward compatibility, but the policy engine only evaluates
//! single-signer in v1.

use super::types::{SignatureAlgorithm, TRUST_SCHEMA_VERSION};

// ----------------------------------------------------------------
// SignatureEntry
// ----------------------------------------------------------------

/// A single signature over the envelope's content.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct SignatureEntry {
    /// Opaque identifier for the signing key (e.g. key
    /// fingerprint, operator id, `"tpm:ek-cert-hash"`).
    pub signer_id: String,
    pub algorithm: SignatureAlgorithm,
    /// Hex-encoded signature bytes.
    pub signature: String,
}

// ----------------------------------------------------------------
// SignedEnvelope
// ----------------------------------------------------------------

/// §19.3.2 — a signed wrapper over one or more measurement
/// digests.
///
/// The envelope's `content_digest` is the hash that was actually
/// signed.  Typically this is the digest of a deterministic
/// serialization of the `measurement_refs` plus `metadata`, but
/// the exact construction is defined by the signing ceremony in
/// Phase 4.  Phase 1 captures the structural shape only.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct SignedEnvelope {
    /// Classifies what this envelope covers (e.g.
    /// `"manifest-envelope"`, `"attestation-report-envelope"`).
    pub envelope_type: String,
    pub schema_version: u32,
    /// Hex-encoded digest refs of the measurements covered by
    /// this signature.
    pub measurement_refs: Vec<String>,
    /// The digest that was actually signed — computed over
    /// the canonical serialization of `measurement_refs` +
    /// `metadata`.
    pub content_digest: String,
    /// v1: single signature.  `Vec` for forward compat per
    /// §17.2 lock-in.
    pub signatures: Vec<SignatureEntry>,
    /// Free-form metadata included in the signed content.
    /// Machine id, timestamp, schema version, signer context.
    pub metadata: std::collections::BTreeMap<String, String>,
}

impl SignedEnvelope {
    pub fn new(
        envelope_type: impl Into<String>,
        measurement_refs: Vec<String>,
        content_digest: impl Into<String>,
    ) -> Self {
        Self {
            envelope_type: envelope_type.into(),
            schema_version: TRUST_SCHEMA_VERSION,
            measurement_refs,
            content_digest: content_digest.into(),
            signatures: Vec::new(),
            metadata: std::collections::BTreeMap::new(),
        }
    }

    pub fn with_signature(mut self, entry: SignatureEntry) -> Self {
        self.signatures.push(entry);
        self
    }

    pub fn with_metadata(
        mut self,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        self.metadata.insert(key.into(), value.into());
        self
    }

    /// `true` when at least one signature is present.
    pub fn is_signed(&self) -> bool {
        !self.signatures.is_empty()
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsigned_envelope_is_not_signed() {
        let env = SignedEnvelope::new(
            "manifest-envelope",
            vec!["sha256:aaa".into()],
            "sha256:content",
        );
        assert!(!env.is_signed());
        assert_eq!(env.schema_version, TRUST_SCHEMA_VERSION);
    }

    #[test]
    fn signed_envelope_is_signed() {
        let env = SignedEnvelope::new(
            "manifest-envelope",
            vec!["sha256:aaa".into()],
            "sha256:content",
        )
        .with_signature(SignatureEntry {
            signer_id: "operator-1".into(),
            algorithm: SignatureAlgorithm::Ed25519,
            signature: "deadbeef".into(),
        });
        assert!(env.is_signed());
        assert_eq!(env.signatures.len(), 1);
    }

    #[test]
    fn envelope_metadata_is_ordered() {
        let env = SignedEnvelope::new(
            "test",
            vec![],
            "sha256:content",
        )
        .with_metadata("z-key", "z-val")
        .with_metadata("a-key", "a-val");
        let keys: Vec<&String> = env.metadata.keys().collect();
        assert_eq!(keys, vec!["a-key", "z-key"]);
    }

    #[test]
    fn signed_envelope_json_roundtrip() {
        let env = SignedEnvelope::new(
            "manifest-envelope",
            vec!["sha256:aaa".into(), "sha256:bbb".into()],
            "sha256:content",
        )
        .with_signature(SignatureEntry {
            signer_id: "operator-1".into(),
            algorithm: SignatureAlgorithm::Ed25519,
            signature: "cafebabe".into(),
        })
        .with_metadata("machine_id", "m0");
        let json = env.to_json().unwrap();
        let parsed = SignedEnvelope::from_json(&json).unwrap();
        assert_eq!(parsed, env);
    }
}
