//! FC-0032 §28 `VerificationEvidence`.

use serde::{Deserialize, Serialize};

use crate::{property::VerificationProperty, solver::SolverResult};

/// Solver identity + version stamp, per FC-0032 §60.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolverIdentity {
    /// Human-readable name (`"reference-solver"`, `"z3-wasm"`).
    pub name: String,
    /// Semver-style version.
    pub version: String,
}

/// The evidence a successful verification produces. Recorded on
/// the corresponding [`AuthorityGeneration`](security_model_generation::AuthorityGeneration)
/// via `VerificationStatus::Verified { verification_hash }` (the
/// hash slot on that record stores this evidence's canonical
/// hash).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationEvidence {
    /// The property that was checked.
    pub property: VerificationProperty,
    /// Solver identity.
    pub solver: SolverIdentity,
    /// The solver's answer.
    pub solver_result: SolverResult,
    /// SolverInput's authority hash (from `SolverIr::authority_hash`).
    /// Kept as hex.
    pub authority_hash: String,
    /// The envelope hash (from `AuthorityEnvelope::envelope_hash`).
    pub envelope_hash: String,
    /// The policy hash the input was derived under, when
    /// available. Kept as hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_hash: Option<String>,
    /// Content-addressed model version (`ModelId`) the input
    /// grounded against.
    pub model_id: String,
    /// POSIX-seconds wall clock.
    pub timestamp: i64,
}

impl VerificationEvidence {
    /// Content-addressed hash of the evidence. Suitable for the
    /// generation store's `verification_hash` slot.
    pub fn evidence_hash(&self) -> String {
        use sha2::{Digest, Sha256};
        let bytes = serde_json::to_vec(self).expect("evidence serializable");
        let mut h = Sha256::new();
        h.update(b"security-model-verifier::VerificationEvidence\0");
        h.update(&bytes);
        hex::encode(h.finalize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{property::VerificationProperty, solver::SolverResult};

    fn evidence() -> VerificationEvidence {
        VerificationEvidence {
            property: VerificationProperty::AuthorityContainment,
            solver: SolverIdentity {
                name: "reference-solver".into(),
                version: "0.1.0".into(),
            },
            solver_result: SolverResult::Verified,
            authority_hash: "a".into(),
            envelope_hash: "e".into(),
            policy_hash: None,
            model_id: "m".into(),
            timestamp: 0,
        }
    }

    #[test]
    fn evidence_hash_is_deterministic() {
        let e = evidence();
        assert_eq!(e.evidence_hash(), e.clone().evidence_hash());
    }

    #[test]
    fn evidence_hash_changes_with_content() {
        let mut a = evidence();
        let mut b = evidence();
        b.envelope_hash = "different".into();
        a.timestamp = 0;
        assert_ne!(a.evidence_hash(), b.evidence_hash());
    }
}
