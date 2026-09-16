//! FC-0032 §31 verification cache.
//!
//! Keyed by the full authority + envelope + policy + property
//! tuple; only exact matches reuse a prior evidence record.
//! Any authority-affecting change naturally invalidates the
//! cache because its own hash changes.

use std::collections::HashMap;
use std::sync::RwLock;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    compiler::SolverInput, evidence::VerificationEvidence, property::VerificationProperty,
    solver::SolverResult,
};

/// The cache lookup key. Its hex hash is what a store keys on;
/// two SolverInputs that produce the same [`CacheKey`] are
/// guaranteed to have the same solver answer for the same
/// property.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CacheKey(pub String);

impl CacheKey {
    /// Derive the key from a solver input + property.
    pub fn derive(input: &SolverInput, property: &VerificationProperty) -> Self {
        let mut h = Sha256::new();
        h.update(b"security-model-verifier::CacheKey\0");
        h.update(serde_json::to_vec(input).expect("solver input serializable"));
        h.update(b"|");
        h.update(serde_json::to_vec(property).expect("property serializable"));
        Self(hex::encode(h.finalize()))
    }
}

/// The cache itself — an in-memory `RwLock<HashMap>`. Real
/// deployments layer a durable backend behind the same trait,
/// but the reference impl is enough for tests and single-process
/// workloads.
#[derive(Debug, Default)]
pub struct VerificationCache {
    entries: RwLock<HashMap<CacheKey, VerificationEvidence>>,
}

impl VerificationCache {
    /// Fresh empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Look up an evidence record. Returns `None` on miss.
    pub fn get(&self, key: &CacheKey) -> Option<VerificationEvidence> {
        self.entries.read().expect("poisoned").get(key).cloned()
    }

    /// Insert / replace an evidence record.
    pub fn put(&self, key: CacheKey, evidence: VerificationEvidence) {
        self.entries.write().expect("poisoned").insert(key, evidence);
    }

    /// True iff the cache has an entry that would answer `Verified`
    /// for this key. Handy when the caller wants to short-circuit
    /// a solver invocation.
    pub fn is_verified(&self, key: &CacheKey) -> bool {
        matches!(
            self.get(key),
            Some(VerificationEvidence {
                solver_result: SolverResult::Verified,
                ..
            })
        )
    }

    /// Number of cached entries.
    pub fn len(&self) -> usize {
        self.entries.read().expect("poisoned").len()
    }

    /// True iff no entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        evidence::SolverIdentity, property::VerificationProperty, solver::SolverResult,
    };
    use security_model_authority::{AuthorityEnvelope, AuthoritySet};

    fn input() -> SolverInput {
        SolverInput::for_containment(AuthoritySet::new(), AuthorityEnvelope::new("agent"))
    }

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
    fn derive_is_deterministic() {
        let k1 = CacheKey::derive(&input(), &VerificationProperty::AuthorityContainment);
        let k2 = CacheKey::derive(&input(), &VerificationProperty::AuthorityContainment);
        assert_eq!(k1, k2);
    }

    #[test]
    fn different_properties_produce_different_keys() {
        let k1 = CacheKey::derive(&input(), &VerificationProperty::AuthorityContainment);
        let k2 = CacheKey::derive(&input(), &VerificationProperty::DenyInvariants);
        assert_ne!(k1, k2);
    }

    #[test]
    fn get_returns_inserted_evidence() {
        let cache = VerificationCache::new();
        let k = CacheKey::derive(&input(), &VerificationProperty::AuthorityContainment);
        cache.put(k.clone(), evidence());
        assert!(cache.is_verified(&k));
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn miss_returns_none() {
        let cache = VerificationCache::new();
        let k = CacheKey::derive(&input(), &VerificationProperty::AuthorityContainment);
        assert!(cache.get(&k).is_none());
        assert!(!cache.is_verified(&k));
    }
}
