//! `UiRuntime` — the top-level API of `wasmos-ui-runtime`.
//!
//! Owns the wasmtime engine, compiled-component cache, linker, and
//! session table. `MountedSession` is the caller-facing handle the
//! `mount` method returns; dropping it releases the session's inbound
//! channel, which triggers the sweeper's detach-timeout logic.

use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use tokio::sync::{mpsc, oneshot, watch, Mutex};
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine};

use crate::audit::{NullSink, SharedSink};
use crate::bindings::exports::wasmos::ui::reactive_view::{
    CommandResult, MountRequest, PatchSet, UiCommand, Version, ViewError, ViewMetadata,
    ViewSnapshot,
};
use crate::capability::{AllowAll, SharedChecker};
use crate::error::{BuildError, RuntimeError, ShutdownError};
use crate::resolver::SharedResolver;
use crate::session::{spawn_session, CancelOutcome, CommandRequest, MountAck};
use crate::HostState;

/// Top-level runtime handle. Cloneable — internally an `Arc`.
#[derive(Clone)]
pub struct UiRuntime {
    inner: Arc<UiRuntimeInner>,
}

struct UiRuntimeInner {
    engine: Arc<Engine>,
    linker: Arc<Linker<HostState>>,
    /// Compiled-component cache keyed by canonical ident.
    ///
    /// Uses `moka::future::Cache` so the async resolve/compile path can
    /// coalesce concurrent misses; TTL disabled (indefinite).
    components: moka::future::Cache<String, Arc<Component>>,
    resolver: SharedResolver,
    capability: SharedChecker,
    audit: SharedSink,
    /// Live sessions keyed by view-id. Wrapped in `Arc` so the sweeper
    /// task can hold a clone that keeps the map alive across the
    /// runtime's own lifecycle.
    sessions: Arc<DashMap<String, SessionRecord>>,
    _sweeper: tokio::task::JoinHandle<()>,
}

struct SessionRecord {
    cmd_tx: mpsc::Sender<CommandRequest>,
    _grant: crate::capability::CapabilityGrant,
    /// Set when the outer `MountedSession` is dropped or when the caller
    /// invokes `detach`. Used by the sweeper to schedule reclamation.
    detached_at: parking_lot_style::AtomicOptionInstant,
    /// Handle to the session's actor task. Held so shutdown can await
    /// it; otherwise dropped as usual.
    _task: tokio::task::JoinHandle<()>,
}

// A tiny shim so we don't need to pull `parking_lot` for one atomic.
// Uses a `Mutex<Option<Instant>>` under the hood — sweep runs on a
// coarse tick so this is not a hot path.
mod parking_lot_style {
    use std::sync::Mutex;
    use std::time::Instant;
    pub struct AtomicOptionInstant(Mutex<Option<Instant>>);
    impl AtomicOptionInstant {
        pub fn new() -> Self {
            Self(Mutex::new(None))
        }
        pub fn store(&self, v: Option<Instant>) {
            *self.0.lock().unwrap() = v;
        }
        pub fn load(&self) -> Option<Instant> {
            *self.0.lock().unwrap()
        }
    }
}

impl UiRuntime {
    /// Start a builder.
    pub fn builder() -> UiRuntimeBuilder {
        UiRuntimeBuilder::default()
    }

    /// Mount a view.
    pub async fn mount(&self, req: MountRequest) -> Result<MountedSession, RuntimeError> {
        // Capability check first — cheapest gate.
        let grant = self
            .inner
            .capability
            .check_mount(&req)
            .map_err(|denial| {
                RuntimeError::View(ViewError::AuthorityDenied(denial.0))
            })?;

        // Resolve + compile.
        let ident = req.component.clone();
        let component = self.load_component(&ident).await?;

        // Spawn the session actor and wait for its mount ack.
        let (mount_tx, mount_rx) = oneshot::channel();
        let task = spawn_session(
            self.inner.engine.clone(),
            self.inner.linker.clone(),
            component,
            req,
            grant.clone(),
            self.inner.audit.clone(),
            mount_tx,
        );

        let ack: MountAck = mount_rx
            .await
            .map_err(|_| RuntimeError::internal("session actor dropped before mount ack"))??;

        let view_id = ack.view_id.clone();
        let record = SessionRecord {
            cmd_tx: ack.cmd_tx.clone(),
            _grant: ack.grant.clone(),
            detached_at: parking_lot_style::AtomicOptionInstant::new(),
            _task: task,
        };
        self.inner.sessions.insert(view_id.clone(), record);

        Ok(MountedSession {
            view_id,
            metadata: ack.metadata,
            initial_snapshot: ack.initial_snapshot,
            cmd_tx: ack.cmd_tx,
            patch_rx: Arc::new(Mutex::new(Some(ack.patch_rx))),
            fault_rx: ack.fault_rx,
            runtime: self.clone(),
        })
    }

    /// Shut down the runtime. Iterates every live session, requests
    /// detach, awaits acks with a short grace period. Consumers should
    /// call this before dropping the runtime; forgetting to just orphans
    /// the sessions until process exit.
    pub async fn shutdown(&self) -> Result<(), ShutdownError> {
        let view_ids: Vec<String> = self
            .inner
            .sessions
            .iter()
            .map(|e| e.key().clone())
            .collect();
        for view_id in view_ids {
            if let Some((_, rec)) = self.inner.sessions.remove(&view_id) {
                let (reply_tx, reply_rx) = oneshot::channel();
                let _ = rec.cmd_tx.send(CommandRequest::Detach {
                    reply: Some(reply_tx),
                }).await;
                let _ = tokio::time::timeout(Duration::from_secs(2), reply_rx).await;
            }
        }
        Ok(())
    }

    async fn load_component(&self, ident: &str) -> Result<Arc<Component>, RuntimeError> {
        let ident_key = ident.to_string();
        let resolver = self.inner.resolver.clone();
        let engine = self.inner.engine.clone();
        self.inner
            .components
            .try_get_with(ident_key.clone(), async move {
                let bytes = resolver.resolve(&ident_key).await.map_err(|e| {
                    RuntimeError::View(ViewError::ComponentNotFound(e.0))
                })?;
                let component = Component::new(&engine, bytes.as_ref()).map_err(|e| {
                    RuntimeError::internal(format!("Component::new: {e:#}"))
                })?;
                Ok::<_, RuntimeError>(Arc::new(component))
            })
            .await
            .map_err(|arc_err: Arc<RuntimeError>| match Arc::try_unwrap(arc_err) {
                Ok(e) => e,
                Err(shared) => RuntimeError::internal(format!("{shared}")),
            })
    }

    fn mark_detached(&self, view_id: &str) {
        if let Some(rec) = self.inner.sessions.get(view_id) {
            rec.detached_at.store(Some(Instant::now()));
        }
    }

    fn remove_session(&self, view_id: &str) {
        self.inner.sessions.remove(view_id);
    }
}

/// Builder for [`UiRuntime`].
#[derive(Default)]
pub struct UiRuntimeBuilder {
    resolver: Option<SharedResolver>,
    capability: Option<SharedChecker>,
    audit: Option<SharedSink>,
    retain_after_detach: Option<Duration>,
}

impl UiRuntimeBuilder {
    #[must_use]
    pub fn with_component_resolver(mut self, r: SharedResolver) -> Self {
        self.resolver = Some(r);
        self
    }
    #[must_use]
    pub fn with_capability_checker(mut self, c: SharedChecker) -> Self {
        self.capability = Some(c);
        self
    }
    #[must_use]
    pub fn with_audit_sink(mut self, s: SharedSink) -> Self {
        self.audit = Some(s);
        self
    }
    #[must_use]
    pub fn with_retain_after_detach(mut self, d: Duration) -> Self {
        self.retain_after_detach = Some(d);
        self
    }

    pub fn build(self) -> Result<UiRuntime, BuildError> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.wasm_component_model_async(true);

        let engine = Arc::new(
            Engine::new(&config).map_err(|e| BuildError::Engine(format!("{e:#}")))?,
        );
        // The `browser-ui` world declares no imports, so no linker
        // registration is needed — bindgen doesn't generate an
        // `add_to_linker` for BrowserUi. If Phase 3 introduces host-
        // provided imports, add the corresponding
        // `bindings::wasmos::<iface>::add_to_linker(...)` call here.
        let linker: Linker<HostState> = Linker::new(&engine);

        let resolver = self.resolver.unwrap_or_else(|| {
            Arc::new(crate::resolver::FilesystemResolver::new())
        });
        let capability = self
            .capability
            .unwrap_or_else(|| Arc::new(AllowAll) as SharedChecker);
        let audit = self.audit.unwrap_or_else(|| Arc::new(NullSink) as SharedSink);
        let retain_after_detach = self.retain_after_detach.unwrap_or(Duration::from_secs(30));

        let components: moka::future::Cache<String, Arc<Component>> =
            moka::future::Cache::builder().build();
        let sessions: Arc<DashMap<String, SessionRecord>> = Arc::new(DashMap::new());

        // Set up the sweeper. It holds a weak-ish reference (via a
        // cloned Arc) to the sessions map and audit sink; when
        // `UiRuntime` is dropped, sessions goes to zero refs (from the
        // outer Arc's perspective) — but the sweeper task hangs onto
        // its clone, keeping the map alive until the task exits. That
        // exit happens via `shutdown()` cancelling nothing (there's no
        // cancel channel yet — TODO(phase1-followup)). For Phase 1 the
        // sweeper leaks its task on runtime drop, which is fine for a
        // demo and tests but should be cleaned up before Phase 3.
        let sweeper_sessions = sessions.clone();
        let sweeper_audit = audit.clone();
        let sweeper = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(10));
            loop {
                ticker.tick().await;
                let now = Instant::now();
                let to_remove: Vec<String> = sweeper_sessions
                    .iter()
                    .filter_map(|entry| {
                        let detached_at = entry.value().detached_at.load()?;
                        if now.saturating_duration_since(detached_at) > retain_after_detach {
                            Some(entry.key().clone())
                        } else {
                            None
                        }
                    })
                    .collect();
                for view_id in to_remove {
                    if let Some((_, rec)) = sweeper_sessions.remove(&view_id) {
                        let (reply_tx, _reply_rx) = oneshot::channel();
                        let _ = rec.cmd_tx.send(CommandRequest::Detach {
                            reply: Some(reply_tx),
                        }).await;
                        sweeper_audit.record(crate::audit::AuditEvent::ViewDetached {
                            view_id,
                            reason: crate::audit::DetachReason::SweeperTimeout,
                        });
                    }
                }
            }
        });

        Ok(UiRuntime {
            inner: Arc::new(UiRuntimeInner {
                engine,
                linker: Arc::new(linker),
                components,
                resolver,
                capability,
                audit,
                sessions,
                _sweeper: sweeper,
            }),
        })
    }
}

// ---------------------------------------------------------------------
// MountedSession — caller-facing handle for one live view.
// ---------------------------------------------------------------------

/// A live view session. Dropping this handle marks the session for
/// retention-timeout cleanup per O5's `detach` policy.
pub struct MountedSession {
    view_id: String,
    metadata: ViewMetadata,
    initial_snapshot: ViewSnapshot,
    cmd_tx: mpsc::Sender<CommandRequest>,
    /// Wrapped so `subscribe_patches` can `take()` it (one consumer).
    patch_rx: Arc<Mutex<Option<mpsc::UnboundedReceiver<PatchSet>>>>,
    /// Watches the session's fault state. `None` until a fault is
    /// published; then `Some(view_error)`. Exposed via `fault()`.
    fault_rx: watch::Receiver<Option<ViewError>>,
    runtime: UiRuntime,
}

impl MountedSession {
    #[must_use]
    pub fn view_id(&self) -> &str {
        &self.view_id
    }

    #[must_use]
    pub fn metadata(&self) -> ViewMetadata {
        self.metadata.clone()
    }

    /// The snapshot returned at mount time. Available without any
    /// round-trip; use `snapshot()` for the current version if the
    /// caller needs a fresh one.
    #[must_use]
    pub fn initial_snapshot(&self) -> &ViewSnapshot {
        &self.initial_snapshot
    }

    pub async fn command(&self, cmd: UiCommand) -> Result<CommandResult, RuntimeError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(CommandRequest::Command {
                cmd,
                reply: reply_tx,
            })
            .await
            .map_err(|_| RuntimeError::SessionGone)?;
        reply_rx.await.map_err(|_| RuntimeError::SessionGone)?
    }

    pub async fn snapshot(&self) -> Result<ViewSnapshot, RuntimeError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(CommandRequest::Snapshot { reply: reply_tx })
            .await
            .map_err(|_| RuntimeError::SessionGone)?;
        reply_rx.await.map_err(|_| RuntimeError::SessionGone)?
    }

    pub async fn resynchronize(&self, since: Version) -> Result<ViewSnapshot, RuntimeError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(CommandRequest::Resynchronize {
                since,
                reply: reply_tx,
            })
            .await
            .map_err(|_| RuntimeError::SessionGone)?;
        reply_rx.await.map_err(|_| RuntimeError::SessionGone)?
    }

    /// Explicit detach. Session actor tears down immediately; the
    /// sweeper's retain-timeout no longer applies.
    pub async fn detach(&self) {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(CommandRequest::Detach {
                reply: Some(reply_tx),
            })
            .await
            .is_ok()
        {
            let _ = reply_rx.await;
        }
        self.runtime.remove_session(&self.view_id);
    }

    /// Take the patch receiver. Only one consumer per session; a second
    /// call returns `None`.
    pub fn subscribe_patches(&self) -> Option<mpsc::UnboundedReceiver<PatchSet>> {
        // Block just long enough to take the Option — the mutex is
        // touched from Drop and from this method only, no contention.
        let mut guard = self
            .patch_rx
            .try_lock()
            .expect("subscribe_patches: patch_rx mutex should not be contended");
        guard.take()
    }

    /// Await the session's fault.
    ///
    /// Resolves to `Some(view_error)` the first time the runtime
    /// terminates the patch stream because of an unrecoverable
    /// condition — a version gap the guest can't fill, a guest trap,
    /// a codec error decoding a `PatchSet`. Resolves to `None` if the
    /// session ends cleanly (explicit detach, sweeper reclaim,
    /// shutdown) without ever faulting.
    ///
    /// The invariant we uphold on the session-actor side is: whenever
    /// a fault occurs, `fault()` resolves to `Some` BEFORE the
    /// `subscribe_patches()` receiver observes end-of-stream — so a
    /// caller that races `patch_rx.recv()` against `fault()` will
    /// always see the fault first, not a bare stream close.
    pub async fn fault(&self) -> Option<ViewError> {
        let mut rx = self.fault_rx.clone();
        // Check the current value before awaiting — the fault may
        // already have been published (e.g. actor exited before the
        // caller got here).
        {
            let current = rx.borrow().clone();
            if current.is_some() {
                return current;
            }
        }
        // `changed()` yields `Err` if all senders are dropped; that
        // means the actor exited without publishing a fault, i.e.
        // "clean close". Fall through to a final `borrow().clone()`
        // in case a value was published in-between the initial check
        // and the sender being dropped.
        let _ = rx.changed().await;
        let out = rx.borrow().clone();
        out
    }

    /// Best-effort cancel of an in-flight `command()` call by its
    /// `idempotency-key`.
    ///
    /// The actor performs two steps: (1) it resolves any pending
    /// `command()` future keyed by `idempotency_key` with a synthetic
    /// `CommandResult::Rejected { code: "cancelled" }`; (2) it calls
    /// the guest's WIT-declared `cancel-command(idempotency-key)` so
    /// a cooperating guest can unwind spawn_local work. Returns:
    ///   - `Ok(true)`  — the actor matched an in-flight command AND
    ///                   the guest reported it observed the flag.
    ///   - `Ok(false)` — either no in-flight command matched (already
    ///                   completed / never dispatched), or the guest
    ///                   didn't observe the cancel (returned false or
    ///                   errored). The distinction is captured in the
    ///                   `CommandCancelled` audit event.
    ///
    /// The runtime does NOT abort the guest — the component keeps
    /// executing the command body if it doesn't check the cancel
    /// flag — but its return value is discarded. This matches the
    /// semantics of `fetch()`'s AbortController in browsers.
    pub async fn cancel(&self, idempotency_key: impl Into<String>) -> Result<bool, RuntimeError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(CommandRequest::Cancel {
                idempotency_key: idempotency_key.into(),
                reply: reply_tx,
            })
            .await
            .map_err(|_| RuntimeError::SessionGone)?;
        let outcome = reply_rx.await.map_err(|_| RuntimeError::SessionGone)??;
        Ok(matches!(outcome, CancelOutcome::Cancelled { guest_observed: true }))
    }
}

impl Drop for MountedSession {
    fn drop(&mut self) {
        // Best-effort: mark the session as detached so the sweeper
        // reclaims it after the retention window.
        self.runtime.mark_detached(&self.view_id);
    }
}
