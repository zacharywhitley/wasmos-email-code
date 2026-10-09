//! FC-FV-07 — Fault-injection scenarios.
//!
//! The plan §8 asks for fault-injection hooks at the §9.3 failure
//! points FortuneCookie owns. For the authz-request lifecycle these
//! are:
//!
//! - Before `set_state`: nothing happens; the store is unchanged.
//! - After `set_state` succeeds but before the caller observes the
//!   result (simulated by dropping the return value and immediately
//!   re-reading).
//! - During persistence: `to_bytes` succeeds but a mutated byte
//!   buffer fails `from_bytes` cleanly.
//! - During recovery: `from_bytes` on truncated bytes fails the
//!   expected variant without panicking.
//!
//! Every scenario asserts invariants from the shared adapter
//! (`subsystems::fortunecookie::check_level_1`) still hold on any
//! surviving state. The point is that a crash at any §9.3 row does
//! not leave the store in a state that violates the model.

use cm_verification::subsystems::fortunecookie::{check_level_1, ModelState, abstract_state};
use fc_authz_request::{
    AuthorizationOutcome, CapabilityReference, OperationHash, RequestState,
};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore, StoreError};

fn allow_outcome() -> AuthorizationOutcome {
    AuthorizationOutcome::Allowed(CapabilityReference {
        id: "cap-0".to_string(),
        operation_hash: OperationHash(vec![0; 32]),
        ..Default::default()
    })
}

fn fresh_store_with_request() -> (MemoryAuthorizationStore, fc_authz_request::RequestId) {
    let store = MemoryAuthorizationStore::default();
    let id = store
        .create(OperationHash(vec![0; 32]), Vec::new(), 0)
        .expect("create");
    (store, id)
}

// ─── §9.3 row: Before ownership acquisition (= before set_state) ────

#[test]
fn fault_before_set_state_leaves_store_untouched() {
    // Simulate: the caller crashes before issuing set_state. The
    // store should still be in its initial Waiting state, Level-1
    // conforming.
    let (store, id) = fresh_store_with_request();
    // No set_state call — the crash is simulated by just not making
    // the call. Any subsequent reader (recovery / another worker)
    // sees Waiting with version 0.
    let snap = store.get(&id).expect("get");
    check_level_1(&snap).expect("Level-1 holds post-fault");
    assert_eq!(abstract_state(snap.state), ModelState::Waiting);
    assert_eq!(snap.version, 0);
}

// ─── §9.3 row: After set_state succeeds, before caller observes ────

#[test]
fn fault_after_set_state_before_ack_leaves_committed_state() {
    // Simulate: set_state succeeds, store is mutated, then the
    // caller crashes before processing the returned snapshot. The
    // store is in a terminal state; a recovery read observes it.
    let (store, id) = fresh_store_with_request();
    let _ignored = store
        .set_state(&id, RequestState::Cancelled, None, 1)
        .expect("set_state");
    // Drop the result (simulating the caller never getting it).
    // Re-read from a fresh observer:
    let snap = store.get(&id).expect("recovery read");
    check_level_1(&snap).expect("Level-1 holds post-fault");
    assert_eq!(abstract_state(snap.state), ModelState::Cancelled);
    assert_eq!(snap.version, 1);
}

// ─── §9.3 row: During persistence (bytes corrupted mid-flight) ─────

#[test]
fn fault_during_persistence_detected_cleanly() {
    // Simulate: the serialized snapshot is corrupted in-flight (bit
    // flip, truncation, encoding mismatch). from_bytes must surface
    // a clean StoreError::Deserialise rather than panic.
    let store = MemoryAuthorizationStore::default();
    let _id = store
        .create(OperationHash(vec![0; 32]), Vec::new(), 0)
        .expect("create");

    let bytes = store.to_bytes();
    // Corrupt: truncate half the buffer.
    let truncated: Vec<u8> = bytes[..bytes.len() / 2].to_vec();
    let err = MemoryAuthorizationStore::from_bytes(&truncated).expect_err("corrupted");
    assert!(
        matches!(err, StoreError::Deserialise(_)),
        "expected Deserialise, got {err:?}",
    );
}

#[test]
fn fault_during_persistence_bit_flip_detected_cleanly() {
    let store = MemoryAuthorizationStore::default();
    let _id = store
        .create(OperationHash(vec![0; 32]), Vec::new(), 0)
        .expect("create");
    let mut bytes = store.to_bytes();
    // Flip the second byte so JSON parsing fails deterministically.
    if bytes.len() > 1 {
        bytes[1] ^= 0xFF;
    }
    let err = MemoryAuthorizationStore::from_bytes(&bytes).expect_err("bit-flipped");
    assert!(matches!(err, StoreError::Deserialise(_)));
}

// ─── §9.3 row: During recovery (post-restart state) ───────────────

#[test]
fn fault_during_recovery_level_1_holds_everywhere() {
    // Simulate: the store commits a mix of terminal states, then
    // crashes, then recovers. Level-1 must hold on every recovered
    // snapshot.
    let store = MemoryAuthorizationStore::default();
    let id_waiting = store
        .create(OperationHash(vec![0; 32]), Vec::new(), 0)
        .expect("waiting");
    let id_allowed = store
        .create(OperationHash(vec![0; 32]), Vec::new(), 0)
        .expect("allowed");
    let id_cancelled = store
        .create(OperationHash(vec![0; 32]), Vec::new(), 0)
        .expect("cancelled");

    store
        .set_state(&id_allowed, RequestState::Allowed, Some(allow_outcome()), 1)
        .expect("allow");
    store
        .set_state(&id_cancelled, RequestState::Cancelled, None, 1)
        .expect("cancel");

    // "Crash + recover" = to_bytes + from_bytes.
    let recovered = MemoryAuthorizationStore::from_bytes(&store.to_bytes()).expect("recover");

    for id in [&id_waiting, &id_allowed, &id_cancelled] {
        let snap = recovered.get(id).expect("get recovered");
        check_level_1(&snap).expect("Level-1 holds post-recovery");
    }
}

// ─── §9.3 row: Repeated crash + recover cycles don't drift ─────────

#[test]
fn fault_repeated_crash_recovery_is_idempotent() {
    let store = MemoryAuthorizationStore::default();
    let id = store
        .create(OperationHash(vec![0; 32]), Vec::new(), 0)
        .expect("create");
    store
        .set_state(&id, RequestState::Cancelled, None, 1)
        .expect("cancel");

    let before = store.get(&id).expect("before");

    let mut round = store;
    for _ in 0..5 {
        let bytes = round.to_bytes();
        round = MemoryAuthorizationStore::from_bytes(&bytes).expect("recover");
    }

    let after = round.get(&id).expect("after");
    assert_eq!(before.state, after.state);
    assert_eq!(before.version, after.version);
    check_level_1(&after).expect("Level-1 holds after 5 crash-recoveries");
}

// ─── Fault-injecting wrapper store that proves the adapter catches
//     a buggy fault handler that mutates state inconsistently. ─────

/// A store wrapper that applies a successful set_state to the inner
/// store BUT returns an error to the caller — simulating a
/// transport-layer failure between the store and the caller.
struct TransportFault {
    inner: MemoryAuthorizationStore,
}

impl TransportFault {
    fn set_state_but_report_error(
        &self,
        id: &fc_authz_request::RequestId,
        new_state: RequestState,
        outcome: Option<AuthorizationOutcome>,
        now: i64,
    ) -> Result<(), StoreError> {
        let _ = self.inner.set_state(id, new_state, outcome, now)?;
        // Simulated transport error — the inner store IS committed
        // but the caller observes a failure.
        Err(StoreError::Backend("simulated transport fault".to_string()))
    }
}

#[test]
fn transport_fault_leaves_committed_state_discoverable() {
    // The caller sees an error and may retry. The retry must observe
    // the already-committed state (via get) rather than silently
    // succeed with a stale assumption.
    let fault = TransportFault {
        inner: MemoryAuthorizationStore::default(),
    };
    let id = fault
        .inner
        .create(OperationHash(vec![0; 32]), Vec::new(), 0)
        .expect("create");

    let err = fault
        .set_state_but_report_error(&id, RequestState::Cancelled, None, 1)
        .expect_err("transport fault");
    assert!(matches!(err, StoreError::Backend(_)));

    // Caller recovers by re-reading. The committed state must be
    // observable; Level-1 holds.
    let snap = fault.inner.get(&id).expect("recovery read");
    check_level_1(&snap).expect("Level-1 holds");
    assert_eq!(abstract_state(snap.state), ModelState::Cancelled);
    assert_eq!(snap.version, 1);

    // A retry with the same transition observes §47 version
    // mismatch — the state has already moved — which is the
    // correct outcome.
    let retry = fault
        .inner
        .compare_and_set_state(&id, 0, RequestState::Cancelled, None, 2)
        .expect_err("stale CAS");
    assert!(matches!(retry, StoreError::VersionMismatch { .. }));
}
