//! FC-0029 §22-§23 wake registry.
//!
//! Sits on top of an [`AuthorizationRequestManager`] and provides an
//! async `wait_for_terminal(request_id)` primitive: a Future that
//! resolves when the request enters a terminal state
//! (`Allowed` / `Denied` / `Expired` / `Cancelled`).
//!
//! # Why here, not in `fc-authz-manager`
//!
//! `fc-authz-manager` is deliberately sync + runtime-agnostic
//! (§61) — no wasmtime, no tokio, no futures. The wake registry
//! adds async semantics WITHOUT dragging those constraints into
//! the manager. When wasmtime's stable `bindgen!` accepts the
//! WASI-0.3 async-WIT syntax (see this crate's Cargo.toml note),
//! the wasmtime host-trait impls plug on top of the same registry
//! primitives.
//!
//! # The three primitives
//!
//! * [`WakeRegistry`] — the shared bookkeeping (`request_id →
//!   Vec<Waker>`). Cloneable via `Arc` — every waiter and every
//!   notifier shares one handle.
//! * [`WakingManager`] — a thin wrapper around
//!   [`AuthorizationRequestManager`] that fires the registry on
//!   every state-changing call (`authorize`, `submit_fact`).
//! * [`WakingManager::wait_for_terminal`] — the async entry point
//!   guests get through the WIT `requests.wait` binding.
//!
//! # Ownership
//!
//! `WakingManager` owns its `AuthorizationRequestManager` (via
//! `Arc`) and its `WakeRegistry` (also via `Arc`). Multiple
//! `WakingManager` handles may share a single underlying manager +
//! registry pair — clone the wrapper cheaply.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use fc_authz_manager::{AuthorizationRequestManager, AuthorizeInput};
use fc_authz_request::{
    AuthorizationOutcome, RequestId, RequestSnapshot, RequestState, RequirementId,
    SatisfiedValue,
};
use thiserror::Error;

// Re-export the Continuity-backed store from the sibling crate when
// the feature is enabled, so downstream callers can name the type
// through `fc_authz_wasi::ContinuityAuthorizationStore` without
// adding a direct dep on `fc-authz-store-continuity`. The two module
// paths point at the same type — the re-export is just a convenience
// for the factory constructor below.
#[cfg(feature = "continuity-store")]
pub use fc_authz_store_continuity::ContinuityAuthorizationStore;

/// Shared wake-registry state. See module doc.
#[derive(Default)]
pub struct WakeRegistry {
    inner: Mutex<HashMap<RequestId, Vec<Waker>>>,
}

impl WakeRegistry {
    /// Construct an empty registry.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Register a waker to be woken the next time [`Self::notify`]
    /// is called with the same `id`. Deduplicates by
    /// [`Waker::will_wake`] so a re-poll that returns the same
    /// waker does not accumulate duplicates.
    pub fn register(&self, id: &RequestId, waker: &Waker) {
        let mut guard = self.inner.lock().expect("wake registry poisoned");
        let entry = guard.entry(id.clone()).or_default();
        if !entry.iter().any(|w| w.will_wake(waker)) {
            entry.push(waker.clone());
        }
    }

    /// Wake every waiter currently registered against `id`. Removes
    /// them from the registry in one shot — a re-poll after wake
    /// re-registers if needed.
    ///
    /// Wake failures are silent (a spurious wake is legal per the
    /// `Future` contract).
    pub fn notify(&self, id: &RequestId) {
        let wakers = {
            let mut guard = self.inner.lock().expect("wake registry poisoned");
            guard.remove(id).unwrap_or_default()
        };
        for w in wakers {
            w.wake();
        }
    }

    /// Introspection helper: current pending-waker count for `id`.
    /// Tests use this to assert wake-cleanup behaviour without
    /// polling the futures themselves.
    pub fn pending(&self, id: &RequestId) -> usize {
        let guard = self.inner.lock().expect("wake registry poisoned");
        guard.get(id).map(|v| v.len()).unwrap_or(0)
    }
}

/// [`AuthorizationRequestManager`] wrapper that fires wake-registry
/// notifications on every state-changing call.
///
/// Cheap to clone — both the manager and the registry are held via
/// `Arc`.
#[derive(Clone)]
pub struct WakingManager {
    manager: Arc<AuthorizationRequestManager>,
    registry: Arc<WakeRegistry>,
}

impl WakingManager {
    /// Construct a `WakingManager` around a shared manager +
    /// registry.
    pub fn new(manager: Arc<AuthorizationRequestManager>, registry: Arc<WakeRegistry>) -> Self {
        Self { manager, registry }
    }

    /// Factory: build a `WakingManager` backed by a
    /// [`ContinuityAuthorizationStore`], for callers that want the
    /// FC-0029 §75 restart-and-recover story wired end-to-end.
    ///
    /// Only compiled when the `continuity-store` feature is on — the
    /// default no-feature build stays free of the sibling
    /// wasm-continuity workspace's crate graph. The caller owns the
    /// `Arc<ContinuityAuthorizationStore>` so they can drive
    /// `to_bytes` / `from_bytes` (which the `AuthorizationStore`
    /// trait does not expose — snapshot/restore is a
    /// Continuity-specific affordance) independently of the manager.
    ///
    /// Callers rehydrating from
    /// [`ContinuityAuthorizationStore::from_bytes`] should wrap the
    /// restored value in an `Arc` and pass it here the same way —
    /// the factory does not care whether the store is fresh or
    /// restored.
    #[cfg(feature = "continuity-store")]
    pub fn with_continuity_store(
        store: Arc<ContinuityAuthorizationStore>,
        resolvers: fc_resolver::ResolverRegistry,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        // `Arc<ContinuityAuthorizationStore>` coerces to
        // `Arc<dyn AuthorizationStore>` at the argument site because
        // `ContinuityAuthorizationStore` implements
        // `fc_authz_store::AuthorizationStore` unconditionally — the
        // stub build panics on construction, so the trait impl is
        // never reached without the feature.
        let manager = Arc::new(AuthorizationRequestManager::new(
            store as Arc<dyn fc_authz_store::AuthorizationStore>,
            resolvers,
            now,
        ));
        let registry = WakeRegistry::new();
        Self::new(manager, registry)
    }

    /// Underlying manager handle. Callers that need direct access
    /// (e.g. `get(id)` polling — see [`Self::poll_snapshot`]) reach
    /// through here.
    pub fn manager(&self) -> &Arc<AuthorizationRequestManager> {
        &self.manager
    }

    /// Underlying wake registry handle. Callers that want to notify
    /// the registry from an out-of-band path (e.g. a resolver that
    /// completes via a channel) reach through here.
    pub fn registry(&self) -> &Arc<WakeRegistry> {
        &self.registry
    }

    /// Snapshot poll — delegates to the store, no waking.
    pub fn poll_snapshot(&self, id: &RequestId) -> Result<RequestSnapshot, WaitError> {
        self.manager
            .get(id)
            .map_err(|e| WaitError::Manager(e.to_string()))
    }

    /// `authorize` wrapper that fires the wake registry on
    /// completion so any listener waiting on the newly-created
    /// request id sees the initial outcome.
    ///
    /// (Semantically the outcome is fresh at authorize-time and no
    /// waiter should be listening yet, but firing keeps the
    /// contract "every state transition wakes" symmetric.)
    pub fn authorize(
        &self,
        input: AuthorizeInput,
    ) -> Result<(RequestId, AuthorizationOutcome), WaitError> {
        let (id, outcome) = self
            .manager
            .authorize(input)
            .map_err(|e| WaitError::Manager(e.to_string()))?;
        self.registry.notify(&id);
        Ok((id, outcome))
    }

    /// `submit_fact` wrapper that fires the wake registry after the
    /// underlying manager mutates state — this is the primary way a
    /// pending [`WaitForTerminal`] future wakes up.
    pub fn submit_fact(
        &self,
        request_id: &RequestId,
        requirement_id: &RequirementId,
        value: SatisfiedValue,
        resolver_kind: &str,
    ) -> Result<AuthorizationOutcome, WaitError> {
        let outcome = self
            .manager
            .submit_fact(request_id, requirement_id, value, resolver_kind)
            .map_err(|e| WaitError::Manager(e.to_string()))?;
        self.registry.notify(request_id);
        Ok(outcome)
    }

    /// Async future that resolves when `request_id` transitions to
    /// a terminal state. Cancellation-safe — dropping the future
    /// before completion is a no-op (any registered waker is left
    /// stale and gets cleared on the next `notify`).
    pub fn wait_for_terminal(&self, request_id: RequestId) -> WaitForTerminal {
        WaitForTerminal {
            manager: self.manager.clone(),
            registry: self.registry.clone(),
            request_id,
        }
    }
}

/// Future returned by [`WakingManager::wait_for_terminal`]. On each
/// poll it checks the store; if the request is terminal the future
/// resolves with the outcome, otherwise it registers a waker and
/// returns `Pending`.
pub struct WaitForTerminal {
    manager: Arc<AuthorizationRequestManager>,
    registry: Arc<WakeRegistry>,
    request_id: RequestId,
}

impl Future for WaitForTerminal {
    type Output = Result<AuthorizationOutcome, WaitError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let snapshot = match self.manager.get(&self.request_id) {
            Ok(s) => s,
            Err(e) => return Poll::Ready(Err(WaitError::Manager(e.to_string()))),
        };
        if is_terminal(&snapshot.state) {
            // Terminal: return whichever outcome the store recorded.
            // MVP callers rely on `outcome` being Some when state is
            // terminal — the manager guarantees this via §46 (the
            // store enforces "outcome-matches-state" invariants).
            match snapshot.outcome {
                Some(o) => Poll::Ready(Ok(o)),
                None => Poll::Ready(Err(WaitError::TerminalWithoutOutcome(
                    self.request_id.clone(),
                ))),
            }
        } else {
            self.registry.register(&self.request_id, cx.waker());
            Poll::Pending
        }
    }
}

/// Terminal states per FC-0029 §17. Kept here (rather than on
/// `RequestState` itself) so `fc-authz-request` stays free of
/// wake-registry-flavoured helpers.
fn is_terminal(state: &RequestState) -> bool {
    matches!(
        state,
        RequestState::Allowed
            | RequestState::Denied
            | RequestState::Expired
            | RequestState::Cancelled
    )
}

/// Errors surfaced by [`WakingManager`] and [`WaitForTerminal`].
///
/// The manager's own error type carries structured variants; here we
/// widen to a `String` message so the wake registry does not have to
/// track every internal manager error kind (which would recreate the
/// coupling this crate exists to avoid).
#[derive(Debug, Error, Clone)]
pub enum WaitError {
    /// Any error surfaced by the underlying manager or store. The
    /// message is opaque; callers who need structure should reach
    /// through [`WakingManager::manager`] and use the manager's
    /// typed error.
    #[error("authorization manager error: {0}")]
    Manager(String),
    /// The store reports a terminal state but no outcome — a
    /// store-implementation bug per §46. Distinct so tests can
    /// assert on it without pattern-matching on a message.
    #[error("request {0} is terminal but has no outcome (store invariant violated)")]
    TerminalWithoutOutcome(RequestId),
}
