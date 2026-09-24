//! FC-0029 §71 Test matrix — subset that fits the substrate today.
//!
//! §71 enumerates 30+ scenarios across seven groups (Immediate
//! decisions / Deferred / Human response / Lifecycle / Persistence /
//! Async / Security / Policy changes). This test file lands the
//! subset that exercises only APIs already on `fc-authz-manager` —
//! no fixtures, no daemon, no human responder.
//!
//! Coverage:
//!
//! - **Immediate decisions** — `allow_immediately_with_no_requirements`
//!   (empty requirement set → Allowed on the initial call).
//! - **Deferred** — `sequential_requirements_gate_termination`
//!   (satisfying requirements in order transitions cleanly through
//!   the intermediate Waiting states).
//! - **Lifecycle** — `cancel_while_waiting`,
//!   `expire_while_waiting`, `cancel_after_terminal_is_error`.
//!
//! Other §71 groups have their own homes:
//!
//! - Human response scenarios live in fc-human-response +
//!   fc-cli-daemon tests (§4.2 response service surface).
//! - Persistence — `restart while waiting` is covered by
//!   `mvp_acceptance::restart_recovers_waiting_state_via_store_bytes`
//!   in this crate; `restart during terminalization` needs the
//!   Continuity feature (feature-gated in fc-authz-store-continuity).
//! - Async — lands with FC-0029 Phase 1 executor wiring in
//!   `fc-authz-wasi` once the fc-runtime-wasmtime-v48 install
//!   helper for RequestsHost lands (see project_fc0029_status.md).

use std::sync::Arc;

use fc_authz_manager::{AuthorizationRequestManager, AuthorizeInput, ManagerError};
use fc_authz_request::{
    AuthorizationOutcome, OperationHash, RequestState, Requirement, RequirementId, SatisfiedValue,
};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore, StoreError};
use fc_resolver::ResolverRegistry;
use fc_resolver_test::DeterministicResolver;

fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    use std::sync::atomic::{AtomicI64, Ordering};
    let counter = Arc::new(AtomicI64::new(100));
    Arc::new(move || counter.fetch_add(1, Ordering::SeqCst))
}

fn requirement(id: &str, attribute: &str) -> Requirement {
    Requirement {
        id: RequirementId::new(id),
        resolver_kind: "deterministic".into(),
        attribute: attribute.into(),
        details: None,
        satisfied: None,
        provenance: None,
        target_principal: None,
    }
}

fn build_manager() -> (Arc<dyn AuthorizationStore>, AuthorizationRequestManager) {
    let mut resolvers = ResolverRegistry::new();
    resolvers.register(Arc::new(DeterministicResolver::new()));
    let store: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::new());
    let mgr = AuthorizationRequestManager::new(Arc::clone(&store), resolvers, ticking_clock());
    (store, mgr)
}

// ── Immediate decisions ────────────────────────────────────────────

/// §71 "allow immediately". An `authorize` call with an empty
/// requirement set has nothing to wait on, so the manager MUST
/// transition to Allowed on the initial call.
#[test]
fn allow_immediately_with_no_requirements() {
    let (store, mgr) = build_manager();
    let (request_id, outcome) = mgr
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(vec![0x11; 32]),
            requirements: Vec::new(),
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    match outcome {
        AuthorizationOutcome::Allowed(_) => {}
        other => panic!("empty requirement set must Allow immediately, got {other:?}"),
    }
    assert_eq!(
        store.get(&request_id).unwrap().state,
        RequestState::Allowed,
        "durable state must reflect the immediate Allow"
    );
}

// ── Deferred ───────────────────────────────────────────────────────

/// §71 "sequential requirements". Two requirements satisfied in
/// order: intermediate state after R1 must be Waiting with only R2
/// unsatisfied; final state after R2 must be Allowed.
#[test]
fn sequential_requirements_gate_termination() {
    let r1 = requirement("R1", "step.one");
    let r2 = requirement("R2", "step.two");
    let (store, mgr) = build_manager();

    let (request_id, _) = mgr
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(vec![0x22; 32]),
            requirements: vec![r1.clone(), r2.clone()],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");

    let outcome = mgr
        .submit_fact(
            &request_id,
            &r1.id,
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit R1");
    assert!(
        matches!(outcome, AuthorizationOutcome::Waiting(_)),
        "after R1 with R2 still Pending, must be Waiting, got {outcome:?}"
    );
    assert_eq!(store.get(&request_id).unwrap().state, RequestState::Waiting);

    let outcome = mgr
        .submit_fact(
            &request_id,
            &r2.id,
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit R2");
    assert!(
        matches!(outcome, AuthorizationOutcome::Allowed(_)),
        "after R2 with all requirements Pending → satisfied, must be Allowed, got {outcome:?}"
    );
    assert_eq!(store.get(&request_id).unwrap().state, RequestState::Allowed);
}

// ── Lifecycle ──────────────────────────────────────────────────────

/// §71 "cancel while waiting". A Waiting request cancelled
/// externally transitions to Cancelled — a terminal state distinct
/// from Denied.
#[test]
fn cancel_while_waiting() {
    let r1 = requirement("R1", "human.confirmed");
    let (store, mgr) = build_manager();
    let (request_id, _) = mgr
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(vec![0x33; 32]),
            requirements: vec![r1],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    assert_eq!(store.get(&request_id).unwrap().state, RequestState::Waiting);

    mgr.cancel(&request_id).expect("cancel");
    assert_eq!(
        store.get(&request_id).unwrap().state,
        RequestState::Cancelled,
        "cancel must reach Cancelled (distinct from Denied)"
    );
}

/// §71 "expire while waiting". A Waiting request whose deadline
/// passes transitions to Expired — a terminal state distinct from
/// Denied and Cancelled.
#[test]
fn expire_while_waiting() {
    let r1 = requirement("R1", "human.confirmed");
    let (store, mgr) = build_manager();
    let (request_id, _) = mgr
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(vec![0x44; 32]),
            requirements: vec![r1],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    assert_eq!(store.get(&request_id).unwrap().state, RequestState::Waiting);

    mgr.expire(&request_id).expect("expire");
    assert_eq!(
        store.get(&request_id).unwrap().state,
        RequestState::Expired,
        "expire must reach Expired (distinct from Denied/Cancelled)"
    );
}

/// §71 "respond racing cancellation". A cancel after a request has
/// already reached a terminal state must not double-transition;
/// the store enforces the invariant.
#[test]
fn cancel_after_terminal_is_error() {
    let (_store, mgr) = build_manager();
    // Immediate Allow — no requirements.
    let (request_id, outcome) = mgr
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(vec![0x55; 32]),
            requirements: Vec::new(),
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    assert!(matches!(outcome, AuthorizationOutcome::Allowed(_)));
    // Cancelling an already-terminal request is a store-level error.
    let err = mgr.cancel(&request_id).unwrap_err();
    assert!(
        matches!(err, ManagerError::Store(StoreError::Request(_))),
        "cancel-after-terminal must surface a StoreError::Request variant, got {err:?}"
    );
}
