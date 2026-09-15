//! End-to-end wake-registry test.
//!
//! Exercises the FC-0029 §22 `requests.wait` semantics purely in
//! native Rust — no wasmtime, no WIT ABI — by:
//!
//!   1. Building a manager backed by a memory store + a deterministic
//!      resolver that always returns `Pending` on the first probe.
//!   2. Wrapping the manager in a `WakingManager`.
//!   3. Calling `authorize`, receiving `Waiting`.
//!   4. Polling `wait_for_terminal` once — expect `Pending`, one
//!      waker registered.
//!   5. Calling `submit_fact` via the waking wrapper — expect
//!      the wake registry to fire, the waiter's pending count to
//!      drop to zero, and the future to resolve with `Allowed` on
//!      the next poll.
//!
//! Cancellation-safety is covered by the second test which drops
//! the future before completion and asserts the registry cleans up
//! on the next `notify`.
//!
//! A `wasmtime::bindgen!` layer wrapping the same wake-registry
//! primitives lands when wasmtime's stable release accepts the
//! WASI-0.3 async-WIT syntax (see `Cargo.toml` for the reason
//! deferred).

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use fc_authz_manager::{AuthorizationRequestManager, AuthorizeInput};
use fc_authz_request::{
    AuthorizationOutcome, OperationHash, RequestState, Requirement, RequirementId,
    SatisfiedValue,
};
use fc_authz_store::MemoryAuthorizationStore;
use fc_authz_wasi::{WakeRegistry, WaitError, WakingManager};
use fc_resolver::ResolverRegistry;
use fc_resolver_test::DeterministicResolver;

/// Counting waker — every wake bumps a shared atomic so the test
/// can assert the wake registry fired the expected number of times.
/// Deliberately does not use `futures::task::noop_waker` because we
/// want to observe wakes.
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

fn poll_once<F: Future + Unpin>(fut: &mut F, waker: &Waker) -> Poll<F::Output> {
    let mut cx = Context::from_waker(waker);
    Pin::new(fut).poll(&mut cx)
}

#[test]
fn wake_registry_wakes_pending_wait_future_on_terminal_transition() {
    // ─── Arrange ───
    let store = Arc::new(MemoryAuthorizationStore::new());
    let resolver = Arc::new(DeterministicResolver::new());
    let mut registry = ResolverRegistry::new();
    registry.register(resolver.clone());
    let manager = Arc::new(AuthorizationRequestManager::new(
        store.clone(),
        registry,
        ticking_clock(),
    ));
    let wake_registry = WakeRegistry::new();
    let waking = WakingManager::new(manager.clone(), wake_registry.clone());

    // ─── Act 1: create a request that returns Waiting ───
    let (request_id, outcome) = waking
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"test:dangerous-action".to_vec()),
            requirements: vec![require_deterministic_confirm()],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    matches!(outcome, AuthorizationOutcome::Waiting(_));

    // ─── Act 2: poll wait_for_terminal — expect Pending + a waker registered ───
    let mut fut = waking.wait_for_terminal(request_id.clone());
    let (waker, wake_count) = counting_waker();
    let first_poll = poll_once(&mut fut, &waker);
    assert!(matches!(first_poll, Poll::Pending), "expected Pending on first poll");
    assert_eq!(wake_registry.pending(&request_id), 1, "one waker registered");
    assert_eq!(wake_count.load(Ordering::SeqCst), 0, "no wakes yet");

    // ─── Act 3: submit the fact — expect the registry to fire ───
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
    // Fact submission triggers reevaluation → Allowed.
    assert!(
        matches!(outcome, AuthorizationOutcome::Allowed(_)),
        "expected Allowed after fact submitted, got {outcome:?}"
    );
    assert_eq!(
        wake_registry.pending(&request_id),
        0,
        "waker consumed on notify"
    );
    assert!(wake_count.load(Ordering::SeqCst) >= 1, "waker was invoked");

    // ─── Act 4: re-poll the future — expect Ready(Allowed) ───
    let second_poll = poll_once(&mut fut, &waker);
    match second_poll {
        Poll::Ready(Ok(AuthorizationOutcome::Allowed(_))) => {}
        other => panic!("expected Ready(Allowed), got {other:?}"),
    }

    // ─── Sanity: state on disk agrees ───
    let snapshot = waking.poll_snapshot(&request_id).expect("snapshot");
    assert_eq!(snapshot.state, RequestState::Allowed);
    assert!(snapshot.outcome.is_some());
}

#[test]
fn dropped_wait_future_is_cleaned_up_by_next_notify() {
    // Cancellation safety: a caller who drops a `wait_for_terminal`
    // future before completion leaves a stale waker in the registry.
    // The next `notify` MUST clear the entry so the registry does
    // not grow unbounded.
    let store = Arc::new(MemoryAuthorizationStore::new());
    let resolver = Arc::new(DeterministicResolver::new());
    let mut registry = ResolverRegistry::new();
    registry.register(resolver.clone());
    let manager = Arc::new(AuthorizationRequestManager::new(
        store.clone(),
        registry,
        ticking_clock(),
    ));
    let wake_registry = WakeRegistry::new();
    let waking = WakingManager::new(manager.clone(), wake_registry.clone());

    let (request_id, _) = waking
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"test:dropped-wait".to_vec()),
            requirements: vec![require_deterministic_confirm()],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");

    // Poll once so a waker is registered, then drop the future.
    {
        let mut fut = waking.wait_for_terminal(request_id.clone());
        let (waker, _) = counting_waker();
        let _ = poll_once(&mut fut, &waker);
        assert_eq!(wake_registry.pending(&request_id), 1);
        // fut dropped here.
    }
    // The registry still holds the stale waker — that's fine per
    // the `Future` contract (a spurious wake is legal).
    assert_eq!(wake_registry.pending(&request_id), 1);

    // Firing notify clears it.
    wake_registry.notify(&request_id);
    assert_eq!(wake_registry.pending(&request_id), 0);
}

#[test]
fn wait_for_already_terminal_request_resolves_immediately() {
    // A caller who calls wait_for_terminal AFTER the request has
    // already reached a terminal state MUST see Ready on the first
    // poll — no waker registered, no wake needed.
    let store = Arc::new(MemoryAuthorizationStore::new());
    let resolver = Arc::new(DeterministicResolver::new());
    let mut registry = ResolverRegistry::new();
    registry.register(resolver.clone());
    let manager = Arc::new(AuthorizationRequestManager::new(
        store.clone(),
        registry,
        ticking_clock(),
    ));
    let wake_registry = WakeRegistry::new();
    let waking = WakingManager::new(manager.clone(), wake_registry.clone());

    // Empty-requirement operations trivially Allow — the manager
    // returns Allowed immediately.
    let (request_id, outcome) = waking
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"test:immediate-allow".to_vec()),
            requirements: vec![],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    assert!(matches!(outcome, AuthorizationOutcome::Allowed(_)));

    let mut fut = waking.wait_for_terminal(request_id.clone());
    let (waker, wake_count) = counting_waker();
    let poll = poll_once(&mut fut, &waker);
    match poll {
        Poll::Ready(Ok(AuthorizationOutcome::Allowed(_))) => {}
        other => panic!("expected immediate Ready(Allowed), got {other:?}"),
    }
    assert_eq!(wake_registry.pending(&request_id), 0, "no waker registered");
    assert_eq!(wake_count.load(Ordering::SeqCst), 0, "no wake needed");
}

// Suppress unused warnings that come from unused imports on the
// smaller tests — Mutex is a keeper for future tests.
#[allow(dead_code)]
fn _keep_mutex_in_scope(_: Mutex<()>) {}

// Explicitly import the crate's own error type so a rename in the
// wake-registry surface breaks THIS test at compile time — the
// canary is the same shape the drift-guard uses in
// `fc-authz-request-wit`.
#[allow(dead_code)]
fn _wait_error_shape(e: WaitError) -> String {
    e.to_string()
}
