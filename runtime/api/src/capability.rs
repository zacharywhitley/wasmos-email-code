//! Runtime capabilities (ADR §12-13).
//!
//! Applications test capabilities, not versions.
//!
//! ## Bad
//!
//! ```ignore
//! if wasmtime_version >= 49 { /* new stuff */ }
//! ```
//!
//! ## Good
//!
//! ```ignore
//! if runtime.capabilities().contains(&CapabilityId::from("wasi:p3")) {
//!     /* new stuff */
//! }
//! ```
//!
//! Capabilities use stable string identifiers namespaced by producer
//! (`wasm:*` for core WebAssembly features, `wasi:*` for WASI
//! surfaces, `wasmos:*` for wasmos-owned semantic capabilities).
//! Growing the capability set is additive — new identifiers can appear
//! without changing the wasmos-runtime-api version.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Stable identifier for a runtime capability. Namespaced by producer.
///
/// Constructed via [`CapabilityId::from`] with a `&'static str` for
/// the well-known set (see the [`well_known`] module) or from a
/// `String` for capabilities named by an adapter or extension.
///
/// The identifier is compared as a string — the runtime API does not
/// impose a schema on the shape beyond "namespaced with `:` /`/`".
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CapabilityId(Cow<'static, str>);

impl CapabilityId {
    /// The identifier as a `&str`. Never empty.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Access the underlying `Cow` — useful when serialising without
    /// an intermediate allocation.
    pub fn as_cow(&self) -> &Cow<'static, str> {
        &self.0
    }
}

impl From<&'static str> for CapabilityId {
    fn from(s: &'static str) -> Self {
        Self(Cow::Borrowed(s))
    }
}

impl From<String> for CapabilityId {
    fn from(s: String) -> Self {
        Self(Cow::Owned(s))
    }
}

impl fmt::Display for CapabilityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The set of capabilities a [`crate::Runtime`] provides or a caller
/// requires. Backed by `BTreeSet` for deterministic iteration order
/// (matters for diagnostics, cache-key stability, and telemetry).
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RuntimeCapabilities {
    caps: BTreeSet<CapabilityId>,
}

impl RuntimeCapabilities {
    /// Construct an empty set.
    pub fn new() -> Self {
        Self {
            caps: BTreeSet::new(),
        }
    }

    /// Construct from an iterator of capability ids.
    pub fn from_iter<I>(iter: I) -> Self
    where
        I: IntoIterator<Item = CapabilityId>,
    {
        Self {
            caps: iter.into_iter().collect(),
        }
    }

    /// Add a capability. Returns `true` if it was newly inserted.
    pub fn insert(&mut self, cap: CapabilityId) -> bool {
        self.caps.insert(cap)
    }

    /// Test whether a capability is present. This is the primary
    /// consumer-facing method — applications should always test
    /// capabilities before relying on optional runtime features.
    pub fn contains(&self, cap: &CapabilityId) -> bool {
        self.caps.contains(cap)
    }

    /// True when this set contains every capability in `required`.
    /// The primary check for [`crate::RuntimeConfig::required_capabilities`]
    /// validation.
    pub fn satisfies(&self, required: &RuntimeCapabilities) -> bool {
        required.caps.iter().all(|c| self.caps.contains(c))
    }

    /// Iterate in deterministic (sorted) order.
    pub fn iter(&self) -> impl Iterator<Item = &CapabilityId> {
        self.caps.iter()
    }

    /// Number of capabilities in the set.
    pub fn len(&self) -> usize {
        self.caps.len()
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.caps.is_empty()
    }
}

/// Well-known capability identifiers. Adapters and applications
/// SHOULD use these constants rather than re-typing the strings, so
/// the compiler catches typos.
///
/// Consumer-adoption trace lives in
/// `docs/design/runtime-abstraction/capability-consumer-matrix.md`.
pub mod well_known {
    use super::CapabilityId;
    use std::borrow::Cow;

    // --- Core WebAssembly feature capabilities ------------------------------

    /// Component Model support.
    pub const WASM_COMPONENT_MODEL: CapabilityId =
        CapabilityId(Cow::Borrowed("wasm:component-model"));

    /// Wasm exceptions proposal.
    pub const WASM_EXCEPTIONS: CapabilityId = CapabilityId(Cow::Borrowed("wasm:exceptions"));

    /// Reference types + `externref` / `funcref`.
    pub const WASM_REFERENCE_TYPES: CapabilityId =
        CapabilityId(Cow::Borrowed("wasm:reference-types"));

    /// WasmGC — `StructType`, `ArrayType`, `Collector`.
    pub const WASM_GC: CapabilityId = CapabilityId(Cow::Borrowed("wasm:gc"));

    /// Wasm threads proposal.
    pub const WASM_THREADS: CapabilityId = CapabilityId(Cow::Borrowed("wasm:threads"));

    /// Multi-memory.
    pub const WASM_MULTI_MEMORY: CapabilityId = CapabilityId(Cow::Borrowed("wasm:multi-memory"));

    /// Bulk-memory operations.
    pub const WASM_BULK_MEMORY: CapabilityId = CapabilityId(Cow::Borrowed("wasm:bulk-memory"));

    /// 64-bit memory addressing.
    pub const WASM_MEMORY64: CapabilityId = CapabilityId(Cow::Borrowed("wasm:memory64"));

    /// Stack switching.
    pub const WASM_STACK_SWITCHING: CapabilityId =
        CapabilityId(Cow::Borrowed("wasm:stack-switching"));

    // --- WASI capabilities --------------------------------------------------

    /// WASI Preview 2.
    pub const WASI_P2: CapabilityId = CapabilityId(Cow::Borrowed("wasi:p2"));

    /// WASI Preview 3.
    pub const WASI_P3: CapabilityId = CapabilityId(Cow::Borrowed("wasi:p3"));

    /// `wasi:http` (via `wasmtime_wasi_http` or an equivalent
    /// backend).
    pub const WASI_HTTP: CapabilityId = CapabilityId(Cow::Borrowed("wasi:http"));

    /// `wasi:sockets`.
    pub const WASI_SOCKETS: CapabilityId = CapabilityId(Cow::Borrowed("wasi:sockets"));

    /// `wasi:filesystem`.
    pub const WASI_FILESYSTEM: CapabilityId = CapabilityId(Cow::Borrowed("wasi:filesystem"));

    // --- WasmOS-owned semantic capabilities ---------------------------------

    /// Async invocation surface. Adapters that declare it accept
    /// async host handlers on `HostImports` + expose async
    /// `call_export` / `call_function`. Consumers with sync-only
    /// handlers still work — async is a superset of sync.
    pub const WASMOS_ASYNC: CapabilityId = CapabilityId(Cow::Borrowed("wasmos:async"));

    /// Host-callback reentry into the same instance. Adapters that
    /// declare it populate [`crate::HostCallContext::reentry`] with
    /// a live [`crate::ReentryCapability`] handle bound to the
    /// enclosing call_export's store context, so a host handler can
    /// dispatch nested guest exports on the same instance without
    /// stashing raw pointers.
    ///
    /// See
    /// `docs/design/runtime-abstraction/phase-6-22-async-safe-reentry.md`
    /// for the design.
    pub const WASMOS_HOST_CALLBACK_REENTRY: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:host-callback-reentry"));

    /// Host-produced streams (WASI 0.3 `stream<T>`). An adapter that
    /// advertises this capability implements
    /// [`crate::HostCallCtxImpl::new_host_stream`] and can hand the
    /// guest a value-stream driven by a host-side iterator. Deferred-
    /// plan Item 4 of the database-API — required for the
    /// `wasmos:data/result-set.stream: func() -> stream<batch>`
    /// method. Adapters without WASI 0.3 concurrency support leave
    /// the trait default (`CapabilityUnavailable`) in place.
    pub const WASMOS_HOST_STREAM: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:host-stream"));

    /// Fuel-based execution metering. Placeholder for future
    /// opt-in — callers MUST test
    /// `capabilities().contains(&WASMOS_FUEL)` before setting
    /// [`crate::ExecutionLimits::fuel`].
    pub const WASMOS_FUEL: CapabilityId = CapabilityId(Cow::Borrowed("wasmos:fuel"));

    /// Epoch-interruption cancellation (cooperative scheduling
    /// via periodic epoch ticks).
    pub const WASMOS_EPOCH_INTERRUPTION: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:epoch-interruption"));

    /// `ResourceLimiter`-style memory/table caps enforced by the
    /// adapter's own `StoreLimits` at guest-growth time.
    pub const WASMOS_RESOURCE_LIMITS: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:resource-limits"));

    /// Pooling instance allocator.
    pub const WASMOS_POOLING_ALLOCATOR: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:pooling-allocator"));

    /// Continuation-style suspension (yield / resume across a
    /// long-running guest execution).
    pub const WASMOS_CONTINUATION: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:continuation"));

    /// Runtime-private serialised/precompiled artifact cache
    /// (e.g. `Cache::from_file`, `precompile_component`).
    pub const WASMOS_COMPILE_CACHE: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:compile-cache"));

    /// WasmBacktrace + trap frame info.
    pub const WASMOS_BACKTRACE: CapabilityId = CapabilityId(Cow::Borrowed("wasmos:backtrace"));

    /// JIT profiler integration (`PerfMap`, `JitDump`, `VTune`,
    /// `Pulley`).
    pub const WASMOS_PROFILING: CapabilityId = CapabilityId(Cow::Borrowed("wasmos:profiling"));

    /// HOST-SIDE shared-memory operations:
    /// [`crate::Runtime::create_shared_memory`] + `SharedMemory::
    /// read` / `write`. Backed by `wasmtime::SharedMemory` (or an
    /// equivalent primitive on other runtimes).
    ///
    /// Does NOT cover passing a shared memory to a guest as an
    /// imported memory at instantiate time — that operation lives
    /// on [`WASMOS_SHARED_MEMORY_IMPORTS`] below. Some runtimes
    /// can allocate + host-access a shared memory but have no
    /// counterpart to `Linker::define(..., SharedMemory)` for the
    /// wire-as-import path; those adapters declare only this
    /// capability and not `_IMPORTS`.
    pub const WASMOS_SHARED_MEMORY: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:shared-memory"));

    /// Cooperative preemption via yield-injection (ADR-0029
    /// Phase 6.10 D1) — see [`crate::preemption`] for the
    /// primitive shape.
    ///
    /// Declared by adapters that can bind a yield-import on the
    /// linker + catch a typed trap on the deadline path. Adapters
    /// whose runtime has no equivalent typed-trap catch cannot
    /// surface a `RequestFreeze` cleanly and MUST NOT declare it.
    ///
    /// Consumers guard on
    /// `runtime.metadata().capabilities().contains(&WASMOS_COOPERATIVE_PREEMPTION)`
    /// at construction; adapters that don't declare it return
    /// [`crate::RuntimeError::CapabilityUnavailable`] from
    /// [`crate::Instance::install_preemption_handler`] +
    /// [`crate::Instance::call_export_preemptible`].
    pub const WASMOS_COOPERATIVE_PREEMPTION: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:cooperative-preemption"));

    /// Wire a host-allocated [`crate::SharedMemory`] into a guest
    /// as an imported memory at instantiate time. See
    /// [`WASMOS_SHARED_MEMORY`] above for how this splits from the
    /// pure allocate + host-access capability — an adapter whose
    /// underlying runtime has no counterpart to
    /// `Linker::define(..., SharedMemory)` cannot declare this
    /// capability even if it declares `_SHARED_MEMORY`. Conformance
    /// checks that pass a host-allocated memory as a guest import
    /// gate on this capability instead of `WASMOS_SHARED_MEMORY`.
    pub const WASMOS_SHARED_MEMORY_IMPORTS: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:shared-memory-imports"));

    /// Zero-copy borrow-scoped view of a guest-exported memory
    /// via [`crate::ModuleInstance::memory_view`]. Adapters that
    /// can expose the guest linear-memory buffer as a Rust
    /// `&[u8]` / `&mut [u8]` under a borrow lifetime declare this
    /// capability. See
    /// `docs/design/runtime-abstraction/phase-6-13-guest-memory-view.md`.
    pub const WASMOS_MEMORY_VIEW: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:memory-view"));

    /// Consumer-state carrier on `ModuleInstance` (Phase 6.14).
    /// Adapters that expose `ExecutionContext::consumer_state`
    /// through `ModuleInstance::consumer_state_mut` declare this
    /// capability — the shape a caller uses when their
    /// per-instance host state (call gates, indirection maps,
    /// telemetry, GC bookkeeping) needs to survive across export
    /// calls without routing through host callbacks. See
    /// `docs/design/runtime-abstraction/phase-6-14-consumer-state-carrier.md`.
    pub const WASMOS_CONSUMER_STATE: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:consumer-state"));

    // Phase 6.16 / 6.17 note: earlier drafts reserved
    // `wasmos:global` + `wasmos:table` capabilities gating
    // `Runtime::create_global` + `Runtime::create_table`
    // methods that returned opaque handles. Both were retracted
    // per the `security-posture.md` doctrine — opaque
    // Global/Table handles that outlive a store borrow leak
    // capability enforcement out of the type system. The
    // `GlobalDescriptor` + `TableDescriptor` types survive and
    // are consumed by `ExecutionContext.core_global_imports` /
    // `core_table_imports` (Shape A), where the adapter creates
    // the concrete handle inside its own store and wires it as
    // a named import without ever exposing the handle to the
    // consumer.

    /// Guest-exported-memory access via [`crate::ModuleInstance`]'s
    /// `read_memory` / `write_memory` / `memory_size` /
    /// `grow_memory` methods — copy-based per-call variants used
    /// by consumers walking guest data structures (function
    /// tables, packed records, per-actor state) from outside
    /// guest execution.
    ///
    /// Distinct from [`WASMOS_MEMORY_VIEW`], which is the
    /// borrow-scoped zero-copy view — this capability gates the
    /// copy-based per-call variants.
    pub const WASMOS_MODULE_INSTANCE_MEMORY: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:module-instance-memory"));

    /// Guest-exported-table `call_indirect` invocation via
    /// [`crate::ModuleInstance::call_indirect`]. Dispatch through
    /// a guest-owned function table by name + slot index; the
    /// consumer supplies the slot (typically read from guest
    /// memory via `read_memory`).
    pub const WASMOS_MODULE_INSTANCE_CALL_INDIRECT: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:module-instance-call-indirect"));

    /// Dynamic wasm-code loading into a running instance from
    /// inside a guest-triggered host callback
    /// (`CoreImportContext::compile_module_and_install_into_table`).
    ///
    /// **This is a code-injection primitive.** The host callback
    /// compiles arbitrary wasm bytes (typically supplied by the
    /// guest in shared memory), instantiates the resulting
    /// module in the caller's store, and installs the child's
    /// exported function into a guest-reachable table slot via
    /// `Table::grow`. Wasmtime supports the same shape via
    /// `Linker::instantiate(inner_module)` + `table.grow(&mut
    /// store, 1, Ref::Func(...))`; wasmos preserves the trust
    /// model — the primitive is reachable only from inside a
    /// `CoreImportContext` scope (the adapter's own `&mut Store`
    /// borrow), and the child module can only reach state the
    /// parent already exposes as exports.
    ///
    /// Adapters that implement dynamic nested-module
    /// instantiation from a callback scope declare this
    /// capability.
    pub const WASMOS_JIT_INSTALL_INTO_TABLE: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:jit-install-into-table"));

    /// Compound wasi-sdk dylink pair instantiation via
    /// [`crate::Runtime::instantiate_dylink_pair`] (Phase 6.21):
    /// two paired PIC modules (a base library + a dependent
    /// guest) instantiated against ONE shared store with shared
    /// memory + shared function table + full resolve_gots
    /// funcref-forwarding, all inside the adapter's `&mut Store`
    /// borrow.
    ///
    /// Replaces the retracted per-operation primitives
    /// (6.18 PreparedInstance, 6.19 funcref-forward,
    /// 6.20 multi_instantiate) per the security-posture
    /// doctrine: capability enforcement stays inside the
    /// adapter; consumers never hold cross-instance handles.
    ///
    /// See `docs/design/runtime-abstraction/phase-6-21-dylink-pair.md`.
    pub const WASMOS_DYLINK_PAIR: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:dylink-pair"));
}
