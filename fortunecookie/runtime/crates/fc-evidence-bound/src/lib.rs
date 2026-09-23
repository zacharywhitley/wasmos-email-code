//! FortuneCookie **evidence-bound primitive** — the source-scoped
//! opaque minimum-revision requirement introduced by FC-0033.
//!
//! FC-0033 §7 defines the WIT surface (`fortunecookie:evidence-bounds@0.1.0`)
//! and §26 lists the reference Rust type shapes. This crate mirrors
//! those types, adds the [`EvidenceBounds`] set from §12, and
//! implements the attenuation-monotonic bound composition from §13
//! on top of the source-owned partial-order seam from §14.
//!
//! This crate is intentionally **pure**: no I/O, no networking, no
//! wasmtime, no async. Resolvers and the in-memory cache live in
//! `fc-evidence-resolver`. Backend adapters (Zanzibar, SpiceDB,
//! database-LSN, …) live in their own crates outside this workspace,
//! exactly as FC-0026/FC-0027/FC-0028 bridges do for other external
//! systems.
//!
//! ## Invariants pinned here
//!
//! - **§25 Invariant 2 — no cross-source comparison.** [`Revision`]
//!   values from different [`SourceId`]s are never compared or
//!   collapsed, even if their opaque token bytes coincide. Every
//!   comparison path takes a `&SourceId` alongside the tokens so the
//!   comparator cannot forget which source it is working with.
//! - **§25 Invariant 3 — attenuation is monotonic.** [`EvidenceBounds::compose`]
//!   is the join in the bound lattice: the result dominates each
//!   input under the source-owned comparator. There is no API on this
//!   crate that can *weaken* a bound.
//! - **§25 Invariant 4 — unknown ordering fails closed.** When a
//!   comparator returns [`RevisionOrder::Incomparable`], compose
//!   keeps both bounds in the set. A future resolver satisfying the
//!   set must satisfy both, which the source cannot prove, and the
//!   authorization pipeline returns `INDETERMINATE` (§24). No bound
//!   is ever silently dropped.
//!
//! Invariant 1 (no stale success) and Invariant 5 (unversioned
//! evidence cannot satisfy an at-least bound) belong to the resolver
//! contract and live in `fc-evidence-resolver`. Invariants 6 (cache
//! preserves revision) and 7 (indeterminate never becomes implicit
//! allow) belong to the caching and evaluation layers respectively.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::hash::{Hash, Hasher};

use thiserror::Error;

// ─── Core types (WIT mirrors, FC-0033 §7 / §26) ──────────────────────────

/// Stable identifier for an evidence source.
///
/// The `(namespace, name)` pair addresses one adapter — for example
/// `("tegmentum:iam", "member")` or `("resource-store", "owner")`.
/// FC-0033 §25 Invariant 2 forbids comparing revisions across
/// distinct source ids even when their opaque bytes coincide.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct SourceId {
    /// Source namespace, e.g. `"tegmentum:iam"`.
    pub namespace: String,
    /// Source name inside its namespace, e.g. `"member"`.
    pub name: String,
}

impl SourceId {
    /// Convenience constructor.
    pub fn new(namespace: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            name: name.into(),
        }
    }
}

/// A source-scoped opaque consistency position.
///
/// `token` is bytewise opaque to FortuneCookie (§10). Interpretation
/// (database LSN, MVCC timestamp, Raft index, Zanzibar zookie,
/// SpiceDB ZedToken, signed epoch, hash, version vector, …) is
/// entirely the source adapter's business.
///
/// `PartialEq` / `Eq` on this type is *byte identity*, not
/// consistency-order equality. The trait exists only to key
/// collections; ordering questions go through
/// [`RevisionComparator`].
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Revision {
    /// The source this revision belongs to.
    pub source: SourceId,
    /// Opaque source-defined consistency token.
    pub token: Vec<u8>,
}

impl Revision {
    /// Convenience constructor.
    pub fn new(source: SourceId, token: impl Into<Vec<u8>>) -> Self {
        Self {
            source,
            token: token.into(),
        }
    }
}

impl PartialEq for Revision {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source && self.token == other.token
    }
}

impl Eq for Revision {}

impl Hash for Revision {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.source.hash(state);
        self.token.hash(state);
    }
}

/// How fresh evidence returned to satisfy a query must be
/// (FC-0033 §7).
///
/// `Any` accepts whatever the source currently has, including
/// results from unversioned sources (§20).
///
/// `AtLeast(R)` requires the source to answer from state ≥ R.
/// The source adapter — never FortuneCookie — judges dominance
/// (§10, §14).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Consistency {
    /// The query accepts any freshness, including unversioned
    /// evidence.
    Any,
    /// The query requires evidence at a revision that dominates
    /// this lower bound.
    AtLeast(Revision),
}

/// A request for one piece of evidence (FC-0033 §7).
///
/// `namespace` + `name` name the fact (for example
/// `("tegmentum:iam", "member")`); `arguments` is the
/// source-defined encoding of the fact's parameters (for example
/// a CBOR record `{subject: alice, project: project-x}`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvidenceQuery {
    /// Query namespace — routes to a registered source adapter.
    pub namespace: String,
    /// Query name inside the namespace.
    pub name: String,
    /// Source-defined argument encoding.
    pub arguments: Vec<u8>,
    /// Freshness requirement the resolver must honour.
    pub consistency: Consistency,
}

/// A resolved fact plus the consistency position it represents
/// (FC-0033 §7).
///
/// `revision = None` marks an unversioned answer (§20). Such an
/// answer can only satisfy [`Consistency::Any`]; it can never
/// satisfy [`Consistency::AtLeast`] (§25 Invariant 5, enforced by
/// the resolver contract in `fc-evidence-resolver`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    /// Source-defined value bytes.
    pub value: Vec<u8>,
    /// Consistency position this answer represents, or `None` for
    /// an unversioned answer.
    pub revision: Option<Revision>,
}

/// Why a resolver could not satisfy a query (FC-0033 §7).
///
/// `InsufficientFreshness { observed }` MUST be used when the
/// source has an answer but only at a revision that does not
/// dominate the requested bound. The optional `observed` gives
/// orchestration (FC-0029) a hint about how far behind the
/// source is; FortuneCookie itself MUST NOT act on it beyond
/// returning `INDETERMINATE` (§16, §24).
///
/// `UnsupportedConsistency` MUST be returned by an unversioned
/// source when the caller asked for [`Consistency::AtLeast`] (§20).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnavailableReason {
    /// The source itself could not be reached.
    SourceUnavailable,
    /// Source responded but only with evidence older than the
    /// requested bound. `observed` is optional — a source that
    /// declines to reveal its current position may omit it.
    InsufficientFreshness {
        /// Revision the source currently has for this query, if
        /// the source is willing to disclose it.
        observed: Option<Revision>,
    },
    /// The source does not support the requested consistency
    /// mode. Unversioned sources return this for any
    /// `AtLeast` request (§20).
    UnsupportedConsistency,
    /// The source timed out.
    Timeout,
    /// The query itself was malformed.
    InvalidRequest,
}

/// Terminal result of a resolver invocation (FC-0033 §7).
///
/// A resolver MUST NOT satisfy [`Consistency::AtLeast`] with
/// evidence known to precede the requested bound (§9,
/// §25 Invariant 1). A resolver that cannot prove domination MUST
/// return [`Resolution::Unavailable`], never [`Resolution::Resolved`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// The resolver produced an answer that satisfies the query.
    Resolved(Evidence),
    /// The resolver could not satisfy the query; see the reason.
    Unavailable(UnavailableReason),
}

// ─── Partial-order seam (FC-0033 §14) ────────────────────────────────────

/// Ordering of two revisions belonging to the same source.
///
/// FC-0033 §14 pins that revision orderings are partial: some
/// sources' revisions form a total order (a database LSN, a Raft
/// index), others don't (version vectors). A comparator that
/// cannot establish domination MUST return
/// [`RevisionOrder::Incomparable`] — never guess (§25 Invariant 4).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RevisionOrder {
    /// `a < b`.
    Before,
    /// `a == b` in the consistency order (byte equality is
    /// a sufficient but not necessary condition).
    Equal,
    /// `a > b`.
    After,
    /// The source cannot establish either direction. Handled
    /// fail-closed downstream.
    Incomparable,
}

/// Source-owned revision-order oracle (FC-0033 §10, §14).
///
/// FortuneCookie MUST NOT implement revision comparison itself.
/// Every code path that needs to order two revisions consults a
/// `RevisionComparator` supplied by the caller and typically
/// backed by a source-side adapter.
///
/// The `&SourceId` argument is not redundant — it lets a single
/// comparator instance route to the correct per-source
/// comparison rule (§25 Invariant 2). A comparator asked to
/// compare tokens from two different sources MUST return
/// [`RevisionOrder::Incomparable`].
pub trait RevisionComparator {
    /// Compare two opaque tokens, both belonging to `source`.
    /// Returns [`RevisionOrder::Incomparable`] when the source
    /// cannot establish either direction.
    fn compare(&self, source: &SourceId, a: &[u8], b: &[u8]) -> RevisionOrder;
}

impl<F> RevisionComparator for F
where
    F: Fn(&SourceId, &[u8], &[u8]) -> RevisionOrder,
{
    fn compare(&self, source: &SourceId, a: &[u8], b: &[u8]) -> RevisionOrder {
        (self)(source, a, b)
    }
}

// ─── Bound set (FC-0033 §12) ─────────────────────────────────────────────

/// A vector of independent source-specific lower bounds.
///
/// FC-0033 §12 pins that this is *not* a vector clock: no
/// cross-source causal inference. It is a set of independent
/// `AtLeast` requirements. Satisfying the set means satisfying
/// each element under its own source's comparator.
///
/// Multiple bounds for the same source may coexist when the
/// comparator returns [`RevisionOrder::Incomparable`] on them
/// (§25 Invariant 4). Composition never silently drops a bound.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EvidenceBounds {
    /// Invariant: no element is strictly dominated by another
    /// element in this vector under the comparator used at
    /// insertion time. Bytewise duplicates are collapsed.
    entries: Vec<Revision>,
}

/// Result of [`EvidenceBounds::dominates`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Dominance {
    /// Every bound in the other set is dominated by some bound in
    /// this set.
    Dominates,
    /// Some bound in the other set is provably not dominated.
    NotDominates,
    /// Domination cannot be established because the comparator
    /// returned [`RevisionOrder::Incomparable`] on some pair.
    /// FC-0033 §25 Invariant 4 says the calling policy path
    /// treats this as a not-satisfied bound.
    Indeterminate,
}

/// Errors from bound-set operations.
#[derive(Debug, Error)]
pub enum BoundError {
    /// A caller-supplied bound belonged to a source other than
    /// what an operation expected. Never surfaces from the
    /// public API today; reserved so future operations can
    /// signal misuse without a breaking change.
    #[error("bound belongs to source {actual:?}, expected {expected:?}")]
    SourceMismatch {
        /// Source id of the offending bound.
        actual: SourceId,
        /// Source id the operation was expecting.
        expected: SourceId,
    },
}

impl EvidenceBounds {
    /// The empty bound set — nothing is required.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Build a bound set from an iterator, normalising via the
    /// comparator so that no element is strictly dominated by
    /// another (§13 — the join always dominates each input).
    pub fn from_iter_with<I>(items: I, cmp: &dyn RevisionComparator) -> Self
    where
        I: IntoIterator<Item = Revision>,
    {
        let mut out = Self::empty();
        for r in items {
            out.insert(r, cmp);
        }
        out
    }

    /// Iterate the bounds in insertion order (after normalisation).
    pub fn iter(&self) -> impl Iterator<Item = &Revision> {
        self.entries.iter()
    }

    /// Number of bounds retained after normalisation.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Add a bound, normalising against the current contents.
    ///
    /// Behaviour under the comparator, per FC-0033 §13 + §25
    /// Invariant 3 + §25 Invariant 4:
    ///
    /// | Existing bound `e` for the same source vs. new `r` | Result                          |
    /// |----------------------------------------------------|---------------------------------|
    /// | `e == r` (byte identity)                           | no-op                           |
    /// | comparator says `Equal`                            | no-op (keep `e`, drop `r`)      |
    /// | comparator says `Before` (i.e. `e < r`)            | replace `e` with `r`            |
    /// | comparator says `After`  (i.e. `e > r`)            | drop `r`, keep `e` (never weaken) |
    /// | comparator says `Incomparable`                     | keep both                       |
    ///
    /// Bounds for a different source are always kept alongside —
    /// §25 Invariant 2 forbids cross-source comparison.
    pub fn insert(&mut self, r: Revision, cmp: &dyn RevisionComparator) {
        // Walk existing entries; a strictly-dominating existing
        // entry means we drop `r`; strictly-dominated existing
        // entries are removed to be replaced by `r`.
        let mut dominated_by_existing = false;
        let mut to_remove: Vec<usize> = Vec::new();
        for (idx, existing) in self.entries.iter().enumerate() {
            if existing.source != r.source {
                continue;
            }
            if existing.token == r.token {
                // Byte-identical — a no-op, and we're done.
                return;
            }
            match cmp.compare(&r.source, &existing.token, &r.token) {
                RevisionOrder::Equal => {
                    // Semantically equal; keep the existing entry.
                    return;
                }
                RevisionOrder::After => {
                    // existing > r, so `r` would weaken. Drop `r`.
                    dominated_by_existing = true;
                    break;
                }
                RevisionOrder::Before => {
                    // existing < r, so `r` strengthens. Mark for
                    // removal and keep scanning — a later existing
                    // entry may still dominate `r`.
                    to_remove.push(idx);
                }
                RevisionOrder::Incomparable => {
                    // Neither dominates the other; keep both.
                    // §25 Invariant 4 — never silently drop.
                }
            }
        }
        if dominated_by_existing {
            return;
        }
        // Remove dominated entries from the end so indices stay
        // valid mid-loop.
        for idx in to_remove.into_iter().rev() {
            self.entries.remove(idx);
        }
        self.entries.push(r);
    }

    /// Compose two bound sets — the join in the bound lattice
    /// (FC-0033 §13). The result dominates each input under the
    /// comparator; incomparable bounds are preserved (§25
    /// Invariant 4).
    ///
    /// This is the *attenuation-monotonic* combinator: a delegate
    /// composing new bounds with an inherited set may strengthen
    /// but can never weaken the inherited requirement.
    pub fn compose(a: &Self, b: &Self, cmp: &dyn RevisionComparator) -> Self {
        let mut out = a.clone();
        for r in b.entries.iter().cloned() {
            out.insert(r, cmp);
        }
        out
    }

    /// Whether `self` dominates `other`: every bound in `other`
    /// is dominated by some bound in `self` for the same source
    /// under the comparator. Returns [`Dominance::Indeterminate`]
    /// if the comparator can't decide any decisive pair
    /// (§25 Invariant 4).
    pub fn dominates(&self, other: &Self, cmp: &dyn RevisionComparator) -> Dominance {
        let mut ever_indeterminate = false;
        'outer: for needed in other.entries.iter() {
            // Find any element of `self` for the same source that
            // dominates `needed`.
            let mut saw_incomparable_for_source = false;
            for have in self.entries.iter().filter(|h| h.source == needed.source) {
                if have.token == needed.token {
                    continue 'outer;
                }
                match cmp.compare(&needed.source, &have.token, &needed.token) {
                    RevisionOrder::Equal | RevisionOrder::After => continue 'outer,
                    RevisionOrder::Before => {
                        // This element is strictly weaker; keep
                        // looking for a stronger one.
                    }
                    RevisionOrder::Incomparable => {
                        saw_incomparable_for_source = true;
                    }
                }
            }
            if saw_incomparable_for_source {
                ever_indeterminate = true;
            } else {
                return Dominance::NotDominates;
            }
        }
        if ever_indeterminate {
            Dominance::Indeterminate
        } else {
            Dominance::Dominates
        }
    }
}

// ─── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// A totally-ordered numeric comparator — for one specific
    /// source, tokens are big-endian u64 and compare as u64s.
    /// Any other source returns Incomparable.
    struct NumericComparator {
        source: SourceId,
    }

    impl RevisionComparator for NumericComparator {
        fn compare(&self, source: &SourceId, a: &[u8], b: &[u8]) -> RevisionOrder {
            if source != &self.source {
                return RevisionOrder::Incomparable;
            }
            fn to_u64(bytes: &[u8]) -> Option<u64> {
                if bytes.len() != 8 {
                    return None;
                }
                let mut buf = [0u8; 8];
                buf.copy_from_slice(bytes);
                Some(u64::from_be_bytes(buf))
            }
            match (to_u64(a), to_u64(b)) {
                (Some(x), Some(y)) if x < y => RevisionOrder::Before,
                (Some(x), Some(y)) if x > y => RevisionOrder::After,
                (Some(_), Some(_)) => RevisionOrder::Equal,
                _ => RevisionOrder::Incomparable,
            }
        }
    }

    /// A comparator that always reports incomparable — models a
    /// version-vector style source that cannot totally order
    /// arbitrary token pairs.
    struct IncomparableComparator;
    impl RevisionComparator for IncomparableComparator {
        fn compare(&self, _s: &SourceId, _a: &[u8], _b: &[u8]) -> RevisionOrder {
            RevisionOrder::Incomparable
        }
    }

    fn iam() -> SourceId {
        SourceId::new("tegmentum:iam", "member")
    }

    fn rs() -> SourceId {
        SourceId::new("resource-store", "owner")
    }

    fn rev(source: SourceId, n: u64) -> Revision {
        Revision::new(source, n.to_be_bytes().to_vec())
    }

    // ─── Basic types ────────────────────────────────────────────────

    #[test]
    fn source_id_and_revision_have_byte_identity_equality() {
        let a = rev(iam(), 100);
        let b = rev(iam(), 100);
        let c = rev(iam(), 101);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn revision_from_different_source_never_equal_even_with_same_token() {
        let a = rev(iam(), 100);
        let b = rev(rs(), 100);
        assert_ne!(a, b, "invariant 2 — cross-source tokens are distinct");
    }

    // ─── Invariant 2 — no cross-source comparison ──────────────────

    #[test]
    fn insert_keeps_same_token_from_different_sources_side_by_side() {
        // Even though NumericComparator would say "Equal" if given
        // the same source, we're inserting bounds from DIFFERENT
        // sources — invariant 2 says never compare them at all,
        // and the set MUST retain both.
        let cmp = NumericComparator { source: iam() };
        let mut bounds = EvidenceBounds::empty();
        bounds.insert(rev(iam(), 100), &cmp);
        bounds.insert(rev(rs(), 100), &cmp);
        assert_eq!(bounds.len(), 2);
    }

    // ─── Invariant 3 — attenuation is monotonic ────────────────────

    #[test]
    fn compose_produces_max_per_source_when_totally_ordered() {
        // FC-0033 §13: IAM >= R100 composed with IAM >= R120
        // becomes IAM >= max(R100, R120) = R120.
        let cmp = NumericComparator { source: iam() };
        let base = EvidenceBounds::from_iter_with([rev(iam(), 100)], &cmp);
        let delta = EvidenceBounds::from_iter_with([rev(iam(), 120)], &cmp);
        let joined = EvidenceBounds::compose(&base, &delta, &cmp);
        assert_eq!(joined.len(), 1);
        let only: &Revision = joined.iter().next().unwrap();
        assert_eq!(only, &rev(iam(), 120));
    }

    #[test]
    fn compose_never_weakens_regardless_of_order() {
        // §13: a delegate MUST NOT weaken. Composing base=R120
        // with delta=R100 must still yield R120 — the delta is
        // dropped because it would weaken.
        let cmp = NumericComparator { source: iam() };
        let base = EvidenceBounds::from_iter_with([rev(iam(), 120)], &cmp);
        let delta = EvidenceBounds::from_iter_with([rev(iam(), 100)], &cmp);
        let joined = EvidenceBounds::compose(&base, &delta, &cmp);
        assert_eq!(joined.len(), 1);
        assert_eq!(joined.iter().next().unwrap(), &rev(iam(), 120));
    }

    #[test]
    fn compose_of_a_and_b_always_dominates_each_input() {
        // Monotonic-join sanity: for any (a, b), compose(a, b)
        // dominates both. Uses a totally-ordered source so
        // Dominance::Dominates is achievable.
        let cmp = NumericComparator { source: iam() };
        let a = EvidenceBounds::from_iter_with([rev(iam(), 50), rev(rs(), 7)], &cmp);
        let b = EvidenceBounds::from_iter_with([rev(iam(), 200), rev(rs(), 3)], &cmp);
        let joined = EvidenceBounds::compose(&a, &b, &cmp);
        // With Numeric only for iam(), rs() bounds are
        // Incomparable and both are kept in joined.
        assert!(matches!(
            joined.dominates(&a, &cmp),
            Dominance::Dominates | Dominance::Indeterminate
        ));
        assert!(matches!(
            joined.dominates(&b, &cmp),
            Dominance::Dominates | Dominance::Indeterminate
        ));
    }

    // ─── Invariant 4 — unknown ordering fails closed ───────────────

    #[test]
    fn insert_keeps_both_when_comparator_says_incomparable() {
        // Two bounds for the same source, neither dominating the
        // other: both must be retained. §25 Invariant 4.
        let cmp = IncomparableComparator;
        let mut bounds = EvidenceBounds::empty();
        bounds.insert(rev(iam(), 100), &cmp);
        bounds.insert(rev(iam(), 120), &cmp);
        assert_eq!(bounds.len(), 2);
    }

    #[test]
    fn dominates_reports_indeterminate_when_comparator_cannot_decide() {
        let cmp = IncomparableComparator;
        let a = EvidenceBounds::from_iter_with([rev(iam(), 100)], &cmp);
        // `b` needs iam@200 satisfied. `a` has iam@100, comparator
        // says incomparable — neither Dominates nor NotDominates
        // is provable.
        let b = EvidenceBounds::from_iter_with([rev(iam(), 200)], &cmp);
        assert_eq!(a.dominates(&b, &cmp), Dominance::Indeterminate);
    }

    #[test]
    fn dominates_reports_not_dominates_when_source_missing_entirely() {
        let cmp = NumericComparator { source: iam() };
        let empty = EvidenceBounds::empty();
        let need_iam = EvidenceBounds::from_iter_with([rev(iam(), 100)], &cmp);
        // No entry for iam() in `empty`, so no possible
        // dominating element — provably NotDominates, not
        // Indeterminate.
        assert_eq!(empty.dominates(&need_iam, &cmp), Dominance::NotDominates);
    }

    // ─── Insert edge cases ─────────────────────────────────────────

    #[test]
    fn insert_byte_identical_is_noop() {
        let cmp = NumericComparator { source: iam() };
        let mut bounds = EvidenceBounds::empty();
        bounds.insert(rev(iam(), 100), &cmp);
        bounds.insert(rev(iam(), 100), &cmp);
        assert_eq!(bounds.len(), 1);
    }

    #[test]
    fn insert_semantically_equal_is_noop_even_if_bytes_differ() {
        // Under NumericComparator with iam(), two big-endian
        // encodings of 100 are byte-identical, so we build a
        // comparator that treats different tokens as Equal to
        // model a source whose canonical form isn't unique.
        struct AlwaysEqual;
        impl RevisionComparator for AlwaysEqual {
            fn compare(&self, _s: &SourceId, _a: &[u8], _b: &[u8]) -> RevisionOrder {
                RevisionOrder::Equal
            }
        }
        let cmp = AlwaysEqual;
        let mut bounds = EvidenceBounds::empty();
        bounds.insert(Revision::new(iam(), vec![0x01]), &cmp);
        bounds.insert(Revision::new(iam(), vec![0x02]), &cmp);
        assert_eq!(bounds.len(), 1);
    }

    #[test]
    fn insert_replaces_strictly_dominated_existing_entries() {
        let cmp = NumericComparator { source: iam() };
        let mut bounds = EvidenceBounds::empty();
        bounds.insert(rev(iam(), 50), &cmp);
        bounds.insert(rev(iam(), 200), &cmp);
        // The 50 entry must be gone; only the 200 remains.
        assert_eq!(bounds.len(), 1);
        assert_eq!(bounds.iter().next().unwrap(), &rev(iam(), 200));
    }

    #[test]
    fn insert_of_weaker_after_stronger_keeps_stronger() {
        let cmp = NumericComparator { source: iam() };
        let mut bounds = EvidenceBounds::empty();
        bounds.insert(rev(iam(), 200), &cmp);
        bounds.insert(rev(iam(), 50), &cmp);
        assert_eq!(bounds.len(), 1);
        assert_eq!(bounds.iter().next().unwrap(), &rev(iam(), 200));
    }

    // ─── Empty / trivial cases ─────────────────────────────────────

    #[test]
    fn empty_bounds_are_dominated_by_anything() {
        let cmp = IncomparableComparator;
        let anything = EvidenceBounds::from_iter_with(
            [rev(iam(), 100), rev(rs(), 5)],
            &NumericComparator { source: iam() },
        );
        // Every bound in `empty` (there are none) is trivially
        // dominated — vacuous truth.
        assert_eq!(anything.dominates(&EvidenceBounds::empty(), &cmp), Dominance::Dominates);
    }

    #[test]
    fn compose_with_empty_is_identity() {
        let cmp = NumericComparator { source: iam() };
        let a = EvidenceBounds::from_iter_with([rev(iam(), 100)], &cmp);
        let joined = EvidenceBounds::compose(&a, &EvidenceBounds::empty(), &cmp);
        assert_eq!(joined, a);
        let joined2 = EvidenceBounds::compose(&EvidenceBounds::empty(), &a, &cmp);
        assert_eq!(joined2, a);
    }

    // ─── Resolution + Consistency + Query smoke tests ──────────────

    #[test]
    fn consistency_any_and_at_least_are_distinct() {
        let r = rev(iam(), 100);
        assert_ne!(Consistency::Any, Consistency::AtLeast(r.clone()));
        assert_eq!(
            Consistency::AtLeast(r.clone()),
            Consistency::AtLeast(r.clone())
        );
    }

    #[test]
    fn resolution_variants_are_distinct() {
        let r = Resolution::Resolved(Evidence {
            value: vec![1, 2, 3],
            revision: Some(rev(iam(), 100)),
        });
        let u = Resolution::Unavailable(UnavailableReason::UnsupportedConsistency);
        assert_ne!(r, u);
    }

    #[test]
    fn unavailable_reason_carries_optional_observed() {
        let with = UnavailableReason::InsufficientFreshness {
            observed: Some(rev(iam(), 90)),
        };
        let without = UnavailableReason::InsufficientFreshness { observed: None };
        assert_ne!(with, without);
    }

    #[test]
    fn closure_can_be_used_as_a_revision_comparator() {
        // Ensure the blanket Fn impl actually threads through.
        let cmp = |_source: &SourceId, _a: &[u8], _b: &[u8]| RevisionOrder::Equal;
        let mut bounds = EvidenceBounds::empty();
        bounds.insert(rev(iam(), 1), &cmp);
        bounds.insert(rev(iam(), 2), &cmp);
        assert_eq!(bounds.len(), 1);
    }
}
