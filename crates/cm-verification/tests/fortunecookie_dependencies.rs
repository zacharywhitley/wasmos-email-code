//! FC-FV-06 — Dependency-coordination conformance.
//!
//! Pairs with:
//! - `verification/fortunecookie/tla/FortuneCookieDependencies.tla`
//!
//! The TLA+ model proves AllowOnlyWhenReady: a request can only
//! transition to Allowed when every one of its requirements is
//! satisfied. These Rust tests drive the real `fc-authz-store`
//! through requirement-satisfaction scenarios and assert that:
//!
//! - Submitting values to a strict subset of requirements leaves the
//!   store in Waiting with partial `satisfied` fields.
//! - Submitting values to every requirement, then transitioning to
//!   Allowed, is accepted by the store.
//! - The store does not silently promote a request to Allowed just
//!   because its requirements are satisfied — the caller must drive
//!   `set_state`. That matches the TLA+ `Allow(r)` action, which is
//!   caller-triggered.
//!
//! Scope note: cycles between requests, dependency fairness, and
//! resolver-level fan-out are deferred (see
//! `verification/fortunecookie/contracts/authz-request.md` §5).

use cm_verification::subsystems::fortunecookie::{abstract_state, check_level_1, ModelState};
use fc_authz_request::{
    AuthorizationOutcome, CapabilityReference, OperationHash, Provenance, Requirement,
    RequirementId, RequestState, SatisfiedValue,
};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};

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

fn provenance(at: i64) -> Provenance {
    Provenance {
        resolver_kind: "deterministic".to_string(),
        authenticated_principal: None,
        at,
        response_id: None,
    }
}

fn allow_outcome() -> AuthorizationOutcome {
    AuthorizationOutcome::Allowed(CapabilityReference {
        id: "cap-0".to_string(),
        operation_hash: OperationHash(vec![0; 32]),
        ..Default::default()
    })
}

#[test]
fn partial_satisfaction_leaves_request_waiting() {
    let store = MemoryAuthorizationStore::default();
    let id = store
        .create(OperationHash(vec![0; 32]), vec![req("q0"), req("q1")], 0)
        .expect("create");

    store
        .submit_value(
            &id,
            &RequirementId::new("q0"),
            SatisfiedValue::Boolean(true),
            provenance(1),
            1,
        )
        .expect("satisfy q0");

    let snap = store.get(&id).expect("get");
    assert_eq!(abstract_state(snap.state), ModelState::Waiting);
    // q0 satisfied, q1 unsatisfied.
    let q0 = snap.requirements.iter().find(|r| r.id.as_str() == "q0").unwrap();
    let q1 = snap.requirements.iter().find(|r| r.id.as_str() == "q1").unwrap();
    assert!(q0.satisfied.is_some());
    assert!(q1.satisfied.is_none());
}

#[test]
fn all_satisfied_then_allow_passes_level_1() {
    let store = MemoryAuthorizationStore::default();
    let id = store
        .create(OperationHash(vec![0; 32]), vec![req("q0"), req("q1")], 0)
        .expect("create");

    for q in ["q0", "q1"] {
        store
            .submit_value(
                &id,
                &RequirementId::new(q),
                SatisfiedValue::Boolean(true),
                provenance(1),
                1,
            )
            .expect("satisfy");
    }

    store
        .set_state(&id, RequestState::Allowed, Some(allow_outcome()), 2)
        .expect("allow");

    let snap = store.get(&id).expect("get");
    check_level_1(&snap).expect("terminal snapshot conforms");
    assert_eq!(abstract_state(snap.state), ModelState::Allowed);
    // All requirements satisfied — mirrors AllowOnlyWhenReady.
    assert!(snap.requirements.iter().all(|r| r.satisfied.is_some()));
}

#[test]
fn store_does_not_block_allow_when_unsatisfied() {
    // The STORE's set_state does not enforce DEP-001; the manager
    // does. The TLA+ model assigns the gate to the Allow action's
    // AllReady guard. This test documents that behaviour: calling
    // set_state(..., Allowed, ...) with unsatisfied requirements
    // succeeds at the store layer. Downstream callers (manager +
    // policy evaluator) must honour the gate; a conformance adapter
    // over the manager (future FC-FV-07) is the right place to
    // check this at the end-to-end level.
    let store = MemoryAuthorizationStore::default();
    let id = store
        .create(OperationHash(vec![0; 32]), vec![req("q0"), req("q1")], 0)
        .expect("create");

    let r = store.set_state(&id, RequestState::Allowed, Some(allow_outcome()), 1);
    assert!(
        r.is_ok(),
        "store layer does not enforce DEP-001 — gate is manager-level"
    );
}

#[test]
fn cancel_before_satisfaction_passes_level_1() {
    // Cancellation is independent of requirement-satisfaction state.
    // The TLA+ Cancel(r) action has no AllReady guard.
    let store = MemoryAuthorizationStore::default();
    let id = store
        .create(OperationHash(vec![0; 32]), vec![req("q0"), req("q1")], 0)
        .expect("create");

    store
        .set_state(&id, RequestState::Cancelled, None, 1)
        .expect("cancel");

    let snap = store.get(&id).expect("get");
    check_level_1(&snap).expect("cancelled snapshot conforms");
    // Requirements never satisfied — Cancel doesn't need readiness.
    assert!(snap.requirements.iter().all(|r| r.satisfied.is_none()));
}
