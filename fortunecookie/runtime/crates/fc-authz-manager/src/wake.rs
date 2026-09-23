//! FC-0029 §63 — request-lifecycle wake registry.
//!
//! When a durable [`AuthorizationRequest`] transitions out of
//! [`RequestState::Waiting`], live subscribers need to hear
//! about it. FC-0029 §63 pins that the wake primitive is
//! runtime-agnostic: an in-process caller uses a callback, a
//! WASI 0.3 future uses `subscribe()` on top, a synchronous CLI
//! uses a condvar. [`WakeRegistry`] is the shared substrate
//! every one of those wraps.
//!
//! The registry has three responsibilities:
//!
//! - hold a map from [`RequestId`] to a list of subscriber
//!   handlers;
//! - fire every handler for a given request exactly once when
//!   [`Self::notify`] is called, then drop them;
//! - stay small — no async runtime dependency, no OS handles
//!   held after `notify`, no growth if no one subscribes.
//!
//! Two convenience subscribe shapes ship in-box:
//!
//! - [`Self::subscribe_flag`] — returns an
//!   `Arc<AtomicBool>` set on wake. The simplest primitive; a
//!   caller polls it, or a runtime integration reads it after
//!   dispatching whatever event the wake was meant to drive.
//! - [`Self::subscribe_sync_channel`] — returns an
//!   `std::sync::mpsc::Receiver<()>` that receives once. Lets a
//!   blocking test / CLI call `.recv()` on it without pulling
//!   in tokio or futures.
//!
//! Async-runtime integrations (`tokio::sync::Notify`, futures
//! `Waker`, wasmtime host-future waker) build on top of
//! [`Self::subscribe`] with a boxed closure and stay out of this
//! crate's dependency graph.
//!
//! [`AuthorizationRequest`]: fc_authz_request::AuthorizationRequest
//! [`RequestId`]: fc_authz_request::RequestId
//! [`RequestState::Waiting`]: fc_authz_request::RequestState::Waiting

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use fc_authz_request::RequestId;

/// One-shot handler run when [`WakeRegistry::notify`] fires for
/// a request.
///
/// A handler is called exactly once and then dropped. If a
/// caller wants to be woken again, it re-subscribes after being
/// notified.
pub type WakeHandler = Box<dyn FnOnce() + Send + 'static>;

/// A persistent forward hook: fires once per [`WakeRegistry::notify`]
/// call, receiving the request id that transitioned. Distinct
/// from the per-subscription [`WakeHandler`] in that it survives
/// firings — a hook set once keeps forwarding every future
/// transition.
///
/// Bridges into higher-level async surfaces (e.g.
/// `fc-authz-wasi::WakeRegistry`) install a hook here so a
/// terminal transition on the manager wakes async waiters
/// regardless of whether the caller went through the async
/// wrapper or hit the manager directly.
pub type ForwardHook = Arc<dyn Fn(&RequestId) + Send + Sync>;

/// A registry of live subscribers keyed by [`RequestId`].
///
/// Cheap to construct, cheap to share (wrap in `Arc<_>`), safe
/// under concurrent subscribe / notify.
///
/// # Runtime-agnostic
///
/// This crate does not depend on `tokio`, `futures`, or any
/// specific async runtime. The wake primitive is a bare
/// `FnOnce()` closure — an async-runtime integration supplies
/// its own bridging closure (e.g. `move || notify.notify_one()`
/// for `tokio::sync::Notify`).
///
/// # Forward hooks
///
/// [`Self::set_forward_hook`] installs a persistent function
/// that fires on every [`Self::notify`]. Unlike per-subscription
/// handlers, a hook survives firings — it forwards every
/// future transition. Higher-level async surfaces
/// (`fc-authz-wasi::WakeRegistry`, tokio-based subscribers)
/// install a hook here so a bare-manager transition wakes their
/// waiters too.
#[derive(Default)]
pub struct WakeRegistry {
    inner: Mutex<HashMap<RequestId, Vec<WakeHandler>>>,
    forward: Mutex<Option<ForwardHook>>,
}

impl WakeRegistry {
    /// Construct an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register `handler` to run once when [`Self::notify`] fires
    /// for `request_id`. The handler is called exactly once and
    /// then dropped — if the caller needs multiple wakes, it
    /// re-subscribes.
    pub fn subscribe(&self, request_id: RequestId, handler: WakeHandler) {
        let mut guard = self.inner.lock().expect("wake registry poisoned");
        guard.entry(request_id).or_default().push(handler);
    }

    /// Subscribe using an `Arc<AtomicBool>` as the wake channel.
    /// The returned flag is `false` at subscribe time; on
    /// notification it flips to `true`. A caller can poll it
    /// directly, or hand it to an event-loop that polls after
    /// dispatching independent work.
    pub fn subscribe_flag(&self, request_id: RequestId) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        let for_handler = flag.clone();
        self.subscribe(
            request_id,
            Box::new(move || {
                for_handler.store(true, Ordering::SeqCst);
            }),
        );
        flag
    }

    /// Subscribe using a synchronous `std::sync::mpsc` channel.
    /// The returned receiver yields a single `()` when the wake
    /// fires. A blocking caller can `.recv()` on it; a CLI test
    /// can `.recv_timeout(...)` with an assertion budget. When
    /// the receiver is dropped before the wake fires, the
    /// registry silently discards the pending send.
    pub fn subscribe_sync_channel(&self, request_id: RequestId) -> mpsc::Receiver<()> {
        let (tx, rx) = mpsc::channel::<()>();
        self.subscribe(
            request_id,
            Box::new(move || {
                // Ignore send errors — the receiver may have
                // been dropped, in which case the caller
                // clearly does not want the wake.
                let _ = tx.send(());
            }),
        );
        rx
    }

    /// Wake every subscriber currently registered for
    /// `request_id`. Returns the number of handlers that ran.
    ///
    /// A single request's subscribers are drained atomically —
    /// the manager can call this without holding any other lock,
    /// and a concurrent `subscribe` for the SAME request will
    /// land on an empty subscriber list (that call is the one
    /// that races with the state transition, not this fire).
    pub fn notify(&self, request_id: &RequestId) -> usize {
        let handlers = {
            let mut guard = self.inner.lock().expect("wake registry poisoned");
            guard.remove(request_id).unwrap_or_default()
        };
        let count = handlers.len();
        for handler in handlers {
            // A panicking handler poisons neither the registry
            // nor sibling handlers on this request: catch here
            // so one broken subscriber cannot block the manager
            // notifying every other subscriber.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(handler));
        }
        // Persistent forward hook — fires AFTER the per-request
        // handlers so a bridged async surface sees the wake
        // whether or not any per-request subscribers were
        // registered. Snapshotted under a lock to avoid holding
        // the mutex across the hook call.
        let forward = {
            let guard = self.forward.lock().expect("wake registry poisoned");
            guard.clone()
        };
        if let Some(hook) = forward {
            let hook_call =
                std::panic::AssertUnwindSafe(|| hook(request_id));
            let _ = std::panic::catch_unwind(hook_call);
        }
        count
    }

    /// Drop every subscriber currently registered for
    /// `request_id` without firing them. Returns the number of
    /// handlers dropped. Useful when a request's terminal state
    /// is superseded by a clear-all bulk operation.
    pub fn clear(&self, request_id: &RequestId) -> usize {
        let mut guard = self.inner.lock().expect("wake registry poisoned");
        guard.remove(request_id).map(|v| v.len()).unwrap_or(0)
    }

    /// Number of subscribers currently registered for
    /// `request_id`. Reads with a mutex acquire — use for tests
    /// / diagnostics, not hot-path branching.
    pub fn subscriber_count(&self, request_id: &RequestId) -> usize {
        let guard = self.inner.lock().expect("wake registry poisoned");
        guard.get(request_id).map(|v| v.len()).unwrap_or(0)
    }

    /// Number of distinct requests with at least one live
    /// subscriber.
    pub fn tracked_request_count(&self) -> usize {
        let guard = self.inner.lock().expect("wake registry poisoned");
        guard.len()
    }

    /// Install (or replace) the persistent forward hook. See the
    /// crate-level docs on [`ForwardHook`] for the shape and
    /// intent. Passing a hook here replaces any previously
    /// installed one.
    ///
    /// A caller that wants to remove the hook can pass one that
    /// does nothing; the hook is called on every notify without
    /// exception so there is no "clear" API to avoid the
    /// impression that a cleared hook silently discards
    /// notifications.
    pub fn set_forward_hook(&self, hook: ForwardHook) {
        let mut guard = self.forward.lock().expect("wake registry poisoned");
        *guard = Some(hook);
    }
}

impl std::fmt::Debug for WakeRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let guard = self.inner.lock().expect("wake registry poisoned");
        f.debug_struct("WakeRegistry")
            .field("tracked_requests", &guard.len())
            .field(
                "total_handlers",
                &guard.values().map(|v| v.len()).sum::<usize>(),
            )
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    fn req(id: &str) -> RequestId {
        RequestId::new(id)
    }

    // ── subscribe / notify basics ────────────────────────────

    #[test]
    fn empty_registry_notifies_zero_handlers() {
        let reg = WakeRegistry::new();
        assert_eq!(reg.notify(&req("r-1")), 0);
    }

    #[test]
    fn subscribe_then_notify_fires_handler_exactly_once() {
        let reg = WakeRegistry::new();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = hits.clone();
        reg.subscribe(
            req("r-1"),
            Box::new(move || {
                hits_c.fetch_add(1, Ordering::SeqCst);
            }),
        );
        assert_eq!(reg.subscriber_count(&req("r-1")), 1);
        assert_eq!(reg.notify(&req("r-1")), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        // Fired handler is dropped; a second notify runs nothing.
        assert_eq!(reg.notify(&req("r-1")), 0);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn multiple_subscribers_all_fire_on_one_notify() {
        let reg = WakeRegistry::new();
        let hits = Arc::new(AtomicUsize::new(0));
        for _ in 0..3 {
            let hc = hits.clone();
            reg.subscribe(
                req("r-1"),
                Box::new(move || {
                    hc.fetch_add(1, Ordering::SeqCst);
                }),
            );
        }
        assert_eq!(reg.subscriber_count(&req("r-1")), 3);
        assert_eq!(reg.notify(&req("r-1")), 3);
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        // Registry no longer tracks r-1.
        assert_eq!(reg.subscriber_count(&req("r-1")), 0);
        assert_eq!(reg.tracked_request_count(), 0);
    }

    #[test]
    fn notify_does_not_touch_subscribers_for_other_requests() {
        let reg = WakeRegistry::new();
        let hits_a = Arc::new(AtomicUsize::new(0));
        let hits_b = Arc::new(AtomicUsize::new(0));
        let ha = hits_a.clone();
        let hb = hits_b.clone();
        reg.subscribe(
            req("r-1"),
            Box::new(move || {
                ha.fetch_add(1, Ordering::SeqCst);
            }),
        );
        reg.subscribe(
            req("r-2"),
            Box::new(move || {
                hb.fetch_add(1, Ordering::SeqCst);
            }),
        );
        reg.notify(&req("r-1"));
        assert_eq!(hits_a.load(Ordering::SeqCst), 1);
        assert_eq!(hits_b.load(Ordering::SeqCst), 0);
        assert_eq!(reg.subscriber_count(&req("r-2")), 1);
    }

    // ── clear ────────────────────────────────────────────────

    #[test]
    fn clear_drops_subscribers_without_firing_them() {
        let reg = WakeRegistry::new();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        reg.subscribe(
            req("r-1"),
            Box::new(move || {
                h.fetch_add(1, Ordering::SeqCst);
            }),
        );
        assert_eq!(reg.clear(&req("r-1")), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert_eq!(reg.subscriber_count(&req("r-1")), 0);
    }

    // ── convenience shapes ───────────────────────────────────

    #[test]
    fn subscribe_flag_flips_on_notify() {
        let reg = WakeRegistry::new();
        let flag = reg.subscribe_flag(req("r-1"));
        assert!(!flag.load(Ordering::SeqCst));
        reg.notify(&req("r-1"));
        assert!(flag.load(Ordering::SeqCst));
    }

    #[test]
    fn subscribe_sync_channel_receives_exactly_once_on_notify() {
        let reg = WakeRegistry::new();
        let rx = reg.subscribe_sync_channel(req("r-1"));
        reg.notify(&req("r-1"));
        let got = rx.recv_timeout(Duration::from_millis(50));
        assert!(got.is_ok(), "receiver must yield on notify: {got:?}");
        // The wake handler is one-shot; a second notify yields
        // nothing on the same receiver (channel is closed after
        // the sender is dropped).
        assert_eq!(reg.notify(&req("r-1")), 0);
        assert!(rx.recv_timeout(Duration::from_millis(20)).is_err());
    }

    #[test]
    fn subscribe_sync_channel_receiver_dropped_before_notify_is_silent() {
        // A caller that abandons its receiver MUST NOT crash the
        // registry when the manager fires the wake later.
        let reg = WakeRegistry::new();
        {
            let _rx = reg.subscribe_sync_channel(req("r-1"));
            // _rx dropped here at scope end
        }
        assert_eq!(reg.notify(&req("r-1")), 1);
    }

    // ── panic isolation ──────────────────────────────────────

    // ── forward hook ─────────────────────────────────────────

    #[test]
    fn forward_hook_fires_on_every_notify_regardless_of_subscribers() {
        let reg = WakeRegistry::new();
        let hits = Arc::new(AtomicUsize::new(0));
        let hc = hits.clone();
        reg.set_forward_hook(Arc::new(move |_id: &RequestId| {
            hc.fetch_add(1, Ordering::SeqCst);
        }));
        // Two notifies, no per-request subscribers → the hook
        // still fires twice.
        reg.notify(&req("r-1"));
        reg.notify(&req("r-2"));
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn forward_hook_and_per_request_subscribers_both_fire() {
        let reg = WakeRegistry::new();
        let hook_hits = Arc::new(AtomicUsize::new(0));
        let sub_hits = Arc::new(AtomicUsize::new(0));
        let hh = hook_hits.clone();
        reg.set_forward_hook(Arc::new(move |_id: &RequestId| {
            hh.fetch_add(1, Ordering::SeqCst);
        }));
        let sh = sub_hits.clone();
        reg.subscribe(
            req("r-1"),
            Box::new(move || {
                sh.fetch_add(1, Ordering::SeqCst);
            }),
        );
        reg.notify(&req("r-1"));
        assert_eq!(hook_hits.load(Ordering::SeqCst), 1);
        assert_eq!(sub_hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn panicking_forward_hook_does_not_break_the_registry() {
        let reg = WakeRegistry::new();
        reg.set_forward_hook(Arc::new(|_id: &RequestId| {
            panic!("intentional forward-hook panic — should be caught");
        }));
        // A per-request subscriber must still fire.
        let hits = Arc::new(AtomicUsize::new(0));
        let hc = hits.clone();
        reg.subscribe(
            req("r-1"),
            Box::new(move || {
                hc.fetch_add(1, Ordering::SeqCst);
            }),
        );
        assert_eq!(reg.notify(&req("r-1")), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        // A subsequent notify still works.
        reg.notify(&req("r-2"));
    }

    #[test]
    fn setting_forward_hook_replaces_the_previous_one() {
        let reg = WakeRegistry::new();
        let first_hits = Arc::new(AtomicUsize::new(0));
        let second_hits = Arc::new(AtomicUsize::new(0));
        let fh = first_hits.clone();
        reg.set_forward_hook(Arc::new(move |_id: &RequestId| {
            fh.fetch_add(1, Ordering::SeqCst);
        }));
        let sh = second_hits.clone();
        reg.set_forward_hook(Arc::new(move |_id: &RequestId| {
            sh.fetch_add(1, Ordering::SeqCst);
        }));
        reg.notify(&req("r-1"));
        assert_eq!(first_hits.load(Ordering::SeqCst), 0);
        assert_eq!(second_hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn panicking_handler_does_not_prevent_sibling_handlers_from_firing() {
        // §63 promise: one broken subscriber MUST NOT block the
        // manager notifying every other subscriber.
        let reg = WakeRegistry::new();
        let hits = Arc::new(AtomicUsize::new(0));
        // Panicking handler first.
        reg.subscribe(
            req("r-1"),
            Box::new(|| {
                panic!("intentional test panic — should be caught");
            }),
        );
        // Well-behaved handler second.
        let h = hits.clone();
        reg.subscribe(
            req("r-1"),
            Box::new(move || {
                h.fetch_add(1, Ordering::SeqCst);
            }),
        );
        assert_eq!(reg.notify(&req("r-1")), 2);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "sibling handler MUST have fired despite the earlier panic"
        );
    }
}
