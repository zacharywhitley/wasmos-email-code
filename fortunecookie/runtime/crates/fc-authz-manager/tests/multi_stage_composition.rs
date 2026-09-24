//! FC-0029 §8 multi-stage composition — the "nested"
//! `WAITING → EVALUATING → WAITING → EVALUATING → …` lifecycle.
//!
//! The Phase 0 MVP acceptance test in `mvp_acceptance.rs` covers a
//! single WAITING→EVALUATING→ALLOWED walk. FC-0029 §8 makes clear
//! that in production a reevaluation may DISCOVER a new requirement
//! and return the request to WAITING — the pattern the plan calls
//! "multi-stage authorization". This test models that shape with two
//! initial requirements and a third added mid-flight, then satisfies
//! each in turn and asserts the intermediate states.
//!
//! Impl-plan reference: FC-0029 impl plan §6 Phase 5, "Multi-stage
//! authorization test (§8 nested `WAITING → EVALUATING → WAITING`)".

use std::sync::Arc;

use fc_authz_manager::{AuthorizationRequestManager, AuthorizeInput};
use fc_authz_request::{
    AuthorizationOutcome, OperationHash, RequestState, Requirement, RequirementId, SatisfiedValue,
};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};
use fc_resolver::ResolverRegistry;
use fc_resolver_test::DeterministicResolver;

/// Deterministic clock: monotonic 1-second ticks starting at 100.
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

#[test]
fn nested_waiting_requires_all_three_before_allowed() {
    // Two initial requirements — a synthetic policy that requires
    // BOTH a human confirmation AND a fresh credential check.
    let r1 = requirement("R-human", "human.confirmed");
    let r2 = requirement("R-cred", "credential.fresh");

    let mut resolvers = ResolverRegistry::new();
    let resolver = Arc::new(DeterministicResolver::new());
    resolvers.register(resolver.clone());
    let store: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::new());
    let mgr = AuthorizationRequestManager::new(Arc::clone(&store), resolvers, ticking_clock());

    // ── Stage 1 — initial authorize: both requirements Pending → Waiting. ──
    let input = AuthorizeInput {
        operation_hash: OperationHash(vec![0xAB; 32]),
        requirements: vec![r1.clone(), r2.clone()],
        audit_context: None,
        capability_policy: None,
    };
    let (request_id, outcome) = mgr.authorize(input).expect("authorize");
    match outcome {
        AuthorizationOutcome::Waiting(ws) => {
            assert_eq!(
                ws.requirements.len(),
                2,
                "initial WAITING must surface both requirements"
            );
        }
        other => panic!("expected Waiting after authorize with two pending requirements, got {other:?}"),
    }
    assert_eq!(store.get(&request_id).unwrap().state, RequestState::Waiting);

    // ── Stage 2 — satisfy R1. R2 still Pending, so back to Waiting. ──
    let outcome = mgr
        .submit_fact(
            &request_id,
            &r1.id,
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact R1");
    match outcome {
        AuthorizationOutcome::Waiting(ws) => {
            let unsatisfied: Vec<&RequirementId> = ws
                .requirements
                .iter()
                .filter(|r| r.satisfied.is_none())
                .map(|r| &r.id)
                .collect();
            assert_eq!(
                unsatisfied,
                vec![&r2.id],
                "only R-cred should still be Pending after R-human satisfied"
            );
        }
        other => panic!("expected Waiting after satisfying R1 with R2 still pending, got {other:?}"),
    }

    // ── Stage 3 — a fresh requirement (R3) is added mid-flight. §8
    // says the reevaluation may DISCOVER new requirements; here we
    // model that with `add_requirement`. The request stays Waiting.
    let r3 = requirement("R-attestation", "attestation.verified");
    mgr.add_requirement(&request_id, r3.clone())
        .expect("add_requirement R3");
    let snap = store.get(&request_id).unwrap();
    assert_eq!(
        snap.state,
        RequestState::Waiting,
        "add_requirement must not transition state"
    );
    assert_eq!(
        snap.requirements.len(),
        3,
        "R3 must appear in the requirement set"
    );

    // ── Stage 4 — satisfy R2. R3 still Pending → still Waiting. ──
    let outcome = mgr
        .submit_fact(
            &request_id,
            &r2.id,
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact R2");
    match outcome {
        AuthorizationOutcome::Waiting(ws) => {
            let unsatisfied: Vec<&RequirementId> = ws
                .requirements
                .iter()
                .filter(|r| r.satisfied.is_none())
                .map(|r| &r.id)
                .collect();
            assert_eq!(
                unsatisfied,
                vec![&r3.id],
                "only R-attestation should still be Pending after R-cred satisfied"
            );
        }
        other => panic!("expected Waiting after satisfying R2 with R3 still pending, got {other:?}"),
    }

    // ── Stage 5 — satisfy R3. All three requirements satisfied → Allowed. ──
    let outcome = mgr
        .submit_fact(
            &request_id,
            &r3.id,
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact R3");
    match outcome {
        AuthorizationOutcome::Allowed(cap_ref) => {
            // The capability reference is bound to the request's
            // operation_hash — sanity check that provenance survived
            // the three-stage walk.
            assert_eq!(
                cap_ref.operation_hash.0,
                vec![0xAB; 32],
                "capability reference must bind the original operation_hash"
            );
        }
        other => panic!(
            "expected Allowed after satisfying all three requirements, got {other:?}"
        ),
    }
    let snap = store.get(&request_id).unwrap();
    assert_eq!(snap.state, RequestState::Allowed);
    assert!(
        snap.requirements.iter().all(|r| r.satisfied.is_some()),
        "every requirement must carry a satisfied value in the Allowed snapshot"
    );
}

/// Sibling case — the moment R3 is added AFTER R1 and R2 are both
/// satisfied, the manager MUST NOT transition to Allowed until R3 is
/// also satisfied. This guards the invariant that
/// `add_requirement` extends the pending set even when the store is
/// otherwise ready to terminalise.
#[test]
fn add_requirement_after_all_originals_satisfied_holds_waiting() {
    let r1 = requirement("R-human", "human.confirmed");
    let r2 = requirement("R-cred", "credential.fresh");

    let mut resolvers = ResolverRegistry::new();
    resolvers.register(Arc::new(DeterministicResolver::new()));
    let store: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::new());
    let mgr = AuthorizationRequestManager::new(Arc::clone(&store), resolvers, ticking_clock());

    let (request_id, _) = mgr
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(vec![0xCD; 32]),
            requirements: vec![r1.clone(), r2.clone()],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");

    // Add R3 while both originals still Pending — legal per §23/§24.
    let r3 = requirement("R-attestation", "attestation.verified");
    mgr.add_requirement(&request_id, r3.clone())
        .expect("add_requirement R3");

    // Now satisfy R1 and R2. The request should STILL be Waiting
    // because R3 is Pending.
    mgr.submit_fact(
        &request_id,
        &r1.id,
        SatisfiedValue::Boolean(true),
        "deterministic",
    )
    .expect("submit_fact R1");
    let outcome = mgr
        .submit_fact(
            &request_id,
            &r2.id,
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact R2");
    assert!(
        matches!(outcome, AuthorizationOutcome::Waiting(_)),
        "with R3 still Pending, satisfying R1+R2 must not transition to Allowed, got {outcome:?}"
    );

    // Finally satisfy R3 — Allowed.
    let outcome = mgr
        .submit_fact(
            &request_id,
            &r3.id,
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact R3");
    assert!(
        matches!(outcome, AuthorizationOutcome::Allowed(_)),
        "with all three requirements satisfied, outcome must be Allowed, got {outcome:?}"
    );
}
