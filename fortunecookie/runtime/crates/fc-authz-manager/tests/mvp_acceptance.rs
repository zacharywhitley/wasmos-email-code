//! FC-0029 Phase 0 MVP acceptance test — mirrors plan §5 §75.
//!
//! ```text
//! policy: `test:dangerous-action` requires `human.confirmed == true`
//! manager.authorize(op)
//!     -> AuthorizationOutcome::Waiting { request_id: FC-1,
//!                                         requirements: [R1 confirmed] }
//! store.get(FC-1) -> RequestSnapshot { state: Waiting, ... }
//! resolver.satisfy(FC-1, R1, value: bool(true))   // synchronous
//! manager.get(FC-1)
//!     -> RequestSnapshot { state: Allowed,
//!                          outcome: Some(Allowed(CapRef)) }
//! ```
//!
//! Plus the §75 restart test: serialise the store to bytes, drop the
//! manager, reconstruct a fresh manager from
//! `MemoryAuthorizationStore::from_bytes`, verify the outcome is
//! preserved.

use std::sync::Arc;

use fc_authz_manager::{AuthorizationRequestManager, AuthorizeInput};
use fc_authz_request::{
    AuthorizationOutcome, OperationHash, RequestId, RequestState, Requirement, RequirementId,
    SatisfiedValue,
};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};
use fc_resolver::ResolverRegistry;
use fc_resolver_test::DeterministicResolver;

/// Deterministic clock: each test tick advances by 1 second so
/// audit-event timestamps are monotonic without needing real time.
fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    use std::sync::atomic::{AtomicI64, Ordering};
    let counter = Arc::new(AtomicI64::new(100));
    Arc::new(move || counter.fetch_add(1, Ordering::SeqCst))
}

fn dangerous_action_requirement() -> Requirement {
    Requirement {
        id: RequirementId::new("R1"),
        resolver_kind: "deterministic".into(),
        attribute: "human.confirmed".into(),
        details: Some("please confirm the dangerous action".into()),
        satisfied: None,
        provenance: None,
        target_principal: None,
    }
}

#[test]
fn waiting_then_satisfied_transitions_to_allowed() {
    // ─── Arrange: manager backed by memory store + deterministic resolver ───
    let store: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::new());
    let resolver = Arc::new(DeterministicResolver::new());
    let mut registry = ResolverRegistry::new();
    registry.register(resolver.clone());
    let manager = AuthorizationRequestManager::new(store.clone(), registry, ticking_clock());

    // ─── Act 1: authorize with a requirement that is not yet staged ───
    let input = AuthorizeInput {
        operation_hash: OperationHash(b"test:dangerous-action".to_vec()),
        requirements: vec![dangerous_action_requirement()],
        audit_context: None,
        capability_policy: None,
    };
    let (request_id, outcome) = manager.authorize(input).expect("authorize");

    // ─── Assert 1: the manager returned Waiting; the store recorded Waiting ───
    let waiting = match outcome {
        AuthorizationOutcome::Waiting(w) => w,
        other => panic!("expected Waiting, got {other:?}"),
    };
    assert_eq!(waiting.request_id, request_id);
    assert_eq!(waiting.requirements.len(), 1);
    let snapshot = manager.get(&request_id).expect("get after authorize");
    assert_eq!(snapshot.state, RequestState::Waiting);
    assert!(snapshot.outcome.is_none());

    // ─── Act 2: stage + submit the satisfying value ───
    // In production, the resolver would run out-of-band and call
    // submit_fact from its completion callback. The
    // DeterministicResolver stages the value the harness will
    // pretend was produced.
    resolver.set_response(
        request_id.clone(),
        RequirementId::new("R1"),
        SatisfiedValue::Boolean(true),
    );
    let final_outcome = manager
        .submit_fact(
            &request_id,
            &RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact");

    // ─── Assert 2: the manager returned Allowed; the store recorded Allowed ───
    let cap_ref = match final_outcome {
        AuthorizationOutcome::Allowed(cap) => cap,
        other => panic!("expected Allowed, got {other:?}"),
    };
    assert_eq!(cap_ref.operation_hash.0, b"test:dangerous-action");
    let final_snapshot = manager.get(&request_id).expect("get after satisfaction");
    assert_eq!(final_snapshot.state, RequestState::Allowed);
    let stored_outcome = final_snapshot.outcome.expect("outcome present when Allowed");
    match stored_outcome {
        AuthorizationOutcome::Allowed(_) => {}
        other => panic!("stored outcome mismatch: {other:?}"),
    }
}

#[test]
fn restart_recovers_waiting_state_via_store_bytes() {
    // FC-0029 §75 restart-and-recover: prove the durable-vs-live
    // separation without needing Continuity. Persist a Waiting
    // request to bytes, drop everything, reconstruct — the
    // request is still Waiting and can still be satisfied.

    // ─── Arrange: create a Waiting request under manager #1 ───
    let concrete_store = MemoryAuthorizationStore::new();
    let store: Arc<dyn AuthorizationStore> = Arc::new(concrete_store.clone());
    let mut registry = ResolverRegistry::new();
    registry.register(Arc::new(DeterministicResolver::new()));
    let manager = AuthorizationRequestManager::new(store, registry, ticking_clock());
    let (request_id, outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"test:dangerous-action".to_vec()),
            requirements: vec![dangerous_action_requirement()],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    assert!(matches!(outcome, AuthorizationOutcome::Waiting(_)));

    // ─── Act: serialise the store, drop the manager, reconstruct ───
    let bytes = concrete_store.to_bytes();
    drop(manager);
    drop(concrete_store);

    let restored = MemoryAuthorizationStore::from_bytes(&bytes).expect("from_bytes");
    let restored_store: Arc<dyn AuthorizationStore> = Arc::new(restored);
    let restored_resolver = Arc::new(DeterministicResolver::new());
    let mut restored_registry = ResolverRegistry::new();
    restored_registry.register(restored_resolver.clone());
    let restored_manager = AuthorizationRequestManager::new(
        restored_store,
        restored_registry,
        ticking_clock(),
    );

    // ─── Assert 1: the request is still Waiting after restart ───
    let recovered = restored_manager
        .get(&request_id)
        .expect("get across restart");
    assert_eq!(recovered.state, RequestState::Waiting);
    assert!(recovered.outcome.is_none());
    // The requirement carries no satisfied value yet.
    assert!(recovered.requirements[0].satisfied.is_none());

    // ─── Act: satisfy after restart ───
    restored_resolver.set_response(
        request_id.clone(),
        RequirementId::new("R1"),
        SatisfiedValue::Boolean(true),
    );
    let outcome_after_restart = restored_manager
        .submit_fact(
            &request_id,
            &RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact after restart");

    // ─── Assert 2: the restored manager can transition to Allowed ───
    assert!(matches!(
        outcome_after_restart,
        AuthorizationOutcome::Allowed(_)
    ));
    let final_snapshot = restored_manager.get(&request_id).expect("get final");
    assert_eq!(final_snapshot.state, RequestState::Allowed);
}

#[test]
fn missing_resolver_kind_surfaces_missing_resolver_error() {
    // FC-0029 §35: a policy that references a resolver kind the
    // runtime does not serve is a configuration bug — the manager
    // must surface a definitive error, not silently wait.
    let store: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::new());
    let registry = ResolverRegistry::new(); // no resolvers registered
    let manager = AuthorizationRequestManager::new(store, registry, ticking_clock());
    let err = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(vec![1, 2, 3]),
            requirements: vec![Requirement {
                id: RequirementId::new("R1"),
                resolver_kind: "unregistered".into(),
                attribute: "x".into(),
                details: None,
                satisfied: None,
                provenance: None,
                target_principal: None,
            }],
            audit_context: None,
            capability_policy: None,
        })
        .expect_err("expected MissingResolver error");
    let msg = err.to_string();
    assert!(
        msg.contains("resolver kind") || msg.contains("unregistered"),
        "unexpected error message: {msg}"
    );
    // Store side note: the request was created before the resolver
    // dispatch failed. FC-0029 §46 says a failed evaluate can leave
    // a Waiting request that the caller can then cancel — MVP does
    // not implement cancel, so the request just sits Waiting.
    // This is documented behaviour, not a bug.
    let _ = RequestId::new("dummy"); // silence "unused" — the RequestId type is imported.
}
