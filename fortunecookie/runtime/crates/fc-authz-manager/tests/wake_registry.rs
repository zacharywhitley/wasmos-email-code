//! FC-0029 §63 wake-registry integration tests.
//!
//! Verify that every terminal transition on the manager
//! (`Allowed` / `Denied` / `Expired` / `Cancelled`) calls
//! [`WakeRegistry::notify`] for the request id when the manager
//! is built with `with_wake_registry(...)`. Verify the opt-out:
//! without the registry, the manager's synchronous MVP behaviour
//! is unchanged.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fc_authz_manager::{AuthorizationRequestManager, AuthorizeInput, WakeRegistry};
use fc_authz_request::{
    AuthorizationOutcome, OperationHash, RequestId, Requirement, RequirementId, SatisfiedValue,
};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};
use fc_resolver::{ResolutionStatus, Resolver, ResolverRegistry, RetryPolicy};
use fc_resolver_test::DeterministicResolver;

fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    use std::sync::atomic::AtomicI64;
    let counter = Arc::new(AtomicI64::new(100));
    Arc::new(move || counter.fetch_add(1, Ordering::SeqCst))
}

fn dangerous() -> Requirement {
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

/// A resolver that always returns [`ResolutionStatus::Failed`].
/// The stock `DeterministicResolver` covers Pending/Success, not
/// Failed, so this small in-test resolver exercises the manager's
/// Waiting → Denied transition (and its wake wiring).
struct AlwaysFailResolver {
    kind: String,
    reason: Mutex<String>,
}
impl AlwaysFailResolver {
    fn new(reason: impl Into<String>) -> Self {
        Self {
            kind: "always-fail".into(),
            reason: Mutex::new(reason.into()),
        }
    }
}
impl Resolver for AlwaysFailResolver {
    fn kind(&self) -> &str {
        &self.kind
    }
    fn retry_policy(&self) -> RetryPolicy {
        RetryPolicy::Never
    }
    fn resolve(&self, _: &RequestId, _: &Requirement) -> ResolutionStatus {
        ResolutionStatus::Failed {
            reason: self.reason.lock().unwrap().clone(),
        }
    }
}

fn build_manager_with(
    resolvers: ResolverRegistry,
    wake: Option<Arc<WakeRegistry>>,
) -> AuthorizationRequestManager {
    let store: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::new());
    let mut m = AuthorizationRequestManager::new(store, resolvers, ticking_clock());
    if let Some(reg) = wake {
        m = m.with_wake_registry(reg);
    }
    m
}

// ─── Wake fires on Allowed transition (via submit_fact) ─────────

#[test]
fn allowed_transition_wakes_every_subscriber() {
    let wake = Arc::new(WakeRegistry::new());
    let resolver = Arc::new(DeterministicResolver::new());
    let mut registry = ResolverRegistry::new();
    registry.register(resolver.clone());
    let manager = build_manager_with(registry, Some(wake.clone()));

    // Authorize before staging a response → the resolver
    // returns Pending, so the manager parks the request in
    // Waiting rather than transitioning immediately.
    let input = AuthorizeInput {
        operation_hash: OperationHash(b"op-allow".to_vec()),
        requirements: vec![dangerous()],
        audit_context: None,
        capability_policy: None,
    };
    let (request_id, out1) = manager.authorize(input).unwrap();
    assert!(matches!(out1, AuthorizationOutcome::Waiting(_)));

    // Two subscribers — one flag, one channel.
    let flag = wake.subscribe_flag(request_id.clone());
    let rx = wake.subscribe_sync_channel(request_id.clone());
    assert_eq!(wake.subscriber_count(&request_id), 2);
    assert!(!flag.load(Ordering::SeqCst));

    // Submit the satisfying value → Allowed transition → wake fires.
    let out2 = manager
        .submit_fact(
            &request_id,
            &RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .unwrap();
    assert!(matches!(out2, AuthorizationOutcome::Allowed(_)));

    assert!(
        flag.load(Ordering::SeqCst),
        "flag subscriber must fire on Allowed transition"
    );
    assert!(
        rx.recv_timeout(Duration::from_millis(50)).is_ok(),
        "channel subscriber must fire on Allowed transition"
    );
    // Subscribers are one-shot.
    assert_eq!(wake.subscriber_count(&request_id), 0);
}

// ─── Wake fires on Denied transition ────────────────────────────

#[test]
fn denied_transition_wakes_subscribers() {
    // Use an AlwaysFail resolver so the manager sees a Failed
    // resolution and transitions directly to Denied. Because
    // the Denied transition happens inside `authorize()`, we
    // hand-code the request-id the store will mint (memory
    // store: monotonic "FC-1") and subscribe before we
    // call authorize.
    let wake = Arc::new(WakeRegistry::new());
    // Ensure the requirement's resolver_kind matches the
    // AlwaysFail resolver kind so the registry routes it.
    let mut req = dangerous();
    req.resolver_kind = "always-fail".into();

    let resolver = Arc::new(AlwaysFailResolver::new("nope"));
    let mut registry = ResolverRegistry::new();
    registry.register(resolver);
    let manager = build_manager_with(registry, Some(wake.clone()));

    // Pre-subscribe on the store's next-issued id. The memory
    // store's id scheme is documented — its first request is
    // `FC-1`. If a future store change breaks that
    // assumption, this test's setup would need updating.
    let predicted_id = RequestId::new("FC-1");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_c = hits.clone();
    wake.subscribe(
        predicted_id.clone(),
        Box::new(move || {
            hits_c.fetch_add(1, Ordering::SeqCst);
        }),
    );

    let (issued_id, outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"op-deny".to_vec()),
            requirements: vec![req],
            audit_context: None,
            capability_policy: None,
        })
        .unwrap();
    assert_eq!(issued_id, predicted_id, "memory store id scheme changed");
    assert!(matches!(outcome, AuthorizationOutcome::Denied(_)));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

// ─── Wake fires on Cancelled transition ─────────────────────────

#[test]
fn cancelled_transition_wakes_subscribers() {
    let wake = Arc::new(WakeRegistry::new());
    let resolver = Arc::new(DeterministicResolver::new());
    let mut registry = ResolverRegistry::new();
    registry.register(resolver);
    let manager = build_manager_with(registry, Some(wake.clone()));

    let (request_id, out) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"op-cancel".to_vec()),
            requirements: vec![dangerous()],
            audit_context: None,
            capability_policy: None,
        })
        .unwrap();
    assert!(matches!(out, AuthorizationOutcome::Waiting(_)));

    let flag = wake.subscribe_flag(request_id.clone());
    manager.cancel(&request_id).unwrap();
    assert!(flag.load(Ordering::SeqCst));
}

// ─── Wake fires on Expired transition ───────────────────────────

#[test]
fn expired_transition_wakes_subscribers() {
    let wake = Arc::new(WakeRegistry::new());
    let resolver = Arc::new(DeterministicResolver::new());
    let mut registry = ResolverRegistry::new();
    registry.register(resolver);
    let manager = build_manager_with(registry, Some(wake.clone()));

    let (request_id, out) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"op-expire".to_vec()),
            requirements: vec![dangerous()],
            audit_context: None,
            capability_policy: None,
        })
        .unwrap();
    assert!(matches!(out, AuthorizationOutcome::Waiting(_)));

    let flag = wake.subscribe_flag(request_id.clone());
    manager.expire(&request_id).unwrap();
    assert!(flag.load(Ordering::SeqCst));
}

// ─── No wake registry: MVP behaviour unchanged ──────────────────

#[test]
fn manager_without_wake_registry_is_unchanged() {
    let resolver = Arc::new(DeterministicResolver::new());
    let mut registry = ResolverRegistry::new();
    registry.register(resolver.clone());
    let manager = build_manager_with(registry, None);

    // Stage a Success then authorize — the DeterministicResolver
    // needs the request-id to route the staged value. Memory
    // store issues FC-1 first.
    resolver.set_response(
        RequestId::new("FC-1"),
        RequirementId::new("R1"),
        SatisfiedValue::Boolean(true),
    );
    let (request_id, out) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"op".to_vec()),
            requirements: vec![dangerous()],
            audit_context: None,
            capability_policy: None,
        })
        .unwrap();
    assert_eq!(request_id, RequestId::new("FC-1"));
    assert!(matches!(out, AuthorizationOutcome::Allowed(_)));
    let snap = manager.get(&request_id).unwrap();
    assert_eq!(snap.state, fc_authz_request::RequestState::Allowed);
}

// ─── Subscribe after terminal transition is a no-op ─────────────

#[test]
fn subscribing_after_terminal_transition_yields_no_wake() {
    // FC-0029 §63 forward-in-time property: a subscriber added
    // after the wake already fired cannot be retroactively
    // notified. The registry does not remember past wakes; the
    // subscription simply lives forward until the NEXT wake
    // (which, for a terminal request, never comes).
    let wake = Arc::new(WakeRegistry::new());
    let resolver = Arc::new(DeterministicResolver::new());
    let mut registry = ResolverRegistry::new();
    registry.register(resolver.clone());
    let manager = build_manager_with(registry, Some(wake.clone()));

    // Stage a Success then authorize with the matching id.
    resolver.set_response(
        RequestId::new("FC-1"),
        RequirementId::new("R1"),
        SatisfiedValue::Boolean(true),
    );
    let (request_id, out) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"op".to_vec()),
            requirements: vec![dangerous()],
            audit_context: None,
            capability_policy: None,
        })
        .unwrap();
    assert!(matches!(out, AuthorizationOutcome::Allowed(_)));

    // Subscribe AFTER the terminal transition — the flag stays
    // false forever.
    let flag = wake.subscribe_flag(request_id.clone());
    assert!(!flag.load(Ordering::SeqCst));
}
