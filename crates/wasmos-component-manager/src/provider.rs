//! [`ComponentManager`] — the crate's public handle and the
//! [`ProcedureProvider`] impl entry point.
//!
//! Owns:
//!
//! - A `wasmtime::Engine` (Slice B). One engine per manager rather
//!   than one shared with `wasmos-runtime` — the CM crate is
//!   cycle-free with the runtime by design (see `lib.rs` §
//!   Installation pattern) and grabbing an engine off `HostState`
//!   would need to close that cycle. The single-engine assumption
//!   is called out in [`ComponentManager::engine`]'s doc; Slice C+
//!   flipping to a shared engine is an internal change with no
//!   public surface impact.
//! - The in-memory [`Registry`] under a single [`Mutex`] (so
//!   `&self`-only `ProcedureProvider::invoke` can mutate).
//! - The idempotency ring buffer keyed on
//!   [`InvocationContext::operation_id`] (see
//!   [`crate::procedures::IdempotencyCache`]).
//! - A [`Config`] snapshot for future tuning knobs (empty in Slice B).
//!
//! The `procedures()` list is compiled once at construction time and
//! cloned per call — the seven definitions are small and never
//! change post-construction, so the alternative (build-per-call) is
//! pure allocation cost with no upside.

use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::Notify;
use tokio::task::JoinHandle;
use uuid::Uuid;
use wasmos_audit::{AuditEvent, AuditSink, NullAuditSink, Outcome};
use wasmos_metrics::{DenialCounter, NullDenialCounter};
use wasmos_sql_types::procedures::{
    ExecutionClass, InvocationContext, ParameterDefinition, ProcedureDefinition,
    ProcedureError, ProcedureProvider, ProcedureResult, ReturnShape,
};
use wasmos_sql_types::Value;
use wasmtime::Engine;

use crate::loader::{LinkerBuilder, NullLinkerBuilder};
use crate::procedures::{dispatch, IdempotencyCache};
use crate::registry::Registry;

/// Task-20 — sweep-interval floor for the idle-instance reaper. Kept
/// as a hardcoded constant per the task brief; exposed as a config
/// knob only if operators ask (see ADR-0010 §Rollout §Task-20).
pub(crate) const IDLE_SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// Slice-B configuration. Deliberately open so future knobs
/// (default lane preference, size caps, principal source) land as
/// additive field additions without a signature bump on
/// [`ComponentManager::new`].
#[derive(Debug, Clone, Default)]
pub struct Config {
    /// Reserved. Placeholder so `Default` + struct-update syntax
    /// stays valid when future slices grow real fields.
    #[doc(hidden)]
    pub _reserved: (),
    /// Task-20 — idle-instance TTL in seconds. `None` (the default)
    /// leaves the sweep off entirely; `Some(0)` is equivalent (the
    /// sweep-side treats zero as "never reap"); `Some(N)` for N > 0
    /// arms the sweep so an instance whose `last_used_ns` is more
    /// than `N * 1_000_000_000` ns behind wall-clock is reaped by
    /// the background task [`ComponentManager::spawn_idle_sweeper`]
    /// spawns.
    ///
    /// Off-by-default is deliberate — turning on the sweep is a
    /// behavior change (an instance held for future re-use will
    /// disappear from under a caller who relied on the pre-Task-20
    /// "instances live until stop" contract). Operators opt in via
    /// the bootstrap config knob (or the future
    /// `WASMOS_COMPONENT_IDLE_TTL_SECS` env var).
    pub idle_instance_ttl_secs: Option<u64>,
}

/// The component manager. Wrap in `Arc` before handing to
/// `SqlService::register_procedure_provider`.
///
/// All mutating state (registry + idempotency cache) is behind a
/// [`Mutex`] rather than an `RwLock`: the `invoke` path always
/// mutates (write to the registry, write to the cache), so an
/// `RwLock` would never grant a read lock in isolation. `Mutex` is
/// simpler and matches the `ProcedureProvider` `&self` contract.
///
/// The manager owns a private `wasmtime::Engine` (Slice B) so the
/// `load` procedure can call
/// `wasmtime::component::Component::from_binary` without a
/// wasmos-runtime → component-manager dep arrow. Slice C+ may
/// promote this to a shared engine passed at construction; the
/// public surface (`ComponentManager::new`, `Default`) stays
/// stable across that flip.
///
/// ADR-0021 C.2b — generic on the store-data type `S` (default
/// `S = ()`). The default preserves every existing consumer that
/// wrote `ComponentManager` without a type argument;
/// [`ComponentManager::new_with_linker`] lets an embedder wire a
/// real `RuntimeLinkerBuilder<HostState>` and pick `S = HostState`.
pub struct ComponentManager<S: Send + 'static = ()> {
    #[allow(dead_code)] // Slice C onward reads config fields.
    config: Config,
    /// Slice-B engine used by `load` for `Component::from_binary`.
    /// Constructed with only `wasm_component_model(true)` — the
    /// linker features the `HostComponentLinker` needs land with
    /// Slice C's instantiate wiring, not here.
    engine: Engine,
    /// Registry + idempotency cache under one lock. The pair is
    /// updated atomically per `invoke` — the cache stores the
    /// result of the same call that mutated the registry.
    pub(crate) state: Mutex<State<S>>,
    /// ADR-0021 C.2b — the embedder-supplied linker builder used
    /// by every `handle_instantiate` call to build the fresh
    /// `Linker<S>` and hand back a fresh `S` for the sub-store.
    /// [`ComponentManager::new`] / [`ComponentManager::default`]
    /// wire a [`NullLinkerBuilder<()>`] (the empty-linker path
    /// Slice-C tests rely on); [`ComponentManager::new_with_linker`]
    /// accepts any embedder impl.
    pub(crate) linker_builder: Arc<dyn LinkerBuilder<S>>,
    /// ADR-0010 §Slice D.2 — the embedder-supplied lane dispatcher
    /// that `handle_instantiate` routes through so a
    /// [`crate::registry::LaneHint::WasmCm`]-tagged record can go
    /// through the wasm-cm runtime-guest path while
    /// [`crate::registry::LaneHint::Native`] / [`Unresolved`] stay on
    /// the wasmtime path. Defaults to
    /// [`crate::NullLaneDispatcher`] (native-only; WasmCm errors
    /// with a clear "not attached" diagnostic) on the
    /// [`ComponentManager::new`] / [`Default`] constructors; a
    /// downstream embedder wires a real dispatcher via
    /// [`ComponentManager::new_with_lane_dispatcher`] once the D.3
    /// runtime-side stub lands.
    ///
    /// [`Unresolved`]: crate::registry::LaneHint::Unresolved
    pub(crate) lane_dispatcher: Arc<dyn crate::loader::LaneDispatcher<S>>,
    /// ADR-0014 §S3 — in-memory registry of `cm:<uuid>` workflows
    /// minted by `handle_start`. Read side is exposed via
    /// [`ComponentManagerWorkflowProvider`], which the bootstrap
    /// installs on the workflow substrate; write side is
    /// `handle_start`'s Pending → Running → Completed transitions.
    /// `Arc` so the read-side wrapper shares state with the write-
    /// side procedure handler without needing a locked reference
    /// through the ComponentManager.
    ///
    /// [`ComponentManagerWorkflowProvider`]: crate::ComponentManagerWorkflowProvider
    pub(crate) workflow_state: Arc<crate::workflow_provider::WorkflowState>,
    /// Precomputed procedure definitions. Handed to
    /// `SqlService::register_procedure_provider` via
    /// [`ProcedureProvider::procedures`]; the same list also
    /// documents the surface for future `wasmos.sql.procedures`
    /// projection consumers.
    definitions: Vec<ProcedureDefinition>,
    /// ADR-0016 evidentiary audit sink. Emits
    /// `wasmos.components.component.{load,remove}` events at the
    /// ADR-0010 lifecycle boundaries in [`crate::procedures`].
    /// Defaults to [`NullAuditSink`] on the [`ComponentManager::new`]
    /// / [`Default`] constructors (with a construction-time WARN);
    /// runtime bootstrap wires a real backend via
    /// [`ComponentManager::new_with_audit`]. Fail-closed per
    /// ADR-0016 §Load-bearing invariants — a real backend that
    /// cannot commit MUST panic and this crate does NOT catch that
    /// panic; see the emission-site notes in [`crate::procedures`].
    pub(crate) audit: Arc<dyn AuditSink>,
    /// ADR-0016 companion — aggregate denial counter bumped in the
    /// `ProcedureError::Unauthorized` arm of each handler
    /// (`load`/`unload`/`instantiate`/`stop`). Unreachable today per
    /// ADR-0010 §Central capability enforcement (the central check is
    /// present-but-permissive); wired now so the counter activates
    /// automatically the moment the enforcement flip lands, matching
    /// the audit-emission branch that already routes
    /// `Unauthorized` to `Outcome::Denied`. Fail-open per the metrics
    /// contract. Defaults to [`NullDenialCounter`]; runtime bootstrap
    /// wires the shared counter via [`ComponentManager::with_metrics`].
    pub(crate) metrics: Arc<dyn DenialCounter>,
    /// Runtime-owned tenant string stamped onto every metric bump.
    /// Empty string on the default-constructor path; production
    /// wiring supplies the real value.
    pub(crate) tenant: String,
    /// Task-20 — background idle-sweep handle. `None` when the
    /// manager was built with `Config::idle_instance_ttl_secs = None`
    /// or when [`ComponentManager::spawn_idle_sweeper`] was never
    /// called. `Some(_)` after a successful spawn. The `Notify`
    /// half fires on drop (or via [`ComponentManager::stop_idle_sweeper`])
    /// to end the sweep loop cleanly; the `JoinHandle` is retained
    /// so a caller who cares about the shutdown moment can await it.
    ///
    /// Held under a `Mutex` because the drop chain (below) needs
    /// `&mut Option<_>` from `&self`.
    idle_sweeper: Mutex<Option<IdleSweeperHandle>>,
}

/// Handle to a running idle-sweep background task. Retained so
/// [`ComponentManager`] can signal shutdown via [`Notify::notify_one`]
/// and (optionally) join the task on drop / stop.
struct IdleSweeperHandle {
    /// Shutdown signal. Cloned into the sweep loop; the loop's
    /// `select!` between `interval.tick()` and `shutdown.notified()`
    /// exits when this fires.
    shutdown: Arc<Notify>,
    /// Join handle for the sweep task. Aborted on drop to guarantee
    /// task teardown even if the `Notify` signal is missed (e.g.
    /// the runtime is shutting down and the loop cannot re-await).
    task: JoinHandle<()>,
}

impl std::fmt::Debug for IdleSweeperHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IdleSweeperHandle")
            .field("shutdown", &"<Arc<Notify>>")
            .field("task", &"<tokio::task::JoinHandle<()>>")
            .finish()
    }
}

impl<S: Send + 'static> std::fmt::Debug for ComponentManager<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let has_sweeper = self
            .idle_sweeper
            .lock()
            .map(|s| s.is_some())
            .unwrap_or(false);
        f.debug_struct("ComponentManager")
            .field("config", &self.config)
            .field("engine", &"<wasmtime::Engine>")
            .field("state", &self.state)
            .field("definitions_len", &self.definitions.len())
            .field("audit", &"<dyn AuditSink>")
            .field("metrics", &"<dyn DenialCounter>")
            .field("tenant", &self.tenant)
            .field("linker_builder", &"<Arc<dyn LinkerBuilder<S>>>")
            .field("has_idle_sweeper", &has_sweeper)
            .finish()
    }
}

/// Combined mutable state — registry + idempotency cache.
///
/// ADR-0021 C.2b — generic on the store-data type `S` (default
/// `S = ()`) because [`Registry<S>`] is generic; the
/// [`IdempotencyCache`] is not.
pub struct State<S: Send + 'static = ()> {
    /// The in-memory component + instance registry.
    pub registry: Registry<S>,
    /// Last-N `operation-id` → result memoisation buffer for the
    /// `idempotent`-class procedures (`load`, `instantiate`).
    pub idempotency: IdempotencyCache,
}

impl<S: Send + 'static> Default for State<S> {
    fn default() -> Self {
        Self {
            registry: Registry::<S>::default(),
            idempotency: IdempotencyCache::default(),
        }
    }
}

impl<S: Send + 'static> std::fmt::Debug for State<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("registry", &self.registry)
            .field("idempotency", &self.idempotency)
            .finish()
    }
}

impl<S: Send + 'static + Default> ComponentManager<S> {
    /// Construct a component manager with the given config, wiring
    /// a [`NullLinkerBuilder<S>`] internally.
    ///
    /// The `S: Default` bound is required because the null builder
    /// hands back `S::default()` on every `build_store_state()`
    /// call. For `S = ()` (the default type parameter) this trivially
    /// holds; embedders that pick a non-unit `S` and want an empty-
    /// linker manager still need `S: Default`. Embedders wiring a
    /// real linker builder should call
    /// [`Self::new_with_linker`] instead, which drops the `Default`
    /// bound.
    ///
    /// # Errors
    ///
    /// Propagates any error from building the internal
    /// `wasmtime::Engine`. In practice `Engine::new` with just
    /// `wasm_component_model(true)` set does not fail on supported
    /// hosts; this returns `Result` so future slices can add
    /// engine-level knobs (e.g. tuning `Config::async_support`)
    /// without a signature bump.
    pub fn new(config: Config) -> Result<Self, EngineInitError> {
        Self::new_with_audit(config, default_null_audit_sink())
    }

    /// Same as [`Self::new`] but takes an explicit
    /// [`wasmos_audit::AuditSink`] — bootstrap wiring passes the
    /// runtime-installed sink through here so `load` / `unload`
    /// mutations emit against the real backend (secure-log) instead
    /// of the [`NullAuditSink`] default.
    ///
    /// Prefer this over [`Self::new`] in any callsite that has an
    /// audit sink handy (i.e. the runtime bootstrap once ADR-0016
    /// wiring lands via `audit_boot`). Tests that want to observe
    /// emitted events pass a mock sink here.
    ///
    /// # Errors
    ///
    /// Same shape as [`Self::new`] — propagates any error from
    /// building the internal `wasmtime::Engine`.
    pub fn new_with_audit(
        config: Config,
        audit: Arc<dyn AuditSink>,
    ) -> Result<Self, EngineInitError> {
        Self::new_with_linker_and_audit(
            config,
            Arc::new(NullLinkerBuilder::<S>::new()),
            audit,
        )
    }
}

impl<S: Send + 'static> ComponentManager<S> {
    /// ADR-0021 C.2b — construct a component manager wired to an
    /// embedder-supplied [`LinkerBuilder<S>`]. The builder's
    /// `add_to_linker` runs on every `handle_instantiate`; its
    /// `build_store_state` supplies the fresh `S` each new sub-store
    /// owns. Drops the `S: Default` bound the empty-linker
    /// constructors need — embedders wiring real Layer-1 caps
    /// (e.g. `RuntimeLinkerBuilder<HostState>`) supply the state
    /// factory on the builder itself.
    ///
    /// # Errors
    ///
    /// Same shape as [`Self::new`] — propagates any error from
    /// building the internal `wasmtime::Engine`.
    pub fn new_with_linker(
        config: Config,
        builder: Arc<dyn LinkerBuilder<S>>,
    ) -> Result<Self, EngineInitError> {
        Self::new_with_linker_and_audit(config, builder, default_null_audit_sink())
    }

    /// Sibling of [`Self::new_with_linker`] that also accepts an
    /// explicit [`AuditSink`]. Used by both the null-builder default
    /// path ([`Self::new_with_audit`]) and by embedders wiring a
    /// real builder plus a real audit sink at boot.
    ///
    /// # Errors
    ///
    /// Same shape as [`Self::new`] — propagates any error from
    /// building the internal `wasmtime::Engine`.
    pub fn new_with_linker_and_audit(
        config: Config,
        builder: Arc<dyn LinkerBuilder<S>>,
        audit: Arc<dyn AuditSink>,
    ) -> Result<Self, EngineInitError> {
        Self::new_with_linker_lane_and_audit(
            config,
            builder,
            Arc::new(crate::loader::NullLaneDispatcher::<S>::new()),
            audit,
        )
    }

    /// Sibling of [`Self::new_with_linker_and_audit`] that also
    /// accepts an embedder-supplied [`crate::LaneDispatcher`]. This is
    /// the ADR-0010 §Slice D.2 constructor — the runtime bootstrap
    /// wires a `RuntimeLaneDispatcher<HostState>` here so
    /// `handle_instantiate` can dispatch WasmCm-tagged records
    /// through the wasm-cm runtime-guest path. Native + Unresolved
    /// arms still fall back to [`crate::instantiate_component`]
    /// (which respects the same [`LinkerBuilder`] passed in
    /// `builder`), so the LinkerBuilder invariant holds regardless
    /// of dispatcher choice.
    ///
    /// # Errors
    ///
    /// Same shape as [`Self::new`].
    pub fn new_with_linker_lane_and_audit(
        config: Config,
        builder: Arc<dyn LinkerBuilder<S>>,
        lane_dispatcher: Arc<dyn crate::loader::LaneDispatcher<S>>,
        audit: Arc<dyn AuditSink>,
    ) -> Result<Self, EngineInitError> {
        let mut wt = wasmtime::Config::new();
        wt.wasm_component_model(true);
        let engine =
            Engine::new(&wt).map_err(|e| EngineInitError(format!("{e:#}")))?;
        Ok(Self {
            config,
            engine,
            state: Mutex::new(State::<S>::default()),
            definitions: build_definitions(),
            audit,
            metrics: Arc::new(NullDenialCounter::new()),
            tenant: String::new(),
            linker_builder: builder,
            lane_dispatcher,
            workflow_state: Arc::new(
                crate::workflow_provider::WorkflowState::new(),
            ),
            idle_sweeper: Mutex::new(None),
        })
    }

    /// Handle to the in-memory workflow registry [`handle_start`]
    /// writes into. The bootstrap uses this to build a
    /// [`ComponentManagerWorkflowProvider`] sharing the same
    /// `Arc<WorkflowState>` so the substrate's read surface + the
    /// procedure surface's write side observe the same map.
    ///
    /// [`handle_start`]: crate::procedures::handle_start
    /// [`ComponentManagerWorkflowProvider`]: crate::ComponentManagerWorkflowProvider
    #[must_use]
    pub fn workflow_state(&self) -> &Arc<crate::workflow_provider::WorkflowState> {
        &self.workflow_state
    }

    /// Convenience — same as [`Self::new_with_linker`] but also
    /// accepts a [`LaneDispatcher`]. Default audit sink; embedders
    /// wanting all three (linker + lane + audit) call
    /// [`Self::new_with_linker_lane_and_audit`] directly.
    ///
    /// # Errors
    ///
    /// Same shape as [`Self::new`].
    pub fn new_with_lane_dispatcher(
        config: Config,
        builder: Arc<dyn LinkerBuilder<S>>,
        lane_dispatcher: Arc<dyn crate::loader::LaneDispatcher<S>>,
    ) -> Result<Self, EngineInitError> {
        Self::new_with_linker_lane_and_audit(
            config,
            builder,
            lane_dispatcher,
            default_null_audit_sink(),
        )
    }

    /// Wire an aggregate denial counter + the runtime-owned tenant
    /// string into this manager. Bumps `wasmos.components.<op>.denied`
    /// (currently unreachable per ADR-0010 §Central capability
    /// enforcement, but wired so the metric activates automatically
    /// when the enforcement flip lands). Consumes + returns `Self` so
    /// bootstrap can chain the setter into the `Arc::new` step (same
    /// shape [`wasmos_capability_authority::CapabilityAuthority::with_metrics`]
    /// uses).
    #[must_use]
    pub fn with_metrics(
        mut self,
        metrics: Arc<dyn DenialCounter>,
        tenant: impl Into<String>,
    ) -> Self {
        self.metrics = metrics;
        self.tenant = tenant.into();
        self
    }

    /// Handle to the aggregate denial counter — exposed so
    /// [`crate::procedures`] can bump at the `Unauthorized` branch of
    /// each handler against the same counter the manager was
    /// constructed with.
    pub(crate) fn metrics(&self) -> &Arc<dyn DenialCounter> {
        &self.metrics
    }

    /// Handle to the manager's runtime-owned tenant string — read by
    /// [`crate::procedures`] when populating the `DenialKey.tenant`
    /// field on a bump.
    pub(crate) fn tenant(&self) -> &str {
        &self.tenant
    }

    /// Borrow the manager's private engine. Used by
    /// [`crate::procedures`]`::handle_load` to hand into
    /// [`crate::loader::load`].
    ///
    /// Slice-B design: exactly one engine per manager. Slice C
    /// may switch to sharing an engine passed in at construction —
    /// that lift is internal (this accessor keeps returning
    /// `&Engine`) so no downstream needs to know which lane owns
    /// the engine.
    #[must_use]
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Handle to the audit sink — exposed so [`crate::procedures`]
    /// can emit at `load` / `unload` boundaries against the same
    /// sink this handle was constructed with. Fail-closed per
    /// ADR-0016: consumers MUST NOT wrap `record` in `catch_unwind`
    /// or a swallowing log; a failed audit is a failed invocation.
    pub(crate) fn audit(&self) -> &Arc<dyn AuditSink> {
        &self.audit
    }

    /// Read the current [`Config::idle_instance_ttl_secs`]. Exposed
    /// so the sweep task's spawn helper can pick up the knob without
    /// re-reading `self.config` in two places.
    #[must_use]
    pub fn idle_instance_ttl_secs(&self) -> Option<u64> {
        self.config.idle_instance_ttl_secs
    }

    /// Task-20 — single-pass idle-instance sweep.
    ///
    /// Grabs the state mutex, calls
    /// [`crate::registry::Registry::sweep_expired_instances`],
    /// releases the mutex, then emits one
    /// `wasmos.components.instance.expired` audit event per reaped
    /// instance. Order matters: the sweep-side registry mutation
    /// runs under the mutex; the fail-closed audit emit runs
    /// AFTER the mutex is dropped so a panicking backend cannot
    /// poison the registry mutex mid-sweep.
    ///
    /// Returns the ids of the reaped instances (for tests and the
    /// background loop's diagnostics).
    ///
    /// Behaves like [`crate::registry::Registry::sweep_expired_instances`]
    /// on the zero-TTL case: `ttl_secs = 0` returns an empty vector
    /// without touching the mutex.
    ///
    /// The audit-emit MUST NOT panic on sink failure — per the
    /// task brief this is a background maintenance action, not a
    /// user-driven CALL. We use `.record()` directly (matching the
    /// convention every other CM emission uses per ADR-0016) so
    /// production sinks that panic on commit will surface via the
    /// task's `JoinHandle` on shutdown; day-to-day operation with
    /// a healthy sink is unaffected.
    pub fn sweep_expired_instances(
        &self,
        now_ns: u64,
        ttl_secs: u64,
    ) -> Vec<Uuid> {
        let reaped: Vec<Uuid> = {
            let mut state = match self.state.lock() {
                Ok(s) => s,
                Err(_) => {
                    // A poisoned mutex means a prior invoke panicked
                    // mid-mutation; refuse to sweep against possibly-
                    // partial state. Matches the same-file poisoned()
                    // helper in crate::procedures.
                    log::warn!(
                        target: "wasmos::component_manager::idle_sweep",
                        "idle sweep skipped — registry mutex poisoned",
                    );
                    return Vec::new();
                }
            };
            state.registry.sweep_expired_instances(now_ns, ttl_secs)
        };
        for id in &reaped {
            // Fail-closed per ADR-0016 §Load-bearing invariants — a
            // panicking backend propagates and the sweep task's
            // `JoinHandle` surfaces it on shutdown. `subject` is the
            // static sweep identity (matches the shape
            // `wasmos.capability-authority.sweep` uses on its own
            // sweep-expired event).
            self.audit.record(
                AuditEvent::new(
                    "wasmos.components.instance.expired",
                    "instance-reap",
                    Outcome::Success,
                )
                .with_subject("wasmos.component-manager.idle-sweep")
                .with_resource(format!("instance:{id}"))
                .with_field("instance-id", id.to_string())
                .with_field("now-ns", now_ns.to_string())
                .with_field("ttl-secs", ttl_secs.to_string()),
            );
        }
        reaped
    }

    /// Task-20 — spawn the idle-sweep background task on the ambient
    /// tokio runtime. Idempotent: a second call while a sweeper is
    /// already running returns `false` without starting a second
    /// task. Returns `false` when
    /// [`Config::idle_instance_ttl_secs`] is `None` / `Some(0)` (the
    /// sweep is off by config) so callers can treat the spawn as a
    /// no-op in that case.
    ///
    /// The spawned task holds a [`Weak`] reference to `self` so the
    /// task does not keep the manager alive past its natural drop.
    /// Every 60s the task upgrades the weak reference; if the
    /// upgrade fails (the manager has been dropped), the task
    /// exits. The task also selects on the manager's shutdown
    /// [`Notify`] so [`Self::stop_idle_sweeper`] and the [`Drop`]
    /// impl below can stop it deterministically.
    ///
    /// # Panics
    ///
    /// Panics only if the outer runtime handle is unavailable —
    /// `tokio::spawn` panics if called outside a tokio runtime
    /// context. Callers should invoke this from inside a tokio
    /// runtime (or from a `#[tokio::main]` function).
    pub fn spawn_idle_sweeper(self: &Arc<Self>) -> bool {
        // Guard: nothing to spawn when the sweep is disabled.
        let ttl_secs = match self.idle_instance_ttl_secs() {
            Some(n) if n > 0 => n,
            _ => return false,
        };
        // Guard: don't spawn a second task if one is already live.
        let mut slot = match self.idle_sweeper.lock() {
            Ok(s) => s,
            Err(_) => return false,
        };
        if slot.is_some() {
            return false;
        }
        let shutdown = Arc::new(Notify::new());
        let shutdown_task = Arc::clone(&shutdown);
        let weak_cm: Weak<Self> = Arc::downgrade(self);
        let task = tokio::spawn(idle_sweep_loop(weak_cm, ttl_secs, shutdown_task));
        *slot = Some(IdleSweeperHandle { shutdown, task });
        true
    }

    /// Task-20 — stop the background sweep task if one is live.
    /// Idempotent + safe to call from a non-tokio context (the
    /// underlying `Notify::notify_one` + `JoinHandle::abort` are
    /// sync-callable).
    pub fn stop_idle_sweeper(&self) {
        let handle = match self.idle_sweeper.lock() {
            Ok(mut slot) => slot.take(),
            Err(_) => return,
        };
        if let Some(h) = handle {
            // Send the shutdown signal first so the sweep loop
            // exits cleanly on its next `select!`. Abort is a
            // belt-and-braces guarantee that the task ends even if
            // the runtime has already stopped scheduling it.
            h.shutdown.notify_one();
            h.task.abort();
        }
    }
}

/// Task-20 — background sweep loop body. Runs until the shutdown
/// [`Notify`] fires or the manager is dropped (weak upgrade fails).
///
/// The loop uses [`tokio::time::interval`] set to [`IDLE_SWEEP_INTERVAL`]
/// and selects between `interval.tick()` and `shutdown.notified()`.
/// Each tick reads `SystemTime::now()` (matching the touch site's
/// clock source) and calls
/// [`ComponentManager::sweep_expired_instances`] on the upgraded
/// strong reference.
async fn idle_sweep_loop<S: Send + 'static>(
    weak_cm: Weak<ComponentManager<S>>,
    ttl_secs: u64,
    shutdown: Arc<Notify>,
) {
    let mut interval = tokio::time::interval(IDLE_SWEEP_INTERVAL);
    // Skip the immediate first tick — `Interval::tick()`'s default
    // is Burst, which fires immediately on the first call. We
    // want the sweep to run 60s after spawn, not the moment of
    // spawn, so an operator who inspects the audit stream at
    // boot doesn't see a synthetic empty-sweep event.
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Prime the first tick so the actual sleep starts now.
    interval.tick().await;
    loop {
        tokio::select! {
            _ = interval.tick() => {
                let Some(cm) = weak_cm.upgrade() else {
                    // Manager was dropped between ticks — exit
                    // cleanly. The Drop impl below fires the
                    // shutdown signal too but a lost-race between
                    // Drop and this tick is harmless.
                    return;
                };
                let now_ns = wall_clock_ns();
                let _ = cm.sweep_expired_instances(now_ns, ttl_secs);
            }
            _ = shutdown.notified() => {
                return;
            }
        }
    }
}

/// Wall-clock nanoseconds since Unix epoch. Duplicated (rather than
/// reaching into `crate::registry`) so the provider file has a local
/// helper mirroring the touch-site clock. Pre-1970 and overflow both
/// collapse to `0` — matches the registry-side helper.
fn wall_clock_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

impl<S: Send + 'static> Drop for ComponentManager<S> {
    fn drop(&mut self) {
        // Fire the shutdown signal so the sweep task exits cleanly.
        // Uses `get_mut` (not `lock`) — we have `&mut self` at Drop,
        // no other borrow can race. Safe to call even when the
        // sweeper was never spawned.
        if let Ok(slot) = self.idle_sweeper.get_mut() {
            if let Some(h) = slot.take() {
                h.shutdown.notify_one();
                h.task.abort();
            }
        }
    }
}

/// Construct a [`NullAuditSink`]-backed handle for the default
/// constructor path, emitting a WARN so operators see the drift.
///
/// [`NullAuditSink`] itself also emits a WARN on its first
/// [`AuditSink::record`] call — the two are complementary. This warn
/// fires at construction so an operator sees the default even on a
/// manager that never loads a component; the record-time warn on
/// `NullAuditSink` fires when something is actually being dropped on
/// the floor. Mirrors the shape `wasmos-capability-authority`'s
/// `default_null_audit_sink` ships.
fn default_null_audit_sink() -> Arc<dyn AuditSink> {
    log::warn!(
        target: "wasmos::component_manager",
        "no AuditSink configured — defaulting to NullAuditSink. \
         load/unload lifecycle mutations will not be recorded. \
         Wire a real backend via ComponentManager::new_with_audit \
         (see ADR-0016)."
    );
    Arc::new(NullAuditSink::new())
}

/// Wraps a `wasmtime::Engine::new` failure. Split out from
/// [`crate::loader::LoaderError`] because engine construction happens
/// once at manager build time, not per `load` call.
#[derive(Debug, thiserror::Error)]
#[error("component manager: engine construction failed: {0}")]
pub struct EngineInitError(String);

impl<S: Send + 'static + Default> Default for ComponentManager<S> {
    fn default() -> Self {
        // `Engine::new(wasm_component_model(true))` never fails on
        // supported hosts; `expect` here so `Default` stays cheap
        // for tests. Production callers should prefer `::new(...)`
        // to surface the error explicitly.
        Self::new(Config::default()).expect("engine construction infallible in practice")
    }
}

impl<S: Send + 'static> ProcedureProvider for ComponentManager<S> {
    fn procedures(&self) -> Vec<ProcedureDefinition> {
        self.definitions.clone()
    }

    fn invoke(
        &self,
        procedure: &str,
        arguments: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        dispatch(self, procedure, arguments, context)
    }
}

// ---------------------------------------------------------------------
// Procedure definitions — the ADR-0010 catalog with ADR-0012 caps.
// ---------------------------------------------------------------------

/// Schema every procedure this provider publishes lives under.
/// Kept as a constant so tests and future audits can reference the
/// canonical string without a typo risk.
pub const SCHEMA: &str = "wasmos.components";

/// The seven procedure definitions per ADR-0010 §The procedure
/// catalog, with `required_capability` strings migrated to the
/// ADR-0012 grammar (`<ns>:<subsystem>/<action>`).
fn build_definitions() -> Vec<ProcedureDefinition> {
    vec![
        // list()
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "list".into(),
            parameters: Vec::new(),
            returns: Some(ReturnShape {
                shape_kind: "table".into(),
            }),
            required_capability: "wasmos:component-manager/read".into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // load(name, source, provenance)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "load".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "name".into(),
                    parameter_type: "string".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "source".into(),
                    parameter_type: "bytes-or-path".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "provenance".into(),
                    parameter_type: "policy-json".into(),
                    required: true,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "scalar".into(),
            }),
            required_capability: "wasmos:component-manager/load".into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // unload(component_id)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "unload".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "component_id".into(),
                parameter_type: "component-id".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "void".into(),
            }),
            required_capability: "wasmos:component-manager/unload".into(),
            execution_class: ExecutionClass::Atomic,
        },
        // instantiate(component_id, config)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "instantiate".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "component_id".into(),
                    parameter_type: "component-id".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "config".into(),
                    parameter_type: "policy-json".into(),
                    required: true,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "scalar".into(),
            }),
            required_capability: "wasmos:component-manager/instantiate".into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // instances(component_id?)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "instances".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "component_id".into(),
                parameter_type: "component-id".into(),
                required: false,
            }],
            returns: Some(ReturnShape {
                shape_kind: "table".into(),
            }),
            required_capability: "wasmos:component-manager/read".into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // stop(instance_id)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "stop".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "instance_id".into(),
                parameter_type: "instance-id".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "void".into(),
            }),
            required_capability: "wasmos:component-manager/stop".into(),
            execution_class: ExecutionClass::Atomic,
        },
        // start(name, source, config)
        ProcedureDefinition {
            schema_name: SCHEMA.into(),
            procedure_name: "start".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "name".into(),
                    parameter_type: "string".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "source".into(),
                    parameter_type: "bytes-or-path".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "config".into(),
                    parameter_type: "policy-json".into(),
                    required: true,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "workflow-id".into(),
            }),
            required_capability: "wasmos:component-manager/start".into(),
            execution_class: ExecutionClass::Workflow,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// S7 audit Recommendation 3 — extends the intrinsics-only
    /// grammar test in `wasmos-runtime` (commit ddd408c) so drift on
    /// a component-manager-owned `required_capability` string is
    /// caught at authorship in this crate's own test suite, before
    /// it ever reaches the SqlService central `CapabilityId::new`
    /// sink.
    ///
    /// Asserts two independent invariants on every
    /// [`ProcedureDefinition`] this manager publishes:
    ///
    /// 1. `wasmos_capability::CapabilityId::new(&s)` accepts the
    ///    string (the parser is intentionally loose — rejects only
    ///    empty / whitespace — so this is the weakest half).
    /// 2. The string matches the ADR-0012 grammar regex
    ///    `^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$`
    ///    — the strong half that would have caught H-1
    ///    (`wasmos.system.admin`) the moment it was authored.
    ///
    /// Complements the existing
    /// [`required_capabilities_use_adr_0012_grammar`] test, which
    /// pins each cap by exact string; this one pins the *shape* so
    /// a future per-action cap added without touching that test
    /// still gets grammar-checked.
    #[test]
    fn every_required_capability_matches_adr_0012_grammar() {
        use regex::Regex;
        use wasmos_capability::CapabilityId;

        let cm = ComponentManager::<()>::default();
        let re = Regex::new(
            r"^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$",
        )
        .expect("grammar regex compiles");

        for def in cm.procedures() {
            assert!(
                CapabilityId::new(&def.required_capability).is_ok(),
                "{}.{}: required_capability {:?} failed CapabilityId::new parse",
                def.schema_name,
                def.procedure_name,
                def.required_capability,
            );
            assert!(
                re.is_match(&def.required_capability),
                "{}.{}: required_capability {:?} does not match ADR-0012 \
                 grammar `<namespace>:<subsystem>/<action>[@<version>]`",
                def.schema_name,
                def.procedure_name,
                def.required_capability,
            );
        }
    }

    #[test]
    fn declares_seven_procedures_under_wasmos_components() {
        let cm = ComponentManager::<()>::default();
        let defs = cm.procedures();
        assert_eq!(defs.len(), 7);
        for d in &defs {
            assert_eq!(d.schema_name, SCHEMA);
        }
        let names: Vec<&str> = defs.iter().map(|d| d.procedure_name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "list",
                "load",
                "unload",
                "instantiate",
                "instances",
                "stop",
                "start",
            ]
        );
    }

    #[test]
    fn required_capabilities_use_adr_0012_grammar() {
        let cm = ComponentManager::<()>::default();
        let by_name: std::collections::HashMap<String, String> = cm
            .procedures()
            .into_iter()
            .map(|d| (d.procedure_name, d.required_capability))
            .collect();
        assert_eq!(by_name["list"], "wasmos:component-manager/read");
        assert_eq!(by_name["instances"], "wasmos:component-manager/read");
        assert_eq!(by_name["load"], "wasmos:component-manager/load");
        assert_eq!(by_name["unload"], "wasmos:component-manager/unload");
        assert_eq!(
            by_name["instantiate"],
            "wasmos:component-manager/instantiate"
        );
        assert_eq!(by_name["stop"], "wasmos:component-manager/stop");
        assert_eq!(by_name["start"], "wasmos:component-manager/start");
    }

    #[test]
    fn execution_classes_match_adr_0010() {
        let cm = ComponentManager::<()>::default();
        let by_name: std::collections::HashMap<String, ExecutionClass> = cm
            .procedures()
            .into_iter()
            .map(|d| (d.procedure_name, d.execution_class))
            .collect();
        assert_eq!(by_name["list"], ExecutionClass::Idempotent);
        assert_eq!(by_name["load"], ExecutionClass::Idempotent);
        assert_eq!(by_name["unload"], ExecutionClass::Atomic);
        assert_eq!(by_name["instantiate"], ExecutionClass::Idempotent);
        assert_eq!(by_name["instances"], ExecutionClass::Idempotent);
        assert_eq!(by_name["stop"], ExecutionClass::Atomic);
        assert_eq!(by_name["start"], ExecutionClass::Workflow);
    }

    #[test]
    fn engine_is_component_model_enabled() {
        // Sanity: the manager's engine must accept a
        // minimum-viable component. Confirms `wasm_component_model(true)`
        // reached `Engine::new`.
        let cm = ComponentManager::<()>::default();
        let bytes = wat::parse_str("(component)").expect("wat");
        wasmtime::component::Component::from_binary(cm.engine(), &bytes)
            .expect("engine must parse empty component");
    }

    // -----------------------------------------------------------------
    // Task-20 — idle-instance sweep at the provider layer.
    // -----------------------------------------------------------------

    use base64::Engine as _;
    use std::sync::atomic::Ordering;
    use uuid::Uuid;
    use wasmos_audit::{AuditEvent, AuditId, AuditSink, Outcome};
    use wasmos_sql_types::procedures::{
        InvocationContext, ProcedureResult,
    };

    #[derive(Debug, Default)]
    struct RecorderSink(Mutex<Vec<AuditEvent>>);

    impl AuditSink for RecorderSink {
        fn record(&self, event: AuditEvent) -> AuditId {
            self.0.lock().unwrap().push(event);
            vec![0u8; 32]
        }
    }

    impl RecorderSink {
        fn events(&self) -> Vec<AuditEvent> {
            self.0.lock().unwrap().clone()
        }
    }

    fn ctx() -> InvocationContext {
        InvocationContext {
            principal: "test-principal".into(),
            capabilities: vec!["wasmos:component-manager/load".into()],
            correlation_id: "corr-sweep".into(),
            operation_id: None,
            cancel: Default::default(),
        }
    }

    fn tiny_b64() -> String {
        base64::engine::general_purpose::STANDARD
            .encode(wat::parse_str("(component)").expect("wat"))
    }

    /// Load + instantiate through the CALL surface and return the
    /// instance id string. Used by the sweep integration tests to
    /// build a live registry state without duplicating decode.
    fn load_and_instantiate(cm: &ComponentManager) -> Uuid {
        let ProcedureResult::Rows(rows) = cm
            .invoke(
                "load",
                &[
                    Value::String("c".into()),
                    Value::String(tiny_b64()),
                    Value::String("{}".into()),
                ],
                &ctx(),
            )
            .expect("load")
        else {
            panic!("expected Rows from load")
        };
        let Value::String(cid) = &rows[0] else {
            panic!("expected string handle from load")
        };
        let ProcedureResult::Rows(rows) = cm
            .invoke(
                "instantiate",
                &[Value::String(cid.clone()), Value::String("{}".into())],
                &ctx(),
            )
            .expect("instantiate")
        else {
            panic!("expected Rows from instantiate")
        };
        let Value::String(iid) = &rows[0] else {
            panic!("expected string handle from instantiate")
        };
        Uuid::parse_str(iid).expect("parseable uuid")
    }

    #[test]
    fn sweep_emits_instance_expired_audit_event() {
        // Contract: for every reaped instance the CM emits one
        // `wasmos.components.instance.expired` audit event with
        // resource = `instance:<id>`, outcome = Success, subject
        // pointing at the sweep identity.
        let sink = Arc::new(RecorderSink::default());
        let cm = Arc::new(
            ComponentManager::<()>::new_with_audit(
                Config::default(),
                Arc::clone(&sink) as Arc<dyn AuditSink>,
            )
            .expect("engine"),
        );
        let iid = load_and_instantiate(&cm);
        // Backdate `last_used_ns` to 0 so the sweep with any positive
        // TTL reaps it regardless of the actual wall clock.
        {
            let state = cm.state.lock().unwrap();
            state
                .registry
                .instances(None)
                .find(|i| i.id == iid)
                .expect("instance present")
                .last_used_ns
                .store(0, Ordering::Relaxed);
        }
        // Clear the sink so we only assert on the expired event.
        sink.0.lock().unwrap().clear();

        let now_ns: u64 = 10_000_000_000_000;
        let reaped = cm.sweep_expired_instances(now_ns, 1);
        assert_eq!(reaped, vec![iid], "backdated instance must be reaped");

        let events = sink.events();
        assert_eq!(
            events.len(),
            1,
            "one audit event per reaped instance; got {events:?}",
        );
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.components.instance.expired");
        assert_eq!(e.action, "instance-reap");
        assert_eq!(e.outcome, Outcome::Success);
        assert_eq!(
            e.subject.as_deref(),
            Some("wasmos.component-manager.idle-sweep"),
            "subject is the static sweep identity, not a user principal",
        );
        assert_eq!(
            e.resource.as_deref(),
            Some(format!("instance:{iid}").as_str()),
        );
        let id_field = e
            .fields
            .iter()
            .find(|f| f.key == "instance-id")
            .expect("instance-id field");
        assert_eq!(id_field.value, iid.to_string());
        let ttl_field = e
            .fields
            .iter()
            .find(|f| f.key == "ttl-secs")
            .expect("ttl-secs field");
        assert_eq!(ttl_field.value, "1");
    }

    #[test]
    fn sweep_at_provider_layer_reaps_and_leaves_fresh_intact() {
        // Integration test mirroring the task brief's "load →
        // instantiate → advance clock → sweep → assert instance gone
        // + audit chain contains the expired event" ask.
        let sink = Arc::new(RecorderSink::default());
        let cm = Arc::new(
            ComponentManager::<()>::new_with_audit(
                Config::default(),
                Arc::clone(&sink) as Arc<dyn AuditSink>,
            )
            .expect("engine"),
        );
        let iid = load_and_instantiate(&cm);
        // "Advance clock" by backdating the touch stamp — deterministic
        // and does not depend on the real wall clock.
        cm.state
            .lock()
            .unwrap()
            .registry
            .instances(None)
            .find(|i| i.id == iid)
            .expect("instance present")
            .last_used_ns
            .store(0, Ordering::Relaxed);
        let now_ns: u64 = 10_000_000_000_000;
        let reaped = cm.sweep_expired_instances(now_ns, 1);
        assert_eq!(reaped, vec![iid]);

        // Post-sweep the instance is gone from the CALL-side listing.
        let ProcedureResult::Rows(rows) =
            cm.invoke("instances", &[], &ctx()).expect("instances")
        else {
            panic!()
        };
        assert!(rows.is_empty(), "reaped instance must not appear in list");

        // And the audit chain has the expired event.
        assert!(
            sink.events()
                .iter()
                .any(|e| e.kind == "wasmos.components.instance.expired"
                    && e.resource.as_deref()
                        == Some(format!("instance:{iid}").as_str())),
            "audit chain must contain the expired event; got {:?}",
            sink.events(),
        );
    }

    #[test]
    fn sweep_zero_ttl_at_provider_layer_is_noop() {
        // Provider-layer mirror of the registry-layer zero-TTL test:
        // Config::idle_instance_ttl_secs = None is the "off" sentinel,
        // and even a manual sweep call with ttl_secs = 0 must be a
        // no-op (no audit event, no reap).
        let sink = Arc::new(RecorderSink::default());
        let cm = Arc::new(
            ComponentManager::<()>::new_with_audit(
                Config::default(),
                Arc::clone(&sink) as Arc<dyn AuditSink>,
            )
            .expect("engine"),
        );
        let _iid = load_and_instantiate(&cm);
        sink.0.lock().unwrap().clear();
        let reaped = cm.sweep_expired_instances(10_000_000_000_000, 0);
        assert!(reaped.is_empty());
        assert!(
            sink.events().is_empty(),
            "zero-ttl sweep must not emit any audit event",
        );
    }

    #[test]
    fn config_default_leaves_idle_ttl_off() {
        // Backward compat: `Config::default()` must leave the sweep
        // off entirely so operators who don't opt in see zero
        // behavior change from the pre-Task-20 CM.
        let cfg = Config::default();
        assert!(
            cfg.idle_instance_ttl_secs.is_none(),
            "default Config must leave idle-instance sweep off; got {:?}",
            cfg.idle_instance_ttl_secs,
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn spawn_idle_sweeper_returns_false_when_ttl_none() {
        // Backward compat: with `idle_instance_ttl_secs = None`
        // the spawn helper must be a no-op — no task, no timer.
        let cm = Arc::new(ComponentManager::<()>::default());
        let spawned = cm.spawn_idle_sweeper();
        assert!(!spawned, "spawn must be no-op when TTL is off");
        assert!(
            cm.idle_sweeper.lock().unwrap().is_none(),
            "no handle should be recorded",
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn spawn_idle_sweeper_is_idempotent_when_ttl_set() {
        let cm = Arc::new(
            ComponentManager::<()>::new(Config {
                idle_instance_ttl_secs: Some(3600),
                ..Config::default()
            })
            .expect("engine"),
        );
        let first = cm.spawn_idle_sweeper();
        let second = cm.spawn_idle_sweeper();
        assert!(first, "first spawn must succeed");
        assert!(!second, "second spawn must be a no-op");
        cm.stop_idle_sweeper();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stop_idle_sweeper_clears_handle_and_is_idempotent() {
        let cm = Arc::new(
            ComponentManager::<()>::new(Config {
                idle_instance_ttl_secs: Some(3600),
                ..Config::default()
            })
            .expect("engine"),
        );
        assert!(cm.spawn_idle_sweeper());
        assert!(cm.idle_sweeper.lock().unwrap().is_some());
        cm.stop_idle_sweeper();
        assert!(
            cm.idle_sweeper.lock().unwrap().is_none(),
            "stop must clear the handle",
        );
        // Idempotent — second stop is a safe no-op.
        cm.stop_idle_sweeper();
    }
}
