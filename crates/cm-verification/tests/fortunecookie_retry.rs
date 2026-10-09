//! FC-FV-07 — Retry + recovery + attempt identity.
//!
//! Pairs with:
//! - `verification/fortunecookie/tla/FortuneCookieRetry.tla`
//!
//! Three contracts covered:
//!
//! 1. **§26 idempotent-replay.** A `submit_value` call with a
//!    `response_id` the store has already seen for the same
//!    `(requirement, value)` pair is a no-op — the store does not
//!    mutate twice.
//!
//! 2. **§26 conflict rejection.** A `submit_value` with a reused
//!    `response_id` carrying a divergent `(requirement, value)` pair
//!    fails with `ResponseIdConflict`.
//!
//! 3. **§75 restart-and-recover.** `to_bytes` / `from_bytes` on
//!    `MemoryAuthorizationStore` round-trips the lifecycle state;
//!    Level-1 conformance holds before and after.
//!
//! Scope note: §47 CAS retry is already covered by FC-FV-04; this
//! slice does not re-exercise it.

use cm_verification::subsystems::fortunecookie::{abstract_state, check_level_1, ModelState};
use fc_authz_request::{
    AuthorizationOutcome, CapabilityReference, OperationHash, Provenance, Requirement,
    RequirementId, RequestState, SatisfiedValue,
};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore, StoreError};

fn req(id: &str) -> Requirement {
    Requirement {
        id: RequirementId::new(id),
        resolver_kind: "deterministic".to_string(),
        attribute: "fact".to_string(),
        details: None,
        satisfied: None,
        provenance: None,
        target_principal: None,
    }
}

fn provenance_with_rid(at: i64, rid: &str) -> Provenance {
    Provenance {
        resolver_kind: "deterministic".to_string(),
        authenticated_principal: None,
        at,
        response_id: Some(rid.to_string()),
    }
}

fn allow_outcome() -> AuthorizationOutcome {
    AuthorizationOutcome::Allowed(CapabilityReference {
        id: "cap-0".to_string(),
        operation_hash: OperationHash(vec![0; 32]),
        ..Default::default()
    })
}

// ─── §26 idempotent replay ─────────────────────────────────────────

#[test]
fn double_submit_same_response_id_is_idempotent() {
    let store = MemoryAuthorizationStore::default();
    let id = store
        .create(OperationHash(vec![0; 32]), vec![req("q0")], 0)
        .expect("create");

    let first = store
        .submit_value(
            &id,
            &RequirementId::new("q0"),
            SatisfiedValue::Boolean(true),
            provenance_with_rid(1, "rid-A"),
            1,
        )
        .expect("first submit applied");

    // Second submit under the SAME response_id with the SAME value.
    // Must be an idempotent no-op; the store returns the same
    // snapshot and does not raise.
    let second = store
        .submit_value(
            &id,
            &RequirementId::new("q0"),
            SatisfiedValue::Boolean(true),
            provenance_with_rid(2, "rid-A"),
            2,
        )
        .expect("second submit (idempotent)");

    assert_eq!(first.version, second.version, "idempotent no-op");
}

// ─── §26 conflict rejection ────────────────────────────────────────

#[test]
fn divergent_submit_under_same_response_id_is_rejected() {
    let store = MemoryAuthorizationStore::default();
    let id = store
        .create(OperationHash(vec![0; 32]), vec![req("q0"), req("q1")], 0)
        .expect("create");

    store
        .submit_value(
            &id,
            &RequirementId::new("q0"),
            SatisfiedValue::Boolean(true),
            provenance_with_rid(1, "rid-A"),
            1,
        )
        .expect("first submit applied");

    // Same response_id, different requirement → ResponseIdConflict.
    let err = store
        .submit_value(
            &id,
            &RequirementId::new("q1"),
            SatisfiedValue::Boolean(true),
            provenance_with_rid(2, "rid-A"),
            2,
        )
        .expect_err("conflict expected");
    assert!(
        matches!(err, StoreError::ResponseIdConflict { .. }),
        "expected ResponseIdConflict, got {err:?}",
    );

    // Store state must be unchanged.
    let snap = store.get(&id).expect("get");
    let q0 = snap.requirements.iter().find(|r| r.id.as_str() == "q0").unwrap();
    let q1 = snap.requirements.iter().find(|r| r.id.as_str() == "q1").unwrap();
    assert!(q0.satisfied.is_some());
    assert!(q1.satisfied.is_none(), "store must not mutate on conflict");
}

// ─── §75 restart-and-recover ───────────────────────────────────────

#[test]
fn restart_round_trip_preserves_level_1_conformance() {
    let store = MemoryAuthorizationStore::default();
    // Create 3 requests in distinct lifecycle states.
    let r_waiting = store
        .create(OperationHash(vec![0; 32]), vec![req("q0")], 0)
        .expect("waiting");
    let r_allowed = store
        .create(OperationHash(vec![0; 32]), Vec::new(), 0)
        .expect("to-be-allowed");
    let r_cancelled = store
        .create(OperationHash(vec![0; 32]), Vec::new(), 0)
        .expect("to-be-cancelled");

    store
        .set_state(&r_allowed, RequestState::Allowed, Some(allow_outcome()), 1)
        .expect("allow");
    store
        .set_state(&r_cancelled, RequestState::Cancelled, None, 1)
        .expect("cancel");

    // Snapshot each on original store.
    let before_waiting = store.get(&r_waiting).expect("get waiting");
    let before_allowed = store.get(&r_allowed).expect("get allowed");
    let before_cancelled = store.get(&r_cancelled).expect("get cancelled");

    // Serialize + deserialize = simulated restart.
    let bytes = store.to_bytes();
    let restored = MemoryAuthorizationStore::from_bytes(&bytes).expect("from_bytes");

    // Snapshots must match pre-restart; Level-1 holds across restart.
    let after_waiting = restored.get(&r_waiting).expect("get waiting");
    let after_allowed = restored.get(&r_allowed).expect("get allowed");
    let after_cancelled = restored.get(&r_cancelled).expect("get cancelled");

    assert_eq!(before_waiting.state, after_waiting.state);
    assert_eq!(before_allowed.state, after_allowed.state);
    assert_eq!(before_cancelled.state, after_cancelled.state);
    assert_eq!(before_waiting.version, after_waiting.version);
    assert_eq!(before_allowed.version, after_allowed.version);
    assert_eq!(before_cancelled.version, after_cancelled.version);

    for snap in [&after_waiting, &after_allowed, &after_cancelled] {
        check_level_1(snap).expect("Level-1 holds post-restart");
    }

    assert_eq!(abstract_state(after_waiting.state), ModelState::Waiting);
    assert_eq!(abstract_state(after_allowed.state), ModelState::Allowed);
    assert_eq!(abstract_state(after_cancelled.state), ModelState::Cancelled);
}

#[test]
fn restart_preserves_response_id_dedup_index() {
    let store = MemoryAuthorizationStore::default();
    let id = store
        .create(OperationHash(vec![0; 32]), vec![req("q0")], 0)
        .expect("create");

    store
        .submit_value(
            &id,
            &RequirementId::new("q0"),
            SatisfiedValue::Boolean(true),
            provenance_with_rid(1, "rid-A"),
            1,
        )
        .expect("submit");

    // Restart.
    let bytes = store.to_bytes();
    let restored = MemoryAuthorizationStore::from_bytes(&bytes).expect("from_bytes");

    // §26 dedup must survive: re-submitting under rid-A with a
    // divergent value against the restored store still fails.
    let err = restored
        .submit_value(
            &id,
            &RequirementId::new("q0"),
            SatisfiedValue::Boolean(false),
            provenance_with_rid(2, "rid-A"),
            2,
        )
        .expect_err("conflict after restart");
    assert!(matches!(err, StoreError::ResponseIdConflict { .. }));
}
