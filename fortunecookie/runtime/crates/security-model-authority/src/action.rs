//! FC-0032 §3 `Action` — the semantic operation a capability
//! provides.
//!
//! `Action` is deliberately a thin newtype around `String`. The
//! FC-0031 substrate already interns capability operations into a
//! stable `CapabilityId` (16-byte truncated SHA-256); a Grant that
//! names an action carries the operation text so a human can read
//! it AND — indirectly through the model — the id it maps to. A
//! caller who has a compiled model resolves an `Action` to a
//! `CapabilityId` via `CompiledModel::capability_id`.

use serde::{Deserialize, Serialize};

/// A single WIT-canonical action string, e.g.
/// `"github.repository.merge"`. The action is not necessarily a
/// well-known `namespace:package/interface.method@version` form —
/// FC-0032 §3 lists dotted-lowercase examples. The type accepts
/// either shape; grounding to a `CapabilityId` is a lookup, not a
/// syntactic check.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Action(pub String);

impl Action {
    /// Construct an `Action` from anything that can convert to
    /// `String`.
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// The action text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for Action {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

impl From<String> for Action {
    fn from(s: String) -> Self {
        Self(s)
    }
}

/// A canonical set of actions. Backed by a `BTreeSet` so the
/// serialised form is order-independent — two `ActionSet`s with
/// the same members always hash to the same bytes when the whole
/// Grant is canonicalised.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ActionSet(pub std::collections::BTreeSet<Action>);

impl ActionSet {
    /// Empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build an `ActionSet` from any iterable of items that
    /// convert into an `Action` (accepts `&str`, `String`, or
    /// `Action`).
    pub fn from_iter_impl<I, T>(items: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<Action>,
    {
        Self(items.into_iter().map(Into::into).collect())
    }

    /// Number of actions in the set.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// True iff the set is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// True iff the set contains `action`.
    pub fn contains(&self, action: &Action) -> bool {
        self.0.contains(action)
    }

    /// Iterate over actions in canonical (sorted) order.
    pub fn iter(&self) -> impl Iterator<Item = &Action> {
        self.0.iter()
    }

    /// Union with another set.
    pub fn union(&self, other: &Self) -> Self {
        let mut out = self.0.clone();
        out.extend(other.0.iter().cloned());
        Self(out)
    }

    /// Set difference — actions in `self` that are not in `other`.
    pub fn difference(&self, other: &Self) -> Self {
        Self(self.0.difference(&other.0).cloned().collect())
    }

    /// True iff every action in `self` is also in `other`.
    pub fn is_subset_of(&self, other: &Self) -> bool {
        self.0.is_subset(&other.0)
    }
}

impl<T: Into<Action>> FromIterator<T> for ActionSet {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        Self::from_iter_impl(iter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_display_roundtrips_via_from_str() {
        let a = Action::from("github.repository.merge");
        assert_eq!(a.to_string(), "github.repository.merge");
        assert_eq!(a.as_str(), "github.repository.merge");
    }

    #[test]
    fn action_set_from_iter_dedups() {
        let s: ActionSet = ["read", "write", "read"].into_iter().collect();
        assert_eq!(s.len(), 2);
        assert!(s.contains(&Action::from("read")));
        assert!(s.contains(&Action::from("write")));
    }

    #[test]
    fn action_set_canonical_order_is_sorted() {
        let a: ActionSet = ["z", "a", "m"].into_iter().collect();
        let names: Vec<&str> = a.iter().map(|a| a.as_str()).collect();
        assert_eq!(names, vec!["a", "m", "z"]);
    }

    #[test]
    fn action_set_subset_check() {
        let a: ActionSet = ["read", "write"].into_iter().collect();
        let b: ActionSet = ["read"].into_iter().collect();
        assert!(b.is_subset_of(&a));
        assert!(!a.is_subset_of(&b));
    }

    #[test]
    fn action_set_union_and_difference() {
        let a: ActionSet = ["read", "write"].into_iter().collect();
        let b: ActionSet = ["write", "merge"].into_iter().collect();
        let u = a.union(&b);
        assert_eq!(u.len(), 3);
        let d = a.difference(&b);
        assert_eq!(d.len(), 1);
        assert!(d.contains(&Action::from("read")));
    }
}
