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
/// satisfy the hello-world workload. Phase 3+ adds a host-state slot
/// once the ducklink `ExtensionServices` workload is threaded through.
#[derive(Debug, Default)]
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

    // TODO(phase-3, workload=ducklink): add host-state slot. This is
    //   the ExtensionServices-shaped path — probably a
    //   `Box<dyn Any + Send + 'static>` with an adapter-side downcast
    //   helper. Defer until the ducklink workload actually lands.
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
        self.shared_memory_imports.memories.insert((module.into(), name.into()), memory);
        self
    }
}
