//! FC-0032 §3 `AuthorityDelta` — the difference between two
//! authority states.
//!
//! Used for delegation, escalation, approval, policy changes, and
//! explanation. A delta is intentionally symmetric — it names
//! both grants that appeared (`added`) and grants that
//! disappeared (`removed`), so a caller can reconstruct one
//! AuthoritySet from the other and the delta.

use serde::{Deserialize, Serialize};

use crate::{
    grant::{Grant, GrantId},
    set::AuthoritySet,
};

/// A structural diff between two [`AuthoritySet`]s.
///
/// `added` = grants present in `after` but not in `before`.
/// `removed` = grants present in `before` but not in `after`.
/// Both sides are indexed by [`GrantId`] — since Grants are
/// content-addressed, "same id" means "identical shape."
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuthorityDelta {
    /// Grants that appeared. Ordered by GrantId ascending.
    #[serde(default)]
    pub added: Vec<Grant>,
    /// Grants that disappeared. Ordered by GrantId ascending.
    #[serde(default)]
    pub removed: Vec<Grant>,
}

impl AuthorityDelta {
    /// Compute the delta from `before` to `after`.
    pub fn between(before: &AuthoritySet, after: &AuthoritySet) -> Self {
        let before_ids: std::collections::BTreeMap<GrantId, &Grant> =
            before.iter().map(|g| (g.id, g)).collect();
        let after_ids: std::collections::BTreeMap<GrantId, &Grant> =
            after.iter().map(|g| (g.id, g)).collect();

        let mut added: Vec<Grant> = after_ids
            .iter()
            .filter(|(id, _)| !before_ids.contains_key(id))
            .map(|(_, g)| (*g).clone())
            .collect();
        added.sort_by_key(|g| g.id);

        let mut removed: Vec<Grant> = before_ids
            .iter()
            .filter(|(id, _)| !after_ids.contains_key(id))
            .map(|(_, g)| (*g).clone())
            .collect();
        removed.sort_by_key(|g| g.id);

        Self { added, removed }
    }

    /// True iff `added` and `removed` are both empty.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }

    /// Total number of changes.
    pub fn len(&self) -> usize {
        self.added.len() + self.removed.len()
    }

    /// Apply this delta to `set` — remove every `removed` grant
    /// and insert every `added` grant. Returns the resulting
    /// AuthoritySet.
    pub fn apply(&self, set: &AuthoritySet) -> AuthoritySet {
        let mut out = set.clone();
        for g in &self.removed {
            out.remove(&g.id);
        }
        for g in &self.added {
            out.insert(g.clone());
        }
        out
    }

    /// True iff this delta strictly *widens* authority — it adds
    /// at least one grant and removes zero. Used by the
    /// delegation-containment check to short-circuit "the child
    /// removes what it delegates" cases.
    pub fn is_pure_addition(&self) -> bool {
        !self.added.is_empty() && self.removed.is_empty()
    }

    /// True iff this delta strictly *narrows* authority — it
    /// removes at least one grant and adds zero.
    pub fn is_pure_removal(&self) -> bool {
        !self.removed.is_empty() && self.added.is_empty()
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

    fn grant(seed: u8) -> Grant {
        GrantBuilder::new()
            .subject(PrincipalSelector::Component { name: "agent".into() })
            .capability(CapabilityId([seed; ENTITY_ID_LEN]))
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
    fn between_identical_sets_is_empty() {
        let a = grant(0x11);
        let s = AuthoritySet::from_iter_canonical([a.clone()]);
        let d = AuthorityDelta::between(&s, &s);
        assert!(d.is_empty());
    }

    #[test]
    fn between_reports_added_and_removed() {
        let a = grant(0x11);
        let b = grant(0x22);
        let c = grant(0x33);
        let before = AuthoritySet::from_iter_canonical([a.clone(), b.clone()]);
        let after = AuthoritySet::from_iter_canonical([b.clone(), c.clone()]);
        let d = AuthorityDelta::between(&before, &after);
        assert_eq!(d.added.len(), 1);
        assert_eq!(d.removed.len(), 1);
        assert_eq!(d.added[0].id, c.id);
        assert_eq!(d.removed[0].id, a.id);
    }

    #[test]
    fn apply_reconstructs_after_from_before() {
        let a = grant(0x11);
        let b = grant(0x22);
        let c = grant(0x33);
        let before = AuthoritySet::from_iter_canonical([a.clone(), b.clone()]);
        let after = AuthoritySet::from_iter_canonical([b.clone(), c.clone()]);
        let d = AuthorityDelta::between(&before, &after);
        let rebuilt = d.apply(&before);
        assert_eq!(rebuilt, after);
    }

    #[test]
    fn pure_addition_and_removal_flags() {
        let a = grant(0x11);
        let b = grant(0x22);
        let before = AuthoritySet::from_iter_canonical([a.clone()]);
        let after = AuthoritySet::from_iter_canonical([a.clone(), b.clone()]);
        let widen = AuthorityDelta::between(&before, &after);
        assert!(widen.is_pure_addition());
        assert!(!widen.is_pure_removal());

        let narrow = AuthorityDelta::between(&after, &before);
        assert!(narrow.is_pure_removal());
        assert!(!narrow.is_pure_addition());
    }
}
