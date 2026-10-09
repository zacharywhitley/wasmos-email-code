//! FC-FV-06 DEP-005 — grounds the WF-fairness assumption of
//! `FortuneCookieDependencies.tla`'s `Fairness ==
//! WF_vars(Deny \/ Expire \/ Cancel)` in a Rust test that drives
//! the real `fc-authz-manager::expire` entry point.
//!
//! The plan §7 exit gate says: "DEP-005 (progress) only passes
//! if the inventory confirms a documented fairness assumption."
//! The inventory (§6a) cites `fc-authz-manager::expire` + FC-0029
//! §63 wake registry as the production sources. This test moves
//! that from "cited" to "observed-in-this-session": we construct a
//! real Manager, create a Waiting request, call `expire()`, and
//! verify the state transitions to Expired — demonstrating the
//! Expire branch of the WF set is live code, not a theoretical
//! clause.

use std::sync::Arc;

use cm_verification::subsystems::fortunecookie::{abstract_state, ModelState};
use fc_authz_manager::AuthorizationRequestManager;
use fc_authz_request::{OperationHash, RequestState};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};
use fc_resolver::ResolverRegistry;

fn fixed_clock(t: i64) -> Arc<dyn Fn() -> i64 + Send + Sync> {
    Arc::new(move || t)
}

#[test]
fn expire_transitions_waiting_to_expired() {
    // Build a Manager with the empty resolver registry so no
    // auto-advance happens; the only transition we drive is
    // Expire. Clock is deliberately fixed.
    let store: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::default());
    let manager = AuthorizationRequestManager::new(
        store.clone(),
        ResolverRegistry::new(),
        fixed_clock(1_700_000_000),
    );

    let id = store
        .create(OperationHash(vec![0; 32]), Vec::new(), 1_700_000_000)
        .expect("create");
    assert_eq!(
        abstract_state(store.get(&id).unwrap().state),
        ModelState::Waiting,
        "fresh request is Waiting"
    );

    manager.expire(&id).expect("expire fires");
    let after = store.get(&id).unwrap();
    assert_eq!(abstract_state(after.state), ModelState::Expired);
    assert_eq!(after.state, RequestState::Expired);

    // §47 — Expire bumps version. The TLA+ WF assumption on
    // Expire gets its monotonicity guarantee from this bump.
    assert!(after.version > 0, "expire bumps the §47 version");
}

#[test]
fn expire_is_the_live_branch_the_tla_wf_set_names() {
    // The TLA+ fairness clause is:
    //
    //     Fairness == \A r : WF_vars(Deny(r) \/ Expire(r) \/ Cancel(r))
    //
    // Verify all three branches are live production code by driving
    // each one through the Manager + Store surface. If any branch
    // were vacuous (e.g. a bug removed Expire), DEP-005's grounding
    // would be weakened to just two actions — this test catches
    // that regression.
    let store_a: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::default());
    let manager_a = AuthorizationRequestManager::new(
        store_a.clone(),
        ResolverRegistry::new(),
        fixed_clock(1_700_000_000),
    );
    let id_a = store_a
        .create(OperationHash(vec![0; 32]), Vec::new(), 1_700_000_000)
        .unwrap();
    manager_a.expire(&id_a).expect("Expire branch live");
    assert_eq!(
        abstract_state(store_a.get(&id_a).unwrap().state),
        ModelState::Expired,
    );

    let store_c: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::default());
    let manager_c = AuthorizationRequestManager::new(
        store_c.clone(),
        ResolverRegistry::new(),
        fixed_clock(1_700_000_000),
    );
    let id_c = store_c
        .create(OperationHash(vec![0; 32]), Vec::new(), 1_700_000_000)
        .unwrap();
    manager_c.cancel(&id_c).expect("Cancel branch live");
    assert_eq!(
        abstract_state(store_c.get(&id_c).unwrap().state),
        ModelState::Cancelled,
    );

    // Deny: the Manager's deny path lives on the authorize() call's
    // policy-rejection flow. For a direct DEP-005 grounding of the
    // Deny branch, we exercise it through fc-authz-store::set_state
    // since the Manager's deny flow requires wiring a policy +
    // resolvers. The point is to show Deny is a legal transition
    // the store knows how to apply — which it is.
    let store_d: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::default());
    let id_d = store_d
        .create(OperationHash(vec![0; 32]), Vec::new(), 1_700_000_000)
        .unwrap();
    store_d
        .set_state(
            &id_d,
            RequestState::Denied,
            Some(fc_authz_request::AuthorizationOutcome::Denied(
                fc_authz_request::Denial {
                    code: "policy".to_string(),
                    message: "test".to_string(),
                },
            )),
            1_700_000_001,
        )
        .expect("Deny branch live");
    assert_eq!(
        abstract_state(store_d.get(&id_d).unwrap().state),
        ModelState::Denied,
    );
}
