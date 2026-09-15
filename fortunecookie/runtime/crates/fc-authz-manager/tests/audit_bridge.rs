//! FC-0029 §58 → FC-0010 audit-bridge tests.
//!
//! Verifies that when a manager is built with
//! [`AuthorizationRequestManager::with_audit_sink`] and the caller
//! supplies an [`AuditContext`] on `AuthorizeInput`, the manager
//! cross-posts request-lifecycle events into the sink using the
//! four FC-0029 kinds. When either side is missing, the bridge is a
//! no-op.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use fc_audit::{AuditSink, EventKind, InterfaceId, MemorySink};
use fc_authz_manager::{
    AuditContext, AuthorizationRequestManager, AuthorizeInput,
};
use fc_authz_request::{
    AuthorizationOutcome, OperationHash, Requirement, RequirementId, SatisfiedValue,
};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};
use fc_resolver::{ResolutionStatus, Resolver, ResolverRegistry, RetryPolicy};

fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    let counter = Arc::new(AtomicI64::new(1_700_000_000));
    Arc::new(move || counter.fetch_add(1, Ordering::SeqCst))
}

fn ctx_for(instance: &str) -> AuditContext {
    let mut cookie = [0u8; 32];
    cookie[0..7].copy_from_slice(b"authz:0");
    AuditContext {
        cookie_id: cookie,
        interface: InterfaceId::new("fc", "authz", "request", "0.1.0"),
        instance: instance.to_owned(),
    }
}

fn requirement(id: &str, resolver_kind: &str) -> Requirement {
    Requirement {
        id: RequirementId::new(id),
        resolver_kind: resolver_kind.into(),
        attribute: "human.confirmed".into(),
        details: None,
        satisfied: None,
        provenance: None,
        target_principal: None,
    }
}

/// Test double: a resolver that returns `Success(true)` for any
/// requirement using its registered kind. Lets the sync-success
/// path fire from inside `evaluate` on the initial `authorize`
/// call, without needing the request-id up front.
struct StaticSuccessResolver;

impl Resolver for StaticSuccessResolver {
    fn kind(&self) -> &str {
        "static-success"
    }
    fn retry_policy(&self) -> RetryPolicy {
        RetryPolicy::Never
    }
    fn resolve(
        &self,
        _request_id: &fc_authz_request::RequestId,
        _requirement: &Requirement,
    ) -> ResolutionStatus {
        ResolutionStatus::Success(SatisfiedValue::Boolean(true))
    }
}

/// Test double: a resolver that always fails. Exercises the
/// `DecisionDenied` bridge path.
struct StaticFailResolver;

impl Resolver for StaticFailResolver {
    fn kind(&self) -> &str {
        "static-fail"
    }
    fn retry_policy(&self) -> RetryPolicy {
        RetryPolicy::Never
    }
    fn resolve(
        &self,
        _request_id: &fc_authz_request::RequestId,
        _requirement: &Requirement,
    ) -> ResolutionStatus {
        ResolutionStatus::Failed {
            reason: "policy-refused".into(),
        }
    }
}

/// Test double: a resolver that always returns `Pending`. Forces
/// the manager onto the `Waiting` path so `submit_fact` drives the
/// terminal transition.
struct StaticPendingResolver;

impl Resolver for StaticPendingResolver {
    fn kind(&self) -> &str {
        "static-pending"
    }
    fn retry_policy(&self) -> RetryPolicy {
        RetryPolicy::Never
    }
    fn resolve(
        &self,
        _request_id: &fc_authz_request::RequestId,
        _requirement: &Requirement,
    ) -> ResolutionStatus {
        ResolutionStatus::Pending
    }
}

fn build_manager<R: Resolver + 'static>(
    resolver: R,
    sink: Option<Arc<dyn AuditSink>>,
) -> AuthorizationRequestManager {
    let store: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::new());
    let mut registry = ResolverRegistry::new();
    registry.register(Arc::new(resolver));
    let mut manager = AuthorizationRequestManager::new(store, registry, ticking_clock());
    if let Some(sink) = sink {
        manager = manager.with_audit_sink(sink);
    }
    manager
}

#[test]
fn bridge_no_op_when_sink_missing_but_context_present() {
    let manager = build_manager(StaticSuccessResolver, None);
    let (_id, outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"noop-sink".to_vec()),
            requirements: vec![],
            audit_context: Some(ctx_for("noop-sink")),
            capability_policy: None,
        })
        .expect("authorize");
    assert!(matches!(outcome, AuthorizationOutcome::Allowed(_)));
}

#[test]
fn bridge_no_op_when_sink_present_but_context_missing() {
    let sink = Arc::new(MemorySink::new());
    let manager = build_manager(
        StaticSuccessResolver,
        Some(sink.clone() as Arc<dyn AuditSink>),
    );
    let (_id, outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"noop-ctx".to_vec()),
            requirements: vec![],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    assert!(matches!(outcome, AuthorizationOutcome::Allowed(_)));
    assert!(sink.is_empty(), "no events should be emitted");
}

#[test]
fn bridge_emits_created_and_allowed_for_immediate_authorize() {
    let sink = Arc::new(MemorySink::new());
    let manager = build_manager(
        StaticSuccessResolver,
        Some(sink.clone() as Arc<dyn AuditSink>),
    );
    let (id, outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"immediate-allow".to_vec()),
            requirements: vec![],
            audit_context: Some(ctx_for("immediate-allow")),
            capability_policy: None,
        })
        .expect("authorize");
    assert!(matches!(outcome, AuthorizationOutcome::Allowed(_)));

    let events = sink.snapshot();
    let kinds: Vec<EventKind> = events.iter().map(|e| e.kind).collect();
    // FC-0029 §58 sequence for a zero-requirement immediate allow:
    // Created → EvaluationStarted → CapabilityIssued → DecisionAllowed.
    assert_eq!(
        kinds,
        vec![
            EventKind::RequestCreated,
            EventKind::EvaluationStarted,
            EventKind::CapabilityIssued,
            EventKind::DecisionAllowed,
        ],
        "unexpected event sequence: {kinds:?}"
    );
    assert!(events[0].details.contains(id.as_str()));
    assert!(events.last().unwrap().details.contains(id.as_str()));
    for e in &events {
        assert_eq!(e.instance, "immediate-allow");
        assert_eq!(e.interface.package, "authz");
    }
}

#[test]
fn bridge_emits_created_satisfied_allowed_for_sync_success() {
    let sink = Arc::new(MemorySink::new());
    let manager = build_manager(
        StaticSuccessResolver,
        Some(sink.clone() as Arc<dyn AuditSink>),
    );
    let (_id, outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"sync-satisfy".to_vec()),
            requirements: vec![requirement("R1", "static-success")],
            audit_context: Some(ctx_for("sync-satisfy")),
            capability_policy: None,
        })
        .expect("authorize");
    assert!(matches!(outcome, AuthorizationOutcome::Allowed(_)));

    let events = sink.snapshot();
    let kinds: Vec<EventKind> = events.iter().map(|e| e.kind).collect();
    // FC-0029 §58 sequence for sync resolver satisfaction:
    // Created → EvaluationStarted → RequirementSatisfied →
    // CapabilityIssued → DecisionAllowed.
    assert_eq!(
        kinds,
        vec![
            EventKind::RequestCreated,
            EventKind::EvaluationStarted,
            EventKind::RequirementSatisfied,
            EventKind::CapabilityIssued,
            EventKind::DecisionAllowed,
        ]
    );
    // Find the RequirementSatisfied event and check its details.
    let satisfied = events
        .iter()
        .find(|e| e.kind == EventKind::RequirementSatisfied)
        .expect("RequirementSatisfied event");
    assert!(satisfied.details.contains("requirement-id=R1"));
}

#[test]
fn bridge_emits_created_then_denied_when_resolver_fails() {
    let sink = Arc::new(MemorySink::new());
    let manager = build_manager(
        StaticFailResolver,
        Some(sink.clone() as Arc<dyn AuditSink>),
    );
    let (_id, outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"deny".to_vec()),
            requirements: vec![requirement("R1", "static-fail")],
            audit_context: Some(ctx_for("deny")),
            capability_policy: None,
        })
        .expect("authorize");
    assert!(matches!(outcome, AuthorizationOutcome::Denied(_)));

    let events = sink.snapshot();
    let kinds: Vec<EventKind> = events.iter().map(|e| e.kind).collect();
    // FC-0029 §58 sequence for a resolver-refused request:
    // Created → EvaluationStarted → DecisionDenied.
    assert_eq!(
        kinds,
        vec![
            EventKind::RequestCreated,
            EventKind::EvaluationStarted,
            EventKind::DecisionDenied,
        ]
    );
    let denied = events
        .iter()
        .find(|e| e.kind == EventKind::DecisionDenied)
        .expect("DecisionDenied event");
    assert!(denied.details.contains("fc.authz.resolver-failed"));
}

#[test]
fn bridge_emits_satisfied_and_allowed_across_submit_fact() {
    // Static-pending on first authorize → Waiting; submit_fact
    // then satisfies R1 and reevaluates to Allowed.
    let sink = Arc::new(MemorySink::new());
    let manager = build_manager(
        StaticPendingResolver,
        Some(sink.clone() as Arc<dyn AuditSink>),
    );
    let (id, outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"deferred".to_vec()),
            requirements: vec![requirement("R1", "static-pending")],
            audit_context: Some(ctx_for("deferred")),
            capability_policy: None,
        })
        .expect("authorize");
    assert!(matches!(outcome, AuthorizationOutcome::Waiting(_)));
    // Only Created + EvaluationStarted after the initial authorize
    // because every resolver returned Pending.
    let initial_kinds: Vec<EventKind> = sink.snapshot().iter().map(|e| e.kind).collect();
    assert_eq!(
        initial_kinds,
        vec![EventKind::RequestCreated, EventKind::EvaluationStarted],
    );

    let outcome = manager
        .submit_fact(
            &id,
            &RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
            "static-pending",
        )
        .expect("submit");
    assert!(matches!(outcome, AuthorizationOutcome::Allowed(_)));

    let kinds: Vec<EventKind> = sink.snapshot().iter().map(|e| e.kind).collect();
    // FC-0029 §58 full sequence across authorize+submit_fact:
    // Created + EvaluationStarted (from authorize) then
    // RequirementSatisfied + ReevaluationStarted (from submit_fact)
    // then CapabilityIssued + DecisionAllowed (from the re-run
    // evaluate). The evaluate loop does NOT re-emit
    // RequirementSatisfied because the requirement is already
    // `Some(satisfied)`.
    assert_eq!(
        kinds,
        vec![
            EventKind::RequestCreated,
            EventKind::EvaluationStarted,
            EventKind::RequirementSatisfied,
            EventKind::ReevaluationStarted,
            EventKind::CapabilityIssued,
            EventKind::DecisionAllowed,
        ],
        "unexpected event sequence: {kinds:?}"
    );
}

#[test]
fn bridge_forgets_context_after_terminal_transition() {
    // After terminal Allowed the cache SHOULD drop the request's
    // context so a stale submit_fact cannot leak more events.
    let sink = Arc::new(MemorySink::new());
    let manager = build_manager(
        StaticSuccessResolver,
        Some(sink.clone() as Arc<dyn AuditSink>),
    );
    let (id, _outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"terminal".to_vec()),
            requirements: vec![],
            audit_context: Some(ctx_for("terminal")),
            capability_policy: None,
        })
        .expect("authorize");
    let before = sink.snapshot().len();
    let _ = manager.submit_fact(
        &id,
        &RequirementId::new("nonexistent"),
        SatisfiedValue::Boolean(true),
        "static-success",
    );
    let after = sink.snapshot().len();
    assert_eq!(before, after, "no new events after terminal transition");
}

#[test]
fn bridge_emits_request_cancelled_on_cancel() {
    // FC-0029 §17 caller cancel path. The manager transitions the
    // request into Cancelled and the audit bridge emits the
    // matching FC-0029 §58 `request-cancelled` event.
    let sink = Arc::new(MemorySink::new());
    let manager = build_manager(
        StaticPendingResolver,
        Some(sink.clone() as Arc<dyn AuditSink>),
    );
    let (id, outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"cancel-me".to_vec()),
            requirements: vec![requirement("R1", "static-pending")],
            audit_context: Some(ctx_for("cancel-me")),
            capability_policy: None,
        })
        .expect("authorize");
    assert!(matches!(outcome, AuthorizationOutcome::Waiting(_)));

    manager.cancel(&id).expect("cancel");

    let kinds: Vec<EventKind> = sink.snapshot().iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        vec![
            EventKind::RequestCreated,
            EventKind::EvaluationStarted,
            EventKind::RequestCancelled,
        ]
    );
    // Cancel is idempotent from the audit-bridge's perspective —
    // a second cancel on the now-terminal request errors and does
    // not emit a duplicate event.
    let before = sink.snapshot().len();
    let _ = manager.cancel(&id);
    let after = sink.snapshot().len();
    assert_eq!(before, after, "no duplicate cancel event");
}

#[test]
fn bridge_emits_requirement_added_on_add_requirement_call() {
    // FC-0029 §23/§24 — the manager's `add_requirement` entry
    // extends a Waiting request's requirement set (a "Wait-hold").
    let sink = Arc::new(MemorySink::new());
    let manager = build_manager(
        StaticPendingResolver,
        Some(sink.clone() as Arc<dyn AuditSink>),
    );
    let (id, outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"add-req".to_vec()),
            requirements: vec![requirement("R1", "static-pending")],
            audit_context: Some(ctx_for("add-req")),
            capability_policy: None,
        })
        .expect("authorize");
    assert!(matches!(outcome, AuthorizationOutcome::Waiting(_)));

    manager
        .add_requirement(&id, requirement("R2", "static-pending"))
        .expect("add_requirement");

    let events = sink.snapshot();
    let kinds: Vec<EventKind> = events.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        vec![
            EventKind::RequestCreated,
            EventKind::EvaluationStarted,
            EventKind::RequirementAdded,
        ]
    );
    let added = events
        .iter()
        .find(|e| e.kind == EventKind::RequirementAdded)
        .expect("RequirementAdded event");
    assert!(added.details.contains(id.as_str()));
    assert!(added.details.contains("requirement-id=R2"));

    // The store's durable journal carries the RequirementAdded too.
    let journal = manager.store().events(&id).expect("events");
    assert!(journal.iter().any(|e| matches!(
        &e.kind,
        fc_authz_request::AuthorizationEventKind::RequirementAdded { requirement_id }
            if requirement_id.as_str() == "R2"
    )));

    // add_requirement on a terminal request errors and emits nothing.
    manager.cancel(&id).expect("cancel");
    let before = sink.snapshot().len();
    assert!(manager
        .add_requirement(&id, requirement("R3", "static-pending"))
        .is_err());
    assert_eq!(sink.snapshot().len(), before);
}

#[test]
fn bridge_emits_request_expired_on_expire() {
    // FC-0029 §17 deadline-driven expiry path. The MVP exposes
    // `expire()` as a caller-driven poke; a future async manager
    // schedules it off the request's deadline.
    let sink = Arc::new(MemorySink::new());
    let manager = build_manager(
        StaticPendingResolver,
        Some(sink.clone() as Arc<dyn AuditSink>),
    );
    let (id, _outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"expire-me".to_vec()),
            requirements: vec![requirement("R1", "static-pending")],
            audit_context: Some(ctx_for("expire-me")),
            capability_policy: None,
        })
        .expect("authorize");

    manager.expire(&id).expect("expire");

    let kinds: Vec<EventKind> = sink.snapshot().iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        vec![
            EventKind::RequestCreated,
            EventKind::EvaluationStarted,
            EventKind::RequestExpired,
        ]
    );
}
