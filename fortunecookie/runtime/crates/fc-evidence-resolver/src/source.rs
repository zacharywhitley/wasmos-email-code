//! [`InMemoryEvidenceSource`] — the *controlled resolver* FC-0033
//! §27 Slice 2 calls for. A versioned in-memory backend with a
//! monotonic head, per-key history, and full `at-least(R)`
//! semantics.
//!
//! The point of this type is not to be a production backend — it
//! is to make the security invariants of FC-0033 §25 executable
//! in tests: adversarial scenarios (§28) can drive it into every
//! interesting state and observe that the resolver never returns
//! [`Resolution::Resolved`] for a bound it cannot prove, and
//! never fabricates a revision.

use std::collections::HashMap;
use std::sync::Mutex;

use fc_evidence_bound::{
    Consistency, Evidence, EvidenceQuery, Resolution, Revision, RevisionComparator,
    RevisionOrder, SourceId, UnavailableReason,
};
use thiserror::Error;

use crate::EvidenceResolver;

/// Errors produced by [`InMemoryEvidenceSource::write`].
///
/// The source enforces monotonic head advancement — a write at a
/// revision the current head strictly dominates is refused,
/// matching how real revisioned backends (Raft-backed indexes,
/// LSN-typed databases, Zanzibar/SpiceDB zookies) behave. A
/// bug in a downstream backend that tried to "back up" the
/// consistency position would surface here rather than silently
/// enabling stale evidence.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum WriteError {
    /// The requested write revision belongs to a source other
    /// than the one this store owns. FC-0033 §25 Invariant 2 —
    /// never let a caller sneak a foreign revision in.
    #[error("write revision belongs to source {actual:?}, expected {expected:?}")]
    ForeignSource {
        /// Source id of the offending revision.
        actual: SourceId,
        /// Source id this store owns.
        expected: SourceId,
    },
    /// The requested write revision does not dominate the
    /// current head — the source's consistency position would
    /// go backwards. Refused so the invariant that a source's
    /// head only advances is enforced at the type level.
    #[error("write revision does not dominate current head")]
    NotMonotonic,
}

/// Bucket key mirroring the query identity `(namespace, name,
/// arguments)`. Multiple writes to the same bucket form the
/// per-key history retained by the source.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct BucketKey {
    namespace: String,
    name: String,
    arguments: Vec<u8>,
}

impl BucketKey {
    fn from_query(q: &EvidenceQuery) -> Self {
        Self {
            namespace: q.namespace.clone(),
            name: q.name.clone(),
            arguments: q.arguments.clone(),
        }
    }
}

/// One history entry — the value written at a given revision
/// token. Revision tokens are opaque bytes; ordering goes
/// through the source's comparator.
#[derive(Clone, Debug)]
struct HistoryEntry {
    /// Opaque revision token; interpreted by
    /// [`InMemoryEvidenceSource::comparator`].
    revision_token: Vec<u8>,
    /// The value observed at that revision.
    value: Vec<u8>,
}

struct Inner {
    /// The source's monotonic head — [`Option::None`] until the
    /// first write.
    head_token: Option<Vec<u8>>,
    /// Per-key append-only history. Kept in insertion order; the
    /// most-recently-written entry for a key is the "current"
    /// value at the source's head for that key.
    history: HashMap<BucketKey, Vec<HistoryEntry>>,
}

/// A versioned in-memory evidence source.
///
/// FC-0033 §27 Slice 2 pins the goal: "Implement `at-least` in
/// one controlled resolver ... prove that stale evidence can
/// never produce `ALLOW`." This type is that resolver. It:
///
/// - owns a stable [`SourceId`];
/// - carries a monotonic head revision, advanced by [`Self::write`];
/// - retains a per-key history so the tests in §28 can exercise
///   both revoke (`true` → `false`) and grant (`false` → `true`)
///   transitions;
/// - implements [`EvidenceResolver::resolve`] with the
///   [`UnavailableReason::InsufficientFreshness`] and
///   [`UnavailableReason::InvalidRequest`] outcomes FC-0033 §7
///   requires;
/// - refuses to compare revisions across sources, always failing
///   closed with [`UnavailableReason::InvalidRequest`] rather
///   than trying — §25 Invariant 2.
pub struct InMemoryEvidenceSource<C>
where
    C: RevisionComparator,
{
    source_id: SourceId,
    comparator: C,
    inner: Mutex<Inner>,
}

impl<C> InMemoryEvidenceSource<C>
where
    C: RevisionComparator,
{
    /// Construct an empty source for the given [`SourceId`] and
    /// comparator. The head starts unset — the first `resolve`
    /// call surfaces as [`UnavailableReason::SourceUnavailable`]
    /// until [`Self::write`] runs.
    pub fn new(source_id: SourceId, comparator: C) -> Self {
        Self {
            source_id,
            comparator,
            inner: Mutex::new(Inner {
                head_token: None,
                history: HashMap::new(),
            }),
        }
    }

    /// The [`SourceId`] this source owns.
    pub fn source_id(&self) -> &SourceId {
        &self.source_id
    }

    /// The current head revision — [`Option::None`] before the
    /// first successful write.
    pub fn head(&self) -> Option<Revision> {
        let guard = self.inner.lock().expect("source mutex poisoned");
        guard.head_token.as_ref().map(|token| Revision {
            source: self.source_id.clone(),
            token: token.clone(),
        })
    }

    /// Number of distinct keys with at least one history entry.
    pub fn key_count(&self) -> usize {
        self.inner.lock().expect("source mutex poisoned").history.len()
    }

    /// Write a value at a specific revision. The revision MUST
    /// belong to this source, and MUST dominate the current head
    /// (or equal it, or be adopted as head when the source is
    /// empty). Returns:
    ///
    /// - [`WriteError::ForeignSource`] when `revision.source` is
    ///   not [`Self::source_id`].
    /// - [`WriteError::NotMonotonic`] when the comparator says
    ///   the current head strictly dominates `revision`, or the
    ///   two are incomparable (fail-closed per §25 Invariant 4).
    ///
    /// A successful write appends the entry to the per-key
    /// history and advances the head to `revision`. Equal-token
    /// writes retain history order (they replace the previous
    /// entry in-bucket to model an idempotent write against the
    /// same revision).
    pub fn write(
        &self,
        namespace: &str,
        name: &str,
        arguments: &[u8],
        value: Vec<u8>,
        revision: Revision,
    ) -> Result<(), WriteError> {
        if revision.source != self.source_id {
            return Err(WriteError::ForeignSource {
                actual: revision.source,
                expected: self.source_id.clone(),
            });
        }
        let mut guard = self.inner.lock().expect("source mutex poisoned");
        match guard.head_token.clone() {
            None => {
                // First write — becomes head unconditionally.
                guard.head_token = Some(revision.token.clone());
            }
            Some(current_head) if current_head == revision.token => {
                // Idempotent write at same revision; head unchanged.
            }
            Some(current_head) => {
                match self
                    .comparator
                    .compare(&self.source_id, &current_head, &revision.token)
                {
                    RevisionOrder::Before => {
                        // current_head < revision — advance.
                        guard.head_token = Some(revision.token.clone());
                    }
                    RevisionOrder::Equal => {
                        // Semantically equal — keep the older
                        // canonical head token so the head is
                        // stable across equivalent writes.
                    }
                    RevisionOrder::After | RevisionOrder::Incomparable => {
                        return Err(WriteError::NotMonotonic);
                    }
                }
            }
        }
        let key = BucketKey {
            namespace: namespace.to_string(),
            name: name.to_string(),
            arguments: arguments.to_vec(),
        };
        let bucket = guard.history.entry(key).or_default();
        // If the last entry has the same revision token, replace
        // it in place (idempotent write); otherwise append.
        if let Some(last) = bucket.last_mut() {
            if last.revision_token == revision.token {
                last.value = value;
                return Ok(());
            }
        }
        bucket.push(HistoryEntry {
            revision_token: revision.token,
            value,
        });
        Ok(())
    }

    /// Latest value for a key at the source's current head.
    /// Returns `None` when the key has no history.
    fn latest_value_for_query(&self, guard: &Inner, query: &EvidenceQuery) -> Option<Vec<u8>> {
        let key = BucketKey::from_query(query);
        guard.history.get(&key).and_then(|b| b.last()).map(|e| e.value.clone())
    }
}

impl<C> EvidenceResolver for InMemoryEvidenceSource<C>
where
    C: RevisionComparator,
{
    fn resolve(&self, query: &EvidenceQuery) -> Resolution {
        let guard = self.inner.lock().expect("source mutex poisoned");
        // Head must exist for any successful resolve — the
        // source cannot produce a versioned answer before it has
        // ever been written to.
        let Some(head_token) = guard.head_token.clone() else {
            return Resolution::Unavailable(UnavailableReason::SourceUnavailable);
        };
        let head_revision = Revision {
            source: self.source_id.clone(),
            token: head_token.clone(),
        };

        match &query.consistency {
            Consistency::Any => {
                match self.latest_value_for_query(&guard, query) {
                    Some(value) => Resolution::Resolved(Evidence {
                        value,
                        revision: Some(head_revision),
                    }),
                    None => {
                        // Head exists but this key has no history
                        // — the fact is not known at this source.
                        // `SourceUnavailable` communicates "no
                        // fact available", not "backend down".
                        Resolution::Unavailable(UnavailableReason::SourceUnavailable)
                    }
                }
            }
            Consistency::AtLeast(required) => {
                if required.source != self.source_id {
                    // §25 Invariant 2 — never compare across
                    // sources. A caller mixing sources gets a
                    // clean InvalidRequest they can debug.
                    return Resolution::Unavailable(UnavailableReason::InvalidRequest);
                }
                // Byte-identical revisions dominate trivially —
                // skip the comparator to avoid asking it a
                // question it should not have to answer.
                let dominates = if head_token == required.token {
                    true
                } else {
                    match self.comparator.compare(
                        &self.source_id,
                        &head_token,
                        &required.token,
                    ) {
                        RevisionOrder::Equal | RevisionOrder::After => true,
                        RevisionOrder::Before | RevisionOrder::Incomparable => false,
                    }
                };
                if !dominates {
                    // §25 Invariant 1 — stale/incomparable head
                    // cannot satisfy the bound. Return
                    // InsufficientFreshness so orchestration
                    // (FC-0029) sees the observed head and can
                    // decide whether to wait, poll, or fail.
                    return Resolution::Unavailable(
                        UnavailableReason::InsufficientFreshness {
                            observed: Some(head_revision),
                        },
                    );
                }
                match self.latest_value_for_query(&guard, query) {
                    Some(value) => Resolution::Resolved(Evidence {
                        value,
                        revision: Some(head_revision),
                    }),
                    None => Resolution::Unavailable(UnavailableReason::SourceUnavailable),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn other() -> SourceId {
        SourceId::new("resource-store", "owner")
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

    fn source() -> InMemoryEvidenceSource<NumericComparator> {
        InMemoryEvidenceSource::new(iam(), NumericComparator { source: iam() })
    }

    // ─── Head lifecycle ────────────────────────────────────────────

    #[test]
    fn unwritten_source_head_is_none() {
        let src = source();
        assert!(src.head().is_none());
    }

    #[test]
    fn first_write_sets_head() {
        let src = source();
        src.write("tegmentum:iam", "member", b"a", b"yes".to_vec(), rev(iam(), 100))
            .unwrap();
        assert_eq!(src.head().unwrap(), rev(iam(), 100));
    }

    #[test]
    fn write_at_greater_revision_advances_head() {
        let src = source();
        src.write("tegmentum:iam", "member", b"a", b"y".to_vec(), rev(iam(), 100))
            .unwrap();
        src.write("tegmentum:iam", "member", b"a", b"n".to_vec(), rev(iam(), 200))
            .unwrap();
        assert_eq!(src.head().unwrap(), rev(iam(), 200));
    }

    #[test]
    fn write_at_same_revision_is_idempotent() {
        let src = source();
        let args: &[u8] = b"subject=alice,project=project-x";
        src.write("tegmentum:iam", "member", args, b"v1".to_vec(), rev(iam(), 100))
            .unwrap();
        src.write("tegmentum:iam", "member", args, b"v2".to_vec(), rev(iam(), 100))
            .unwrap();
        // Value updates in place; head unchanged.
        assert_eq!(src.head().unwrap(), rev(iam(), 100));
        let hit = match src.resolve(&query_any()) {
            Resolution::Resolved(ev) => ev,
            other => panic!("expected Resolved, got {other:?}"),
        };
        assert_eq!(hit.value, b"v2");
    }

    #[test]
    fn write_backwards_is_refused_not_silently_accepted() {
        let src = source();
        src.write("tegmentum:iam", "member", b"a", b"y".to_vec(), rev(iam(), 200))
            .unwrap();
        let err = src
            .write("tegmentum:iam", "member", b"a", b"y".to_vec(), rev(iam(), 100))
            .unwrap_err();
        assert!(matches!(err, WriteError::NotMonotonic));
        // Head must not have moved.
        assert_eq!(src.head().unwrap(), rev(iam(), 200));
    }

    #[test]
    fn write_from_foreign_source_is_refused() {
        let src = source();
        let err = src
            .write("tegmentum:iam", "member", b"a", b"y".to_vec(), rev(other(), 100))
            .unwrap_err();
        assert!(matches!(err, WriteError::ForeignSource { .. }));
        assert!(src.head().is_none());
    }

    // ─── Resolve ───────────────────────────────────────────────────

    #[test]
    fn resolve_before_any_write_returns_source_unavailable() {
        let src = source();
        assert!(matches!(
            src.resolve(&query_any()),
            Resolution::Unavailable(UnavailableReason::SourceUnavailable)
        ));
    }

    #[test]
    fn resolve_any_returns_latest_value_with_head_revision() {
        let src = source();
        src.write(
            "tegmentum:iam",
            "member",
            b"subject=alice,project=project-x",
            b"true".to_vec(),
            rev(iam(), 100),
        )
        .unwrap();
        match src.resolve(&query_any()) {
            Resolution::Resolved(ev) => {
                assert_eq!(ev.value, b"true");
                assert_eq!(ev.revision.unwrap(), rev(iam(), 100));
            }
            other => panic!("expected Resolved, got {other:?}"),
        }
    }

    #[test]
    fn resolve_at_least_returns_resolved_when_head_dominates() {
        let src = source();
        src.write(
            "tegmentum:iam",
            "member",
            b"subject=alice,project=project-x",
            b"true".to_vec(),
            rev(iam(), 200),
        )
        .unwrap();
        match src.resolve(&query_at_least(rev(iam(), 100))) {
            Resolution::Resolved(ev) => {
                assert_eq!(ev.value, b"true");
                assert_eq!(ev.revision.unwrap(), rev(iam(), 200));
            }
            other => panic!("expected Resolved, got {other:?}"),
        }
    }

    #[test]
    fn resolve_at_least_returns_insufficient_freshness_when_head_precedes_bound() {
        // §25 Invariant 1: head=90, bound=100 → cannot satisfy.
        let src = source();
        src.write(
            "tegmentum:iam",
            "member",
            b"subject=alice,project=project-x",
            b"true".to_vec(),
            rev(iam(), 90),
        )
        .unwrap();
        match src.resolve(&query_at_least(rev(iam(), 100))) {
            Resolution::Unavailable(UnavailableReason::InsufficientFreshness { observed }) => {
                assert_eq!(observed.unwrap(), rev(iam(), 90));
            }
            other => panic!(
                "invariant 1 — stale head must produce InsufficientFreshness, got {other:?}"
            ),
        }
    }

    #[test]
    fn resolve_at_least_from_foreign_source_returns_invalid_request() {
        // §25 Invariant 2: a bound whose source isn't ours must
        // never be compared. Fail closed with InvalidRequest.
        let src = source();
        src.write(
            "tegmentum:iam",
            "member",
            b"subject=alice,project=project-x",
            b"true".to_vec(),
            rev(iam(), 100),
        )
        .unwrap();
        match src.resolve(&query_at_least(rev(other(), 100))) {
            Resolution::Unavailable(UnavailableReason::InvalidRequest) => {}
            other => panic!("invariant 2 — cross-source must fail closed, got {other:?}"),
        }
    }

    #[test]
    fn resolve_at_least_equal_to_head_by_token_is_satisfied_without_calling_comparator() {
        // Handshake shortcut: byte-identical tokens dominate
        // trivially. We check by using a comparator that
        // *panics* on any invocation and observing the resolve
        // succeeds.
        struct PanickyComparator;
        impl RevisionComparator for PanickyComparator {
            fn compare(&self, _s: &SourceId, _a: &[u8], _b: &[u8]) -> RevisionOrder {
                panic!("resolver called the comparator unnecessarily");
            }
        }
        let src = InMemoryEvidenceSource::new(iam(), PanickyComparator);
        src.write(
            "tegmentum:iam",
            "member",
            b"subject=alice,project=project-x",
            b"true".to_vec(),
            rev(iam(), 100),
        )
        .unwrap();
        // Bound at the same token as head — comparator MUST NOT
        // be called for this path.
        match src.resolve(&query_at_least(rev(iam(), 100))) {
            Resolution::Resolved(_) => {}
            other => panic!("expected Resolved, got {other:?}"),
        }
    }

    #[test]
    fn resolve_any_returns_source_unavailable_when_key_never_written() {
        // Head advanced by a write to a *different* key; the
        // requested key has no history.
        let src = source();
        src.write(
            "tegmentum:iam",
            "member",
            b"subject=bob",
            b"true".to_vec(),
            rev(iam(), 100),
        )
        .unwrap();
        assert!(matches!(
            src.resolve(&query_any()),
            Resolution::Unavailable(UnavailableReason::SourceUnavailable)
        ));
    }
}
