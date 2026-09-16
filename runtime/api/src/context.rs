//! Per-instantiation execution context (ADR §8, §9, §19).
//!
//! [`ExecutionContext`] carries what a `wasmtime::Store<T>`'s
//! `T` state carries today across the inventory: WASI declaration,
//! per-instance execution limits, and (Phase 3+) a host-state slot
//! for the ExtensionServices-shaped ducklink path.

use crate::config::ExecutionLimits;
use crate::core_imports::CoreImports;
use crate::host_imports::HostImports;
use crate::preemption::PreemptionSlot;
use crate::shared_memory::SharedMemory;
use crate::shared_memory_imports::SharedMemoryImports;
use crate::wasi::WasiEnvironment;

/// The per-instantiation execution context passed to
/// [`crate::Runtime::instantiate`]. Carries per-instance limits + a
/// WASI environment description.
///
/// **Growing shape.** Phase 2b adds the [`WasiEnvironment`] slot to
/// satisfy the hello-world workload. ADR-0029 Phase 6.5.e Session 5
/// (2026-09-02) adds the `consumer_state` slot to satisfy the
/// girder-runtime `HostState` workload — see the field's docs.
#[derive(Default)]
pub struct ExecutionContext {
    /// Per-instance limits. Override the runtime-level
    /// [`crate::RuntimeConfig::default_limits`].
    ///
    /// Every field of [`ExecutionLimits`] that is `Some(_)` here
    /// overrides the runtime default; `None` fields inherit.
    pub limits: ExecutionLimits,

    /// WASI environment declaration. `None` means the instance runs
    /// without WASI wired at all — appropriate for pure-computation
    /// components. `Some(WasiEnvironment::sandboxed())` runs with an
    /// empty (but present) WASI environment.
    pub wasi: Option<WasiEnvironment>,

    /// Host-interface registrations. Each entry maps a WIT interface
    /// name to a [`crate::HostCall`] callback that satisfies every
    /// method the guest calls on that interface (ADR §9).
    ///
    /// Default is empty — the guest gets whatever the adapter
    /// automatically wires (typically wasi:*) but no custom host
    /// interfaces. Register via `.with_host_imports(HostImports::new()
    /// .register("wasmos:host/websocket", handler))`.
    pub host_imports: HostImports,

    /// Core-module import registrations (ADR-0029 Phase 6.5.a).
    /// Applies only to [`crate::Runtime::instantiate_module`] — the
    /// component-model instantiate path ignores this field. Each
    /// entry maps a `(module_name, function_name)` pair (e.g.
    /// `("env", "log")`) to a [`crate::CoreImportFn`] callback the
    /// adapter installs on the module's linker.
    pub core_imports: CoreImports,

    /// Shared-memory imports for core-module instantiation (ADR-0029
    /// Phase 6.5.b). Applies only to
    /// [`crate::Runtime::instantiate_module`] — the component-model
    /// path ignores this field. Each entry maps a `(module_name,
    /// memory_name)` pair (e.g. `("env", "memory")`) to a
    /// [`crate::SharedMemory`] handle the adapter installs on the
    /// module's linker as an imported memory. The caller may retain
    /// a separate handle (via [`crate::SharedMemory::clone_handle`])
    /// for host-side reads/writes after the guest starts.
    pub shared_memory_imports: SharedMemoryImports,

    /// Phase 6.18 Shape A — Wasm global imports for core-module
    /// instantiation. Applies only to
    /// [`crate::Runtime::instantiate_module`]. Each entry maps a
    /// `(module_name, global_name)` pair to a
    /// [`crate::GlobalDescriptor`]; the adapter creates the Global
    /// in its internal store at instantiate time and defines it as
    /// a named import on the linker.
    ///
    /// Motivating workload: fiji-jit-broker's PIC dylink imports
    /// (`env.__memory_base`, `env.__stack_pointer`, per-symbol
    /// `GOT.func.*` placeholders). Design doc
    /// `docs/design/runtime-abstraction/phase-6-18-prepared-instance.md`.
    pub core_global_imports:
        ::std::collections::BTreeMap<(String, String), crate::GlobalDescriptor>,

    /// Phase 6.18 Shape A — Wasm table imports for core-module
    /// instantiation. Sibling to [`Self::core_global_imports`]. Each
    /// entry maps a `(module_name, table_name)` pair to a
    /// [`crate::TableDescriptor`]; adapter creates + defines the
    /// table as an import at instantiate time.
    pub core_table_imports:
        ::std::collections::BTreeMap<(String, String), crate::TableDescriptor>,

    /// Optional cooperative-preemption slot (ADR-0029 Phase 6.10
    /// D1). When `Some(slot)`, the adapter binds the
    /// `(module, name)` yield-import named by
    /// [`PreemptionSlot::yield_import`] at instantiate time so
    /// [`crate::Instance::install_preemption_handler`] +
    /// [`crate::Instance::call_export_preemptible`] work
    /// afterwards. When `None`, the instance is not
    /// preemption-enabled and those two methods return
    /// [`crate::RuntimeError::CapabilityUnavailable`] naming
    /// `wasmos:cooperative-preemption` regardless of whether the
    /// adapter declares the capability. See
    /// [`crate::preemption`] for the primitive design.
    pub preemption_slot: Option<PreemptionSlot>,

    /// ADR-0029 Phase 6.5.e Session A (2026-09-02) — epoch
    /// callback fired on each engine-epoch tick during a guest
    /// call. Inspects [`Self::consumer_state`] (typed via Any
    /// downcast in the callback body) and returns
    /// [`crate::EpochDecision`] — either yield-and-update or trap.
    ///
    /// Motivating workload: girder-runtime's per-turn fairness
    /// reduction model (§7.4/§8.4) — a turn-actor's `handle`
    /// yields between epochs under budget and traps over budget.
    /// See [`crate::EpochCallback`] for the design.
    ///
    /// When `None`, the instance runs without periodic epoch
    /// interruption (the runtime's engine ticker still runs
    /// engine-globally, but this store's
    /// `set_epoch_deadline` is set to effectively-infinite so
    /// nothing fires). When `Some(_)`, the adapter wires the
    /// callback through the underlying runtime's per-store
    /// epoch-deadline-callback machinery.
    ///
    /// # Precedence over `execution_deadline`
    ///
    /// When both `epoch_callback` and
    /// [`crate::ExecutionLimits::execution_deadline`] are set on
    /// the same instance, the callback takes precedence
    /// (`execution_deadline`'s hard-trap timer is suppressed).
    /// The callback body can implement its own deadline logic
    /// against the consumer state if needed — girder does this.
    pub epoch_callback: Option<std::sync::Arc<dyn crate::EpochCallback>>,

    /// Consumer-supplied per-instance state, opaque to the adapter.
    /// Reachable from host-import handlers via
    /// [`crate::HostCallContext::consumer_state`], which downcasts
    /// back to the caller's concrete type.
    ///
    /// # Motivating workload — girder-runtime `HostState`
    ///
    /// Landed at ADR-0029 Phase 6.5.e Session 5 (2026-09-02) to
    /// unblock the girder migration's D1 wholesale-adoption arc.
    /// Girder's `TurnActorInstance` needs its per-actor `HostState`
    /// (routing, capability grants, loop mailbox, per-actor TVM
    /// budget, WASI ctx, ...) reachable from
    /// `girder:actor/host` handlers dispatched by the wasmos-native
    /// instantiation flow. Without this slot, the adapter's own
    /// internal store data owns all of it, and the consumer's
    /// per-instance state has nowhere to live.
    ///
    /// # Contract on the adapter side
    ///
    /// The adapter stashes this Box unchanged in its per-instance
    /// state and returns `&mut *box` (typed as `&mut dyn Any + Send`)
    /// through
    /// [`crate::HostCallCtxImpl::consumer_state`] on every host-call
    /// dispatch. Handlers pull `&mut T` via
    /// [`crate::HostCallContext::consumer_state::<T>()`]
    /// (Any downcast) — same shape as the sqlink-pattern
    /// `install_stateless_host_call(external_linker)` flow the D2
    /// Session 15b consumer_state fix already supports on both v46
    /// + v48, so both flows expose the same handler API.
    ///
    /// # Type contract
    ///
    /// `Send + 'static` are the minimums for the box to survive
    /// across `.await` points inside async host handlers.
    /// `T` is the caller's concrete state type; handlers do
    /// `ctx.consumer_state::<T>()` to downcast.
    pub consumer_state: Option<Box<dyn std::any::Any + Send + 'static>>,

    /// Per-instance outbound-HTTP allowlist. When `Some(list)`,
    /// adapters that wire `wasi:http/outgoing-handler` should
    /// install a `WasiHttpHooks::send_request` filter that
    /// rejects any host not in `list`; a miss surfaces to the
    /// guest as an HTTP protocol error, before opening a socket.
    /// When `None` (the default), the adapter's default hook
    /// behaviour applies — all outbound HTTP passes.
    ///
    /// Enforcement is per-adapter. Adapters that can't install
    /// the filter SHOULD reject `Some(_)` with
    /// [`crate::CapabilityError`] rather than silently drop
    /// (per ADR §12 capability honesty). The wasmtime v48 adapter
    /// accepts the field; the `send_request` override that turns
    /// acceptance into a wire-level filter is a follow-up
    /// tracked in THWSP's ADR-0003.
    pub http_allowlist: Option<crate::HttpAllowlist>,

    /// Per-instance outbound-socket allowlist for raw wasi:sockets
    /// authority. See [`crate::SocketAllowlist`]. When `None`
    /// (the default), no filter is installed. Adapters that wire
    /// `wasi:sockets/*` install a check via
    /// `WasiCtxBuilder::socket_addr_check` (wasmtime v48) or the
    /// equivalent hook; a connect/bind whose `SocketAddr` is not
    /// in the list is refused before the syscall. THWSP consumes
    /// this via its N3 network-level enforcement path.
    pub socket_allowlist: Option<crate::SocketAllowlist>,
}

impl std::fmt::Debug for ExecutionContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Skip `consumer_state` (Box<dyn Any> has no Debug bound).
        f.debug_struct("ExecutionContext")
            .field("limits", &self.limits)
            .field("wasi", &self.wasi)
            .field("host_imports", &self.host_imports)
            .field("core_imports", &self.core_imports)
            .field("shared_memory_imports", &self.shared_memory_imports)
            .field("preemption_slot", &self.preemption_slot)
            .field(
                "consumer_state",
                &self.consumer_state.as_ref().map(|_| "<opaque>"),
            )
            .field(
                "epoch_callback",
                &self.epoch_callback.as_ref().map(|_| "<opaque>"),
            )
            .finish()
    }
}

impl ExecutionContext {
    /// Construct with all defaults (no WASI, no per-instance limits).
    pub fn new() -> Self {
        Self::default()
    }

    /// Attach a WASI environment description. This is what enables
    /// the `wasi:cli/*`, `wasi:filesystem/*`, `wasi:sockets/*`,
    /// `wasi:http/*` imports on the guest.
    pub fn with_wasi(mut self, wasi: WasiEnvironment) -> Self {
        self.wasi = Some(wasi);
        self
    }

    /// Override the fuel limit for this instance.
    pub fn with_fuel(mut self, fuel: u64) -> Self {
        self.limits.fuel = Some(fuel);
        self
    }

    /// Override the memory-bytes limit for this instance.
    pub fn with_memory_limit(mut self, bytes: u64) -> Self {
        self.limits.memory_bytes = Some(bytes);
        self
    }

    /// Override the wall-clock execution deadline for this instance.
    pub fn with_deadline(mut self, deadline: std::time::Duration) -> Self {
        self.limits.execution_deadline = Some(deadline);
        self
    }

    /// Attach a set of host-interface registrations. This is where
    /// the ADR §9 "register a callback for a WIT interface" surface
    /// gets wired — the adapter iterates `imports` at instantiate
    /// time and wires every registered interface's methods.
    pub fn with_host_imports(mut self, imports: HostImports) -> Self {
        self.host_imports = imports;
        self
    }

    /// Attach consumer-supplied per-instance state, reachable from
    /// host handlers via
    /// [`crate::HostCallContext::consumer_state`]. See the field's
    /// docstring for the full contract + motivating workload.
    pub fn with_consumer_state<T: std::any::Any + Send + 'static>(mut self, state: T) -> Self {
        self.consumer_state = Some(Box::new(state));
        self
    }

    /// Attach an [`crate::EpochCallback`] fired on each
    /// engine-epoch tick during a guest call. See the field's
    /// docstring for the full contract.
    pub fn with_epoch_callback(
        mut self,
        callback: std::sync::Arc<dyn crate::EpochCallback>,
    ) -> Self {
        self.epoch_callback = Some(callback);
        self
    }

    /// Attach a set of core-module import registrations. Consumed
    /// by [`crate::Runtime::instantiate_module`]; ignored on the
    /// component-model instantiate path.
    pub fn with_core_imports(mut self, imports: CoreImports) -> Self {
        self.core_imports = imports;
        self
    }

    /// Attach an aggregate set of shared-memory imports. Consumed by
    /// [`crate::Runtime::instantiate_module`]; ignored on the
    /// component-model instantiate path.
    pub fn with_shared_memory_imports(mut self, imports: SharedMemoryImports) -> Self {
        self.shared_memory_imports = imports;
        self
    }

    /// Enable cooperative preemption on this instance (ADR-0029
    /// Phase 6.10 D1) by naming the `(module, name)` pair the
    /// guest imports for its yield callback. wasm-continuity's
    /// convention:
    /// `.with_preemption_slot("wasm-continuity:substrate", "yield")`.
    ///
    /// The adapter binds the import at instantiate time. After
    /// instantiate, call
    /// [`crate::Instance::install_preemption_handler`] to
    /// install a [`crate::PreemptionHandler`], then
    /// [`crate::Instance::call_export_preemptible`] to run the
    /// guest under it.
    ///
    /// Requires the runtime to declare the
    /// `wasmos:cooperative-preemption` capability
    /// ([`crate::capability::well_known::WASMOS_COOPERATIVE_PREEMPTION`]).
    /// Consumers guard on it via
    /// `runtime.metadata().capabilities().contains(...)`
    /// before enabling the slot.
    pub fn with_preemption_slot(
        mut self,
        yield_module: impl Into<String>,
        yield_name: impl Into<String>,
    ) -> Self {
        self.preemption_slot = Some(PreemptionSlot::new(yield_module, yield_name));
        self
    }

    /// Register one `(module, name)` → memory shared-memory import.
    /// Convenience wrapper that appends onto the existing
    /// [`Self::shared_memory_imports`]; equivalent to calling
    /// [`SharedMemoryImports::register`] then
    /// [`Self::with_shared_memory_imports`]. Consumed by
    /// [`crate::Runtime::instantiate_module`]; ignored on the
    /// component-model instantiate path.
    pub fn with_shared_memory_import(
        mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        memory: SharedMemory,
    ) -> Self {
        self.shared_memory_imports
            .memories
            .insert((module.into(), name.into()), memory);
        self
    }

    /// Phase 6.18 Shape A — register a Wasm global import.
    /// Consumed by [`crate::Runtime::instantiate_module`]; the
    /// adapter creates the Global in its internal store at
    /// instantiate time and installs it as a named import on
    /// the linker.
    pub fn with_global_import(
        mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        descriptor: crate::GlobalDescriptor,
    ) -> Self {
        self.core_global_imports
            .insert((module.into(), name.into()), descriptor);
        self
    }

    /// Phase 6.18 Shape A — register a Wasm function-table
    /// import. Sibling to [`Self::with_global_import`].
    pub fn with_table_import(
        mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        descriptor: crate::TableDescriptor,
    ) -> Self {
        self.core_table_imports
            .insert((module.into(), name.into()), descriptor);
        self
    }
}
