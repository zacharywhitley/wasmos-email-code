//! In-memory reference substrate for the Phase 2 continuity KV resource profile.
//!
//! This crate is pure domain logic. It has no dependency on the semantic-model
//! crate (`wasm-continuity`) and no notion of transport, engines, or async
//! runtimes. A separate profile crate is expected to bridge this store's
//! outcomes to `EffectStatus`.
//!
//! Guarantees relied on by the profile layer:
//!
//! * every mutation is addressed by an [`op.id`](KvOp::id) — replaying the
//!   same op is a lookup, not a re-mutation;
//! * every applied op is preserved in an in-memory journal, queryable by op
//!   id via [`KvStore::lookup_op`], so a caller that lost the acknowledgement
//!   can still reconcile;
//! * the full store (data plus journal) round-trips through
//!   [`KvStore::snapshot`] / [`KvStore::restore`] so logical KV state can
//!   move across a continuity boundary without losing the reconciliation
//!   evidence;
//! * failures can be injected at the two points the parent design cares
//!   about — before commit (the store is untouched, the caller sees an
//!   error) and between commit and acknowledgement (the store is mutated
//!   and journalled, but the caller only learns the outcome is
//!   [`KvOpOutcome::Uncertain`]). The second case is precisely the
//!   substrate condition that makes the `Indeterminate` effect state
//!   necessary.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// A single request against the store.
///
/// The [`id`](Self::id) is the reconciliation handle — it must be stable
/// across the caller's retries. [`idempotency_key`](Self::idempotency_key) is
/// carried alongside so a profile layer can echo it into an
/// `EffectState::idempotency_key` without a second lookup; the store itself
/// does not deduplicate on that field.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct KvOp {
    /// Reconciliation handle — must be stable across the caller's
    /// retries and across a freeze/restore boundary. Replays of the
    /// same id are looked up in the journal rather than reapplied.
    pub id: String,
    /// Optional caller-supplied idempotency token. Carried alongside so
    /// a profile layer can echo it into the `idempotency_key` field of
    /// its `EffectState` without a second lookup; the store itself
    /// does not deduplicate on this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    /// The concrete operation to perform — `Get`, `Put`, or `Delete`
    /// against a `(namespace, key)` pair.
    pub kind: KvOpKind,
}

/// One of the three operations a [`KvOp`] can carry against a
/// `(namespace, key)` pair. Serialised as tagged JSON with the `op`
/// discriminator (`get` / `put` / `delete`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum KvOpKind {
    /// Read the current value at `(namespace, key)`. Records
    /// [`KvOpOutcome::Committed { previous }`](KvOpOutcome::Committed)
    /// where `previous` is the observed value (or `None` on a miss).
    Get {
        /// Namespace to read from. Must have been declared via
        /// [`KvStore::create_namespace`].
        namespace: String,
        /// Key within the namespace to read.
        key: String,
    },
    /// Write `value` at `(namespace, key)`, overwriting any existing
    /// entry. Records [`KvOpOutcome::Committed { previous }`](KvOpOutcome::Committed)
    /// where `previous` is the value the write displaced.
    Put {
        /// Namespace to write into. Must have been declared via
        /// [`KvStore::create_namespace`].
        namespace: String,
        /// Key within the namespace to write.
        key: String,
        /// New value bytes. Opaque to the store.
        value: Vec<u8>,
    },
    /// Remove the entry at `(namespace, key)`. Records
    /// [`KvOpOutcome::Committed { previous }`](KvOpOutcome::Committed)
    /// where `previous` is the removed value (or `None` on a miss).
    Delete {
        /// Namespace to delete from. Must have been declared via
        /// [`KvStore::create_namespace`].
        namespace: String,
        /// Key within the namespace to delete.
        key: String,
    },
}

/// The result of applying a [`KvOp`], as recorded in the journal.
///
/// * [`Committed`](Self::Committed) — the store was consulted (for `Get`) or
///   mutated (for `Put` / `Delete`); `previous` is the value observed before
///   the operation, or `None` for a miss.
/// * [`Rejected`](Self::Rejected) — the op was refused by policy. Reserved
///   for future rejection paths; not produced by the current implementation.
/// * [`Uncertain`](Self::Uncertain) — the caller cannot know whether the
///   mutation took, but the store may or may not have applied it. See
///   [`KvFailurePoint::AfterCommitBeforeAck`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum KvOpOutcome {
    /// The store observed (Get) or applied (Put / Delete) the op. A
    /// profile layer maps this to a `Succeeded` reconciliation
    /// outcome in the semantic model.
    Committed {
        /// Value that was present at the key before the op ran, or
        /// `None` if the key was absent. For `Get` this is what the
        /// caller reads; for `Put` and `Delete` it is the displaced
        /// value.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        previous: Option<Vec<u8>>,
    },
    /// The op was refused by policy. Reserved for future rejection
    /// paths; not produced by the current implementation but part of
    /// the wire shape so profile-layer mapping code can enumerate
    /// every variant.
    Rejected {
        /// Human-readable reason the op was refused.
        reason: String,
    },
    /// The caller cannot know whether the mutation took, but the
    /// store may or may not have applied it — the substrate condition
    /// that makes the semantic model's `Indeterminate` effect status
    /// necessary. See [`KvFailurePoint::AfterCommitBeforeAck`].
    Uncertain,
}

/// Failure modes surfaced by [`KvStore::apply`]. A `Result::Err` here
/// means the store was not mutated and the caller can safely retry
/// (or drop the op); the `Uncertain` case that must not be retried
/// blindly is signalled via [`KvOpOutcome::Uncertain`] on the `Ok`
/// side instead.
#[derive(Debug, Error)]
pub enum KvError {
    /// The op named a namespace that was never declared with
    /// [`KvStore::create_namespace`] (and did not arrive via a
    /// [`KvStore::restore`] snapshot that carried it).
    #[error("unknown namespace: {0}")]
    UnknownNamespace(String),
    /// A previously-armed [`KvFailurePoint::BeforeCommit`] injection
    /// fired — the store is untouched. Tests use this to prove the
    /// caller's retry semantics are safe on pre-commit failures.
    #[error("injected pre-commit failure")]
    InjectedBeforeCommit,
}

/// Where in the apply path an injected failure should fire.
///
/// The two variants correspond to the two substrate conditions the parent
/// design distinguishes: a failure the caller can safely treat as "did not
/// happen" versus one the caller must treat as `Indeterminate`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KvFailurePoint {
    /// The next [`KvStore::apply`] returns
    /// [`KvError::InjectedBeforeCommit`] — the store is untouched, the
    /// journal is untouched, the caller sees an error. Safe to retry.
    BeforeCommit,
    /// The next [`KvStore::apply`] mutates the store and journals the
    /// outcome, but returns [`KvOpOutcome::Uncertain`] rather than
    /// `Committed`. The caller cannot safely retry blindly — this is
    /// precisely the substrate condition that requires the
    /// `Indeterminate` effect status.
    AfterCommitBeforeAck,
}

/// Serialisable full state of a [`KvStore`], including the op journal.
///
/// The journal is part of the snapshot on purpose — a snapshot that dropped
/// it would defeat the reconciliation path, because a caller that survived
/// the boundary would no longer be able to ask "did my op actually happen?"
/// via [`KvStore::lookup_op`].
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct KvSnapshot {
    namespaces: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    journal: BTreeMap<String, KvOpOutcome>,
    op_order: Vec<String>,
}

#[derive(Debug, Default)]
struct Inner {
    namespaces: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    journal: BTreeMap<String, KvOpOutcome>,
    op_order: Vec<String>,
    armed_failure: Option<KvFailurePoint>,
}

/// In-memory reference KV substrate. Namespaced key-value storage plus
/// an op-id-keyed journal that records every applied [`KvOp`] outcome
/// so a caller that lost the acknowledgement can reconcile via
/// [`lookup_op`](Self::lookup_op). Used by the higher-level
/// `wasm-continuity-kv` profile crate as the reference backend behind
/// its `ResourceProfile` impl; production embedders swap in a real KV
/// adapter with the same journal contract.
#[derive(Debug, Default)]
pub struct KvStore {
    inner: Mutex<Inner>,
}

impl KvStore {
    /// Construct an empty store. Callers must
    /// [`create_namespace`](Self::create_namespace) any namespace they
    /// intend to use before dispatching ops against it.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Declares a namespace. Ops targeting a namespace that was never
    /// declared fail with [`KvError::UnknownNamespace`].
    pub fn create_namespace(&self, namespace: impl Into<String>) {
        let mut inner = self.inner.lock().expect("kv store mutex poisoned");
        inner.namespaces.entry(namespace.into()).or_default();
    }

    /// True when [`create_namespace`](Self::create_namespace) has previously
    /// been called for `namespace` (or when the namespace was populated via
    /// [`restore`](Self::restore)). Used by
    /// [`KvResourceProfile::freeze_resource`](../wasm_continuity_kv/struct.KvResourceProfile.html#method.freeze_resource)
    /// to validate the `logical_id` the workload passed in.
    #[must_use]
    pub fn contains_namespace(&self, namespace: &str) -> bool {
        let inner = self.inner.lock().expect("kv store mutex poisoned");
        inner.namespaces.contains_key(namespace)
    }

    /// Arms the next [`apply`](Self::apply) to simulate a failure at `point`.
    /// Consumed on use; replays that hit the journal do not consume it.
    pub fn inject_failure(&self, point: KvFailurePoint) {
        let mut inner = self.inner.lock().expect("kv store mutex poisoned");
        inner.armed_failure = Some(point);
    }

    /// Applies `op`. Replays of a previously-seen [`op.id`](KvOp::id) return
    /// the journalled outcome without touching the store.
    pub fn apply(&self, op: KvOp) -> Result<KvOpOutcome, KvError> {
        let mut inner = self.inner.lock().expect("kv store mutex poisoned");

        if let Some(existing) = inner.journal.get(&op.id) {
            return Ok(existing.clone());
        }

        let namespace = match &op.kind {
            KvOpKind::Get { namespace, .. }
            | KvOpKind::Put { namespace, .. }
            | KvOpKind::Delete { namespace, .. } => namespace,
        };
        if !inner.namespaces.contains_key(namespace) {
            return Err(KvError::UnknownNamespace(namespace.clone()));
        }

        let armed = inner.armed_failure.take();
        if matches!(armed, Some(KvFailurePoint::BeforeCommit)) {
            return Err(KvError::InjectedBeforeCommit);
        }

        let previous = match &op.kind {
            KvOpKind::Get { namespace, key } => inner
                .namespaces
                .get(namespace)
                .and_then(|m| m.get(key))
                .cloned(),
            KvOpKind::Put {
                namespace,
                key,
                value,
            } => {
                let bucket = inner
                    .namespaces
                    .get_mut(namespace)
                    .expect("namespace existence checked above");
                bucket.insert(key.clone(), value.clone())
            }
            KvOpKind::Delete { namespace, key } => {
                let bucket = inner
                    .namespaces
                    .get_mut(namespace)
                    .expect("namespace existence checked above");
                bucket.remove(key)
            }
        };

        let recorded = KvOpOutcome::Committed { previous };
        inner.journal.insert(op.id.clone(), recorded.clone());
        inner.op_order.push(op.id);

        if matches!(armed, Some(KvFailurePoint::AfterCommitBeforeAck)) {
            return Ok(KvOpOutcome::Uncertain);
        }
        Ok(recorded)
    }

    /// Returns the recorded outcome of a previously-applied op, if any.
    #[must_use]
    pub fn lookup_op(&self, op_id: &str) -> Option<KvOpOutcome> {
        let inner = self.inner.lock().expect("kv store mutex poisoned");
        inner.journal.get(op_id).cloned()
    }

    /// Snapshots the full store, including the op journal.
    #[must_use]
    pub fn snapshot(&self) -> KvSnapshot {
        let inner = self.inner.lock().expect("kv store mutex poisoned");
        KvSnapshot {
            namespaces: inner.namespaces.clone(),
            journal: inner.journal.clone(),
            op_order: inner.op_order.clone(),
        }
    }

    /// Rebuilds a store from a snapshot. The journal is restored, so
    /// [`lookup_op`](Self::lookup_op) works for ops applied before the
    /// snapshot.
    #[must_use]
    pub fn restore(snapshot: KvSnapshot) -> Self {
        Self {
            inner: Mutex::new(Inner {
                namespaces: snapshot.namespaces,
                journal: snapshot.journal,
                op_order: snapshot.op_order,
                armed_failure: None,
            }),
        }
    }

    /// Op ids in the order they were first applied. Primarily for tests
    /// and reconciliation tooling.
    #[must_use]
    pub fn journal_ids(&self) -> Vec<String> {
        let inner = self.inner.lock().expect("kv store mutex poisoned");
        inner.op_order.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_with_ns() -> KvStore {
        let s = KvStore::new();
        s.create_namespace("demo");
        s
    }

    fn put(id: &str, key: &str, value: &[u8]) -> KvOp {
        KvOp {
            id: id.into(),
            idempotency_key: Some(format!("idem-{id}")),
            kind: KvOpKind::Put {
                namespace: "demo".into(),
                key: key.into(),
                value: value.to_vec(),
            },
        }
    }

    fn get(id: &str, key: &str) -> KvOp {
        KvOp {
            id: id.into(),
            idempotency_key: None,
            kind: KvOpKind::Get {
                namespace: "demo".into(),
                key: key.into(),
            },
        }
    }

    #[test]
    fn unknown_namespace_is_rejected() {
        let s = KvStore::new();
        let err = s.apply(put("op-1", "k", b"v")).unwrap_err();
        assert!(matches!(err, KvError::UnknownNamespace(ref n) if n == "demo"));
    }

    #[test]
    fn idempotent_replay_returns_recorded_outcome_and_does_not_mutate() {
        let s = store_with_ns();

        let first = s.apply(put("op-1", "k", b"v1")).unwrap();
        assert!(matches!(first, KvOpOutcome::Committed { previous: None }));

        let second_write = put("op-2", "k", b"v2");
        s.apply(second_write).unwrap();

        let replay = s.apply(put("op-1", "k", b"v-different")).unwrap();
        assert_eq!(replay, KvOpOutcome::Committed { previous: None });

        let current = s.apply(get("op-3", "k")).unwrap();
        assert_eq!(
            current,
            KvOpOutcome::Committed {
                previous: Some(b"v2".to_vec()),
            }
        );

        assert_eq!(s.journal_ids(), vec!["op-1", "op-2", "op-3"]);
    }

    #[test]
    fn lookup_op_returns_journalled_outcome() {
        let s = store_with_ns();
        s.apply(put("op-1", "k", b"v1")).unwrap();
        let looked = s.lookup_op("op-1").unwrap();
        assert_eq!(looked, KvOpOutcome::Committed { previous: None });
        assert!(s.lookup_op("op-missing").is_none());
    }

    #[test]
    fn snapshot_and_restore_preserve_data_and_journal() {
        let s = store_with_ns();
        s.apply(put("op-1", "k1", b"v1")).unwrap();
        s.apply(put("op-2", "k1", b"v2")).unwrap();
        s.apply(put("op-3", "k2", b"w1")).unwrap();

        let snap = s.snapshot();
        let json = serde_json::to_string(&snap).unwrap();
        let round: KvSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(snap, round);

        let restored = KvStore::restore(round);
        assert_eq!(
            restored.lookup_op("op-2"),
            Some(KvOpOutcome::Committed {
                previous: Some(b"v1".to_vec()),
            })
        );

        let read = restored.apply(get("op-4", "k1")).unwrap();
        assert_eq!(
            read,
            KvOpOutcome::Committed {
                previous: Some(b"v2".to_vec()),
            }
        );
        assert_eq!(restored.journal_ids(), vec!["op-1", "op-2", "op-3", "op-4"]);
    }

    #[test]
    fn before_commit_failure_leaves_store_untouched() {
        let s = store_with_ns();
        s.apply(put("seed", "k", b"seed")).unwrap();

        s.inject_failure(KvFailurePoint::BeforeCommit);
        let err = s.apply(put("op-fail", "k", b"never")).unwrap_err();
        assert!(matches!(err, KvError::InjectedBeforeCommit));

        assert!(s.lookup_op("op-fail").is_none());
        let after = s.apply(get("op-check", "k")).unwrap();
        assert_eq!(
            after,
            KvOpOutcome::Committed {
                previous: Some(b"seed".to_vec()),
            }
        );
        assert_eq!(s.journal_ids(), vec!["seed", "op-check"]);
    }

    #[test]
    fn after_commit_before_ack_returns_uncertain_but_log_shows_committed() {
        let s = store_with_ns();
        s.apply(put("seed", "k", b"seed")).unwrap();

        s.inject_failure(KvFailurePoint::AfterCommitBeforeAck);
        let outcome = s.apply(put("op-uncertain", "k", b"applied")).unwrap();
        assert_eq!(outcome, KvOpOutcome::Uncertain);

        let journalled = s.lookup_op("op-uncertain").unwrap();
        assert_eq!(
            journalled,
            KvOpOutcome::Committed {
                previous: Some(b"seed".to_vec()),
            }
        );

        let read = s.apply(get("op-read", "k")).unwrap();
        assert_eq!(
            read,
            KvOpOutcome::Committed {
                previous: Some(b"applied".to_vec()),
            }
        );
    }

    #[test]
    fn failure_arming_is_consumed_by_a_single_apply() {
        let s = store_with_ns();

        s.inject_failure(KvFailurePoint::BeforeCommit);
        assert!(s.apply(put("op-1", "k", b"v1")).is_err());

        let ok = s.apply(put("op-2", "k", b"v2")).unwrap();
        assert!(matches!(ok, KvOpOutcome::Committed { .. }));
    }

    #[test]
    fn replay_does_not_consume_armed_failure() {
        let s = store_with_ns();
        s.apply(put("op-1", "k", b"v1")).unwrap();

        s.inject_failure(KvFailurePoint::BeforeCommit);
        let replay = s.apply(put("op-1", "k", b"ignored")).unwrap();
        assert_eq!(replay, KvOpOutcome::Committed { previous: None });

        let err = s.apply(put("op-2", "k", b"v2")).unwrap_err();
        assert!(matches!(err, KvError::InjectedBeforeCommit));
    }
}
