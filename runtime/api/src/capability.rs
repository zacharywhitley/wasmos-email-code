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
/// This list is derived from the Phase 0 inventory: every capability
/// below has at least one production consumer across the six
/// inventoried repos, EXCEPT `wasm:fuel` which has zero consumers but
/// is included as a placeholder for the ADR §57 capability-mismatch
/// diagnostic surface.
pub mod well_known {
    use super::CapabilityId;
    use std::borrow::Cow;

    // --- Core WebAssembly feature capabilities ------------------------------

    /// Component Model support. Universally required — every repo in
    /// the inventory uses it.
    pub const WASM_COMPONENT_MODEL: CapabilityId =
        CapabilityId(Cow::Borrowed("wasm:component-model"));

    /// Wasm exceptions proposal. Enabled by ducklink, wasmos, girder.
    pub const WASM_EXCEPTIONS: CapabilityId = CapabilityId(Cow::Borrowed("wasm:exceptions"));

    /// Reference types + `externref` / `funcref`. Enabled by wasm-cm,
    /// tvm-wasm; required by girder via the `gc` feature.
    pub const WASM_REFERENCE_TYPES: CapabilityId =
        CapabilityId(Cow::Borrowed("wasm:reference-types"));

    /// WasmGC. Enabled everywhere the `gc, gc-drc` features are set
    /// (wasm-cm, tvm-wasm, girder). Actively USED only in wasmos
    /// (`StructType`, `ArrayType`, `Collector::*`).
    pub const WASM_GC: CapabilityId = CapabilityId(Cow::Borrowed("wasm:gc"));

    /// Wasm threads proposal. Enabled by girder, wasm-cm, tvm-wasm.
    pub const WASM_THREADS: CapabilityId = CapabilityId(Cow::Borrowed("wasm:threads"));

    /// Multi-memory. Enabled by tvm-wasm.
    pub const WASM_MULTI_MEMORY: CapabilityId = CapabilityId(Cow::Borrowed("wasm:multi-memory"));

    /// Bulk-memory operations. Universally used via wasi transitively.
    pub const WASM_BULK_MEMORY: CapabilityId = CapabilityId(Cow::Borrowed("wasm:bulk-memory"));

    /// 64-bit memory addressing.
    pub const WASM_MEMORY64: CapabilityId = CapabilityId(Cow::Borrowed("wasm:memory64"));

    /// Stack switching. Enabled in `tests/wasm-cm-parse-suite`.
    pub const WASM_STACK_SWITCHING: CapabilityId =
        CapabilityId(Cow::Borrowed("wasm:stack-switching"));

    // --- WASI capabilities --------------------------------------------------

    /// WASI Preview 2. Universally required by every repo except
    /// tvm-wasm.
    pub const WASI_P2: CapabilityId = CapabilityId(Cow::Borrowed("wasi:p2"));

    /// WASI Preview 3. Reserved for the edge adapter; no LTS
    /// implementation yet.
    pub const WASI_P3: CapabilityId = CapabilityId(Cow::Borrowed("wasi:p3"));

    /// `wasi:http`. Ducklink is the only inventory consumer via
    /// `wasmtime_wasi_http`; wasmos routes HTTP through its own
    /// `wasmos:host/http` interface. Both flavours satisfy this cap.
    pub const WASI_HTTP: CapabilityId = CapabilityId(Cow::Borrowed("wasi:http"));

    /// `wasi:sockets`. No inventory consumer today; declared for the
    /// capability-negotiation surface.
    pub const WASI_SOCKETS: CapabilityId = CapabilityId(Cow::Borrowed("wasi:sockets"));

    /// `wasi:filesystem`. Universally consumed.
    pub const WASI_FILESYSTEM: CapabilityId = CapabilityId(Cow::Borrowed("wasi:filesystem"));

    // --- WasmOS-owned semantic capabilities ---------------------------------

    /// Async invocation surface. Consumed by girder, wasmos, datalink;
    /// ducklink is fully sync but still receives async-capable
    /// runtimes (async is a superset of sync).
    pub const WASMOS_ASYNC: CapabilityId = CapabilityId(Cow::Borrowed("wasmos:async"));

    /// Fuel-based execution metering. **Zero inventory consumers** —
    /// placeholder for future opt-in. Adapters MAY implement, callers
    /// MUST test via `capabilities().contains(&WASMOS_FUEL)` before
    /// setting [`crate::ExecutionLimits::fuel`].
    pub const WASMOS_FUEL: CapabilityId = CapabilityId(Cow::Borrowed("wasmos:fuel"));

    /// Epoch-interruption cancellation. Consumed by girder for
    /// cooperative actor scheduling.
    pub const WASMOS_EPOCH_INTERRUPTION: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:epoch-interruption"));

    /// `ResourceLimiter`-style memory/table caps. Consumed by girder
    /// (3 impls on public structs) and wasmos (`StoreLimits` in
    /// `internal.rs`).
    pub const WASMOS_RESOURCE_LIMITS: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:resource-limits"));

    /// Pooling instance allocator. Consumed by girder (9 knobs) and
    /// wasmos-runtime-provider (mirror shape).
    pub const WASMOS_POOLING_ALLOCATOR: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:pooling-allocator"));

    /// Continuation-style suspension (girder actor loop pattern).
    pub const WASMOS_CONTINUATION: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:continuation"));

    /// Runtime-private serialised/precompiled artifact cache. Consumed
    /// by ducklink (`Cache::from_file`, `precompile_component`).
    pub const WASMOS_COMPILE_CACHE: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:compile-cache"));

    /// WasmBacktrace + trap frame info. Consumed by wasmos
    /// (`host_wasmtime_misc.rs`).
    pub const WASMOS_BACKTRACE: CapabilityId = CapabilityId(Cow::Borrowed("wasmos:backtrace"));

    /// JIT profiler integration (`PerfMap`, `JitDump`, `VTune`,
    /// `Pulley`). Consumed by wasmos.
    pub const WASMOS_PROFILING: CapabilityId = CapabilityId(Cow::Borrowed("wasmos:profiling"));

    /// Shared memory (`SharedMemory`, `MemoryType::shared`). Consumed
    /// by girder (TVM shared-region) and wasmos (host-invocation).
    ///
    /// This capability covers HOST-SIDE shared-memory operations:
    /// [`crate::Runtime::create_shared_memory`] + `SharedMemory::
    /// read` / `write`. It does NOT cover passing a shared memory
    /// to a guest as an imported memory at instantiate time — that
    /// operation lives on [`WASMOS_SHARED_MEMORY_IMPORTS`] below,
    /// separated at Phase 6.11 Session 4 because WAMR can allocate
    /// + let the host access a shared memory but has no
    /// `register_memory` C API for the wire-as-import path.
    /// Wasmtime adapters declare both; WAMR declares only this
    /// one.
    pub const WASMOS_SHARED_MEMORY: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:shared-memory"));

    /// Cooperative preemption via yield-injection (ADR-0029
    /// Phase 6.10 D1). Consumer-motivated by
    /// `wasm-continuity-preemption-wasmtime`, which drove the
    /// wasmtime-native SubstrateYieldHandler + PreemptibleRunner
    /// design; the D1 disposition generalises it into
    /// runtime-independent API surface (see
    /// [`crate::preemption`]).
    ///
    /// Declared by wasmtime adapters (LTS + edge) that
    /// implement the primitive via a `wasmtime::Linker` yield-
    /// import binding + typed-trap catch. NOT declared by WAMR
    /// — WAMR's C API has no counterpart to
    /// `wasmtime::Error::downcast` for typed-trap catching, so
    /// the RequestFreeze path can't surface cleanly.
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
    /// pure allocate + host-access capability.
    ///
    /// Landed at Phase 6.11 Session 4 (2026-08-30). Wasmtime
    /// adapters (LTS + edge) declare it because
    /// `wasmtime::Linker::instance` accepts a `wasmtime::SharedMemory`
    /// via `linker.define(..., ExternType::SharedMemory(...))`.
    /// The WAMR adapter does NOT declare it because WAMR's C API
    /// has no `register_memory` counterpart to
    /// `wasm_runtime_register_natives_raw`. The two shared-memory
    /// conformance checks that pass a host-allocated memory as a
    /// guest import gate on this capability instead of
    /// `WASMOS_SHARED_MEMORY`.
    pub const WASMOS_SHARED_MEMORY_IMPORTS: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:shared-memory-imports"));

    /// Zero-copy borrow-scoped view of a guest-exported memory
    /// via [`crate::ModuleInstance::memory_view`]. Motivating
    /// workload: openjdk-core's `GuestMemory` type in the
    /// fiji-substrate → wasmos-runtime-api migration (Phase
    /// 6.13). Adapters that can expose the guest linear-memory
    /// buffer as a Rust `&[u8]` / `&mut [u8]` under a borrow
    /// lifetime declare this capability.
    pub const WASMOS_MEMORY_VIEW: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:memory-view"));

    /// Consumer-state carrier on `ModuleInstance`
    /// (Phase 6.14). Motivating workload: openjdk-core's
    /// `Store<VmState>` custom state slot in the fiji-substrate
    /// → wasmos-runtime-api migration. Adapters that expose
    /// `ExecutionContext::consumer_state` through
    /// `ModuleInstance::consumer_state_mut` declare this
    /// capability.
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
    /// `grow_memory` methods. Motivating workloads: fiji-shell's
    /// JNI dispatch (walks the guest's env function-table by
    /// reading u32 pointers) + per-actor state peek/poke.
    ///
    /// Distinct from [`WASMOS_MEMORY_VIEW`], which is the
    /// borrow-scoped zero-copy view — this capability gates the
    /// copy-based per-call variants.
    pub const WASMOS_MODULE_INSTANCE_MEMORY: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:module-instance-memory"));

    /// Guest-exported-table `call_indirect` invocation via
    /// [`crate::ModuleInstance::call_indirect`]. Motivating
    /// workload: fiji-shell's JNI dispatch reads a u32
    /// func-pointer out of guest memory and calls it via
    /// `__indirect_function_table` + slot index.
    pub const WASMOS_MODULE_INSTANCE_CALL_INDIRECT: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:module-instance-call-indirect"));

    /// Dynamic wasm-code loading into a running instance
    /// (`Runtime::compile_module_and_install_into_table` +
    /// `CoreImportContext::compile_module_and_install_into_table`).
    ///
    /// **This is a code-injection primitive.** Consumers can
    /// compile arbitrary wasm bytes, wire imports from the
    /// parent instance's exports, and install the child module's
    /// export into a slot the guest reaches via `call_indirect`.
    /// Wasmtime allows the same pattern via
    /// `Linker::instantiate(inner_module)` + `table.grow(&mut
    /// store, 1, Ref::Func(...))`; the wasmos primitive
    /// preserves the same trust model — the caller must own
    /// `&mut ModuleInstance` (or be inside a
    /// `CoreImportContext` scope), and the child module can
    /// only reach state the parent already exposes as exports.
    ///
    /// Motivating workload: fiji-jit-broker's JIT install path
    /// where the host compiles emitted method bodies + installs
    /// them into the guest's `__indirect_function_table`.
    ///
    /// Adapters that implement dynamic nested-module
    /// instantiation declare this capability.
    pub const WASMOS_JIT_INSTALL_INTO_TABLE: CapabilityId =
        CapabilityId(Cow::Borrowed("wasmos:jit-install-into-table"));

    /// Compound wasi-sdk dylink pair instantiation via
    /// [`crate::Runtime::instantiate_dylink_pair`] (Phase
    /// 6.21). Motivating workload: fiji-jit-broker's dylink
    /// loader — instantiates `libc.so` peer +
    /// `fiji_jit_guest.wasm` against ONE shared store with
    /// shared memory + shared function table + full
    /// resolve_gots funcref-forwarding, all inside the
    /// adapter's `&mut Store` borrow.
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
