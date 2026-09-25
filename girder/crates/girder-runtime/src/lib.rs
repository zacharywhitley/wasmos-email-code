//! Girder runtime (DESIGN.md §16). M0: single-node, turn-based component
//! actors, request/reply via `call`, fire-and-forget via `send`, with
//! stale-reference detection. Parallelism (M1), preemption + supervision
//! (M2), SIR (M3), and Managed capabilities (M4) build on this spine.

#![forbid(unsafe_code)]

mod actor_loop;
mod imported_tvm;
mod mailbox;
mod raw_tvm;
mod registry;
mod shared_raw_tvm;
mod sir;
mod supervisor;

/// C1 transport types surfaced in `Runtime`'s public API (`connect` /
/// `call_remote` / `node_id`) so callers need not depend on the crate.
/// Phase 2 adds the real-TCP peers (`tcp_connect` / `TcpListener`); they
/// flow through the same `connect` via `PeerLink` (transport `Envelope` is
/// internal and intentionally *not* re-exported — `mailbox::Envelope` owns
/// that name in this crate's surface).
pub use girder_transport::{loopback, tcp_connect, LoopbackEnd, NodeId, PeerLink, TcpListener};
/// Phase 3 / spike S7: QUIC peers, surfaced only under the off-by-default
/// `quic` feature. Same `connect` seam via `PeerLink::Quic`.
#[cfg(feature = "quic")]
pub use girder_transport::{quic_connect, QuicEnd, QuicListener};
/// T1 (spike S5): the tvm-wasm shared substrate, surfaced so callers/tests
/// can address tvm-flavored actors without depending on tvm-wasmtime.
pub use girder_wasmtime::SharedTvmHost;

/// S8: a peer link died (`serve_next() → None`). **Node-scoped and
/// observation-only** — §2.3 forbids transparent distribution, so this is
/// *not* a `MonitorEvent`/`FailureClass` (those stay local-incarnation
/// concepts in `girder-core`) and it confers **no remote restart/`link`**.
/// It only tells a local observer "the peer is no longer reachable on this
/// link"; every actor on a dead node is unreachable, so peer-down subsumes
/// node-death (S8 D3/D4). Per-remote-*actor* down while its node lives is
/// the deferred wire-protocol extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerDown {
    pub node: NodeId,
}

/// S11 per-peer liveness state. `Up` → `Suspect` (some missed beats) →
/// `Down` (terminal for v1 — no auto-rejoin). A partition is reported
/// *as* `Down` (one node cannot disambiguate partition from death; see
/// `docs/S11-cluster-membership.md`). This drives — does not replace —
/// the S8 `PeerDown` / S10 `relocate_on_down` primitives (§2.3:
/// explicit, not transparent clustering).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MembershipState {
    Up,
    Suspect,
    Down,
}

/// S11 membership transition for `node`. Delivered on
/// [`Runtime::monitor_membership`]; a `Down` also fires the existing
/// [`PeerDown`] (and thus any [`Runtime::relocate_on_down`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MembershipEvent {
    pub node: NodeId,
    pub state: MembershipState,
}

/// E3 (S12-net D3): inbound-call authorization for a single peer. The
/// `connect()` serve loop consults the per-peer ACL *before* an inbound
/// `WireMsg` reaches the local registry. `allow_all = true` (or no entry
/// in `Runtime::peer_acls`) preserves the pre-E3 behaviour; `Some(allow)`
/// restricts which actor names this peer may invoke.
///
/// **Mechanism, not identity.** The ACL is keyed by `NodeId` today —
/// the same opaque identity the rest of C1 uses. mTLS-derived peer
/// identity (cert-CN) is a follow-up that swaps the *key type*, not the
/// enforcement path: this struct stays the same.
#[derive(Debug, Clone, Default)]
pub struct PeerAcl {
    pub allow: Option<std::collections::HashSet<String>>,
}

impl PeerAcl {
    /// Allow only the actor names in `names` from this peer.
    pub fn allow_only<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            allow: Some(names.into_iter().map(Into::into).collect()),
        }
    }

    /// Used by the `connect()` serve loop. `None` allow → permit (the pre-E3
    /// default reached by either having no ACL entry or an explicit
    /// `PeerAcl::default()`); `Some(set)` → only names in the set.
    pub fn allows(&self, name: &str) -> bool {
        self.allow.as_ref().map_or(true, |set| set.contains(name))
    }
}

/// S11 failure-detector tuning. Defaults are production-ish; tests use a
/// short interval + tiny thresholds for determinism.
#[derive(Debug, Clone, Copy)]
pub struct MembershipConfig {
    /// Beat period *and* per-beat reply deadline.
    pub interval: std::time::Duration,
    /// Consecutive missed beats → `Suspect`.
    pub suspect_after: u32,
    /// Consecutive missed beats → `Down` (terminal). Must be ≥ `suspect_after`.
    pub down_after: u32,
}

impl Default for MembershipConfig {
    fn default() -> Self {
        Self {
            interval: std::time::Duration::from_millis(500),
            suspect_after: 2,
            down_after: 4,
        }
    }
}

pub use mailbox::{Envelope, Mailbox, MailboxReceiver};
pub use registry::Registry;

use girder_core::{
    ActorName, ActorRef, CallError, CorrelationId, FailureClass, IncarnationId, Lane, Message,
    ModuleRef, MonitorEvent, SendError, SharedRegionId, SpawnSpec, Termination,
};
use girder_transport::{decode, encode, WireMsg, WireReply};

// --- S9: cross-node actor monitor wire vocabulary (runtime control layer
//     over the existing request/reply; `girder-transport` + `girder-core`
//     untouched — the documented "runtime converts core↔wire" seam). ---

/// Per-`(peer-node, actor-name)` remote-monitor fan-out (S9). Aliased to
/// keep the `Runtime` field within clippy's type-complexity budget.
type RemoteMonitors = Arc<Mutex<HashMap<(u128, String), broadcast::Sender<MonitorEvent>>>>;

/// S12 (spike S12 / D5): a shared, opt-in wasm **control-actor** the component
/// supervisor consults for the restart-vs-escalate decision. One per runtime
/// ("the supervisor is a process", S12 D4); behind a `tokio::sync::Mutex`
/// because `on_child_exit` is `async` and the underlying `Store` is `!Sync`.
/// Aliased to keep the `Runtime` field within clippy's type-complexity budget.
type ControlHandle = Arc<tokio::sync::Mutex<girder_wasmtime::ControlActorInstance>>;

/// S12 #2e: the runtime's mutable control-actor *slot*. Supervisors hold this
/// (not a captured clone) and read it fresh on each failure, so
/// [`Runtime::set_control_actor`] **hot-swaps** the policy for already-running
/// actors. `None` = no control plane (the native path).
pub(crate) type ControlSlot = Arc<Mutex<Option<ControlHandle>>>;

/// The cloneable bundle of runtime handles needed to spawn a component actor
/// under supervision — shared by [`Runtime::spawn`] and the control-actor's
/// `girder:host/ctl.instantiate` (#2g) so the spawn path lives in one place
/// ([`spawn_component`]). Deliberately excludes the control *slot*: that is
/// passed in, so a control-actor can spawn (via a `Weak`) without forming a
/// `Runtime`↔control-actor reference cycle.
#[derive(Clone)]
struct SpawnCtx {
    engine: GirderEngine,
    registry: Arc<Registry>,
    next_incarnation: Arc<AtomicU64>,
    monitors: Arc<Mutex<HashMap<ActorName, broadcast::Sender<MonitorEvent>>>>,
    /// Phase 6.5.e Session F+ (2026-09-02): the wasmtime-side
    /// component cache retired alongside the D1-arc migration.
    /// Field type is now the wasmos-native CompiledComponent;
    /// every component-actor flavor consumes it. `precompile()`
    /// populates this via `load_component_wasmos`.
    compiled: Arc<Mutex<HashMap<u64, wasmos_runtime_api::CompiledComponent>>>,
    cap_mode: girder_core::CapabilityMode,
    router_tx: girder_wasmtime::RouteTx,
    cap_table: Arc<Mutex<CapTable>>,
    tvm: SharedTvmHost,
}

/// Spawn a turn-based component actor under `ONE_FOR_ONE` supervision, governed
/// by `control` (the slot the supervisor reads per failure, #2e). The single
/// spawn implementation behind both `Runtime::spawn` and `instantiate`.
fn spawn_component(
    ctx: &SpawnCtx,
    spec: SpawnSpec,
    control: ControlSlot,
) -> wasmtime::Result<ActorRef> {
    // Phase 6.5.e Session F+ (2026-09-02): interim dual-cache
    // state collapsed. Every component-actor flavor (Turn /
    // TurnWasi / Loop / Tvm / Control) runs on the wasmos-native
    // path — only the wasmos CompiledComponent cache is
    // consulted. The wasmtime-side Component cache retires along
    // with the load_component call and the `compiled` field on
    // Runtime (see spawn_ctx + Runtime state).
    let compiled = match &spec.module {
        ModuleRef::Path(p) => {
            let engine = ctx.engine.clone();
            let path = p.clone();
            tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current()
                    .block_on(async move { engine.load_component_wasmos(&path).await })
            })
            .map_err(|e| wasmtime::Error::msg(format!("load_component_wasmos: {e}")))?
        }
        ModuleRef::CompiledId(id) => {
            ctx.compiled
                .lock()
                .unwrap()
                .get(id)
                .cloned()
                .ok_or_else(|| {
                    wasmtime::Error::msg(format!(
                        "unknown CompiledId {id} — was the component precompiled through the \
                     same Runtime instance?"
                    ))
                })?
        }
    };
    let incarnation = mint_incarnation(&ctx.next_incarnation);
    let (mailbox, rx) = Mailbox::new(spec.budgets.mailbox_capacity as usize);
    let (signal, cancel) = ctx
        .registry
        .register(spec.name.clone(), incarnation, mailbox);
    let (mon_tx, _) = broadcast::channel(64);
    ctx.monitors
        .lock()
        .unwrap()
        .insert(spec.name.clone(), mon_tx.clone());
    let name = spec.name.clone();
    // E4: per-actor CapabilityMode overrides the runtime default. `None` =
    // inherit; `Some(_)` = honour explicit. Lets a Managed runtime carve
    // out a trusted Unmanaged subtree (or vice versa) without partitioning
    // the runtime instance.
    let cap_mode = spec.capability_mode.unwrap_or(ctx.cap_mode);
    tokio::spawn(supervisor::supervise(
        ctx.engine.clone(),
        compiled,
        spec,
        ctx.registry.clone(),
        ctx.next_incarnation.clone(),
        mon_tx,
        cap_mode,
        ctx.router_tx.clone(),
        ctx.cap_table.clone(),
        ctx.tvm.clone(),
        control,
        signal,
        cancel,
        incarnation,
        rx,
    ));
    Ok(ActorRef { name, incarnation })
}

/// S12 #2b/#2g: routes a control-actor's `girder:host/ctl` calls to the runtime
/// — restart/stop/is-up/deliver via the registry, and `instantiate` via the
/// shared [`spawn_component`]. Holds a [`SpawnCtx`] + the template registry, and
/// a **`Weak`** to the control slot so an instantiated actor is control-governed
/// without forming a `Runtime`↔control-actor cycle.
struct RuntimeDriver {
    registry: Arc<Registry>,
    spawn_ctx: SpawnCtx,
    templates: Arc<Mutex<HashMap<String, SpawnSpec>>>,
    control_weak: std::sync::Weak<Mutex<Option<ControlHandle>>>,
}

impl girder_wasmtime::ControlDriver for RuntimeDriver {
    fn restart(&self, name: &str) {
        self.registry.request_restart(&ActorName::new(name));
    }
    fn stop(&self, name: &str) {
        self.registry.request_stop(&ActorName::new(name));
    }
    fn is_up(&self, name: &str) -> bool {
        self.registry.current_ref(&ActorName::new(name)).is_some()
    }
    fn deliver(&self, to: &str, message_type: &str, payload: Vec<u8>) {
        let name = ActorName::new(to);
        // Fire-and-forget on the request lane (no reply). Absent actor or full
        // mailbox → silently dropped (the control plane only *notifies*).
        if let Ok(outbox) = self.registry.outbox(&name) {
            let message = Message {
                source: Runtime::synthetic_source(),
                destination: name,
                correlation: None,
                message_type: message_type.to_string(),
                payload,
                metadata: Vec::new(),
                timestamp_nanos: 0,
                lane: Lane::Request,
            };
            let _ = mailbox::send_envelope(
                &outbox,
                mailbox::Envelope {
                    message,
                    reply: None,
                },
            );
        }
    }
    fn instantiate(&self, template: &str, name: &str) {
        // Spawn a NEW actor from a registered template (the control plane
        // *creating* an actor, e.g. a standby). Unknown template → no-op.
        let spec = match self.templates.lock().unwrap().get(template) {
            Some(s) => {
                let mut s = s.clone();
                s.name = ActorName::new(name);
                s
            }
            None => {
                tracing::warn!(template, name, "instantiate: unknown template");
                return;
            }
        };
        // Govern the new actor by the live control slot (via the Weak — no
        // cycle); if the runtime is gone, fall back to native supervision.
        let control = self
            .control_weak
            .upgrade()
            .unwrap_or_else(|| Arc::new(Mutex::new(None)));
        if let Err(e) = spawn_component(&self.spawn_ctx, spec, control) {
            tracing::error!(template, name, "instantiate spawn failed: {e:#}");
        }
    }
}

/// `WireMsg.message_type` for "subscribe me to this actor's `MonitorEvent`s"
/// (`WireMsg.to` = the actor name). `@`-prefixed so it cannot collide with
/// a guest message type (`ActorName`/types are opaque-by-convention).
const CTRL_SUB: &str = "@sub";
/// `WireMsg.message_type` for "here is one `MonitorEvent` for `to`"
/// (`WireMsg.payload` = postcard `WireMonitorEvent`).
const CTRL_EVT: &str = "@evt";
/// S11 heartbeat liveness probe. The *pong* is just the empty `Ok` reply
/// to this request (positive liveness over the existing request/reply —
/// no new wire frame, same trick as S9's empty-reply `@evt`).
const CTRL_PING: &str = "@ping";

/// Transport mirror of [`girder_core::FailureClass`] (core stays dep-free).
#[derive(serde::Serialize, serde::Deserialize)]
enum WireFailure {
    Trap(String),
    ResourceExhausted(String),
    DeadlineExceeded,
    SupervisorKilled,
}
/// Transport mirror of [`girder_core::Termination`].
#[derive(serde::Serialize, serde::Deserialize)]
enum WireTermination {
    Completed,
    Failed(WireFailure),
}
/// Transport mirror of [`girder_core::MonitorEvent`] — S9 `@evt` payload.
#[derive(serde::Serialize, serde::Deserialize)]
enum WireMonitorEvent {
    Restarted {
        name: String,
        old: u128,
        new: u128,
    },
    Down {
        name: String,
        incarnation: u128,
        reason: WireTermination,
    },
}

impl WireMonitorEvent {
    fn from_core(e: &MonitorEvent) -> Self {
        fn fc(c: &FailureClass) -> WireFailure {
            match c {
                FailureClass::Trap(s) => WireFailure::Trap(s.clone()),
                FailureClass::ResourceExhausted(s) => WireFailure::ResourceExhausted(s.clone()),
                FailureClass::DeadlineExceeded => WireFailure::DeadlineExceeded,
                FailureClass::SupervisorKilled => WireFailure::SupervisorKilled,
            }
        }
        fn tm(t: &Termination) -> WireTermination {
            match t {
                Termination::Completed => WireTermination::Completed,
                Termination::Failed(c) => WireTermination::Failed(fc(c)),
            }
        }
        match e {
            MonitorEvent::Restarted { name, old, new } => WireMonitorEvent::Restarted {
                name: name.0.clone(),
                old: old.0,
                new: new.0,
            },
            MonitorEvent::Down {
                name,
                incarnation,
                reason,
            } => WireMonitorEvent::Down {
                name: name.0.clone(),
                incarnation: incarnation.0,
                reason: tm(reason),
            },
        }
    }

    fn into_core(self) -> MonitorEvent {
        fn fc(c: WireFailure) -> FailureClass {
            match c {
                WireFailure::Trap(s) => FailureClass::Trap(s),
                WireFailure::ResourceExhausted(s) => FailureClass::ResourceExhausted(s),
                WireFailure::DeadlineExceeded => FailureClass::DeadlineExceeded,
                WireFailure::SupervisorKilled => FailureClass::SupervisorKilled,
            }
        }
        fn tm(t: WireTermination) -> Termination {
            match t {
                WireTermination::Completed => Termination::Completed,
                WireTermination::Failed(c) => Termination::Failed(fc(c)),
            }
        }
        match self {
            WireMonitorEvent::Restarted { name, old, new } => MonitorEvent::Restarted {
                name: ActorName(name),
                old: IncarnationId(old),
                new: IncarnationId(new),
            },
            WireMonitorEvent::Down {
                name,
                incarnation,
                reason,
            } => MonitorEvent::Down {
                name: ActorName(name),
                incarnation: IncarnationId(incarnation),
                reason: tm(reason),
            },
        }
    }
}
use girder_wasmtime::{CapTable, GirderEngine, SharedRegion};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, oneshot};

/// The runtime handle. Cheap to clone; shares one engine + registry.
#[derive(Clone)]
pub struct Runtime {
    engine: GirderEngine,
    registry: Arc<Registry>,
    next_incarnation: Arc<AtomicU64>,
    monitors: Arc<Mutex<HashMap<ActorName, broadcast::Sender<MonitorEvent>>>>,
    regions: Arc<Mutex<HashMap<u64, SharedRegion>>>,
    next_region: Arc<AtomicU64>,
    /// B3: precompiled components addressable by `ModuleRef::CompiledId`
    /// (compile once, spawn many by opaque id instead of re-passing a path).
    /// Phase 6.5.e Session F+ (2026-09-02): the wasmtime-side
    /// component cache retired alongside the D1-arc migration.
    /// Field type is now the wasmos-native CompiledComponent;
    /// every component-actor flavor consumes it. `precompile()`
    /// populates this via `load_component_wasmos`.
    compiled: Arc<Mutex<HashMap<u64, wasmos_runtime_api::CompiledComponent>>>,
    next_compiled: Arc<AtomicU64>,
    cap_mode: girder_core::CapabilityMode,
    /// Full Managed model (§9.2/§9.3): one host capability table per runtime,
    /// shared into every actor so delegation crosses actors and revocation is
    /// global.
    cap_table: Arc<Mutex<CapTable>>,
    /// Sink for guest-initiated `call`s (§9); serviced by the router task.
    router_tx: girder_wasmtime::RouteTx,
    /// C1: this node's opaque identity, and connected peers by `NodeId`.
    /// Local `ActorName`/§5.3 semantics are unchanged; cross-node address is
    /// `(NodeId, ActorName)`, resolved node-side via the ordinary registry.
    node_id: NodeId,
    peers: Arc<Mutex<HashMap<u128, PeerLink>>>,
    /// E3 (S12-net D3): per-peer authorization ACL consulted at the
    /// `connect()` serve loop, *before* an inbound request reaches the
    /// local registry. None for a peer = allow all (today's behaviour);
    /// `Some(allowlist)` = only those actor names. The headline cross-
    /// node-authorization story S12-net concluded should live at the
    /// transport boundary (peer-scoped) rather than as cross-node cap
    /// delegation (declined-by-rationale). Keyed by `NodeId.0` like
    /// `peers`; mTLS-derived identity is a follow-up that swaps the key
    /// type, not the mechanism.
    peer_acls: Arc<Mutex<HashMap<u128, PeerAcl>>>,
    /// S8: per-peer down-observers. A node-scoped, observation-only signal
    /// (§2.3: not transparent distribution — no remote restart/`link`).
    /// Emitted when a peer link dies (`serve_next() → None`, the
    /// already-gated phase-2/3 substrate); `girder-core` is untouched.
    peer_monitors: Arc<Mutex<HashMap<u128, broadcast::Sender<PeerDown>>>>,
    /// S9: per-`(peer, actor-name)` remote-monitor observers. The remote
    /// node's *own* supervisor still owns restart — this only *delivers*
    /// its `MonitorEvent`s (BEAM `monitor`, never `link`; §2.3).
    remote_monitors: RemoteMonitors,
    /// S11: runtime-wide membership transitions (opt-in via
    /// [`Runtime::join_membership`]). Explicit failure-detector, **not**
    /// transparent clustering (§2.3); a `Down` here also fires `PeerDown`.
    membership: broadcast::Sender<MembershipEvent>,
    /// T1 (spike S5): one shared tvm-wasm substrate per runtime, cloned into
    /// every tvm-flavored actor — a region written by one is visible to
    /// another (cross-actor sharing is the point of `SharedTvmHost`).
    tvm: SharedTvmHost,
    /// S12 (spike S12 / D5): opt-in wasm control plane. When set (via
    /// [`Runtime::set_control_actor`]), the component supervisor consults it
    /// for the restart-vs-escalate decision instead of the native restart
    /// limit. `None` (the default) keeps the native path byte-for-byte — every
    /// pre-S12 actor and test is unaffected. Single-node, control-plane-only.
    /// Read per-failure by supervisors (#2e), so `set_control_actor` hot-swaps
    /// the policy for already-running actors.
    control: ControlSlot,
    /// S12 #2f: the background task driving the control-actor's proactive
    /// `tick` (when it requested one via `host.set-timer`). Aborted and
    /// re-spawned on each `set_control_actor` (hot-swap), so at most one timer
    /// is live and it always drives the current control-actor.
    control_timer: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    /// S12 #2g: named `SpawnSpec` templates a control-actor can spawn from via
    /// `girder:host/ctl.instantiate` (avoids marshalling a full spec across
    /// WIT). Registered by the operator with [`Runtime::register_template`].
    templates: Arc<Mutex<HashMap<String, SpawnSpec>>>,
}

impl Runtime {
    /// Default: `Unmanaged` capabilities (the MVP critical path, §9.1 — zero
    /// host capability code).
    pub fn new() -> wasmtime::Result<Self> {
        Self::with_engine(
            GirderEngine::new()?,
            girder_core::CapabilityMode::Unmanaged,
            SharedTvmHost::new(),
        )
    }

    /// T1 phase 2 (spike S5): like [`Runtime::new`] but the tvm-wasm
    /// substrate is **disk-backed** at `dir`, so tvm-flavored actors can
    /// `spill-region` a region to disk (freeing memory) and `load-region`
    /// it back — the lifecycle differentiator over SIR (§13.3 / §19.2).
    /// One backing store, shared across all tvm actors (same as the
    /// in-memory substrate).
    pub fn new_tvm_spill(dir: impl AsRef<std::path::Path>) -> wasmtime::Result<Self> {
        let tvm = SharedTvmHost::with_backing(dir)
            .map_err(|e| wasmtime::Error::msg(format!("tvm backing store: {e:?}")))?;
        Self::with_engine(
            GirderEngine::new()?,
            girder_core::CapabilityMode::Unmanaged,
            tvm,
        )
    }

    /// Opt-in `Managed` capabilities (§9): guest-initiated `call` is enforced
    /// against per-actor grants. Same actor source/binaries as `Unmanaged`.
    pub fn new_managed() -> wasmtime::Result<Self> {
        Self::with_engine(
            GirderEngine::new()?,
            girder_core::CapabilityMode::Managed,
            SharedTvmHost::new(),
        )
    }

    /// Opt-in pooling allocator (A4) for the "thousands of actors" scale
    /// (§10.4/§18). On-demand stays the default (multi-`Runtime` safe).
    pub fn new_pooled() -> wasmtime::Result<Self> {
        Self::with_engine(
            GirderEngine::new_pooled()?,
            girder_core::CapabilityMode::Unmanaged,
            SharedTvmHost::new(),
        )
    }

    /// Preemption OFF — exists only to *demonstrate* the worker starvation
    /// that §7.4 prevents (see `examples/fairness`). Never use in production.
    pub fn new_cooperative() -> wasmtime::Result<Self> {
        Self::with_engine(
            GirderEngine::build(false)?,
            girder_core::CapabilityMode::Unmanaged,
            SharedTvmHost::new(),
        )
    }

    fn with_engine(
        engine: GirderEngine,
        cap_mode: girder_core::CapabilityMode,
        tvm: SharedTvmHost,
    ) -> wasmtime::Result<Self> {
        let (router_tx, router_rx) = tokio::sync::mpsc::unbounded_channel();
        let registry = Arc::new(Registry::default());
        // One router task per runtime: services guest `call`s via the
        // registry, one spawned sub-task per request so a slow callee never
        // stalls routing.
        tokio::spawn(router_task(registry.clone(), router_rx));
        Ok(Self {
            engine,
            registry,
            next_incarnation: Arc::new(AtomicU64::new(1)),
            monitors: Arc::new(Mutex::new(HashMap::new())),
            regions: Arc::new(Mutex::new(HashMap::new())),
            next_region: Arc::new(AtomicU64::new(1)),
            compiled: Arc::new(Mutex::new(HashMap::new())),
            next_compiled: Arc::new(AtomicU64::new(1)),
            cap_mode,
            cap_table: Arc::new(Mutex::new(CapTable::default())),
            router_tx,
            node_id: fresh_node_id(),
            peers: Arc::new(Mutex::new(HashMap::new())),
            peer_acls: Arc::new(Mutex::new(HashMap::new())),
            peer_monitors: Arc::new(Mutex::new(HashMap::new())),
            remote_monitors: Arc::new(Mutex::new(HashMap::new())),
            membership: broadcast::channel(64).0,
            tvm,
            control: Arc::new(Mutex::new(None)),
            control_timer: Arc::new(Mutex::new(None)),
            templates: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// This node's opaque identity (C1).
    pub fn node_id(&self) -> NodeId {
        self.node_id
    }

    /// Append a wasmos [`HostImports`](wasmos_runtime_api::HostImports)
    /// composite that every subsequently-spawned component-flavored
    /// actor gets merged into its linker.  Downstream integrators
    /// use this to plug their own host satisfiers (e.g. cognition's
    /// `host:onnx-runtime@0.1.0`) into actor linkers without having
    /// to fork Girder.
    ///
    /// Call BEFORE spawning actors that need the extras; already-
    /// spawned actors do not retroactively receive new imports.
    ///
    /// Delegates to
    /// [`girder_wasmtime::GirderEngine::add_host_imports`].
    pub fn add_host_imports(&self, extras: wasmos_runtime_api::HostImports) {
        self.engine.add_host_imports(extras);
    }

    /// Grant a `wasi:filesystem` preopen to every subsequently-
    /// spawned TurnWasi-flavored actor. Idempotent-safe;
    /// accumulates across calls. Already-spawned actors do not
    /// retroactively receive the new preopen.
    ///
    /// Motivation: cognition's `inference-provider-ort` (built
    /// without `--features wasmos-artifact-service`) reads
    /// model weights via `wasi:filesystem` from
    /// `/models/<name>/*.onnx`. Without a preopen the provider
    /// surfaces `inference-error::model-not-found` on every
    /// `load`. Downstream embedders that serve real MONAI bundles
    /// from a local directory grant the preopen here.
    ///
    /// Delegates to
    /// [`girder_wasmtime::GirderEngine::add_wasi_preopen`].
    pub fn add_wasi_preopen(&self, preopen: wasmos_runtime_api::Preopen) {
        self.engine.add_wasi_preopen(preopen);
    }

    /// Link this node to `peer` over `end` — a loopback pair (phase 1) or a
    /// real TCP link (phase 2, `tcp_connect` / `TcpListener::accept`); both
    /// coerce into `PeerLink`, so this seam is transport-agnostic. Spawns a
    /// server that routes inbound requests through the *local* registry
    /// (`self.call`) — local `ActorName` semantics unchanged — and frames
    /// the reply back; one sub-task per request so a slow callee never
    /// stalls the link.
    pub fn connect(&self, peer: NodeId, end: impl Into<PeerLink>) {
        let end: PeerLink = end.into();
        self.peers.lock().unwrap().insert(peer.0, end.clone());
        let rt = self.clone();
        tokio::spawn(async move {
            while let Some((frame, reply_tx)) = end.serve_next().await {
                let rt = rt.clone();
                let end_fwd = end.clone();
                tokio::spawn(async move {
                    let wire: WireReply = match decode::<WireMsg>(&frame) {
                        // S9 `@sub`: a peer wants this node's local
                        // `MonitorEvent`s for actor `to`. Subscribe to the
                        // *local* supervisor (no remote control — §2.3) and
                        // spawn a forwarder that re-sends each event as an
                        // `@evt`. Subscribe BEFORE acking so the requester's
                        // `monitor_remote` await cannot miss early events.
                        Ok(m) if m.message_type == CTRL_SUB => {
                            if let Some(mut rx) = rt.monitor(&ActorName::new(&m.to)) {
                                let name = m.to.clone();
                                tokio::spawn(async move {
                                    loop {
                                        match rx.recv().await {
                                            Ok(ev) => {
                                                let f = encode(&WireMsg {
                                                    to: name.clone(),
                                                    message_type: CTRL_EVT.to_string(),
                                                    payload: encode(&WireMonitorEvent::from_core(
                                                        &ev,
                                                    )),
                                                    correlation: 0,
                                                });
                                                // Link dead (S8 substrate) ⇒
                                                // stop; bounded by peer-life.
                                                if end_fwd.request(f).await.is_err() {
                                                    break;
                                                }
                                            }
                                            Err(broadcast::error::RecvError::Closed) => break,
                                            Err(broadcast::error::RecvError::Lagged(_)) => {}
                                        }
                                    }
                                });
                            }
                            Ok(Vec::new())
                        }
                        // S9 `@evt`: this node is the subscriber. Deliver the
                        // remote actor's event to the `(peer, name)` channel.
                        Ok(m) if m.message_type == CTRL_EVT => {
                            if let Ok(w) = decode::<WireMonitorEvent>(&m.payload) {
                                if let Some(tx) = rt
                                    .remote_monitors
                                    .lock()
                                    .unwrap()
                                    .get(&(peer.0, m.to.clone()))
                                {
                                    let _ = tx.send(w.into_core());
                                }
                            }
                            Ok(Vec::new())
                        }
                        // S11 `@ping`: positive-liveness probe. The pong is
                        // this empty `Ok` reply — registry untouched, fast.
                        Ok(m) if m.message_type == CTRL_PING => Ok(Vec::new()),
                        Ok(m) => {
                            // E3 (S12-net D3): inbound authorization. If the
                            // peer has an ACL and `m.to` isn't on the
                            // allowlist, deny *before* the registry sees it.
                            // Returns the SAME error shape as `NoSuchActor`
                            // so the caller can't probe ACL contents — peers
                            // can only learn "I can't reach this name".
                            let denied = {
                                let acls = rt.peer_acls.lock().unwrap();
                                acls.get(&peer.0).is_some_and(|acl| !acl.allows(&m.to))
                            };
                            if denied {
                                Err("girder: NoSuchActor".to_string())
                            } else {
                                rt.call(&ActorName::new(m.to), &m.message_type, m.payload)
                                    .await
                                    .map_err(|e| e.to_string())
                            }
                        }
                        Err(e) => Err(e.to_string()),
                    };
                    let _ = reply_tx.send(encode(&wire));
                });
            }
            // S8 D2/D5: the link is dead (`serve_next() → None`, the
            // already-gated phase-2/3 substrate). One funnel (idempotent):
            // drop the peer + fire `PeerDown` + S11 membership `Down`.
            rt.signal_peer_down(peer);
        });
    }

    /// E3 (S12-net D3): install or update the inbound-call authorization
    /// ACL for `peer`. The `connect()` serve loop consults this *before* an
    /// inbound `WireMsg` reaches the local registry: if `peer` has an ACL
    /// with `Some(allowlist)`, only those actor names are reachable from
    /// this peer; `None` (or no entry) allows all (the prior behaviour).
    ///
    /// This is the cross-node-authorization mechanism S12-net D3 promoted
    /// over the declined cross-node-cap-delegation: authority lives at the
    /// transport boundary (peer-scoped), not in app-layer cap delegation.
    /// mTLS-derived peer identity is a follow-up (keyed by cert-CN instead
    /// of `NodeId`) — same enforcement path.
    pub fn set_peer_acl(&self, peer: NodeId, acl: PeerAcl) {
        self.peer_acls.lock().unwrap().insert(peer.0, acl);
    }

    /// S8: observe peer-link liveness for `node`. Returns a subscription
    /// that yields [`PeerDown`] when the link to `node` dies. **Node-scoped,
    /// observation-only** (§2.3): this confers no remote restart/`link` and
    /// is *not* the local supervision/`MonitorEvent` path. Lazily creates
    /// the channel, so you may subscribe before `connect`.
    pub fn monitor_peer(&self, node: NodeId) -> broadcast::Receiver<PeerDown> {
        let mut m = self.peer_monitors.lock().unwrap();
        m.entry(node.0)
            .or_insert_with(|| broadcast::channel(16).0)
            .subscribe()
    }

    /// The single, **idempotent** "this peer is gone" funnel. Drops the
    /// peer from the table (so a new `call_remote` fails fast) and — only
    /// if it was still present (first caller wins; guards the S8-link-close
    /// vs S11-heartbeat race) — fires `PeerDown` (S8/S10 path) **and** the
    /// S11 membership `Down`. Reached from `connect()`'s link-death tail
    /// and from a heartbeat exhausting `down_after`.
    fn signal_peer_down(&self, node: NodeId) {
        let was_present = self.peers.lock().unwrap().remove(&node.0).is_some();
        if !was_present {
            return;
        }
        if let Some(tx) = self.peer_monitors.lock().unwrap().get(&node.0) {
            let _ = tx.send(PeerDown { node });
        }
        let _ = self.membership.send(MembershipEvent {
            node,
            state: MembershipState::Down,
        });
    }

    /// S11: subscribe to membership transitions (`Up`/`Suspect`/`Down`) for
    /// every peer this runtime is heartbeating. Explicit failure-detector,
    /// **not** transparent clustering (§2.3) — it *drives* `PeerDown`/
    /// `relocate_on_down`, it does not replace explicit addressing.
    pub fn monitor_membership(&self) -> broadcast::Receiver<MembershipEvent> {
        self.membership.subscribe()
    }

    /// S11: start an opt-in fixed-interval `@ping` heartbeat to each of
    /// `peers` (each must already be [`connect`](Self::connect)ed). Misses
    /// drive a per-peer `Up→Suspect→Down` view on
    /// [`monitor_membership`](Self::monitor_membership); `Down` is terminal
    /// (v1 — no auto-rejoin) and funnels through [`Self::signal_peer_down`]
    /// so it *also* fires `PeerDown` (and any `relocate_on_down`). This is
    /// the **positive-liveness** S8 deferred: it catches a peer that is
    /// wedged-but-still-connected, which link-close alone cannot.
    pub fn join_membership(&self, peers: &[NodeId], cfg: MembershipConfig) {
        for &node in peers {
            let rt = self.clone();
            tokio::spawn(async move {
                let mut misses: u32 = 0;
                let mut state = MembershipState::Up;
                loop {
                    let Some(link) = rt.peers.lock().unwrap().get(&node.0).cloned() else {
                        rt.signal_peer_down(node); // already gone
                        break;
                    };
                    let ping = encode(&WireMsg {
                        to: String::new(),
                        message_type: CTRL_PING.to_string(),
                        payload: Vec::new(),
                        correlation: 0,
                    });
                    let alive = matches!(
                        tokio::time::timeout(cfg.interval, link.request(ping)).await,
                        Ok(Ok(_))
                    );
                    if alive {
                        misses = 0;
                        if state != MembershipState::Up {
                            state = MembershipState::Up;
                            let _ = rt.membership.send(MembershipEvent { node, state });
                        }
                        tokio::time::sleep(cfg.interval).await;
                    } else {
                        misses += 1;
                        if misses >= cfg.down_after {
                            // Terminal: the one funnel emits PeerDown +
                            // membership Down (idempotent vs link-close).
                            rt.signal_peer_down(node);
                            break;
                        } else if misses >= cfg.suspect_after && state != MembershipState::Suspect {
                            state = MembershipState::Suspect;
                            let _ = rt.membership.send(MembershipEvent { node, state });
                        }
                        // The timed-out beat already consumed ~`interval`;
                        // no extra sleep (keeps detection latency bounded).
                    }
                }
            });
        }
    }

    /// S9: observe a **remote** actor's supervision events. Subscribes to
    /// `name`'s `MonitorEvent`s on `peer` and delivers them locally. This is
    /// the BEAM `monitor` subset, **never `link`** (§2.3): the remote node's
    /// own supervisor still owns restart — you only *observe*. Lifetime is
    /// bounded by S8 peer-liveness (link death ⇒ the stream ends; pair this
    /// with [`monitor_peer`] for the terminal `PeerDown`).
    ///
    /// `await`s the `@sub` ack, so on return the remote forwarder is
    /// subscribed (no early-event race). The actor must already exist on
    /// `peer`; `peer` must be `connect`ed. Errors if the peer is unknown.
    pub async fn monitor_remote(
        &self,
        peer: NodeId,
        name: ActorName,
    ) -> Result<broadcast::Receiver<MonitorEvent>, CallError> {
        let rx = {
            let mut m = self.remote_monitors.lock().unwrap();
            m.entry((peer.0, name.0.clone()))
                .or_insert_with(|| broadcast::channel(64).0)
                .subscribe()
        };
        let link = self
            .peers
            .lock()
            .unwrap()
            .get(&peer.0)
            .cloned()
            .ok_or(CallError::NoSuchActor)?;
        let frame = encode(&WireMsg {
            to: name.0,
            message_type: CTRL_SUB.to_string(),
            payload: Vec::new(),
            correlation: 0,
        });
        link.request(frame)
            .await
            .map_err(|e| CallError::CalleeFailed(format!("transport: {e}")))?;
        Ok(rx)
    }

    /// S10: **supervised relocation** — failure-driven, no state transfer.
    /// Watches an S9 [`monitor_remote`](Self::monitor_remote) stream and, on
    /// the actor's terminal **failure** `Down`, respawns its persisted
    /// `spec` on `target` — a fresh incarnation on a new node. This is §8.5
    /// restart pointed across the node boundary, **not** transparent
    /// migration (§2.3): no linear memory / in-flight is carried, addressing
    /// stays explicit (old refs remain `StaleReference`, §5.3 — callers
    /// re-resolve), and `target` must already resolve `spec`'s `ModuleRef`
    /// (S10 D4). A `Completed` down is *not* a failure → no relocation.
    /// Returns the relocated actor's new `ActorRef` on `target`.
    pub fn relocate_on_down(
        target: Runtime,
        spec: SpawnSpec,
        mut events: broadcast::Receiver<MonitorEvent>,
    ) -> tokio::task::JoinHandle<wasmtime::Result<ActorRef>> {
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(MonitorEvent::Down {
                        reason: Termination::Failed(_),
                        ..
                    }) => return target.spawn(spec),
                    // Normal completion is not a failure — nothing to relocate.
                    Ok(MonitorEvent::Down {
                        reason: Termination::Completed,
                        ..
                    }) => {
                        return Err(wasmtime::Error::msg(
                            "actor completed (not a failure); no relocation",
                        ))
                    }
                    // Restarts en route: the remote supervisor is still
                    // recovering it locally — keep watching for terminal.
                    Ok(MonitorEvent::Restarted { .. }) => continue,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err(wasmtime::Error::msg(
                            "monitor stream ended before a failure Down \
                             (peer link likely died — see monitor_peer)",
                        ))
                    }
                }
            }
        })
    }

    /// Request/reply to an actor on `peer` (C1). The destination node is the
    /// connection; `name` is resolved *locally on the peer*. Serialization is
    /// real even on loopback.
    pub async fn call_remote(
        &self,
        peer: NodeId,
        name: &str,
        message_type: &str,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, CallError> {
        let end = self
            .peers
            .lock()
            .unwrap()
            .get(&peer.0)
            .cloned()
            .ok_or(CallError::NoSuchActor)?;
        let frame = encode(&WireMsg {
            to: name.to_string(),
            message_type: message_type.to_string(),
            payload,
            correlation: 0,
        });
        let reply = end
            .request(frame)
            .await
            .map_err(|e| CallError::CalleeFailed(format!("transport: {e}")))?;
        match decode::<WireReply>(&reply) {
            Ok(Ok(bytes)) => Ok(bytes),
            Ok(Err(s)) => Err(CallError::CalleeFailed(s)),
            Err(e) => Err(CallError::CalleeFailed(format!("transport: {e}"))),
        }
    }

    /// Create a Shared Immutable Region from a dataset (§13.3): the bytes are
    /// copied **once** here; SIR actors then read them in place (zero
    /// per-actor copy). The region lives until the runtime is dropped.
    pub fn create_region(&self, data: &[u8]) -> wasmtime::Result<SharedRegionId> {
        let region = self.engine.create_region(data)?;
        let id = self.next_region.fetch_add(1, Ordering::Relaxed);
        self.regions.lock().unwrap().insert(id, region);
        Ok(SharedRegionId(id))
    }

    /// Spawn a trusted **core-module SIR actor** (§13.3) bound to `region`.
    /// Uniform on the call side: `call(name, _, payload)` where payload is
    /// 16 bytes `(offset_le_u64, count_le_u64)` and the reply is 8 bytes.
    /// B2: SIR actors are now `ONE_FOR_ONE`-supervised (restart from the
    /// spawn inputs; `Runtime::monitor` works for them too).
    pub fn spawn_sir(
        &self,
        name: ActorName,
        wat_path: &str,
        region: SharedRegionId,
        budgets: girder_core::Budgets,
    ) -> wasmtime::Result<ActorRef> {
        // Stage 3 migration (2026-09-24): SIR consumes a wasmos-native
        // CompiledModule now (compiled through the shared engine).
        let module = self.engine.load_module_wasmos(wat_path)?;
        let region = self
            .regions
            .lock()
            .unwrap()
            .get(&region.0)
            .cloned()
            .ok_or_else(|| wasmtime::Error::msg("unknown SharedRegionId"))?;
        let incarnation = self.fresh_incarnation();
        let (mailbox, rx) = Mailbox::new(budgets.mailbox_capacity as usize);
        let (signal, _cancel) = self.registry.register(name.clone(), incarnation, mailbox);
        let (mon_tx, _) = broadcast::channel(64);
        self.monitors
            .lock()
            .unwrap()
            .insert(name.clone(), mon_tx.clone());
        tokio::spawn(sir::supervise_sir(
            self.engine.clone(),
            module,
            region,
            name.clone(),
            budgets,
            self.registry.clone(),
            self.next_incarnation.clone(),
            mon_tx,
            self.control.clone(),
            signal,
            incarnation,
            rx,
        ));
        Ok(ActorRef { name, incarnation })
    }

    /// S6-B (spike S6 D2): spawn a trusted **core-module** actor on the
    /// tvm-wasm *raw imports* fast path. Mirrors [`spawn_sir`] (host-owned
    /// per-actor region of `region_capacity` bytes, ONE_FOR_ONE supervised);
    /// the substrate is per-actor here (raw imports have no shared variant
    /// upstream — see `RawTvmActorInstance`). `wat_path` is the core module.
    pub fn spawn_tvm_raw(
        &self,
        name: ActorName,
        wat_path: &str,
        region_capacity: u32,
        budgets: girder_core::Budgets,
    ) -> wasmtime::Result<ActorRef> {
        let module = self.engine.load_module_wasmos(wat_path)?;
        let incarnation = self.fresh_incarnation();
        let (mailbox, rx) = Mailbox::new(budgets.mailbox_capacity as usize);
        let (signal, _cancel) = self.registry.register(name.clone(), incarnation, mailbox);
        let (mon_tx, _) = broadcast::channel(64);
        self.monitors
            .lock()
            .unwrap()
            .insert(name.clone(), mon_tx.clone());
        tokio::spawn(raw_tvm::supervise_raw_tvm(
            self.engine.clone(),
            module,
            region_capacity,
            name.clone(),
            budgets,
            self.registry.clone(),
            self.next_incarnation.clone(),
            mon_tx,
            self.control.clone(),
            signal,
            incarnation,
            rx,
        ));
        Ok(ActorRef { name, incarnation })
    }

    /// S6-C (spike S6 D2; engine-config experiment resolved): spawn a trusted
    /// **core-module** actor whose only memory is a host-filled tvm
    /// `ImportedRegion`, read **in place** (true zero-copy, like SIR — no
    /// host call, no canonical ABI). `dataset` is filled into the region at
    /// spawn and re-filled on each supervised restart. Per-actor by nature
    /// (a `Memory` is store-bound; cross-actor sharing is `spawn_sir`).
    pub fn spawn_tvm_imported(
        &self,
        name: ActorName,
        wat_path: &str,
        dataset: Vec<u8>,
        budgets: girder_core::Budgets,
    ) -> wasmtime::Result<ActorRef> {
        let module = self.engine.load_module_wasmos(wat_path)?;
        let incarnation = self.fresh_incarnation();
        let (mailbox, rx) = Mailbox::new(budgets.mailbox_capacity as usize);
        let (signal, _cancel) = self.registry.register(name.clone(), incarnation, mailbox);
        let (mon_tx, _) = broadcast::channel(64);
        self.monitors
            .lock()
            .unwrap()
            .insert(name.clone(), mon_tx.clone());
        tokio::spawn(imported_tvm::supervise_imported_tvm(
            self.engine.clone(),
            module,
            std::sync::Arc::new(dataset),
            name.clone(),
            budgets,
            self.registry.clone(),
            self.next_incarnation.clone(),
            mon_tx,
            self.control.clone(),
            signal,
            incarnation,
            rx,
        ));
        Ok(ActorRef { name, incarnation })
    }

    /// S6-B cross-actor: create a region in the runtime's **shared** tvm
    /// substrate (the same `SharedTvmHost` component tvm actors use). Raw
    /// imports expose no `create`; pre-create here, then hand the returned
    /// id to `spawn_tvm_raw_shared` actors so they share one region.
    pub fn create_tvm_region(&self, capacity: u32) -> wasmtime::Result<u16> {
        girder_wasmtime::create_shared_region(&self.tvm, capacity)
    }

    /// S6-B cross-actor: spawn a trusted **core-module** raw-tvm actor bound
    /// to the runtime's shared substrate (upstream `add_raw_shared`). A
    /// region written by one such actor is readable by another — the raw
    /// analogue of the component shared path. ONE_FOR_ONE supervised.
    pub fn spawn_tvm_raw_shared(
        &self,
        name: ActorName,
        wat_path: &str,
        budgets: girder_core::Budgets,
    ) -> wasmtime::Result<ActorRef> {
        let module = self.engine.load_module_wasmos(wat_path)?;
        let incarnation = self.fresh_incarnation();
        let (mailbox, rx) = Mailbox::new(budgets.mailbox_capacity as usize);
        let (signal, _cancel) = self.registry.register(name.clone(), incarnation, mailbox);
        let (mon_tx, _) = broadcast::channel(64);
        self.monitors
            .lock()
            .unwrap()
            .insert(name.clone(), mon_tx.clone());
        tokio::spawn(shared_raw_tvm::supervise_shared_raw_tvm(
            self.engine.clone(),
            module,
            self.tvm.clone(),
            name.clone(),
            budgets,
            self.registry.clone(),
            self.next_incarnation.clone(),
            mon_tx,
            self.control.clone(),
            signal,
            incarnation,
            rx,
        ));
        Ok(ActorRef { name, incarnation })
    }

    fn fresh_incarnation(&self) -> IncarnationId {
        // B3 (§5.2): opaque, non-sequential, **unique** — shared with the
        // restart path so every incarnation has the same property.
        mint_incarnation(&self.next_incarnation)
    }

    /// B3: compile a component once and address it by opaque
    /// `ModuleRef::CompiledId` thereafter (no re-passing/re-reading the path
    /// per spawn). Compile errors surface here (fail-fast).
    pub fn precompile(&self, path: &str) -> wasmtime::Result<ModuleRef> {
        // Phase 6.5.e Session F+ (2026-09-02): compile through
        // the wasmos-native path only. Every component-actor
        // flavor consumes the wasmos CompiledComponent.
        let engine_clone = self.engine.clone();
        let path_owned = path.to_string();
        let compiled = tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current()
                .block_on(async move { engine_clone.load_component_wasmos(&path_owned).await })
        })
        .map_err(|e| wasmtime::Error::msg(format!("load_component_wasmos: {e}")))?;
        let id = self.next_compiled.fetch_add(1, Ordering::Relaxed);
        self.compiled.lock().unwrap().insert(id, compiled);
        Ok(ModuleRef::CompiledId(id))
    }

    /// Spawn a turn-based component actor under `ONE_FOR_ONE` supervision
    /// (§8). The component is compiled/cached and load errors surface here
    /// (fail-fast); subsequent restarts reuse the persisted `SpawnSpec`.
    pub fn spawn(&self, spec: SpawnSpec) -> wasmtime::Result<ActorRef> {
        // §9 / A2: root caps are minted by the supervisor *per incarnation*
        // (re-derived from the persisted SpawnSpec on each restart). S12:
        // supervisors read the control *slot* per failure (#2e hot-swap).
        spawn_component(&self.spawn_ctx(), spec, self.control.clone())
    }

    /// The cloneable spawn-handle bundle (no control slot — passed separately),
    /// shared with the control-actor's `instantiate` path (#2g).
    fn spawn_ctx(&self) -> SpawnCtx {
        SpawnCtx {
            engine: self.engine.clone(),
            registry: self.registry.clone(),
            next_incarnation: self.next_incarnation.clone(),
            monitors: self.monitors.clone(),
            compiled: self.compiled.clone(),
            cap_mode: self.cap_mode,
            router_tx: self.router_tx.clone(),
            cap_table: self.cap_table.clone(),
            tvm: self.tvm.clone(),
        }
    }

    /// S12 #2g: register a named `SpawnSpec` template a control-actor can spawn
    /// from via `girder:host/ctl.instantiate`. The template's `name` is ignored
    /// (each instantiation supplies its own); everything else (module, budgets,
    /// grants, exec mode) is the blueprint. Lets the control plane *create*
    /// actors (e.g. a standby) without marshalling a full spec across WIT.
    pub fn register_template(&self, template: &str, spec: SpawnSpec) {
        self.templates
            .lock()
            .unwrap()
            .insert(template.to_string(), spec);
    }

    /// S12 #2a: cooperatively **stop** an actor — the runtime's first external
    /// actor-control primitive. Sets the binding's stop flag and closes its
    /// mailbox; the supervisor then ends the actor terminally with
    /// `FailureClass::SupervisorKilled` (never restarted — a stop is policy, not
    /// a fault). Returns whether the actor was registered. Cooperative: an actor
    /// mid-turn stops once the current turn returns; in-flight messages are
    /// dropped (§8.5). Works for every actor flavor (component, SIR, tvm).
    pub fn stop_actor(&self, name: &ActorName) -> bool {
        self.registry.request_stop(name)
    }

    /// Forcefully **kill** an actor — like [`Runtime::stop_actor`] but it does
    /// not wait for the current turn to return. Sets a cancel flag the
    /// component's epoch-deadline callback polls, so a CPU-bound actor traps at
    /// the next epoch tick and frees its core promptly (requires epoch
    /// preemption — the default). Terminal: never restarted. Returns whether the
    /// actor was registered. Use for portfolio losers / runaway compute.
    pub fn kill_actor(&self, name: &ActorName) -> bool {
        self.registry.request_kill(name)
    }

    /// S12 #2b: cooperatively **restart** an actor — cycle its incarnation (a
    /// fresh `IncarnationId`, a `Restarted` event observed by monitors) without
    /// terminating its supervisor. A deliberate restart, not a fault: it does
    /// not count against the restart limit and applies no backoff. Returns
    /// whether the actor was registered. This is the primitive the `girder:host`
    /// pass-through (#2b) exposes so a wasm control-actor can drive one-for-all.
    pub fn restart_actor(&self, name: &ActorName) -> bool {
        self.registry.request_restart(name)
    }

    /// S12 (spike S12 / D5): install a wasm **control-actor** (the
    /// `girder:control` world) that the *component* supervisor will consult for
    /// the restart-vs-escalate decision. Opt-in: until this is called the
    /// native restart limit governs (every pre-S12 path is unchanged). One
    /// control-actor per runtime, shared across all component actors ("the
    /// supervisor is a process", S12 D4); set it before `spawn`. `init_args`
    /// configures the policy (e.g. a restart-intensity limit).
    ///
    /// Governs every supervisor flavor (component, SIR, tvm). Since #2b the
    /// control-actor may also *drive* the host via `girder:host/ctl` (backed by
    /// [`RegistryDriver`] → `restart_actor`/`stop_actor`), e.g. one-for-all.
    /// If the actor requested a cadence via `host.set-timer` (#2f), the runtime
    /// drives its `tick` on that interval. Single-node, control-plane-only.
    pub async fn set_control_actor(&self, path: &str, init_args: &[u8]) -> wasmtime::Result<()> {
        // ADR-0029 Phase 6.5.e Session 4 (2026-09-02): the control-
        // actor runs on the wasmos-native path (`ControlActorInstance`
        // migrated to `wasmos_runtime_api::Instance` +
        // `Instance::call_export`). Load through the wasmos-side
        // compile cache; the wasmtime-side `load_component` is still
        // used by the other actor flavors (turn/loop/tvm) whose
        // migrations land in Sessions 5-6.
        let compiled = self
            .engine
            .load_component_wasmos(path)
            .await
            .map_err(|e| wasmtime::Error::msg(format!("load_component_wasmos: {e}")))?;
        let driver: Arc<dyn girder_wasmtime::ControlDriver> = Arc::new(RuntimeDriver {
            registry: self.registry.clone(),
            spawn_ctx: self.spawn_ctx(),
            templates: self.templates.clone(),
            // Weak so the control-actor can spawn governed actors without an
            // Arc cycle (control slot → instance → driver → … → control slot).
            control_weak: Arc::downgrade(&self.control),
        });
        let inst = girder_wasmtime::ControlActorInstance::spawn(
            &self.engine,
            &compiled,
            init_args,
            driver,
        )
        .await
        .map_err(|e| wasmtime::Error::msg(format!("ControlActorInstance::spawn: {e}")))?;
        // #2f: honor a proactive timer the control-actor requested during init.
        let timer_ms = inst.requested_timer();
        let handle = Arc::new(tokio::sync::Mutex::new(inst));
        *self.control.lock().unwrap() = Some(handle.clone());

        // Replace any prior timer (hot-swap): abort the old, start the new so at
        // most one runs and it always drives the current control-actor.
        let prev = self.control_timer.lock().unwrap().take();
        if let Some(jh) = prev {
            jh.abort();
        }
        let new_timer = timer_ms.map(|ms| {
            let h = handle.clone();
            let period = std::time::Duration::from_millis(ms.max(1) as u64);
            tokio::spawn(async move {
                let mut iv = tokio::time::interval(period);
                iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    iv.tick().await;
                    // Stop the timer if the control-actor's tick traps.
                    if h.lock().await.tick().await.is_err() {
                        break;
                    }
                }
            })
        });
        *self.control_timer.lock().unwrap() = new_timer;
        Ok(())
    }

    /// Subscribe to an actor's supervision events (`Restarted`/`Down`, §5.3,
    /// §8). Subscribe right after `spawn` to avoid missing early events.
    pub fn monitor(&self, name: &ActorName) -> Option<broadcast::Receiver<MonitorEvent>> {
        self.monitors
            .lock()
            .unwrap()
            .get(name)
            .map(|t| t.subscribe())
    }

    /// Current live reference for a name (§5.2).
    pub fn actor_ref(&self, name: &ActorName) -> Option<ActorRef> {
        self.registry.current_ref(name)
    }

    fn synthetic_source() -> ActorRef {
        ActorRef {
            name: ActorName::new("<runtime>"),
            incarnation: IncarnationId(0),
        }
    }

    fn build_message(
        &self,
        destination: ActorName,
        correlation: Option<CorrelationId>,
        message_type: &str,
        payload: Vec<u8>,
    ) -> Message {
        Message {
            source: Self::synthetic_source(),
            destination,
            correlation,
            message_type: message_type.to_string(),
            payload,
            metadata: Vec::new(),
            timestamp_nanos: 0, // host clock arrives with observability (§14)
            lane: Lane::Request,
        }
    }

    /// Request/reply. Host-correlated; resolves when the actor returns its
    /// reply bytes.
    pub async fn call(
        &self,
        name: &ActorName,
        message_type: &str,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, CallError> {
        let outbox = self.registry.outbox(name).map_err(map_send)?;
        let (reply_tx, rx) = oneshot::channel();
        let env = Envelope {
            message: self.build_message(
                name.clone(),
                Some(CorrelationId(0)),
                message_type,
                payload,
            ),
            reply: Some(reply_tx),
        };
        mailbox::send_envelope(&outbox, env).map_err(map_send)?;
        rx.await.map_err(|_| CallError::Cancelled)?
    }

    /// Request/reply via a captured reference; a stale ref is rejected (§5.3).
    pub async fn call_ref(
        &self,
        actor: &ActorRef,
        message_type: &str,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, CallError> {
        let outbox = self.registry.outbox_for_ref(actor).map_err(map_send)?;
        let (reply_tx, rx) = oneshot::channel();
        let env = Envelope {
            message: self.build_message(
                actor.name.clone(),
                Some(CorrelationId(0)),
                message_type,
                payload,
            ),
            reply: Some(reply_tx),
        };
        mailbox::send_envelope(&outbox, env).map_err(map_send)?;
        rx.await.map_err(|_| CallError::Cancelled)?
    }

    /// Fire-and-forget on the request lane (§6.5), non-blocking.
    pub fn send(
        &self,
        name: &ActorName,
        message_type: &str,
        payload: Vec<u8>,
    ) -> Result<(), SendError> {
        let outbox = self.registry.outbox(name)?;
        let env = Envelope {
            message: self.build_message(name.clone(), None, message_type, payload),
            reply: None,
        };
        mailbox::send_envelope(&outbox, env)
    }
}

fn map_send(e: SendError) -> CallError {
    match e {
        SendError::MailboxFull => CallError::MailboxFull,
        SendError::NoSuchActor => CallError::NoSuchActor,
        SendError::StaleReference => CallError::StaleReference,
    }
}

/// SplitMix64 — a bijection on u64 (so a unique input stays unique) that
/// scrambles a sequential counter into an opaque, non-guessable id (B3/§5.2).
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// B3 (§5.2): mint an opaque, non-sequential, unique [`IncarnationId`] from a
/// monotonic counter, run through `splitmix64` (a bijection — uniqueness is
/// preserved, sequentiality hidden). Shared by spawn ([`Runtime::fresh_incarnation`])
/// and restart (`supervisor::rebind`) so **every** incarnation is opaque, not
/// just the first. UUIDv7 is deliberately *not* used — it would add a crate
/// dependency for time-ordering, a property §5.2 does not require (opaque +
/// unique is what matters).
pub(crate) fn mint_incarnation(counter: &AtomicU64) -> IncarnationId {
    let n = counter.fetch_add(1, Ordering::Relaxed);
    let lo = splitmix64(n);
    let hi = splitmix64(n ^ 0x9E37_79B9_7F4A_7C15);
    IncarnationId(((hi as u128) << 64) | (lo as u128))
}

/// C1: a fresh opaque `NodeId`. A process-wide counter through `splitmix64`
/// → unique per `Runtime` in this process (enough for phase-1 in-process
/// loopback; cross-process node identity is a phase-2/TCP concern).
fn fresh_node_id() -> NodeId {
    static NODE_SEQ: AtomicU64 = AtomicU64::new(1);
    let n = NODE_SEQ.fetch_add(1, Ordering::Relaxed);
    let lo = splitmix64(n);
    let hi = splitmix64(n ^ 0xD1B5_4A32_D192_ED03);
    NodeId(((hi as u128) << 64) | (lo as u128))
}

/// Services guest-initiated `call`s (§9). One sub-task per request so a slow
/// callee never stalls routing. Capability enforcement already happened
/// host-side (`HostState::call`) before the request reached this point.
async fn router_task(
    registry: Arc<Registry>,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<girder_wasmtime::RouteRequest>,
) {
    use girder_wasmtime::RouteFail;
    while let Some(req) = rx.recv().await {
        let registry = registry.clone();
        tokio::spawn(async move {
            let (rtx, rrx) = oneshot::channel();
            let to = ActorName::new(req.to);
            let env = Envelope {
                message: Message {
                    source: ActorRef {
                        name: ActorName::new("<guest-call>"),
                        incarnation: IncarnationId(0),
                    },
                    destination: to.clone(),
                    correlation: Some(CorrelationId(0)),
                    message_type: req.message_type,
                    payload: req.payload,
                    metadata: Vec::new(),
                    timestamp_nanos: 0,
                    lane: Lane::Request,
                },
                reply: Some(rtx),
            };
            let outcome = match registry.outbox(&to) {
                Err(_) => Err(RouteFail::NoSuchActor),
                Ok(outbox) => match mailbox::send_envelope(&outbox, env) {
                    Err(SendError::MailboxFull) => Err(RouteFail::MailboxFull),
                    Err(_) => Err(RouteFail::NoSuchActor),
                    Ok(()) => match rrx.await {
                        Ok(Ok(bytes)) => Ok(bytes),
                        Ok(Err(ce)) => Err(RouteFail::CalleeFailed(format!("{ce}"))),
                        Err(_) => Err(RouteFail::Cancelled),
                    },
                },
            };
            let _ = req.reply.send(outcome);
        });
    }
}
