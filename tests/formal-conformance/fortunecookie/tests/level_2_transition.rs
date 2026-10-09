//! FC-FV-03 — Level 2 (transition) conformance.
//!
//! Checks each observed before/after snapshot pair against the
//! abstract model's transition relation (`check_level_2`), which
//! enforces monotonicity, terminal-ingress-only, and §47 version-bump.

use cm_verification::subsystems::fortunecookie::{check_level_2, Level2Violation, ModelState};
use fc_authz_request::{
    AuthorizationOutcome, CapabilityReference, OperationHash, RequestSnapshot, RequestState,
};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};

fn fresh() -> (MemoryAuthorizationStore, fc_authz_request::RequestId) {
    let store = MemoryAuthorizationStore::default();
    let id = store
        .create(OperationHash(vec![0; 32]), Vec::new(), 0)
        .expect("create");
    (store, id)
}

fn allow_outcome() -> AuthorizationOutcome {
    AuthorizationOutcome::Allowed(CapabilityReference {
        id: "cap-0".to_string(),
        operation_hash: OperationHash(vec![0; 32]),
        ..Default::default()
    })
}

#[test]
fn waiting_to_cancelled_is_permitted() {
    let (store, id) = fresh();
    let before = store.get(&id).unwrap();
    store
        .set_state(&id, RequestState::Cancelled, None, 1)
        .expect("cancel");
    let after = store.get(&id).unwrap();
    check_level_2(&before, &after, "cancel").expect("waiting→cancelled");
}

#[test]
fn waiting_to_allowed_is_permitted() {
    let (store, id) = fresh();
    let before = store.get(&id).unwrap();
    store
        .set_state(&id, RequestState::Allowed, Some(allow_outcome()), 1)
        .expect("allow");
    let after = store.get(&id).unwrap();
    check_level_2(&before, &after, "allow").expect("waiting→allowed");
}

#[test]
fn terminal_regression_is_caught() {
    let before = RequestSnapshot {
        id: fc_authz_request::RequestId::new("r0"),
        operation_hash: OperationHash(vec![0; 32]),
        state: RequestState::Cancelled,
        outcome: None,
        requirements: Vec::new(),
        created_at: 0,
        updated_at: 1,
        version: 1,
    };
    let after = RequestSnapshot {
        state: RequestState::Waiting,
        version: 2,
        ..before.clone()
    };
    let err = check_level_2(&before, &after, "regression-reopen").unwrap_err();
    assert_eq!(
        err,
        Level2Violation::IllegalTransitionOutOfTerminal {
            before: ModelState::Cancelled,
            after: ModelState::Waiting,
        }
    );
}

#[test]
fn missing_version_bump_is_caught() {
    let before = RequestSnapshot {
        id: fc_authz_request::RequestId::new("r0"),
        operation_hash: OperationHash(vec![0; 32]),
        state: RequestState::Waiting,
        outcome: None,
        requirements: Vec::new(),
        created_at: 0,
        updated_at: 0,
        version: 3,
    };
    let after = RequestSnapshot {
        state: RequestState::Cancelled,
        version: 3,
        ..before.clone()
    };
    let err = check_level_2(&before, &after, "stale cancel").unwrap_err();
    assert_eq!(
        err,
        Level2Violation::VersionNotMonotone {
            before: 3,
            after: 3,
        },
    );
}
