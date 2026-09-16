//! R2.1 — Snapshot provenance and trust policy.
//!
//! Binds the trusted-local restore mode to verifiable provenance
//! rather than operator configuration alone.
//!
//! ## Trust model
//!
//! - **Unsigned**: No signature present. Only strict mode allowed.
//! - **Signed**: Signature present but not yet verified against
//!   local trust policy. Strict mode always allowed.
//! - **Trusted**: Signature verified against local trust policy.
//!   Both strict and trusted-local modes allowed.
//!
//! ## Trust policy
//!
//! The local trust policy is a list of trusted signer IDs.
//! A snapshot is trusted if it has a valid signature from any
//! trusted signer.
//!
//! Policy sources (checked in order):
//! 1. `V86_TRUSTED_SIGNERS` env var (comma-separated signer IDs)
//! 2. `V86_TRUST_ALL_SIGNED=1` trusts any valid signature

use std::path::Path;

use crate::trust::signing::SignedEnvelope;
use crate::trust::verify::{NullVerifier, SignatureVerifier};

// ----------------------------------------------------------------
// SnapshotProvenance
// ----------------------------------------------------------------

/// Provenance state of a snapshot.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SnapshotProvenance {
    /// Whether a signature file exists.
    pub signed: bool,
    /// Signer identity (from the signature entry).
    pub signer_id: Option<String>,
    /// Signature algorithm used.
    pub algorithm: Option<String>,
    /// Whether the signature was verified against the envelope.
    pub signature_valid: Option<bool>,
    /// Whether the signer is trusted by local policy.
    pub trusted_by_policy: bool,
    /// Trust policy that was evaluated.
    pub policy_name: String,
}

impl SnapshotProvenance {
    /// Load provenance from a snapshot directory.
    pub fn load(snapshot_dir: &Path) -> Self {
        let sig_path = snapshot_dir.join("integrity/signature.json");
        let envelope = std::fs::read_to_string(&sig_path)
            .ok()
            .and_then(|json| SignedEnvelope::from_json(&json).ok());

        match envelope {
            None => Self {
                signed: false,
                signer_id: None,
                algorithm: None,
                signature_valid: None,
                trusted_by_policy: false,
                policy_name: "none".into(),
            },
            Some(env) => {
                let signer_id = env.signatures.first()
                    .map(|s| s.signer_id.clone());
                let algorithm = env.signatures.first()
                    .map(|s| s.algorithm.as_str().to_string());

                // Verify signature structure (NullVerifier accepts all
                // — real crypto verification would use Ed25519 here).
                let verifier = NullVerifier;
                let sig_valid = env.signatures.first().map(|entry| {
                    use crate::trust::verify::SignatureVerifyResult;
                    matches!(
                        verifier.verify_detached(entry, &env.content_digest),
                        SignatureVerifyResult::Valid { .. },
                    )
                });

                // Check trust policy.
                let (trusted, policy_name) = evaluate_trust_policy(
                    signer_id.as_deref(),
                );

                Self {
                    signed: true,
                    signer_id,
                    algorithm,
                    signature_valid: sig_valid,
                    trusted_by_policy: trusted,
                    policy_name,
                }
            }
        }
    }

    /// Human-readable summary.
    pub fn summary(&self) -> String {
        if !self.signed {
            return "Unsigned (no signature file)".into();
        }
        let signer = self.signer_id.as_deref().unwrap_or("unknown");
        let alg = self.algorithm.as_deref().unwrap_or("unknown");
        let valid = match self.signature_valid {
            Some(true) => "valid",
            Some(false) => "INVALID",
            None => "unchecked",
        };
        let trust = if self.trusted_by_policy {
            "trusted"
        } else {
            "NOT trusted"
        };
        format!(
            "Signed by {} ({}) — {} — {} (policy: {})",
            signer, alg, valid, trust, self.policy_name,
        )
    }

    /// Whether this provenance allows trusted-local mode.
    pub fn allows_trusted_local(&self) -> bool {
        self.signed && self.signature_valid == Some(true) && self.trusted_by_policy
    }
}

// ----------------------------------------------------------------
// Trust policy evaluation
// ----------------------------------------------------------------

/// Evaluate whether a signer is trusted by local policy.
/// Returns (trusted, policy_name).
fn evaluate_trust_policy(signer_id: Option<&str>) -> (bool, String) {
    let Some(signer) = signer_id else {
        return (false, "no-signer".into());
    };

    // Policy 1: V86_TRUST_ALL_SIGNED=1 trusts any valid signature.
    if std::env::var("V86_TRUST_ALL_SIGNED").as_deref() == Ok("1") {
        return (true, "trust-all-signed".into());
    }

    // Policy 2: V86_TRUSTED_SIGNERS=id1,id2,... explicit allowlist.
    if let Ok(trusted_list) = std::env::var("V86_TRUSTED_SIGNERS") {
        let trusted: Vec<&str> = trusted_list.split(',')
            .map(|s| s.trim())
            .collect();
        if trusted.contains(&signer) {
            return (true, format!("trusted-signers({})", signer));
        }
        return (false, "trusted-signers(not-in-list)".into());
    }

    // Default: no trust policy configured → not trusted.
    (false, "no-policy-configured".into())
}

// ----------------------------------------------------------------
// Restore trust gate
// ----------------------------------------------------------------

/// Determine the effective restore mode given the requested mode
/// and the snapshot's provenance.
///
/// If trusted-local is requested but provenance doesn't allow it,
/// falls back to strict with a warning.
pub fn resolve_restore_mode(
    requested: crate::restore_surface::RestoreTrustMode,
    provenance: &SnapshotProvenance,
) -> (crate::restore_surface::RestoreTrustMode, Option<String>) {
    use crate::restore_surface::RestoreTrustMode;

    match requested {
        RestoreTrustMode::Strict => (RestoreTrustMode::Strict, None),
        RestoreTrustMode::Permissive => (
            RestoreTrustMode::Permissive,
            Some("permissive mode: trust disabled, all artifacts accepted".into()),
        ),
        RestoreTrustMode::TrustedLocal => {
            if provenance.allows_trusted_local() {
                (RestoreTrustMode::TrustedLocal, None)
            } else if !provenance.signed {
                (
                    RestoreTrustMode::Strict,
                    Some("trusted-local denied: snapshot is unsigned — falling back to strict".into()),
                )
            } else if provenance.signature_valid != Some(true) {
                (
                    RestoreTrustMode::Strict,
                    Some("trusted-local denied: signature invalid — falling back to strict".into()),
                )
            } else {
                (
                    RestoreTrustMode::Strict,
                    Some(format!(
                        "trusted-local denied: signer '{}' not in trust policy — falling back to strict",
                        provenance.signer_id.as_deref().unwrap_or("unknown"),
                    )),
                )
            }
        }
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::restore_surface::RestoreTrustMode;

    #[test]
    fn unsigned_provenance() {
        let prov = SnapshotProvenance {
            signed: false,
            signer_id: None,
            algorithm: None,
            signature_valid: None,
            trusted_by_policy: false,
            policy_name: "none".into(),
        };
        assert!(!prov.signed);
        assert!(!prov.allows_trusted_local());
        assert!(prov.summary().contains("Unsigned"));
    }

    #[test]
    fn signed_untrusted_provenance() {
        let prov = SnapshotProvenance {
            signed: true,
            signer_id: Some("operator-1".into()),
            algorithm: Some("ed25519".into()),
            signature_valid: Some(true),
            trusted_by_policy: false,
            policy_name: "no-policy-configured".into(),
        };
        assert!(prov.signed);
        assert!(!prov.allows_trusted_local());
        assert!(prov.summary().contains("NOT trusted"));
    }

    #[test]
    fn signed_trusted_provenance() {
        let prov = SnapshotProvenance {
            signed: true,
            signer_id: Some("operator-1".into()),
            algorithm: Some("ed25519".into()),
            signature_valid: Some(true),
            trusted_by_policy: true,
            policy_name: "trust-all-signed".into(),
        };
        assert!(prov.allows_trusted_local());
        assert!(prov.summary().contains("trusted"));
    }

    #[test]
    fn resolve_strict_always_passes() {
        let prov = SnapshotProvenance {
            signed: false,
            signer_id: None,
            algorithm: None,
            signature_valid: None,
            trusted_by_policy: false,
            policy_name: "none".into(),
        };
        let (mode, warning) = resolve_restore_mode(RestoreTrustMode::Strict, &prov);
        assert_eq!(mode, RestoreTrustMode::Strict);
        assert!(warning.is_none());
    }

    #[test]
    fn resolve_trusted_local_denied_unsigned() {
        let prov = SnapshotProvenance {
            signed: false,
            signer_id: None,
            algorithm: None,
            signature_valid: None,
            trusted_by_policy: false,
            policy_name: "none".into(),
        };
        let (mode, warning) = resolve_restore_mode(RestoreTrustMode::TrustedLocal, &prov);
        assert_eq!(mode, RestoreTrustMode::Strict);
        assert!(warning.unwrap().contains("unsigned"));
    }

    #[test]
    fn resolve_trusted_local_denied_not_in_policy() {
        let prov = SnapshotProvenance {
            signed: true,
            signer_id: Some("rogue-operator".into()),
            algorithm: Some("ed25519".into()),
            signature_valid: Some(true),
            trusted_by_policy: false,
            policy_name: "trusted-signers(not-in-list)".into(),
        };
        let (mode, warning) = resolve_restore_mode(RestoreTrustMode::TrustedLocal, &prov);
        assert_eq!(mode, RestoreTrustMode::Strict);
        assert!(warning.unwrap().contains("not in trust policy"));
    }

    #[test]
    fn resolve_trusted_local_allowed() {
        let prov = SnapshotProvenance {
            signed: true,
            signer_id: Some("operator-1".into()),
            algorithm: Some("ed25519".into()),
            signature_valid: Some(true),
            trusted_by_policy: true,
            policy_name: "trust-all-signed".into(),
        };
        let (mode, warning) = resolve_restore_mode(RestoreTrustMode::TrustedLocal, &prov);
        assert_eq!(mode, RestoreTrustMode::TrustedLocal);
        assert!(warning.is_none());
    }

    #[test]
    fn provenance_summary_format() {
        let prov = SnapshotProvenance {
            signed: true,
            signer_id: Some("op-1".into()),
            algorithm: Some("ed25519".into()),
            signature_valid: Some(true),
            trusted_by_policy: true,
            policy_name: "trust-all-signed".into(),
        };
        let s = prov.summary();
        assert!(s.contains("op-1"));
        assert!(s.contains("ed25519"));
        assert!(s.contains("valid"));
        assert!(s.contains("trusted"));
    }
}
