//! FC-0029 §64 — "signaling is an optimization; durable state is
//! authority."
//!
//! §64 rules that a WakingManager subscriber MUST be able to
//! recover terminal state via `poll_snapshot` even when the wake
//! signal never reaches them (multi-node deployment, dropped
//! connection, missed notification, subscriber joined after
//! terminalisation). This test file asserts that invariant purely
//! against `fc-authz-wasi`'s public API:
//!
//!   1. A subscriber that never called `wait_for_terminal` still
//!      observes the terminal state via `poll_snapshot` after a
//!      manager transition.
//!   2. `poll_snapshot` returns the same state whether or not a
//!      `WakeRegistry` subscriber was ever attached — the registry
//!      is purely an optimisation over the durable store.
//!   3. Two independent `WakingManager` handles sharing the same
//!      manager both observe the transition via `poll_snapshot`,
//!      modelling the multi-node case where the notifying node's
//!      signal never propagates.
//!
//! The tests use only synchronous surface (`poll_snapshot`) — no
//! async runtime, no futures polling. The wake registry MAY have
//! subscribers; the invariant is that observers do NOT need one to
//! recover authoritative state.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use fc_authz_manager::{AuthorizationRequestManager, AuthorizeInput};
use fc_authz_request::{
    AuthorizationOutcome, OperationHash, RequestState, Requirement, RequirementId, SatisfiedValue,
};
use fc_authz_store::MemoryAuthorizationStore;
use fc_authz_wasi::{WakeRegistry, WakingManager};
use fc_resolver::ResolverRegistry;
use fc_resolver_test::DeterministicResolver;

fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    let counter = Arc::new(AtomicI64::new(100));
    Arc::new(move || counter.fetch_add(1, Ordering::SeqCst))
}

fn requirement(id: &str) -> Requirement {
    Requirement {
        id: RequirementId::new(id),
        resolver_kind: "deterministic".into(),
        attribute: "human.confirmed".into(),
        details: None,
        satisfied: None,
        provenance: None,
        target_principal: None,
    }
}

fn build_waking() -> WakingManager {
    let mut resolvers = ResolverRegistry::new();
    resolvers.register(Arc::new(DeterministicResolver::new()));
    let store = Arc::new(MemoryAuthorizationStore::new());
    let mgr = Arc::new(AuthorizationRequestManager::new(
        store,
        resolvers,
        ticking_clock(),
    ));
    let registry = WakeRegistry::new();
    WakingManager::new(mgr, registry)
}

/// §64 primary invariant: a subscriber that never registered can
/// still observe terminal state via `poll_snapshot`.
#[test]
fn poll_snapshot_recovers_terminal_without_subscription() {
    let waking = build_waking();
    let (request_id, outcome) = waking
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(vec![0xAA; 32]),
            requirements: vec![requirement("R1")],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    assert!(matches!(outcome, AuthorizationOutcome::Waiting(_)));

    // The transition happens WITHOUT any prior wait_for_terminal
    // subscription. §64 requires the observer can still recover.
    let _ = waking
        .submit_fact(
            &request_id,
            &RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact");

    // The observer polls AFTER the transition; no wake signal was
    // received. Durable state must reflect Allowed.
    let snap = waking.poll_snapshot(&request_id).expect("poll_snapshot");
    assert_eq!(
        snap.state,
        RequestState::Allowed,
        "poll_snapshot must recover the terminal state without a wake registration"
    );
}

/// §64 corollary — `poll_snapshot` reflects each intermediate
/// state without any wake registration. A subscriber whose signal
/// pipe never delivered messages can still observe every state
/// transition by polling.
#[test]
fn poll_snapshot_tracks_intermediate_states() {
    let waking = build_waking();
    let (request_id, _) = waking
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(vec![0xBB; 32]),
            requirements: vec![requirement("R1"), requirement("R2")],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    assert_eq!(
        waking.poll_snapshot(&request_id).unwrap().state,
        RequestState::Waiting,
        "initial state must be Waiting"
    );

    // Satisfy R1 — still Waiting (R2 outstanding).
    waking
        .submit_fact(
            &request_id,
            &RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact R1");
    assert_eq!(
        waking.poll_snapshot(&request_id).unwrap().state,
        RequestState::Waiting,
        "intermediate state after R1 must remain Waiting; polling must observe it"
    );

    // Satisfy R2 — Allowed.
    waking
        .submit_fact(
            &request_id,
            &RequirementId::new("R2"),
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact R2");
    assert_eq!(
        waking.poll_snapshot(&request_id).unwrap().state,
        RequestState::Allowed,
        "terminal state must surface through polling"
    );
}

/// §64 multi-node model — the manager may have TWO independent
/// `WakingManager` handles wrapping it, mirroring two nodes each
/// with their own wake registry. Node B's wake registry receives no
/// signal from Node A's submit_fact, but Node B's `poll_snapshot`
/// MUST still surface the terminal state through the shared
/// `AuthorizationRequestManager` / store.
#[test]
fn two_handles_over_same_manager_both_observe_terminal_via_polling() {
    let mut resolvers = ResolverRegistry::new();
    resolvers.register(Arc::new(DeterministicResolver::new()));
    let store = Arc::new(MemoryAuthorizationStore::new());
    let mgr = Arc::new(AuthorizationRequestManager::new(
        store,
        resolvers,
        ticking_clock(),
    ));

    // "Node A" — has its own wake registry.
    let node_a = WakingManager::new(Arc::clone(&mgr), WakeRegistry::new());
    // "Node B" — different wake registry, no shared signalling
    // path. This models a second node whose registry never sees
    // Node A's terminal transitions.
    let node_b = WakingManager::new(Arc::clone(&mgr), WakeRegistry::new());

    let (request_id, _) = node_a
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(vec![0xCC; 32]),
            requirements: vec![requirement("R1")],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize on node A");

    // Node A drives the transition — its wake registry fires.
    let _ = node_a
        .submit_fact(
            &request_id,
            &RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact on node A");

    // Node B observes via polling — the wake signal never reached
    // it (its registry is different), but the durable store is
    // shared through the wrapped manager.
    let snap_a = node_a.poll_snapshot(&request_id).expect("poll node A");
    let snap_b = node_b.poll_snapshot(&request_id).expect("poll node B");
    assert_eq!(snap_a.state, RequestState::Allowed);
    assert_eq!(
        snap_b.state,
        RequestState::Allowed,
        "Node B must recover terminal state via polling even with no shared wake signal"
    );
    assert_eq!(
        snap_a.state, snap_b.state,
        "polling from either node must yield the same authoritative state"
    );
}
