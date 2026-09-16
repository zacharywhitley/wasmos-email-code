//! FC-0032 §3 `AuthoritySet` — the complete set of actions
//! reachable by a principal under current grants.
//!
//! The rich shape here differs from
//! `security_model_iam::AuthoritySet` in the same way this crate
//! differs from `security-model-iam` overall: the *iam* set is a
//! lightweight `(capability, resource?)` bag the WIT-boundary
//! interposer consumes for attenuation checks; this set is a
//! collection of full [`Grant`] records that carry every piece of
//! metadata Phase 3 (generations) and Phase 4 (Z3 verifier) need
//! to reason about.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::grant::{Grant, GrantId};

/// A canonical AuthoritySet — the collection of all Grants that
/// contribute to a principal's (or machine's) authority at a
/// specific authority generation.
///
/// Deterministically ordered by `GrantId` so two sets with the
/// same members produce byte-identical CBOR when canonicalised —
/// necessary for Phase 3's authority-hash discipline.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuthoritySet {
    /// The grants, sorted by GrantId ascending.
    pub grants: Vec<Grant>,
}

impl AuthoritySet {
    /// Empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build from an iterator; grants are canonicalised (sorted
    /// by GrantId, deduplicated on id) at construction.
    pub fn from_iter_canonical<I: IntoIterator<Item = Grant>>(items: I) -> Self {
        let mut grants: Vec<Grant> = items.into_iter().collect();
        grants.sort_by_key(|g| g.id);
        grants.dedup_by_key(|g| g.id);
        Self { grants }
    }

    /// Insert a grant. If a grant with the same id already
    /// exists, the new one replaces it (matches "content-addressed"
    /// semantics — same shape → same id → same authority).
    pub fn insert(&mut self, grant: Grant) {
        match self.grants.binary_search_by_key(&grant.id, |g| g.id) {
            Ok(i) => self.grants[i] = grant,
            Err(i) => self.grants.insert(i, grant),
        }
    }

    /// Remove a grant by id. Returns whether an entry was
    /// removed.
    pub fn remove(&mut self, id: &GrantId) -> bool {
        match self.grants.binary_search_by_key(id, |g| g.id) {
            Ok(i) => {
                self.grants.remove(i);
                true
            }
            Err(_) => false,
        }
    }

    /// Look up a grant by id.
    pub fn get(&self, id: &GrantId) -> Option<&Grant> {
        self.grants
            .binary_search_by_key(id, |g| g.id)
            .ok()
            .map(|i| &self.grants[i])
    }

    /// Number of grants.
    pub fn len(&self) -> usize {
        self.grants.len()
    }

    /// True iff no grants.
    pub fn is_empty(&self) -> bool {
        self.grants.is_empty()
    }

    /// Iterate over grants in canonical order.
    pub fn iter(&self) -> impl Iterator<Item = &Grant> {
        self.grants.iter()
    }

    /// Content-addressed hash of the set. Two AuthoritySets
    /// with the same grants (regardless of insertion order) hash
    /// identically. Phase 3 stamps this on every authority
    /// generation.
    pub fn authority_hash(&self) -> [u8; 32] {
        // Simple domain-separated hash: concat every grant id in
        // canonical order, prefixed with a domain tag. Because
        // Grant ids are already content-addressed over the full
        // Grant shape, the id-list uniquely identifies the set.
        let mut h = Sha256::new();
        h.update(b"security-model-authority::AuthoritySet\0");
        h.update(&(self.grants.len() as u64).to_le_bytes());
        for g in &self.grants {
            h.update(&g.id.0);
        }
        h.finalize().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        action::ActionSet,
        grant::{GrantBuilder, PrincipalSelector},
        provenance::{Provenance, ProvenanceOrigin},
        resource::ResourceSelector,
        validity::ValidityInterval,
        DelegationPolicy,
    };
    use security_model_core::{CapabilityId, ENTITY_ID_LEN};

    fn grant(cap_seed: u8) -> Grant {
        GrantBuilder::new()
            .subject(PrincipalSelector::Component { name: "agent".into() })
            .capability(CapabilityId([cap_seed; ENTITY_ID_LEN]))
            .actions(ActionSet::from_iter_impl(["read"]))
            .resources(ResourceSelector::any())
            .delegation(DelegationPolicy::forbidden())
            .validity(ValidityInterval::open())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot { machine_id: "m1".into() },
                0,
            ))
            .build()
            .unwrap()
    }

    #[test]
    fn from_iter_sorts_and_dedups_by_grant_id() {
        let a = grant(0x11);
        let b = grant(0x22);
        let set = AuthoritySet::from_iter_canonical([b.clone(), a.clone(), b.clone()]);
        assert_eq!(set.len(), 2);
        // Both grants present; sort order pinned by GrantId (hash) —
        // whichever hashes lower comes first.
        let ids: Vec<_> = set.iter().map(|g| g.id).collect();
        let mut expected = [a.id, b.id];
        expected.sort();
        assert_eq!(ids, expected);
    }

    #[test]
    fn insert_replaces_by_id() {
        let a = grant(0x11);
        let mut set = AuthoritySet::from_iter_canonical([a.clone()]);
        set.insert(a.clone());
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn remove_returns_whether_it_existed() {
        let a = grant(0x11);
        let mut set = AuthoritySet::from_iter_canonical([a.clone()]);
        assert!(set.remove(&a.id));
        assert!(!set.remove(&a.id));
        assert!(set.is_empty());
    }

    #[test]
    fn get_returns_the_stored_grant() {
        let a = grant(0x11);
        let set = AuthoritySet::from_iter_canonical([a.clone()]);
        assert_eq!(set.get(&a.id), Some(&a));
    }

    #[test]
    fn authority_hash_is_order_independent() {
        let a = grant(0x11);
        let b = grant(0x22);
        let s1 = AuthoritySet::from_iter_canonical([a.clone(), b.clone()]);
        let s2 = AuthoritySet::from_iter_canonical([b.clone(), a.clone()]);
        assert_eq!(s1.authority_hash(), s2.authority_hash());
    }

    #[test]
    fn authority_hash_changes_with_members() {
        let a = grant(0x11);
        let b = grant(0x22);
        let s1 = AuthoritySet::from_iter_canonical([a.clone()]);
        let s2 = AuthoritySet::from_iter_canonical([a, b]);
        assert_ne!(s1.authority_hash(), s2.authority_hash());
    }
}
