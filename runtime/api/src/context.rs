//! Per-instantiation execution context (ADR §8, §9, §19).
//!
//! [`ExecutionContext`] carries what a `wasmtime::Store<T>`'s
//! `T` state carries today across the inventory: WASI context,
//! resource table, per-instance execution limits, and an
//! adapter-opaque host-state slot.
//!
//! **Skeleton only.** The exact shape is Phase 1b work — the
//! inventory shows five different `HostState` variants across the
//! six repos (wasmos `HostState` / `CoreStoreState` / `DotcmdState`,
//! girder `HostState` / `RawTvmState` / `SharedRawTvmState`, ducklink
//! `ExtensionStoreState` / `DynState`, wasm-cm `HostState`, tvm-wasm
//! `TvmHost`, datalink `DynState`). Phase 1b picks a single simple
//! workload and runs it through — that discovers the actual required
//! surface.

use crate::config::ExecutionLimits;

/// The per-instantiation execution context passed to
/// [`crate::Runtime::instantiate`]. Carries WASI, resource table,
/// and per-instance limits.
///
/// TODO(phase-1b, workload=hello-world): the current shape is a
/// placeholder — real `wasi: WasiCtx`, `table: ResourceTable`, and
/// `host_state: Box<dyn Any + Send + 'static>` slots will land after
/// a simple workload is threaded through the abstraction. The point
/// of Phase 1b is to discover the required shape, not invent it.
#[derive(Debug, Default)]
pub struct ExecutionContext {
    /// Per-instance limits. Override the runtime-level
    /// [`crate::RuntimeConfig::default_limits`].
    ///
    /// Every field of [`ExecutionLimits`] that is `Some(_)` here
    /// overrides the runtime default; `None` fields inherit.
    pub limits: ExecutionLimits,
    // TODO(phase-1b, workload=hello-world): add wasi context handle
    //   — probably an opaque `WasiContextHandle` type in a future
    //   `wasi.rs` module. The wasmtime-wasi 47→48 `FsPerms` migration
    //   is a warning: whatever shape lands here MUST NOT expose the
    //   underlying `wasmtime_wasi::WasiCtx` type.
    // TODO(phase-1b, workload=hello-world): add resource table handle.
    // TODO(phase-1b, workload=ducklink): add host-state slot. This is
    //   the ExtensionServices-shaped path — probably a
    //   `Box<dyn Any + Send + 'static>` with an adapter-side downcast
    //   helper.
}

impl ExecutionContext {
    /// Construct with all defaults.
    pub fn new() -> Self {
        Self::default()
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
