//! Per-instantiation execution context (ADR §8, §9, §19).
//!
//! [`ExecutionContext`] carries what a `wasmtime::Store<T>`'s
//! `T` state carries today across the inventory: WASI declaration,
//! per-instance execution limits, and (Phase 3+) a host-state slot
//! for the ExtensionServices-shaped ducklink path.

use crate::config::ExecutionLimits;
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
}
