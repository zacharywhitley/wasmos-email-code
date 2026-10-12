//! `wasmos-runtime-api` — the wasmtime-independent WasmOS execution
//! contract. See
//! [`docs/adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md`](../../../docs/adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md)
//! for the design.
//!
//! ## Architectural invariant (ADR §Decision)
//!
//! > **No wasmtime-owned type may cross the wasmos runtime-adapter
//! > boundary.**
//!
//! This crate has zero dependency on `wasmtime`, `wasmtime-wasi`, or
//! `wasmtime-wasi-http`. If a future edit adds one, either the crate
//! stops being wasmtime-independent (a design regression the CI
//! dependency-graph check in ADR §26 will catch) or the added dep is
//! a lint error to fix at review time. Keep this crate lean.
//!
//! ## Three independent version dimensions (ADR §11)
//!
//! Applications and services distinguish:
//!
//! 1. **[`RuntimeApiVersion`]** — the wasmos execution contract version
//!    (starts at 1). Applications care about this; changes are rare.
//! 2. **`implementation_version`** on [`RuntimeMetadata`] — the
//!    underlying runtime (wasmtime 48.0.x today). Consumers should
//!    normally not read this except for diagnostics.
//! 3. **[`RuntimeCapabilities`]** — namespaced capability identifiers
//!    (`wasm:component-model`, `wasi:http`, `wasmos:async`, …). This
//!    is what applications test, never the version.
//!
//! Never collapse the three into a single version number.
//!
//! ## Phase 1 status
//!
//! This is the initial API scaffold landed at the end of Phase 0
//! (see [`docs/design/runtime-abstraction/README.md`](../../../docs/design/runtime-abstraction/README.md)).
//! The types + error taxonomy + capability model + metadata are settled
//! by the inventory; the [`Runtime`] trait surface and
//! [`ExecutionContext`] shape are **initial sketches** that will be
//! refined by Phase 1b (moving representative workloads through the
//! abstraction per ADR §43). Items still needing workload validation
//! carry `// TODO(phase-1b, workload=<name>): ...` markers.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]
// Security-posture doctrine (2026-09-16): the runtime-api crate hosts
// ONE `unsafe fn` — `SerializedModule::from_bytes_unchecked` in
// component.rs — as the wasmos-side type-system anchor for
// wasmtime's `Module::deserialize` trust boundary. Wasmtime itself
// documents Module::deserialize as unsafe (bytes must come from a
// compatible build). The wasmos wrapper preserves that trust
// obligation at the API level so consumers restoring persisted
// bytes have to explicitly opt into the `unsafe` block. See
// `docs/design/runtime-abstraction/security-posture.md`.
#![allow(unsafe_code)]

pub mod authority;
pub mod cancellation;
pub mod capability;
pub mod component;
pub mod config;
pub mod context;
pub mod core_imports;
pub mod epoch;
pub mod error;
pub mod host_imports;
pub mod http;
pub mod metadata;
pub mod policy;
pub mod preemption;
pub mod resolution;
pub mod resource;
pub mod resource_hierarchy;
pub mod runtime;
pub mod service_descriptor;
pub mod services;
pub mod shared_memory;
pub mod shared_memory_imports;
pub mod spec;
pub mod value;
pub mod wasi;
pub mod wit_enum;

// Flat re-exports for the ergonomic surface consumers use most.
pub use authority::{AuthorityGraph, Delegator, GrantRecord, GrantSource};
pub use cancellation::{CancellationCause, CancellationError, CancellationTree, TaskEdge, TaskId};
pub use capability::{CapabilityId, RuntimeCapabilities};
pub use component::{CompiledComponent, CompiledModule, ComponentSource, SerializedModule};
pub use config::{CompileCacheConfig, CompileOptions, ExecutionLimits, RuntimeConfig};
pub use context::{ExecutionContext, InstanceGrant, ServiceGrant};
pub use core_imports::{
    CoreImportContext, CoreImportCtxImpl, CoreImportFn, CoreImports, StaticCoreImport,
    TypedCoreArgs, TypedCoreImport, TypedCoreImportFn, TypedCoreRet, TypedFunctionArgs,
    TypedFunctionRet,
};
pub use epoch::{EpochCallback, EpochDecision};
pub use error::{CapabilityError, RuntimeError, RuntimeResult};
#[allow(deprecated)] // SyncHostCallAdapter re-export kept for one release — see host_imports.rs
pub use host_imports::{
    AsyncTypedMethodEntry, HostCall, HostCallBuilder, HostCallContext, HostCallCtxImpl,
    HostImportShape, HostImports, MethodFuture, MethodHandler, ReentryCapability,
    ReentryCapabilityImpl, SyncHostCall, SyncHostCallAdapter, SyncHostCallBuilder,
    SyncMethodHandler, SyncTypedMethodEntry, SyncTypedMethodHandler, TypedExportArgs,
    TypedExportRet, TypedHostArgs, TypedHostRet, TypedMethodFuture, TypedMethodHandler,
};
pub use http::{
    HttpAllowlist, HttpAllowlistScheme, HttpHost, HttpRequest, HttpResponse, SocketAddrSpec,
    SocketAllowlist,
};
pub use metadata::{RuntimeApiVersion, RuntimeChannel, RuntimeIdentity, RuntimeMetadata};
pub use preemption::{
    BoxedPreemptionHandler, PreemptionHandler, PreemptionOutcome, PreemptionSlot, YieldDecision,
};
pub use resolution::{ResolutionBinding, ResolutionPlan};
pub use resource::{HostResourceType, Resource, ResourceAny, ResourceError};
pub use resource_hierarchy::{HierarchyEdge, HierarchyError, ResourceHierarchy, ResourceKey};
pub use service_descriptor::{
    DescriptorRegistry, ExecutionCharacteristic, Portability, RecursiveResolveError, RegistryError,
    ServiceDescriptor,
};
pub use spec::{ExecutionSpec, RuntimeExt};

/// Engine-independence arc Slice 5 (`docs/design/runtime-abstraction/
/// engine-independence-arc.md`) — `ResourceTable` is now
/// adapter-internal-facing. New consumers reach for
/// [`Resource<T>`] / [`ResourceAny`] handles + the WIT-typed
/// accessors (`HostCallContext::new_typed_resource` /
/// `typed_resource_rep`) instead of manipulating the table
/// directly. The re-export stays for existing adapter code and
/// internal migrations; a workspace grep test enforces that no
/// non-adapter crate names it (`runtime/selector/tests/
/// no_wasmos_resource_table_import.rs`).
///
/// Marked `#[doc(hidden)]` so it does NOT appear in the primary
/// wasmos-runtime-api documentation surface. The type itself
/// remains public for compile purposes.
#[doc(hidden)]
pub use resource::ResourceTable;
pub use runtime::{
    ExportHandle, ExportHandleImpl, GlobalDescriptor, Instance, InstanceImpl, MemoryView,
    MemoryViewImpl, ModuleInstance, ModuleInstanceImpl, Runtime, TableDescriptor, TableElementType,
    TypedExportHandle, TypedFunctionHandle,
};
pub use services::{Service, ServiceRegistry};
pub use shared_memory::{SharedMemory, SharedMemoryDescriptor, SharedMemoryImpl, WASM_PAGE_SIZE};
pub use shared_memory_imports::SharedMemoryImports;
pub use value::{CoreValue, Value};
pub use wasi::{
    Preopen, StdinReadError, WasiEnvironment, WasiStdinPipe, WasiStdioSink, WasiStdioStream,
};
pub use wit_enum::{WitBridge, WitBridgeCtx, WitEnum, WitFlags, WitRecord, WitVariant};

// `bytes::Bytes` re-export — surfaces the type at
// `wasmos_runtime_api::Bytes` so consumers using `Value::Bytes`
// (or the `#[host_iface]` `Vec<u8>` auto-lift, Phase 6.7.c) don't
// have to add `bytes` as a direct dep. The type is already the
// payload of `Value::Bytes(Bytes)`; this re-export just makes the
// name reachable without a second dep-line.
pub use bytes::Bytes;

/// `async_trait` re-export — surfaces the attribute macro at
/// `wasmos_runtime_api::async_trait` so consumers of
/// `wasmos_runtime_bindgen_macro::bindgen!` don't have to add
/// `async-trait` as a direct dep. The emitted trait bodies use
/// `#[::wasmos_runtime_api::async_trait]`; wasmos-runtime-api is
/// already every bindgen consumer's transitive dep, so this closes
/// a rough edge without introducing another crate boundary.
pub use async_trait::async_trait;

// ADR-0029 §Phase 6.6 — proc-macro re-export. `#[host_iface]` on
// an inherent-impl block generates an `impl HostCall for Type`
// dispatching by kebab-cased method name. Consumers `use
// wasmos_runtime_api::host_iface;` — the split into a separate
// proc-macro crate is a cargo-mechanics detail, not a namespace
// consumers should feel.
pub use wasmos_runtime_api_macros::{
    HostResourceType, WitEnum, WitFlags, WitRecord, WitVariant, host_iface,
};

/// The runtime API version this crate implements. Applications declare
/// their required minimum in a manifest as `wasmos-runtime-api: ">=1"`
/// (ADR §11.1, §13, §56).
///
/// Bumped only on breaking changes to the execution contract itself —
/// not on wasmtime patch/major upgrades, and not on capability
/// additions (those grow the capability set, not the API version).
pub const API_VERSION: RuntimeApiVersion = RuntimeApiVersion::new(1);
