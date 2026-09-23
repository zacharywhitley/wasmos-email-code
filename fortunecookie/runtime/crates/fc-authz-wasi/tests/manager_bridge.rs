//! Bridge test — verifies that
//! [`WakingManager::install_manager_wake_bridge`] wires a
//! [`fc_authz_manager::WakeRegistry`] into the wasi wake surface
//! so a terminal transition triggered directly on the underlying
//! manager (bypassing the wasi wrapper) wakes a
//! [`WakingManager::wait_for_terminal`] future.
//!
//! Without the bridge, a caller that clones the underlying
//! `Arc<AuthorizationRequestManager>` and calls
//! e.g. `manager.cancel(id)` on it directly wakes any
//! `fc_authz_manager::WakeRegistry` subscribers but does NOT
//! wake the wasi crate's Waker-based subscribers — the wasi
//! `WakingManager::cancel` wrapper is the only path that
//! historically called `wasi_registry.notify`. This test proves
//! the bridge closes that gap.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use fc_authz_manager::{AuthorizationRequestManager, AuthorizeInput};
use fc_authz_request::{
    AuthorizationOutcome, OperationHash, Requirement, RequirementId,
};
use fc_authz_store::MemoryAuthorizationStore;
use fc_authz_wasi::{WaitError, WakeRegistry, WakingManager};
use fc_resolver::ResolverRegistry;
use fc_resolver_test::DeterministicResolver;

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

fn build_bridged() -> (Arc<AuthorizationRequestManager>, WakingManager) {
    let store = Arc::new(MemoryAuthorizationStore::new());
    let resolver = Arc::new(DeterministicResolver::new());
    let mut registry = ResolverRegistry::new();
    registry.register(resolver);
    let manager_wake = Arc::new(fc_authz_manager::WakeRegistry::new());
    let manager = Arc::new(
        AuthorizationRequestManager::new(store, registry, ticking_clock())
            .with_wake_registry(manager_wake.clone()),
    );
    let wasi_wake = WakeRegistry::new();
    let waking = WakingManager::new(manager.clone(), wasi_wake);
    waking.install_manager_wake_bridge(&manager_wake);
    (manager, waking)
}

// ─── Bare-manager cancel wakes the wasi surface via the bridge ──

#[test]
fn bare_manager_cancel_wakes_wasi_wait_via_bridge() {
    let (manager, waking) = build_bridged();

    // Park a request in Waiting so we can cancel it later.
    let (request_id, out) = waking
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"op-bridged-cancel".to_vec()),
            requirements: vec![require_deterministic_confirm()],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");
    assert!(matches!(out, AuthorizationOutcome::Waiting(_)));

    // Register a WaitForTerminal future — one wasi-side Waker
    // is now parked.
    let mut fut = waking.wait_for_terminal(request_id.clone());
    let (waker, wake_count) = counting_waker();
    assert!(matches!(poll_once(&mut fut, &waker), Poll::Pending));
    assert_eq!(
        waking.registry().pending(&request_id),
        1,
        "one Waker parked before cancel"
    );

    // Bypass the wasi WakingManager wrapper — cancel via the raw
    // manager. Without the bridge installed, this would leave
    // the Waker parked; with the bridge, the manager's terminal
    // transition fires the forward hook which notifies the wasi
    // registry which wakes the Waker.
    manager.cancel(&request_id).expect("cancel");

    assert!(
        wake_count.load(Ordering::SeqCst) >= 1,
        "bridge must have woken the wasi Waker via the manager's forward hook"
    );
    assert_eq!(
        waking.registry().pending(&request_id),
        0,
        "wasi registry drained the Waker on notify"
    );
}

// ─── Bare-manager expire also flows through ─────────────────────

#[test]
fn bare_manager_expire_wakes_wasi_wait_via_bridge() {
    let (manager, waking) = build_bridged();

    let (request_id, _) = waking
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"op-bridged-expire".to_vec()),
            requirements: vec![require_deterministic_confirm()],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");

    let mut fut = waking.wait_for_terminal(request_id.clone());
    let (waker, wake_count) = counting_waker();
    assert!(matches!(poll_once(&mut fut, &waker), Poll::Pending));

    // Bypass wasi — expire directly.
    manager.expire(&request_id).expect("expire");
    assert!(wake_count.load(Ordering::SeqCst) >= 1);
}

// ─── Sanity: WakingManager path still works alongside the bridge ─

#[test]
fn wrapper_cancel_still_works_when_bridge_is_installed() {
    // The bridge is additive. The historical path where the
    // caller uses `waking.cancel` remains functional and must
    // not double-fire (a wake is a wake — the future resolves
    // once).
    let (_manager, waking) = build_bridged();

    let (request_id, _) = waking
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"op-wrapper-cancel".to_vec()),
            requirements: vec![require_deterministic_confirm()],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");

    let mut fut = waking.wait_for_terminal(request_id.clone());
    let (waker, wake_count) = counting_waker();
    assert!(matches!(poll_once(&mut fut, &waker), Poll::Pending));

    // Cancel via the wasi wrapper (the historical path).
    waking.cancel(&request_id).expect("cancel");

    assert!(wake_count.load(Ordering::SeqCst) >= 1);
    // Re-poll — the future resolves with the terminal state.
    match poll_once(&mut fut, &waker) {
        Poll::Ready(_) => {}
        Poll::Pending => panic!("expected Ready after cancel + wake"),
    }
}

#[allow(dead_code)]
fn _wait_error_shape(e: WaitError) -> String {
    e.to_string()
}
