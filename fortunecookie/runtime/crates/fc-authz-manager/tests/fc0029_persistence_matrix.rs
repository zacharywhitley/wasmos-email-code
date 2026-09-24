//! FC-0029 §71 §Persistence — durability tests beyond the MVP
//! restart-while-waiting case in `mvp_acceptance.rs`.
//!
//! Three scenarios cover the "response mid-flight",
//! "restart during terminalization", and "concurrent writers"
//! invariants:
//!
//! * `restart_after_response_before_reevaluation` — a response
//!   value that reached the store but was NOT yet reevaluated by
//!   the manager (e.g. a crash between store.submit_value and
//!   manager reevaluate) MUST survive restart and reach terminal
//!   state on the next reevaluation.
//! * `restart_during_terminalization_preserves_terminal_state` —
//!   a set_state → Allowed transition that completes and hits the
//!   durable journal but whose caller crashes before observing
//!   the return MUST leave the durable state as Allowed. On
//!   restart, the request reads back as Allowed with its full
//!   CapabilityReference outcome intact; a second attempt to
//!   re-terminalise the same request is rejected as an illegal
//!   transition (§46 no transition out of a terminal state).
//! * `concurrent_responses_race_via_optimistic_concurrency` —
//!   two writers observing the same version race for a state
//!   transition; §47's compare_and_set_state accepts the first
//!   and rejects the loser with StoreError::VersionMismatch.
//!
//! Tests exercise only the sync store trait — no async,
//! no continuity feature, no cross-process signalling.

use std::sync::Arc;

use fc_authz_manager::{AuthorizationRequestManager, AuthorizeInput};
use fc_authz_request::{
    AuthorizationOutcome, OperationHash, Provenance, RequestState, Requirement, RequirementId,
    SatisfiedValue,
};
use fc_authz_request::{AuthzRequestError, CapabilityReference};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore, StoreError};
use fc_resolver::ResolverRegistry;
use fc_resolver_test::DeterministicResolver;

fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    use std::sync::atomic::{AtomicI64, Ordering};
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

/// §71 §Persistence "restart after response before reevaluation".
///
/// Model the crash-between-store-write-and-manager-reevaluate case:
/// the response value HAS reached the durable store (a resolver
/// invoked `store.submit_value`) but the manager has NOT yet
/// reevaluated to terminalise the request. On restart the manager
/// must still be able to complete the reevaluation and reach the
/// terminal state — durable state carries the response forward.
#[test]
fn restart_after_response_before_reevaluation() {
    // ─── Arrange: create a Waiting request ───────────────────────
    let concrete = MemoryAuthorizationStore::new();
    let store: Arc<dyn AuthorizationStore> = Arc::new(concrete.clone());
    let mut registry = ResolverRegistry::new();
    registry.register(Arc::new(DeterministicResolver::new()));
    let mgr = AuthorizationRequestManager::new(store, registry, ticking_clock());
    let (request_id, outcome) = mgr
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(vec![0x77; 32]),
            // Two requirements: R1 will be satisfied pre-restart
            // (bypassing manager reevaluate — this models the
            // crash), R2 will be satisfied post-restart to drive
            // the reevaluation that terminalises the request.
            requirements: vec![requirement("R1"), requirement("R2")],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    assert!(matches!(outcome, AuthorizationOutcome::Waiting(_)));

    // ─── Act: write the R1 response directly to the store (bypass
    // the manager's reevaluate step — simulates the crash between
    // store.submit_value and manager reevaluate). ────────────────
    let now = 500;
    let provenance = Provenance {
        resolver_kind: "deterministic".into(),
        authenticated_principal: None,
        at: now,
        response_id: Some("resp-1".into()),
    };
    mgr.store()
        .submit_value(
            &request_id,
            &RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
            provenance,
            now,
        )
        .expect("store.submit_value R1");
    // The store now carries R1's value, but the manager never
    // reevaluated — the request is still Waiting on R2 (and R1's
    // reevaluation).
    let mid_snap = mgr.store().get(&request_id).unwrap();
    assert_eq!(mid_snap.state, RequestState::Waiting);
    assert!(
        mid_snap.requirements[0].satisfied.is_some(),
        "R1 must be marked satisfied even though state is still Waiting"
    );
    assert!(
        mid_snap.requirements[1].satisfied.is_none(),
        "R2 is still Pending — the response never arrived"
    );

    // ─── Simulate restart: serialise, drop, deserialise ──────────
    let bytes = concrete.to_bytes();
    drop(mgr);
    drop(concrete);
    let restored = MemoryAuthorizationStore::from_bytes(&bytes).expect("from_bytes");
    let restored_store: Arc<dyn AuthorizationStore> = Arc::new(restored);
    let mut restored_registry = ResolverRegistry::new();
    restored_registry.register(Arc::new(DeterministicResolver::new()));
    let restored_mgr = AuthorizationRequestManager::new(
        restored_store,
        restored_registry,
        ticking_clock(),
    );

    // ─── Assert: the response survived the restart. R1's
    // satisfied value is still there; R2 still pending. ──────────
    let recovered = restored_mgr.get(&request_id).expect("get after restart");
    assert_eq!(recovered.state, RequestState::Waiting);
    assert!(
        recovered.requirements[0].satisfied.is_some(),
        "R1's response value must survive restart via the durable journal"
    );
    assert!(
        recovered.requirements[1].satisfied.is_none(),
        "R2 still pending after restart"
    );

    // ─── Act: satisfy R2 through the manager. Manager
    // reevaluates, sees R1 already satisfied (durable) AND R2 now
    // satisfied → terminalises. The pre-restart R1 response drives
    // the terminal transition without being re-delivered. ────────
    let outcome = restored_mgr
        .submit_fact(
            &request_id,
            &RequirementId::new("R2"),
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact R2 after restart");
    assert!(
        matches!(outcome, AuthorizationOutcome::Allowed(_)),
        "reevaluation must see R1's pre-restart satisfied value AND R2's post-\
         restart satisfied value and terminalise to Allowed, got {outcome:?}"
    );
    assert_eq!(
        restored_mgr.get(&request_id).unwrap().state,
        RequestState::Allowed,
        "durable state must reach Allowed after restart-driven reevaluation"
    );
}

/// §71 §Persistence "concurrent responses" — §47 optimistic-
/// concurrency guarantee.
///
/// Two writers observe the same request version and race a state
/// transition via compare_and_set_state. The store accepts exactly
/// one; the loser gets StoreError::VersionMismatch with both
/// versions surfaced. Nothing else can slip through.
#[test]
fn concurrent_responses_race_via_optimistic_concurrency() {
    let store = Arc::new(MemoryAuthorizationStore::new());
    let mut registry = ResolverRegistry::new();
    registry.register(Arc::new(DeterministicResolver::new()));
    let mgr = AuthorizationRequestManager::new(
        Arc::clone(&store) as Arc<dyn AuthorizationStore>,
        registry,
        ticking_clock(),
    );
    let (request_id, _) = mgr
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(vec![0x88; 32]),
            requirements: vec![requirement("R1")],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");

    // Both writers read the current version.
    let seen = mgr.get(&request_id).expect("read for race");
    let expected_version = seen.version;

    // Writer A wins the race — transitions Waiting → Cancelled.
    let winner = store.compare_and_set_state(
        &request_id,
        expected_version,
        RequestState::Cancelled,
        None,
        900,
    );
    assert!(winner.is_ok(), "first writer must win, got {winner:?}");

    // Writer B raced with the same expected_version. §47 rejects.
    let loser = store.compare_and_set_state(
        &request_id,
        expected_version, // stale — winner already bumped it
        RequestState::Expired,
        None,
        901,
    );
    match loser {
        Err(StoreError::VersionMismatch {
            request_id: id,
            expected,
            actual,
        }) => {
            assert_eq!(id, request_id);
            assert_eq!(expected, expected_version);
            assert!(
                actual > expected_version,
                "actual version must be strictly greater than the stale expected"
            );
        }
        other => panic!(
            "loser MUST fail with VersionMismatch, got {other:?} (would mean two \
             concurrent transitions both took effect — §47 violation)"
        ),
    }

    // Final durable state carries the winner's transition only.
    assert_eq!(
        mgr.get(&request_id).unwrap().state,
        RequestState::Cancelled,
        "only the winning transition may be reflected in durable state"
    );
}

/// §71 §Persistence "restart during terminalization".
///
/// Models the crash-just-after-terminalization case: the durable
/// journal HAS recorded the Allowed transition (with its full
/// CapabilityReference outcome) but the caller's process died
/// before the return value reached them. On restart the durable
/// state MUST read back as Allowed with the CapabilityReference
/// intact; a second attempt to re-terminalise the same request
/// MUST be rejected via §46 (no transitions out of a terminal
/// state).
#[test]
fn restart_during_terminalization_preserves_terminal_state() {
    // ─── Arrange: create + terminalise a request in one manager ───
    let concrete = MemoryAuthorizationStore::new();
    let store: Arc<dyn AuthorizationStore> = Arc::new(concrete.clone());
    let mut registry = ResolverRegistry::new();
    registry.register(Arc::new(DeterministicResolver::new()));
    let mgr = AuthorizationRequestManager::new(store, registry, ticking_clock());
    let (request_id, _) = mgr
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(vec![0x99; 32]),
            requirements: vec![requirement("R1")],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    let outcome = mgr
        .submit_fact(
            &request_id,
            &RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit_fact");
    assert!(matches!(outcome, AuthorizationOutcome::Allowed(_)));
    let pre_restart_cap: CapabilityReference = match outcome {
        AuthorizationOutcome::Allowed(c) => c,
        _ => unreachable!(),
    };

    // ─── Simulate crash: serialise the terminal state, drop the
    // manager, rehydrate. ───────────────────────────────────────
    let bytes = concrete.to_bytes();
    drop(mgr);
    drop(concrete);
    let restored = MemoryAuthorizationStore::from_bytes(&bytes).expect("from_bytes");
    let restored_store: Arc<dyn AuthorizationStore> = Arc::new(restored);
    let mut restored_registry = ResolverRegistry::new();
    restored_registry.register(Arc::new(DeterministicResolver::new()));
    let restored_mgr = AuthorizationRequestManager::new(
        restored_store,
        restored_registry,
        ticking_clock(),
    );

    // ─── Assert 1: durable state carries the Allowed terminal
    // AND the CapabilityReference outcome, verbatim. ────────────
    let snap = restored_mgr
        .get(&request_id)
        .expect("get across terminalization restart");
    assert_eq!(snap.state, RequestState::Allowed);
    match &snap.outcome {
        Some(AuthorizationOutcome::Allowed(cap)) => {
            assert_eq!(
                cap.operation_hash.0, pre_restart_cap.operation_hash.0,
                "CapabilityReference.operation_hash must survive the crash"
            );
            assert_eq!(cap.id, pre_restart_cap.id);
            assert_eq!(cap.policy_version, pre_restart_cap.policy_version);
        }
        other => panic!(
            "restored outcome MUST carry the Allowed CapabilityReference, got {other:?}"
        ),
    }

    // ─── Assert 2: re-terminalising the same request is rejected.
    // §46 forbids transitions out of a terminal state; the store
    // reports IllegalTransition. Guards the crash-and-retry path
    // where a well-meaning caller re-invokes a terminal call. ───
    let retry = restored_mgr.cancel(&request_id);
    match retry {
        Err(fc_authz_manager::ManagerError::Store(StoreError::Request(
            AuthzRequestError::IllegalTransition(_),
        ))) => {
            // Expected — a durable-Allowed request cannot become
            // durable-Cancelled without violating §46.
        }
        other => panic!(
            "re-terminalising a durable Allowed request MUST fail with \
             IllegalTransition, got {other:?}"
        ),
    }

    // ─── Assert 3: durable state is STILL Allowed after the
    // rejected retry. The store must reject illegal transitions
    // atomically — no partial mutation. ─────────────────────────
    let snap = restored_mgr.get(&request_id).unwrap();
    assert_eq!(
        snap.state,
        RequestState::Allowed,
        "rejected retry MUST NOT disturb the durable Allowed state"
    );
}
