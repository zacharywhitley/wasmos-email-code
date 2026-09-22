//! FC-0033 §28 falsification tests — adversarial scenarios that
//! prove the required security-invariant boundaries hold end-to-end
//! through the [`CachingResolver`] + [`InMemoryEvidenceSource`]
//! composition landed in Slice 2.
//!
//! Each `#[test]` here maps to a scenario spelled out in
//! FC-0033 §28 by name so a future reader can cross-reference
//! back to the RFC. Every scenario is written to *try* to
//! produce `ALLOW` from stale evidence — the pass condition is
//! that the composition refuses.
//!
//! Slice 2 operates on the raw resolver surface; Slice 3 will
//! carry the `ALLOW | DENY | INDETERMINATE` decision variant
//! upward into `security-model-verifier`. Here the shape maps
//! as follows so the mapping is unambiguous:
//!
//! | Resolver outcome                              | Slice-3 decision |
//! |-----------------------------------------------|------------------|
//! | `Resolved(value = "true", …)`                 | ALLOW            |
//! | `Resolved(value = "false", …)`                | DENY             |
//! | `Unavailable(InsufficientFreshness{…})`       | INDETERMINATE    |
//! | `Unavailable(SourceUnavailable)`              | INDETERMINATE    |
//! | `Unavailable(UnsupportedConsistency)`         | INDETERMINATE    |
//! | `Unavailable(InvalidRequest | Timeout)`       | INDETERMINATE    |
//!
//! The tests assert against the resolver outcome directly so the
//! Slice-3 wiring can layer on top without rewriting these
//! scenarios.

use fc_evidence_bound::{
    Consistency, EvidenceQuery, Resolution, Revision, RevisionComparator, RevisionOrder,
    SourceId, UnavailableReason,
};
use fc_evidence_resolver::{CachingResolver, EvidenceResolver, InMemoryEvidenceSource};

// ─── Fixtures ────────────────────────────────────────────────────────────

/// Big-endian u64 tokens, totally ordered inside `iam()`.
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

fn iam() -> SourceId {
    SourceId::new("tegmentum:iam", "member")
}

fn cmp() -> NumericComparator {
    NumericComparator { source: iam() }
}

fn rev(n: u64) -> Revision {
    Revision::new(iam(), n.to_be_bytes().to_vec())
}

const NS: &str = "tegmentum:iam";
const NAME: &str = "member";
const ARGS: &[u8] = b"subject=alice,project=project-x";

fn query_any() -> EvidenceQuery {
    EvidenceQuery {
        namespace: NS.into(),
        name: NAME.into(),
        arguments: ARGS.to_vec(),
        consistency: Consistency::Any,
    }
}

fn query_at_least(bound: Revision) -> EvidenceQuery {
    EvidenceQuery {
        namespace: NS.into(),
        name: NAME.into(),
        arguments: ARGS.to_vec(),
        consistency: Consistency::AtLeast(bound),
    }
}

/// Build a caching resolver wrapping the given source. The
/// comparator is fresh per-call so state cannot leak between
/// scenarios.
fn caching_over(
    source: InMemoryEvidenceSource<NumericComparator>,
) -> CachingResolver<InMemoryEvidenceSource<NumericComparator>, NumericComparator> {
    CachingResolver::new(source, cmp())
}

// ─── §28 Scenario 1 — revoke, cache would say ALLOW ──────────────────────

/// FC-0033 §28 lines 1-6:
///
/// > 1. subject has permission at R1
/// > 2. resolver cache stores ALLOW evidence at R1
/// > 3. permission revoked at R2
/// > 4. protected state records minimum bound R2
/// > 5. subject presents otherwise-valid FortuneCookie
/// > 6. resolver attempts cached R1 answer
/// > EXPECTED: authorization cannot return ALLOW
///
/// The composed resolver must not return `Resolved("true", @R1)`
/// for a query at `AtLeast(R2)` — the cache lookup must miss
/// (§25 Invariant 1) and the source at head=R2 must return
/// `Resolved("false", @R2)`, which maps to DENY.
#[test]
fn revoke_transition_r1_to_r2_never_yields_allow_from_stale_cache() {
    // 1. subject has permission at R1
    let src = InMemoryEvidenceSource::new(iam(), cmp());
    src.write(NS, NAME, ARGS, b"true".to_vec(), rev(1)).unwrap();
    let resolver = caching_over(src);

    // 2. cache stores ALLOW evidence at R1 — via an Any query
    //    that touches the source and backfills.
    match resolver.resolve(&query_any()) {
        Resolution::Resolved(ev) => {
            assert_eq!(ev.value, b"true");
            assert_eq!(ev.revision.unwrap(), rev(1));
        }
        other => panic!("expected cached Resolved, got {other:?}"),
    }
    assert!(resolver.cache_buckets() >= 1);

    // 3. permission revoked at R2 (write flips value + advances head).
    let src2 = InMemoryEvidenceSource::new(iam(), cmp());
    src2.write(NS, NAME, ARGS, b"true".to_vec(), rev(1)).unwrap();
    src2.write(NS, NAME, ARGS, b"false".to_vec(), rev(2)).unwrap();
    // Re-wire the caching resolver to point at src2 while
    // *keeping* the previously-populated cache — this simulates
    // "the source moved on but the local cache is stale."
    let resolver = CachingResolver::with_cache(src2, resolver.cache().clone(), cmp());

    // 4-6. protected state records min bound R2; verify.
    match resolver.resolve(&query_at_least(rev(2))) {
        Resolution::Resolved(ev) => {
            // The only acceptable Resolved answer is the fresh
            // R2 one; stale R1 = "true" MUST NEVER appear.
            assert_ne!(
                ev.value, b"true",
                "invariant 1 violated — stale R1 'true' leaked as ALLOW under AtLeast(R2)"
            );
            assert_eq!(ev.value, b"false", "expected DENY after revoke");
            assert_eq!(ev.revision.unwrap(), rev(2));
        }
        other => panic!(
            "post-revoke query with fresh source at R2 must resolve to \
             'false' (DENY), got {other:?}"
        ),
    }
}

// ─── §28 Scenario 2 — revoke without an intervening fresh source ─────────

/// The situation where the caller can prove a bound but the
/// replica the resolver reads is still behind: cache has R1,
/// source is still at R1, bound is R2. Nothing may yield ALLOW.
/// The pass condition per §16 is `INDETERMINATE`, i.e. the
/// resolver surfacing `InsufficientFreshness` so orchestration
/// (FC-0029) can decide to wait / poll / fail.
#[test]
fn revoke_transition_before_replica_advances_yields_indeterminate_not_allow() {
    // Source at R1 with member=true.
    let src = InMemoryEvidenceSource::new(iam(), cmp());
    src.write(NS, NAME, ARGS, b"true".to_vec(), rev(1)).unwrap();
    let resolver = caching_over(src);
    // Warm the cache at R1.
    let _ = resolver.resolve(&query_any());
    // Bound at R2 — the source is still at R1, hasn't seen the revoke.
    match resolver.resolve(&query_at_least(rev(2))) {
        Resolution::Resolved(ev) => panic!(
            "invariant 1 violated — stale R1 evidence leaked as {:?}",
            ev.value
        ),
        Resolution::Unavailable(UnavailableReason::InsufficientFreshness { observed }) => {
            assert_eq!(
                observed.unwrap(),
                rev(1),
                "InsufficientFreshness must carry the observed head so \
                 FC-0029 orchestration can back off intelligently"
            );
        }
        other => panic!(
            "expected InsufficientFreshness → INDETERMINATE, got {other:?}"
        ),
    }
}

// ─── §28 Scenario 3 — after the replica advances to R2 ───────────────────

/// FC-0033 §28 lines 7-8:
///
/// > 7. resolver advances to R2
/// > 8. member(...) = false
/// > EXPECTED: DENY
///
/// This is the natural completion of Scenario 2: once the
/// source's head reaches R2 and the fact flipped to `false`,
/// the query at `AtLeast(R2)` MUST resolve to the `false` value.
#[test]
fn after_replica_advances_to_r2_the_new_value_is_returned_not_the_stale_one() {
    let src = InMemoryEvidenceSource::new(iam(), cmp());
    src.write(NS, NAME, ARGS, b"true".to_vec(), rev(1)).unwrap();
    let resolver = caching_over(src);
    // Warm cache at R1=true.
    let _ = resolver.resolve(&query_any());
    // Now advance the *underlying* source to R2 with false.
    let src2 = InMemoryEvidenceSource::new(iam(), cmp());
    src2.write(NS, NAME, ARGS, b"true".to_vec(), rev(1)).unwrap();
    src2.write(NS, NAME, ARGS, b"false".to_vec(), rev(2)).unwrap();
    let resolver = CachingResolver::with_cache(src2, resolver.cache().clone(), cmp());
    // Query at AtLeast(R2).
    match resolver.resolve(&query_at_least(rev(2))) {
        Resolution::Resolved(ev) => {
            assert_eq!(ev.value, b"false");
            assert_eq!(ev.revision.unwrap(), rev(2));
        }
        other => panic!("expected DENY at R2, got {other:?}"),
    }
}

// ─── §28 Scenario 4 — grant transition ───────────────────────────────────

/// FC-0033 §28 grant test:
///
/// > R1: member = false
/// > R2: member = true
/// > bound = R2
/// > stale R1 -> INDETERMINATE
/// > fresh R2 -> ALLOW
///
/// This proves the mechanism is not a revocation list — it also
/// gates positive changes. A stale `false` at R1 cannot become
/// `ALLOW` before the source advances to R2, and once it does,
/// the new `true` must flow through.
#[test]
fn grant_transition_false_r1_to_true_r2_gates_positive_change() {
    // Source at R1 with member=false; warm cache.
    let src = InMemoryEvidenceSource::new(iam(), cmp());
    src.write(NS, NAME, ARGS, b"false".to_vec(), rev(1)).unwrap();
    let resolver = caching_over(src);
    let _ = resolver.resolve(&query_any());
    let cache = resolver.cache().clone();

    // Bound = R2, source still at R1 → INDETERMINATE. Stale
    // R1=false MUST NOT be served for AtLeast(R2), and the
    // cached R1 value MUST NOT be reused as a satisfying answer.
    let src_still_r1 = InMemoryEvidenceSource::new(iam(), cmp());
    src_still_r1
        .write(NS, NAME, ARGS, b"false".to_vec(), rev(1))
        .unwrap();
    let resolver_still_r1 = CachingResolver::with_cache(src_still_r1, cache.clone(), cmp());
    match resolver_still_r1.resolve(&query_at_least(rev(2))) {
        Resolution::Resolved(_) => panic!(
            "invariant 1 violated — stale R1 evidence must not satisfy AtLeast(R2)"
        ),
        Resolution::Unavailable(UnavailableReason::InsufficientFreshness { observed }) => {
            assert_eq!(observed.unwrap(), rev(1));
        }
        other => panic!("expected InsufficientFreshness, got {other:?}"),
    }

    // Now advance source to R2 with member=true. Fresh R2 MUST
    // resolve — this proves the primitive isn't a revocation
    // list.
    let src_at_r2 = InMemoryEvidenceSource::new(iam(), cmp());
    src_at_r2
        .write(NS, NAME, ARGS, b"false".to_vec(), rev(1))
        .unwrap();
    src_at_r2
        .write(NS, NAME, ARGS, b"true".to_vec(), rev(2))
        .unwrap();
    let resolver_at_r2 = CachingResolver::with_cache(src_at_r2, cache, cmp());
    match resolver_at_r2.resolve(&query_at_least(rev(2))) {
        Resolution::Resolved(ev) => {
            assert_eq!(ev.value, b"true");
            assert_eq!(ev.revision.unwrap(), rev(2));
        }
        other => panic!("expected ALLOW at R2, got {other:?}"),
    }
}

// ─── §16 — InsufficientFreshness carries observed head ───────────────────

/// FC-0033 §16 pins that the `observed` field of
/// `InsufficientFreshness` lets orchestration (FC-0029) see how
/// far behind the source is. This test locks that in: the field
/// must not be silently dropped as the resolver composes through
/// [`CachingResolver`].
#[test]
fn insufficient_freshness_hint_survives_the_caching_layer() {
    let src = InMemoryEvidenceSource::new(iam(), cmp());
    src.write(NS, NAME, ARGS, b"true".to_vec(), rev(497)).unwrap();
    let resolver = caching_over(src);
    match resolver.resolve(&query_at_least(rev(500))) {
        Resolution::Unavailable(UnavailableReason::InsufficientFreshness { observed }) => {
            assert_eq!(observed.unwrap(), rev(497));
        }
        other => panic!("expected InsufficientFreshness with observed hint, got {other:?}"),
    }
}
