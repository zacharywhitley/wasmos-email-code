//! FortuneCookie **evidence resolver** — the sync trait that
//! backends implement to satisfy FC-0033 [`EvidenceQuery`]s, plus
//! reference building blocks that let the invariants be
//! demonstrated end-to-end:
//!
//! - [`UnversionedResolver`] wraps an existing attribute source
//!   that has no notion of a consistency position, so it stays
//!   usable for policies that only ask for `Consistency::Any`
//!   (FC-0033 §11, §20). Any `AtLeast` request is refused with
//!   [`UnavailableReason::UnsupportedConsistency`] — never
//!   satisfied by fabricating a revision (§20).
//!
//! - [`InMemoryEvidenceCache`] is a bytewise cache keyed by
//!   `(namespace, name, arguments)` that preserves each stored
//!   entry's [`Revision`] verbatim (FC-0033 §19, §25 Invariant 6)
//!   and answers `AtLeast(R)` only when the stored entry's
//!   revision dominates R under a supplied
//!   [`RevisionComparator`].
//!
//! - [`InMemoryEvidenceSource`] (Slice 2) is the *controlled
//!   resolver* FC-0033 §27 calls for: a versioned in-memory
//!   backend with a monotonic head, per-key history, and full
//!   `at-least(R)` semantics honouring [`UnavailableReason::InsufficientFreshness`]
//!   (§25 Invariant 1).
//!
//! - [`CachingResolver`] (Slice 2) puts an [`InMemoryEvidenceCache`]
//!   in front of any inner [`EvidenceResolver`] so a stale cache
//!   entry falls through to the source rather than being served
//!   as fresh (§19 + §25 Invariant 1 composed).
//!
//! ## Invariants pinned here
//!
//! - **§25 Invariant 1 — no stale success.** Neither the cache
//!   nor [`InMemoryEvidenceSource::resolve`] returns
//!   [`Resolution::Resolved`] with a revision that does not
//!   strictly dominate a requested `at-least(R)` bound. See
//!   [`InMemoryEvidenceCache::lookup`] and [`source`].
//! - **§25 Invariant 2 — no cross-source comparison.**
//!   [`InMemoryEvidenceSource`] refuses `at-least(R)` requests
//!   whose `R.source` is not its own with
//!   [`UnavailableReason::InvalidRequest`].
//! - **§25 Invariant 5 — unversioned evidence cannot satisfy a
//!   bound.** [`UnversionedResolver`] always returns
//!   `UnsupportedConsistency` for `AtLeast`.
//! - **§25 Invariant 6 — cache entries preserve revision.**
//!   Nothing on this crate ever writes back a stored [`Evidence`]
//!   with its `revision` field stripped or altered.
//!
//! Consumers wire in over [`EvidenceResolver`]; concrete backend
//! adapters (Zanzibar, SpiceDB, database-LSN, HTTP-fronted
//! attribute stores, …) live in their own crates outside this
//! workspace, exactly as FC-0026/FC-0027/FC-0028 bridges do for
//! other external systems.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::Mutex;

use fc_evidence_bound::{
    Consistency, Evidence, EvidenceQuery, Resolution, RevisionComparator, RevisionOrder,
    UnavailableReason,
};

// Re-export the crate we build on so callers depending on
// `fc-evidence-resolver` don't also need to add `fc-evidence-bound`
// to their dependency list to name the shared types.
pub use fc_evidence_bound;

pub mod caching;
pub mod source;

pub use caching::CachingResolver;
pub use source::{InMemoryEvidenceSource, WriteError};

// ─── Resolver contract (FC-0033 §9 + §10) ────────────────────────────────

/// The single verb every [`EvidenceQuery`] flows through.
///
/// Mirror of the WIT interface
/// `fortunecookie:evidence-bounds@0.1.0/evidence-source.resolve`
/// (FC-0033 §7). Sync at the WIT level; async adapters wrap this
/// with their own runtime.
///
/// Implementers MUST honour FC-0033 §9:
///
/// - Never return [`Resolution::Resolved`] with an
///   [`Evidence::revision`] that is known to precede the requested
///   `at-least(R)` bound (§25 Invariant 1).
/// - Return [`UnavailableReason::UnsupportedConsistency`] when the
///   backend has no notion of a consistency position and the
///   query asked for [`Consistency::AtLeast`] (§20,
///   §25 Invariant 5).
/// - Never synthesize a revision on behalf of an unversioned
///   source (§20).
pub trait EvidenceResolver {
    /// Resolve one query. See the trait docs for the invariants
    /// implementations MUST enforce.
    fn resolve(&self, query: &EvidenceQuery) -> Resolution;
}

// ─── Unversioned-source adapter (FC-0033 §11 + §20) ──────────────────────

/// Adapter for an attribute source that does not track a
/// consistency position — a legacy directory, a static config
/// file, a plain HTTP endpoint that always returns "the current
/// value" without a version.
///
/// The caller supplies a fetch closure that produces the raw
/// answer bytes for a query, or `None` if the query is unknown.
/// The adapter wraps that answer as [`Evidence`] with
/// [`Evidence::revision`] set to `None`, matching FC-0033 §20:
/// unversioned answers may satisfy [`Consistency::Any`] but not
/// [`Consistency::AtLeast`].
///
/// This gives policies that only need `Any` a migration path
/// without forcing the underlying source to grow a revision
/// model first (FC-0033 §11).
pub struct UnversionedResolver<F>
where
    F: Fn(&EvidenceQuery) -> Option<Vec<u8>> + Send + Sync,
{
    fetch: F,
}

impl<F> UnversionedResolver<F>
where
    F: Fn(&EvidenceQuery) -> Option<Vec<u8>> + Send + Sync,
{
    /// Wrap a fetch closure that has no notion of a revision.
    /// Returning `None` from the closure surfaces as
    /// [`UnavailableReason::SourceUnavailable`].
    pub fn new(fetch: F) -> Self {
        Self { fetch }
    }
}

impl<F> EvidenceResolver for UnversionedResolver<F>
where
    F: Fn(&EvidenceQuery) -> Option<Vec<u8>> + Send + Sync,
{
    fn resolve(&self, query: &EvidenceQuery) -> Resolution {
        // §20 + §25 Invariant 5: `AtLeast` can never be satisfied
        // by an unversioned source. Refuse before even calling
        // the fetch closure so an implementer cannot accidentally
        // return `Resolved` for a bounded query.
        if matches!(query.consistency, Consistency::AtLeast(_)) {
            return Resolution::Unavailable(UnavailableReason::UnsupportedConsistency);
        }
        match (self.fetch)(query) {
            Some(value) => Resolution::Resolved(Evidence {
                value,
                revision: None,
            }),
            None => Resolution::Unavailable(UnavailableReason::SourceUnavailable),
        }
    }
}

// ─── Revision-preserving cache (FC-0033 §19 + §25 Invariants 1, 6) ───────

/// Key under which cached evidence is stored. FC-0033 §19 requires
/// that a cache entry retains its source and revision alongside
/// the value; the key is the query identity (namespace + name +
/// arguments) without the freshness requirement, because a single
/// stored entry may answer many queries with different
/// consistency modes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    namespace: String,
    name: String,
    arguments: Vec<u8>,
}

impl CacheKey {
    fn from_query(q: &EvidenceQuery) -> Self {
        Self {
            namespace: q.namespace.clone(),
            name: q.name.clone(),
            arguments: q.arguments.clone(),
        }
    }
}

/// One entry in [`InMemoryEvidenceCache`]. The stored [`Evidence`]
/// carries its own `revision`; this struct only exists so tests
/// and future maintenance can extend it without a breaking
/// change.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CacheEntry {
    evidence: Evidence,
}

/// Bytewise in-memory cache honouring FC-0033 §19.
///
/// Entries preserve their [`Revision`] verbatim
/// (§25 Invariant 6). Lookups against [`Consistency::AtLeast`]
/// consult a supplied [`RevisionComparator`] and refuse to return
/// a stored entry whose revision does not strictly dominate the
/// requested bound (§25 Invariant 1). The cache never synthesises
/// a revision.
///
/// Concurrency: internal state lives behind a [`Mutex`] because
/// nothing on the reference resolver path today needs a lock-free
/// implementation. Downstream backends that already have
/// sharded/concurrent caches should implement their own storage
/// against [`EvidenceResolver`].
#[derive(Default)]
pub struct InMemoryEvidenceCache {
    // Multiple entries under the same key can coexist when they
    // come from the same source but incomparable revisions — the
    // cache MUST NOT drop either (§25 Invariant 4).
    inner: Mutex<HashMap<CacheKey, Vec<CacheEntry>>>,
}

impl InMemoryEvidenceCache {
    /// Construct an empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Store an [`Evidence`] answer to a query.
    ///
    /// The `Evidence`'s `revision` is preserved verbatim
    /// (§25 Invariant 6). Storing an entry whose revision
    /// strictly dominates an already-cached one under `cmp`
    /// evicts the dominated entry. Byte-identical revisions
    /// replace in place. Incomparable revisions coexist
    /// (§25 Invariant 4).
    ///
    /// Storing an unversioned entry (`revision = None`) coexists
    /// with any versioned entry for the same key — the unversioned
    /// one can only be returned in response to
    /// [`Consistency::Any`] and never affects an `AtLeast` query
    /// (§20 / §25 Invariant 5).
    pub fn put(&self, query: &EvidenceQuery, evidence: Evidence, cmp: &dyn RevisionComparator) {
        let key = CacheKey::from_query(query);
        let mut guard = self.inner.lock().expect("cache mutex poisoned");
        let bucket = guard.entry(key).or_default();
        // Handle the unversioned case first — never compared to
        // any other entry.
        let Some(new_rev) = evidence.revision.as_ref() else {
            for existing in bucket.iter_mut() {
                if existing.evidence.revision.is_none() {
                    *existing = CacheEntry {
                        evidence: evidence.clone(),
                    };
                    return;
                }
            }
            bucket.push(CacheEntry { evidence });
            return;
        };
        // Versioned entry: find dominated / equal / dominating.
        let mut dominated_by_existing = false;
        let mut to_remove: Vec<usize> = Vec::new();
        for (idx, existing) in bucket.iter().enumerate() {
            let Some(existing_rev) = existing.evidence.revision.as_ref() else {
                // Unversioned entry — orthogonal, keep both.
                continue;
            };
            if existing_rev.source != new_rev.source {
                // Cross-source coexistence — §25 Invariant 2.
                continue;
            }
            if existing_rev.token == new_rev.token {
                to_remove.push(idx);
                continue;
            }
            match cmp.compare(&new_rev.source, &existing_rev.token, &new_rev.token) {
                RevisionOrder::Equal => {
                    // Semantically equal — replace the existing
                    // entry with the new one (fresher wire form).
                    to_remove.push(idx);
                }
                RevisionOrder::Before => {
                    // existing < new: dominated, evict.
                    to_remove.push(idx);
                }
                RevisionOrder::After => {
                    // existing > new: the incoming entry would
                    // be a strictly weaker snapshot. Keep the
                    // stronger existing entry.
                    dominated_by_existing = true;
                    break;
                }
                RevisionOrder::Incomparable => {
                    // Coexist — never silently drop
                    // (§25 Invariant 4).
                }
            }
        }
        if dominated_by_existing {
            return;
        }
        for idx in to_remove.into_iter().rev() {
            bucket.remove(idx);
        }
        bucket.push(CacheEntry { evidence });
    }

    /// Look up cached evidence for a query.
    ///
    /// For [`Consistency::Any`], returns any versioned entry when
    /// one exists (preferred) and otherwise the most recent
    /// unversioned entry.
    ///
    /// For [`Consistency::AtLeast(R)`], returns a versioned entry
    /// whose revision strictly dominates R under `cmp`. Never
    /// returns an unversioned entry (§25 Invariant 5). Never
    /// returns an entry whose revision does not dominate R —
    /// including the incomparable case (§25 Invariants 1, 4).
    pub fn lookup(
        &self,
        query: &EvidenceQuery,
        cmp: &dyn RevisionComparator,
    ) -> Option<Evidence> {
        let key = CacheKey::from_query(query);
        let guard = self.inner.lock().expect("cache mutex poisoned");
        let bucket = guard.get(&key)?;
        match &query.consistency {
            Consistency::Any => {
                // Prefer a versioned answer so callers can audit
                // provenance even for `Any` queries.
                bucket
                    .iter()
                    .find(|e| e.evidence.revision.is_some())
                    .or_else(|| bucket.iter().find(|e| e.evidence.revision.is_none()))
                    .map(|e| e.evidence.clone())
            }
            Consistency::AtLeast(required) => {
                for entry in bucket.iter() {
                    let Some(have) = entry.evidence.revision.as_ref() else {
                        // §25 Invariant 5: unversioned never
                        // satisfies AtLeast.
                        continue;
                    };
                    if have.source != required.source {
                        // §25 Invariant 2: never compare
                        // across sources.
                        continue;
                    }
                    if have.token == required.token {
                        return Some(entry.evidence.clone());
                    }
                    match cmp.compare(&required.source, &have.token, &required.token) {
                        RevisionOrder::Equal | RevisionOrder::After => {
                            return Some(entry.evidence.clone());
                        }
                        RevisionOrder::Before | RevisionOrder::Incomparable => {
                            // §25 Invariants 1 + 4: not
                            // strictly dominating — keep
                            // looking, and if nothing else
                            // qualifies, fail-closed by
                            // returning None below.
                        }
                    }
                }
                None
            }
        }
    }

    /// Number of buckets — one per distinct
    /// `(namespace, name, arguments)` triple. Coexisting
    /// incomparable revisions share a bucket, so this counts
    /// keys, not entries.
    pub fn len(&self) -> usize {
        self.inner.lock().expect("cache mutex poisoned").len()
    }

    /// Whether the cache holds any entries at all.
    pub fn is_empty(&self) -> bool {
        self.inner.lock().expect("cache mutex poisoned").is_empty()
    }
}

// ─── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use fc_evidence_bound::{Revision, SourceId};

    // Same NumericComparator shape used in fc-evidence-bound tests.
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

    struct IncomparableComparator;
    impl RevisionComparator for IncomparableComparator {
        fn compare(&self, _s: &SourceId, _a: &[u8], _b: &[u8]) -> RevisionOrder {
            RevisionOrder::Incomparable
        }
    }

    fn iam() -> SourceId {
        SourceId::new("tegmentum:iam", "member")
    }

    fn rev(source: SourceId, n: u64) -> Revision {
        Revision::new(source, n.to_be_bytes().to_vec())
    }

    fn query_at_least(rev_needed: Revision) -> EvidenceQuery {
        EvidenceQuery {
            namespace: "tegmentum:iam".to_string(),
            name: "member".to_string(),
            arguments: b"subject=alice,project=project-x".to_vec(),
            consistency: Consistency::AtLeast(rev_needed),
        }
    }

    fn query_any() -> EvidenceQuery {
        EvidenceQuery {
            namespace: "tegmentum:iam".to_string(),
            name: "member".to_string(),
            arguments: b"subject=alice,project=project-x".to_vec(),
            consistency: Consistency::Any,
        }
    }

    // ─── UnversionedResolver (§20, §25 Invariant 5) ────────────────

    #[test]
    fn unversioned_resolver_returns_none_revision_for_any() {
        let r = UnversionedResolver::new(|_q| Some(b"yes".to_vec()));
        match r.resolve(&query_any()) {
            Resolution::Resolved(ev) => {
                assert_eq!(ev.value, b"yes");
                assert!(
                    ev.revision.is_none(),
                    "unversioned adapter must not fabricate a revision (§20)"
                );
            }
            other => panic!("expected Resolved, got {other:?}"),
        }
    }

    #[test]
    fn unversioned_resolver_refuses_at_least_with_unsupported_consistency() {
        let r = UnversionedResolver::new(|_q| Some(b"yes".to_vec()));
        let q = query_at_least(rev(iam(), 100));
        match r.resolve(&q) {
            Resolution::Unavailable(UnavailableReason::UnsupportedConsistency) => {}
            other => panic!(
                "invariant 5 — unversioned source must refuse AtLeast, got {other:?}"
            ),
        }
    }

    #[test]
    fn unversioned_resolver_never_invokes_fetch_for_at_least_query() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let called = std::sync::Arc::new(AtomicBool::new(false));
        let called_clone = called.clone();
        let r = UnversionedResolver::new(move |_q| {
            called_clone.store(true, Ordering::SeqCst);
            Some(vec![])
        });
        let _ = r.resolve(&query_at_least(rev(iam(), 100)));
        assert!(
            !called.load(Ordering::SeqCst),
            "invariant 5 — must short-circuit before the closure runs so an implementer cannot accidentally fabricate a revision"
        );
    }

    #[test]
    fn unversioned_resolver_surfaces_source_unavailable_on_none() {
        let r = UnversionedResolver::new(|_q| None);
        match r.resolve(&query_any()) {
            Resolution::Unavailable(UnavailableReason::SourceUnavailable) => {}
            other => panic!("expected SourceUnavailable, got {other:?}"),
        }
    }

    // ─── Cache — invariant 1 (no stale success) ────────────────────

    #[test]
    fn cache_refuses_stale_entry_for_at_least() {
        // Store answer at R=90, ask for AtLeast(R=100). Under the
        // numeric comparator R=90 < R=100, so the cache MUST NOT
        // return the stored entry. §25 Invariant 1.
        let cmp = NumericComparator { source: iam() };
        let cache = InMemoryEvidenceCache::new();
        let stored = Evidence {
            value: b"cached-yes".to_vec(),
            revision: Some(rev(iam(), 90)),
        };
        cache.put(&query_any(), stored, &cmp);
        assert!(
            cache
                .lookup(&query_at_least(rev(iam(), 100)), &cmp)
                .is_none(),
            "invariant 1 — cache must not satisfy AtLeast(100) with an entry at revision 90"
        );
    }

    #[test]
    fn cache_returns_entry_that_strictly_dominates_required_revision() {
        // Store answer at R=150, ask for AtLeast(R=100).
        let cmp = NumericComparator { source: iam() };
        let cache = InMemoryEvidenceCache::new();
        let stored = Evidence {
            value: b"yes".to_vec(),
            revision: Some(rev(iam(), 150)),
        };
        cache.put(&query_any(), stored.clone(), &cmp);
        let hit = cache
            .lookup(&query_at_least(rev(iam(), 100)), &cmp)
            .expect("dominating entry should satisfy the bound");
        assert_eq!(hit, stored);
    }

    #[test]
    fn cache_returns_entry_that_byte_equals_required_revision() {
        let cmp = NumericComparator { source: iam() };
        let cache = InMemoryEvidenceCache::new();
        let stored = Evidence {
            value: b"yes".to_vec(),
            revision: Some(rev(iam(), 100)),
        };
        cache.put(&query_any(), stored.clone(), &cmp);
        let hit = cache
            .lookup(&query_at_least(rev(iam(), 100)), &cmp)
            .expect("byte-identical revision must satisfy the bound");
        assert_eq!(hit, stored);
    }

    #[test]
    fn cache_refuses_stale_entry_even_when_comparator_says_incomparable() {
        // Fail-closed: comparator can't decide domination →
        // MUST NOT return the entry. §25 Invariants 1 + 4.
        let cmp = IncomparableComparator;
        let cache = InMemoryEvidenceCache::new();
        let stored = Evidence {
            value: b"maybe".to_vec(),
            revision: Some(rev(iam(), 90)),
        };
        cache.put(&query_any(), stored, &IncomparableComparator);
        assert!(
            cache
                .lookup(&query_at_least(rev(iam(), 100)), &cmp)
                .is_none(),
            "invariant 4 — incomparable revisions never satisfy AtLeast"
        );
    }

    // ─── Cache — invariant 5 (unversioned can't satisfy at-least) ──

    #[test]
    fn cache_unversioned_entry_cannot_satisfy_at_least() {
        let cmp = NumericComparator { source: iam() };
        let cache = InMemoryEvidenceCache::new();
        let unversioned = Evidence {
            value: b"unknown-freshness".to_vec(),
            revision: None,
        };
        cache.put(&query_any(), unversioned, &cmp);
        assert!(
            cache
                .lookup(&query_at_least(rev(iam(), 1)), &cmp)
                .is_none(),
            "invariant 5 — an unversioned cache entry MUST NOT satisfy AtLeast"
        );
    }

    // ─── Cache — invariant 6 (preserves revision) ──────────────────

    #[test]
    fn cache_lookup_returns_evidence_with_original_revision_intact() {
        let cmp = NumericComparator { source: iam() };
        let cache = InMemoryEvidenceCache::new();
        let original_rev = rev(iam(), 200);
        let stored = Evidence {
            value: b"payload".to_vec(),
            revision: Some(original_rev.clone()),
        };
        cache.put(&query_any(), stored.clone(), &cmp);
        let via_any = cache.lookup(&query_any(), &cmp).unwrap();
        assert_eq!(via_any.revision.as_ref(), Some(&original_rev));
        let via_bound = cache.lookup(&query_at_least(rev(iam(), 100)), &cmp).unwrap();
        assert_eq!(via_bound.revision.as_ref(), Some(&original_rev));
    }

    // ─── Cache — Any behaviour ─────────────────────────────────────

    #[test]
    fn cache_prefers_versioned_entry_for_any_query_when_both_available() {
        let cmp = NumericComparator { source: iam() };
        let cache = InMemoryEvidenceCache::new();
        cache.put(
            &query_any(),
            Evidence {
                value: b"unversioned".to_vec(),
                revision: None,
            },
            &cmp,
        );
        cache.put(
            &query_any(),
            Evidence {
                value: b"versioned".to_vec(),
                revision: Some(rev(iam(), 100)),
            },
            &cmp,
        );
        let hit = cache.lookup(&query_any(), &cmp).unwrap();
        assert_eq!(
            hit.value, b"versioned",
            "Any should prefer a versioned entry so callers can audit provenance"
        );
    }

    #[test]
    fn cache_returns_unversioned_when_only_unversioned_available_for_any() {
        let cmp = NumericComparator { source: iam() };
        let cache = InMemoryEvidenceCache::new();
        cache.put(
            &query_any(),
            Evidence {
                value: b"unversioned".to_vec(),
                revision: None,
            },
            &cmp,
        );
        let hit = cache.lookup(&query_any(), &cmp).unwrap();
        assert!(hit.revision.is_none());
        assert_eq!(hit.value, b"unversioned");
    }

    // ─── Cache — replacement / coexistence ─────────────────────────

    #[test]
    fn cache_put_evicts_strictly_dominated_versioned_entry() {
        let cmp = NumericComparator { source: iam() };
        let cache = InMemoryEvidenceCache::new();
        cache.put(
            &query_any(),
            Evidence {
                value: b"old".to_vec(),
                revision: Some(rev(iam(), 50)),
            },
            &cmp,
        );
        cache.put(
            &query_any(),
            Evidence {
                value: b"new".to_vec(),
                revision: Some(rev(iam(), 200)),
            },
            &cmp,
        );
        let hit = cache.lookup(&query_any(), &cmp).unwrap();
        assert_eq!(hit.value, b"new");
    }

    #[test]
    fn cache_put_of_weaker_after_stronger_keeps_stronger() {
        let cmp = NumericComparator { source: iam() };
        let cache = InMemoryEvidenceCache::new();
        cache.put(
            &query_any(),
            Evidence {
                value: b"strong".to_vec(),
                revision: Some(rev(iam(), 200)),
            },
            &cmp,
        );
        cache.put(
            &query_any(),
            Evidence {
                value: b"weak".to_vec(),
                revision: Some(rev(iam(), 50)),
            },
            &cmp,
        );
        // AtLeast(150) must still be satisfied because the
        // stronger entry wasn't evicted by the incoming weaker
        // one.
        let hit = cache.lookup(&query_at_least(rev(iam(), 150)), &cmp).unwrap();
        assert_eq!(hit.value, b"strong");
    }

    #[test]
    fn cache_keeps_incomparable_entries_side_by_side() {
        // Two AtLeast queries at incomparable revisions should
        // both hit if there's a matching entry — the cache must
        // not silently drop either. §25 Invariant 4.
        let cmp = IncomparableComparator;
        let cache = InMemoryEvidenceCache::new();
        cache.put(
            &query_any(),
            Evidence {
                value: b"a".to_vec(),
                revision: Some(rev(iam(), 1)),
            },
            &cmp,
        );
        cache.put(
            &query_any(),
            Evidence {
                value: b"b".to_vec(),
                revision: Some(rev(iam(), 2)),
            },
            &cmp,
        );
        let hit1 = cache.lookup(&query_at_least(rev(iam(), 1)), &cmp).unwrap();
        assert_eq!(hit1.value, b"a");
        let hit2 = cache.lookup(&query_at_least(rev(iam(), 2)), &cmp).unwrap();
        assert_eq!(hit2.value, b"b");
    }

    // ─── Empty cache ───────────────────────────────────────────────

    #[test]
    fn empty_cache_returns_none_for_any_query() {
        let cmp = NumericComparator { source: iam() };
        let cache = InMemoryEvidenceCache::new();
        assert!(cache.is_empty());
        assert!(cache.lookup(&query_any(), &cmp).is_none());
    }
}
