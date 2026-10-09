//! FC-FV-03 — Level 1 (state) conformance.
//!
//! Checks each `AuthorizationStore::get` snapshot against the
//! abstract model's state-level invariants
//! (`cm_verification::subsystems::fortunecookie::check_level_1`,
//! which enforces `OutcomeCorrespondence` from
//! `FortuneCookieAuthzRequest.tla`).
//!
//! Driven against the real `MemoryAuthorizationStore` across every
//! lifecycle terminal state.

use cm_verification::subsystems::fortunecookie::{abstract_state, check_level_1, ModelState};
use fc_authz_request::{
    AuthorizationOutcome, CapabilityReference, Denial, OperationHash, RequestState,
};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};

fn allow_outcome() -> AuthorizationOutcome {
    AuthorizationOutcome::Allowed(CapabilityReference {
        id: "cap-0".to_string(),
        operation_hash: OperationHash(vec![0; 32]),
        ..Default::default()
    })
}

fn deny_outcome() -> AuthorizationOutcome {
    AuthorizationOutcome::Denied(Denial {
        code: "test".to_string(),
        message: "test".to_string(),
    })
}

fn fresh() -> (MemoryAuthorizationStore, fc_authz_request::RequestId) {
    let store = MemoryAuthorizationStore::default();
    let id = store
        .create(OperationHash(vec![0; 32]), Vec::new(), 0)
        .expect("create");
    (store, id)
}

#[test]
fn fresh_waiting_state_conforms() {
    let (store, id) = fresh();
    let snap = store.get(&id).expect("get");
    check_level_1(&snap).expect("fresh waiting conforms");
    assert_eq!(abstract_state(snap.state), ModelState::Waiting);
}

#[test]
fn allowed_terminal_state_conforms() {
    let (store, id) = fresh();
    store
        .set_state(&id, RequestState::Allowed, Some(allow_outcome()), 1)
        .expect("allow");
    let snap = store.get(&id).expect("get");
    check_level_1(&snap).expect("allowed conforms");
    assert_eq!(abstract_state(snap.state), ModelState::Allowed);
}

#[test]
fn denied_terminal_state_conforms() {
    let (store, id) = fresh();
    store
        .set_state(&id, RequestState::Denied, Some(deny_outcome()), 1)
        .expect("deny");
    let snap = store.get(&id).expect("get");
    check_level_1(&snap).expect("denied conforms");
    assert_eq!(abstract_state(snap.state), ModelState::Denied);
}

#[test]
fn expired_terminal_state_conforms() {
    let (store, id) = fresh();
    store
        .set_state(&id, RequestState::Expired, None, 1)
        .expect("expire");
    let snap = store.get(&id).expect("get");
    check_level_1(&snap).expect("expired conforms");
    assert_eq!(abstract_state(snap.state), ModelState::Expired);
}

#[test]
fn cancelled_terminal_state_conforms() {
    let (store, id) = fresh();
    store
        .set_state(&id, RequestState::Cancelled, None, 1)
        .expect("cancel");
    let snap = store.get(&id).expect("get");
    check_level_1(&snap).expect("cancelled conforms");
    assert_eq!(abstract_state(snap.state), ModelState::Cancelled);
}
