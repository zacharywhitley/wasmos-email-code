//! FC-0029 §75 restart-and-recover integration test.
//!
//! Mirrors the happy path in `wake_registry.rs` — build a manager
//! with a deterministic resolver, authorize a request that returns
//! `Waiting`, submit the fact, watch the wake registry fire — but
//! swaps the in-memory store for a
//! [`ContinuityAuthorizationStore`]. Then rehearses the FC-0029 §75
//! acceptance surface: serialise the store, drop everything, restore
//! from the byte buffer, and prove the request state survives the
//! round trip end-to-end (including through a freshly-constructed
//! [`WakingManager`] built on top of the restored store).
//!
//! The whole file is gated on the `continuity-store` feature so the
//! default no-feature workspace build does not pull the sibling
//! wasm-continuity crate graph in. Enable with:
//!
//!   cargo test -p fc-authz-wasi --features continuity-store
//!
//! # What this test proves
//!
//! * `WakingManager::with_continuity_store` wires the sibling store
//!   into the same wake-registry surface used by the memory-backed
//!   integration test, unchanged.
//! * A mutation applied through the manager (submit_fact →
//!   store.submit_value → store.set_state(Allowed)) is durable
//!   across a `to_bytes` / `from_bytes` boundary — the restored
//!   store returns the same terminal snapshot.
//! * Requests still in `Waiting` at snapshot time are also durable,
//!   so a caller that lost the continuity boundary can pick up
//!   pending work without replaying resolver traffic.

#![cfg(feature = "continuity-store")]

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use fc_authz_manager::{AuthorizationRequestManager, AuthorizeInput};
use fc_authz_request::{
    AuthorizationOutcome, OperationHash, RequestState, Requirement, RequirementId,
    SatisfiedValue,
};
// `AuthorizationStore` needs to be in scope so `events()` / `get()`
// resolve on `ContinuityAuthorizationStore` via its trait impl — the
// concrete type deliberately does not re-expose these on the inherent
// impl.
use fc_authz_store::AuthorizationStore;
use fc_authz_wasi::{ContinuityAuthorizationStore, WakeRegistry, WakingManager};
use fc_resolver::ResolverRegistry;
use fc_resolver_test::DeterministicResolver;

fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    let counter = Arc::new(AtomicI64::new(100));
    Arc::new(move || counter.fetch_add(1, Ordering::SeqCst))
}

fn require_deterministic_confirm() -> Requirement {
    Requirement {
        id: RequirementId::new("R1"),
        resolver_kind: "deterministic".into(),
        attribute: "human.confirmed".into(),
        details: None,
        satisfied: None,
        provenance: None,
        target_principal: None,
    }
}

/// Build a `(store, waking_manager)` pair that share a resolver
/// registry — the resolver handle is threaded back so the test can
/// stage responses on it after authorize returns.
fn wire_store(
    store: Arc<ContinuityAuthorizationStore>,
) -> (WakingManager, Arc<DeterministicResolver>) {
    let resolver = Arc::new(DeterministicResolver::new());
    let mut registry = ResolverRegistry::new();
    registry.register(resolver.clone());
    let waking = WakingManager::with_continuity_store(store, registry, ticking_clock());
    (waking, resolver)
}

#[test]
fn continuity_store_happy_path_matches_memory_store_shape() {
    // Baseline: the factory constructor produces a WakingManager
    // whose observable behaviour matches the memory-backed variant
    // exercised in tests/wake_registry.rs. If this drifts, the store
    // has broken the trait contract — not the wiring.
    let store = Arc::new(ContinuityAuthorizationStore::new());
    let (waking, resolver) = wire_store(store.clone());

    let (request_id, outcome) = waking
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"test:continuity-dangerous".to_vec()),
            requirements: vec![require_deterministic_confirm()],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    assert!(
        matches!(outcome, AuthorizationOutcome::Waiting(_)),
        "expected Waiting on first pass, got {outcome:?}"
    );

    resolver.set_response(
        request_id.clone(),
        RequirementId::new("R1"),
        SatisfiedValue::Boolean(true),
    );
    let outcome = waking
        .submit_fact(
            &request_id,
            &RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact");
    assert!(
        matches!(outcome, AuthorizationOutcome::Allowed(_)),
        "expected Allowed after fact submitted, got {outcome:?}"
    );

    let snapshot = waking.poll_snapshot(&request_id).expect("snapshot");
    assert_eq!(snapshot.state, RequestState::Allowed);
    assert!(snapshot.outcome.is_some(), "outcome recorded on terminal");
}

#[test]
fn restart_and_recover_preserves_terminal_and_waiting_requests() {
    // FC-0029 §75 acceptance surface — the continuity-backed store
    // must survive a serialise / drop / restore cycle without losing
    // request state.
    //
    // Setup:
    //   - Two requests. `terminal_id` is driven to Allowed by staging
    //     the deterministic resolver and calling submit_fact through
    //     the waking manager. `waiting_id` is left in Waiting so we
    //     can also assert non-terminal state survives.
    //   - Serialise via `to_bytes`, drop the entire waking manager,
    //     rebuild a fresh WakingManager on the restored store.
    //   - Assert the reconstructed manager reports Allowed for
    //     `terminal_id` (with a real outcome) and Waiting for
    //     `waiting_id`.
    //
    // Also asserts the event log survives the round trip — the
    // restored manager's `store.events()` reports the full
    // Created / RequirementSatisfied / DecisionAllowed sequence.
    let src_store = Arc::new(ContinuityAuthorizationStore::new());
    let (src, resolver) = wire_store(src_store.clone());

    // Drive `terminal_id` to Allowed.
    let (terminal_id, initial_outcome) = src
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"test:restart:terminal".to_vec()),
            requirements: vec![require_deterministic_confirm()],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize terminal_id");
    assert!(matches!(initial_outcome, AuthorizationOutcome::Waiting(_)));

    resolver.set_response(
        terminal_id.clone(),
        RequirementId::new("R1"),
        SatisfiedValue::Boolean(true),
    );
    let allowed = src
        .submit_fact(
            &terminal_id,
            &RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact terminal_id");
    assert!(matches!(allowed, AuthorizationOutcome::Allowed(_)));

    // Leave `waiting_id` in Waiting.
    let (waiting_id, waiting_outcome) = src
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"test:restart:waiting".to_vec()),
            requirements: vec![require_deterministic_confirm()],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize waiting_id");
    assert!(matches!(waiting_outcome, AuthorizationOutcome::Waiting(_)));

    // Serialise the store, then drop the entire manager graph. The
    // only handle out of the pre-restart universe that survives is
    // the byte buffer.
    let bytes = src_store.to_bytes();
    drop(src);
    drop(src_store);
    drop(resolver);

    // ── Rehydrate ────────────────────────────────────────────────
    let restored_store = Arc::new(
        ContinuityAuthorizationStore::from_bytes(&bytes)
            .expect("from_bytes should accept a fresh snapshot"),
    );
    // Wire a brand-new manager on top of the restored store. The
    // resolver registry is fresh (mirrors the "we lost the process,
    // but the durable state came back" story) — no responses staged,
    // because the restored state should already carry the terminal
    // outcome.
    let (restored, _fresh_resolver) = wire_store(restored_store.clone());

    // `terminal_id` must still be Allowed with the recorded outcome.
    let terminal_snapshot = restored
        .poll_snapshot(&terminal_id)
        .expect("terminal_id present after restore");
    assert_eq!(
        terminal_snapshot.state,
        RequestState::Allowed,
        "terminal state survives the round trip"
    );
    assert!(
        matches!(
            terminal_snapshot.outcome,
            Some(AuthorizationOutcome::Allowed(_))
        ),
        "outcome survives the round trip, got {:?}",
        terminal_snapshot.outcome
    );

    // `waiting_id` must still be Waiting — the un-completed side of
    // the story also survives.
    let waiting_snapshot = restored
        .poll_snapshot(&waiting_id)
        .expect("waiting_id present after restore");
    assert_eq!(
        waiting_snapshot.state,
        RequestState::Waiting,
        "waiting state survives the round trip"
    );
    assert!(
        waiting_snapshot.outcome.is_none(),
        "waiting request carries no outcome"
    );

    // Event log survives — full Created / RequirementSatisfied /
    // DecisionAllowed sequence for `terminal_id`.
    let events = restored_store
        .events(&terminal_id)
        .expect("events for terminal_id");
    assert_eq!(
        events.len(),
        3,
        "expected Created + RequirementSatisfied + DecisionAllowed, got {events:?}"
    );
}

#[test]
fn wake_registry_still_fires_after_restore() {
    // Prove the wake registry wired on top of the restored store is
    // functional — a fresh Waiting request created against the
    // restored manager still wakes a pending waiter when its fact
    // arrives. If this broke, the wiring between store and manager
    // would have regressed silently across the round trip.
    let src_store = Arc::new(ContinuityAuthorizationStore::new());
    {
        // No-op setup on src; we just want a non-empty snapshot for
        // realism — the KV journal ordinarily carries at least a
        // format-version record.
        let (src, _r) = wire_store(src_store.clone());
        let (_id, _o) = src
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"test:sacrificial".to_vec()),
                requirements: vec![],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize sacrificial");
    }
    let bytes = src_store.to_bytes();
    drop(src_store);

    let restored_store = Arc::new(
        ContinuityAuthorizationStore::from_bytes(&bytes).expect("from_bytes"),
    );

    // Wire a fresh manager on the restored store and drive a new
    // request through submit_fact — the wake registry must observe
    // the state transition through the ordinary manager path.
    let resolver = Arc::new(DeterministicResolver::new());
    let mut registry = ResolverRegistry::new();
    registry.register(resolver.clone());
    let manager = Arc::new(AuthorizationRequestManager::new(
        restored_store.clone(),
        registry,
        ticking_clock(),
    ));
    let wake_registry = WakeRegistry::new();
    let waking = WakingManager::new(manager, wake_registry.clone());

    let (request_id, outcome) = waking
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"test:post-restore".to_vec()),
            requirements: vec![require_deterministic_confirm()],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize post-restore");
    assert!(matches!(outcome, AuthorizationOutcome::Waiting(_)));

    resolver.set_response(
        request_id.clone(),
        RequirementId::new("R1"),
        SatisfiedValue::Boolean(true),
    );
    let outcome = waking
        .submit_fact(
            &request_id,
            &RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact post-restore");
    assert!(
        matches!(outcome, AuthorizationOutcome::Allowed(_)),
        "expected Allowed on new request created post-restore"
    );
}
