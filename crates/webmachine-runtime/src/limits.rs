//! [`CellResourceLimits`] — a small `wasmtime::ResourceLimiter` impl
//! attached to every cell's [`Store`](wasmtime::Store) via
//! `store.limiter(|ctx| &mut ctx.limits)`.
//!
//! # What this bounds
//!
//! * Guest linear-memory growth (bytes).  A cell asking for more than
//!   [`CellResourceLimits::memory_size`] via `memory.grow` gets `-1`
//!   back — the guest handles or traps, peer cells are unaffected.
//! * Guest table growth (elements).
//! * The number of instances / tables / memories the guest can
//!   create.  In practice a wasip2 cli guest is `instances: 1,
//!   tables: 1, memories: 1`, so the defaults leave some headroom
//!   without being generous.
//!
//! # What this does NOT bound
//!
//! * Host RSS caused indirectly by the guest — WASI-side buffers, JIT
//!   cache, temp allocations.  No wasmtime API for it; approximation
//!   is `sysinfo` polling with admission control at the execd level.
//! * Per-cell wall-clock CPU.  Wasmtime doesn't expose per-Store
//!   accounting; the epoch-bumper (`crate::epoch`) is the cooperative
//!   time-slice mechanism, and a hard wall-deadline lives on the
//!   outer `tokio::time::timeout` at the execd task boundary.
//! * Fd counts, cgroup memory, disk I/O — belong on the systemd unit
//!   for the execd process, not in code.
//!
//! # Default values
//!
//! Per the phase3-isolation-design decision (with one deviation):
//!
//! ```text
//!   memory_size     = 128 MiB
//!   table_elements  =  100_000
//!   instances       =       10   // design says 1, empirically ≥2
//!   tables          =       10
//!   memories        =        1
//! ```
//!
//! # Deviation from the design: `instances = 10` (not 1)
//!
//! Instantiating a `wasi:cli/command` component under wasmtime 45
//! creates more than one internal instance (the outer component +
//! its top-level wrap).  Stage 1's own `hello_broker_reaches_host_stub`
//! integration test fails with `resource limit exceeded: instance
//! count too high at 2` when the cap is 1.  We raise the default to
//! 10, which still tightly bounds instance-graph fan-out but
//! accommodates realistic wasip2 std components (rust std guests
//! stay well under 10; DuckDB's larger component graph fits too).
//! The `1` number in the design predates measuring against a real
//! component and was a conservative guess; the fix is honest.
//!
//! `ExecConfig` (in `webmachine-execd`, Stage 3) will build the
//! per-cell `CellResourceLimits` from these defaults plus operator
//! overrides + per-request clamps; this module just supplies the
//! wasmtime-facing enforcement.

use wasmtime::ResourceLimiter;

/// Per-Store resource caps, enforced by wasmtime at every
/// `memory.grow`, `table.grow`, and instantiation.
///
/// The struct is `Clone + Copy`-cheap so `BatchInvocation` can carry
/// it by value.  Field order and types match the four `pub` fields
/// listed in the phase3-isolation-design "concrete values summary".
#[derive(Debug, Clone, Copy)]
pub struct CellResourceLimits {
    /// Maximum linear-memory size, in bytes.  See
    /// [`ResourceLimiter::memory_growing`] for exact semantics.
    pub memory_size: usize,
    /// Maximum table element count.  See
    /// [`ResourceLimiter::table_growing`].
    pub table_elements: usize,
    /// Maximum number of component/module instances a Store may
    /// contain.
    pub instances: usize,
    /// Maximum number of tables a Store may contain.
    pub tables: usize,
    /// Maximum number of linear memories a Store may contain.
    pub memories: usize,
}

impl CellResourceLimits {
    /// Default per-cell caps.  These are what `ExecConfig` in the
    /// execd will bake in absent operator overrides.
    ///
    /// Chosen for a wasip2 cli-tool profile: a rust std guest usually
    /// wants 32-64 MiB peak, DuckDB up to ~120 MiB.  128 MiB catches
    /// bugs (`Vec` in an unbounded loop) without clamping realistic
    /// workloads.
    pub const DEFAULT_MEMORY_SIZE: usize = 128 * 1024 * 1024;
    pub const DEFAULT_TABLE_ELEMENTS: usize = 100_000;
    pub const DEFAULT_INSTANCES: usize = 10;
    pub const DEFAULT_TABLES: usize = 10;
    pub const DEFAULT_MEMORIES: usize = 1;

    /// Construct with all defaults.  Equivalent to
    /// `CellResourceLimits::default()` — spelled out for
    /// documentation-in-code purposes.
    pub const fn defaults() -> Self {
        Self {
            memory_size: Self::DEFAULT_MEMORY_SIZE,
            table_elements: Self::DEFAULT_TABLE_ELEMENTS,
            instances: Self::DEFAULT_INSTANCES,
            tables: Self::DEFAULT_TABLES,
            memories: Self::DEFAULT_MEMORIES,
        }
    }
}

impl Default for CellResourceLimits {
    fn default() -> Self {
        Self::defaults()
    }
}

impl ResourceLimiter for CellResourceLimits {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        // `desired` is already the target size in BYTES per wasmtime's
        // ResourceLimiter contract.  Compare directly against the
        // per-cell cap.  Returning `Ok(false)` makes `memory.grow`
        // return `-1` to the guest — clean, guest-observable
        // rejection.
        Ok(desired <= self.memory_size)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= self.table_elements)
    }

    fn instances(&self) -> usize {
        self.instances
    }

    fn tables(&self) -> usize {
        self.tables
    }

    fn memories(&self) -> usize {
        self.memories
    }
}
