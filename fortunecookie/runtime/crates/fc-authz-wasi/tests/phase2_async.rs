//! FC-0029 Phase 2 async tests.
//!
//! Covers:
//! * `WakingManager::cancel` and `expire` wake pending
//!   `wait_for_terminal` futures.
//! * `WakingManager::subscribe(request_id, after_sequence)` yields
//!   the durable event log with reconnectable semantics per §24.
//! * The stream ends when the request reaches a terminal state and
//!   every event through that transition has been yielded.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use fc_authz_manager::{AuthorizationRequestManager, AuthorizeInput};
use fc_authz_request::{
    AuthorizationEventKind, AuthorizationOutcome, OperationHash, RequestState, Requirement,
    RequirementId, SatisfiedValue,
};
use fc_authz_store::MemoryAuthorizationStore;
use fc_authz_wasi::{WakeRegistry, WaitError, WakingManager};
use fc_resolver::{ResolutionStatus, Resolver, ResolverRegistry, RetryPolicy};

struct CountingWaker(Arc<AtomicI64>);

impl Wake for CountingWaker {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

fn counting_waker() -> (Waker, Arc<AtomicI64>) {
    let counter = Arc::new(AtomicI64::new(0));
    let waker = Waker::from(Arc::new(CountingWaker(counter.clone())));
    (waker, counter)
}

fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    let counter = Arc::new(AtomicI64::new(100));
    Arc::new(move || counter.fetch_add(1, Ordering::SeqCst))
}

/// Resolver that always returns `Pending`; forces requests onto
/// the two-step Waiting → submit_fact path.
struct PendingResolver;

impl Resolver for PendingResolver {
    fn kind(&self) -> &str {
        "static-pending"
    }
    fn retry_policy(&self) -> RetryPolicy {
        RetryPolicy::Never
    }
    fn resolve(
        &self,
        _r: &fc_authz_request::RequestId,
        _q: &Requirement,
    ) -> ResolutionStatus {
        ResolutionStatus::Pending
    }
}

fn require(id: &str, kind: &str) -> Requirement {
    Requirement {
        id: RequirementId::new(id),
        resolver_kind: kind.into(),
        attribute: "x".into(),
        details: None,
        satisfied: None,
        provenance: None,
        target_principal: None,
    }
}

fn build_waking() -> WakingManager {
    let store = Arc::new(MemoryAuthorizationStore::new());
    let mut registry = ResolverRegistry::new();
    registry.register(Arc::new(PendingResolver));
    let manager = Arc::new(AuthorizationRequestManager::new(
        store,
        registry,
        ticking_clock(),
    ));
    let wake_registry = WakeRegistry::new();
    WakingManager::new(manager, wake_registry)
}

fn poll_once<F: Future + Unpin>(fut: &mut F, waker: &Waker) -> Poll<F::Output> {
    let mut cx = Context::from_waker(waker);
    Pin::new(fut).poll(&mut cx)
}

#[test]
fn cancel_wakes_pending_wait_future() {
    let waking = build_waking();
    let (id, _outcome) = waking
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"cancel-wake".to_vec()),
            requirements: vec![require("R1", "static-pending")],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");

    let mut fut = waking.wait_for_terminal(id.clone());
    let (waker, wake_count) = counting_waker();
    assert!(matches!(poll_once(&mut fut, &waker), Poll::Pending));
    assert_eq!(waking.registry().pending(&id), 1);

    waking.cancel(&id).expect("cancel");
    assert_eq!(waking.registry().pending(&id), 0, "waker consumed");
    assert!(wake_count.load(Ordering::SeqCst) >= 1, "waker fired");

    // Re-poll: the store's Cancelled state has no outcome, so the
    // future surfaces TerminalWithoutOutcome — but the future
    // resolves (not Pending), which is the point of the wake.
    match poll_once(&mut fut, &waker) {
        Poll::Ready(Err(WaitError::TerminalWithoutOutcome(_))) => {}
        other => panic!("expected TerminalWithoutOutcome, got {other:?}"),
    }

    let snapshot = waking.poll_snapshot(&id).expect("snapshot");
    assert_eq!(snapshot.state, RequestState::Cancelled);
}

#[test]
fn expire_wakes_pending_wait_future() {
    let waking = build_waking();
    let (id, _outcome) = waking
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"expire-wake".to_vec()),
            requirements: vec![require("R1", "static-pending")],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");

    let mut fut = waking.wait_for_terminal(id.clone());
    let (waker, wake_count) = counting_waker();
    assert!(matches!(poll_once(&mut fut, &waker), Poll::Pending));
    assert_eq!(waking.registry().pending(&id), 1);

    waking.expire(&id).expect("expire");
    assert_eq!(waking.registry().pending(&id), 0);
    assert!(wake_count.load(Ordering::SeqCst) >= 1);

    let snapshot = waking.poll_snapshot(&id).expect("snapshot");
    assert_eq!(snapshot.state, RequestState::Expired);
}

#[test]
fn subscribe_yields_full_event_log_from_zero() {
    // Static-pending forces the two-step lifecycle. authorize
    // produces Created + Waiting; submit_fact produces
    // RequirementSatisfied + DecisionAllowed.
    let store = Arc::new(MemoryAuthorizationStore::new());
    let resolver = Arc::new(fc_resolver_test::DeterministicResolver::new());
    let mut registry = ResolverRegistry::new();
    registry.register(resolver.clone());
    let manager = Arc::new(AuthorizationRequestManager::new(
        store.clone(),
        registry,
        ticking_clock(),
    ));
    let waking = WakingManager::new(manager, WakeRegistry::new());

    let (id, _outcome) = waking
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"subscribe-happy".to_vec()),
            requirements: vec![require("R1", "deterministic")],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");

    // Drive to Allowed.
    resolver.set_response(
        id.clone(),
        RequirementId::new("R1"),
        SatisfiedValue::Boolean(true),
    );
    let outcome = waking
        .submit_fact(
            &id,
            &RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit");
    assert!(matches!(outcome, AuthorizationOutcome::Allowed(_)));

    // Now subscribe from the beginning. The stream should yield
    // every recorded event and then end.
    let mut stream = waking.subscribe(id.clone(), 0);
    let (waker, _) = counting_waker();

    let mut yielded: Vec<AuthorizationEventKind> = Vec::new();
    loop {
        let mut fut = stream.next();
        match poll_once(&mut fut, &waker) {
            Poll::Ready(Ok(Some(event))) => yielded.push(event.kind),
            Poll::Ready(Ok(None)) => break,
            Poll::Ready(Err(e)) => panic!("stream error: {e:?}"),
            Poll::Pending => panic!("terminal request should not pend"),
        }
    }
    // FC-0029 §58: authorize creates Created, submit_fact adds
    // RequirementSatisfied, evaluate to Allowed adds
    // DecisionAllowed. The exact sequence — order is stable, one
    // of each.
    assert!(matches!(yielded[0], AuthorizationEventKind::Created));
    assert!(matches!(
        yielded[1],
        AuthorizationEventKind::RequirementSatisfied { .. }
    ));
    assert!(matches!(yielded[2], AuthorizationEventKind::DecisionAllowed));
    assert_eq!(yielded.len(), 3);
}

#[test]
fn subscribe_after_sequence_skips_already_seen_events() {
    // FC-0029 §24 — reconnectable event consumption. Starting a
    // stream with `after_sequence = N` skips every event through
    // sequence N and yields only what came after.
    let store = Arc::new(MemoryAuthorizationStore::new());
    let resolver = Arc::new(fc_resolver_test::DeterministicResolver::new());
    let mut registry = ResolverRegistry::new();
    registry.register(resolver.clone());
    let manager = Arc::new(AuthorizationRequestManager::new(
        store.clone(),
        registry,
        ticking_clock(),
    ));
    let waking = WakingManager::new(manager, WakeRegistry::new());

    let (id, _outcome) = waking
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"subscribe-resume".to_vec()),
            requirements: vec![require("R1", "deterministic")],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    resolver.set_response(
        id.clone(),
        RequirementId::new("R1"),
        SatisfiedValue::Boolean(true),
    );
    waking
        .submit_fact(
            &id,
            &RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit");

    // First fetch of the log: consume Created (sequence 0). The
    // memory store assigns 0, 1, 2 for a fresh request that
    // reaches Allowed via one requirement.
    let mut first = waking.subscribe(id.clone(), 0);
    let (waker, _) = counting_waker();
    let first_event = match poll_once(&mut first.next(), &waker) {
        Poll::Ready(Ok(Some(e))) => e,
        other => panic!("first event: {other:?}"),
    };
    assert!(matches!(
        first_event.kind,
        AuthorizationEventKind::Created
    ));
    assert_eq!(first_event.sequence, 0);
    drop(first);

    // A fresh subscribe with `after_sequence = 0` — the same
    // watermark the first stream advanced from — yields the
    // remaining two events (RequirementSatisfied + DecisionAllowed)
    // and ends.
    let mut resumed = waking.subscribe(id.clone(), 0);
    let mut yielded = Vec::new();
    loop {
        match poll_once(&mut resumed.next(), &waker) {
            Poll::Ready(Ok(Some(e))) => yielded.push(e),
            Poll::Ready(Ok(None)) => break,
            other => panic!("unexpected: {other:?}"),
        }
    }
    assert_eq!(yielded.len(), 3, "fresh stream re-reads the whole log");

    // A stream constructed with `from_sequence = 2` yields only
    // events with sequence >= 2 — the resume semantics a
    // reconnecting subscriber uses after persisting `last_seen = 1`.
    let mut resume_past_1 = waking.subscribe(id.clone(), 2);
    let mut after_one = Vec::new();
    loop {
        match poll_once(&mut resume_past_1.next(), &waker) {
            Poll::Ready(Ok(Some(e))) => after_one.push(e),
            Poll::Ready(Ok(None)) => break,
            other => panic!("unexpected: {other:?}"),
        }
    }
    assert_eq!(
        after_one.len(),
        1,
        "only the DecisionAllowed event (sequence 2) remains"
    );
    assert_eq!(after_one[0].sequence, 2);
    assert!(matches!(
        after_one[0].kind,
        AuthorizationEventKind::DecisionAllowed
    ));
}

#[test]
fn subscribe_pends_while_request_is_live_and_wakes_on_state_change() {
    // A stream on a still-Waiting request returns Pending after
    // yielding the initial Created event and registers a waker.
    // A subsequent submit_fact + reach-Allowed sequence wakes the
    // subscriber, which then drains the remaining events and ends.
    let store = Arc::new(MemoryAuthorizationStore::new());
    let resolver = Arc::new(fc_resolver_test::DeterministicResolver::new());
    let mut registry = ResolverRegistry::new();
    registry.register(resolver.clone());
    let manager = Arc::new(AuthorizationRequestManager::new(
        store.clone(),
        registry,
        ticking_clock(),
    ));
    let waking = WakingManager::new(manager, WakeRegistry::new());

    // Don't stage a value — the deterministic resolver will
    // return Pending on the first probe, so the manager parks
    // the request in Waiting.
    let (id, _outcome) = waking
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"subscribe-live".to_vec()),
            requirements: vec![require("R1", "deterministic")],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");

    let mut stream = waking.subscribe(id.clone(), 0);
    let (waker, wake_count) = counting_waker();

    // First event: Created.
    let created = match poll_once(&mut stream.next(), &waker) {
        Poll::Ready(Ok(Some(e))) => e,
        other => panic!("expected Created event, got {other:?}"),
    };
    assert!(matches!(created.kind, AuthorizationEventKind::Created));

    // Second poll: no more events yet, request still Waiting →
    // Pending + waker registered.
    match poll_once(&mut stream.next(), &waker) {
        Poll::Pending => {}
        other => panic!("expected Pending, got {other:?}"),
    }
    assert_eq!(waking.registry().pending(&id), 1);
    assert_eq!(wake_count.load(Ordering::SeqCst), 0);

    // Drive to Allowed via submit_fact — wakes the subscriber.
    waking
        .submit_fact(
            &id,
            &RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
            "deterministic",
        )
        .expect("submit");
    assert!(wake_count.load(Ordering::SeqCst) >= 1);
    assert_eq!(waking.registry().pending(&id), 0, "waker consumed");

    // Drain the rest of the stream.
    let mut rest = Vec::new();
    loop {
        match poll_once(&mut stream.next(), &waker) {
            Poll::Ready(Ok(Some(e))) => rest.push(e),
            Poll::Ready(Ok(None)) => break,
            other => panic!("unexpected: {other:?}"),
        }
    }
    assert_eq!(rest.len(), 2, "RequirementSatisfied + DecisionAllowed");
    assert!(matches!(
        rest[0].kind,
        AuthorizationEventKind::RequirementSatisfied { .. }
    ));
    assert!(matches!(
        rest[1].kind,
        AuthorizationEventKind::DecisionAllowed
    ));
}

#[test]
fn subscribe_ends_immediately_on_terminal_when_no_more_events() {
    // Race condition: caller subscribes AFTER a request already
    // reached terminal state, and reads all events. The stream
    // ends without pending.
    let store = Arc::new(MemoryAuthorizationStore::new());
    let resolver = Arc::new(fc_resolver_test::DeterministicResolver::new());
    let mut registry = ResolverRegistry::new();
    registry.register(resolver.clone());
    let manager = Arc::new(AuthorizationRequestManager::new(
        store.clone(),
        registry,
        ticking_clock(),
    ));
    let waking = WakingManager::new(manager, WakeRegistry::new());

    let (id, _outcome) = waking
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"post-terminal".to_vec()),
            requirements: vec![],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    // No requirements → immediate Allowed. State is terminal now.
    let snapshot = waking.poll_snapshot(&id).expect("snapshot");
    assert_eq!(snapshot.state, RequestState::Allowed);

    // Subscribe from a high watermark past every event —
    // stream ends immediately, no Pending.
    let mut stream = waking.subscribe(id.clone(), u64::MAX);
    let (waker, _) = counting_waker();
    match poll_once(&mut stream.next(), &waker) {
        Poll::Ready(Ok(None)) => {}
        other => panic!("expected immediate end-of-stream, got {other:?}"),
    }
}
