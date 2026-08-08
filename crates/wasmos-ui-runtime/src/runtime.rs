//! `UiRuntime` — the top-level API of `wasmos-ui-runtime`.
//!
//! Owns the session table and sweeper. Engine, linker, resolver, and
//! compiled-component cache come from
//! [`wasmos_ui_runtime_core`] per D-008 §3, so a co-hosted SSR render
//! actor shares the same substrate. `MountedSession` is the caller-
//! facing handle the `mount` method returns; dropping it releases the
//! session's inbound channel, which triggers the sweeper's
//! detach-timeout logic.

use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use tokio::sync::{mpsc, oneshot, watch, Mutex, Notify};
use wasmtime::component::Linker;
use wasmtime::Engine;

use crate::audit::{NullSink, SharedSink};
use crate::session::{spawn_session, CancelOutcome, CommandRequest, MountAck};
use wasmos_ui_runtime_core::bindings::exports::wasmos::ui::reactive_view::{
    CommandResult, MountRequest, PatchSet, UiCommand, Version, ViewError, ViewMetadata,
    ViewSnapshot,
};
use wasmos_ui_runtime_core::{
    AllowAll, CapabilityGrant, ComponentCache, ComponentImplementation, DenialReason,
    EngineBuilder, FilesystemResolver, HostState, LinkerBuilder, NodeId, RevocationChannel,
    RevocationReason, RevocationSignal, RevocationTransport, RuntimeError, SessionId,
    SharedChecker, SharedResolver, ShutdownError,
};

/// Top-level runtime handle. Cloneable — internally an `Arc`.
#[derive(Clone)]
pub struct UiRuntime {
    inner: Arc<UiRuntimeInner>,
}

struct UiRuntimeInner {
    engine: Arc<Engine>,
    linker: Arc<Linker<HostState>>,
    /// Compiled-component cache. Sharable with a co-hosted SSR render
    /// actor per D-008 §3.
    components: ComponentCache,
    resolver: SharedResolver,
    capability: SharedChecker,
    audit: SharedSink,
    /// Runtime-wide revocation broadcast. Every mounted session
    /// actor gets a `RevocationSubscriber` clone at spawn time and
    /// races it in the same `select!` as its inbound commands.
    /// See D-013 §Follows-from and
    /// [`wasmos_ui_runtime_core::RevocationChannel`].
    revocation: RevocationChannel,
    /// Optional cross-node revocation transport. When wired in, every
    /// LOCAL revocation is fire-and-forget-published to the transport
    /// after it lands on the local bus, and inbound peer revocations
    /// are relayed onto the local bus with `origin` set to the peer's
    /// [`NodeId`] — so a session actor tears down uniformly regardless
    /// of whether the revocation came from a local call or a peer.
    /// See [`wasmos_ui_runtime_core::transport::RevocationTransport`]
    /// and the D-013 §Follows-from cross-node scaffolding notes.
    transport: Option<Arc<dyn RevocationTransport>>,
    /// This runtime's own [`NodeId`] — stamped as the `origin` on
    /// LOCAL revocations that are forwarded to the transport, so a
    /// peer that also has this node's id can filter its own echoes.
    /// Defaults to a random id when no transport is wired.
    node_id: NodeId,
    /// Handle to the inbound-transport relay task. Same shutdown
    /// contract as the sweeper: signalled by `shutdown_notify` and
    /// joined by `shutdown()` with a short grace window.
    ///
    /// `None` when no transport is wired.
    transport_relay: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Live sessions keyed by view-id. Wrapped in `Arc` so the sweeper
    /// task can hold a clone that keeps the map alive across the
    /// runtime's own lifecycle.
    sessions: Arc<DashMap<String, SessionRecord>>,
    /// Signalled by `shutdown()` after sessions have been drained. The
    /// sweeper `select!`s between its ticker and `notified()` so it
    /// exits promptly instead of running forever after the runtime is
    /// torn down. `Notify::notify_one` stores a permit if the sweeper
    /// isn't currently parked in `notified()`, so the signal isn't lost
    /// even if it lands mid-iteration.
    shutdown_notify: Arc<Notify>,
    /// Handle to the sweeper task. `shutdown()` `take()`s it under a
    /// std `Mutex` (dropped before awaiting) and joins the task with a
    /// short grace period; if it doesn't exit, we abort it. The
    /// `Mutex<Option<_>>` shape is what lets `shutdown(&self)` consume
    /// the handle through the `Arc<UiRuntimeInner>`.
    sweeper: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Held alongside `sweeper` so callers (and regression tests) can
    /// observe whether the sweeper task has exited after `shutdown()`
    /// has already consumed the `JoinHandle`. Cheap: `AbortHandle` is
    /// a `Clone` reference to the task's abort/status cell.
    sweeper_abort: tokio::task::AbortHandle,
}

struct SessionRecord {
    cmd_tx: mpsc::Sender<CommandRequest>,
    _grant: CapabilityGrant,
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
        let grant =
            self.inner.capability.check_mount(&req).map_err(|denial| {
                RuntimeError::View(ViewError::AuthorityDenied(denial.to_string()))
            })?;

        // Post-check grant enforcement (see D-013). The checker
        // itself may have already refused any of these paths; doing
        // the re-check here means a checker that mints a grant with
        // an already-past `expires_at`, or a scope that doesn't cover
        // the requested projection, still yields a specific denial
        // rather than a stuck mount later. Belt-and-suspenders is
        // cheap on the mount path — it runs once per session.
        if grant.is_expired() {
            return Err(RuntimeError::View(ViewError::AuthorityDenied(
                DenialReason::Expired.to_string(),
            )));
        }
        if !grant.allows_projection(&req.projection) {
            return Err(RuntimeError::View(ViewError::AuthorityDenied(
                DenialReason::ProjectionOutOfScope {
                    projection: req.projection.clone(),
                    scope: grant
                        .projection_scope()
                        .iter()
                        .map(|s| s.to_string())
                        .collect(),
                }
                .to_string(),
            )));
        }

        // Resolve the ident to a `ComponentImplementation` and dispatch
        // on the variant per [D-019][d-019]. The Wasm arm is byte-
        // identical to the pre-D-019 path (same `Arc<Component>` handed
        // to the same session actor); the Host / Remote arms surface a
        // clear, variant-named error until a Phase-4+ dispatcher
        // teaches this runtime to route through their trait invocations
        // instead of wasmtime instantiation.
        //
        // [d-019]: ../../../docs/decisions.md#d-019
        let ident = req.component.clone();
        let component = match &*self.resolve_component(&ident).await? {
            ComponentImplementation::Wasm(component) => component.clone(),
            ComponentImplementation::Host(host) => {
                return Err(RuntimeError::internal(format!(
                    "mount: ident {ident:?} resolved to a Host implementation ({}); \
                     the session actor does not yet dispatch to HostComponent trait \
                     invocations — Phase-4+ landing",
                    host.interface_id()
                )));
            }
            ComponentImplementation::Remote(remote) => {
                return Err(RuntimeError::internal(format!(
                    "mount: ident {ident:?} resolved to a Remote implementation ({} at {}); \
                     the session actor does not yet dispatch across the transport — \
                     Phase-4+ landing",
                    remote.interface_id(),
                    remote.endpoint()
                )));
            }
        };

        // Spawn the session actor and wait for its mount ack.
        //
        // The actor gets its own subscriber to the runtime-wide
        // revocation channel per D-013 §Follows-from — one broadcast,
        // every actor filters by `SessionId`. Cloning here (rather
        // than in the actor) keeps the channel reference count
        // scoped: dropping the runtime drops the channel handle; the
        // actor's subscriber outlives the drop only if the actor is
        // still running.
        let (mount_tx, mount_rx) = oneshot::channel();
        let task = spawn_session(
            self.inner.engine.clone(),
            self.inner.linker.clone(),
            component,
            req,
            grant.clone(),
            self.inner.audit.clone(),
            self.inner.revocation.subscribe(),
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
    ///
    /// Also stops the sweeper task: after sessions drain we signal
    /// `shutdown_notify` and join the sweeper's `JoinHandle` with a
    /// short grace period. If the sweeper doesn't observe the notify
    /// within that window we abort it — the task's inner work is a
    /// coarse-tick sweep and shouldn't be blocking on anything.
    /// Without this the `tokio::spawn`'d sweeper would keep ticking
    /// after the runtime is otherwise dead (dropping a `JoinHandle`
    /// detaches, it doesn't abort).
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
                let _ = rec
                    .cmd_tx
                    .send(CommandRequest::Detach {
                        reply: Some(reply_tx),
                    })
                    .await;
                let _ = tokio::time::timeout(Duration::from_secs(2), reply_rx).await;
            }
        }

        // Signal the sweeper AND the transport relay (if any). Both
        // observe the same `shutdown_notify` and exit promptly.
        // `notify_one` stores at most one permit, but only ONE waiter
        // will consume it — so we need to send twice when a transport
        // relay is also parked. Cheap and idempotent: an unconsumed
        // permit simply lingers until the next `notified()`.
        self.inner.shutdown_notify.notify_one();
        self.inner.shutdown_notify.notify_one();
        let sweeper = self
            .inner
            .sweeper
            .lock()
            .expect("sweeper mutex poisoned")
            .take();
        if let Some(handle) = sweeper {
            let abort_handle = handle.abort_handle();
            if tokio::time::timeout(Duration::from_millis(100), handle)
                .await
                .is_err()
            {
                abort_handle.abort();
                tracing::warn!(
                    "sweeper task did not exit within 100ms of shutdown signal; aborted"
                );
            }
        }
        // Same shape as the sweeper join: take the handle under the
        // std Mutex (guard dropped before we await), then bounded-
        // timeout the join. A transport that ignores the notify gets
        // aborted at the 100ms grace window.
        let relay = self
            .inner
            .transport_relay
            .lock()
            .expect("transport_relay mutex poisoned")
            .take();
        if let Some(handle) = relay {
            let abort_handle = handle.abort_handle();
            if tokio::time::timeout(Duration::from_millis(100), handle)
                .await
                .is_err()
            {
                abort_handle.abort();
                tracing::warn!(
                    "revocation transport relay did not exit within 100ms of shutdown signal; aborted"
                );
            }
        }
        Ok(())
    }

    async fn resolve_component(
        &self,
        ident: &str,
    ) -> Result<Arc<ComponentImplementation>, RuntimeError> {
        self.inner
            .components
            .resolve(&self.inner.engine, &self.inner.resolver, ident)
            .await
    }

    /// Expose the shared component cache so callers can pre-register
    /// [`wasmos_ui_runtime_core::HostComponent`] /
    /// [`wasmos_ui_runtime_core::RemoteComponent`] implementations
    /// against ident strings the mount path will resolve.
    ///
    /// The current session actor only knows how to instantiate the
    /// `Wasm` variant; the `Host` and `Remote` arms surface a clear
    /// `RuntimeError` naming the trait's identifier, so a caller
    /// registering a non-Wasm variant today gets a legible error at
    /// mount time. The seam exists so a Phase-4+ dispatcher can wire
    /// through without reshaping the public API.
    #[must_use]
    pub fn component_cache(&self) -> ComponentCache {
        self.inner.components.clone()
    }

    /// Whether the sweeper task has exited. Exposed for regression
    /// tests that assert `shutdown()` reliably stops the sweeper —
    /// callers should treat this as an implementation detail.
    #[doc(hidden)]
    #[must_use]
    pub fn sweeper_is_finished(&self) -> bool {
        self.inner.sweeper_abort.is_finished()
    }

    fn mark_detached(&self, view_id: &str) {
        if let Some(rec) = self.inner.sessions.get(view_id) {
            rec.detached_at.store(Some(Instant::now()));
        }
    }

    fn remove_session(&self, view_id: &str) {
        self.inner.sessions.remove(view_id);
    }

    /// Clone of the runtime's revocation channel. Publishers (a
    /// `CapabilityChecker` that saw a token expire, an operator
    /// handler, an auth-side principal-invalidation callback) hold a
    /// clone and call [`RevocationChannel::revoke`] to signal one
    /// specific session actor to tear down.
    ///
    /// Every mounted session actor already subscribes to this
    /// channel at spawn time — the caller doesn't need to wire the
    /// subscriber side. See D-013 §Follows-from.
    #[must_use]
    pub fn revocation_channel(&self) -> RevocationChannel {
        self.inner.revocation.clone()
    }

    /// Convenience wrapper over
    /// [`RevocationChannel::revoke`]. Publishes a revocation without
    /// making the caller clone the channel handle first. Returns
    /// immediately; the target actor observes the signal on its own
    /// tick.
    ///
    /// The actor whose `SessionId` matches tears down; every other
    /// actor sees the same event and no-ops. See D-013 §Follows-from.
    ///
    /// **Cross-node fan-out.** When a
    /// [`RevocationTransport`] is wired via
    /// [`UiRuntimeBuilder::with_revocation_transport`], the local bus
    /// fires FIRST and then the transport is invoked fire-and-forget
    /// with the same signal (stamped with this runtime's
    /// [`NodeId`] as `origin`). A transport failure is logged and
    /// swallowed — the local revocation stands regardless of network
    /// partition, per the D-013 §Follows-from contract.
    ///
    /// Distinct from D-015's `revoke_session` on `RuntimeAuth`:
    /// D-015 revokes the caller's identity (invalidates a principal
    /// token); this revokes a specific mount-time grant on this
    /// runtime. A production stack may want both — the auth-side
    /// callback that fires on principal invalidation can call this
    /// with `RevocationReason::PrincipalRevoked` to tear down every
    /// grant the principal held.
    pub fn revoke_grant(&self, session_id: SessionId, reason: RevocationReason) {
        // Local bus first: this is the authoritative fire. A transport
        // publish that errors after this point does not affect
        // whether the actor tears down here.
        self.inner
            .revocation
            .revoke(session_id.clone(), reason.clone());

        // Then, if a transport is wired, hand a copy off to it. Stamp
        // origin=Some(local_node_id) so a peer's runtime can filter
        // the echo. The transport call is fire-and-forget — spawn onto
        // the ambient tokio runtime and log-and-swallow any error.
        if let Some(transport) = &self.inner.transport {
            let transport = transport.clone();
            let node_id = self.inner.node_id.clone();
            let signal = RevocationSignal::Revoked {
                session_id,
                reason,
                at: Instant::now(),
                origin: Some(node_id),
            };
            tokio::spawn(async move {
                if let Err(err) = transport.publish(signal).await {
                    tracing::warn!(
                        target: "wasmos_ui::revocation",
                        kind = %err.kind.tag(),
                        message = %err.message,
                        "revocation transport publish failed; local bus is unaffected",
                    );
                }
            });
        }
    }

    /// The [`NodeId`] this runtime uses when stamping `origin` on
    /// outbound cross-node revocations. Callers rarely need this —
    /// it's exposed for tests and for observers that want to correlate
    /// a peer's audit log against a local publication.
    #[must_use]
    pub fn node_id(&self) -> NodeId {
        self.inner.node_id.clone()
    }
}

/// Builder for [`UiRuntime`].
#[derive(Default)]
pub struct UiRuntimeBuilder {
    resolver: Option<SharedResolver>,
    capability: Option<SharedChecker>,
    audit: Option<SharedSink>,
    retain_after_detach: Option<Duration>,
    components: Option<ComponentCache>,
    /// Optional pre-built revocation channel. Callers hand one in
    /// when they want the publisher-half to live outside the runtime
    /// (e.g. a checker constructed independently that needs to hold
    /// its own clone). Defaults to a fresh channel per runtime — the
    /// publisher then fetches a handle via
    /// [`UiRuntime::revocation_channel`].
    revocation: Option<RevocationChannel>,
    /// Optional cross-node revocation transport. Defaults to `None`:
    /// no transport is wired, and revocations are single-process only
    /// — the shape the runtime had before D-013's cross-node
    /// scaffolding shipped. See
    /// [`Self::with_revocation_transport`].
    transport: Option<Arc<dyn RevocationTransport>>,
    /// Explicit node-id for the runtime. Defaults to a generated id
    /// (`node-<uuid-like>`) when no transport is wired, or to the
    /// transport's own `local_node_id()` when one is. See
    /// [`Self::with_node_id`].
    node_id: Option<NodeId>,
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
    /// Share a compiled-component cache with a co-hosted `SsrRuntime`.
    /// Defaults to a fresh, private cache.
    #[must_use]
    pub fn with_component_cache(mut self, cache: ComponentCache) -> Self {
        self.components = Some(cache);
        self
    }

    /// Inject a pre-built revocation channel — useful when the
    /// publisher lives outside the runtime (e.g. a `CapabilityChecker`
    /// constructed independently that needs to hold a publish
    /// handle). Defaults to a fresh channel per runtime; consumers
    /// then fetch a handle via [`UiRuntime::revocation_channel`].
    /// See D-013 §Follows-from.
    #[must_use]
    pub fn with_revocation_channel(mut self, ch: RevocationChannel) -> Self {
        self.revocation = Some(ch);
        self
    }

    /// Wire in a cross-node revocation transport.
    ///
    /// When set, every LOCAL revocation is fire-and-forget-published
    /// through the transport in addition to firing on the local bus,
    /// and inbound peer revocations arriving on the transport are
    /// relayed onto the local bus (with `origin: Some(peer_node_id)`
    /// preserved for loop-detection). The transport is opt-in — no
    /// transport is installed by default and the runtime keeps its
    /// single-process behaviour.
    ///
    /// If [`Self::with_node_id`] is not also called, the runtime
    /// adopts the transport's own
    /// [`RevocationTransport::local_node_id`] as its node id so a
    /// peer can filter its own echoes without any extra wiring.
    ///
    /// See D-013 §Follows-from and
    /// [`wasmos_ui_runtime_core::transport::RevocationTransport`].
    #[must_use]
    pub fn with_revocation_transport(mut self, transport: Arc<dyn RevocationTransport>) -> Self {
        self.transport = Some(transport);
        self
    }

    /// Explicit [`NodeId`] for the runtime. Overrides the transport's
    /// own `local_node_id()` when both are set — useful in tests that
    /// want to assert on a caller-chosen id.
    #[must_use]
    pub fn with_node_id(mut self, node_id: NodeId) -> Self {
        self.node_id = Some(node_id);
        self
    }

    pub fn build(self) -> Result<UiRuntime, wasmos_ui_runtime_core::BuildError> {
        let engine = EngineBuilder::new().build()?;
        let linker = LinkerBuilder::new(engine.clone()).build();

        let resolver = self
            .resolver
            .unwrap_or_else(|| Arc::new(FilesystemResolver::new()));
        let capability = self
            .capability
            .unwrap_or_else(|| Arc::new(AllowAll) as SharedChecker);
        let audit = self
            .audit
            .unwrap_or_else(|| Arc::new(NullSink) as SharedSink);
        let retain_after_detach = self.retain_after_detach.unwrap_or(Duration::from_secs(30));

        let components = self.components.unwrap_or_default();
        // Fresh channel by default. `RevocationChannel::default()`
        // drops the initial subscriber; subscribers are minted per
        // session at spawn time via `revocation.subscribe()`.
        let revocation = self.revocation.unwrap_or_default();
        let sessions: Arc<DashMap<String, SessionRecord>> = Arc::new(DashMap::new());

        // Set up the sweeper. It holds a cloned `Arc` of the sessions
        // map and audit sink so the map stays alive across the loop's
        // lifetime. The task exits when `shutdown()` fires
        // `shutdown_notify` — dropping a `JoinHandle` only *detaches*
        // a tokio task, so without an explicit signal this loop would
        // keep ticking after the runtime is otherwise gone.
        let sweeper_sessions = sessions.clone();
        let sweeper_audit = audit.clone();
        let shutdown_notify = Arc::new(Notify::new());
        let sweeper_notify = shutdown_notify.clone();
        let sweeper = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(10));
            loop {
                tokio::select! {
                    // `notify_one()` stores a permit if we're not
                    // currently awaiting `notified()`, so a signal
                    // that lands between iterations is picked up on
                    // the next select round.
                    () = sweeper_notify.notified() => break,
                    _ = ticker.tick() => {}
                }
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
                        let _ = rec
                            .cmd_tx
                            .send(CommandRequest::Detach {
                                reply: Some(reply_tx),
                            })
                            .await;
                        sweeper_audit.record(crate::audit::AuditEvent::ViewDetached {
                            view_id,
                            reason: crate::audit::DetachReason::SweeperTimeout,
                        });
                    }
                }
            }
        });

        let sweeper_abort = sweeper.abort_handle();

        // Resolve the runtime's node-id: explicit override wins;
        // otherwise adopt the transport's own local id if one is set;
        // otherwise mint a stable-per-runtime placeholder. The
        // placeholder is intentionally boring — cross-node dedup only
        // matters when a transport IS wired, so the value's only job
        // when there's no transport is to be legible in logs.
        let node_id = if let Some(id) = self.node_id {
            id
        } else if let Some(t) = self.transport.as_ref() {
            // Adopt the transport's own local id so a peer's runtime
            // can filter its own echoes without any extra wiring on
            // the caller's part.
            t.local_node_id()
        } else {
            NodeId::new("local")
        };

        // Spawn the inbound relay for the transport, if one is wired.
        // Extracted to a free function so `build` stays under the
        // clippy `too_many_lines` cap. See [`spawn_transport_relay`]
        // for the shutdown-notify shape.
        let transport_relay = std::sync::Mutex::new(self.transport.as_ref().map(|transport| {
            spawn_transport_relay(
                transport.clone(),
                revocation.clone(),
                shutdown_notify.clone(),
                audit.clone(),
                node_id.clone(),
            )
        }));

        Ok(UiRuntime {
            inner: Arc::new(UiRuntimeInner {
                engine,
                linker,
                components,
                resolver,
                capability,
                audit,
                revocation,
                transport: self.transport,
                node_id,
                transport_relay,
                sessions,
                shutdown_notify,
                sweeper: std::sync::Mutex::new(Some(sweeper)),
                sweeper_abort,
            }),
        })
    }
}

// ---------------------------------------------------------------------
// Cross-node revocation transport plumbing (D-013 §Follows-from).
// ---------------------------------------------------------------------

/// Spawn the transport's inbound relay onto the ambient tokio runtime.
///
/// The relay races `transport.subscribe_inbound(channel)` against
/// `shutdown_notify.notified()` and exits on either. Transport errors
/// (network partition, invalid message, transport-side EOF) are
/// logged via `tracing` at warn level and reflected onto the audit
/// sink as a synthetic `ResourceReleaseFailed` so a sink that only
/// listens to events still learns about the partition.
///
/// Extracted from [`UiRuntimeBuilder::build`] so the builder stays
/// under clippy's `too_many_lines` cap; the wiring is otherwise
/// identical to the sweeper's shutdown-notify shape.
fn spawn_transport_relay(
    transport: Arc<dyn RevocationTransport>,
    channel: RevocationChannel,
    shutdown_notify: Arc<Notify>,
    audit: crate::audit::SharedSink,
    node_id: NodeId,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        tokio::select! {
            () = shutdown_notify.notified() => {
                tracing::debug!(
                    target: "wasmos_ui::revocation",
                    node_id = %node_id,
                    "revocation transport relay exiting on runtime shutdown",
                );
            }
            outcome = transport.subscribe_inbound(channel) => {
                if let Err(err) = outcome {
                    tracing::warn!(
                        target: "wasmos_ui::revocation",
                        node_id = %node_id,
                        kind = %err.kind.tag(),
                        message = %err.message,
                        "revocation transport inbound relay exited with error",
                    );
                    audit.record(crate::audit::AuditEvent::ResourceReleaseFailed {
                        view_id: String::new(),
                        reason: format!("revocation transport: {err}"),
                    });
                }
            }
        }
    })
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
        Ok(matches!(
            outcome,
            CancelOutcome::Cancelled {
                guest_observed: true
            }
        ))
    }
}

impl Drop for MountedSession {
    fn drop(&mut self) {
        // Best-effort: mark the session as detached so the sweeper
        // reclaims it after the retention window.
        self.runtime.mark_detached(&self.view_id);
    }
}
