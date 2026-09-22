//! [`CachingResolver`] — an [`InMemoryEvidenceCache`] composed
//! in front of an inner [`EvidenceResolver`].
//!
//! The composed resolver enforces FC-0033 §19 (caching is
//! permitted but freshness requirements gate cache use) together
//! with §25 Invariant 1 (no stale success). A cache entry whose
//! revision does not dominate the requested `at-least(R)` bound
//! does not short-circuit the lookup — the composed resolver
//! falls through to the inner source, and the source is what
//! decides whether the bound can be honoured.
//!
//! This is the shape a real deployment would use: a fast local
//! cache tied to a slow (or expensive) upstream source, with
//! FortuneCookie's freshness guarantees preserved end-to-end.

use fc_evidence_bound::{Resolution, RevisionComparator};
use std::sync::Arc;

use crate::{EvidenceResolver, InMemoryEvidenceCache};
use fc_evidence_bound::EvidenceQuery;

/// [`InMemoryEvidenceCache`] composed with an inner
/// [`EvidenceResolver`] and a shared [`RevisionComparator`].
///
/// On [`Self::resolve`]:
///
/// 1. Consult the cache under `comparator`. A hit returns
///    [`Resolution::Resolved`] with the cached
///    [`fc_evidence_bound::Evidence`] verbatim, revision
///    preserved (§25 Invariant 6).
/// 2. On miss, invoke the inner resolver. If the inner resolver
///    returns [`Resolution::Resolved`], the [`Evidence`] is put
///    back into the cache under the same comparator so a future
///    lookup with a satisfiable bound can be served locally.
/// 3. Unavailable results (`InsufficientFreshness`,
///    `SourceUnavailable`, `UnsupportedConsistency`, `Timeout`,
///    `InvalidRequest`) are propagated verbatim and *not*
///    cached — a negative result about freshness must not
///    prevent a future retry from re-consulting the source.
///
/// [`Evidence`]: fc_evidence_bound::Evidence
pub struct CachingResolver<R, C>
where
    R: EvidenceResolver,
    C: RevisionComparator,
{
    inner: R,
    cache: Arc<InMemoryEvidenceCache>,
    comparator: C,
}

impl<R, C> CachingResolver<R, C>
where
    R: EvidenceResolver,
    C: RevisionComparator,
{
    /// Construct a caching resolver over the given inner
    /// resolver and comparator. Uses a fresh empty cache.
    pub fn new(inner: R, comparator: C) -> Self {
        Self {
            inner,
            cache: Arc::new(InMemoryEvidenceCache::new()),
            comparator,
        }
    }

    /// Construct a caching resolver sharing an existing cache —
    /// useful when several front-end resolvers (for different
    /// sources) hang off the same cache instance.
    pub fn with_cache(inner: R, cache: Arc<InMemoryEvidenceCache>, comparator: C) -> Self {
        Self {
            inner,
            cache,
            comparator,
        }
    }

    /// The number of buckets currently held by the underlying
    /// cache; useful for tests.
    pub fn cache_buckets(&self) -> usize {
        self.cache.len()
    }

    /// The shared cache handle. Exposing this lets a test
    /// pre-populate the cache with a stale entry and verify the
    /// composed resolver still falls through to the source
    /// (§25 Invariant 1).
    pub fn cache(&self) -> &Arc<InMemoryEvidenceCache> {
        &self.cache
    }
}

impl<R, C> EvidenceResolver for CachingResolver<R, C>
where
    R: EvidenceResolver,
    C: RevisionComparator,
{
    fn resolve(&self, query: &EvidenceQuery) -> Resolution {
        if let Some(evidence) = self.cache.lookup(query, &self.comparator) {
            return Resolution::Resolved(evidence);
        }
        let outcome = self.inner.resolve(query);
        if let Resolution::Resolved(ref evidence) = outcome {
            self.cache.put(query, evidence.clone(), &self.comparator);
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_evidence_bound::{
        Consistency, Evidence, EvidenceQuery, Revision, RevisionOrder, SourceId,
        UnavailableReason,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::InMemoryEvidenceSource;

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
    fn cmp() -> NumericComparator {
        NumericComparator { source: iam() }
    }

    fn iam() -> SourceId {
        SourceId::new("tegmentum:iam", "member")
    }
    fn rev(source: SourceId, n: u64) -> Revision {
        Revision::new(source, n.to_be_bytes().to_vec())
    }
    fn query_any() -> EvidenceQuery {
        EvidenceQuery {
            namespace: "tegmentum:iam".into(),
            name: "member".into(),
            arguments: b"subject=alice,project=project-x".to_vec(),
            consistency: Consistency::Any,
        }
    }
    fn query_at_least(r: Revision) -> EvidenceQuery {
        EvidenceQuery {
            namespace: "tegmentum:iam".into(),
            name: "member".into(),
            arguments: b"subject=alice,project=project-x".to_vec(),
            consistency: Consistency::AtLeast(r),
        }
    }

    /// A test resolver that counts how many times it was
    /// invoked and returns pre-programmed evidence.
    struct CountingResolver {
        calls: AtomicUsize,
        response: fn() -> Resolution,
    }
    impl EvidenceResolver for CountingResolver {
        fn resolve(&self, _query: &EvidenceQuery) -> Resolution {
            self.calls.fetch_add(1, Ordering::SeqCst);
            (self.response)()
        }
    }

    // ─── Cache-miss fall-through ───────────────────────────────────

    #[test]
    fn cache_miss_falls_through_to_inner_and_backfills() {
        let inner = CountingResolver {
            calls: AtomicUsize::new(0),
            response: || {
                Resolution::Resolved(Evidence {
                    value: b"true".to_vec(),
                    revision: Some(Revision {
                        source: SourceId::new("tegmentum:iam", "member"),
                        token: 100u64.to_be_bytes().to_vec(),
                    }),
                })
            },
        };
        let resolver = CachingResolver::new(inner, cmp());
        // First call: cache empty → miss → inner is asked → resolved.
        let out1 = resolver.resolve(&query_any());
        assert!(matches!(out1, Resolution::Resolved(_)));
        assert_eq!(resolver.inner.calls.load(Ordering::SeqCst), 1);
        // Second call: cache hit → inner NOT asked.
        let out2 = resolver.resolve(&query_any());
        assert!(matches!(out2, Resolution::Resolved(_)));
        assert_eq!(
            resolver.inner.calls.load(Ordering::SeqCst),
            1,
            "second call must hit the cache and not re-consult the inner resolver"
        );
    }

    // ─── §25 Invariant 1 composed with cache ───────────────────────

    #[test]
    fn stale_cache_entry_cannot_satisfy_at_least_bound() {
        // The critical Slice 2 property: a cache entry at R=90
        // does NOT satisfy AtLeast(R=100) via CachingResolver.
        // The lookup misses; the composed resolver must fall
        // through to the inner.
        let src = InMemoryEvidenceSource::new(iam(), cmp());
        src.write(
            "tegmentum:iam",
            "member",
            b"subject=alice,project=project-x",
            b"stale".to_vec(),
            rev(iam(), 90),
        )
        .unwrap();
        let resolver = CachingResolver::new(src, cmp());
        // Pre-populate the cache with the stale answer via a
        // sacrificial Any query.
        let _ = resolver.resolve(&query_any());
        assert!(resolver.cache_buckets() >= 1);
        // Now ask for AtLeast(R=100). Cache holds R=90 which is
        // strictly less than 100 → invariant 1 says lookup must
        // miss and the composed resolver must fall through to
        // the source. The source's head is also 90, so it
        // returns InsufficientFreshness, not the stale value.
        match resolver.resolve(&query_at_least(rev(iam(), 100))) {
            Resolution::Unavailable(UnavailableReason::InsufficientFreshness { observed }) => {
                assert_eq!(observed.unwrap(), rev(iam(), 90));
            }
            other => panic!(
                "invariant 1 — stale cache entry must not satisfy AtLeast(100), got {other:?}"
            ),
        }
    }

    // ─── Unavailable results must not be cached ────────────────────

    #[test]
    fn insufficient_freshness_is_not_cached() {
        // A source that stays behind returning
        // InsufficientFreshness forever. The composed resolver
        // MUST re-consult it on every call — a negative result
        // about freshness must not become a self-fulfilling
        // prophecy in the cache.
        let inner = CountingResolver {
            calls: AtomicUsize::new(0),
            response: || {
                Resolution::Unavailable(UnavailableReason::InsufficientFreshness {
                    observed: Some(Revision {
                        source: SourceId::new("tegmentum:iam", "member"),
                        token: 90u64.to_be_bytes().to_vec(),
                    }),
                })
            },
        };
        let resolver = CachingResolver::new(inner, cmp());
        for _ in 0..3 {
            let _ = resolver.resolve(&query_at_least(rev(iam(), 100)));
        }
        assert_eq!(
            resolver.inner.calls.load(Ordering::SeqCst),
            3,
            "Unavailable results must not be cached — orchestration must be able to retry"
        );
        assert_eq!(resolver.cache_buckets(), 0);
    }

    #[test]
    fn source_unavailable_is_not_cached() {
        let inner = CountingResolver {
            calls: AtomicUsize::new(0),
            response: || Resolution::Unavailable(UnavailableReason::SourceUnavailable),
        };
        let resolver = CachingResolver::new(inner, cmp());
        for _ in 0..3 {
            let _ = resolver.resolve(&query_any());
        }
        assert_eq!(resolver.inner.calls.load(Ordering::SeqCst), 3);
        assert_eq!(resolver.cache_buckets(), 0);
    }

    // ─── Shared cache handle ───────────────────────────────────────

    #[test]
    fn shared_cache_is_visible_to_both_frontends() {
        let cache = Arc::new(InMemoryEvidenceCache::new());
        let src_a = InMemoryEvidenceSource::new(iam(), cmp());
        src_a
            .write(
                "tegmentum:iam",
                "member",
                b"subject=alice,project=project-x",
                b"true".to_vec(),
                rev(iam(), 200),
            )
            .unwrap();
        let front_a = CachingResolver::with_cache(src_a, cache.clone(), cmp());
        let front_b_inner = CountingResolver {
            calls: AtomicUsize::new(0),
            response: || {
                Resolution::Unavailable(UnavailableReason::SourceUnavailable)
            },
        };
        let front_b = CachingResolver::with_cache(front_b_inner, cache.clone(), cmp());
        // Front A resolves and populates the shared cache.
        let _ = front_a.resolve(&query_any());
        // Front B, whose inner would fail, still gets the cached
        // answer from front A.
        match front_b.resolve(&query_any()) {
            Resolution::Resolved(ev) => {
                assert_eq!(ev.value, b"true");
                assert_eq!(ev.revision.unwrap(), rev(iam(), 200));
            }
            other => panic!("expected shared-cache hit, got {other:?}"),
        }
        // And front B's inner was never called.
        assert_eq!(front_b.inner.calls.load(Ordering::SeqCst), 0);
    }
}
