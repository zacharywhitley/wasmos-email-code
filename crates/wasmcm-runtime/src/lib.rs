//! Top-level runtime orchestration.
//!
//! Drives a parsed [`wasmcm_ir::Component`] through a [`HostEngine`]
//! adapter: compiles every embedded core module, instantiates each
//! core-instance, resolves the exports that reach through a `canon
//! lift`, and exposes two call entry points:
//!
//! - [`RuntimeInstance::call_scalar_export`] — the M3 scalar-only
//!   path, kept as a thin shim over the general M4 entry point so
//!   existing callers see no behaviour change.
//! - [`RuntimeInstance::call_export`] — the M4 general path, accepting
//!   any [`ComponentValue`] and routing through the internal
//!   `marshal` module for aggregate / string / list marshalling.
//!
//! # Milestone 4 scope
//!
//! Component-Model value types: every scalar arm (bool, s8..u64, f32,
//! f64, char) plus `string`, `list<T>`, `record`, `tuple`, `flags`,
//! `enum`. Variant / option / result / resources / async are outside
//! M4 and surface as [`RuntimeError::Unsupported`] at first touch.
//!
//! # Canon opts (P0 #7 fix)
//!
//! Every canon lift's `(memory M)` / `(realloc R)` / `(post-return P)`
//! / `string-encoding` opts are resolved at bind time into a
//! `ResolvedCanonOpts` cache: the CM `CoreMemIdx` / `CoreFuncIdx`
//! are walked through the alias chain to real
//! [`wasmcm_host_api::MemoryHandle`] / [`wasmcm_host_api::FuncHandle`]s
//! against the just-instantiated core instances. The M3 code
//! silently discarded these opts; M4 honours them and rejects at bind
//! time when the shape is out-of-scope (async / callback /
//! always-task-return; or memory required but no realloc).
//!
//! # `no_std`
//!
//! Compiles under `#![no_std]` with `extern crate alloc`, matching the
//! surrounding wasmcm-* crates. Uses `alloc::collections::BTreeMap`
//! for the export index (no hashing) so no `std::collections`
//! dependency creeps in.

#![no_std]

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicUsize, Ordering};

use wasmcm_adapter_gen::{generate_lift_adapter, GenError, TypeResolver};
use wasmcm_canonical::{
    flat_or_memory_params, flat_or_memory_results, ComponentValue, CoreValue, ParamMode,
    ResourceHandle, StringEncoding, MAX_FLAT_RESULTS,
};
use wasmcm_host_api::engine::HostFuncCallback;
use wasmcm_host_api::{
    ExternBinding, ExternImport, FuncHandle, GlobalHandle, HostEngine, ImportKey, InstanceHandle,
    MemoryHandle, ModuleHandle, TableHandle, Value,
};
use wasmcm_ir::{
    Alias, Canon, CanonOpts, Component, ComponentInstance, CoreFuncIdx, CoreGlobalIdx,
    CoreInstance, CoreMemIdx, CoreTableIdx, DefValType, ExternType, FuncType, InstanceTypeDecl,
    Origin, PrimValType, ResourceId, ResourceType, SortIdx, SortTag, TypeBound, TypeDef, TypeIdx,
    ValType,
};
use wasmcm_resources::{InstanceOwner, ResourceError, ResourceTable};

/// Runtime error taxonomy — `RuntimeError` + `ReentrancyKind`.
/// Extracted from `lib.rs` per
/// `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
mod error;
mod marshal;
/// Canon-lower support helpers — small self-contained pieces the
/// `impl<E: HostEngine> Runtime<E>` mint / lower / lift synthesis
/// paths call into (component_func_ty_to_core, LowerCoreSignature,
/// arg readers, scalar bridging). Extracted per rec #4.
mod canon_helpers;
/// Import-source types (ImportedInstance + RefImportSource +
/// HostCallbackMemory + HostProviderId + HostCallbackDispatch +
/// OuterCtx + ImportSatisfaction + ImportSource + ResolvedCanonOpts)
/// + canon-lift bridging (export_ascribed_func_type,
/// shim_ascribed_func_type). Extracted per rec #4.
mod imports;
/// Interface func-slot resolution + interface-local type inlining
/// (resolve_interface_func_slot, extract_iface_func_names,
/// inline_local_type_refs, inline_local_val_ref). Extracted per rec #4.
mod interface_slot;
/// wasmparser bridging + IR fingerprinting helpers. Extracted per
/// rec #4 (parse_core_module_imports + extern_from_wasmparser_import +
/// detect_wasi_reactor_start_shim + core_valtype_from_wasmparser +
/// extern_binding_from_source + fingerprint_* + gen_error_reason).
mod ir_helpers;
/// Async / resource / trace tables — Future / WaitableSet / Stream /
/// CanonResource / ErrorContext / Trace / AsyncTask families plus the
/// `SharedResourceRegistry` shorthand every trampoline captures.
/// Extracted per rec #4.
mod table_types;
/// Resource-slot resolution (ResourceSlot enum, resolve_resource_slot,
/// build_resource_id_index). Extracted per rec #4.
mod resource_slot;
/// Runtime binding + adapter-cache + signature-cache types
/// (ExportBinding family, AdapterPolicy, GeneratedAdapter,
/// AdapterCache*, DelegateBinding, SignatureCache, ParamSlot,
/// FuncTypeFingerprint, DefValFingerprint, marshal helpers).
/// Extracted per rec #4.
mod binding_types;
/// `RuntimeInstance` — per-component call-time state produced by
/// `Runtime::instantiate`. Contains the `pub struct RuntimeInstance`
/// public API + its ~2650-line impl block + `SharedAsyncTaskTable`,
/// `AsyncTaskGuard`, `WakeSink`. Extracted per rec #4.
mod runtime_instance;
/// Type-needs-memory walker family — cycle-guarded classifier that
/// decides whether a canon-lift/lower target needs guest memory /
/// realloc access. Extracted per rec #4.
mod type_needs_memory;
/// Component-Model type resolution + cross-scope Ref rewriting.
/// Extracted per rec #4: the Wall 8 alias-chase family (12 fns
/// including `resolve_type_def_through_aliases`,
/// `project_instance_body_type_export{,_inlined}`,
/// `inline_source_local_refs_in_def_val`, etc.).
mod type_resolve;
/// Canon-lower value-shape classification — `ScalarKind`, `ValShape`,
/// `scalar_kind_of`, `val_shape_of`, `contains_error_context*`,
/// `core_flat_to_host_valtype`. Extracted per rec #4.
mod val_shape;
/// Wall 26: target-conditional `Mutex` shim that swaps `spin::Mutex`
/// for a `RefCell`-backed loud-on-re-entry variant on
/// `wasm32-unknown-unknown`. Public so `wasmcm-runtime-guest` can
/// import the same type on its own `Arc<Mutex<..>>` globals — the
/// two crates ship in the same guest wasm and both must use the
/// deadlock-free shim there. See `nospin.rs` for the codegen story.
pub mod nospin;
mod plan;
/// ADR-014 `ComponentRuntime` provider wiring — public so downstream
/// wrapper providers (e.g. `hosts/wasmtime-core`) can alias the opaque
/// handle types onto their own trait impls.
pub mod provider;
mod reentrancy;
// M12e-beta.1: corosensei-backed cooperative scheduler.  Feature-gated
// so `wasm32-unknown-unknown` runtime-guest builds (which have no
// native stack-switch primitive) don't try to pull the crate in. See
// `docs/m12e-scheduler-design.md` §3 Option A.
#[cfg(feature = "scheduler-fiber")]
pub mod scheduler;

#[cfg(feature = "scheduler-fiber")]
pub use scheduler::{sched, AsyncScheduler, SchedulerError, TaskId, TaskOutcome};

/// D-009 (elena-wasm) pre-empt call class. Re-exported so callers can
/// name it when driving [`Runtime::__reentrancy_test_enter`] or the
/// [`RuntimeInstance::preempt_export_names`] classifier from tests.
pub use reentrancy::PreemptClass;

/// Runtime error taxonomy. Extracted per
/// `docs/reviews/2026-08-15-structural-review.md` #4 — kept as a
/// crate-root re-export so downstream `wasmcm_runtime::{RuntimeError,
/// ReentrancyKind}` references keep working unchanged.
pub use error::{ReentrancyKind, RuntimeError};

// Crate-local shorthand — every callsite that classified a canon-
// lower parameter/result was previously reaching a plain unqualified
// name in this file, so keep them unqualified after the val_shape.rs
// extraction to avoid a `crate::val_shape::` prefix at hundreds of
// sites. Callers of the internal helpers (scalar_kind_of,
// contains_error_context, core_flat_to_host_valtype) already live
// inside val_shape.rs; only the two public entry points + the two
// enums remain visible from here.
use val_shape::{val_shape_of, ScalarKind, ValShape};
// Same rationale as the val_shape re-export block above: keep the
// callsites unqualified after the type_resolve.rs extraction so the
// still-in-lib.rs canon-lower / canon-lift / validate_ref_imports
// paths don't need a `crate::type_resolve::` prefix at every call.
use type_resolve::{
    project_instance_body_type_export_inlined, resolve_outer_type_for_local_scope,
    resolve_type_def, resolve_type_def_alias_ref, resolve_type_def_through_aliases,
};
// type_needs_memory family — same shorthand pattern. The three
// error/const helpers are `pub(crate) use`d so `val_shape.rs`'s
// existing `use crate::{...}` imports keep resolving against the
// crate root (Wall 8 Layer 2 walkers share them).
pub(crate) use type_needs_memory::{
    type_walk_depth_error, type_walk_recursion_error, TYPE_WALK_RECURSION_DEPTH_CAP,
};
use type_needs_memory::{
    func_params_need_realloc, func_signature_needs_memory, type_needs_memory,
};
// ir_helpers re-exports — every fn is `pub(crate)` in the module,
// unqualified here to keep the ~50 callsites unchanged.
use ir_helpers::{
    core_valtype_from_wasmparser, detect_wasi_reactor_start_shim, extern_binding_from_source,
    extern_from_wasmparser_import, fingerprint_def_val, fingerprint_func_type,
    fingerprint_val_type, gen_error_reason, parse_core_module_imports,
};
// canon_helpers re-exports — argument readers + shape bridging.
// SUBRES_SYNTH_BASE + stream_status are also referenced from
// sibling crate modules (plan.rs, marshal.rs) via `crate::`, so
// they need `pub(crate) use` to be reachable at crate root.
pub(crate) use canon_helpers::{stream_status, SUBRES_SYNTH_BASE};
// import-source re-exports. `ImportedInstance`, `HostCallbackMemory`,
// `HostProviderId`, `HostCallbackDispatch` are `pub` at crate root
// (public API — callers of `Runtime::instantiate_with_imports`
// name them). Everything else is `pub(crate)`.
pub use imports::{
    HostCallbackDispatch, HostCallbackMemory, HostProviderId, ImportedInstance,
};
use imports::{
    export_ascribed_func_type, shim_ascribed_func_type, ImportSatisfaction, ImportSource,
    OuterCtx, RefImportSource, ResolvedCanonOpts,
};
// interface_slot re-exports.
use interface_slot::{
    extract_iface_func_names, inline_local_type_refs, inline_local_val_ref,
    resolve_interface_func_slot,
};
// resource_slot re-exports.
use resource_slot::{build_resource_id_index, resolve_resource_slot, ResourceSlot};
// binding_types re-exports. `AdapterPolicy` is `pub` at crate root
// (surface on `Runtime::set_adapter_policy`); everything else is
// `pub(crate)`.
pub use binding_types::AdapterPolicy;
// runtime_instance re-exports. `RuntimeInstance` + `WakeSink` are
// `pub` at crate root; the internal state family is `pub(crate)`.
pub use runtime_instance::{RuntimeInstance, WakeSink};
use runtime_instance::{AsyncTaskGuard, SharedAsyncTaskTable};
use binding_types::{
    is_scalar_prim, marshal_align, marshal_size, params_tuple_layout, string_encoding_tag,
    AdapterCacheEntry, AdapterCacheKey, AdapterDirection, CallExportCoreOutcome,
    DefValFingerprint, DelegateBinding, ExportBinding, ExportBindingKind, FuncTypeFingerprint,
    GeneratedAdapter, ImportedFuncBinding, InstanceExportBinding, LocalBinding, ParamSlot,
    ResultSlot, SignatureCache,
};
use canon_helpers::{
    any_shape_needs_memory, component_func_ty_to_core, component_value_to_scalar,
    context_valtype_to_host, core_valtype_of, pack_stream_result, read_future_handle_arg,
    read_future_read_write_args, read_handle_arg, read_handle_u32_arg, read_ptr_len_args,
    read_rep_arg, read_stream_handle_arg, read_stream_read_write_args, read_waitable_join_args,
    read_waitable_set_handle_arg, read_waitable_set_mem_args, rep_value_to_core,
    resource_rep_core_ty, scalar_value_to_component, LowerCoreSignature,
};
// Table-family re-exports. Truly `pub` items (Future/WaitableSet/
// Stream handles + tables, TraceEntry/Ring, trace_record/dump) are
// `pub use`d so downstream crates (runtime-guest, tests) keep
// finding them at `wasmcm_runtime::*`. Internal `pub(crate)` items
// (payloads / slots / error enums / async-task family) are plain
// `use`d.
pub use table_types::{
    trace_dump, trace_record, FutureHandle, FutureTable, StreamHandle, StreamTable, TraceEntry,
    TraceRing, WaitableSetHandle, WaitableSetTable,
};
use table_types::{
    future_status, waitable_event, AsyncTaskError, AsyncTaskTable, CanonResourceRegistry,
    ErrorContextTable, FutureError, FuturePayload, FutureSlot, SharedResourceRegistry,
    StreamError, StreamReadObs, StreamSlot, StreamWriteObs, WaitableSetError, WaitableSetSlot,
};

/// The portable runtime.
///
/// Owns a [`HostEngine`] adapter and hands it out to the callers of
/// `call_export` / `call_scalar_export` via [`Runtime::engine_mut`].
/// See the field docs for why the engine is stored inline (not behind
/// a `Box<dyn>`).
pub struct Runtime<E: HostEngine> {
    /// The engine adapter. Kept as a concrete type so the runtime can
    /// call into it without dynamic dispatch on the hot lift/lower
    /// path.
    engine: E,
    /// Monotonic counter minting a unique [`InstanceOwner`] per
    /// [`Self::instantiate_with_imports`] call. The ordinal is
    /// stashed on the resulting [`RuntimeInstance`] and stamped on
    /// every entry in that instance's [`ResourceTable`]s, so
    /// cross-instance access surfaces cleanly as
    /// [`ResourceError::WrongOwner`] via the ownership-checked
    /// entry points ([`RuntimeInstance::drop_resource`],
    /// [`RuntimeInstance::begin_borrow`]).
    ///
    /// Wraps at `u32::MAX`; realistic runtimes never approach that.
    next_instance_id: u32,
    /// §15.7 (option A): the runtime-scoped shared async-task table.
    /// Every [`RuntimeInstance`] this runtime produces (outer + nested)
    /// receives a clone of this Arc, so a task.return trampoline
    /// synthesized against the outer's instantiate flow and a
    /// dispatch-loop reader living on the nested instance see the same
    /// table. See [`SharedAsyncTaskTable`] for the rationale.
    async_task: SharedAsyncTaskTable,
    /// M10 R1: compile-once cache for generated canon-lift / canon-lower
    /// adapters. Every export whose shape the generator accepts
    /// (scalars + fixed-shape flat aggregates) is fed through
    /// [`wasmcm_adapter_gen::generate_lift_adapter`] or
    /// [`wasmcm_adapter_gen::generate_lower_adapter`] exactly once for
    /// the `(shape, direction, string-encoding)` tuple. Subsequent
    /// components / instances that expose the same shape reuse the
    /// cached [`ModuleHandle`] instead of paying the encode+compile cost
    /// again. See [`AdapterCacheKey`] for what the key normalises away —
    /// canon-opt func indices are folded so alias-chain differences do
    /// not split entries whose adapter body is bit-identical. Empty
    /// until the first canon-lift export is bound.
    adapter_cache: BTreeMap<AdapterCacheKey, AdapterCacheEntry>,
    /// M10 R3 (ADR-007): whether the precompiled marshal plan is
    /// engaged for eligible exports. Default `true`; benches flip it
    /// to `false` to isolate the plan's contribution to the wall-clock
    /// cost from the compiled-adapter wire's contribution.
    plan_enabled: bool,
    /// M10 R1: policy switch for the generated-adapter path. Default
    /// [`AdapterPolicy::AutoCompile`] — every eligible canon-lift
    /// shape is generated + compiled at instantiate time AND
    /// dispatched at call time through the target-import wire
    /// ([`wasmcm_host_api::ExternBinding::CoreFunc`]).
    /// [`AdapterPolicy::Disabled`] skips generation entirely — a
    /// no-cost bypass for callers that want the pre-M10 behaviour.
    adapter_policy: AdapterPolicy,
    /// ADR-015 INV-1 (Gap A + Gap C): the runtime-scoped MAY_ENTER
    /// guard. Shared with every [`RuntimeInstance`] this runtime
    /// produces so cross-instance nesting (outer X → nested Y →
    /// callback-into-X) is caught by a single set of currently-entered
    /// [`InstanceOwner`]s.  See
    /// [`crate::reentrancy`] for the enforcement contract.
    reentrancy: reentrancy::ReentrancyGuard,
    /// R3-Lower B1.2 + B1.3 (ADR-009 Phase 2): cumulative count of
    /// canon-lower trampoline invocations that took the precompiled
    /// [`plan::MarshalPlan`] fast path — `plan::lift_params_via_plan`
    /// + `plan::lower_result_via_plan` in place of the interpreter's
    /// [`marshal::lift_flat_component_value_memfree`] /
    /// [`marshal::lower_flat_component_value_memfree`] tree-walk.
    ///
    /// Bumped inside the closure body minted by
    /// [`Self::mint_host_callback_handle_with_local`] (B1.2, scalar /
    /// memfree-aggregate flat wire) AND
    /// [`Self::mint_host_callback_handle_memfull`] (B1.3, spill-only
    /// signatures whose leaves are still memfree — the plan drives the
    /// non-spilled side; the retptr side stays on `load_value_at_dyn`
    /// / `store_value_at_dyn`). A single call bumps `used` when the
    /// plan was buildable at mint time AND the trampoline body invoked
    /// at least one of the plan helpers.
    ///
    /// Held as `Arc<AtomicUsize>` because the trampoline closure is
    /// `'static + Send + Sync` — the counter outlives the mint call
    /// and multiple trampolines share the runtime-scoped view.
    ///
    /// Symmetric to [`Self::trampoline_plan_fallback_count`]; together
    /// they account for every `with_local` + `memfull` trampoline
    /// dispatch.
    trampoline_plan_used_count: Arc<AtomicUsize>,
    /// R3-Lower B1.2 + B1.3 (ADR-009 Phase 2): cumulative count of
    /// canon-lower trampoline invocations that fell through to the
    /// interpreter path — either because
    /// [`plan::MarshalPlan::try_build`] returned `None` (shape outside
    /// the R3 covered surface: memory-mode `string` / `list<T>` /
    /// `stream` / `future` leaf) at mint time, because
    /// [`Self::marshal_plan_enabled`] was false at mint time, or (in
    /// the memfull path) because both sides of the wire spilled to
    /// guest memory and neither plan helper could contribute.
    ///
    /// Symmetric to [`Self::trampoline_plan_used_count`]; see that
    /// field's docstring for the sharing / lifetime rationale and the
    /// per-call accounting rule.
    trampoline_plan_fallback_count: Arc<AtomicUsize>,
}



/// Session-13 (path #1): context bundle passed from a parent
/// component instantiation into a nested-component instantiation so
/// the nested's `build_resource_id_index` can adopt the parent's
/// `ResourceId` for resource types the parent supplied via
/// `import-type-*` args.
///
/// The wit-bindgen 0.60 shim-component pattern is the driving case:
/// the shim declares `(import "import-type-view-session" (type (sub
/// resource)))` and the outer satisfies it with the outer's own
/// `$view-session` type via `(with "import-type-view-session" (type
/// $view-session))`. Pre-fix the shim minted a synthetic
/// imported-scope `ResourceId::new(u32::MAX, N)` for this slot, so
/// the shim's `type_idx_to_id` disagreed with the outer's. Method
/// self-args (e.g. TypeIdx 172) lowered through the shim ended up
/// keyed on the synthetic id — while the guest's `resource.new`
/// (which routes to the outer's registry, since it's the outer's
/// core module) filled the outer's table under the real id. Host-
/// facing lifts found an empty table and returned raw handles.
///
/// With this context in hand, `build_resource_id_index` maps the
/// shim's imported-type slots to the outer's real `ResourceId`, and
/// `instantiate_with_ref_imports` shares the outer's
/// `SharedResourceRegistry` with the nested — so the shim's table
/// lookups hit the outer's populated tables directly.
pub(crate) struct ParentInstantiationContext<'a> {
    /// The outer's shared registry. The nested reuses this same
    /// `Arc` for its own `InstanceResources::registry` field so table
    /// state flows through both sides of the composition.
    resources: SharedResourceRegistry,
    /// Import-name -> outer TypeIdx, for the subset of the nested
    /// component's imports that were satisfied by
    /// [`RefImportSource::Type`] (a type-typed import). Populated
    /// only for those slots; other imports (Instance, HostCallback,
    /// Func) don't participate in resource-id propagation.
    type_import_bindings: BTreeMap<String, TypeIdx>,
    /// Snapshot of the outer's `type_idx_to_id` at instantiate time,
    /// so the nested can resolve `type_import_bindings[name]` to a
    /// `ResourceId` without acquiring the shared registry lock.
    /// Session-14 moved the map off the shared registry and made it
    /// immutable-after-build per instance, so an `Arc` clone (not a
    /// deep snapshot) is sufficient.
    outer_type_idx_to_id: Arc<BTreeMap<u32, ResourceId>>,
    /// Reference to the parent's parsed component so we can walk the
    /// nested's imports by ordinal back to their wire name (the key
    /// into `type_import_bindings`).
    nested_component_marker: core::marker::PhantomData<&'a ()>,
}

impl<'a> ParentInstantiationContext<'a> {
    /// Given a nested-component import ordinal `k` (the argument
    /// passed to `Origin::Import(k)` inside the nested's
    /// [`resolve_resource_slot`]), locate the outer's `ResourceId`
    /// that was supplied to satisfy that import, if any.
    fn resource_id_for_import(
        &self,
        nested_component: &Component,
        import_ordinal: u32,
    ) -> Option<ResourceId> {
        let imp = nested_component.imports.get(import_ordinal as usize)?;
        let name = imp.name.name.as_ref();
        let outer_ty = self.type_import_bindings.get(name)?;
        self.outer_type_idx_to_id.get(&outer_ty.0).copied()
    }
}

/// [`TypeResolver`] shim that walks a [`Component`]'s type-idx space
/// via [`resolve_type_def`] and unwraps to [`DefValType`]. Used at
/// bind time to feed [`wasmcm_adapter_gen::generate_lift_adapter`]
/// the `TypeIdx` payloads it needs to flatten aggregate params /
/// results.
///
/// Non-`Defined` typedef bodies (imports, aliases resolving to a func
/// type, ...) return `None`; the generator then errors with
/// [`GenError::UnresolvedTypeRef`] and the runtime falls back to the
/// interpreter for that export.
struct ComponentTypeResolver<'a>(&'a Component);

impl TypeResolver for ComponentTypeResolver<'_> {
    fn resolve(&self, idx: TypeIdx) -> Option<&DefValType> {
        match resolve_type_def(self.0, idx)? {
            TypeDef::Defined(dvt) => Some(dvt),
            _ => None,
        }
    }
}

/// Runtime-side representation of a `component.core_instances[i]`
/// slot. Two flavours:
///
/// - [`Self::Engine`] — the classic form: the runtime called
///   [`HostEngine::instantiate`] on an underlying core module and holds
///   the engine's [`InstanceHandle`]. Export lookups (`resolve_core_func`,
///   `resolve_core_mem`, ...) round-trip through the engine's
///   `instance_export_*` methods.
/// - [`Self::Inline`] — the "bag-of-exports" (`CoreInstance::InlineExports`)
///   form: no engine-side instance exists; the runtime pre-resolved
///   each inline export at instantiate time into a concrete handle and
///   stashed the (name → handle) map on [`InlineCoreInstance`]. Export
///   lookups hit the map directly.
pub(crate) enum RuntimeCoreInstance {
    Engine(InstanceHandle),
    Inline(InlineCoreInstance),
}

/// Bag-of-exports side of [`RuntimeCoreInstance`]. Each per-sort map
/// keys `String` (the export name) to a concrete engine-issued handle,
/// resolved once at instantiate time.
#[derive(Default)]
pub(crate) struct InlineCoreInstance {
    pub(crate) funcs: BTreeMap<String, FuncHandle>,
    pub(crate) mems: BTreeMap<String, MemoryHandle>,
    pub(crate) tables: BTreeMap<String, TableHandle>,
    pub(crate) globals: BTreeMap<String, GlobalHandle>,
    /// Diagnostic-only: for each func name in the bag, a short
    /// description of the `component.core_funcs[cfx].origin` that
    /// produced the handle (`Alias(#N)` or `Canon(#N)`).  Consulted
    /// only on the bag-of-exports type-mismatch failure path so the
    /// operator can trace WHICH canon-lower ordinal or WHICH alias
    /// emitted the wrong-shape entry.
    pub(crate) func_origins: BTreeMap<String, String>,
}

impl core::fmt::Debug for RuntimeCoreInstance {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Engine(h) => f.debug_tuple("Engine").field(h).finish(),
            Self::Inline(_) => f.write_str("Inline(<bag-of-exports>)"),
        }
    }
}

/// Task-67: walk a target core module's declared imports ourselves,
/// straight off the module bytes.
///
/// [`RuntimeState::instantiate`] used to consult
/// [`wasmcm_host_api::engine::HostEngine::module_imports`] for this; the
/// WIT-native embedder lanes' `host-module-import-at` implementations
/// (Node's `transport-impl.mjs`, JVM's `JvmTransportPrimitives.java`)
/// serve a header-only descriptor row with an empty
/// `decode_extern_type` payload, so
/// `wasmcm_runtime_guest::host_engine::HostEngineWasm::module_imports`
/// skips every row and returns an empty [`Vec`]. The runtime then
/// walked zero declared imports, produced an empty [`ExternImport`]
/// slice, and — post-Task-61A — routed it through
/// `host-instantiate-with-imports` where the host tripped a
/// `LinkError` (Node harness receipt:
/// `NODE_LANE_WASMCM_RUNTIME_EMPTY_IMPORTS_FRAME_GAP`; JVM WIT-native
/// lane sees the same).
///
/// The wasmcm-runtime crate already owns the raw core-module bytes
/// (they live on [`wasmcm_ir::CoreModule::bytes`] after parse); the
/// fix is to introspect them directly via [`wasmparser::Parser`], the
/// same parser the enclosing `wasmcm_parser` crate uses. Doing the
/// walk here decouples the runtime from any single engine's
/// introspection quality, which is the right architectural stance
/// regardless — the runtime knows what it planned; the engine is a
/// wire endpoint, not a source of truth.
///
/// Returns imports in wire order. Tag imports (rare, exception-
/// handling proposal) are skipped — the runtime does not wire them at
/// this milestone and `extern_binding_from_source` has no arm for
/// them.

impl<E: HostEngine> Runtime<E> {
    /// Construct a new runtime around `engine`.
    ///
    /// The generated-adapter path is enabled by default
    /// ([`AdapterPolicy::AutoCompile`]) — every canon-lift-backed
    /// export whose shape the R1 generator accepts is fed through
    /// [`wasmcm_adapter_gen::generate_lift_adapter`] at bind time and
    /// the resulting core-Wasm bytes are compiled via
    /// [`HostEngine::compile`]. See [`Self::set_adapter_policy`] to
    /// switch it off for callers that want the pre-M10 behaviour.
    #[must_use]
    pub fn new(engine: E) -> Self {
        Self {
            engine,
            next_instance_id: 0,
            adapter_cache: BTreeMap::new(),
            adapter_policy: AdapterPolicy::AutoCompile,
            plan_enabled: true,
            reentrancy: reentrancy::ReentrancyGuard::new(),
            async_task: Arc::new(nospin::Mutex::new(AsyncTaskTable::default())),
            trampoline_plan_used_count: Arc::new(AtomicUsize::new(0)),
            trampoline_plan_fallback_count: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Override the generated-adapter policy. See [`AdapterPolicy`]
    /// for the two arms — the default is [`AdapterPolicy::AutoCompile`],
    /// callers that want pre-M10 behaviour (no generation at bind
    /// time, straight to the interpreter path) opt into
    /// [`AdapterPolicy::Disabled`].
    pub const fn set_adapter_policy(&mut self, policy: AdapterPolicy) {
        self.adapter_policy = policy;
    }

    /// The current generated-adapter policy.
    #[must_use]
    pub const fn adapter_policy(&self) -> AdapterPolicy {
        self.adapter_policy
    }

    /// M10 R3 (ADR-007): toggle the precompiled marshal plan.
    ///
    /// The plan is enabled by default. Disabling it — via
    /// `set_marshal_plan_enabled(false)` — keeps every other R3 wire
    /// intact (adapter still compiled, adapter still dispatched via
    /// the wasmtime frame) but forces the call-time marshalling to go
    /// through the interpreter walker in
    /// `marshal::lower_flat_value` / `marshal::lift_flat_value` for
    /// both params and results.
    ///
    /// Bench harnesses use this to isolate the plan's contribution
    /// from the compiled-adapter wire's contribution. Product code
    /// SHOULD leave the default (`true`); the two paths return
    /// byte-identical results for the plan's covered surface (see
    /// `r3_plan_and_interpreter_agree_on_*` tests in
    /// `tests/m10_generated_adapter.rs`).
    pub const fn set_marshal_plan_enabled(&mut self, enabled: bool) {
        self.plan_enabled = enabled;
    }

    /// Whether the M10 R3 precompiled marshal plan is engaged for
    /// eligible exports. See [`Self::set_marshal_plan_enabled`].
    #[must_use]
    pub const fn marshal_plan_enabled(&self) -> bool {
        self.plan_enabled
    }

    /// How many unique `(FuncType, CanonOpts-fingerprint)` cache
    /// entries the runtime has compiled so far. Exposed so tests +
    /// benches can assert on adapter reuse across multiple
    /// instantiations of the same shape.
    #[must_use]
    pub fn adapter_cache_len(&self) -> usize {
        self.adapter_cache.len()
    }

    /// R3-Lower B1.2 (ADR-009 Phase 2): cumulative count of canon-lower
    /// trampoline invocations that took the [`plan::MarshalPlan`] fast
    /// path (built by [`Self::mint_host_callback_handle_with_local`]
    /// at mint time and used in the trampoline closure at call time
    /// via [`plan::lift_params_via_plan`] + [`plan::lower_result_via_plan`]).
    ///
    /// Together with [`Self::trampoline_plan_fallback_count`], this
    /// covers every `with_local` (memfree) trampoline dispatch: fast
    /// path when the plan built, fallback when it didn't. Zero on a
    /// fresh runtime; increments unconditionally when the plan
    /// short-circuits the interpreter walker.
    ///
    /// This is R3-Lower's honest observability wire — for a plan-
    /// covered signature (scalar / record / tuple / enum / flags /
    /// own / borrow), this counter equals the total call count for
    /// that trampoline. For memory-mode / variant / option / result
    /// signatures the plan is not built at mint time and every call
    /// increments the fallback counter instead. See ADR-009 §Phase 2.
    #[must_use]
    pub fn trampoline_plan_used_count(&self) -> usize {
        self.trampoline_plan_used_count.load(Ordering::Relaxed)
    }

    /// R3-Lower B1.2 (ADR-009 Phase 2): cumulative count of canon-lower
    /// trampoline invocations that fell through to the interpreter
    /// path — either because the plan build returned `None` for a
    /// shape outside the R3 covered surface at mint time, or because
    /// [`Self::marshal_plan_enabled`] was false at mint time.
    ///
    /// Symmetric to [`Self::trampoline_plan_used_count`]; see that
    /// method's docstring for the observability contract.
    #[must_use]
    pub fn trampoline_plan_fallback_count(&self) -> usize {
        self.trampoline_plan_fallback_count.load(Ordering::Relaxed)
    }

    /// ADR-015 test helper (`#[doc(hidden)]`, not part of the stable
    /// API): acquire a MAY_ENTER entry ticket for `owner` on this
    /// runtime's shared guard. Used by
    /// `tests/reentrancy_invariants.rs` to pin the Gap-A / Gap-C
    /// enforcement without needing a HostCallback with borrow-escaping
    /// closure state.
    ///
    /// The `class` argument routes through the D-009 pre-empt call
    /// classification — pass [`PreemptClass::Normal`] for the classic
    /// Gap-A / Gap-C shapes, [`PreemptClass::Preempt`] to observe the
    /// bypass path.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::ReentryIntoInstance`] if `owner` is already in
    /// the guard's active set and `class == PreemptClass::Normal` —
    /// same behaviour the runtime's own `call_export` gate sees.
    #[doc(hidden)]
    pub fn __reentrancy_test_enter(
        &self,
        owner: InstanceOwner,
        class: PreemptClass,
    ) -> Result<reentrancy::EntryTicket, RuntimeError> {
        self.reentrancy
            .try_enter(owner, "__reentrancy_test_enter", class)
    }

    /// Trap-recovery: clear EVERY entry on the runtime-scoped
    /// MAY_ENTER guard. Complements
    /// [`RuntimeInstance::force_release_reentry_entry_for_recovery`]
    /// for the case where a deep trap unwound tickets for multiple
    /// instances (outer→delegate→inner chain), and the caller doesn't
    /// hold every relevant instance handle.
    ///
    /// Returns the number of entries cleared. Zero on a clean guard —
    /// safe to call unconditionally at recovery time.
    ///
    /// # When NOT to call this
    ///
    /// See [`reentrancy::ReentrancyGuard::force_release_all_stale`] —
    /// same discipline as the per-instance variant. Do not call while
    /// any legitimate `call_export` is JSPI-parked.
    pub fn force_release_all_reentry_entries_for_recovery(&self) -> usize {
        self.reentrancy.force_release_all_stale()
    }

    /// Mint the next [`InstanceOwner`] ordinal, wrapping at
    /// `u32::MAX`. Called once per top-level or nested
    /// [`Self::instantiate_with_ref_imports`] invocation so every
    /// [`RuntimeInstance`] this runtime produces has a distinct
    /// identity that its [`ResourceTable`]s stamp on every entry.
    fn mint_instance_owner(&mut self) -> InstanceOwner {
        let id = self.next_instance_id;
        self.next_instance_id = self.next_instance_id.wrapping_add(1);
        InstanceOwner::new(id)
    }

    /// Borrow the underlying engine.
    pub const fn engine(&self) -> &E {
        &self.engine
    }

    /// Mutably borrow the underlying engine.
    pub const fn engine_mut(&mut self) -> &mut E {
        &mut self.engine
    }

    /// Instantiate a parsed component.
    ///
    /// The Component is taken as an [`Arc`] so [`RuntimeInstance`]
    /// can hold a strong reference for the recursive type-walker used
    /// by [`RuntimeInstance::call_export`]. Callers who no longer need
    /// their local handle can pass `Arc::new(component)` directly.
    ///
    /// # Flow
    ///
    /// 1. Reject any feature the runtime cannot honour at this
    ///    milestone (async, streams, futures, ...).
    /// 2. Compile each embedded core module via
    ///    [`HostEngine::compile`].
    /// 3. Instantiate each core-instance definition.
    /// 4. For each canon-lift-backed export, resolve its canon opts
    ///    into runtime handles and cache the resulting
    ///    internal export binding.
    ///
    /// This entry point calls [`Self::instantiate_with_imports`] with
    /// an empty imports map, so any component that declares
    /// component-level imports lands as
    /// [`RuntimeError::UnsatisfiedImport`].
    ///
    /// # Errors
    ///
    /// [`RuntimeError::Engine`] on adapter failures,
    /// [`RuntimeError::Unsupported`] for any out-of-scope construct,
    /// [`RuntimeError::UnsatisfiedImport`] when the component declares
    /// imports (use [`Self::instantiate_with_imports`] instead).
    pub fn instantiate(
        &mut self,
        component: Arc<Component>,
    ) -> Result<RuntimeInstance, RuntimeError> {
        self.instantiate_with_imports(component, BTreeMap::new())
    }

}

/// Test-only probe: drive `resolve_local_or_outer` on an outer
/// TypeIdx to observe the marshal-side projection walker's outcome.
/// Exists so out-of-workspace fixture-driven repros (e.g. the
/// opencv F.6 marshal repro) can observe the walker without going
/// through Runtime::instantiate. Not part of the public API.
#[doc(hidden)]
pub fn __marshal_probe_resolve_local_or_outer(
    component: &Component,
    idx: TypeIdx,
) -> Result<TypeDef, RuntimeError> {
    marshal::resolve_local_or_outer_public(component, None, idx)
        .map(|cow| cow.into_owned())
}

/// Test-only probe: run flatten_vt on a ValType through the same
/// path resolve_canon_opts exercises.  Complement to
/// [`__marshal_probe_resolve_local_or_outer`].
#[doc(hidden)]
pub fn __marshal_probe_flatten_vt(
    component: &Component,
    vt: &wasmcm_ir::ValType,
) -> Result<alloc::vec::Vec<wasmcm_canonical::CoreFlatType>, RuntimeError> {
    marshal::flatten_vt(component, vt)
}

impl<E: HostEngine> Runtime<E> {
    /// Instantiate a parsed component, supplying satisfying instances
    /// for each component-level import (M7 composition entry point).
    ///
    /// `imports` maps each import's wire name to an
    /// [`ImportedInstance`] whose exports satisfy the import. At
    /// instantiate time the runtime checks that every import in
    /// `component.imports` has a corresponding entry in the map and
    /// (for func-typed imports) that the referenced instance exports
    /// something under the same name. The mutable borrow on the
    /// [`ImportedInstance::Instance`] variant's `instance` field is
    /// only live for the duration of this call — the returned
    /// [`RuntimeInstance`] does not retain it.
    ///
    /// # Deferred at M7
    ///
    /// Once instantiation succeeds, cross-component *invocation*
    /// (guest code calling through a component-level func import) is
    /// still gated behind the dispatcher-callback wiring the host
    /// engine surface does not yet expose (see
    /// `wasmcm_host_api::FuncBinding::callback_id`). Any component
    /// that reaches for that path lands as
    /// [`RuntimeError::Unsupported`] at bind time — for example, a
    /// canon `lower` entry or a non-empty core-instance instantiate
    /// arg list will refuse. The API surface is stable; the runtime
    /// will grow the actual proxy wiring once the adapter can
    /// register a host-provided core func.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnsatisfiedImport`] if any component-level
    /// import name is missing from `imports`,
    /// [`RuntimeError::ImportedExportMissing`] if a supplied instance
    /// does not export the expected name,
    /// [`RuntimeError::Unsupported`] on out-of-scope constructs.
    // Signature dictated by the M7 API surface — the map is
    // consumed conceptually (the caller relinquishes it for the
    // duration of the call) even though internally we only read it.
    #[allow(clippy::needless_pass_by_value)]
    pub fn instantiate_with_imports(
        &mut self,
        component: Arc<Component>,
        imports: BTreeMap<String, ImportedInstance<'_>>,
    ) -> Result<RuntimeInstance, RuntimeError> {
        // ADR-0026 F.6 (2026-08-10): Component now always carries an
        // always-present `synthetic_type_store: Arc<spin::Mutex<...>>`
        // (populated by the projection walker on first use). No attach
        // step needed — the sidecar is there from parse time.
        // Convert the public enum into the crate-private
        // [`RefImportSource`] shape; the M7 API surface still asks
        // for `&mut` on the `Instance` variant for future-proofing
        // (cross-component invocation may one day mutate the source
        // instance), but every existing validation and delegate-binding
        // read-only op only needs `&`. Wall 2's `HostCallback` variant
        // is `Arc`-cloned so the eventual dispatcher lookup on the
        // built [`RuntimeInstance`] outlives the instantiate call.
        // Wall 11 (provider-side ordering translation): pre-index the
        // outer component's declared import types by wire name so each
        // HostCallback source can snapshot the FULL provider's
        // function-name list at construction time. Nested-component
        // canon-lowers whose target interface is a subset of the
        // provider consult the snapshot to translate their
        // subset-local `func_slot` back to the FULL provider's
        // dispatch index — see [`extract_iface_func_names`] for the
        // rationale.
        let mut import_ty_by_name: BTreeMap<&str, TypeIdx> = BTreeMap::new();
        for imp in &component.imports {
            if let ExternType::Instance(idx) = imp.ty {
                import_ty_by_name.insert(imp.name.name.as_ref(), idx);
            }
        }
        let by_ref: BTreeMap<String, RefImportSource<'_>> = imports
            .iter()
            .map(|(k, v)| {
                let src = match v {
                    ImportedInstance::Instance { instance } => RefImportSource::Instance(instance),
                    ImportedInstance::HostCallback {
                        provider_id,
                        num_funcs,
                        dispatch,
                        memory,
                    } => {
                        let provider_func_names = import_ty_by_name
                            .get(k.as_str())
                            .map(|idx| extract_iface_func_names(&component, *idx))
                            .unwrap_or_default();
                        RefImportSource::HostCallback {
                            provider_id: *provider_id,
                            num_funcs: *num_funcs,
                            dispatch: alloc::sync::Arc::clone(dispatch),
                            memory: memory.clone(),
                            provider_func_names: alloc::sync::Arc::new(provider_func_names),
                        }
                    }
                };
                (k.clone(), src)
            })
            .collect();
        self.instantiate_with_ref_imports(component, &by_ref, None)
    }

    /// Internal shared entry point used by both the public
    /// [`Self::instantiate_with_imports`] and the recursive nested-
    /// component instantiation loop that materialises
    /// [`ComponentInstance::Instantiate`] entries.
    ///
    /// The recursion never has a caller-owned `ImportedInstance` to
    /// hand in — it satisfies the nested component's imports from
    /// sibling nested instances it already built in the current pass,
    /// which are only ever accessible as `&RuntimeInstance` under a
    /// live `&mut self.nested_instances` borrow. Threading them
    /// through a `BTreeMap<String, &RuntimeInstance>` keeps that
    /// borrow-checker-friendly.
    #[allow(clippy::too_many_lines)]
    fn instantiate_with_ref_imports(
        &mut self,
        component: Arc<Component>,
        imports: &BTreeMap<String, RefImportSource<'_>>,
        parent_ctx: Option<&ParentInstantiationContext<'_>>,
    ) -> Result<RuntimeInstance, RuntimeError> {
        // Match every component-level import against the caller-
        // supplied map. Nested components (definitions) are fine —
        // they're inert `Arc<Component>` payloads until something
        // instantiates them via a component-instance entry.
        Self::validate_ref_imports(&component, imports)?;
        // M12a+M12b+M12c+M12d+M12e-alpha (2026-07-26): four features
        // are retired from the eager refuse-set —
        // `Feature::ErrorContext` (executable via `Canon::ErrorContext*`
        // arms, backed by a per-instance `ErrorContextTable`),
        // `Feature::Future` (tier A resolve-then-read via
        // `Canon::Future*`), `Feature::Stream` (tier A bounded buffered
        // producer-then-consumer via `Canon::Stream*` arms backed by
        // [`StreamTable`]), and `Feature::Async` (async-task minimal via
        // `Canon::TaskReturn` / `Canon::Context*` / `Canon::Backpressure*`
        // arms, plus M12e-alpha's diagnostic-only trampolines for
        // waitables / task.cancel / subtask.* that trap at invocation
        // time with an M12e-beta scheduler pointer). Only threads /
        // shared-threads / legacy values / map-type / fixed-length list
        // remain refused here; ANY canon that still surfaces as
        // `Canon::Deferred(_)` at synthesis time trips the per-canon-
        // lower diagnostic — narrow refusal at the exact op rather than
        // blanket at the feature level. See
        // `docs/holdout-1-async-cm-scoping.md` §M12d-e and
        // `docs/m12e-scheduler-design.md` for what still gates on the
        // scheduler.
        for feature in [
            wasmcm_ir::Feature::Threads,
            wasmcm_ir::Feature::SharedThreads,
            wasmcm_ir::Feature::Values,
            wasmcm_ir::Feature::MapType,
            wasmcm_ir::Feature::FixedLengthList,
        ] {
            if component.features_used.has(feature) {
                return Err(RuntimeError::Unsupported(feature_label(feature).into()));
            }
        }
        // M12e-beta.1: when the `scheduler-fiber` feature is OFF the
        // per-op trampolines for waitable-set.wait / task.cancel /
        // subtask.{cancel,drop} still trap at invocation time (no
        // scheduler is on the stack to consult), so a component that
        // reaches them gets the same clean-refuse UX at first-touch as
        // in M12e-alpha.  We do NOT flip the eager `Feature::Async`
        // refuse back on because doing so would silently regress
        // async-flavoured components that never reach a suspend point
        // (e.g. an `async` lift whose body only touches `task.return`
        // — M12c's tests exercise exactly that shape).  Instead the
        // refuse-set stays narrow and the individual op traps carry
        // the diagnostic-rich pointer at `scheduler-fiber` when it's
        // off. See `docs/m12e-scheduler-design.md` §4-6 for the
        // async-feature-gate discussion.

        let mut modules: Vec<ModuleHandle> = Vec::with_capacity(component.core_modules.len());
        for m in &component.core_modules {
            let handle = self.engine.compile(&m.bytes)?;
            modules.push(handle);
        }

        // M6 → wit-bindgen 0.36+ carryover: mint this instance's owner
        // and build the shared canon-resource registry BEFORE the
        // core-instance materialisation loop. The loop can synthesise
        // trampolines for `Canon::ResourceNew` / `Canon::ResourceDrop`
        // / `Canon::ResourceRep` core-func imports (wit-bindgen 0.36+
        // emits these as guest core-func imports rather than routing
        // through a host driver), and each trampoline captures an
        // `Arc` clone of the registry. See [`CanonResourceRegistry`]
        // for the lock-discipline rationale.
        let owner = self.mint_instance_owner();
        let (initial_tables, initial_type_idx_to_id) =
            build_resource_id_index(&component, owner, parent_ctx);
        // Refuse wire-level nonsense: every `Canon::Resource*` entry
        // must name a resource type this component knows about. This
        // check used to run alongside the tables' construction later
        // in the flow; running it here means the trampolines
        // synthesised by the core-instance loop can trust that every
        // `Canon::Resource*` ordinal they touch resolves.
        //
        // Wall 12: `Canon::ResourceDrop` accepts either a *defined* or
        // an *imported* resource type — the guest may drop a handle
        // to any resource it holds, including host-imported ones
        // (wit-bindgen 0.36+ emits `resource.drop T` on aliased
        // imports). `Canon::ResourceNew` and `Canon::ResourceRep`
        // stay tighter: the CM spec restricts them to *defined*
        // resource types (the guest can only mint / peek reps for
        // resources it owns the identity of).
        for canon in &component.canon {
            let (target, require_defined) = match canon {
                Canon::ResourceNew(t) | Canon::ResourceRep(t) => (*t, true),
                Canon::ResourceDrop(t) => (*t, false),
                _ => continue,
            };
            let known = initial_type_idx_to_id.contains_key(&target.0);
            if !known {
                return Err(RuntimeError::UnknownResourceType { type_idx: target });
            }
            if require_defined {
                let is_defined = matches!(
                    resolve_resource_slot(&component, target),
                    Some(ResourceSlot::Defined(_))
                );
                if !is_defined {
                    return Err(RuntimeError::UnknownResourceType { type_idx: target });
                }
            }
        }
        // Session-14 (m12c follow-up, Option 2): the per-instance
        // TypeIdx → ResourceId map is now owned by this
        // RuntimeInstance via [`InstanceResources`] — no longer
        // merged into the shared registry. This isolates outer and
        // nested TypeIdx spaces structurally, so a shim TypeIdx that
        // numerically collides with an outer TypeIdx can no longer
        // silently overwrite the outer's mapping (the sharpness
        // documented at commit 55ac6fc). Tables still share via the
        // merge below when parent-sharing is active.
        let type_idx_to_id: Arc<BTreeMap<u32, ResourceId>> =
            Arc::new(initial_type_idx_to_id);
        // §16.9.1: enumerate the resource types this component imports
        // `[resource-rep]T` for — the wit-bindgen 0.44+ dialect where
        // the wire is the opaque handle-index the guest re-hands to
        // `resource.rep` to reach the rep pointer. Used by
        // `synthesize_resource_new_trampoline` and by `wire_of` to
        // pick the wire convention. See
        // [`InstanceResources::types_with_rep_import`] for the two-
        // dialect story.
        let mut types_with_rep_import: BTreeSet<ResourceId> = BTreeSet::new();
        for canon in &component.canon {
            if let Canon::ResourceRep(target) = canon {
                if let Some(id) = type_idx_to_id.get(&target.0).copied() {
                    types_with_rep_import.insert(id);
                }
            }
        }
        let types_with_rep_import = Arc::new(types_with_rep_import);
        let registry: SharedResourceRegistry = if let Some(parent) = parent_ctx {
            // Session-13 fix (path #1, still load-bearing): share
            // the outer's registry with this nested instance so a
            // wit-bindgen 0.60 shim's host-facing method call
            // resolves its (locally-typed) `borrow<view-session>`
            // self-arg to the outer's ResourceId (via this nested's
            // own `type_idx_to_id`, seeded from
            // [`ParentInstantiationContext`]) and finds the entry
            // the outer's guest core wrote there through
            // `resource.new`.
            //
            // Merge any new table shells this nested built into the
            // shared registry. `or_insert` keeps the outer's version
            // when both sides address the same `ResourceId`, which
            // is the shim/outer overlap for the driving case.
            {
                let mut reg = parent.resources.lock();
                for (id, table) in initial_tables {
                    reg.tables.entry(id).or_insert(table);
                }
            }
            Arc::clone(&parent.resources)
        } else {
            Arc::new(nospin::Mutex::new(CanonResourceRegistry {
                tables: initial_tables,
                owner,
                error_contexts: ErrorContextTable::new(),
                futures: FutureTable::default(),
                waitable_sets: WaitableSetTable::default(),
                streams: StreamTable::default(),
            }))
        };
        let resources = InstanceResources {
            registry,
            // nm3 (F2 landing): fresh per-instance observer map. Kept
            // separate from a parent's registry (which composes across
            // wac-plug siblings) because a "guest dropped an imported
            // resource" observer is semantically owned by the
            // registrant — a nested instance's host driver has its own
            // observer table and should not receive notifications for
            // an outer's drops or vice versa.
            imported_drop_observers: Arc::new(nospin::Mutex::new(BTreeMap::new())),
            owner,
            type_idx_to_id,
            types_with_rep_import,
        };

        let mut core_instances: Vec<RuntimeCoreInstance> =
            Vec::with_capacity(component.core_instances.len());
        // Track pending canon-lowered core funcs so an
        // `Origin::Canon(_)` core-func alias can synthesize a
        // callback-backed [`FuncHandle`] on demand. Populated lazily
        // — the map only grows when a canon-lower target is actually
        // referenced by a core-instance's inline export or an
        // instantiate-arg. See `resolve_core_func` for how the map is
        // consulted.
        let mut synthesized_canon_lower_cache: BTreeMap<u32, FuncHandle> = BTreeMap::new();

        // Reactor init: functions we detect as
        // wasm-component-ld start-shim invocation targets. They're
        // captured during the core-instance loop and invoked at the
        // end of instantiate, once every host-callback trampoline is
        // wired, so a Suspending WASI import their ctors reach can
        // yield through this call's Promising frame. See
        // `detect_wasi_reactor_start_shim`. Kept in wire order so a
        // multi-module reactor component's inits fire in the same
        // sequence `WebAssembly.instantiate` would have used.
        let mut deferred_reactor_init: alloc::vec::Vec<FuncHandle> =
            alloc::vec::Vec::new();

        for (ci_idx, ci) in component.core_instances.iter().enumerate() {
            match ci {
                CoreInstance::Instantiate { module, args } => {
                    let module_handle = *modules.get(module.0 as usize).ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "core-instance references a module index outside the module space"
                                .into(),
                        )
                    })?;
                    let inst = if args.is_empty() {
                        let no_imports: [ExternImport; 0] = [];
                        self.engine.instantiate(module_handle, &no_imports)?
                    } else {
                        // Group args by their `name` — each arg
                        // supplies items under a module namespace, and
                        // the target module's import list uses that
                        // (module_ns, name) pair to name the item.
                        let mut ns_to_source: BTreeMap<&str, &RuntimeCoreInstance> =
                            BTreeMap::new();
                        for arg in args {
                            let ns = component.strings.get(arg.name).ok_or_else(|| {
                                RuntimeError::Unsupported(alloc::format!(
                                    "core-instance #{ci_idx} arg names an interned string \
                                     missing from the string table",
                                ))
                            })?;
                            let src =
                                core_instances.get(arg.instance.0 as usize).ok_or_else(|| {
                                    RuntimeError::Unsupported(alloc::format!(
                                        "core-instance #{ci_idx} arg refers to core-instance \
                                         #{src} which was not yet materialised (wire-order \
                                         violation)",
                                        src = arg.instance.0,
                                    ))
                                })?;
                            if ns_to_source.insert(ns, src).is_some() {
                                return Err(RuntimeError::Unsupported(alloc::format!(
                                    "core-instance #{ci_idx} declares two args under the same \
                                     module namespace '{ns}'"
                                )));
                            }
                        }
                        // Walk the target module's declared imports
                        // and satisfy each one from the appropriate
                        // arg's source instance. Each import is bound
                        // by-handle via `ExternBinding::{CoreFunc,
                        // Memory, Table, Global}` — no host callbacks
                        // involved; the engine wires them directly.
                        //
                        // Task-67: introspect the module's declared
                        // imports off the raw bytes rather than calling
                        // `self.engine.module_imports(module_handle)`.
                        // WIT-native lanes' `host-module-import-at`
                        // returns a header-only descriptor (no
                        // payload) and the runtime-guest decoder skips
                        // those rows, so the engine hook silently
                        // returned an empty list on Node / JVM
                        // WIT-native — the runtime would then hand
                        // `engine.instantiate` zero bindings for a 3-
                        // import module and the host would `LinkError`
                        // (Node harness receipt:
                        // `NODE_LANE_WASMCM_RUNTIME_EMPTY_IMPORTS_FRAME_GAP`).
                        // Parsing the module ourselves (via the same
                        // wasmparser wasmcm-parser uses) is engine-
                        // independent and matches what the direct
                        // native lane (WasmtimeCoreEngine) already
                        // reports. See `parse_core_module_imports`
                        // doc-block.
                        let core_module_bytes: &[u8] = &component
                            .core_modules
                            .get(module.0 as usize)
                            .ok_or_else(|| {
                                RuntimeError::Unsupported(alloc::format!(
                                    "core-instance #{ci_idx} instantiate: target module \
                                     idx {mi} is outside the module space during \
                                     ext-import walk",
                                    mi = module.0,
                                ))
                            })?
                            .bytes;
                        let module_imports = parse_core_module_imports(core_module_bytes)?;
                        let mut ext_imports: Vec<ExternImport> =
                            Vec::with_capacity(module_imports.len());
                        for (key, ext_ty) in &module_imports {
                            let src = ns_to_source.get(key.module.as_str()).ok_or_else(|| {
                                RuntimeError::Unsupported(alloc::format!(
                                    "core-instance #{ci_idx} instantiate: import ({module} :: \
                                     {name}) has no matching (with \"{module}\" ...) arg",
                                    module = key.module,
                                    name = key.name,
                                ))
                            })?;
                            let binding = extern_binding_from_source(src, &key.name, ext_ty, key)?;
                            // Bag-of-exports validation + diagnostic
                            // dump: verify the picked CoreFunc handle's
                            // stored FuncType matches the module's
                            // declared import type BEFORE shipping to
                            // the engine.  On mismatch, dump the whole
                            // `inline.funcs` map so the operator can
                            // read off which name in the bag holds the
                            // shape the import expected (identifies
                            // off-by-one / permutation between the
                            // component's IR encoding and the target
                            // module's import wire).
                            if let ExternBinding::CoreFunc(fh) = &binding {
                                if let wasmcm_host_api::ExternalType::Func(expected) = ext_ty {
                                    let actual = self.engine.func_type_of(*fh);
                                    // Same sentinel-skip as the sibling
                                    // validation site around line 2970:
                                    // engines whose introspection cannot
                                    // see a core-func's signature return
                                    // `FuncType { params: [], results: [] }`
                                    // from [`HostEngine::func_type_of`]
                                    // (documented on the trait method).
                                    // The runtime-guest engine on JS
                                    // hosts hits this whenever
                                    // `WebAssembly.Function.type()` is
                                    // unavailable (production Node,
                                    // Safari, Firefox); we cannot tell
                                    // that sentinel from a genuine
                                    // `() -> ()` handle, so the pre-
                                    // check has nothing reliable to
                                    // test — skip. The downstream
                                    // engine's linker still raises
                                    // `unlinkable` on a real mismatch
                                    // (with a less specific message).
                                    let actual_is_unknown =
                                        actual.params.is_empty() && actual.results.is_empty();
                                    if !actual_is_unknown && &actual != expected {
                                        let bag_dump = match src {
                                            RuntimeCoreInstance::Inline(inline) => {
                                                let mut rows: alloc::vec::Vec<alloc::string::String> =
                                                    alloc::vec::Vec::new();
                                                for (nm, h) in &inline.funcs {
                                                    let ft = self.engine.func_type_of(*h);
                                                    let origin = inline
                                                        .func_origins
                                                        .get(nm)
                                                        .cloned()
                                                        .unwrap_or_else(|| {
                                                            "<no origin captured>".into()
                                                        });
                                                    rows.push(alloc::format!(
                                                        "\n    '{}' -> {ft:?}  from {origin}",
                                                        nm
                                                    ));
                                                }
                                                rows.sort();
                                                let joined: alloc::string::String =
                                                    rows.into_iter().collect();
                                                alloc::format!("Inline funcs bag:{joined}")
                                            }
                                            RuntimeCoreInstance::Engine(_) => {
                                                alloc::string::String::from(
                                                    "source is Engine — bag dump not applicable"
                                                )
                                            }
                                        };
                                        // Also dump the target module's
                                        // full import list — pairs with
                                        // the bag dump so name-vs-position
                                        // skew reads off directly.  Order
                                        // is the module's wire order, so
                                        // (import #N ↔ bag['name']) is a
                                        // simple visual match.
                                        let mut mod_rows: alloc::vec::Vec<alloc::string::String> =
                                            alloc::vec::Vec::new();
                                        for (mkey, mty) in &module_imports {
                                            mod_rows.push(alloc::format!(
                                                "\n    #{i} ('{m}'::'{n}') -> {t:?}",
                                                i = mod_rows.len(),
                                                m = mkey.module,
                                                n = mkey.name,
                                                t = mty,
                                            ));
                                        }
                                        let module_dump: alloc::string::String =
                                            mod_rows.into_iter().collect();
                                        // Dump the entire canon space so
                                        // canon ordinals named in the
                                        // per-name origin annotations
                                        // resolve to concrete
                                        // `Canon::Lower { func, opts }` /
                                        // `TaskReturn { result, opts }` /
                                        // etc. records here.  Bounded by
                                        // component.canon.len() — small
                                        // for real components (< 60 on
                                        // adapter-wasm-cm).
                                        let mut canon_rows: alloc::vec::Vec<alloc::string::String> =
                                            alloc::vec::Vec::new();
                                        for (i, canon) in component.canon.iter().enumerate() {
                                            canon_rows.push(alloc::format!(
                                                "\n    #{i} -> {canon:?}"
                                            ));
                                        }
                                        let canon_dump: alloc::string::String =
                                            canon_rows.into_iter().collect();
                                        // Dump component.types_by_idx —
                                        // each TypeIdx's origin + chased
                                        // TypeDef body — so canons
                                        // referencing TypeIdx (e.g.
                                        // `TaskReturn { result: Some(Ref
                                        // (TypeIdx(N))) }`) resolve to
                                        // concrete DefValType records the
                                        // operator can hand-flatten
                                        // against CanonicalABI.
                                        let mut ty_rows: alloc::vec::Vec<alloc::string::String> =
                                            alloc::vec::Vec::new();
                                        for (i, resolved) in component.types_by_idx.iter().enumerate() {
                                            let chased = resolve_type_def_alias_ref(
                                                &component,
                                                wasmcm_ir::TypeIdx(i as u32),
                                            );
                                            match chased {
                                                Some(td) => ty_rows.push(alloc::format!(
                                                    "\n    #{i} origin={o:?} -> {td:?}",
                                                    o = resolved.origin,
                                                )),
                                                None => ty_rows.push(alloc::format!(
                                                    "\n    #{i} origin={o:?} -> <unresolvable>",
                                                    o = resolved.origin,
                                                )),
                                            }
                                        }
                                        let types_dump: alloc::string::String =
                                            ty_rows.into_iter().collect();
                                        // Alias table — resolves
                                        // `origin=Alias(N)` refs to
                                        // concrete Alias variants (needed
                                        // when the resolver returns
                                        // `<unresolvable>` for
                                        // InstanceExport aliases).
                                        let mut alias_rows: alloc::vec::Vec<alloc::string::String> =
                                            alloc::vec::Vec::new();
                                        for (i, alias) in component.aliases.iter().enumerate() {
                                            alias_rows.push(alloc::format!(
                                                "\n    #{i} -> {alias:?}"
                                            ));
                                        }
                                        let aliases_dump: alloc::string::String =
                                            alias_rows.into_iter().collect();
                                        // Direct flatten call for every
                                        // TypeIdx — reveals which type's
                                        // structural flatten is producing
                                        // more slots than wit-bindgen
                                        // expects.  This turned the
                                        // Endive M12c-adjacent smoke's
                                        // off-by-one from "somewhere in
                                        // the flatten walker" into
                                        // "TypeIdx(20)'s alias-projected
                                        // resource body flattens to 5
                                        // slots when it should be 1".
                                        let mut flat_rows: alloc::vec::Vec<alloc::string::String> =
                                            alloc::vec::Vec::new();
                                        for i in 0..component.types_by_idx.len() {
                                            let idx = wasmcm_ir::TypeIdx(i as u32);
                                            let vt = wasmcm_ir::ValType::Ref(idx);
                                            match marshal::flatten_vt_local(&component, None, &vt) {
                                                Ok(f) => flat_rows.push(alloc::format!(
                                                    "\n    #{i}.flat = {f:?} ({} slot(s))",
                                                    f.len(),
                                                )),
                                                Err(e) => flat_rows.push(alloc::format!(
                                                    "\n    #{i}.flat = <err: {e}>",
                                                )),
                                            }
                                        }
                                        let flats_dump: alloc::string::String =
                                            flat_rows.into_iter().collect();
                                        return Err(RuntimeError::Unsupported(alloc::format!(
                                            "core-instance #{ci_idx} import #{iidx} \
                                             ({module}::{name}): declared FuncType {expected:?} \
                                             but the bag-of-exports source picked a CoreFunc \
                                             handle whose stored FuncType is {actual:?}. \
                                             {bag_dump}\nModule imports (target):{module_dump}\n\
                                             Canon space:{canon_dump}\nTypes:{types_dump}\n\
                                             Aliases:{aliases_dump}\nFlats:{flats_dump}",
                                            iidx = ext_imports.len(),
                                            module = key.module,
                                            name = key.name,
                                        )));
                                    }
                                }
                            }
                            ext_imports.push(ExternImport {
                                key: key.clone(),
                                binding,
                            });
                        }

                        // Reactor init shim intercept — if this
                        // core-module IS the wasm-component-ld
                        // start-shim (one func import, no exports,
                        // wasm `(start 0)`), skip its instantiation
                        // entirely: `WebAssembly.instantiate` would
                        // eagerly fire the start section without a
                        // `WebAssembly.promising` frame around it,
                        // trapping any Suspending WASI import a
                        // downstream ctor reaches. Instead capture
                        // the import-bound FuncHandle (the
                        // `_initialize` target the shim would have
                        // called) and invoke it at the end of
                        // instantiate via `engine.call`, which
                        // routes through the host's Promising-
                        // wrapped export path.
                        if let Some(_start_idx) =
                            detect_wasi_reactor_start_shim(core_module_bytes)
                        {
                            // Shim shape guarantees exactly one func
                            // import — [0] is the start-target
                            // binding. Anything else is a bug in the
                            // detector or a caller shape change.
                            let target = match ext_imports.first().map(|e| &e.binding) {
                                Some(ExternBinding::CoreFunc(h)) => *h,
                                other => {
                                    return Err(RuntimeError::Unsupported(alloc::format!(
                                        "core-instance #{ci_idx} matched reactor start-shim \
                                         shape but binding [0] is not CoreFunc: {other:?}"
                                    )));
                                }
                            };
                            deferred_reactor_init.push(target);
                            // Placeholder core-instance so index
                            // numbering stays stable. The shim
                            // publishes no exports, so an empty
                            // Inline bag suffices — any downstream
                            // resolve_core_* against it would fail
                            // with MissingExport, but the shim is a
                            // pure driver and nothing references
                            // it.
                            core_instances.push(RuntimeCoreInstance::Inline(
                                InlineCoreInstance::default(),
                            ));
                            continue;
                        }

                        self.engine.instantiate(module_handle, &ext_imports)?
                    };
                    core_instances.push(RuntimeCoreInstance::Engine(inst));
                }
                CoreInstance::InlineExports(items) => {
                    // Bag-of-exports: no engine-side instance is
                    // created. Each inline export names a SortIdx that
                    // points into one of the component's sort-specific
                    // resolution tables; we walk it back to a concrete
                    // handle right here so `resolve_core_*` doesn't
                    // have to know whether the answer came from an
                    // engine call or a pre-computed map.
                    let mut inline = InlineCoreInstance::default();
                    for item in items {
                        let name = component.strings.get(item.name).ok_or_else(|| {
                            RuntimeError::Unsupported(alloc::format!(
                                "core-instance #{ci_idx} inline export names an interned \
                                 string missing from the string table",
                            ))
                        })?;
                        match item.target {
                            SortIdx::CoreFunc(cfx) => {
                                // Capture the SortIdx origin classification
                                // BEFORE synthesis so the failure diagnostic
                                // can name which canon-lower ordinal / alias
                                // produced this bag entry.  Cheap read of
                                // `component.core_funcs[cfx]`; no synthesis
                                // side-effects.
                                let origin_desc: alloc::string::String =
                                    match component.core_funcs.get(cfx.0 as usize) {
                                        Some(entry) => match entry.origin {
                                            Origin::Alias(a) => alloc::format!(
                                                "CoreFunc({cfx:?}) Alias(#{a})"
                                            ),
                                            Origin::Canon(c) => alloc::format!(
                                                "CoreFunc({cfx:?}) Canon(#{c})"
                                            ),
                                            other => alloc::format!(
                                                "CoreFunc({cfx:?}) origin={other:?}"
                                            ),
                                        },
                                        None => alloc::format!(
                                            "CoreFunc({cfx:?}) <oob>"
                                        ),
                                    };
                                let handle = self.resolve_core_func_with_synth(
                                    &component,
                                    cfx,
                                    &core_instances,
                                    &mut synthesized_canon_lower_cache,
                                    imports,
                                    &resources,
                                )?;
                                // Diagnostic: detect silent overwrite —
                                // two InlineExports items with the same
                                // name resolving to CoreFuncs of
                                // different types.  "Two canon ops
                                // share the same export name" bug shape.
                                if let Some(prev) = inline.funcs.get(name) {
                                    let prev_ty = self.engine.func_type_of(*prev);
                                    let new_ty = self.engine.func_type_of(handle);
                                    if prev_ty != new_ty {
                                        return Err(RuntimeError::Unsupported(alloc::format!(
                                            "core-instance #{ci_idx} inline export '{name}' \
                                             (SortIdx::CoreFunc({cfx:?})) would OVERWRITE a \
                                             previously-stored handle for the same name — \
                                             previously {prev_ty:?}, would become {new_ty:?}. \
                                             Two InlineExports items share the same name; the \
                                             component IR carries conflicting bag-of-exports \
                                             items."
                                        )));
                                    }
                                }
                                inline.funcs.insert(name.into(), handle);
                                inline.func_origins.insert(name.into(), origin_desc);
                            }
                            SortIdx::CoreMem(cmx) => {
                                let handle =
                                    self.resolve_core_mem(&component, cmx, &core_instances)?;
                                inline.mems.insert(name.into(), handle);
                            }
                            SortIdx::CoreTable(ctx) => {
                                let handle =
                                    self.resolve_core_table(&component, ctx, &core_instances)?;
                                inline.tables.insert(name.into(), handle);
                            }
                            SortIdx::CoreGlobal(cgx) => {
                                let handle =
                                    self.resolve_core_global(&component, cgx, &core_instances)?;
                                inline.globals.insert(name.into(), handle);
                            }
                            other => {
                                return Err(RuntimeError::Unsupported(alloc::format!(
                                    "core-instance #{ci_idx} inline export '{name}' targets a \
                                     non-core sort {other:?} — bag-of-exports may only re-project \
                                     core items"
                                )));
                            }
                        }
                    }
                    core_instances.push(RuntimeCoreInstance::Inline(inline));
                }
            }
        }

        // M7: materialise nested-component instances in wire order.
        // Each entry either instantiates one of `component.components`
        // (potentially satisfying its imports from *earlier*
        // nested-instance results) or is an as-yet-unsupported
        // InlineExports bag-of-exports.
        let mut nested_instances: Vec<RuntimeInstance> =
            Vec::with_capacity(component.component_instances.len());
        for (ci_idx, ci_entry) in component.component_instances.iter().enumerate() {
            match ci_entry {
                ComponentInstance::Instantiate {
                    component: nested_c_idx,
                    args,
                } => {
                    let nested_component = component
                        .components
                        .get(nested_c_idx.0 as usize)
                        .ok_or_else(|| {
                            RuntimeError::Unsupported(alloc::format!(
                                "component-instance #{ci_idx} references component index \
                                 #{cix} which is outside the nested-component space",
                                cix = nested_c_idx.0,
                            ))
                        })?
                        .clone();
                    // Build the sub-imports map: for each arg, follow
                    // the outer's index-space entry back to the source
                    // sibling nested instance (Origin::Alias into a
                    // sibling nested-component instance) OR to a
                    // canon-lift-arg direct FuncHandle (Origin::Canon
                    // — wit-bindgen 0.36's shim-component pattern
                    // passes canon-lifted outer funcs as instantiation
                    // args, Wall 5 + Wall 11 closes the callable wire).
                    //
                    // Wall 11: pre-resolve every canon-lift-arg's
                    // core-func handle here (where we hold `&mut self`
                    // and the outer's core-instances) so the free
                    // arg-resolver can produce
                    // [`RefImportSource::Func`] without needing engine
                    // access. Falls back to the stub HostCallback if
                    // the core-func target cannot be resolved — that
                    // keeps the M4 Wall-5 fixture (whose CoreFuncIdx
                    // deliberately doesn't materialise) working.
                    // Stage-1 diagnostic uplift (wall follow-up):
                    // the fourth tuple element carries the swallowed
                    // resolve_canon_opts error message when
                    // opts_resolved is None, so the pre-Wall-11
                    // diagnostic at call_export time can surface WHY
                    // the resolution failed instead of only reporting
                    // that it did.
                    let mut canon_lift_arg_handles: BTreeMap<
                        u32,
                        (
                            FuncHandle,
                            FuncType,
                            Option<ResolvedCanonOpts>,
                            Option<alloc::string::String>,
                        ),
                    > = BTreeMap::new();
                    for arg in args {
                        let SortIdx::Func(func_idx) = arg.target else {
                            continue;
                        };
                        let Some(f_entry) = component.funcs.get(func_idx.0 as usize) else {
                            continue;
                        };
                        let Origin::Canon(canon_ordinal) = f_entry.origin else {
                            continue;
                        };
                        if canon_lift_arg_handles.contains_key(&canon_ordinal) {
                            continue;
                        }
                        let Some(canon_entry) = component.canon.get(canon_ordinal as usize) else {
                            continue;
                        };
                        let Canon::Lift { core_func, ty, opts } = canon_entry else {
                            continue;
                        };
                        let Ok(handle) =
                            self.resolve_core_func(&component, *core_func, &core_instances)
                        else {
                            continue;
                        };
                        let Some(func_ty) =
                            resolve_type_def(&component, *ty).and_then(|td| match td {
                                TypeDef::Func(f) => Some(f.clone()),
                                _ => None,
                            })
                        else {
                            continue;
                        };
                        // Wall 11 (call_export routing): resolve the
                        // canon-lift's opts so a downstream shim binding
                        // can wire a full [`LocalBinding`] view against
                        // the same memory/realloc/string-encoding the
                        // outer declared.
                        //
                        // Go through the shared `resolve_canon_opts`
                        // helper — its bind-time check now correctly
                        // splits memory-vs-realloc requirements (see
                        // `func_params_need_realloc`) so read-only
                        // lifts like wit-bindgen's `() -> string`
                        // shape (`(memory M) string-encoding=E
                        // (post-return N)` with NO realloc) resolve
                        // cleanly instead of tripping the pre-cleanup
                        // "requires both (memory) and (realloc)"
                        // blanket refusal.
                        //
                        // Any resolve failure (bogus core-mem/func
                        // index, or a genuine memory-mode-without-
                        // required-opt signature) downgrades to `None`
                        // — the same conservative fallback the M4
                        // Wall-5 fixture-shape test relies on to keep
                        // the trapping HostCallback stub path open.
                        let opts_resolved_res = self.resolve_canon_opts(
                            &component,
                            opts,
                            &core_instances,
                            &func_ty,
                            &component,
                        );
                        let (opts_resolved, opts_err) = match opts_resolved_res {
                            Ok(o) => (Some(o), None),
                            Err(e) => (None, Some(alloc::format!("{e:?}"))),
                        };
                        canon_lift_arg_handles.insert(
                            canon_ordinal,
                            (handle, func_ty, opts_resolved, opts_err),
                        );
                    }
                    let mut sub_imports: BTreeMap<String, RefImportSource<'_>> = BTreeMap::new();
                    for arg in args {
                        let source = resolve_component_arg_source(
                            &component,
                            arg.target,
                            &nested_instances,
                            imports,
                            &canon_lift_arg_handles,
                        )?;
                        sub_imports.insert(arg.name.name.to_string(), source);
                    }
                    // Session-13 fix (path #1): bundle the outer's
                    // shared registry + the shim's type-import
                    // bindings into a [`ParentInstantiationContext`]
                    // so `build_resource_id_index` inside the nested
                    // instantiate can adopt the outer's `ResourceId`
                    // for any shim-imported resource type the outer
                    // satisfied with an outer-side TypeIdx.
                    let mut type_import_bindings: BTreeMap<String, TypeIdx> = BTreeMap::new();
                    for (name, src) in &sub_imports {
                        if let RefImportSource::Type { type_idx, .. } = src {
                            type_import_bindings.insert(name.clone(), *type_idx);
                        }
                    }
                    // Session-14: the outer's map is `Arc`-shared and
                    // immutable after build, so a cheap `Arc::clone`
                    // replaces the pre-Session-14 snapshot-under-lock.
                    let outer_type_idx_to_id_snapshot =
                        Arc::clone(&resources.type_idx_to_id);
                    let parent_ctx = ParentInstantiationContext {
                        resources: Arc::clone(&resources.registry),
                        type_import_bindings,
                        outer_type_idx_to_id: outer_type_idx_to_id_snapshot,
                        nested_component_marker: core::marker::PhantomData,
                    };
                    let nested_inst = self.instantiate_with_ref_imports(
                        nested_component,
                        &sub_imports,
                        Some(&parent_ctx),
                    )?;
                    nested_instances.push(nested_inst);
                }
                ComponentInstance::InlineExports(_) => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "component-instance #{ci_idx}: InlineExports (bag-of-exports) form is \
                         not supported at M7 (nested-component composition only wires the \
                         Instantiate form today)",
                    )));
                }
            }
        }

        let mut exports: BTreeMap<String, ExportBinding> = BTreeMap::new();
        for export in &component.exports {
            if let Some((name, binding)) = self.try_bind_export(
                &component,
                export,
                &core_instances,
                &nested_instances,
                imports,
            )? {
                exports.insert(name, binding);
            }
        }

        // M6: dtor resolution runs AFTER core-instance materialisation
        // because dtor bodies live inside those core instances. The
        // owner + shared resource registry itself is already built (see
        // the block above `core_instances`); here we just collect the
        // `resource_dtors` map that `drop_resource` consults on the
        // `&mut self` path.
        //
        // Walk `types_by_idx` (not `component.types`) so a resource re-
        // projected through an export (introducing a fresh typeidx slot
        // pointing back at the original definition) shares the same
        // `ResourceId`. See `resolve_type_def` for the general policy.
        let mut dtor_core_funcs: BTreeMap<ResourceId, CoreFuncIdx> = BTreeMap::new();
        let type_space_len = component.types_by_idx.len();
        for i in 0..type_space_len {
            #[allow(clippy::cast_possible_truncation)]
            let ty_idx = TypeIdx(i as u32);
            if let Some(TypeDef::Resource(ResourceType::Defined(dr))) =
                resolve_type_def(&component, ty_idx)
            {
                if let Some(dtor_idx) = dr.dtor {
                    // Multiple re-projections of the same resource
                    // definition all name the same `ResourceId`, so
                    // the first insert wins — subsequent iterations
                    // see an already-populated entry.
                    dtor_core_funcs.entry(dr.id).or_insert(dtor_idx);
                }
            }
        }

        // Resolve every cached dtor CoreFuncIdx into a runtime
        // `FuncHandle` against the just-instantiated core instances.
        // Missing / mal-aliased dtors surface via `resolve_core_func`
        // with the same diagnostic surface as any other canon-opt
        // core-func alias.
        let mut resource_dtors: BTreeMap<ResourceId, FuncHandle> = BTreeMap::new();
        for (rid, dtor_idx) in dtor_core_funcs {
            let handle = self.resolve_core_func(&component, dtor_idx, &core_instances)?;
            resource_dtors.insert(rid, handle);
        }

        // M7: remember the import satisfaction rows so a later
        // introspection call (or a future cross-component call path)
        // can inspect what the caller supplied. We store *names* +
        // *sources* — the mutable borrow on `Instance`-backed source
        // instances does not outlive `instantiate_with_imports`, but
        // the Wall 2 `HostCallback` payload IS retained (Arc-cloned)
        // so the eventual canon-lower ⇒ callback dispatch has the
        // closure to hand.
        let mut import_satisfactions: Vec<ImportSatisfaction> = Vec::new();
        for imp in &component.imports {
            let name = imp.name.name.to_string();
            let source = match imports.get(&name) {
                Some(RefImportSource::Instance(_)) => ImportSource::Instance,
                Some(RefImportSource::HostCallback {
                    provider_id,
                    num_funcs,
                    dispatch,
                    memory,
                    ..
                }) => ImportSource::HostCallback {
                    provider_id: *provider_id,
                    num_funcs: *num_funcs,
                    dispatch: alloc::sync::Arc::clone(dispatch),
                    memory: memory.clone(),
                },
                Some(RefImportSource::Type { type_idx, .. }) => ImportSource::Type(*type_idx),
                Some(RefImportSource::Func { handle, .. }) => ImportSource::Func(*handle),
                None => {
                    // Extern-type imports (identity-only per Wall 7a) are
                    // now allowed to omit a caller-supplied source —
                    // `validate_ref_imports` skips the UnsatisfiedImport
                    // gate for them so downstream harnesses that build
                    // HostCallbacks only from caller-supplied bindings
                    // (the runtime-guest at
                    // `crates/wasmcm-runtime-guest/src/exports.rs` is the
                    // primary one) do not need to synthesize stubs.
                    // Reflect that here by recording the type identity
                    // straight from the import's declared TypeBound —
                    // the same `ImportSource::Type(TypeIdx)` shape the
                    // nested-component (Wall 7a) route already produces.
                    match &imp.ty {
                        ExternType::Type(TypeBound::Eq(type_idx)) => {
                            ImportSource::Type(*type_idx)
                        }
                        ExternType::Type(TypeBound::SubResource) => {
                            // SubResource has no ordinal; use TypeIdx(0)
                            // as a placeholder — reachable only if a
                            // future emitter path emits SubResource type
                            // imports (wit-js-bindgen's runtime-guest
                            // role does not today).
                            ImportSource::Type(TypeIdx(0))
                        }
                        _ => {
                            // Any other missing entry is still a walk /
                            // validation drift bug — surface the clean
                            // internal diagnostic rather than proceed.
                            return Err(RuntimeError::UnsatisfiedImport { name });
                        }
                    }
                }
            };
            import_satisfactions.push(ImportSatisfaction {
                name,
                ty: imp.ty.clone(),
                source,
            });
        }

        // Reactor init pass: with every host-callback trampoline
        // now minted (create_host_func_* arms above) and every
        // import satisfaction recorded, invoke each deferred
        // reactor-init target. `engine.call` on the WIT-native lane
        // routes through the host's Promising-wrapped export
        // invocation path (see the JS loader's
        // `hostInstanceExportFunc` → `WebAssembly.promising`
        // wrapping under JSPI), so a Suspending WASI import a
        // downstream C++ ctor reaches has a boundary to yield to.
        // This is the actual point where opencv's
        // `CV_IO_MAX_IMAGE_WIDTH = getConfigurationParameterSizeT(...)`
        // initializer finally runs to completion. See
        // `detect_wasi_reactor_start_shim` for the pattern that
        // populated `deferred_reactor_init` during the core-
        // instance loop, and `docs/reactor-init.md` in
        // opencv-wasm for the two-repo diagnostic trail that led
        // to this fix.
        for init_func in &deferred_reactor_init {
            self.engine.call(*init_func, &[])?;
        }

        let adapter_generated_count = exports
            .values()
            .filter(|b| {
                matches!(
                    &b.kind,
                    ExportBindingKind::Local(l)
                        if matches!(l.adapter, GeneratedAdapter::Compiled { .. })
                )
            })
            .count();

        Ok(RuntimeInstance {
            component,
            modules,
            core_instances,
            exports,
            post_return_debt: None,
            post_return_invocation_count: 0,
            owner,
            resources,
            resource_dtors,
            import_satisfactions,
            nested_instances,
            adapter_generated_count,
            adapter_available_call_count: 0,
            adapter_used_count: 0,
            adapter_bypassed_by_plan_count: 0,
            wake_sink: None,
            // Tier-B / M12e-alpha: fresh wake queue per instance.
            // Shared across the async lift + callback loop lifetime
            // via `Arc`; drained in `call_export_async_core` on
            // WAIT/POLL return codes.
            wake_queue: Arc::new(nospin::Mutex::new(BTreeMap::new())),
            // ADR-015 INV-1: hand the child a clone of the runtime-
            // scoped guard so its `call_export_core` shares the same
            // active-owner set. Nested composition entries reach the
            // same set via [`Self::instantiate_with_ref_imports`]
            // recursing here — every RuntimeInstance the runtime ever
            // produces sees the same call-stack view.
            reentrancy: self.reentrancy.clone(),
            // §15.7 (option A): every instance in this runtime shares
            // the same async-task table Arc. Nested instances reach it
            // via the same clone when this fn recurses (§2942).
            async_task: Arc::clone(&self.async_task),
        })
    }

    /// Validate every entry in `component.imports` has a matching
    /// entry in the caller-supplied map, and (for
    /// [`RefImportSource::Instance`] slots) that the supplied
    /// instance actually exports something under the same wire name.
    ///
    /// For [`RefImportSource::HostCallback`] slots (Wall 2) the
    /// runtime accepts both func-typed and instance-typed component
    /// imports — the callback dispatcher advertises `num_funcs` at
    /// bind time and the runtime does not otherwise introspect the
    /// interface's shape at validation time.
    ///
    /// For [`RefImportSource::Type`] slots (Wall 7a) the runtime
    /// accepts type-typed imports — the supplied `TypeIdx` is
    /// bounds-checked against the enclosing component's type space
    /// but no subtype check against the declared [`TypeBound`] is
    /// performed at this wall (identity-only). Any other extern-type
    /// on the Type source (Func / Instance / …) is refused because
    /// the runtime has no way to conjure a callable func / instance
    /// out of a bare type reference.
    ///
    /// Every other extern-type (component / core-module / value /
    /// non-type Type source combinations …) still lands as
    /// [`RuntimeError::Unsupported`] for both flavours; wiring them
    /// belongs to the same round that closes the canon-lower ⇒
    /// callback dispatch path.
    ///
    /// Instance-typed imports satisfied by [`RefImportSource::Instance`]
    /// remain rejected as before — an already-instantiated
    /// [`RuntimeInstance`] does not (at this milestone) surface an
    /// interface-level bag-of-exports view the runtime could shape-
    /// check against; that arm's landing is orthogonal.
    fn validate_ref_imports(
        component: &Component,
        imports: &BTreeMap<String, RefImportSource<'_>>,
    ) -> Result<(), RuntimeError> {
        for imp in &component.imports {
            let name = imp.name.name.as_ref();
            let provided = match imports.get(name) {
                Some(src) => src,
                // Extern-type imports (e.g. `(import "message" (type (eq
                // TypeIdx(_))))` — emitted by `cargo component build` from
                // any world-level `use <iface>.{<types>...}` clause) are
                // identity-only per the Wall 7a documentation above: no
                // runtime handle is needed, only a compile-time equality
                // assertion the runtime doesn't yet enforce. Callers that
                // uniformly build HostCallback slots (the runtime-guest
                // harness at `crates/wasmcm-runtime-guest/src/exports.rs`
                // is the primary one) would otherwise be forced to
                // register a stub HostCallback for every type import. Skip
                // the UnsatisfiedImport gate for this case so the caller
                // may omit the entry entirely — the corresponding
                // HostCallback-satisfies-Type arm below still accepts an
                // explicitly-registered stub when a caller chooses to
                // supply one.
                None if matches!(imp.ty, ExternType::Type(_)) => continue,
                None => {
                    return Err(RuntimeError::UnsatisfiedImport { name: name.into() });
                }
            };
            // The Instance/Instance and HostCallback/Instance arms
            // both have empty validation bodies — clippy would fold
            // them, but they land here for different documented
            // reasons (Wall 10a alias projection versus Wall 2 opaque
            // callback), so keep them split.
            #[allow(clippy::match_same_arms)]
            match (provided, &imp.ty) {
                (RefImportSource::Instance(inst), ExternType::Func(_)) => {
                    if !inst.exports.contains_key(name) {
                        return Err(RuntimeError::ImportedExportMissing {
                            import_name: name.into(),
                            export_name: name.into(),
                        });
                    }
                }
                (RefImportSource::Instance(_), ExternType::Instance(_)) => {
                    // Wall 10a landed Origin::Import + Origin::Alias
                    // routing on the outer instance-space; the sandwich
                    // composition uses the alias branch to project the
                    // provider's exported interface into the app's
                    // instantiate-arg map, arriving here as a
                    // `RefImportSource::Instance(projected)`. Wall 11
                    // is what wires the downstream canon-lower target
                    // to walk that projected instance's exports — see
                    // `synthesize_canon_lower_func`'s Instance branch —
                    // and it stays gated by a companion binding-kind
                    // extension that lets shim components re-export
                    // an `Origin::Import` func directly. We accept the
                    // wiring here so the eventual diagnostic points at
                    // the canon-lower site instead of at this
                    // validator arm.
                }
                (
                    RefImportSource::HostCallback { .. },
                    ExternType::Func(_) | ExternType::Instance(_),
                ) => {
                    // HostCallback slots accept func-typed and
                    // instance-typed imports. The callback's declared
                    // `num_funcs` will be bounds-checked at dispatch
                    // time; here we only cross-check the caller
                    // named a declared import. No exports-map check
                    // is available (or needed) — the callback owns
                    // the shape opaquely.
                }
                (RefImportSource::HostCallback { num_funcs, .. }, ExternType::Type(_)) => {
                    // Companion to the `None` skip above: if a caller
                    // (typically the runtime-guest harness, which builds
                    // a HostCallback for every entry in the caller's
                    // frame) DID register a slot against an extern-type
                    // import, accept it as satisfying identity-only.
                    // `num_funcs` must be zero — types declare no
                    // functions to dispatch, so any non-zero count is
                    // an API mistake worth surfacing rather than
                    // silently accepting.
                    if *num_funcs != 0 {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "component-level import '{name}' is an extern-type \
                             (identity-only, {:?}) but the caller-supplied HostCallback \
                             declared num_funcs = {n} > 0 — extern-type imports have no \
                             functions to dispatch, so the slot's function count must be 0",
                            imp.ty,
                            n = num_funcs,
                        )));
                    }
                }
                (
                    RefImportSource::Type {
                        type_idx,
                        enclosing_type_space_len,
                    },
                    ExternType::Type(_),
                ) => {
                    // Wall 7a: the shim-component pattern imports
                    // types (e.g. `import type-pollable (sub
                    // resource)`) that a nested-component
                    // Instantiate satisfies with a
                    // `SortIdx::Type(_)` arg. Identity check only —
                    // confirm the passed ordinal is in the *producer's*
                    // (outer's) type space. The nested component's own
                    // `types_by_idx` is an unrelated space: bounds-
                    // checking against it spuriously rejects valid
                    // outer ordinals whenever the outer's type space
                    // extends beyond the nested's (e.g. the multi-
                    // shim wac composition surfacing
                    // `import-type-input-stream`). A full subtype
                    // check against the declared TypeBound belongs to
                    // the same round that lands cross-component type
                    // equality.
                    if type_idx.0 as usize >= *enclosing_type_space_len {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "component-level import '{name}' is satisfied by a type ordinal \
                             #{tix} that is outside the producer (outer) component's \
                             type space (len = {producer_len})",
                            tix = type_idx.0,
                            producer_len = enclosing_type_space_len,
                        )));
                    }
                }
                (RefImportSource::Type { .. }, _) => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "component-level import '{name}' has extern-type ({:?}) but is \
                         satisfied by a Type ordinal — Type sources only satisfy Type \
                         imports (Wall 7a)",
                        imp.ty,
                    )));
                }
                (RefImportSource::Func { .. }, ExternType::Func(_)) => {
                    // Wall 11: a func-typed import satisfied by a direct
                    // FuncHandle (produced by the outer's
                    // `(with "import-func-<name>" (func $canon-lifted))`
                    // arg-resolution path). The handle is a concrete
                    // callable; downstream shape checking happens where
                    // the binding is consumed (canon-lower synthesis and
                    // `try_bind_imported_func_export`).
                }
                (RefImportSource::Func { .. }, _) => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "component-level import '{name}' has extern-type ({:?}) but is \
                         satisfied by a direct FuncHandle — Func sources only satisfy \
                         Func imports (Wall 11)",
                        imp.ty,
                    )));
                }
                (
                    _,
                    ExternType::Component(_)
                    | ExternType::CoreModule(_)
                    | ExternType::Value(_)
                    | ExternType::Type(_),
                ) => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "component-level import '{name}' has an extern-type \
                         ({:?}) that no ImportedInstance flavour wires at this milestone",
                        imp.ty,
                    )));
                }
            }
        }
        // Also flag caller-supplied imports that do not correspond to
        // any declared import — a silent-typo guard.
        let declared: BTreeSet<&str> = component
            .imports
            .iter()
            .map(|i| i.name.name.as_ref())
            .collect();
        for provided_name in imports.keys() {
            if !declared.contains(provided_name.as_str()) {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "caller supplied an ImportedInstance under name '{provided_name}' but the \
                     component declares no matching import"
                )));
            }
        }
        Ok(())
    }

    /// Resolve one component export to a callable [`ExportBinding`].
    ///
    /// Two shapes are recognised:
    ///
    /// - The export's func-space entry has `Origin::Canon(...)` — a
    ///   locally-defined canon lift. Bind time reads the canon opts,
    ///   resolves the memory / realloc / post-return handles against
    ///   the just-instantiated core instances, and emits an
    ///   [`ExportBindingKind::Local`].
    /// - The export's func-space entry has `Origin::Alias(...)` and the
    ///   alias is `InstanceExport { sort: Func, instance, name }` — the
    ///   export is a projection out of a nested-component instance
    ///   (M7 composition). Bind time locates the corresponding
    ///   [`RuntimeInstance`] in `nested_instances`, checks that the
    ///   nested instance exports the projected name, and emits an
    ///   [`ExportBindingKind::Delegate`]. The actual call is driven by
    ///   the nested instance's own `call_export` when invoked.
    fn try_bind_export(
        &mut self,
        component: &Component,
        export: &wasmcm_ir::Export,
        core_instances: &[RuntimeCoreInstance],
        nested_instances: &[RuntimeInstance],
        imports: &BTreeMap<String, RefImportSource<'_>>,
    ) -> Result<Option<(String, ExportBinding)>, RuntimeError> {
        match export.target {
            SortIdx::Func(func_idx) => {
                let resolved = component.funcs.get(func_idx.0 as usize).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "export references a func index outside the func space".into(),
                    )
                })?;
                match resolved.origin {
                    Origin::Canon(canon_ordinal) => self
                        .bind_local_export(component, export, canon_ordinal, core_instances)
                        .map(Some),
                    Origin::Alias(alias_idx) => Self::try_bind_delegate_export(
                        component,
                        export,
                        alias_idx,
                        nested_instances,
                    ),
                    Origin::Import(import_ordinal) => Self::try_bind_imported_func_export(
                        component,
                        export,
                        import_ordinal,
                        imports,
                    ),
                    _ => Ok(None),
                }
            }
            SortIdx::Instance(instance_idx) => {
                Self::try_bind_instance_export(component, export, instance_idx.0, nested_instances)
            }
            _ => Ok(None),
        }
    }

    /// Wall 11: bind a func-typed export whose `Origin::Import` traces
    /// back to a component-level import satisfied by
    /// [`RefImportSource::Func`]. The wit-bindgen 0.36 shim-component
    /// pattern emits this shape — the shim imports
    /// `import-func-<name>` (Func-typed) and re-exports it under an
    /// interface-conventional name (`now`, `resolution`, ...). The
    /// outer that instantiates the shim supplies the underlying
    /// callable via the canon-lift-arg wire; here we lift that
    /// callable into an [`ExportBindingKind::ImportedFunc`] so a
    /// downstream canon-lower target walker (`synthesize_canon_lower_func`)
    /// can pull the handle out via
    /// [`RuntimeInstance::imported_func_handle`].
    ///
    /// Non-`RefImportSource::Func` satisfiers (HostCallback,
    /// Instance-backed, Type-backed) don't have a per-name callable to
    /// bind here; we return `Ok(None)` so those exports simply stay
    /// unbound at this milestone. That preserves the pre-Wall-11
    /// silent-skip behaviour for shapes we don't yet close, while
    /// letting the Wall-11-covered shape produce a callable.
    fn try_bind_imported_func_export(
        component: &Component,
        export: &wasmcm_ir::Export,
        import_ordinal: u32,
        imports: &BTreeMap<String, RefImportSource<'_>>,
    ) -> Result<Option<(String, ExportBinding)>, RuntimeError> {
        let imp = component
            .imports
            .get(import_ordinal as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "export '{name}' re-exports import ordinal #{import_ordinal} which is \
                 outside the component's import list",
                    name = export.name.name,
                ))
            })?;
        let import_name = imp.name.name.as_ref();
        let Some(source) = imports.get(import_name) else {
            // Missing import satisfaction would already have been
            // caught by validate_ref_imports; if we get here with no
            // entry, silently skip binding this export.
            return Ok(None);
        };
        match source {
            RefImportSource::Func {
                handle,
                func_ty,
                canon_opts,
                canon_opts_err,
            } => {
                // Wall 11 (call_export routing): materialise a full
                // LocalBinding view when the outer resolved canon opts
                // for this canon-lift arg. That view carries the
                // memory/realloc/string-encoding the outer's canon-lift
                // declared, letting `call_export_core` drive the shim's
                // re-export through the ordinary lower/call/lift
                // pipeline. Adapter + marshal_plan are intentionally
                // left off — the shim binding is a hop, not a
                // long-lived compile-cache target, and the R1 adapter
                // generator needs a canonical opts-owning site the
                // shim's re-export doesn't provide (adapter caching
                // keys on the compile-time-recognisable canon-lift the
                // outer already owns, not the shim's forward). The
                // interpreter walker's byte-identical output covers
                // this hop.
                //
                // Prefer the shim's OWN ascribed func-type over the
                // outer canon-lift's — the shim's export
                // `(func $f) (func (type $T))` ascription references
                // shim-local type indices, and the marshalling code
                // resolves `ValType::Ref(TypeIdx)` against `self.component`
                // (the shim). Falling back to the outer's stored
                // func_ty would leave `Ref(TypeIdx(N))` payloads
                // pointing into the outer's type space, where they
                // resolve to different types (typically a `TypeDef::Func`
                // rather than a `TypeDef::Defined`), tripping the
                // marshaller with a "type index N does not resolve to
                // a defined value type" diagnostic. Structural
                // equivalence between the two func_types is guaranteed
                // by the component-model's subtyping wire at
                // instantiate time; using the shim's is a scope-swap,
                // not a semantic change. When the ascription is
                // missing (rare for wit-bindgen output but permitted
                // by the component-model IR) we fall back to the
                // outer's func_ty — the marshalling may still refuse
                // aggregate shapes, but scalar-only re-exports keep
                // working.
                let effective_func_ty: FuncType = shim_ascribed_func_type(component, export)
                    .cloned()
                    .unwrap_or_else(|| func_ty.clone());
                let local = canon_opts.map(|opts| LocalBinding {
                    core_func: *handle,
                    func_ty: effective_func_ty.clone(),
                    signature: SignatureCache::from_func_type(&effective_func_ty),
                    canon_opts: opts,
                    adapter: GeneratedAdapter::NotAttempted,
                    marshal_plan: None,
                });
                let local_err = if local.is_none() {
                    canon_opts_err.clone()
                } else {
                    None
                };
                Ok(Some((
                    export.name.name.to_string(),
                    ExportBinding {
                        kind: ExportBindingKind::ImportedFunc(ImportedFuncBinding {
                            handle: *handle,
                            func_ty: effective_func_ty,
                            local,
                            local_err,
                        }),
                    },
                )))
            }
            RefImportSource::HostCallback { .. }
            | RefImportSource::Instance(_)
            | RefImportSource::Type { .. } => Ok(None),
        }
    }

    /// Wall 7b: bind an instance-typed export by walking the target
    /// instance ordinal back to a nested-component
    /// [`RuntimeInstance`] materialised earlier in the same
    /// instantiation pass. Emits [`ExportBindingKind::Instance`]
    /// carrying the nested-instance ordinal. Non-nested-component
    /// backings (an instance sourced from an outer alias, an as-yet-
    /// unsupported `Origin::Import` on the instance space, …) surface
    /// as [`RuntimeError::Unsupported`] with a diagnostic that
    /// pinpoints the offending arm.
    fn try_bind_instance_export(
        component: &Component,
        export: &wasmcm_ir::Export,
        instance_ordinal: u32,
        nested_instances: &[RuntimeInstance],
    ) -> Result<Option<(String, ExportBinding)>, RuntimeError> {
        // Wall 3 (M7 alias follow-through): use the path-aware
        // resolver so `alias export instance` chains project into the
        // sibling's own instance-typed exports rather than tripping
        // the direct-`Origin::Definition`-only refusal. The projection
        // chain flows into `InstanceExportBinding` where
        // `RuntimeInstance::project_instance_export` composes it with
        // the caller's `<iface>.<inner>` request at call time.
        let NestedInstancePath {
            nested_idx,
            projection,
        } = resolve_instance_ordinal_to_nested_path(component, instance_ordinal)?;
        if nested_instances.get(nested_idx).is_none() {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "instance-typed export '{name}' references nested component instance \
                 #{nested_idx} which was not materialised (component-instance list mismatch)",
                name = export.name.name,
            )));
        }
        Ok(Some((
            export.name.name.to_string(),
            ExportBinding {
                kind: ExportBindingKind::Instance(InstanceExportBinding {
                    nested_idx,
                    projection,
                }),
            },
        )))
    }

    /// Bind a `Local`-flavoured canon-lift export. Split out of
    /// [`Self::try_bind_export`] so the delegate branch stays isolated.
    fn bind_local_export(
        &mut self,
        component: &Component,
        export: &wasmcm_ir::Export,
        canon_ordinal: u32,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<(String, ExportBinding), RuntimeError> {
        let canon = component.canon.get(canon_ordinal as usize).ok_or_else(|| {
            RuntimeError::Unsupported("export's canon ordinal is outside the canon space".into())
        })?;
        let Canon::Lift {
            core_func,
            opts,
            ty,
        } = canon
        else {
            return Err(RuntimeError::Unsupported(
                "component func's canon entry is not a lift".into(),
            ));
        };

        // Cross-check the export's ascribed type against the canon
        // lift's target type (M3 review finding P1 #11). An
        // `ascribed = None` export is fine — the runtime uses the
        // canon lift's declared type directly. When both are present
        // and disagree, that's a validator-side inconsistency and we
        // refuse to bind the export.
        let export_declared = export_ascribed_func_type(export);
        if let Some(declared) = export_declared {
            if declared != *ty {
                return Err(RuntimeError::TypeMismatch {
                    export_declared: Some(declared),
                    canon_target: *ty,
                });
            }
        }

        let func_handle = self.resolve_canon_lift_target(component, *core_func, core_instances)?;
        // Resolve typeidx through the per-sort resolution table
        // (types_by_idx) — the producer vector `component.types` only
        // holds direct definitions, whereas the typeidx space also
        // accumulates entries introduced by imports / aliases /
        // component-level exports (see M4 review). Definition(k) points
        // back into `component.types[k]`.
        let func_ty = resolve_type_def(component, *ty)
            .and_then(|def| match def {
                TypeDef::Func(f) => Some(f),
                _ => None,
            })
            .ok_or_else(|| {
                RuntimeError::Unsupported(
                    "canon lift's ty index does not point at a func type".into(),
                )
            })?
            .clone();

        let canon_opts =
            self.resolve_canon_opts(component, opts, core_instances, &func_ty, component)?;

        let adapter = self.try_generate_adapter(component, &func_ty, opts, func_handle);

        // M10 R3 (ADR-007): precompile a marshal plan for the covered
        // surface (scalar / record / tuple / enum / flags / own /
        // borrow — no memory-mode, no variant/option/result payloads).
        // When the plan is present the call-time dispatch bypasses the
        // interpreter's recursive walker in `marshal::lower_flat_value`
        // / `lift_flat_value`. When it's `None` (or `Err`), the
        // interpreter path remains authoritative — no behaviour change,
        // just no speedup. Plan build errors are downgraded to `None`
        // so a genuinely broken IR does not silently prevent the
        // interpreter from ever running. Honours the
        // [`Runtime::plan_enabled`] toggle so bench harnesses can
        // isolate the plan's contribution.
        let marshal_plan = if self.plan_enabled {
            plan::MarshalPlan::try_build(component, &func_ty)
                .unwrap_or(None)
                .map(Arc::new)
        } else {
            None
        };

        let name = export.name.name.to_string();
        Ok((
            name,
            ExportBinding {
                kind: ExportBindingKind::Local(LocalBinding {
                    core_func: func_handle,
                    func_ty: func_ty.clone(),
                    signature: SignatureCache::from_func_type(&func_ty),
                    canon_opts,
                    adapter,
                    marshal_plan,
                }),
            },
        ))
    }

    /// M10 R1: attempt to generate + compile a canon-lift adapter for
    /// this export's `(func_ty, canon_opts)` tuple.
    ///
    /// The heavy lifting lives in
    /// [`wasmcm_adapter_gen::generate_lift_adapter`]; this method wires
    /// it in via a [`ComponentTypeResolver`] shim and threads the
    /// resulting bytes through [`HostEngine::compile`] with a
    /// runtime-level cache so shape-identical exports across multiple
    /// components / instances re-use one compilation.
    ///
    /// Returns:
    /// - [`GeneratedAdapter::NotAttempted`] when the runtime's
    ///   [`AdapterPolicy`] is [`AdapterPolicy::Disabled`].
    /// - [`GeneratedAdapter::Compiled`] on success.
    /// - [`GeneratedAdapter::Deferred`] if the generator refuses
    ///   (memory-mode, deferred value family, unresolved ref) or if
    ///   the engine fails to compile the bytes.
    ///
    /// This method never surfaces an error to the caller — every
    /// failure mode is folded into [`GeneratedAdapter::Deferred`] so
    /// the runtime falls back to the interpreter silently. That
    /// mirrors the R1 design contract: the generated path is an
    /// *optimisation*, and the reference (interpreter) path stays
    /// authoritative.
    fn try_generate_adapter(
        &mut self,
        component: &Component,
        func_ty: &FuncType,
        opts: &CanonOpts,
        core_target: FuncHandle,
    ) -> GeneratedAdapter {
        if matches!(self.adapter_policy, AdapterPolicy::Disabled) {
            return GeneratedAdapter::NotAttempted;
        }

        // Eligibility gate: skip generation for any shape where the
        // runtime's interpreter path would take the memory-mode
        // branch — either because a value transitively needs guest
        // memory (string / list / error-context) OR because the
        // combined flat count exceeds `MAX_FLAT_PARAMS` /
        // `MAX_FLAT_RESULTS` and the params/results spill to a
        // realloc'd tuple.
        //
        // The R1 generator's flat-passthrough body emits an adapter
        // whose signature IS the flat form, which does not match the
        // core func's `(...) -> i32-pointer` signature in the spill
        // case. Skipping here keeps the cache honest — every entry
        // in the cache corresponds to a shape the R2 invocation path
        // can safely wire up.
        match func_signature_needs_memory(component, func_ty) {
            Ok(true) => {
                return GeneratedAdapter::Deferred {
                    reason: "func signature needs memory-mode marshalling; R2 covers this",
                };
            }
            Err(_) => {
                return GeneratedAdapter::Deferred {
                    reason: "could not decide memory-mode eligibility",
                };
            }
            Ok(false) => {}
        }

        // Fingerprint first so we can consult the cache before doing
        // the encode work. A `None` fingerprint means "shape carries a
        // ref we can't resolve" — fall back cleanly.
        let Some(fingerprint) = fingerprint_func_type(component, func_ty) else {
            return GeneratedAdapter::Deferred {
                reason: "func type carries an unresolvable type ref",
            };
        };
        // The cache is keyed on shape + direction + string-encoding —
        // NOT on the concrete target-func or post-return handles. Two
        // exports whose canon-lift for `add(u32, u32) -> u32` differ
        // only in which core-func index the target lives at share one
        // cached compilation.
        //
        // We deliberately do NOT include post-return in the key or in
        // the emitted body: the runtime still calls post-return
        // itself after the adapter returns (see call_export_core's
        // `post_return_ctx` block). Baking the post-return call into
        // the adapter would either double-fire it or force the
        // runtime to special-case the adapter path — neither pays for
        // itself at R1.
        let key = AdapterCacheKey {
            fingerprint,
            direction: AdapterDirection::Lift,
            has_post_return: false,
            string_encoding: string_encoding_tag(opts.string_encoding),
        };
        let module = if let Some(entry) = self.adapter_cache.get(&key) {
            entry.module
        } else {
            let resolver = ComponentTypeResolver(component);
            let bytes = match generate_lift_adapter(
                func_ty,
                &resolver,
                /* memory_idx     */ 0,
                /* realloc_idx    */ 0,
                /* post_return    */ None,
                /* core_target    */ 0,
                opts.string_encoding,
            ) {
                Ok(b) => b,
                Err(e) => {
                    return GeneratedAdapter::Deferred {
                        reason: gen_error_reason(&e),
                    };
                }
            };
            let Ok(m) = self.engine.compile(&bytes) else {
                return GeneratedAdapter::Deferred {
                    reason: "engine rejected the generated adapter bytes",
                };
            };
            self.adapter_cache
                .insert(key, AdapterCacheEntry { module: m });
            m
        };

        // The generator emits every adapter with `core_target_idx = 0`
        // so the target's import wire is always `wasmcm:adapter-poc /
        // f0`. Wire the actual target FuncHandle through the new
        // `ExternBinding::CoreFunc` — engines resolve this to a direct
        // cross-instance link (no host callback), so per-call cost
        // stays engine-native.
        let target_key = ImportKey {
            module: "wasmcm:adapter-poc".to_string(),
            name: "f0".to_string(),
        };
        let imports = [ExternImport {
            key: target_key,
            binding: ExternBinding::CoreFunc(core_target),
        }];
        let Ok(adapter_instance) = self.engine.instantiate(module, &imports) else {
            return GeneratedAdapter::Deferred {
                reason: "engine rejected the adapter instantiation (import wiring)",
            };
        };
        let Ok(Some(adapter_func)) = self
            .engine
            .instance_export_func(adapter_instance, "adapter")
        else {
            return GeneratedAdapter::Deferred {
                reason: "adapter instance did not expose the `adapter` export",
            };
        };
        GeneratedAdapter::Compiled {
            module,
            adapter_instance,
            adapter_func,
        }
    }

    /// Bind an export whose func-space entry is `Origin::Alias(...)`.
    ///
    /// The only shape we recognise for M7 is
    /// `Alias::InstanceExport { sort: Func, instance, name }` naming a
    /// component-level instance that resolves to a
    /// [`ComponentInstance::Instantiate`] entry — i.e. a nested
    /// component we already materialised as a
    /// [`RuntimeInstance`]. Anything else (outer aliases into the
    /// enclosing scope, aliases through as-yet-unsupported
    /// component-instance flavours, non-func projections) returns
    /// [`RuntimeError::Unsupported`] with a diagnostic that pinpoints
    /// the offending arm.
    fn try_bind_delegate_export(
        component: &Component,
        export: &wasmcm_ir::Export,
        alias_idx: u32,
        nested_instances: &[RuntimeInstance],
    ) -> Result<Option<(String, ExportBinding)>, RuntimeError> {
        let alias = component.aliases.get(alias_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported("export alias index outside the alias space".into())
        })?;
        let (sort, instance, name_id) = match alias {
            Alias::InstanceExport {
                sort,
                instance,
                name,
            } => (*sort, *instance, *name),
            Alias::CoreInstanceExport { .. } => {
                return Err(RuntimeError::Unsupported(
                    "component-level export cannot alias through a core-instance export".into(),
                ));
            }
            Alias::Outer { .. } => {
                return Err(RuntimeError::Unsupported(
                    "component-level export aliased via `alias outer` at M7 (only nested \
                     instance-export projections are wired)"
                        .into(),
                ));
            }
        };
        if !matches!(sort, SortTag::Func) {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "component-level export delegates through alias with unsupported sort \
                 {sort:?} (only Func is wired at M7)"
            )));
        }
        let nested_idx = resolve_instance_ordinal_to_nested_idx(component, instance)?;
        let nested = nested_instances.get(nested_idx).ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "export alias references nested component instance #{nested_idx} which was \
                 not materialised (component-instance list mismatch)"
            ))
        })?;
        let projected_name = component.strings.get(name_id).ok_or_else(|| {
            RuntimeError::Unsupported(
                "alias projected export name missing from the string table".into(),
            )
        })?;
        if !nested.exports.contains_key(projected_name) {
            return Err(RuntimeError::ImportedExportMissing {
                import_name: export.name.name.to_string(),
                export_name: projected_name.into(),
            });
        }
        let outer_name = export.name.name.to_string();
        Ok(Some((
            outer_name,
            ExportBinding {
                kind: ExportBindingKind::Delegate(DelegateBinding {
                    nested_idx,
                    export_name: projected_name.into(),
                }),
            },
        )))
    }

    /// Walk `core_funcs[core_func] → aliases[..] → core_instances[..]`
    /// to obtain the runtime [`FuncHandle`] for a canon lift's target.
    fn resolve_canon_lift_target(
        &mut self,
        component: &Component,
        core_func: wasmcm_ir::CoreFuncIdx,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<FuncHandle, RuntimeError> {
        self.resolve_core_func(component, core_func, core_instances)
    }

    /// Resolve a `CoreFuncIdx` (aliased from a core-instance export)
    /// to a runtime [`FuncHandle`]. Shared by the canon-lift target
    /// resolver and the canon-opt resolver.
    ///
    /// Non-`Origin::Canon` shapes go through the classic path — walk
    /// the alias chain to a `(instance, name)` pair and look up the
    /// name on the source [`RuntimeCoreInstance`]. `Origin::Canon` is
    /// rejected here: synthesizing a callback-backed handle needs the
    /// caller's `HostCallback` map, which this reference-shape signature
    /// does not carry. Callers on the inline-exports /
    /// instantiate-with-args path route through
    /// [`Self::resolve_core_func_with_synth`] instead.
    fn resolve_core_func(
        &mut self,
        component: &Component,
        core_func: CoreFuncIdx,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<FuncHandle, RuntimeError> {
        let core_func_entry = component
            .core_funcs
            .get(core_func.0 as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported("core-func index outside the core-func space".into())
            })?;
        match core_func_entry.origin {
            Origin::Alias(alias_idx) => {
                self.resolve_core_func_via_alias(component, alias_idx, core_instances)
            }
            Origin::Canon(_) => Err(RuntimeError::Unsupported(
                "core-func has Origin::Canon in a context where only alias-chain \
                 resolution is available (callers on the inline-exports / \
                 instantiate-with-args path go through resolve_core_func_with_synth)"
                    .into(),
            )),
            _ => Err(RuntimeError::Unsupported(
                "core-func origin is not resolvable via alias-chain".into(),
            )),
        }
    }

    /// Same as [`Self::resolve_core_func`] but also handles the
    /// `Origin::Canon` case by materialising a callback-backed
    /// [`FuncHandle`] whose invocation drives the runtime's
    /// canon-lower ⇒ `HostCallback` bridge.
    ///
    /// Cached in `cache` so the same canon-lower ordinal never
    /// synthesizes twice within one instantiation. Requires the
    /// caller-supplied `imports` map because the synthesised closure
    /// needs the [`HostCallbackDispatch`] the caller wired.
    fn resolve_core_func_with_synth(
        &mut self,
        component: &Arc<Component>,
        core_func: CoreFuncIdx,
        core_instances: &[RuntimeCoreInstance],
        cache: &mut BTreeMap<u32, FuncHandle>,
        imports: &BTreeMap<String, RefImportSource<'_>>,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_func_entry = component
            .core_funcs
            .get(core_func.0 as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported("core-func index outside the core-func space".into())
            })?;
        match core_func_entry.origin {
            Origin::Alias(alias_idx) => {
                self.resolve_core_func_via_alias(component, alias_idx, core_instances)
            }
            Origin::Canon(canon_ordinal) => {
                if let Some(cached) = cache.get(&canon_ordinal) {
                    return Ok(*cached);
                }
                let handle = self.synthesize_canon_lower_func(
                    component,
                    canon_ordinal,
                    imports,
                    resources,
                    core_instances,
                )?;
                cache.insert(canon_ordinal, handle);
                Ok(handle)
            }
            _ => Err(RuntimeError::Unsupported(
                "core-func origin is neither Alias nor Canon".into(),
            )),
        }
    }

    /// Shared alias-chain leg of [`Self::resolve_core_func`] and
    /// [`Self::resolve_core_func_with_synth`].
    fn resolve_core_func_via_alias(
        &mut self,
        component: &Component,
        alias_idx: u32,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<FuncHandle, RuntimeError> {
        let alias = component.aliases.get(alias_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported("core-func alias index outside the alias space".into())
        })?;
        let (instance_idx, name_id) = match alias {
            Alias::CoreInstanceExport {
                sort,
                instance,
                name,
            } => {
                if !matches!(sort, SortTag::CoreFunc) {
                    return Err(RuntimeError::Unsupported(
                        "core-func alias is not a core-func alias".into(),
                    ));
                }
                (*instance, *name)
            }
            Alias::InstanceExport { .. } | Alias::Outer { .. } => {
                return Err(RuntimeError::Unsupported(
                    "core-func alias is not a core-instance-export alias".into(),
                ));
            }
        };
        let src = core_instances.get(instance_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported("core-func alias references an unknown core instance".into())
        })?;
        let export_name = component.strings.get(name_id).ok_or_else(|| {
            RuntimeError::Unsupported("core-func alias name missing from the string table".into())
        })?;
        match src {
            RuntimeCoreInstance::Engine(inst) => self
                .engine
                .instance_export_func(*inst, export_name)?
                .ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "core instance is missing the func export '{export_name}'"
                    )))
                }),
            RuntimeCoreInstance::Inline(inline) => {
                inline.funcs.get(export_name).copied().ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "inline core instance has no func export '{export_name}'"
                    )))
                })
            }
        }
    }

    /// Synthesize a [`FuncHandle`] whose invocation drives the
    /// runtime's canon-lower ⇒ `HostCallback` bridge.
    ///
    /// Given a `canon lower` ordinal:
    ///
    /// 1. Look up `component.canon[ordinal]` — must be `Canon::Lower{
    ///    func, opts }`.
    /// 2. Walk `component.funcs[func]` to its `Alias::InstanceExport`
    ///    entry and, from there, back to the component-level instance
    ///    the alias projects out of. That instance MUST have
    ///    `Origin::Import(k)` — this synthesis only wires imports.
    /// 3. Look up `imports[import_name]` and require the
    ///    [`RefImportSource::HostCallback`] flavour — otherwise we
    ///    have no dispatcher to call.
    /// 4. Compute the `func_idx` within the interface (the ordinal of
    ///    the alias's projected name in the imported instance's
    ///    export list).
    /// 5. Cache the dispatch + FuncType + func_idx in a closure and
    ///    call [`HostEngine::create_host_func`] to obtain a
    ///    [`FuncHandle`] the runtime can hand into a target module's
    ///    imports via [`ExternBinding::CoreFunc`].
    ///
    /// The synthesized closure handles scalar signatures directly
    /// (Value ⇔ ComponentValue by discriminant match). Aggregate /
    /// string / list / handle args or results — where the canonical
    /// ABI would spill through the target module's memory — surface
    /// as `Error::UnsupportedFeature` at *invocation time*, not at
    /// synthesis time; that keeps the shape-agnostic wire path open
    /// for callers whose exercised subset stays scalar (which is
    /// exactly the wasi:host/primitives case the sandwich test needs).
    #[allow(clippy::too_many_lines)]
    fn synthesize_canon_lower_func(
        &mut self,
        component: &Arc<Component>,
        canon_ordinal: u32,
        imports: &BTreeMap<String, RefImportSource<'_>>,
        resources: &InstanceResources,
        // M12e-beta.3: consulted only when `Canon::Lower { opts, .. }`
        // declares `opts.callback = Some(_)`; the referenced
        // [`CoreFuncIdx`] is resolved against the currently-instantiating
        // component's core-instance space to obtain the callback's
        // [`FuncHandle`], captured in the async trampoline synthesized
        // below. Every other synth path ignores it — pure scalar
        // canon-lowers never touch `core_instances`.
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<FuncHandle, RuntimeError> {
        let canon = component.canon.get(canon_ordinal as usize).ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "canon ordinal #{canon_ordinal} outside the canon space",
            ))
        })?;
        // wit-bindgen 0.36+ carryover: resource-canon core-func imports
        // synthesize into `HostFuncCallback`-backed trampolines that
        // capture the shared `CanonResourceRegistry` and drive it at
        // guest-call time. Each op has a fixed core-Wasm signature
        // derived from the resource type's declared rep (I32 in every
        // known component today) plus a handle slot for drop / rep.
        //
        // These arms compose with `Canon::Lower` on the "canon in a
        // core-func slot" wire — the outer `resolve_core_func_with_synth`
        // caches the returned handle so an alias chain that references
        // the same canon ordinal twice only pays synthesis once.
        match canon {
            Canon::ResourceNew(target) => {
                return self.synthesize_resource_new_trampoline(
                    component,
                    *target,
                    resources,
                );
            }
            Canon::ResourceDrop(target) => {
                return self.synthesize_resource_drop_trampoline(
                    component,
                    *target,
                    resources,
                );
            }
            Canon::ResourceRep(target) => {
                return self.synthesize_resource_rep_trampoline(
                    component,
                    *target,
                    resources,
                );
            }
            // M12a Error-Context: three concrete arms that capture the
            // shared error-context handle table and drive it at
            // guest-call time.  Signatures follow the canonical ABI:
            // `new` mints a handle over `[msg_ptr, msg_len]`;
            // `debug-message` writes `(ptr, len)` at `[handle,
            // out_ptr]`; `drop` releases a handle.  See
            // `docs/holdout-1-async-cm-scoping.md` §M12a and the
            // per-op notes on each `synthesize_error_context_*`
            // helper.
            Canon::ErrorContextNew { opts: _ } => {
                return self.synthesize_error_context_new_trampoline(resources);
            }
            Canon::ErrorContextDebugMessage { opts: _ } => {
                return self.synthesize_error_context_debug_message_trampoline(resources);
            }
            Canon::ErrorContextDrop => {
                return self.synthesize_error_context_drop_trampoline(resources);
            }
            // M12b Futures tier A (resolve-then-read). See
            // `synthesize_future_*_trampoline` inline notes for the
            // per-op signature + state-machine choices.
            Canon::FutureNew(ty) => {
                return self.synthesize_future_new_trampoline(*ty, resources);
            }
            Canon::FutureRead { ty, opts: _ } => {
                return self.synthesize_future_read_trampoline(*ty, resources);
            }
            Canon::FutureWrite { ty, opts: _ } => {
                return self.synthesize_future_write_trampoline(*ty, resources);
            }
            Canon::FutureCancelRead { ty, async_: _ } => {
                return self.synthesize_future_cancel_read_trampoline(*ty, resources);
            }
            Canon::FutureCancelWrite { ty, async_: _ } => {
                return self.synthesize_future_cancel_write_trampoline(*ty, resources);
            }
            Canon::FutureDropReadable(ty) => {
                return self.synthesize_future_drop_readable_trampoline(*ty, resources);
            }
            Canon::FutureDropWritable(ty) => {
                return self.synthesize_future_drop_writable_trampoline(*ty, resources);
            }
            // M12e-alpha waitable-set arms + adjacent async-task
            // diagnostic-only arms. See `synthesize_waitable_*` and
            // `synthesize_(task|subtask)_*` for the per-op tier
            // boundaries + M12e-beta pointers.
            Canon::WaitableSetNew => {
                return self.synthesize_waitable_set_new_trampoline(resources);
            }
            Canon::WaitableJoin => {
                return self.synthesize_waitable_join_trampoline(resources);
            }
            Canon::WaitableSetPoll { cancellable: _, memory: _ } => {
                return self.synthesize_waitable_set_poll_trampoline(resources);
            }
            Canon::WaitableSetWait { cancellable: _, memory: _ } => {
                return self.synthesize_waitable_set_wait_trampoline(resources);
            }
            Canon::WaitableSetDrop => {
                return self.synthesize_waitable_set_drop_trampoline(resources);
            }
            Canon::TaskCancel => {
                return self.synthesize_task_cancel_trampoline();
            }
            Canon::SubtaskCancel { async_: _ } => {
                return self.synthesize_subtask_cancel_trampoline();
            }
            Canon::SubtaskDrop => {
                return self.synthesize_subtask_drop_trampoline();
            }
            // M12d Streams tier A. See `synthesize_stream_*_trampoline`
            // inline notes for per-op signature + state-machine
            // choices. The `{count, status}` bit-packed return word is
            // computed in-trampoline; see the [`stream_status`] module
            // for the packing.
            Canon::StreamNew(ty) => {
                return self.synthesize_stream_new_trampoline(*ty, resources);
            }
            Canon::StreamRead { ty, opts: _ } => {
                return self.synthesize_stream_read_trampoline(*ty, resources);
            }
            Canon::StreamWrite { ty, opts } => {
                return self.synthesize_stream_write_trampoline(
                    *ty,
                    opts,
                    component,
                    core_instances,
                    resources,
                );
            }
            Canon::StreamCancelRead { ty, async_: _ } => {
                return self.synthesize_stream_cancel_read_trampoline(*ty, resources);
            }
            Canon::StreamCancelWrite { ty, async_: _ } => {
                return self.synthesize_stream_cancel_write_trampoline(*ty, resources);
            }
            Canon::StreamDropReadable(ty) => {
                return self.synthesize_stream_drop_readable_trampoline(*ty, resources);
            }
            Canon::StreamDropWritable(ty) => {
                return self.synthesize_stream_drop_writable_trampoline(*ty, resources);
            }
            // M12c Async-task minimal.  See per-op synthesis-notes on
            // `synthesize_task_return_trampoline` / `synthesize_context_*` /
            // `synthesize_backpressure_*` for the trampoline shapes.
            Canon::TaskReturn { result, opts } => {
                return self.synthesize_task_return_trampoline(
                    component,
                    result.clone(),
                    opts,
                    core_instances,
                    resources,
                );
            }
            Canon::ContextGet { ty, slot } => {
                return self.synthesize_context_get_trampoline(*ty, *slot, resources);
            }
            Canon::ContextSet { ty, slot } => {
                return self.synthesize_context_set_trampoline(*ty, *slot, resources);
            }
            Canon::BackpressureInc => {
                return self.synthesize_backpressure_inc_trampoline(resources);
            }
            Canon::BackpressureDec => {
                return self.synthesize_backpressure_dec_trampoline(resources);
            }
            _ => {}
        }
        let Canon::Lower { func, opts } = canon else {
            // Give callers a specific diagnostic naming *what* kind of
            // canon shows up in the core-func space — the generic "not
            // a canon-lower entry" message hid whether we hit a
            // resource canon (handled above via
            // `synthesize_resource_{new,drop,rep}_trampoline`), an
            // error-context canon (handled by
            // `synthesize_error_context_*_trampoline` — M12a), a future
            // canon (handled via `synthesize_future_*_trampoline` —
            // M12b), or a deferred canon (async / stream / waitables /
            // threads — the remaining async-CM sub-milestones).
            let detail = match canon {
                Canon::ResourceNew(_)
                | Canon::ResourceDrop(_)
                | Canon::ResourceRep(_) => {
                    unreachable!("resource-canon arms handled above the let-else")
                }
                Canon::ErrorContextNew { .. }
                | Canon::ErrorContextDebugMessage { .. }
                | Canon::ErrorContextDrop => {
                    unreachable!(
                        "error-context-canon arms handled above the let-else (M12a)"
                    )
                }
                Canon::FutureNew(_)
                | Canon::FutureRead { .. }
                | Canon::FutureWrite { .. }
                | Canon::FutureCancelRead { .. }
                | Canon::FutureCancelWrite { .. }
                | Canon::FutureDropReadable(_)
                | Canon::FutureDropWritable(_) => {
                    unreachable!("future-canon arms handled above the let-else (M12b)")
                }
                Canon::WaitableSetNew
                | Canon::WaitableSetWait { .. }
                | Canon::WaitableSetPoll { .. }
                | Canon::WaitableSetDrop
                | Canon::WaitableJoin
                | Canon::TaskCancel
                | Canon::SubtaskCancel { .. }
                | Canon::SubtaskDrop => {
                    unreachable!(
                        "waitable / task.cancel / subtask.* arms handled above the \
                         let-else (M12e-alpha)"
                    )
                }
                Canon::StreamNew(_)
                | Canon::StreamRead { .. }
                | Canon::StreamWrite { .. }
                | Canon::StreamCancelRead { .. }
                | Canon::StreamCancelWrite { .. }
                | Canon::StreamDropReadable(_)
                | Canon::StreamDropWritable(_) => {
                    unreachable!("stream-canon arms handled above the let-else (M12d)")
                }
                Canon::TaskReturn { .. }
                | Canon::ContextGet { .. }
                | Canon::ContextSet { .. }
                | Canon::BackpressureInc
                | Canon::BackpressureDec => {
                    unreachable!(
                        "async-task-canon arms handled above the let-else (M12c)"
                    )
                }
                Canon::Deferred(d) => alloc::format!(
                    "Canon::Deferred(kind={:?}, feature={:?}) — canon opcodes in the \
                     async/waitables/threads families are recognised by the parser \
                     but their runtime dispatch belongs to a later async-CM \
                     sub-milestone (M12c async-task, M12e waitables + scheduler)",
                    d.kind, d.feature,
                ),
                // Lift is the only remaining executable arm; it produces a
                // component-space func, not a core-space one, so hitting
                // it here is a real wire error rather than a deferred gap.
                Canon::Lift { .. } => {
                    "Canon::Lift referenced as a core-func origin — canon-lift produces \
                     a component-space func handle, not a core-space one"
                        .into()
                }
                Canon::Lower { .. } => unreachable!("checked by outer let-else"),
            };
            return Err(RuntimeError::Unsupported(alloc::format!(
                "canon ordinal #{canon_ordinal} referenced as a core-func origin: {detail}",
            )));
        };
        // M12e-beta.3: resolve `opts.callback` (a CoreFuncIdx pointing
        // into the currently-instantiating component's core-func
        // space) into a `FuncHandle` we can invoke later. When set,
        // the mint-helper tail routes the trampoline through
        // [`HostEngine::create_host_func_async`] so the trampoline
        // body can fire the callback via `engine.call` after the
        // underlying host dispatch returns — no host cooperation
        // required. When unset, the trampoline uses the classic sync
        // path.
        let callback_handle: Option<FuncHandle> = match opts.callback {
            Some(cb_idx) => Some(self.resolve_core_func(component, cb_idx, core_instances)?),
            None => None,
        };
        // Holdout-3 memory-mode context: derive from the canon-lower's
        // own canonical opts. `(memory M) (realloc R) string-encoding=E`
        // is exactly the tuple a memory-mode trampoline needs to lift
        // args off / lower results back onto the flat wire — mid-call
        // the guest will have marshalled `string` / `list<T>` payloads
        // into `M` via `R`, so the trampoline must read + write against
        // that same pair. Resolving the CoreMemIdx / CoreFuncIdx against
        // `core_instances` gives us `MemoryHandle` / `FuncHandle` values
        // captured into the trampoline's `'static` closure.
        //
        // Falls back to the caller-supplied `RefImportSource::HostCallback::memory`
        // field when the canon lower carries no memory / realloc opts —
        // e.g. a scalar-only shim that was hand-wired against a host
        // that supplied its own memory context.  In practice, wit-
        // bindgen-shaped shim components always name their outer core
        // memory + realloc when the interface's flat signature carries
        // any memory-mode leaf, so the opts-derived branch is the one
        // that actually fires for adapter-wasm-cm & friends.
        //
        // M7 wall #5: accept `(memory M)`-only opts (no `(realloc R)`)
        // and synthesize a null-sentinel realloc handle. wit-bindgen
        // omits `(realloc R)` from a canon-lower whenever the
        // interface's flat signature never invokes guest-side
        // allocation — the common shape is a results-spill retptr that
        // holds only fixed-size discriminant + handle bytes (e.g.
        // `wasi:cli/terminal-stdin.get-terminal-stdin() ->
        // option<terminal-input>` — the ValShape is `Aggregate` and
        // `store_value_at_dyn` writes an [i32,i32] discriminant/handle
        // pair without touching realloc). If a subsequent lift/lower
        // path DOES reach `call_realloc_dyn` against the null-sentinel
        // FuncHandle the engine will surface a clean trap rather than
        // silently corrupt guest state. Mirrors the memory-only pattern
        // already used by [`Self::synthesize_task_return_trampoline`]
        // for the M12c `canon task.return (memory M)` lift-only site.
        let opts_derived_memory: Option<HostCallbackMemory> =
            match (opts.memory, opts.realloc) {
                (Some(mem_idx), Some(realloc_idx)) => {
                    let memory = self.resolve_core_mem(component, mem_idx, core_instances)?;
                    let realloc =
                        self.resolve_core_func(component, realloc_idx, core_instances)?;
                    Some(HostCallbackMemory {
                        memory,
                        realloc,
                        string_encoding: opts.string_encoding,
                    })
                }
                (Some(mem_idx), None) => {
                    let memory = self.resolve_core_mem(component, mem_idx, core_instances)?;
                    Some(HostCallbackMemory {
                        memory,
                        realloc: wasmcm_host_api::FuncHandle::new(0, 0),
                        string_encoding: opts.string_encoding,
                    })
                }
                _ => None,
            };
        // Walk component.funcs[func] to find the underlying alias.
        let f_entry = component.funcs.get(func.0 as usize).ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "canon-lower func-idx #{fx} is outside the component-func space",
                fx = func.0,
            ))
        })?;
        let alias_idx = match f_entry.origin {
            Origin::Alias(idx) => idx,
            other => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "canon-lower target func has origin {other:?} — only Alias into an \
                     imported instance is wired (canon-lifted or re-canon-lowered \
                     targets need distinct plumbing)"
                )));
            }
        };
        let alias = component.aliases.get(alias_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported("canon-lower alias index outside the alias space".into())
        })?;
        let (instance_ordinal, projected_name_id) = match alias {
            Alias::InstanceExport {
                sort,
                instance,
                name,
            } => {
                if !matches!(sort, SortTag::Func) {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "canon-lower target alias projects sort {sort:?} — expected Func",
                    )));
                }
                (*instance, *name)
            }
            _ => {
                return Err(RuntimeError::Unsupported(
                    "canon-lower target alias is not an `alias export instance` projection".into(),
                ));
            }
        };
        let instance_entry = component
            .instances_by_idx
            .get(instance_ordinal as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "canon-lower alias references instance-space ordinal #{instance_ordinal} \
                     which is outside instances_by_idx",
                ))
            })?;
        let import_ordinal = match instance_entry.origin {
            Origin::Import(k) => k,
            other => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "canon-lower alias references instance-space ordinal #{instance_ordinal} \
                     with origin {other:?} — only Import is wired for the HostCallback \
                     bridge"
                )));
            }
        };
        let import_entry = component
            .imports
            .get(import_ordinal as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "canon-lower target imports ordinal #{import_ordinal} which is outside \
                 the component's import list",
                ))
            })?;
        let import_name = import_entry.name.name.to_string();
        let projected_name = component.strings.get(projected_name_id).ok_or_else(|| {
            RuntimeError::Unsupported(
                "canon-lower projected name missing from the string table".into(),
            )
        })?;
        // Look up the caller-supplied source for that import name.
        //
        // The HostCallback arm mints a scalar trampoline (Wall 2 shape).
        // The Instance arm (Wall 11) walks into the projected
        // [`RuntimeInstance`]'s exports for `projected_name` — when
        // that binding is an [`ExportBindingKind::ImportedFunc`] (a
        // shim-component re-export of one of its own Origin::Import
        // funcs), return the already-resolved FuncHandle directly.
        // The Func arm (Wall 11) — currently unreachable at this
        // outer-canon-lower site since func-typed imports on the
        // canon-lower's outer are declared instance-typed by the
        // shim-component pattern — is kept for symmetry.
        let (dispatch, num_funcs, memory_ctx, provider_func_names) = match imports.get(&import_name) {
            Some(RefImportSource::HostCallback {
                dispatch,
                num_funcs,
                memory,
                provider_func_names,
                ..
            }) => (
                alloc::sync::Arc::clone(dispatch),
                *num_funcs,
                memory.clone(),
                alloc::sync::Arc::clone(provider_func_names),
            ),
            Some(RefImportSource::Instance(shim_inst)) => {
                // Wall 11: cross-component invocation through a
                // projected shim's exports. Look up the shim's export
                // for `projected_name` — Wall 11 binds these as
                // [`ExportBindingKind::ImportedFunc`] via
                // `try_bind_imported_func_export`. When present, the
                // resolved handle is the underlying core func the outer
                // canon-lift arg wired. That handle IS the callable —
                // for scalar-only signatures (which the sandwich
                // exercises), we can return it directly as the
                // canon-lower's target so the consumer's core module
                // links to it via `ExternBinding::CoreFunc` with no
                // trampoline overhead. The engine re-typechecks the
                // wiring at core-instance instantiation time, so a
                // mismatch between the interface's declared func type
                // and the ImportedFunc's stored one surfaces there
                // rather than needing a duplicated shape check here.
                if let Some((handle, shim_func_ty, shim_outer_opts)) =
                    shim_inst.imported_func_handle_and_opts(projected_name)
                {
                    // Wall 6: the shim's exported handle is a raw core
                    // func whose signature was determined by whichever
                    // engine-side shape produced it — typically a
                    // canon-lift target on the source side, giving the
                    // LIFT flat form
                    // (`flatten_functype(_, _, 'lift')` in
                    // `CanonicalABI.md`). The *current* canon-lower
                    // needs the LOWER flat form
                    // (`flatten_functype(_, _, 'lower')`). The two
                    // agree for scalars and for aggregates whose flat
                    // results fit inside `MAX_FLAT_RESULTS`, but they
                    // diverge whenever the CM result spills through
                    // the retptr rule: lift returns the retptr, lower
                    // accepts it as a trailing param.
                    //
                    // Wall 6 detects the mismatch and either delegates
                    // to the Wall 7 lift-to-lower adapter synthesizer
                    // (when the shape sits in the currently-supported
                    // subset — see [`Self::synthesize_lift_to_lower_adapter`]
                    // for the covered subspace), or refuses cleanly
                    // naming the wac composition boundary + the
                    // specific shape that isn't wired yet. The wall-6
                    // diagnostic stays intact for shapes the adapter
                    // doesn't yet cover so the next-rung agent has
                    // actionable telemetry.
                    let expected_iface_ty_idx = match &import_entry.ty {
                        ExternType::Instance(idx) => Some(*idx),
                        _ => None,
                    };
                    if let Some(iface_ty_idx) = expected_iface_ty_idx {
                        if let Ok((
                            _,
                            expected_func_ty,
                            expected_local_types,
                            expected_local_to_outer,
                        )) = resolve_interface_func_slot(
                            component,
                            iface_ty_idx,
                            projected_name,
                        )
                        {
                            let local_ref: Option<&[Option<TypeDef>]> =
                                if expected_local_types.is_empty() {
                                    None
                                } else {
                                    Some(&expected_local_types)
                                };
                            if let Ok(expected_sig) = component_func_ty_to_core(
                                component,
                                local_ref,
                                &expected_func_ty,
                            ) {
                                let actual_sig = self.engine.func_type_of(handle);
                                // Sentinel handling: engines whose
                                // introspection can't see a core-func's
                                // signature (JS `WebAssembly.Function`
                                // without the `.type()` accessor —
                                // production Node / Safari / Firefox)
                                // return `FuncType { params: [],
                                // results: [] }` from
                                // [`HostEngine::func_type_of`]. Under
                                // that sentinel we cannot tell whether
                                // the shim's raw LIFT-shaped handle
                                // matches the canon-lower's LOWER shape
                                // by direct comparison — but we can
                                // decide structurally from the CM
                                // spill rules alone, without asking the
                                // engine: LIFT and LOWER core wires
                                // structurally diverge iff the func
                                // spills results through the retptr
                                // rule (LIFT returns `[i32]` retptr,
                                // LOWER accepts `[i32]` trailing param
                                // — different arity), OR any param is
                                // memory-mode (wire agrees but pointer-
                                // target memory differs — silent
                                // read/write against the wrong side
                                // without an adapter). Every other CM
                                // shape shares a byte-identical LIFT
                                // and LOWER wire and the raw handle
                                // is a safe pass-through.  On engines
                                // that DO introspect, honour the direct
                                // comparison as before.
                                let actual_is_unknown = actual_sig.params.is_empty()
                                    && actual_sig.results.is_empty();
                                let any_memmode_param = expected_sig
                                    .param_shapes
                                    .iter()
                                    .any(|s| matches!(s, ValShape::MemoryMode { .. }));
                                let structural_mismatch =
                                    expected_sig.results_spilled || any_memmode_param;
                                let sig_mismatch = if actual_is_unknown {
                                    structural_mismatch
                                } else {
                                    actual_sig != expected_sig.core_ty
                                };
                                if sig_mismatch {
                                    // Wall 7: try to synthesize a
                                    // lift-to-lower adapter for this
                                    // shape. If the adapter walker can
                                    // handle it, the returned
                                    // trampoline handle IS the
                                    // canon-lower's target (same
                                    // ExternBinding::CoreFunc wire the
                                    // sandwich pass-through uses,
                                    // but backed by a synthesized
                                    // trampoline body that bridges
                                    // the two direction-shaped
                                    // memory contexts). If the walker
                                    // refuses (shape not yet in the
                                    // supported subset), fall back to
                                    // the wall-6 refusal below —
                                    // never weaken it.
                                    // Instance arm doesn't have a
                                    // HostCallback-supplied memory_ctx
                                    // (Instance sources carry their
                                    // own memory via the shim's canon
                                    // opts, not via the outer arg's
                                    // slot); the guest side is always
                                    // `opts_derived_memory` — the
                                    // current canon-lower's own
                                    // resolved memory/realloc/encoding.
                                    let guest_ctx = opts_derived_memory;
                                    if let Some(guest_mem) = guest_ctx {
                                        match self.synthesize_lift_to_lower_adapter(
                                            component,
                                            &expected_func_ty,
                                            &expected_local_types,
                                            &expected_local_to_outer,
                                            guest_mem,
                                            handle,
                                            &expected_sig,
                                            shim_outer_opts,
                                            resources,
                                        ) {
                                            Ok(adapter_handle) => {
                                                return Ok(adapter_handle);
                                            }
                                            Err(adapter_err) => {
                                                return Err(RuntimeError::Unsupported(alloc::format!(
                                                    "canon-lower target import \
                                                     '{import_name}' is satisfied through a \
                                                     wac-composed shim whose exported handle \
                                                     for '{projected_name}' has core \
                                                     signature {actual_sig:?} — the lift \
                                                     shape produced on the source side — but \
                                                     the current canon-lower's declared opts \
                                                     + type flatten to {expected_ty:?} — the \
                                                     lower shape. Wall 7's lift-to-lower \
                                                     adapter synthesizer refused this shape: \
                                                     {adapter_err:?}. \
                                                     shim_stored_ft={shim_func_ty:?}",
                                                    expected_ty = expected_sig.core_ty,
                                                )));
                                            }
                                        }
                                    }
                                    return Err(RuntimeError::Unsupported(alloc::format!(
                                        "canon-lower target import \
                                         '{import_name}' is satisfied through a \
                                         wac-composed shim whose exported handle \
                                         for '{projected_name}' has core \
                                         signature {actual_sig:?} — the lift \
                                         shape produced on the source side — but \
                                         the current canon-lower's declared opts \
                                         + type flatten to {expected_ty:?} — the \
                                         lower shape. wasm-cm does not yet \
                                         synthesize a lift-to-lower adapter for \
                                         wac-composed shim hops whose CM \
                                         signature transitively contains a \
                                         memory-mode leaf that spills through the \
                                         retptr rule (Wall 6 follow-up); the \
                                         sandwich (scalar-only) path and the \
                                         fits-in-MAX_FLAT_RESULTS aggregate path \
                                         remain open. Wall 7 adapter synthesis \
                                         refused: the current canon-lower did not \
                                         resolve a guest-side `HostCallbackMemory` \
                                         (no memory/realloc canon opts declared \
                                         and no HostCallback-supplied context) — \
                                         the retptr-protocol adapter needs guest \
                                         memory to write the marshalled result \
                                         into. shim_stored_ft={shim_func_ty:?}",
                                        expected_ty = expected_sig.core_ty,
                                    )));
                                }
                            }
                        }
                    }
                    // Shape matches (or we couldn't compute it — fall
                    // back to the historical short-circuit and let the
                    // downstream bag-of-exports check catch any
                    // residual mismatch with its own diagnostic).
                    return Ok(handle);
                }
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "canon-lower target import '{import_name}' is satisfied by an \
                     Instance-backed source but the projected export \
                     '{projected_name}' is not bound as an ImportedFunc — the shim's \
                     re-export shape does not match Wall 11's supported arm"
                )));
            }
            Some(RefImportSource::Type { .. }) => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "canon-lower target import '{import_name}' is satisfied by a Type \
                     ordinal — a type-typed import can never back a canon-lower (which \
                     needs a callable func/instance)"
                )));
            }
            Some(RefImportSource::Func { handle, .. }) => {
                // Wall 11 symmetry: an outer that satisfies a
                // func-typed canon-lower target directly with a
                // FuncHandle can hand that handle through unmodified —
                // the consumer's core-module import wiring uses
                // `ExternBinding::CoreFunc` and the engine links
                // cross-instance without a trampoline.
                return Ok(*handle);
            }
            None => {
                return Err(RuntimeError::UnsatisfiedImport { name: import_name });
            }
        };
        // Compute `func_idx` = ordinal of `projected_name` in the
        // interface's export list. Walk the imported instance type
        // body's decls in wire order and count Export/Func decls.
        let interface_ty_idx = match &import_entry.ty {
            ExternType::Instance(idx) => *idx,
            ExternType::Func(_) => {
                // Func-typed component-level import: there's only one
                // func under the name, so func_idx is always 0.  A
                // bare-func import has no interface local type space
                // beyond the outer component's — pass an empty
                // override so all Refs resolve against `outer`.
                let func_ty = Self::func_type_of_canon_lower_target(component, *func)?;
                let handle = self.mint_host_callback_handle_with_local(
                    component,
                    &func_ty,
                    &[],
                    // Bare-func import: no interface-local type space,
                    // so no local -> outer preimage layer to pass.
                    &[],
                    dispatch,
                    0,
                    num_funcs,
                    resources,
                    opts_derived_memory.or(memory_ctx),
                    callback_handle,
                )?;
                return Ok(handle);
            }
            other => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "canon-lower target import '{import_name}' has extern-type \
                     {other:?} — only Instance / Func imports are wired"
                )));
            }
        };
        let (func_idx_in_interface, func_ty, local_types, local_to_outer) =
            resolve_interface_func_slot(component, interface_ty_idx, projected_name)?;
        // Wall 11 (provider-side ordering translation): when the
        // HostCallback source carries a `provider_func_names` snapshot
        // (populated at top-level instantiate from the outer
        // component's declared import type), translate the subset-
        // local `func_idx_in_interface` back to the FULL provider's
        // dispatch index by looking up `projected_name`. Without this
        // translation, a nested-component canon-lower whose target
        // interface is a SUBSET of the FULL provider (wac composition
        // pattern) would dispatch to the wrong JS-side switch arm and
        // silently invoke the wrong function — surfacing as a
        // canonical type mismatch at store time.
        //
        // The `num_funcs` bound stays the FULL provider's count (the
        // JS side registered that many slots), so a lookup miss
        // downgrades to a clean synth-time refusal rather than
        // silently indexing into the wrong slot.
        //
        // On empty `provider_func_names` (Wall 5 stub, pre-Wall-11
        // fixtures), pass the subset-local slot through unchanged —
        // that preserves the pre-Wall-11 wire for HostCallback
        // sources whose provider ordering was never snapshotted (the
        // subset-vs-full mismatch does not surface without wac
        // composition producing subsets in the first place).
        let dispatch_func_idx = if provider_func_names.is_empty() {
            func_idx_in_interface
        } else {
            match provider_func_names
                .iter()
                .position(|n| n == projected_name)
            {
                Some(idx) => {
                    #[allow(clippy::cast_possible_truncation)]
                    let idx_u32 = idx as u32;
                    idx_u32
                }
                None => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "canon-lower target func '{projected_name}' (interface \
                         '{import_name}', subset-local func_slot={func_idx_in_interface}) \
                         does not appear in the FULL provider's declared function name \
                         list ({provider_names:?}) — the wac composition satisfies this \
                         nested import from a HostCallback whose registered ordering has \
                         no entry with that name. The provider's WIT registration must \
                         cover every func any downstream subset references (Wall 11 \
                         provider-side ordering translation).",
                        provider_names = &*provider_func_names,
                    )));
                }
            }
        };
        let handle = self.mint_host_callback_handle_with_local(
            component,
            &func_ty,
            &local_types,
            // Wall 20: thread the per-local-slot outer TypeIdx
            // preimage through so the trampoline's ResourceCtx can
            // resolve interface-local resource Refs (e.g. an
            // `own<TypeIdx(0)>` returned by
            // `host:onnx-runtime/runtime.session.load` whose local
            // slot 0 is an abstract `type (sub resource)` export)
            // via [`marshal::resolve_resource_id_local`]'s
            // outer-preimage fallback.
            &local_to_outer,
            dispatch,
            dispatch_func_idx,
            num_funcs,
            resources,
            opts_derived_memory.or(memory_ctx),
            callback_handle,
        )?;
        Ok(handle)
    }

    /// Materialise the runtime [`FuncType`] for a canon-lower target
    /// whose extern-type is a bare `Func`. Consulted from
    /// [`Self::synthesize_canon_lower_func`] when the import is func-
    /// typed (not instance-typed) — the FuncIdx points directly at the
    /// imported func, so we just walk `component.funcs[func]` to its
    /// aliased func-type.
    fn func_type_of_canon_lower_target(
        component: &Component,
        func: wasmcm_ir::FuncIdx,
    ) -> Result<wasmcm_ir::FuncType, RuntimeError> {
        // The func's slot in `component.funcs` was introduced by an
        // Import (see the discriminant in synthesize_canon_lower_func's
        // caller); the import declared it with an ExternType::Func
        // whose TypeIdx points at a TypeDef::Func body. Chase that.
        let entry = component.funcs.get(func.0 as usize).ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "canon-lower func-idx #{fx} is outside the component-func space",
                fx = func.0,
            ))
        })?;
        let import_ordinal = match entry.origin {
            Origin::Import(k) => k,
            other => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "canon-lower target func origin {other:?} but func-typed import \
                     resolution expected Import"
                )));
            }
        };
        let import = component
            .imports
            .get(import_ordinal as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported("canon-lower target import ordinal out of range".into())
            })?;
        let ExternType::Func(type_idx) = &import.ty else {
            return Err(RuntimeError::Unsupported(
                "canon-lower target import is not func-typed".into(),
            ));
        };
        let ty = resolve_type_def(component, *type_idx)
            .and_then(|td| match td {
                TypeDef::Func(f) => Some(f.clone()),
                _ => None,
            })
            .ok_or_else(|| {
                RuntimeError::Unsupported(
                    "canon-lower target import's type-idx does not resolve to a func \
                     type"
                        .into(),
                )
            })?;
        Ok(ty)
    }

    /// Shared tail of [`Self::synthesize_canon_lower_func`]: construct
    /// the trampoline closure + register it with the engine to get a
    /// callback-backed [`FuncHandle`].
    ///
    /// Holdout-3 widening: the trampoline now handles aggregate
    /// signatures whose transitive flat form is memory-free (records
    /// / tuples / variants / options / results / enums / flags / own
    /// / borrow over scalar or nested-flat leaves).  Each such shape
    /// is classified at synthesis time via [`val_shape_of`] and lifted
    /// / lowered at call time through
    /// [`crate::marshal::lift_flat_component_value_memfree`] /
    /// [`crate::marshal::lower_flat_component_value_memfree`], which
    /// reuse the same canonical helpers as the outer
    /// [`RuntimeInstance::call_export_core`] path.
    ///
    /// Shapes that require guest memory or the target's realloc — any
    /// signature transitively containing `string` or `list<T>` —
    /// still refuse at synthesis time.  The
    /// [`wasmcm_host_api::HostFuncCallback`] surface carries no engine
    /// handle, so there is no in-callback path to
    /// `engine.memory_read` / `memory_write` / drive
    /// `cabi_realloc`.  Closing that gap requires threading an
    /// `Arc<dyn HostEngine + Send + Sync + 'static>` (plus late-bound
    /// memory + realloc lookups) through the trampoline capture — a
    /// wider refactor than this holdout scopes.
    #[allow(clippy::too_many_arguments)]
    fn mint_host_callback_handle_with_local(
        &mut self,
        component: &Arc<Component>,
        func_ty: &wasmcm_ir::FuncType,
        local_types: &[Option<TypeDef>],
        // Wall 20: per-local-slot outer [`TypeIdx`] preimage (from
        // [`resolve_interface_func_slot`]). Threaded into the
        // trampoline's [`marshal::ResourceCtx::local_to_outer_res`] so
        // `own` / `borrow` arms of the walker can resolve interface-
        // local resource Refs — in particular the abstract
        // `type (sub resource)` local slots (whose body is `None`)
        // whose concrete outer counterpart lives at an
        // `Alias::InstanceExport { sort: Type, instance: <iface>, name }`
        // slot in the enclosing component's `types_by_idx`. Without
        // this the trampoline's `store_value_at_dyn` for an
        // `own<TypeIdx(0)>` result (e.g. `host:onnx-runtime`'s
        // `runtime.session.load -> own<session>`) surfaces as
        // `UnknownResourceType { type_idx: TypeIdx(0) }` because the
        // outer's `type_idx_to_id` has no entry at outer TypeIdx 0.
        // Symmetric to the wall-7 `synthesize_lift_to_lower_adapter`
        // threading landed at wall 12.
        local_to_outer_res: &[Option<TypeIdx>],
        dispatch: HostCallbackDispatch,
        func_idx_in_interface: u32,
        num_funcs: u32,
        resources: &InstanceResources,
        // Holdout-3 memory-mode follow-up: caller threads through an
        // optional `HostCallbackMemory` so a memory-mode trampoline
        // (`string` / `list<T>` in the flat signature) can reach
        // guest memory + cabi_realloc at dispatch time.  Consumed
        // below: if any param / result classifies to
        // `ValShape::MemoryMode` we delegate to
        // [`Self::mint_host_callback_handle_memfull`], which routes
        // the callback through the widened
        // [`wasmcm_host_api::create_host_func_ext`] surface.
        memory_ctx: Option<HostCallbackMemory>,
        // M12e-beta.3: caller threads through the resolved
        // `opts.callback` [`FuncHandle`] (if the CM `canon lower`
        // declared one). When set, the mint tail routes through
        // [`Self::mint_host_callback_handle_async`] so the trampoline
        // body fires the callback via `engine.call` on completion of
        // the underlying host dispatch — no host cooperation needed.
        callback_handle: Option<FuncHandle>,
    ) -> Result<FuncHandle, RuntimeError> {
        // Wire-time bounds check — the interface's declared func slot
        // count MUST accommodate this index. Fail here rather than at
        // per-call time so a misconfigured HostCallback never survives
        // instantiation.
        if func_idx_in_interface >= num_funcs {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "canon-lower target func_idx={func_idx_in_interface} exceeds the \
                 HostCallback's declared num_funcs={num_funcs}"
            )));
        }
        // Build the wasmcm-host-api core FuncType from the CM func
        // signature.  Aggregate types transitively containing
        // `string` / `list<T>` route through
        // [`Self::mint_host_callback_handle_memfull`] (see the
        // memory-mode holdout-3 follow-up).  The returned
        // [`LowerCoreSignature`] already applies the canonical
        // `flatten_functype(opts, ft, 'lower')` spill rules — a
        // memory-mode-classified result whose flat form exceeds
        // `MAX_FLAT_RESULTS` has been moved off the wire and reported
        // through a trailing `i32` retptr on `core_ty.params`.
        let local_types_opt: Option<&[Option<TypeDef>]> =
            if local_types.is_empty() { None } else { Some(local_types) };
        let LowerCoreSignature {
            core_ty,
            param_shapes,
            result_shape,
            params_spilled,
            results_spilled,
        } = component_func_ty_to_core(component, local_types_opt, func_ty)?;
        // M12e-beta.3 async-callback dispatch: if the canon-lower
        // declared `opts.callback = Some(F)`, route through the
        // async-callback path — the trampoline body fires the
        // resolved callback [`FuncHandle`] via `engine.call` on
        // completion of the underlying host dispatch. The routing
        // supersedes the memory-mode / scalar split below because
        // the async path uses the widened
        // [`wasmcm_host_api::create_host_func_async`] engine surface
        // (which passes `&dyn HostEngine` in) and layers callback
        // firing on top of whichever shape the trampoline body
        // needs. For the initial landing we only wire the scalar-
        // signature async trampoline; memory-mode + async is
        // deferred alongside a broader canon-async body walker.
        if let Some(cb_handle) = callback_handle {
            let needs_memory = any_shape_needs_memory(
                param_shapes.iter().chain(result_shape.iter()),
            );
            if needs_memory || params_spilled || results_spilled {
                return Err(RuntimeError::Unsupported(
                    "canon-lower with opts.callback = Some(_) contains a memory-mode \
                     leaf or a params/results-spill retptr in its signature — the async + \
                     memory-mode / retptr combination is deferred; the async trampoline \
                     currently supports only signatures that classify to scalar / \
                     memfree-aggregate shapes without spilling"
                        .into(),
                ));
            }
            return self.mint_host_callback_handle_async(
                core_ty,
                param_shapes,
                result_shape,
                dispatch,
                func_idx_in_interface,
                resources,
                component,
                local_types,
                local_to_outer_res,
                cb_handle,
            );
        }
        // Holdout-3 memory-mode dispatch: if any param / result
        // classifies to `ValShape::MemoryMode`, OR the canon-lower
        // spill rule moved results off the flat wire onto a retptr,
        // OR the params-side flat form exceeds `MAX_FLAT_PARAMS`, the
        // trampoline needs engine + memory + realloc at call time.
        // Delegate to the ext-callback path when a
        // `HostCallbackMemory` is available, otherwise refuse cleanly
        // with a diagnostic naming the offending leaf / spill.
        let needs_memory = any_shape_needs_memory(
            param_shapes.iter().chain(result_shape.iter()),
        );
        if needs_memory || params_spilled || results_spilled {
            let Some(mem_ctx) = memory_ctx else {
                let offender_desc: String = if params_spilled {
                    "params flat sequence exceeds MAX_FLAT_PARAMS — the \
                     canon-lower spill rule collapses all params into a single \
                     i32 retptr into guest memory".to_string()
                } else if results_spilled {
                    "results flat sequence exceeds MAX_FLAT_RESULTS — the \
                     canon-lower spill rule appends a synthetic i32 retptr to \
                     params and writes results into guest memory".to_string()
                } else {
                    let offender = param_shapes
                        .iter()
                        .chain(result_shape.iter())
                        .find(|s| matches!(s, ValShape::MemoryMode { .. }))
                        .expect("needs_memory implies at least one memory-mode shape");
                    alloc::format!("memory-mode leaf: {offender:?}")
                };
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "canon-lower trampoline signature needs guest-memory + realloc \
                     access ({offender_desc}) but the satisfying \
                     `ImportedInstance::HostCallback` slot did not supply a \
                     `HostCallbackMemory` context — populate the `memory` field \
                     with `Some(HostCallbackMemory {{ memory, realloc, \
                     string_encoding }})` to enable the memory-mode / retptr \
                     trampoline path (holdout-3 memory-mode follow-up + M7 wall \
                     #1 retptr protocol)"
                )));
            };
            // M15.7d: hand the raw CM ValTypes down so the
            // params-spill path can walk the guest-memory tuple layout
            // via `load_value_at_dyn` at synth-computed offsets.
            let param_types: Vec<ValType> =
                func_ty.params.iter().map(|(_, vt)| vt.clone()).collect();
            return self.mint_host_callback_handle_memfull(
                component,
                func_ty,
                core_ty,
                param_shapes,
                &param_types,
                result_shape,
                dispatch,
                func_idx_in_interface,
                resources,
                local_types,
                local_to_outer_res,
                mem_ctx,
                params_spilled,
                results_spilled,
            );
        }
        let param_flat_lens: Vec<usize> = param_shapes
            .iter()
            .map(|s| match s {
                ValShape::Scalar(_) => 1,
                ValShape::Aggregate { flat, .. } => flat.len(),
                ValShape::MemoryMode { flat, .. } => flat.len(),
            })
            .collect();
        let expected_arg_count: usize = param_flat_lens.iter().sum();
        let result_flat_len: usize = match &result_shape {
            None => 0,
            Some(ValShape::Scalar(_)) => 1,
            Some(ValShape::Aggregate { flat, .. }) => flat.len(),
            Some(ValShape::MemoryMode { flat, .. }) => flat.len(),
        };
        // R3-Lower B1.2 (ADR-009 Phase 2): try to precompile a marshal
        // plan for this trampoline's func signature. When the plan
        // builds, the closure body swaps
        // `marshal::lift_flat_component_value_memfree` /
        // `marshal::lower_flat_component_value_memfree` for
        // `plan::lift_params_via_plan` / `plan::lower_result_via_plan`
        // — a linear op-tape walk rather than a recursive tree walk.
        //
        // Honors `self.plan_enabled` so bench harnesses can isolate the
        // plan's contribution via [`Self::set_marshal_plan_enabled`].
        //
        // Plan-build errors (broken IR) fold to `None` so the
        // interpreter path stays authoritative — mirroring the export
        // path's policy at `bind_local_export`.
        //
        // R3-Lower G7 (2026-08-13): route through the local_types-aware
        // [`plan::MarshalPlan::try_build_with_local`] so aggregate Refs
        // whose `TypeIdx` addresses the interface-local type space
        // resolve against the interface's local slots before falling
        // through to `component.types_by_idx`. Phase 2 also threads
        // `local_to_outer_res` + `resources` so `own<T>` / `borrow<T>`
        // targets addressing local slots get their `ResourceId`
        // resolved at build time (via `resolve_local_own_borrow_id`)
        // and baked into `LeafKind::OwnById` / `LeafKind::BorrowById`
        // (executor uses `wire_of_by_id_pub` / `adopt_wire_handle_by_id_pub`,
        // bypassing `type_idx_to_id`).
        //
        // See `docs/wasmcm-interpreter-replacement-plan.md` §5.5.3.
        let local_types_for_plan: Option<&[Option<TypeDef>]> = if local_types.is_empty() {
            None
        } else {
            Some(local_types)
        };
        let local_to_outer_res_for_plan: Option<&[Option<TypeIdx>]> =
            if local_to_outer_res.is_empty() {
                None
            } else {
                Some(local_to_outer_res)
            };
        let marshal_plan: Option<Arc<plan::MarshalPlan>> = if self.plan_enabled {
            plan::MarshalPlan::try_build_with_local(
                component,
                func_ty,
                local_types_for_plan,
                local_to_outer_res_for_plan,
                Some(resources),
            )
            .unwrap_or(None)
            .map(Arc::new)
        } else {
            None
        };
        // R3-Lower B1.2: capture the shared runtime-scoped counters
        // (fast-path vs interpreter-fallback). These bump per call from
        // inside the `'static` trampoline closure, so an `Arc<Atomic*>`
        // is the natural shape — the counter view is owned by the
        // runtime and every trampoline this mint pass produces shares
        // the same handle. See the field docstrings on
        // [`Runtime::trampoline_plan_used_count`] for the observability
        // contract.
        let plan_used_counter: Arc<AtomicUsize> = Arc::clone(&self.trampoline_plan_used_count);
        let plan_fallback_counter: Arc<AtomicUsize> =
            Arc::clone(&self.trampoline_plan_fallback_count);
        // Capture what the trampoline needs at call time.
        let dispatch_captured = dispatch;
        let resources_captured = resources.clone();
        let component_captured: Arc<Component> = Arc::clone(component);
        let param_shapes_captured = param_shapes;
        let result_shape_captured = result_shape;
        let param_flat_lens_captured = param_flat_lens;
        let marshal_plan_captured = marshal_plan;
        // Snapshot the interface-local type-space override so the
        // trampoline can resolve local Refs at call time.  Cloned into
        // an owned Vec because the closure is `'static`.
        let local_types_captured: Vec<Option<TypeDef>> = local_types.to_vec();
        // Wall 20: snapshot the local -> outer TypeIdx preimage
        // mapping alongside `local_types_captured`. See the docstring
        // on the enclosing method's `local_to_outer_res` param for
        // why this is required for `own` / `borrow` arms of the
        // walker to resolve interface-local resource Refs whose local
        // body is an abstract `type (sub resource)` slot (None).
        let local_to_outer_res_captured: Vec<Option<TypeIdx>> = local_to_outer_res.to_vec();
        let callback: HostFuncCallback = alloc::sync::Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                if args.len() != expected_arg_count {
                    return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm canon-lower trampoline: expected {expected_arg_count} flat \
                         args, got {n}",
                        n = args.len(),
                    )));
                }
                let l2o_ref: Option<&[Option<TypeIdx>]> =
                    if local_to_outer_res_captured.is_empty() {
                        None
                    } else {
                        Some(&local_to_outer_res_captured)
                    };
                // R3-Lower B1.2 (ADR-009 Phase 2) fast path — when
                // `MarshalPlan::try_build` accepted this trampoline's
                // signature at mint time, drive the flat wire through
                // the precompiled leaf-op tape instead of the
                // interpreter's recursive tree walk. Byte-identical
                // result to the fallback path below (proven by the
                // `lower ∘ lift_params_via_plan = identity` and
                // `lift ∘ lower_result_via_plan = identity` round-trip
                // tests in `plan::tests`); the win is a shorter
                // per-call code path (no recursive `flatten_vt`, no
                // per-label String allocation, no `CoreValue -> Value`
                // intermediate Vec, no `resolve_type_def` walk).
                //
                // Wall 27 discipline: the plan helpers acquire the
                // resource registry lock only inside a single leaf
                // op (`own` / `borrow`) via `ResourceCtx::with_registry`
                // — the same locking discipline as the fallback
                // walker. No wasmcm-owned guard survives across the
                // JS host dispatch between `lift_params_via_plan` and
                // `lower_result_via_plan`. See `plan.rs` module doc
                // and the wall-27 comment on `lift_params_via_plan`.
                if let Some(plan) = &marshal_plan_captured {
                    plan_used_counter.fetch_add(1, Ordering::Relaxed);
                    let cm_args: Vec<ComponentValue> = {
                        let mut resources_ctx = marshal::ResourceCtx {
                            resources: &resources_captured,
                            local_to_outer_res: l2o_ref,
                        };
                        plan::lift_params_via_plan(plan, args, &mut resources_ctx).map_err(
                            |e| {
                                wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline: \
                                     lift_params_via_plan: {e:?}"
                                ))
                            },
                        )?
                    };
                    let cm_out = (dispatch_captured)(func_idx_in_interface, &cm_args)
                        .map_err(|e| {
                            wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                                alloc::format!(
                                    "wasmcm HostCallback dispatch \
                                     (func_idx={func_idx_in_interface}) trapped: {e}",
                                ),
                            ))
                        })?;
                    let out = match (&result_shape_captured, cm_out.len()) {
                        (None, 0) => Vec::new(),
                        (Some(_), 1) => {
                            let mut resources_ctx = marshal::ResourceCtx {
                                resources: &resources_captured,
                                local_to_outer_res: l2o_ref,
                            };
                            let cvs = plan::lower_result_via_plan(
                                plan,
                                &cm_out[0],
                                &mut resources_ctx,
                            )
                            .map_err(|e| {
                                wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline: \
                                     lower_result_via_plan: {e:?}"
                                ))
                            })?;
                            if cvs.len() != result_flat_len {
                                return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline (plan): lowered result \
                                     produced {n} flat slots but the interface declares \
                                     {result_flat_len}",
                                    n = cvs.len(),
                                )));
                            }
                            cvs
                        }
                        (None, n) => {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline (plan): interface declared \
                                 no result but dispatcher returned {n} values",
                            )));
                        }
                        (Some(_), n) => {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline (plan): interface declared \
                                 one result but dispatcher returned {n} values",
                            )));
                        }
                    };
                    return Ok(out);
                }
                // Interpreter fallback path — no plan for this shape
                // (or `set_marshal_plan_enabled(false)` was in force at
                // mint time). Bumps the fallback counter so the two
                // counters together account for every `with_local`
                // trampoline invocation.
                plan_fallback_counter.fetch_add(1, Ordering::Relaxed);
                // Lift each param off the flat wire.  Scalars still
                // ride the historical fast path; aggregates recurse
                // through the memory-free walker in `marshal`.
                //
                // Wall 27: the walker's leaf handle ops go through
                // `ResourceCtx::with_registry` which locks and drops
                // the guard in one call — no wasmcm-owned guard is
                // ever held across `engine.call`, so a JSPI-parked
                // outer activation can safely be re-entered by a
                // fresh `dispatch-host-callback` firing this same
                // trampoline body. See the type-level doc on
                // `marshal::ResourceCtx` for the invariant.
                let cm_args: Vec<ComponentValue> = {
                    let mut resources_ctx = marshal::ResourceCtx {
                        resources: &resources_captured,
                        local_to_outer_res: l2o_ref,
                    };
                    let mut out: Vec<ComponentValue> =
                        Vec::with_capacity(param_shapes_captured.len());
                    let mut off = 0usize;
                    for (shape_index, (shape, slot_count)) in param_shapes_captured
                        .iter()
                        .zip(param_flat_lens_captured.iter())
                        .enumerate()
                    {
                        match shape {
                            ValShape::Scalar(k) => {
                                out.push(
                                    scalar_value_to_component(args[off], *k)
                                        .map_err(wasmcm_host_api::Error::Invalid)?,
                                );
                            }
                            ValShape::Aggregate { vt, .. } => {
                                let slice = &args[off..off + *slot_count];
                                let core_vals = marshal::from_host_values(slice).map_err(
                                    |e| {
                                        wasmcm_host_api::Error::Invalid(alloc::format!(
                                            "wasmcm canon-lower trampoline: \
                                             from_host_values: {e}"
                                        ))
                                    },
                                )?;
                                let mut cursor = 0usize;
                                let local_ref: Option<&[Option<TypeDef>]> =
                                    if local_types_captured.is_empty() {
                                        None
                                    } else {
                                        Some(&local_types_captured)
                                    };
                                let v = marshal::lift_flat_component_value_memfree(
                                    &component_captured,
                                    local_ref,
                                    vt,
                                    &core_vals,
                                    &mut cursor,
                                    &mut resources_ctx,
                                )
                                .map_err(|e| {
                                    wasmcm_host_api::Error::Invalid(alloc::format!(
                                        "wasmcm canon-lower trampoline: lift aggregate: {e}"
                                    ))
                                })?;
                                out.push(v);
                            }
                            ValShape::MemoryMode { .. } => {
                                // Wall 27 diagnostic (docs/wall-27-
                                // investigation.md): the routing check
                                // at mint_host_callback_handle_with_
                                // local is supposed to divert to
                                // mint_host_callback_handle_memfull
                                // before this closure is built. If we
                                // reach here, some caller bypassed the
                                // gate — surface WHAT reached us so
                                // the next session can trace the
                                // bypassing caller from the shape.
                                //
                                // Was `unreachable!()`; that lowers to
                                // wasm `unreachable` on wasm32 with
                                // panic messages stripped, so the JS
                                // side saw only "unreachable". A typed
                                // Trap::Other carries the message
                                // string through the transport intact.
                                return Err(wasmcm_host_api::Error::Trap(
                                    wasmcm_host_api::TrapCode::Other(alloc::format!(
                                        "wall27 routing miss (memfree dispatch, func_idx={}): \
                                         MemoryMode param at shape_index={}, shape={:?}; \
                                         all_param_shapes={:?}; result_shape={:?}",
                                        func_idx_in_interface,
                                        shape_index,
                                        shape,
                                        param_shapes_captured,
                                        result_shape_captured,
                                    )),
                                ));
                            }
                        }
                        off += *slot_count;
                    }
                    out
                };
                let cm_out = (dispatch_captured)(func_idx_in_interface, &cm_args).map_err(
                    |e| wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!(
                            "wasmcm HostCallback dispatch (func_idx={func_idx_in_interface}) trapped: {e}",
                        ),
                    )),
                )?;
                // Lower the result back onto the flat wire.
                let out = match (&result_shape_captured, cm_out.len()) {
                    (None, 0) => Vec::new(),
                    (Some(ValShape::Scalar(k)), 1) => {
                        let v = component_value_to_scalar(&cm_out[0], *k)
                            .map_err(wasmcm_host_api::Error::Invalid)?;
                        alloc::vec![v]
                    }
                    (Some(ValShape::Aggregate { vt, .. }), 1) => {
                        // Wall 27: build the ctx unguarded — leaf ops
                        // lock briefly via `with_registry`.
                        let mut resources_ctx = marshal::ResourceCtx {
                            resources: &resources_captured,
                            local_to_outer_res: l2o_ref,
                        };
                        let local_ref: Option<&[Option<TypeDef>]> =
                            if local_types_captured.is_empty() {
                                None
                            } else {
                                Some(&local_types_captured)
                            };
                        let cvs = marshal::lower_flat_component_value_memfree(
                            &component_captured,
                            local_ref,
                            vt,
                            &cm_out[0],
                            &mut resources_ctx,
                        )
                        .map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline: lower aggregate: {e}"
                            ))
                        })?;
                        if cvs.len() != result_flat_len {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline: lowered aggregate produced \
                                 {n} flat slots but the interface declares {result_flat_len}",
                                n = cvs.len(),
                            )));
                        }
                        marshal::to_host_values(cvs)
                    }
                    (None, n) => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm canon-lower trampoline: interface declared no result but \
                             dispatcher returned {n} values",
                        )));
                    }
                    (Some(_), n) => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm canon-lower trampoline: interface declared one result but \
                             dispatcher returned {n} values",
                        )));
                    }
                };
                Ok(out)
            },
        );
        // Wall-27b two-tier dispatch: this trampoline body reaches
        // `engine.call(local_ref, args)` (below) to invoke the
        // resolved local func, which for a canon-lower over a
        // wit-component:shim.indirect-* import walks through to a
        // suspending host-call (e.g. wasi:random/random →
        // wasmos:host/primitives). Mint via the SUSPENDING variant
        // so the host installs a suspender-carrying dispatch entry
        // (WebAssembly.promising on JSPI). Non-JSPI hosts default
        // to the sync mint — the wasm frame doesn't yield anyway.
        let handle = self
            .engine
            .create_host_func_suspending(core_ty, callback)
            .map_err(RuntimeError::Engine)?;
        Ok(handle)
    }

    /// Widened counterpart to
    /// [`Self::mint_host_callback_handle_with_local`] — used when the
    /// signature classifies at least one param / result to
    /// [`ValShape::MemoryMode`] (`string`, `list<T>`, or nested
    /// aggregate), or when the canon-lower spill rules move params /
    /// results onto a retptr into guest memory.  Threads engine +
    /// memory + realloc through the widened [`HostFuncCallbackExt`]
    /// surface so the closure body can dereference `(ptr, len)`
    /// pairs / retptr addresses against guest memory + drive
    /// `cabi_realloc` for outbound lowers.
    ///
    /// M7 wall #1: when `results_spilled` is true, the incoming
    /// `core_ty` already lists a trailing `i32` retptr on `params`
    /// (per `flatten_functype(opts, ft, 'lower')` in
    /// `CanonicalABI.md`). The trampoline body reads that pointer off
    /// the last flat slot and, after the host dispatch returns the
    /// CM-level [`ComponentValue`], calls
    /// [`marshal::store_value_at_dyn`] to write it into guest memory
    /// at that address; the core return list is empty. When
    /// `params_spilled` is true (all params collapse to a single
    /// `[i32]` retptr into a tuple in guest memory), the current
    /// walker refuses cleanly — that case has not tripped in any live
    /// probe yet.
    /// Wall 7 (lift-to-lower adapter): synthesize a bridge trampoline
    /// for a canon-lower whose target is a wac-composed shim's
    /// re-exported handle carrying the LIFT-shape core signature —
    /// the wall-6 shape check flags the divergence and delegates
    /// here.
    ///
    /// # Adapter model
    ///
    /// The `wit-bindgen 0.36+` shim-component pattern satisfies its
    /// `import-func-<name>` import from the outer component's own
    /// `canon lift core_func ty (memory M realloc R string-encoding E)`
    /// — the underlying core func lives in the OUTER's core instance
    /// and reads/writes its memory-mode params + results through the
    /// OUTER's (memory M, realloc R, string-encoding E) canon-opt
    /// bag. The shim re-exports that raw handle unchanged; when a
    /// downstream component canon-lowers the same interface func
    /// (with its own guest-side memory / realloc / encoding opts)
    /// the two directions' flat forms diverge whenever the CM
    /// signature spills through the retptr rule:
    ///
    ///   LIFT  : `flatten_functype(outer_opts, ty, 'lift')`
    ///           — results-spill = single i32 RETURN (retptr into
    ///           OUTER's memory).
    ///   LOWER : `flatten_functype(guest_opts, ty, 'lower')`
    ///           — results-spill = trailing i32 PARAM (retptr into
    ///           GUEST's memory).
    ///
    /// The adapter's wire is the LOWER shape (that's what the caller
    /// hands over to `synthesize_canon_lower_func`'s consumer). At
    /// call time the trampoline body:
    ///   1. Carves the LOWER's trailing retptr (guest side) off the
    ///      wire when results are spilled.
    ///   2. Passes the scalar / non-memory-mode / non-spilled param
    ///      slots through unchanged to the shim's raw handle. (The
    ///      lift-shape wire for the same subset is byte-identical to
    ///      the lower-shape wire — memory-mode / spilled-param
    ///      shapes reach across different memories and are refused
    ///      up front; see the coverage table below.)
    ///   3. Invokes the shim's raw handle via `engine.call`. The
    ///      return values are the LIFT-shape flat form: either the
    ///      direct scalar / aggregate flat values (when results
    ///      don't spill on the lift side) or a single i32 retptr
    ///      into OUTER's memory (when they do).
    ///   4. Materialises the CM result:
    ///      - non-spilled: consumes the lift-shape flat return
    ///        directly.
    ///      - spilled: `load_value_at_dyn(engine, outer_opts.memory,
    ///        retptr_outer, outer_opts.string_encoding)` walks the
    ///        canonical-ABI layout in OUTER's memory into a
    ///        [`ComponentValue`].
    ///   5. Stores the CM result on the LOWER side:
    ///      - non-spilled: lowers to the lower-shape flat return.
    ///      - spilled: `store_value_at_dyn(engine, guest_opts.memory,
    ///        retptr_guest, guest_opts.realloc,
    ///        guest_opts.string_encoding)` writes the canonical-ABI
    ///        layout into GUEST's memory at the caller-supplied
    ///        retptr; the flat return is empty.
    ///
    /// # Coverage
    ///
    /// This landing implements the shape space required by the
    /// cognition inflect-adopt fixture's `wasi:cli/environment.get-
    /// environment: func() -> list<tuple<string, string>>` re-export
    /// and its wac-composed neighbours:
    ///
    /// | Params                              | Results                                | Handled? |
    /// | ----------------------------------- | -------------------------------------- | -------- |
    /// | none / scalar-only, not spilled     | memory-mode, results-spilled           | YES (fast path — LIFT wire byte-identical to LOWER wire; retptr bridge on the result side) |
    /// | memory-mode leaves, not spilled     | any (spilled or not)                   | YES (slow path — per-param `lift_flat_component_value_memfull(guest_opts)` + `lower_flat_component_value_memfull(outer_opts)`) |
    /// | any, not spilled                    | scalar / memfree-aggregate not spilled | YES (fast path — pure pass-through; wall-6 check would have already passed for this branch, but the trampoline is a byte-identical identity function) |
    /// | params-spilled                      | any                                    | REFUSED  |
    ///
    /// The refused params-spilled shape needs a per-param walker
    /// driven off a retptr into a tuple in memory (rather than off
    /// the flat wire) — the same primitives, but no live probe
    /// currently presses on it. Refuses cleanly at synth time with
    /// a shape-naming diagnostic rather than materialising an
    /// untested bridge body.
    ///
    /// # Errors
    ///
    /// Returns [`RuntimeError::Unsupported`] naming the specific
    /// shape that isn't covered so the caller can layer the wall-6
    /// diagnostic on top with actionable telemetry.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn synthesize_lift_to_lower_adapter(
        &mut self,
        component: &Arc<Component>,
        // The CM func type declared by the interface — the "true"
        // shape both LIFT and LOWER flatten from. Read to snapshot
        // per-param `ValType`s that drive the memfull lift/lower
        // walker in the memory-mode-params path (each param's
        // ValType lets `lift_flat_component_value_memfull` /
        // `lower_flat_component_value_memfull` walk the canonical
        // aggregate tree the same way `resolve_interface_func_slot`
        // + `component_func_ty_to_core` did at synth time).
        func_ty: &wasmcm_ir::FuncType,
        // Interface-local type overrides (from
        // [`resolve_interface_func_slot`]) so `ValType::Ref(TypeIdx)`
        // payloads resolve against the interface body's own type
        // space rather than the enclosing component's.
        local_types: &[Option<TypeDef>],
        // Wall 12: per-local-slot outer [`TypeIdx`] preimage (from
        // [`resolve_interface_func_slot`]). Threaded into the
        // trampoline's [`marshal::ResourceCtx::local_to_outer_res`]
        // so `own` / `borrow` arms of the walker resolve
        // interface-local resource Refs to the outer's
        // `type_idx_to_id` mapping — in particular the abstract
        // `type (sub resource)` local slots (which land at `None`)
        // whose concrete outer counterpart lives at an
        // `Alias::InstanceExport { sort: Type, instance: <iface>, name }`
        // slot in the enclosing component's `types_by_idx`.
        local_to_outer_res: &[Option<TypeIdx>],
        // Guest-side canon opts (the current canon-lower's own
        // `(memory M) (realloc R) string-encoding=E`). Used to WRITE
        // the marshalled result into guest memory at the caller-
        // supplied retptr (and, in a future extension, to READ
        // memory-mode params off the guest side).
        guest_opts: HostCallbackMemory,
        // The shim's raw handle. Its core signature is the LIFT
        // flat form (per the wall-6 check that landed us here);
        // invoked via `engine.call` from inside the trampoline body.
        shim_handle: FuncHandle,
        // The LOWER shape we've already computed for the wall-6
        // check — reused so the trampoline's wire signature comes
        // straight off it (with `param_shapes` / `result_shape` /
        // spill flags telling the body how to carve args + emit
        // results).
        expected_sig: &LowerCoreSignature,
        // Outer canon-lift opts, threaded through the shim's
        // [`ImportedFuncBinding.local`] (see the Wall 11 landing).
        // Required whenever the adapter needs to touch OUTER memory
        // — either the LIFT-side results-spill retptr (READ from
        // OUTER memory at the shim's returned pointer) or the
        // memory-mode-params path (WRITE into OUTER memory via
        // realloc to place the marshalled arg where the shim's raw
        // handle expects it). `None` means the outer's fixture
        // didn't materialise resolvable canon opts (M4 Wall-5
        // shape) — in every case where the adapter is actually
        // needed (spilled result OR memory-mode params), this
        // refuses cleanly at synth time.
        outer_opts: Option<ResolvedCanonOpts>,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        // Coverage check: bail out early on shapes the walker
        // doesn't yet materialise. Each refusal names the specific
        // shape so the wall-6 layered diagnostic passes actionable
        // telemetry through.
        if expected_sig.params_spilled {
            return Err(RuntimeError::Unsupported(
                "params flat sequence exceeds MAX_FLAT_PARAMS — the LOWER-side \
                 retptr points into GUEST memory but the LIFT-side retptr the \
                 shim's raw handle expects points into OUTER memory; \
                 marshalling the params-tuple across the two memories needs a \
                 full load-then-store walker driven off the CM types — same \
                 primitives as the results path this walker implements, but \
                 not yet wired (no live probe currently presses on the \
                 spilled-params shape at a wac-composed shim boundary)"
                    .into(),
            ));
        }
        // Whether any memory-mode leaf shows up in the params. The
        // memfull lift/lower walker handles scalar params too (falls
        // through to `flat_lift` / `scalar_lower`); this flag drives
        // the extra OUTER-side realloc requirement + selects the fast-
        // path pass-through when it's false (byte-identical LIFT and
        // LOWER flat wire, no per-param marshalling needed).
        let any_memmode_param = expected_sig
            .param_shapes
            .iter()
            .any(|s| matches!(s, ValShape::MemoryMode { .. }));
        // OUTER opts are required whenever we need to touch OUTER
        // memory — the LIFT results-spill path (read from OUTER memory
        // at the shim's returned retptr) OR the memory-mode-params
        // path (write into OUTER memory via `realloc` to place each
        // memory-mode arg where the shim's raw handle expects it).
        let need_outer_read = expected_sig.results_spilled;
        let need_outer_write = any_memmode_param;
        let outer_ctx: Option<OuterCtx> = if need_outer_read || need_outer_write {
            let Some(outer_opts) = outer_opts else {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "the LIFT side requires OUTER memory (results_spilled={rs}, \
                     any_memmode_param={mp}), but the shim's \
                     `ImportedFuncBinding.local` did not carry resolvable \
                     canon opts (M4 Wall-5 shape / concurrent Wall 11 \
                     opts-threading didn't populate the arm) — the adapter \
                     needs OUTER's memory + string-encoding (+ realloc when \
                     memory-mode params are present) to marshal across",
                    rs = need_outer_read,
                    mp = need_outer_write,
                )));
            };
            let Some(mem) = outer_opts.memory else {
                return Err(RuntimeError::Unsupported(
                    "OUTER canon-lift opts declare no `(memory M)` opt but the \
                     adapter needs to touch OUTER memory (result retptr and/or \
                     memory-mode params) — cannot marshal the canonical-ABI \
                     layout without a memory handle"
                        .into(),
                ));
            };
            let realloc_for_params = if need_outer_write {
                let Some(r) = outer_opts.realloc else {
                    return Err(RuntimeError::Unsupported(
                        "OUTER canon-lift opts declare no `(realloc R)` opt but \
                         the adapter needs to allocate space in OUTER memory \
                         for memory-mode params (each string / list needs a \
                         realloc-provided base pointer) — refusing cleanly \
                         until wit-bindgen or the shim's outer supplies the \
                         realloc opt (typically the outer's core module \
                         exports `cabi_realloc` for interfaces with \
                         memory-mode params, so a missing opt indicates a \
                         bind-time gap rather than a real shape restriction)"
                            .into(),
                    ));
                };
                r
            } else {
                // Zero handle sentinel — never dereferenced when
                // `need_outer_write` is false. Matches the M7 wall #5
                // memory-only sentinel pattern used elsewhere in the
                // crate.
                wasmcm_host_api::FuncHandle::new(0, 0)
            };
            Some(OuterCtx {
                memory: mem,
                realloc: realloc_for_params,
                string_encoding: outer_opts.string_encoding,
                has_realloc: need_outer_write,
            })
        } else {
            None
        };
        // Snapshot everything the trampoline needs at 'static
        // lifetime. The wire signature is the pre-computed LOWER
        // shape (`expected_sig.core_ty`) — the adapter's core func
        // is what the consumer's canon-lower will bind to via
        // `ExternBinding::CoreFunc`.
        let core_ty = expected_sig.core_ty.clone();
        let param_shapes = expected_sig.param_shapes.clone();
        let result_shape = expected_sig.result_shape.clone();
        let params_spilled = expected_sig.params_spilled;
        let results_spilled = expected_sig.results_spilled;
        // Precompute per-param flat-slot counts so the trampoline
        // body can carve wire args without re-walking the shape list.
        let param_flat_lens: Vec<usize> = param_shapes
            .iter()
            .map(|s| match s {
                ValShape::Scalar(_) => 1,
                ValShape::Aggregate { flat, .. } | ValShape::MemoryMode { flat, .. } => {
                    flat.len()
                }
            })
            .collect();
        let sum_param_flat: usize = param_flat_lens.iter().sum();
        let expected_arg_count: usize = sum_param_flat + usize::from(results_spilled);
        let result_flat_len: usize = if results_spilled {
            0
        } else {
            match &result_shape {
                None => 0,
                Some(ValShape::Scalar(_)) => 1,
                Some(ValShape::Aggregate { flat, .. })
                | Some(ValShape::MemoryMode { flat, .. }) => flat.len(),
            }
        };
        // Determine the LIFT-shape wire the shim's raw handle
        // expects. LIFT returns either the flat sequence directly
        // (non-spilled) or a single i32 retptr (spilled). Params on
        // the LIFT side are the same flat sequence as LOWER (both
        // sides flatten from the same CM type); the per-slot INTERP-
        // ETATION differs only for memory-mode leaves (LIFT expects
        // `(ptr, len)` into OUTER memory; LOWER hands over `(ptr,
        // len)` into GUEST memory) — the memory-mode-params path
        // below marshals across those interpretations.
        let shim_expects_retptr_return = results_spilled;
        // Zip param_shapes with their `ValType`s so the memfull
        // walker can drive both directions off the CM type. The
        // outer's canon-lift declared the func with these ValTypes
        // — we snapshot them once at synth time; the trampoline body
        // reaches for them by index.
        let param_vts: Vec<ValType> =
            func_ty.params.iter().map(|(_, vt)| vt.clone()).collect();
        // §16.9.3 (M16 wasi:nn wac-plug crossing fix, output-return
        // direction — scalar-borrow FAST-path translation): for each
        // param whose ValType resolves to `DefValType::Borrow(T)`,
        // record the arg-slot offset. The FAST scalar-only path
        // below passes each param's flat slots through byte-
        // identically to the shim's raw core func, which is the
        // wit-bindgen 0.44+ LIFT-shape signature. For a
        // `borrow<T>` param the shim's `TBorrow::lift(arg0 as usize)`
        // dereferences the wire DIRECTLY as `*mut _TensorRep<T>`;
        // the caller (importer) emitted a HANDLE, so we translate
        // it here to REP via the shared registry lookup before
        // handing off. Without this translation the shim reads a
        // default-initialised struct at a low wasm-memory address
        // (65537 for `<slot=1, gen=1>`).
        //
        // `own<T>` params are NOT recorded here — the M16.9.1
        // handle-on-wire dialect keeps `T::from_handle(HANDLE)` on
        // the receiving guest working, so the pass-through wire is
        // correct for OWN.
        let param_borrow_arg_slots: Vec<usize> = {
            let mut slots: Vec<usize> = Vec::new();
            let mut off = 0usize;
            let local_types_opt: Option<&[Option<TypeDef>]> = if local_types.is_empty() {
                None
            } else {
                Some(local_types)
            };
            for (idx, vt) in param_vts.iter().enumerate() {
                let flat_len = match &param_shapes.get(idx) {
                    Some(ValShape::Scalar(_)) => 1,
                    Some(ValShape::Aggregate { flat, .. })
                    | Some(ValShape::MemoryMode { flat, .. }) => flat.len(),
                    None => 0,
                };
                if flat_len == 1 {
                    if let ValType::Ref(ref_ty) = vt {
                        // Two-tier resolver so interface-local
                        // type-space refs (the wac-plug shape) chase
                        // through the `local_types` override before
                        // falling back to the outer component's
                        // types_by_idx / alias chains.
                        if let Ok(td) = marshal::resolve_local_or_outer_public(
                            component,
                            local_types_opt,
                            *ref_ty,
                        ) {
                            if let TypeDef::Defined(def) = td.as_ref() {
                                if matches!(def, DefValType::Borrow(_)) {
                                    slots.push(off);
                                }
                            }
                        }
                    }
                }
                off += flat_len;
            }
            slots
        };
        let param_borrow_arg_slots_captured = param_borrow_arg_slots;
        // Capture everything the trampoline needs at call time.
        let resources_captured = resources.clone();
        let component_captured: Arc<Component> = Arc::clone(component);
        let param_shapes_captured = param_shapes;
        let result_shape_captured = result_shape;
        let param_flat_lens_captured = param_flat_lens;
        let param_vts_captured = param_vts;
        let local_types_captured: Vec<Option<TypeDef>> = local_types.to_vec();
        let local_to_outer_res_captured: Vec<Option<TypeIdx>> = local_to_outer_res.to_vec();
        let guest_mem_captured = guest_opts;
        let outer_ctx_captured = outer_ctx;
        let shim_handle_captured = shim_handle;
        // Result type ValType (for the `store_value_at_dyn` /
        // `load_value_at_dyn` walk) — needed only when spilled.
        let result_vt_captured: Option<ValType> = match &result_shape_captured {
            Some(ValShape::Aggregate { vt, .. }) | Some(ValShape::MemoryMode { vt, .. }) => {
                Some(vt.clone())
            }
            _ => None,
        };
        let callback: wasmcm_host_api::HostFuncCallbackExt = alloc::sync::Arc::new(
            move |engine_dyn: &dyn wasmcm_host_api::HostEngine,
                  args: &[Value]|
                  -> Result<Vec<Value>, wasmcm_host_api::Error> {
                if args.len() != expected_arg_count {
                    return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm lift-to-lower adapter: expected \
                         {expected_arg_count} flat args, got {n}",
                        n = args.len(),
                    )));
                }
                let (param_args, result_retptr_guest) = if results_spilled {
                    let last = args.len() - 1;
                    let ptr = match args[last] {
                        Value::I32(p) => {
                            #[allow(clippy::cast_sign_loss)]
                            (p as u32)
                        }
                        other => {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm lift-to-lower adapter: result retptr arg \
                                 #{last} must be I32, got {other:?}",
                            )));
                        }
                    };
                    (&args[..last], Some(ptr))
                } else {
                    (args, None)
                };
                let _ = params_spilled;
                let local_ref: Option<&[Option<TypeDef>]> = if local_types_captured.is_empty() {
                    None
                } else {
                    Some(&local_types_captured)
                };
                // Build the LIFT-side flat args. Two paths:
                //   1. FAST: no memory-mode params → LIFT wire is
                //      byte-identical to LOWER wire; pass-through.
                //   2. SLOW: at least one memory-mode param → per-
                //      param `lift_flat_component_value_memfull` from
                //      GUEST memory into a CM value, then
                //      `lower_flat_component_value_memfull` back into
                //      OUTER memory (allocating new space via OUTER's
                //      realloc). Scalars fall through the memfull
                //      walker's scalar/flat_lift arms unchanged, so we
                //      can drive every param through the slow path
                //      once we're already paying for at least one
                //      memory-mode marshal.
                let lift_args: Vec<Value> = if !any_memmode_param {
                    // §16.9.3: scalar-only FAST path — pass-through
                    // is byte-identical except for `borrow<T>` args,
                    // whose wire must be translated from HANDLE
                    // (caller-emitted, wit-bindgen 0.44+ importer
                    // dialect) to REP (shim's `TBorrow::lift(REP)`
                    // dialect). See `param_borrow_arg_slots_captured`.
                    let mut out: Vec<Value> = param_args.to_vec();
                    if !param_borrow_arg_slots_captured.is_empty() {
                        // Wall 27: build the ctx unguarded — the
                        // cross-registry lookup takes the mutex
                        // briefly per translated arg.
                        let l2o_ref: Option<&[Option<TypeIdx>]> =
                            if local_to_outer_res_captured.is_empty() {
                                None
                            } else {
                                Some(&local_to_outer_res_captured)
                            };
                        let resources_ctx = marshal::ResourceCtx {
                            resources: &resources_captured,
                            local_to_outer_res: l2o_ref,
                        };
                        for &slot in &param_borrow_arg_slots_captured {
                            if let Some(Value::I32(raw)) = out.get(slot).copied() {
                                #[allow(clippy::cast_sign_loss)]
                                let handle = wasmcm_canonical::ResourceHandle::new(raw as u32);
                                if let Some(rep) = resources_ctx
                                    .rep_of_handle_across_registry_pub(handle)
                                {
                                    #[allow(
                                        clippy::cast_possible_truncation,
                                        clippy::cast_possible_wrap
                                    )]
                                    let rep_i32 = rep as u32 as i32;
                                    out[slot] = Value::I32(rep_i32);
                                }
                                // On miss the wire round-trips as
                                // HANDLE — the receiver's raw core
                                // func will trap with a distinctive
                                // resource-slot diagnostic, which is
                                // strictly better than the pre-fix
                                // silent default-struct read.
                            }
                        }
                    }
                    out
                } else {
                    let outer_ctx = outer_ctx_captured.ok_or_else(|| {
                        wasmcm_host_api::Error::Invalid(
                            "wasmcm lift-to-lower adapter: any_memmode_param=true \
                             but OUTER context was not captured — internal \
                             invariant violation (synth-time should have refused)"
                                .into(),
                        )
                    })?;
                    // Wall 27: build the ctx unguarded — leaf ops
                    // lock briefly via `with_registry`.
                    let l2o_ref: Option<&[Option<TypeIdx>]> =
                        if local_to_outer_res_captured.is_empty() {
                            None
                        } else {
                            Some(&local_to_outer_res_captured)
                        };
                    let mut resources_ctx = marshal::ResourceCtx {
                        resources: &resources_captured,
                        local_to_outer_res: l2o_ref,
                    };
                    let mut cm_params: Vec<ComponentValue> =
                        Vec::with_capacity(param_shapes_captured.len());
                    let mut off = 0usize;
                    for (idx, (shape, slot_count)) in param_shapes_captured
                        .iter()
                        .zip(param_flat_lens_captured.iter())
                        .enumerate()
                    {
                        let slice = &param_args[off..off + *slot_count];
                        let core_vals = marshal::from_host_values(slice).map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm lift-to-lower adapter: from_host_values \
                                 for param#{idx} ({shape:?}): {e}"
                            ))
                        })?;
                        let vt = &param_vts_captured[idx];
                        let mut cursor = 0usize;
                        let cv = marshal::lift_flat_component_value_memfull(
                            engine_dyn,
                            guest_mem_captured.memory,
                            guest_mem_captured.string_encoding,
                            &component_captured,
                            local_ref,
                            vt,
                            &core_vals,
                            &mut cursor,
                            &mut resources_ctx,
                        )
                        .map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm lift-to-lower adapter: lift param#{idx} \
                                 ({shape:?}) from GUEST memory: {e}"
                            ))
                        })?;
                        cm_params.push(cv);
                        off += *slot_count;
                    }
                    // Lower each CM param into OUTER memory, producing
                    // the LIFT-shape flat wire.
                    let mut out: Vec<CoreValue> = Vec::with_capacity(sum_param_flat);
                    for (idx, cv) in cm_params.iter().enumerate() {
                        let vt = &param_vts_captured[idx];
                        let mut slot = marshal::lower_flat_component_value_memfull(
                            engine_dyn,
                            outer_ctx.memory,
                            outer_ctx.realloc,
                            outer_ctx.string_encoding,
                            &component_captured,
                            local_ref,
                            vt,
                            cv,
                            &mut resources_ctx,
                        )
                        .map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm lift-to-lower adapter: lower param#{idx} \
                                 into OUTER memory: {e}"
                            ))
                        })?;
                        out.append(&mut slot);
                    }
                    marshal::to_host_values(out)
                };
                let lift_out = engine_dyn.call(shim_handle_captured, &lift_args).map_err(
                    |e| {
                        wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm lift-to-lower adapter: shim's raw handle \
                             (`engine.call`) trapped: {e:?}"
                        ))
                    },
                )?;
                // Non-spilled result path: pass the LIFT flat return
                // through as the LOWER flat return unchanged. The
                // outer wall-6 check already agreed on the byte-
                // identical shape for this branch — the trampoline is
                // an identity function for scalar / memfree-aggregate
                // returns.
                if !shim_expects_retptr_return {
                    if lift_out.len() != result_flat_len {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm lift-to-lower adapter (non-spilled): shim \
                             returned {n} flat values, LOWER wire declares \
                             {result_flat_len}",
                            n = lift_out.len(),
                        )));
                    }
                    return Ok(lift_out);
                }
                // Spilled result path: shim returned `[i32]`
                // (retptr_outer into OUTER memory). Read the CM value
                // from OUTER memory, then store it into GUEST memory
                // at the caller-supplied retptr_guest.
                if lift_out.len() != 1 {
                    return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm lift-to-lower adapter (results-spill): shim's \
                         raw handle returned {n} values, expected 1 (retptr)",
                        n = lift_out.len(),
                    )));
                }
                let retptr_outer = match lift_out[0] {
                    Value::I32(p) => {
                        #[allow(clippy::cast_sign_loss)]
                        (p as u32)
                    }
                    other => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm lift-to-lower adapter (results-spill): shim \
                             returned a non-I32 retptr: {other:?}",
                        )));
                    }
                };
                let retptr_guest = result_retptr_guest.ok_or_else(|| {
                    wasmcm_host_api::Error::Invalid(
                        "wasmcm lift-to-lower adapter: results_spilled=true \
                         but no LOWER-side retptr was carved off the wire — \
                         internal invariant violation"
                            .into(),
                    )
                })?;
                let outer_ctx = outer_ctx_captured.ok_or_else(|| {
                    wasmcm_host_api::Error::Invalid(
                        "wasmcm lift-to-lower adapter: results_spilled=true \
                         but OUTER context was not captured — internal \
                         invariant violation (synth-time should have refused)"
                            .into(),
                    )
                })?;
                let result_vt = result_vt_captured.clone().ok_or_else(|| {
                    wasmcm_host_api::Error::Invalid(
                        "wasmcm lift-to-lower adapter: results_spilled=true \
                         but result_shape did not carry a ValType — \
                         internal invariant violation"
                            .into(),
                    )
                })?;
                // Wall 27: build the ctx unguarded — leaf ops lock
                // briefly via `with_registry`.
                let l2o_ref: Option<&[Option<TypeIdx>]> =
                    if local_to_outer_res_captured.is_empty() {
                        None
                    } else {
                        Some(&local_to_outer_res_captured)
                    };
                let mut resources_ctx = marshal::ResourceCtx {
                    resources: &resources_captured,
                    local_to_outer_res: l2o_ref,
                };
                let lifted = marshal::load_value_at_dyn(
                    engine_dyn,
                    &component_captured,
                    local_ref,
                    &result_vt,
                    outer_ctx.memory,
                    retptr_outer,
                    outer_ctx.string_encoding,
                    &mut resources_ctx,
                )
                .map_err(|e| {
                    wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm lift-to-lower adapter: load_value_at_dyn from \
                         OUTER memory at retptr_outer={retptr_outer:#x}: {e}"
                    ))
                })?;
                marshal::store_value_at_dyn(
                    engine_dyn,
                    &component_captured,
                    local_ref,
                    &result_vt,
                    &lifted,
                    guest_mem_captured.memory,
                    retptr_guest,
                    guest_mem_captured.realloc,
                    guest_mem_captured.string_encoding,
                    &mut resources_ctx,
                )
                .map_err(|e| {
                    wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm lift-to-lower adapter: store_value_at_dyn into \
                         GUEST memory at retptr_guest={retptr_guest:#x}: {e}"
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        // Wall-27b: the lift-to-lower adapter's body invokes
        // `engine.call(local_ref, args)` to run the OUTER lift ref
        // (which can suspend when the outer host-call is Suspending-
        // flagged, e.g. wac-composed wasi:random going through a
        // polyfill component). Route via the SUSPENDING ext variant.
        let handle = self
            .engine
            .create_host_func_ext_suspending(core_ty, callback)
            .map_err(RuntimeError::Engine)?;
        Ok(handle)
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn mint_host_callback_handle_memfull(
        &mut self,
        component: &Arc<Component>,
        // R3-Lower B1.3 (ADR-009 Phase 2): the CM-level `FuncType` is
        // threaded through so [`plan::MarshalPlan::try_build`] can
        // compile a per-signature plan at mint time. `param_types` +
        // `result_shape` already carry enough for the memfull walker,
        // but the plan builder needs the whole `FuncType` (param names
        // aren't consulted, but the plan API takes the full struct so
        // the same builder serves the export / with_local / memfull
        // mint sites uniformly).
        func_ty: &wasmcm_ir::FuncType,
        core_ty: wasmcm_host_api::FuncType,
        param_shapes: Vec<ValShape>,
        // M15.7d: raw CM-level `ValType` for each param. Parallel to
        // `param_shapes`. Required by the params-spill path so
        // `load_value_at_dyn` can walk each param off the guest-memory
        // spill tuple at its computed offset — the ValShape enum
        // erases the ValType for the `Scalar` arm, so we can't
        // reconstruct it from `param_shapes` alone.
        param_types: &[ValType],
        result_shape: Option<ValShape>,
        dispatch: HostCallbackDispatch,
        func_idx_in_interface: u32,
        resources: &InstanceResources,
        local_types: &[Option<TypeDef>],
        // Wall 20: see the docstring on
        // [`Self::mint_host_callback_handle_with_local`]'s
        // `local_to_outer_res` param for the fix's motivation. The
        // memfull trampoline is where the wall #20 diagnostic
        // surfaces (its `store result at retptr` frame invokes
        // [`marshal::store_value_at_dyn`] on the memory-mode result,
        // whose `DefValType::Own(TypeIdx(k))` arm routes through
        // [`marshal::resolve_resource_id_local`]).
        local_to_outer_res: &[Option<TypeIdx>],
        mem_ctx: HostCallbackMemory,
        params_spilled: bool,
        results_spilled: bool,
    ) -> Result<FuncHandle, RuntimeError> {
        // M15.7d: precompute the per-param byte offsets inside the
        // params-spill tuple. Canonical-ABI §Flattening: when
        // `len(flat_params) > MAX_FLAT_PARAMS` the caller stores the
        // params as a heterogeneous tuple in linear memory and passes
        // a single `i32` address. The tuple's layout matches the
        // canonical `TupleType(param_types)`: each field is aligned
        // up to its own alignment, then followed by its size.
        //
        // We compute these at synthesis time so the closure can
        // capture a `Vec<u32>` and skip layout math on every call.
        let local_types_opt: Option<&[Option<TypeDef>]> = if local_types.is_empty() {
            None
        } else {
            Some(local_types)
        };
        let param_offsets: Vec<u32> = if params_spilled {
            debug_assert_eq!(
                param_types.len(),
                param_shapes.len(),
                "param_types must be parallel to param_shapes"
            );
            let mut offsets = Vec::with_capacity(param_types.len());
            let mut cursor: u32 = 0;
            for vt in param_types.iter() {
                let field_align =
                    marshal::align_of_vt_local(component, local_types_opt, vt)?;
                let field_size =
                    marshal::size_of_vt_local(component, local_types_opt, vt)?;
                cursor = wasmcm_canonical::align_up(cursor, field_align);
                offsets.push(cursor);
                cursor = cursor.saturating_add(field_size);
            }
            offsets
        } else {
            Vec::new()
        };
        let param_flat_lens: Vec<usize> = param_shapes
            .iter()
            .map(|s| match s {
                ValShape::Scalar(_) => 1,
                ValShape::Aggregate { flat, .. } => flat.len(),
                ValShape::MemoryMode { flat, .. } => flat.len(),
            })
            .collect();
        let sum_param_flat: usize = param_flat_lens.iter().sum();
        // The wire receives either `sum_param_flat` slots for the
        // CM-level params (Flat) OR a single `i32` params-retptr
        // (Spill), plus (when results spill) one trailing `i32`
        // results-retptr. Canonical-ABI §Flattening.
        let expected_arg_count: usize = if params_spilled {
            1
        } else {
            sum_param_flat
        } + usize::from(results_spilled);
        // On the return side, the wire receives the full flat form
        // of the result — unless results spilled, in which case the
        // return list is empty (results have been written into guest
        // memory at the retptr instead).
        let result_flat_len: usize = if results_spilled {
            0
        } else {
            match &result_shape {
                None => 0,
                Some(ValShape::Scalar(_)) => 1,
                Some(ValShape::Aggregate { flat, .. }) => flat.len(),
                Some(ValShape::MemoryMode { flat, .. }) => flat.len(),
            }
        };
        // R3-Lower B1.3 (ADR-009 Phase 2): try to precompile a marshal
        // plan for this memfull trampoline's func signature. Mirrors
        // the with_local mint's B1.2 wiring (see the R3-Lower comment
        // at the top of the closure body for the per-side dispatch
        // strategy).
        //
        // The memfull path is entered when the trampoline's signature
        // has at least one of: a memory-mode leaf (`string` /
        // `list<T>` / `stream` / `future`), a params flat sequence
        // that exceeds `MAX_FLAT_PARAMS`, or a results flat sequence
        // that exceeds `MAX_FLAT_RESULTS`. `MarshalPlan::try_build`
        // refuses memory-mode leaves at the val-op level, so any
        // memfull trampoline whose plan build returned `Some` was
        // entered SOLELY on spill grounds — every leaf is memfree, but
        // the flat width forced the canonical retptr protocol. That is
        // the exact case the per-side plan dispatch below handles: it
        // uses `lift_params_via_plan` when params fit flat (drives the
        // full args slice) and `lower_result_via_plan` when the result
        // fits flat (drives the CM result value onto the flat wire).
        // Whichever side spilled retains the interpreter path
        // (`load_value_at_dyn` for the params-spill retptr,
        // `store_value_at_dyn` for the results-spill retptr) because
        // the plan helpers only speak the flat wire.
        //
        // Honors `self.plan_enabled` so bench harnesses can isolate
        // the plan's contribution via
        // [`Self::set_marshal_plan_enabled`]. Plan-build errors
        // (broken IR) fold to `None` so the interpreter path stays
        // authoritative — mirroring the with_local mint's policy.
        // R4 + G7 combined (2026-08-13): memfull mint gets
        // `try_build_memfull_with_local` — accepts every R3 memfree
        // leaf PLUS list<u8> / string / list<T>-scalar (R4) AND
        // resolves interface-local Refs / bakes local own/borrow
        // ResourceIds (G7 Phase 1 + Phase 2). Plans that end up
        // requiring memory dispatch through `lift_params_via_plan_memfull`
        // / `lower_result_via_plan_memfull` (which take the trampoline's
        // engine + memory + realloc via `plan::MemfullCtx`); memfree
        // plans keep using the existing `lift_params_via_plan` /
        // `lower_result_via_plan` fast path.
        let local_types_for_plan: Option<&[Option<TypeDef>]> = if local_types.is_empty() {
            None
        } else {
            Some(local_types)
        };
        let local_to_outer_res_for_plan: Option<&[Option<TypeIdx>]> =
            if local_to_outer_res.is_empty() {
                None
            } else {
                Some(local_to_outer_res)
            };
        let marshal_plan: Option<Arc<plan::MarshalPlan>> = if self.plan_enabled {
            plan::MarshalPlan::try_build_memfull_with_local(
                component,
                func_ty,
                mem_ctx.string_encoding,
                local_types_for_plan,
                local_to_outer_res_for_plan,
                Some(resources),
            )
            .unwrap_or(None)
            .map(Arc::new)
        } else {
            None
        };
        // R3-Lower B1.3: reuse the SAME runtime-scoped counters that
        // the with_local mint wires (B1.2). Single accounting across
        // both trampoline flavors: `used` bumps when at least one of
        // the two plan helpers actually ran for this invocation;
        // `fallback` bumps otherwise. See the field docstrings on
        // `Runtime::trampoline_plan_used_count` for the contract.
        let plan_used_counter: Arc<AtomicUsize> = Arc::clone(&self.trampoline_plan_used_count);
        let plan_fallback_counter: Arc<AtomicUsize> =
            Arc::clone(&self.trampoline_plan_fallback_count);
        // Capture what the trampoline needs at call time.
        let dispatch_captured = dispatch;
        let resources_captured = resources.clone();
        let component_captured: Arc<Component> = Arc::clone(component);
        let param_shapes_captured = param_shapes;
        let result_shape_captured = result_shape;
        let param_flat_lens_captured = param_flat_lens;
        let marshal_plan_captured = marshal_plan;
        let local_types_captured: Vec<Option<TypeDef>> = local_types.to_vec();
        // M15.7d: capture the raw CM ValTypes + per-param offsets
        // used by the params-spill call path to drive
        // `load_value_at_dyn` at `params_retptr + offsets[i]`.
        // Non-spill calls never index these; keeping them harmless
        // empty vectors avoids branching the capture set on
        // `params_spilled`.
        let param_types_captured: Vec<ValType> = param_types.to_vec();
        let param_offsets_captured: Vec<u32> = param_offsets;
        // Wall 20: capture the local -> outer TypeIdx preimage
        // mapping alongside `local_types_captured`. The `store result
        // at retptr` path (below) hands this to the ResourceCtx so
        // `store_value_at_dyn`'s `DefValType::Own(TypeIdx(k))` arm
        // resolves an interface-local abstract resource slot (whose
        // local body is None) to the outer `ResourceId` recorded by
        // [`build_resource_id_index`] against the enclosing
        // component's `types_by_idx`.
        let local_to_outer_res_captured: Vec<Option<TypeIdx>> = local_to_outer_res.to_vec();
        // Memory-mode context — the engine handle stays as an
        // `Arc<dyn HostEngine>` alongside the memory + realloc
        // handles.  The callback body reaches for it via the widened
        // ext surface's `&dyn HostEngine` argument (which is expected
        // to be the same engine — the caller wired it up); we retain
        // the `Arc` capture so aggregates that need `call_realloc`
        // can pass a `&dyn HostEngine` down without unsafe.
        let mem_ctx_captured = mem_ctx;
        let callback: wasmcm_host_api::HostFuncCallbackExt = alloc::sync::Arc::new(
            move |engine_dyn: &dyn wasmcm_host_api::HostEngine,
                  args: &[Value]|
                  -> Result<Vec<Value>, wasmcm_host_api::Error> {
                if args.len() != expected_arg_count {
                    return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm canon-lower trampoline (memfull): expected \
                         {expected_arg_count} flat args, got {n}",
                        n = args.len(),
                    )));
                }
                let l2o_ref: Option<&[Option<TypeIdx>]> =
                    if local_to_outer_res_captured.is_empty() {
                        None
                    } else {
                        Some(&local_to_outer_res_captured)
                    };
                let memory = mem_ctx_captured.memory;
                let realloc = mem_ctx_captured.realloc;
                let encoding = mem_ctx_captured.string_encoding;
                let local_ref: Option<&[Option<TypeDef>]> = if local_types_captured.is_empty() {
                    None
                } else {
                    Some(&local_types_captured)
                };
                // M15.7d: split off the params-spill retptr (if the
                // params flat sequence exceeded `MAX_FLAT_PARAMS` and
                // collapsed to a single `i32`) and the results-spill
                // retptr (if the results flat sequence exceeded
                // `MAX_FLAT_RESULTS` and the callee expects to write
                // its return through a caller-provided pointer). The
                // wire layout after canonical-ABI flattening is:
                //   - Neither spilled: [flat_params...]
                //   - Only params:     [params_retptr]
                //   - Only results:    [flat_params..., results_retptr]
                //   - Both spilled:    [params_retptr, results_retptr]
                let (params_retptr, param_args, result_retptr): (
                    Option<u32>,
                    &[Value],
                    Option<u32>,
                ) = if params_spilled {
                    let params_ptr = match args[0] {
                        Value::I32(p) => {
                            #[allow(clippy::cast_sign_loss)]
                            (p as u32)
                        }
                        other => {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline (memfull): params retptr \
                                 arg #0 must be I32, got {other:?}",
                            )));
                        }
                    };
                    let res_ptr = if results_spilled {
                        match args[1] {
                            Value::I32(p) => {
                                #[allow(clippy::cast_sign_loss)]
                                Some(p as u32)
                            }
                            other => {
                                return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline (memfull): result \
                                     retptr arg #1 must be I32, got {other:?}",
                                )));
                            }
                        }
                    } else {
                        None
                    };
                    (Some(params_ptr), &[] as &[Value], res_ptr)
                } else if results_spilled {
                    let last = args.len() - 1;
                    let ptr = match args[last] {
                        Value::I32(p) => {
                            #[allow(clippy::cast_sign_loss)]
                            (p as u32)
                        }
                        other => {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline (memfull): result retptr \
                                 arg #{last} must be I32, got {other:?}",
                            )));
                        }
                    };
                    (None, &args[..last], Some(ptr))
                } else {
                    (None, args, None)
                };
                // R3-Lower B1.3 (ADR-009 Phase 2) per-call plan-usage
                // tracker.  Set to true whenever either of the two
                // per-side plan helpers runs (`lift_params_via_plan`
                // on the params side, `lower_result_via_plan` on the
                // results side).  A single call bumps `used` when
                // this ends true and `fallback` otherwise — see the
                // matching field docstrings on
                // `Runtime::trampoline_plan_used_count`.
                let mut plan_hit_any = false;
                let cm_args: Vec<ComponentValue> = if let Some(retptr) = params_retptr {
                    // M15.7d params-spill path: the CM-level params
                    // live packed as a heterogeneous tuple in guest
                    // memory at `retptr`; walk each per its raw
                    // ValType and precomputed byte offset.
                    //
                    // R3-Lower B1.3: plan helpers only speak the
                    // flat wire, so the params-spill retptr protocol
                    // stays on the interpreter path (plan is skipped
                    // for the params side even when
                    // `marshal_plan_captured` is `Some`).  The
                    // results side may still take the plan fast path
                    // below if it did not spill.
                    let mut resources_ctx = marshal::ResourceCtx {
                        resources: &resources_captured,
                        local_to_outer_res: l2o_ref,
                    };
                    let mut out: Vec<ComponentValue> =
                        Vec::with_capacity(param_types_captured.len());
                    for (i, vt) in param_types_captured.iter().enumerate() {
                        let field_off = retptr
                            .checked_add(param_offsets_captured[i])
                            .ok_or_else(|| {
                                wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline (memfull): params \
                                     retptr={retptr:#x} + field offset={} overflows u32",
                                    param_offsets_captured[i],
                                ))
                            })?;
                        let v = marshal::load_value_at_dyn(
                            engine_dyn,
                            &component_captured,
                            local_ref,
                            vt,
                            memory,
                            field_off,
                            encoding,
                            &mut resources_ctx,
                        )
                        .map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline (memfull, params-spill): \
                                 load_value_at_dyn param #{i} at \
                                 offset={field_off:#x}: {e}"
                            ))
                        })?;
                        out.push(v);
                    }
                    out
                } else if let Some(plan) = &marshal_plan_captured {
                    // R3-Lower B1.3 fast path (params side). R4
                    // (2026-08-13) extends this to memfull-leaf plans
                    // by routing through
                    // `lift_params_via_plan_memfull` when the plan
                    // requires memory access (`list<u8>` / `string` /
                    // `list<T>` scalar leaves); memfree plans stay on
                    // the existing `lift_params_via_plan` fast path.
                    //
                    // Wall 27 (ADR-015) discipline: neither variant
                    // acquires the resource-registry lock outside a
                    // single leaf op, and the R4 memfull leaves fire
                    // `engine.memory_read` / `engine.call` for
                    // `cabi_realloc` — neither takes a wasmcm-owned
                    // guard, so nothing survives across the JS host
                    // dispatch that fires below.
                    plan_hit_any = true;
                    let mut resources_ctx = marshal::ResourceCtx {
                        resources: &resources_captured,
                        local_to_outer_res: l2o_ref,
                    };
                    let lift_res = if plan.requires_memory() {
                        let mcx = plan::MemfullCtx {
                            engine: engine_dyn,
                            memory,
                            realloc,
                            encoding,
                        };
                        plan::lift_params_via_plan_memfull(
                            plan,
                            param_args,
                            &mut resources_ctx,
                            mcx,
                        )
                    } else {
                        plan::lift_params_via_plan(plan, param_args, &mut resources_ctx)
                    };
                    lift_res.map_err(|e| {
                        wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm canon-lower trampoline (memfull): \
                             lift_params_via_plan: {e:?}"
                        ))
                    })?
                } else {
                    // Wall 27: build the ctx unguarded — leaf ops
                    // lock briefly via `with_registry`.
                    let mut resources_ctx = marshal::ResourceCtx {
                        resources: &resources_captured,
                        local_to_outer_res: l2o_ref,
                    };
                    let mut out: Vec<ComponentValue> =
                        Vec::with_capacity(param_shapes_captured.len());
                    let mut off = 0usize;
                    for (shape, slot_count) in
                        param_shapes_captured.iter().zip(param_flat_lens_captured.iter())
                    {
                        match shape {
                            ValShape::Scalar(k) => {
                                out.push(
                                    scalar_value_to_component(param_args[off], *k)
                                        .map_err(wasmcm_host_api::Error::Invalid)?,
                                );
                            }
                            ValShape::Aggregate { vt, .. } => {
                                let slice = &param_args[off..off + *slot_count];
                                let core_vals = marshal::from_host_values(slice).map_err(
                                    |e| {
                                        wasmcm_host_api::Error::Invalid(alloc::format!(
                                            "wasmcm canon-lower trampoline: \
                                             from_host_values: {e}"
                                        ))
                                    },
                                )?;
                                let mut cursor = 0usize;
                                let v = marshal::lift_flat_component_value_memfree(
                                    &component_captured,
                                    local_ref,
                                    vt,
                                    &core_vals,
                                    &mut cursor,
                                    &mut resources_ctx,
                                )
                                .map_err(|e| {
                                    wasmcm_host_api::Error::Invalid(alloc::format!(
                                        "wasmcm canon-lower trampoline: lift aggregate \
                                         (memfree): {e}"
                                    ))
                                })?;
                                out.push(v);
                            }
                            ValShape::MemoryMode { vt, .. } => {
                                let slice = &param_args[off..off + *slot_count];
                                let core_vals = marshal::from_host_values(slice).map_err(
                                    |e| {
                                        wasmcm_host_api::Error::Invalid(alloc::format!(
                                            "wasmcm canon-lower trampoline: \
                                             from_host_values (memfull): {e}"
                                        ))
                                    },
                                )?;
                                let mut cursor = 0usize;
                                let v = marshal::lift_flat_component_value_memfull(
                                    engine_dyn,
                                    memory,
                                    encoding,
                                    &component_captured,
                                    local_ref,
                                    vt,
                                    &core_vals,
                                    &mut cursor,
                                    &mut resources_ctx,
                                )
                                .map_err(|e| {
                                    wasmcm_host_api::Error::Invalid(alloc::format!(
                                        "wasmcm canon-lower trampoline: lift aggregate \
                                         (memfull): {e}"
                                    ))
                                })?;
                                out.push(v);
                            }
                        }
                        off += *slot_count;
                    }
                    out
                };
                let cm_out = (dispatch_captured)(func_idx_in_interface, &cm_args).map_err(
                    |e| wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!(
                            "wasmcm HostCallback dispatch (memfull, func_idx={func_idx_in_interface}) \
                             trapped: {e}",
                        ),
                    )),
                )?;
                // Results-spill path (retptr protocol): write the CM
                // result into guest memory at the retptr we carved
                // off `args` above, then return an empty flat vector
                // — the core sig declares `results = []`.
                if let Some(retptr) = result_retptr {
                    let (vt, produced) = match (&result_shape_captured, cm_out.len()) {
                        (Some(shape), 1) => {
                            let vt = match shape {
                                ValShape::Scalar(_) => {
                                    // Scalars never spill (flat len = 1
                                    // ≤ MAX_FLAT_RESULTS), so
                                    // `results_spilled = true` cannot
                                    // co-occur here.
                                    return Err(wasmcm_host_api::Error::Invalid(
                                        "wasmcm canon-lower trampoline (memfull): \
                                         results_spilled=true but result_shape is Scalar — \
                                         internal invariant violation".into(),
                                    ));
                                }
                                ValShape::Aggregate { vt, .. }
                                | ValShape::MemoryMode { vt, .. } => vt.clone(),
                            };
                            (vt, &cm_out[0])
                        }
                        (None, _) => {
                            return Err(wasmcm_host_api::Error::Invalid(
                                "wasmcm canon-lower trampoline (memfull): \
                                 results_spilled=true but result_shape is None — \
                                 internal invariant violation".into(),
                            ));
                        }
                        (Some(_), n) => {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline (memfull): interface declared \
                                 one result but dispatcher returned {n} values",
                            )));
                        }
                    };
                    // Wall 27: build the ctx unguarded — leaf ops
                    // lock briefly via `with_registry`.
                    let mut resources_ctx = marshal::ResourceCtx {
                        resources: &resources_captured,
                        local_to_outer_res: l2o_ref,
                    };
                    marshal::store_value_at_dyn(
                        engine_dyn,
                        &component_captured,
                        local_ref,
                        &vt,
                        produced,
                        memory,
                        retptr,
                        realloc,
                        encoding,
                        &mut resources_ctx,
                    )
                    .map_err(|e| {
                        wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm canon-lower trampoline (memfull): store result at \
                             retptr={retptr:#x}: {e}"
                        ))
                    })?;
                    // R3-Lower B1.3: results side used
                    // `store_value_at_dyn` (interpreter). Bump the
                    // single per-call counter based on whether
                    // params-side already took the plan fast path.
                    if plan_hit_any {
                        plan_used_counter.fetch_add(1, Ordering::Relaxed);
                    } else {
                        plan_fallback_counter.fetch_add(1, Ordering::Relaxed);
                    }
                    return Ok(Vec::new());
                }
                let out = match (&result_shape_captured, cm_out.len()) {
                    (None, 0) => Vec::new(),
                    (Some(ValShape::Scalar(k)), 1) => {
                        // R3-Lower B1.3: a bare scalar result skips
                        // both the interpreter walker AND the plan
                        // helper — scalars have a trivial single-slot
                        // conversion. Keep plan_hit_any unchanged.
                        let v = component_value_to_scalar(&cm_out[0], *k)
                            .map_err(wasmcm_host_api::Error::Invalid)?;
                        alloc::vec![v]
                    }
                    (Some(ValShape::Aggregate { vt, .. }), 1) => {
                        if let Some(plan) = &marshal_plan_captured {
                            // R3-Lower B1.3 / R4 (2026-08-13) fast
                            // path (results side). Memfree plans
                            // drive the CM result value onto the flat
                            // wire through `lower_result_via_plan`;
                            // R4 memfull plans (list<u8>/string/
                            // list<T> scalar leaves) go through
                            // `lower_result_via_plan_memfull` which
                            // additionally invokes `cabi_realloc` +
                            // `memory_write` for the memfull leaves.
                            //
                            // Wall 27 discipline: identical to the
                            // params-side fast path — no wasmcm-owned
                            // guard survives across a leaf op.
                            plan_hit_any = true;
                            let mut resources_ctx = marshal::ResourceCtx {
                                resources: &resources_captured,
                                local_to_outer_res: l2o_ref,
                            };
                            let lower_res = if plan.requires_memory() {
                                let mcx = plan::MemfullCtx {
                                    engine: engine_dyn,
                                    memory,
                                    realloc,
                                    encoding,
                                };
                                plan::lower_result_via_plan_memfull(
                                    plan,
                                    &cm_out[0],
                                    &mut resources_ctx,
                                    mcx,
                                )
                            } else {
                                plan::lower_result_via_plan(
                                    plan,
                                    &cm_out[0],
                                    &mut resources_ctx,
                                )
                            };
                            let cvs = lower_res.map_err(|e| {
                                wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline (memfull): \
                                     lower_result_via_plan: {e:?}"
                                ))
                            })?;
                            if cvs.len() != result_flat_len {
                                return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline (memfull, plan): \
                                     lowered result produced {n} flat slots but the \
                                     interface declares {result_flat_len}",
                                    n = cvs.len(),
                                )));
                            }
                            cvs
                        } else {
                            // Wall 27: build the ctx unguarded — leaf
                            // ops lock briefly via `with_registry`.
                            let mut resources_ctx = marshal::ResourceCtx {
                                resources: &resources_captured,
                                local_to_outer_res: l2o_ref,
                            };
                            let cvs = marshal::lower_flat_component_value_memfree(
                                &component_captured,
                                local_ref,
                                vt,
                                &cm_out[0],
                                &mut resources_ctx,
                            )
                            .map_err(|e| {
                                wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline: lower aggregate \
                                     (memfree): {e}"
                                ))
                            })?;
                            if cvs.len() != result_flat_len {
                                return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline: lowered aggregate produced \
                                     {n} flat slots but the interface declares {result_flat_len}",
                                    n = cvs.len(),
                                )));
                            }
                            marshal::to_host_values(cvs)
                        }
                    }
                    (Some(ValShape::MemoryMode { vt, .. }), 1) => {
                        // Wall 27: build the ctx unguarded — leaf ops
                        // lock briefly via `with_registry`.
                        let mut resources_ctx = marshal::ResourceCtx {
                            resources: &resources_captured,
                            local_to_outer_res: l2o_ref,
                        };
                        // R4 (2026-08-13): if the plan built for this
                        // signature accepted a memfull result leaf,
                        // drive the CM result value onto the flat
                        // wire via `lower_result_via_plan_memfull`
                        // (list<u8>/string/list<T>-scalar allocate +
                        // memory_write in one plan-op) instead of
                        // walking the interpreter's recursive
                        // `lower_flat_component_value_memfull` walker.
                        if let Some(plan) = marshal_plan_captured
                            .as_ref()
                            .filter(|p| p.requires_memory())
                        {
                            plan_hit_any = true;
                            let mcx = plan::MemfullCtx {
                                engine: engine_dyn,
                                memory,
                                realloc,
                                encoding,
                            };
                            let cvs = plan::lower_result_via_plan_memfull(
                                plan,
                                &cm_out[0],
                                &mut resources_ctx,
                                mcx,
                            )
                            .map_err(|e| {
                                wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline: \
                                     lower_result_via_plan_memfull: {e:?}"
                                ))
                            })?;
                            if cvs.len() != result_flat_len {
                                return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline (memfull, plan): \
                                     lowered result produced {n} flat slots but the \
                                     interface declares {result_flat_len}",
                                    n = cvs.len(),
                                )));
                            }
                            // Produce the plan's flat wire as this
                            // arm's value; the outer match's
                            // `plan_hit_any` bookkeeping (below)
                            // handles the counter bump.
                            cvs
                        } else {
                            let cvs = marshal::lower_flat_component_value_memfull(
                                engine_dyn,
                                memory,
                                realloc,
                                encoding,
                                &component_captured,
                                local_ref,
                                vt,
                                &cm_out[0],
                                &mut resources_ctx,
                            )
                            .map_err(|e| {
                                wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline: lower aggregate \
                                     (memfull): {e}"
                                ))
                            })?;
                            if cvs.len() != result_flat_len {
                                return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                    "wasmcm canon-lower trampoline: lowered memfull produced \
                                     {n} flat slots but the interface declares {result_flat_len}",
                                    n = cvs.len(),
                                )));
                            }
                            marshal::to_host_values(cvs)
                        }
                    }
                    (None, n) => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm canon-lower trampoline (memfull): interface declared no \
                             result but dispatcher returned {n} values",
                        )));
                    }
                    (Some(_), n) => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm canon-lower trampoline (memfull): interface declared one \
                             result but dispatcher returned {n} values",
                        )));
                    }
                };
                // R3-Lower B1.3 single per-call counter bump: `used`
                // if either side of the wire took a plan helper,
                // `fallback` otherwise. Together with the with_local
                // mint's bumps this pair accounts for every canon-
                // lower trampoline invocation the runtime services.
                if plan_hit_any {
                    plan_used_counter.fetch_add(1, Ordering::Relaxed);
                } else {
                    plan_fallback_counter.fetch_add(1, Ordering::Relaxed);
                }
                Ok(out)
            },
        );
        // Wall-27b two-tier dispatch: this memfull trampoline reaches
        // downstream host-calls (via `engine.call` on the local ref or
        // through the CM canon-lower resolution chain) for signatures
        // whose flat wire declares a list<T> / string param or result
        // — e.g. wasi:random/random@0.2.3-get-random-bytes's
        // `(u64) -> list<u8>` classified as memfull. Mint via the
        // SUSPENDING ext variant so the host installs a suspender-
        // carrying dispatch entry on JSPI-capable hosts. Non-JSPI
        // hosts default this to the sync ext mint.
        let handle = self
            .engine
            .create_host_func_ext_suspending(core_ty, callback)
            .map_err(RuntimeError::Engine)?;
        Ok(handle)
    }

    /// M12e-beta.3 async-callback counterpart of
    /// [`Self::mint_host_callback_handle_with_local`] — used when
    /// `Canon::Lower { opts, .. }` declares `opts.callback = Some(F)`.
    ///
    /// The synthesised trampoline body:
    /// 1. Lifts flat args into [`ComponentValue`]s (scalar +
    ///    memfree-aggregate shapes — memory-mode + async is deferred
    ///    per the routing check in the caller).
    /// 2. Fires the underlying host dispatch (whatever the CM async
    ///    import is logically doing).
    /// 3. Fires the resolved `opts.callback` [`FuncHandle`] via
    ///    `engine.call` with the CM-spec-defined
    ///    `[event: i32, waitable: i32, payload: i32]` arg tuple.
    ///    Beta.3 uses `(SUBTASK, 0, 0)` — no real subtask table is
    ///    threaded yet; the tuple keeps the trampoline spec-shape-
    ///    compatible so a subtask-table landing can drop in without a
    ///    callback-signature break.
    /// 4. Lowers the dispatch's return value onto the flat wire — per
    ///    the spec's "async import returns a subtask handle or void"
    ///    contract, we currently reflect whatever the classic memfree
    ///    path would produce (the same code shape); a real subtask-
    ///    handle return is deferred alongside the beta.4 subtask-table
    ///    landing.
    ///
    /// The trampoline runs synchronously today: it invokes the
    /// callback FuncHandle right after the host dispatch returns,
    /// inside the guest's original `engine.call` on the imported
    /// function. This gives the "auto-fires the callback without host
    /// cooperation" contract the milestone commits to, even before a
    /// full fiber scheduler wire lands (see
    /// `docs/m12e-scheduler-design.md` §Beta.3 for the wire the
    /// scheduler-fiber variant will follow — same widening, same
    /// trait method, additional capture of the attached scheduler).
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn mint_host_callback_handle_async(
        &mut self,
        core_ty: wasmcm_host_api::FuncType,
        param_shapes: Vec<ValShape>,
        result_shape: Option<ValShape>,
        dispatch: HostCallbackDispatch,
        func_idx_in_interface: u32,
        resources: &InstanceResources,
        component: &Arc<Component>,
        local_types: &[Option<TypeDef>],
        // Wall 20: parallels
        // [`Self::mint_host_callback_handle_with_local`]'s
        // `local_to_outer_res` param — see that docstring for the
        // fix's motivation. Threaded into the async trampoline's
        // ResourceCtx so `own` / `borrow` arms of the walker resolve
        // interface-local resource Refs through the outer preimage.
        local_to_outer_res: &[Option<TypeIdx>],
        callback_handle: FuncHandle,
    ) -> Result<FuncHandle, RuntimeError> {
        // ADR-015 INV-3 (Gap E): the trampoline body below fires
        // `engine_dyn.call(callback_handle, ...)` from inside the outer
        // trampoline (see the `engine_dyn.call` call at
        // `lib.rs` further down in this function).  That sync re-entry
        // is CM-legal only when the backing engine exposes a
        // per-invocation caller-mediated surface — the
        // `EngineCapabilities.caller_mediated_call` bit added for
        // ADR-015 D-3. Backends that report `false` (mock, WAMR
        // pre-Blocker-2, `HostEngineWasm` pre-caller-mediated-wire)
        // MUST refuse the async binding at synthesis time rather than
        // survive to call time and trap opaquely.
        if !self.engine.engine_capabilities().caller_mediated_call {
            return Err(RuntimeError::CallerMediatedCallRequired {
                operation: "mint_host_callback_handle_async",
            });
        }
        let param_flat_lens: Vec<usize> = param_shapes
            .iter()
            .map(|s| match s {
                ValShape::Scalar(_) => 1,
                ValShape::Aggregate { flat, .. } => flat.len(),
                ValShape::MemoryMode { flat, .. } => flat.len(),
            })
            .collect();
        let expected_arg_count: usize = param_flat_lens.iter().sum();
        let result_flat_len: usize = match &result_shape {
            None => 0,
            Some(ValShape::Scalar(_)) => 1,
            Some(ValShape::Aggregate { flat, .. }) => flat.len(),
            Some(ValShape::MemoryMode { flat, .. }) => flat.len(),
        };
        // Capture what the trampoline needs at call time.
        let dispatch_captured = dispatch;
        let resources_captured = resources.clone();
        let component_captured: Arc<Component> = Arc::clone(component);
        let param_shapes_captured = param_shapes;
        let result_shape_captured = result_shape;
        let param_flat_lens_captured = param_flat_lens;
        let local_types_captured: Vec<Option<TypeDef>> = local_types.to_vec();
        // Wall 20: parallel to the memfull path — capture the
        // local -> outer TypeIdx preimage so the async trampoline's
        // ResourceCtx can resolve interface-local resource Refs.
        let local_to_outer_res_captured: Vec<Option<TypeIdx>> = local_to_outer_res.to_vec();
        // CM async-callback three-i32 spec:
        //   [event: i32, waitable: i32, payload: i32] -> [i32]
        // Beta.3 uses the SUBTASK event ordinal with placeholder
        // waitable + payload words. `SUBTASK = 1` per the CM spec's
        // `event-code` enum; beta.4 will thread real subtask ids +
        // return-payload pointers once the subtask table lands.
        const EVENT_SUBTASK: i32 = 1;
        let callback: wasmcm_host_api::HostFuncCallbackAsync = alloc::sync::Arc::new(
            move |engine_dyn: &dyn wasmcm_host_api::HostEngine,
                  args: &[Value]|
                  -> Result<Vec<Value>, wasmcm_host_api::Error> {
                if args.len() != expected_arg_count {
                    return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm canon-lower trampoline (async): expected \
                         {expected_arg_count} flat args, got {n}",
                        n = args.len(),
                    )));
                }
                let local_ref: Option<&[Option<TypeDef>]> = if local_types_captured.is_empty() {
                    None
                } else {
                    Some(&local_types_captured)
                };
                let l2o_ref: Option<&[Option<TypeIdx>]> =
                    if local_to_outer_res_captured.is_empty() {
                        None
                    } else {
                        Some(&local_to_outer_res_captured)
                    };
                // Lift each param off the flat wire — mirror of the
                // memfree scalar/aggregate path in
                // [`Self::mint_host_callback_handle_with_local`].
                let cm_args: Vec<ComponentValue> = {
                    // Wall 27: build the ctx unguarded — leaf ops
                    // lock briefly via `with_registry`.
                    let mut resources_ctx = marshal::ResourceCtx {
                        resources: &resources_captured,
                        local_to_outer_res: l2o_ref,
                    };
                    let mut out: Vec<ComponentValue> =
                        Vec::with_capacity(param_shapes_captured.len());
                    let mut off = 0usize;
                    for (shape_index, (shape, slot_count)) in param_shapes_captured
                        .iter()
                        .zip(param_flat_lens_captured.iter())
                        .enumerate()
                    {
                        match shape {
                            ValShape::Scalar(k) => {
                                out.push(
                                    scalar_value_to_component(args[off], *k)
                                        .map_err(wasmcm_host_api::Error::Invalid)?,
                                );
                            }
                            ValShape::Aggregate { vt, .. } => {
                                let slice = &args[off..off + *slot_count];
                                let core_vals = marshal::from_host_values(slice).map_err(
                                    |e| {
                                        wasmcm_host_api::Error::Invalid(alloc::format!(
                                            "wasmcm canon-lower trampoline (async): \
                                             from_host_values: {e}"
                                        ))
                                    },
                                )?;
                                let mut cursor = 0usize;
                                let v = marshal::lift_flat_component_value_memfree(
                                    &component_captured,
                                    local_ref,
                                    vt,
                                    &core_vals,
                                    &mut cursor,
                                    &mut resources_ctx,
                                )
                                .map_err(|e| {
                                    wasmcm_host_api::Error::Invalid(alloc::format!(
                                        "wasmcm canon-lower trampoline (async): lift aggregate: {e}"
                                    ))
                                })?;
                                out.push(v);
                            }
                            ValShape::MemoryMode { .. } => {
                                // Wall 27 diagnostic (docs/wall-27-
                                // investigation.md). Was
                                // `unreachable!()`; the wasm target
                                // strips panic messages so the JS
                                // side saw only "unreachable". A
                                // typed Trap::Other carries the shape
                                // info through the transport intact.
                                return Err(wasmcm_host_api::Error::Trap(
                                    wasmcm_host_api::TrapCode::Other(alloc::format!(
                                        "wall27 routing miss (async dispatch, func_idx={}): \
                                         MemoryMode param at shape_index={}, shape={:?}; \
                                         all_param_shapes={:?}; result_shape={:?}",
                                        func_idx_in_interface,
                                        shape_index,
                                        shape,
                                        param_shapes_captured,
                                        result_shape_captured,
                                    )),
                                ));
                            }
                        }
                        off += *slot_count;
                    }
                    out
                };
                // Fire the underlying host dispatch — this is the
                // classic canon-lower call the sync path also performs.
                let cm_out = (dispatch_captured)(func_idx_in_interface, &cm_args).map_err(
                    |e| wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!(
                            "wasmcm HostCallback dispatch (async, func_idx={func_idx_in_interface}) \
                             trapped: {e}",
                        ),
                    )),
                )?;
                // Lower the dispatch's return value back onto the flat
                // wire — mirror of the memfree path.
                let out = match (&result_shape_captured, cm_out.len()) {
                    (None, 0) => Vec::new(),
                    (Some(ValShape::Scalar(k)), 1) => {
                        let v = component_value_to_scalar(&cm_out[0], *k)
                            .map_err(wasmcm_host_api::Error::Invalid)?;
                        alloc::vec![v]
                    }
                    (Some(ValShape::Aggregate { vt, .. }), 1) => {
                        // Wall 27: build the ctx unguarded — leaf ops
                        // lock briefly via `with_registry`.
                        let mut resources_ctx = marshal::ResourceCtx {
                            resources: &resources_captured,
                            local_to_outer_res: l2o_ref,
                        };
                        let cvs = marshal::lower_flat_component_value_memfree(
                            &component_captured,
                            local_ref,
                            vt,
                            &cm_out[0],
                            &mut resources_ctx,
                        )
                        .map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline (async): lower aggregate: {e}"
                            ))
                        })?;
                        if cvs.len() != result_flat_len {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline (async): lowered aggregate \
                                 produced {n} flat slots but the interface declares \
                                 {result_flat_len}",
                                n = cvs.len(),
                            )));
                        }
                        marshal::to_host_values(cvs)
                    }
                    (None, n) => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm canon-lower trampoline (async): interface declared no \
                             result but dispatcher returned {n} values",
                        )));
                    }
                    (Some(_), n) => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm canon-lower trampoline (async): interface declared one \
                             result but dispatcher returned {n} values",
                        )));
                    }
                };
                // M12e-beta.3 fully-automatic callback firing:
                // invoke the resolved `opts.callback` FuncHandle via
                // the engine. Any error surfaces as a trap so the
                // guest observes the failure. The callback's own
                // return value is ignored per the CM spec (the guest
                // consumes it via context/task-state, not via the
                // async-import's return value).
                let cb_args = alloc::vec![
                    Value::I32(EVENT_SUBTASK),
                    Value::I32(0), // waitable — no subtask table yet
                    Value::I32(0), // payload — spec's context-word
                ];
                let _cb_out = engine_dyn.call(callback_handle, &cb_args).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!(
                            "wasmcm canon-lower trampoline (async): opts.callback \
                             invocation failed: {e}"
                        ),
                    ))
                })?;
                Ok(out)
            },
        );
        let handle = self
            .engine
            .create_host_func_async(core_ty, callback)
            .map_err(RuntimeError::Engine)?;
        Ok(handle)
    }

    /// Synthesise a `HostFuncCallback`-backed trampoline for
    /// `canon resource.new T`.
    ///
    /// Guest-visible signature is `[rep: rep_core_ty] -> [handle: i32]`;
    /// the callback locks the shared registry, mints a fresh owning
    /// handle stamped with this instance's [`InstanceOwner`], and
    /// returns the packed handle as an `i32`.
    ///
    /// wit-bindgen 0.36+ carryover — before this arm existed, hitting
    /// a `canon resource.new` in a core-func slot surfaced as an
    /// `Unsupported` synthesis error even at instantiate time, blocking
    /// the P3 adapter-component parse-and-instantiate probe.
    ///
    /// # Wire convention
    ///
    /// wit-bindgen 0.36-emitted guest code stores the returned wire
    /// verbatim and dereferences it directly as a `*mut T` (the `rep`
    /// value it just passed in — typically a `Box::into_raw` pointer)
    /// — the generated bodies never call `[resource-rep]` and never
    /// import it. Confirmed empirically by tracing the wasi-p2-fs
    /// shim's `descriptor.get-type` / `.get-flags` bodies (they
    /// `i32.load` at `wire + 0` for the `Kind` discriminant, `+12`
    /// for the flags byte — layout of the Rust `DescriptorImpl`).
    ///
    /// So this trampoline must return the *rep itself* as the wire
    /// under `[resource-new]` — otherwise the shim treats a
    /// packed-slot-generation handle as if it were a pointer and
    /// reads garbage from low memory (address 0..0x100000 is all
    /// zeros pre-data-segment, so a small handle like `1` silently
    /// resolves to `Kind::Preopen { index: 0 }` on every method
    /// call, which explains why `open-at` returns a wire that later
    /// resolves to the preopen — the M6 no-registry counter fixture
    /// happens to pass because its own reps are the same small ints
    /// as the packed handles).
    ///
    /// The registry entry is still minted so `resource_live_count`
    /// and the M6/M7 defined-resource paths continue to book-keep.
    /// The handle numeric value is intentionally discarded here —
    /// the wire is the rep, and `adopt_wire_handle` / `wire_of_by_id`
    /// on the LIFT/LOWER side of the wac boundary already pass raw
    /// values through for imported-resource conduits.
    ///
    /// §16.9.1 (M16 wasi:nn wac-plug crossing fix): the a55c9e4
    /// rep-on-wire convention above is the wit-bindgen 0.36
    /// dialect. wit-bindgen 0.44+ generates a symmetric
    /// `T::_resource_new(rep)` / `T::_resource_rep(handle)` pair
    /// where the guest STORES the trampoline's return value as an
    /// opaque handle-index and re-hands it to
    /// `[resource-rep]` on later methods to reach the rep. If the
    /// component imports `[resource-rep]T` (detected via
    /// [`InstanceResources::is_handle_on_wire_dialect`], populated at
    /// instance build from `component.canon`), return the
    /// handle-index instead so the guest's stored value round-trips
    /// through `resource.rep` correctly. Without this switch, a
    /// wac-plug crossing where the smoke consumer passes a tensor
    /// back to the satisfier's `compute` traps at
    /// `[resource-rep]tensor(handle=rep)` — rep unpacks as
    /// `(slot=rep&0xFFFF, gen=rep>>16)` and the satisfier's tensor
    /// table (2 entries) has no such slot.
    fn synthesize_resource_new_trampoline(
        &mut self,
        component: &Component,
        target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let rep_ty = resource_rep_core_ty(component, target)?;
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![rep_ty],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        // Session-14: resolve `target` to a `ResourceId` at synth
        // time via THIS instance's own map. Capturing the id (not the
        // TypeIdx) means the closure never consults `type_idx_to_id`
        // at all — and a nested shim's trampoline lands in the
        // outer's shared table without ever going through a
        // registry-scoped TypeIdx map.
        let id = resources.resource_id(target)?;
        // §16.9.1: capture the dialect flag at synth time; the
        // component's canon list is immutable-after-parse, so this
        // decision is stable for the lifetime of the trampoline.
        let handle_on_wire = resources.is_handle_on_wire_dialect(id);
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let rep_u64 = read_rep_arg(args, rep_ty).map_err(wasmcm_host_api::Error::Invalid)?;
                // §15.9 trace op 18: resource.new entry (task=target,
                // slot=0, value=rep_u64 as guest sees it).
                trace_record(18, target.0, 0, rep_u64);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                let handle = reg.new_own(id, rep_u64).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(alloc::format!(
                        "canon resource.new trampoline: {e}"
                    )))
                })?;
                // §15.9 trace op 19: resource.new result (task=target,
                // slot=minted_handle, value=rep_u64 stored).
                trace_record(19, target.0, handle.as_u32(), rep_u64);
                if handle_on_wire {
                    // §16.9.1: dialect 2 (wit-bindgen 0.44+). Return the
                    // handle-index; the guest stores it and re-hands
                    // it to `[resource-rep]` on later methods.
                    #[allow(clippy::cast_possible_wrap)]
                    Ok(alloc::vec![Value::I32(handle.as_u32() as i32)])
                } else {
                    // §15.9 a55c9e4: dialect 1 (wit-bindgen 0.36). The
                    // guest treats the wire as the rep pointer and
                    // never calls `[resource-rep]`.
                    #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
                    Ok(alloc::vec![Value::I32(rep_u64 as u32 as i32)])
                }
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// Synthesise a `HostFuncCallback`-backed trampoline for
    /// `canon resource.drop T`.
    ///
    /// Guest-visible signature is `[handle: i32] -> []`. The callback
    /// locks the shared registry and consumes the entry via
    /// [`CanonResourceRegistry::drop_own`] — which performs the
    /// ownership + stale-generation + outstanding-borrow checks. If
    /// the resource type declared a `(dtor F)` at parse time, the drop
    /// synthesised here still succeeds *without* firing the dtor: dtor
    /// invocation from inside a `HostFuncCallback` closure would
    /// require re-entering [`HostEngine::call`] mid-callback, which is
    /// not universally supported across engine adapters. The dtor
    /// still fires on the host-driven [`RuntimeInstance::drop_resource`]
    /// path. This gap is documented on the field docstring of
    /// [`RuntimeInstance::resource_dtors`] and by
    /// `CanonResourceRegistry::drop_own`.
    fn synthesize_resource_drop_trampoline(
        &mut self,
        _component: &Component,
        target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        // Session-14: resolve `target` at synth time via THIS
        // instance's own map. Capturing the id shields the closure
        // from cross-instance TypeIdx collisions in a parent-shared
        // registry composition. See the synth-time resolution note
        // on `synthesize_resource_new_trampoline`.
        let id = resources.resource_id(target)?;
        // §16.9.1: capture THIS instance's owner (not the shared
        // registry's) so the drop's ownership check names the
        // satisfier when a satisfier's guest drops a self-minted
        // resource under wac-plug composition. See
        // [`InstanceResources::owner`].
        let caller = resources.owner;
        let registry = resources.registry.clone();
        // nm3 (F2 landing): Arc-clone of the per-instance observer
        // map. The trampoline consults it AFTER the drop finishes
        // (see the fire block below the match) so late registrations
        // — a JS driver wiring observers up after
        // `instantiateWithImports` returned — are visible to every
        // subsequent drop, even though the trampoline itself was
        // synthesised at instantiate time.
        let observers = resources.imported_drop_observers.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let handle = read_handle_arg(args).map_err(wasmcm_host_api::Error::Invalid)?;
                // §15.9 trace op 22: resource.drop entry.
                trace_record(22, target.0, handle.as_u32(), 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                // nm3: track whether this drop was "effective" — a
                // successful reclaim or the Wall-15 SlotOutOfBounds
                // spec-defined no-op. Both cases mean the guest is
                // done with this handle from the caller-visible
                // perspective, so the imported-resource-drop observer
                // fires for both. StaleHandle / OutstandingBorrows /
                // WrongOwner do NOT fire the observer — those arms
                // reject the drop and the handle stays live.
                let effective_drop;
                match reg.drop_own_by(id, handle, caller) {
                    Ok(_) => {
                        effective_drop = true;
                    }
                    // Wall 15: `SlotOutOfBounds` on canon.resource.drop
                    // is the wac-composed shim stack's borrow-cleanup
                    // arm — a wit-bindgen-emitted `Drop` on a Rust
                    // `Descriptor` / `TerminalOutput` etc. runs
                    // `[resource-drop]X(handle)` at scope-close time.
                    // Under the M6 shortcut the wire between the
                    // caller-side canon-lower and the shim's
                    // canon-lift carries the underlying `rep`, not the
                    // table's handle-index — the shim's Rust struct
                    // stores that rep as `.handle` and hands it to the
                    // drop trampoline. The shared resource table has
                    // no entry at that slot ordinal (it was never
                    // minted through `canon.resource.new`), so a
                    // strict drop traps with `SlotOutOfBounds` and
                    // aborts the pipeline mid-cleanup — even though
                    // the spec's `canon.resource.drop` on a borrowed
                    // handle is defined as a no-op that just removes
                    // the borrow marker.
                    //
                    // Treat `SlotOutOfBounds` as that spec-defined
                    // no-op. `StaleHandle` (generation mismatch) still
                    // traps — that arm names a genuine double-drop /
                    // forged-handle bug the diagnostic must surface.
                    // `OutstandingBorrows` and `WrongOwner` likewise
                    // still trap — those arms are the M7 cross-instance
                    // enforcement that this shortcut does not weaken.
                    Err(RuntimeError::Resource(
                        wasmcm_resources::ResourceError::SlotOutOfBounds { .. },
                    )) => {
                        // Wall-15 spec-defined no-op — still an
                        // effective drop from the guest's perspective.
                        effective_drop = true;
                    }
                    Err(e) => {
                        let live = reg.live_count(id);
                        let raw = handle.as_u32();
                        return Err(wasmcm_host_api::Error::Trap(
                            wasmcm_host_api::TrapCode::Other(alloc::format!(
                                "canon resource.drop trampoline: {e} \
                                 (target=type_idx#{ti}, resource_id={id:?}, \
                                 handle_raw={raw}, live_before={live})",
                                ti = target.0,
                            )),
                        ));
                    }
                }
                // Release the registry lock BEFORE firing the
                // observer. A well-behaved observer that reaches back
                // into the runtime (e.g. queries `live_count` for
                // telemetry, or drops a *different* resource on a
                // notification of THIS one) would otherwise deadlock
                // against the very lock we still hold.
                drop(reg);
                if effective_drop {
                    // Short critical section: clone the Arc, release
                    // the observers lock, then invoke outside. The
                    // observer itself may re-enter the observers map
                    // (registering / unregistering for a different
                    // ResourceId) without deadlocking on this same
                    // lock.
                    let observer = observers.try_lock().and_then(|map| map.get(&id).cloned());
                    if let Some(cb) = observer {
                        cb(handle);
                    }
                }
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// Synthesise a `HostFuncCallback`-backed trampoline for
    /// `canon resource.rep T`.
    ///
    /// Guest-visible signature is `[handle: i32] -> [rep: rep_core_ty]`.
    /// Locks the shared registry, reads the entry's `rep_value`, and
    /// returns it in the appropriate core-Wasm value shape.
    fn synthesize_resource_rep_trampoline(
        &mut self,
        component: &Component,
        target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let rep_ty = resource_rep_core_ty(component, target)?;
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: alloc::vec![rep_ty],
        };
        // Session-14: same rationale as
        // `synthesize_resource_new_trampoline` — resolve at synth
        // time so the closure only touches the shared tables via a
        // known-good id.
        let id = resources.resource_id(target)?;
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let handle = read_handle_arg(args).map_err(wasmcm_host_api::Error::Invalid)?;
                // §15.9 trace op 20: resource.rep entry.
                trace_record(20, target.0, handle.as_u32(), 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                let rep = reg.rep(id, handle).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(alloc::format!(
                        "canon resource.rep trampoline: {e}"
                    )))
                })?;
                // §15.9 trace op 21: resource.rep result — the rep the
                // guest gets back for its handle.
                trace_record(21, target.0, handle.as_u32(), rep);
                Ok(alloc::vec![rep_value_to_core(rep, rep_ty)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// Synthesise a `HostFuncCallback`-backed trampoline for
    /// `canon error-context.new $opts` (M12a).
    ///
    /// Guest-visible signature is `[msg_ptr: i32, msg_len: i32] ->
    /// [handle: i32]`.  The debug-string payload lives in the guest's
    /// linear memory; because the [`HostFuncCallback`] surface does
    /// not expose the engine or memory handle to the closure (see the
    /// notes on [`Self::mint_host_callback_handle`] — the callback is
    /// deliberately narrow to keep the fast path allocation-free), the
    /// trampoline registers the `(msg_ptr, msg_len)` pair on the
    /// error-context table as an *unresolved* slot.  The caller-facing
    /// surface ([`RuntimeInstance::error_context_debug_message`]) can
    /// still round-trip host-inserted strings, and a component that
    /// declares this canon but never invokes it now instantiates.
    ///
    /// Invocation-time payload lift (reading UTF-8 from guest memory
    /// into the slot's `String` payload) is the follow-up sub-milestone
    /// M12a.2 — it requires either widening `HostFuncCallback` to
    /// carry a caller/memory handle or introducing an
    /// invocation-context threadlocal.  Until it lands, the slot's
    /// payload is `None` and [`ErrorContextTable::debug_message`]
    /// returns an empty string — the same shape a spec-conformant
    /// guest that never populated the payload would see.
    fn synthesize_error_context_new_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![
                wasmcm_host_api::ValType::I32,
                wasmcm_host_api::ValType::I32,
            ],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (_msg_ptr, _msg_len) = read_ptr_len_args(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                // Register an empty payload — the M12a.2 follow-up
                // wires the guest-memory read.  Storing `None` is
                // observationally identical to "payload not yet lifted"
                // and lets `debug-message` return the empty string
                // rather than trap.
                let handle = reg.error_contexts.insert(None);
                #[allow(clippy::cast_possible_wrap)]
                Ok(alloc::vec![Value::I32(handle as i32)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// Synthesise a `HostFuncCallback`-backed trampoline for
    /// `canon error-context.debug-message $opts` (M12a).
    ///
    /// Guest-visible signature is `[handle: i32, out_ptr: i32] -> []`.
    /// The callback resolves the handle against the shared
    /// error-context table and — pending the M12a.2 guest-memory write
    /// wiring — asserts the slot exists.  When the slot payload is
    /// present, the outer marshal loop (still to land in M12a.2) will
    /// lower it through `cabi_realloc` into the `out_ptr` list-
    /// descriptor.  Today the callback returns cleanly for a valid
    /// handle and traps on an unknown one, matching the shape a guest
    /// would see once the payload wire lands.
    fn synthesize_error_context_debug_message_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![
                wasmcm_host_api::ValType::I32,
                wasmcm_host_api::ValType::I32,
            ],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (handle, _out_ptr) = read_ptr_len_args(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                let _msg = reg.error_contexts.debug_message(handle).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon error-context.debug-message trampoline: {e}"),
                    ))
                })?;
                // Payload lower into guest memory at `out_ptr` is the
                // M12a.2 follow-up.  Today: no-op after the handle
                // resolves, so a component that only mints and drops
                // error-context handles (without reading the debug
                // string) round-trips cleanly.
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// Synthesise a `HostFuncCallback`-backed trampoline for
    /// `canon error-context.drop` (M12a).
    ///
    /// Guest-visible signature is `[handle: i32] -> []`.  Fully
    /// executable today — no memory access, so the closure only needs
    /// the shared error-context table.
    fn synthesize_error_context_drop_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let handle = read_handle_u32_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.error_contexts.drop_handle(handle).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon error-context.drop trampoline: {e}"),
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    // ---------------------------------------------------------------
    // M12b — Futures tier A trampolines
    //
    // Every future canon that reaches a guest module as a core-func
    // import has a fixed core-Wasm signature dictated by the CM
    // canonabi. Tier A implements the state-machine transitions —
    // handle allocation, single-shot write, pending-traps read, drop
    // reference-counting — but does NOT plumb the payload copy
    // through guest memory. `future.read` / `future.write` from the
    // guest side of the wire trap when the caller passes a non-null
    // memory address: the resolve-then-read invariant path a same-
    // task synchronous guest uses is host-driven through
    // [`RuntimeInstance::future_resolve`] +
    // [`RuntimeInstance::future_take_ready`], both of which the tier
    // A trampolines already satisfy through the shared
    // [`FutureTable`]. See
    // `docs/holdout-1-async-cm-scoping.md` §M12b.
    // ---------------------------------------------------------------

    /// `canon future.new $t` — `[] -> [i64]`.
    ///
    /// Allocates a pending slot and returns the two packed handles
    /// (writable in the high 32 bits, readable in the low 32 bits).
    /// This matches the same u64 wire result wasmtime uses at
    /// [`wasmtime_environ::component`] for the corresponding
    /// intrinsic.
    fn synthesize_future_new_trampoline(
        &mut self,
        target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: Vec::new(),
            results: alloc::vec![wasmcm_host_api::ValType::I64],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                let (read_h, write_h) = reg.futures.allocate(target);
                let packed: u64 =
                    (u64::from(write_h) << 32) | u64::from(read_h);
                #[allow(clippy::cast_possible_wrap)]
                Ok(alloc::vec![Value::I64(packed as i64)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon future.read $t $opts` — `[i32, i32] -> [i32]`.
    ///
    /// Tier A: only exercised by the host-driven resolve-then-read
    /// invariant. A guest-side call always traps — either because
    /// the slot is still Pending (the invariant is violated) or
    /// because the payload-into-memory copy would need engine +
    /// memory access we don't thread into `HostFuncCallback`. Cases:
    ///
    /// - Stale handle → trap.
    /// - Wrong end (writer handle used) → trap.
    /// - Pending payload → trap with `ReadPending` diagnostic.
    /// - Ready payload → trap with a documented "Tier-A: use
    ///   `RuntimeInstance::future_take_ready`" pointer (the value is
    ///   consumed on this call so a subsequent host-side take fails;
    ///   this is fine because the host would never mix the two).
    fn synthesize_future_read_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32, wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (raw_handle, _addr) = read_future_read_write_args(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                match reg.futures.read(raw_handle) {
                    Ok(_value) => Err(wasmcm_host_api::Error::Trap(
                        wasmcm_host_api::TrapCode::Other(
                            "canon future.read trampoline (M12b tier A): the slot was \
                             Ready but the guest-side memory copy is not wired — the \
                             payload has been consumed. Use \
                             `RuntimeInstance::future_take_ready` from the host to \
                             observe values in tier A."
                                .into(),
                        ),
                    )),
                    Err(e) => Err(wasmcm_host_api::Error::Trap(
                        wasmcm_host_api::TrapCode::Other(alloc::format!(
                            "canon future.read trampoline: {e}"
                        )),
                    )),
                }
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon future.write $t $opts` — `[i32, i32] -> [i32]`.
    ///
    /// Tier A: guest-side write cannot lift the payload out of guest
    /// memory (no memory access from `HostFuncCallback`); it traps.
    /// The [`FutureTable::write`] path exercised by
    /// [`RuntimeInstance::future_resolve`] is the tier-A resolve
    /// mechanism. Once M12c wires memory into the trampoline this
    /// arm can start copying.
    fn synthesize_future_write_trampoline(
        &mut self,
        _target: TypeIdx,
        _resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32, wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                Err(wasmcm_host_api::Error::Trap(
                    wasmcm_host_api::TrapCode::Other(
                        "canon future.write trampoline (M12b tier A): guest-side write \
                         requires lifting the payload out of guest memory, which is not \
                         wired at tier A. Use `RuntimeInstance::future_resolve` from \
                         the host to install a Ready payload."
                            .into(),
                    ),
                ))
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon future.cancel-read $t` — `[i32] -> [i32]`.
    ///
    /// Tier A: no scheduler, no blocked read to unblock. Returns
    /// DONE synchronously for any live handle; stale handles trap.
    fn synthesize_future_cancel_read_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = read_future_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.futures.cancel(raw).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon future.cancel-read trampoline: {e}"),
                    ))
                })?;
                Ok(alloc::vec![Value::I32(future_status::DONE)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon future.cancel-write $t` — `[i32] -> [i32]`. Mirror of
    /// [`Self::synthesize_future_cancel_read_trampoline`].
    fn synthesize_future_cancel_write_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = read_future_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.futures.cancel(raw).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon future.cancel-write trampoline: {e}"),
                    ))
                })?;
                Ok(alloc::vec![Value::I32(future_status::DONE)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon future.drop-readable $t` — `[i32] -> []`.
    ///
    /// Releases the readable end. When both ends have dropped, the
    /// slot itself is retired (see [`FutureTable::drop_end`]).
    fn synthesize_future_drop_readable_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = read_future_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.futures.drop_end(raw, true).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon future.drop-readable trampoline: {e}"),
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon future.drop-writable $t` — `[i32] -> []`. Mirror of
    /// [`Self::synthesize_future_drop_readable_trampoline`].
    fn synthesize_future_drop_writable_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = read_future_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.futures.drop_end(raw, false).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon future.drop-writable trampoline: {e}"),
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }
    // ---------------------------------------------------------------
    // M12e-alpha — Waitable-set trampolines.
    //
    // Five canon arms, each backed by an `Arc<spin::Mutex<
    // CanonResourceRegistry>>` clone captured by the closure. Same
    // lock discipline as the M12b future trampolines: acquire, touch
    // the table, release — never re-enter `engine.call`.
    //
    // Signatures (per `CanonicalABI.md` §Waitables and wasmparser
    // 0.254 opcode payloads):
    //
    // | Op                    | Params                    | Result |
    // |-----------------------|---------------------------|--------|
    // | waitable-set.new      | []                        | [i32]  |
    // | waitable.join         | [waitable:i32, set:i32]   | []     |
    // | waitable-set.poll     | [set:i32, mem_addr:i32]   | [i32]  |
    // | waitable-set.wait     | [set:i32, mem_addr:i32]   | [i32]  |
    // | waitable-set.drop     | [set:i32]                 | []     |
    //
    // The `mem_addr` param on poll/wait is where the beta scheduler
    // will write the 8-byte event payload (ordinal + value) — alpha
    // ignores it because `poll` never reports a Ready event and
    // `wait` traps before writing.
    // ---------------------------------------------------------------

    /// `canon waitable-set.new` — `[] -> [i32]`. Allocate a fresh
    /// waitable set; return its handle.
    fn synthesize_waitable_set_new_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: Vec::new(),
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                // Diagnostic entry — op=10 (waitable-set.new).
                trace_record(10, 0, 0, 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                let handle = reg.waitable_sets.allocate();
                // Post-alloc: value_lo carries the returned handle.
                trace_record(11, 0, 0, u64::from(handle));
                #[allow(clippy::cast_possible_wrap)]
                Ok(alloc::vec![Value::I32(handle as i32)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon waitable.join` — `[waitable:i32, set:i32] -> []`.
    /// State-only push in alpha. Beta will grow this to also plumb
    /// the wake-side subscription so a Ready event on the waitable
    /// wakes the set.
    fn synthesize_waitable_join_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32, wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (waitable, set) = read_waitable_join_args(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Diagnostic entry — op=12 (waitable.join).
                // task_id=set, slot=waitable so we can inspect both args.
                trace_record(12, set, waitable, 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.waitable_sets.join(set, waitable).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon waitable.join trampoline: {e}"),
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon waitable-set.poll $mem` — `[set:i32, addr:i32] -> [i32]`.
    ///
    /// M12e-beta.1: if the current thread is inside a fiber managed by
    /// the [`crate::scheduler::AsyncScheduler`], drain the scheduler's
    /// per-set event queue instead of the alpha-shape unconditional
    /// NONE. That drains events enqueued by
    /// [`crate::AsyncScheduler::signal_set_ready`] (used by host code
    /// to model a future / stream / subtask completion). Outside a
    /// fiber the trampoline keeps the alpha behaviour: the set's own
    /// [`WaitableSetTable::poll`] returns None because no wake-side
    /// is wired into the table itself.
    fn synthesize_waitable_set_poll_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32, wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (set, _addr) = read_waitable_set_mem_args(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Diagnostic entry — op=13 (waitable-set.poll).
                trace_record(13, set, 0, 0);
                // Validate the set handle first via the state table.
                {
                    // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                    reg.waitable_sets.poll(set).map_err(|e| {
                        wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                            alloc::format!("canon waitable-set.poll trampoline: {e}"),
                        ))
                    })?;
                }
                // Scheduler-aware drain when inside a fiber.
                #[cfg(feature = "scheduler-fiber")]
                if crate::scheduler::sched::in_fiber() {
                    match crate::scheduler::sched::poll_set(set) {
                        Ok(Some((ordinal, _payload))) => {
                            #[allow(clippy::cast_possible_wrap)]
                            return Ok(alloc::vec![Value::I32(ordinal as i32)]);
                        }
                        Ok(None) => return Ok(alloc::vec![Value::I32(waitable_event::NONE)]),
                        Err(e) => {
                            return Err(wasmcm_host_api::Error::Trap(
                                wasmcm_host_api::TrapCode::Other(alloc::format!(
                                    "canon waitable-set.poll trampoline (scheduler): {e}"
                                )),
                            ))
                        }
                    }
                }
                Ok(alloc::vec![Value::I32(waitable_event::NONE)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon waitable-set.wait $mem` — `[set:i32, addr:i32] -> [i32]`.
    ///
    /// M12e-beta.1: when the trampoline runs inside a
    /// [`crate::scheduler::AsyncScheduler`]-managed fiber, the wait
    /// suspends the fiber into the scheduler's park queue for `set`
    /// and resumes with the ordinal of the event that fired. Outside
    /// a fiber the trampoline keeps the M12e-alpha trap with the
    /// scheduler-pointer diagnostic — the alpha refuse-to-degrade
    /// contract still holds for guests that reach `wait` without a
    /// scheduler on the stack.
    fn synthesize_waitable_set_wait_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32, wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (set, _addr) = read_waitable_set_mem_args(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Diagnostic entry — op=14 (waitable-set.wait).
                trace_record(14, set, 0, 0);
                // Validate the set handle exists before consulting
                // the scheduler — a stale-handle wait surfaces the
                // same crisp diagnostic as it did in alpha.
                {
                    // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                    if !reg.waitable_sets.is_live(set) {
                        return Err(wasmcm_host_api::Error::Trap(
                            wasmcm_host_api::TrapCode::Other(alloc::format!(
                                "canon waitable-set.wait trampoline: \
                                 waitable-set handle 0x{set:x} refers to a released slot"
                            )),
                        ));
                    }
                }
                // Beta.1: scheduler-aware suspend when inside a fiber.
                #[cfg(feature = "scheduler-fiber")]
                if crate::scheduler::sched::in_fiber() {
                    return match crate::scheduler::sched::wait_on_set(set) {
                        Ok((ordinal, _payload)) => {
                            #[allow(clippy::cast_possible_wrap)]
                            Ok(alloc::vec![Value::I32(ordinal as i32)])
                        }
                        Err(e) => Err(wasmcm_host_api::Error::Trap(
                            wasmcm_host_api::TrapCode::Other(alloc::format!(
                                "canon waitable-set.wait trampoline (scheduler): {e}"
                            )),
                        )),
                    };
                }
                // No scheduler on the stack — trap with the alpha
                // diagnostic that points at the beta feature flag.
                Err(wasmcm_host_api::Error::Trap(
                    wasmcm_host_api::TrapCode::Other(alloc::format!(
                        "canon waitable-set.wait trampoline: {}",
                        WaitableSetError::WaitRequiresScheduler,
                    )),
                ))
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon waitable-set.drop` — `[i32] -> []`. Release the set;
    /// alpha refuses non-empty sets.
    fn synthesize_waitable_set_drop_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let handle = read_waitable_set_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Diagnostic entry — op=15 (waitable-set.drop).
                trace_record(15, handle, 0, 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.waitable_sets.drop_set(handle).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon waitable-set.drop trampoline: {e}"),
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    // ---------------------------------------------------------------
    // M12e-alpha — adjacent async-task diagnostic-only trampolines.
    //
    // `task.cancel`, `subtask.cancel`, `subtask.drop` are meaningless
    // without a scheduler; alpha promotes them out of `Canon::Deferred`
    // so the trampoline layer can surface a specific "you reached the
    // M12e async family; beta is not landed" diagnostic that names the
    // exact op, rather than the generic "deferred canon" message from
    // `synthesize_canon_lower_func`'s Deferred arm.
    // ---------------------------------------------------------------

    /// `canon task.cancel` — `[] -> []`.
    ///
    /// **M12e-beta.2:** in-fiber → mark the calling fiber cancelled
    /// via [`crate::scheduler::sched::cancel_current`]; the fiber's
    /// next suspend point returns [`crate::SchedulerError::Cancelled`],
    /// which the fiber body propagates by returning. Out-of-fiber
    /// keeps the alpha trap (task.cancel outside a scheduler is
    /// meaningless — there is no task to cancel).
    fn synthesize_task_cancel_trampoline(&mut self) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: Vec::new(),
            results: Vec::new(),
        };
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                #[cfg(feature = "scheduler-fiber")]
                if crate::scheduler::sched::in_fiber() {
                    return match crate::scheduler::sched::cancel_current() {
                        Ok(()) => Ok(Vec::new()),
                        Err(e) => Err(wasmcm_host_api::Error::Trap(
                            wasmcm_host_api::TrapCode::Other(alloc::format!(
                                "canon task.cancel trampoline (scheduler): {e}"
                            )),
                        )),
                    };
                }
                Err(wasmcm_host_api::Error::Trap(
                    wasmcm_host_api::TrapCode::Other(
                        "canon task.cancel trampoline: task cancellation requires \
                         a cooperative scheduler; the calling code is not running \
                         inside an `AsyncScheduler`-managed fiber. Spawn the guest \
                         call via `AsyncScheduler::spawn` for cancellation to be \
                         meaningful."
                            .into(),
                    ),
                ))
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon subtask.cancel` — `[i32] -> [i32]`.
    ///
    /// **M12e-beta.2:** in-fiber → interpret the u32 arg as a
    /// [`crate::TaskId`] and mark that subtask cancelled via
    /// [`crate::scheduler::sched::cancel_task`]; returns 0 (DONE)
    /// on success. Beta.2 does not maintain a separate subtask
    /// handle table — every u32 the guest sees corresponds 1:1 to a
    /// scheduler [`crate::TaskId`] the host spawned via
    /// [`crate::AsyncScheduler::spawn`]. That's tighter than the CM
    /// spec's abstract subtask-handle namespace but sufficient for
    /// beta.2's "make the trampoline executable" scope; a full
    /// subtask handle table lands in a beta.3 (or absorbs into
    /// wasip3 work). Out-of-fiber keeps the trap.
    fn synthesize_subtask_cancel_trampoline(&mut self) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = match args.first() {
                    #[allow(clippy::cast_sign_loss)]
                    Some(Value::I32(v)) => *v as u32,
                    _ => {
                        return Err(wasmcm_host_api::Error::Invalid(
                            "canon subtask.cancel trampoline: expected [i32] arg".into(),
                        ));
                    }
                };
                #[cfg(feature = "scheduler-fiber")]
                if crate::scheduler::sched::in_fiber() {
                    return match crate::scheduler::sched::cancel_task(
                        crate::scheduler::TaskId(raw),
                    ) {
                        Ok(()) => Ok(alloc::vec![Value::I32(0)]),
                        Err(e) => Err(wasmcm_host_api::Error::Trap(
                            wasmcm_host_api::TrapCode::Other(alloc::format!(
                                "canon subtask.cancel trampoline (scheduler): {e}"
                            )),
                        )),
                    };
                }
                Err(wasmcm_host_api::Error::Trap(
                    wasmcm_host_api::TrapCode::Other(
                        "canon subtask.cancel trampoline: subtask cancellation \
                         requires a cooperative scheduler; the calling code is not \
                         running inside an `AsyncScheduler`-managed fiber."
                            .into(),
                    ),
                ))
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon subtask.drop` — `[i32] -> []`. Alpha: trap.
    fn synthesize_subtask_drop_trampoline(&mut self) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                Err(wasmcm_host_api::Error::Trap(
                    wasmcm_host_api::TrapCode::Other(
                        "canon subtask.drop trampoline (M12e-alpha): subtask handles \
                         are minted by the scheduler M12e-beta lands. Alpha refuses \
                         (no subtask table exists to look up the handle against)."
                            .into(),
                    ),
                ))
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }
    // ---------------------------------------------------------------
    // M12d — Streams tier A trampolines
    //
    // Tier A treats streams as host-driven bounded ring buffers: the
    // producer (host-side [`RuntimeInstance::stream_write_host`] or a
    // guest-side canon.stream.write whose payload is trivial) pushes
    // items; the consumer drains via
    // [`RuntimeInstance::stream_read_host`] or a guest-side
    // canon.stream.read. `stream.read` / `stream.write` return a
    // `{count, status}` bit-packed i32 per the canonical-ABI spec
    // (`CanonicalABI.md` §Streams). See [`stream_status`] for the
    // packing and [`docs/holdout-1-async-cm-scoping.md`] §M12d for
    // tier boundaries.
    //
    // Payload-copy limitations mirror futures tier A: the
    // [`HostFuncCallback`] surface does not thread engine + memory
    // handles into the closure, so a guest-side `stream.read` /
    // `stream.write` cannot lift/lower the payload out of / into guest
    // memory. When a guest invokes these directly the trampoline
    // returns a status word describing the observation without copying
    // any payload (CLOSED for read on drained-closed slots, BLOCKED
    // for write on full buffer) — enough for a guest to make an ABI-
    // correct progress decision. The host-driven ring-buffer API is
    // the tier-A payload path.
    // ---------------------------------------------------------------

    /// `canon stream.new $t` — `[] -> [i64]`.
    ///
    /// Allocates a stream slot with an empty ring buffer (default
    /// capacity, see [`StreamTable::DEFAULT_CAPACITY`]) and returns the
    /// two packed handles (writable in the high 32 bits, readable in
    /// the low 32 bits). Matches the wasmtime intrinsic's return
    /// shape.
    fn synthesize_stream_new_trampoline(
        &mut self,
        target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: Vec::new(),
            results: alloc::vec![wasmcm_host_api::ValType::I64],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                // Diagnostic entry — op=16 (stream.new).
                trace_record(16, 0, 0, 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                let (read_h, write_h) = reg.streams.allocate(target);
                // Post-alloc: value_lo=read_h, task_id=write_h.
                trace_record(17, u32::from(write_h), 0, u64::from(read_h));
                let packed: u64 = (u64::from(write_h) << 32) | u64::from(read_h);
                #[allow(clippy::cast_possible_wrap)]
                Ok(alloc::vec![Value::I64(packed as i64)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon stream.read $t $opts` — `[i32, i32, i32] -> [i32]`.
    ///
    /// Guest passes `[handle: i32, buf_ptr: i32, buf_len: i32]`; the
    /// trampoline returns a `{count, status}` bit-packed i32 (see
    /// [`pack_stream_result`] for the layout). Tier A: the trampoline
    /// cannot lift the payload out of the ring buffer into guest
    /// memory (no engine access from the callback), so it only
    /// resolves the status word:
    ///
    /// - Stale handle → trap (wire error, not an ABI-valid state).
    /// - Wrong end (writer handle used) → trap.
    /// - Reader-alive slot with drained buffer AND writer dropped →
    ///   `{count=0, status=CLOSED}`.
    /// - Reader-alive slot with drained buffer AND writer alive →
    ///   `{count=0, status=BLOCKED}` (no scheduler to unblock).
    /// - Reader-alive slot with items available → trap: the ring has
    ///   items to drain but the tier-A trampoline cannot copy them
    ///   into guest memory. Use
    ///   [`RuntimeInstance::stream_read_host`] from the host to drain
    ///   in tier A.
    fn synthesize_stream_read_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![
                wasmcm_host_api::ValType::I32,
                wasmcm_host_api::ValType::I32,
                wasmcm_host_api::ValType::I32,
            ],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (raw_handle, _buf_ptr, _buf_len) =
                    read_stream_read_write_args(args)
                        .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                match reg.streams.observe_read(raw_handle) {
                    Ok(StreamReadObs::EmptyClosed) => {
                        Ok(alloc::vec![Value::I32(pack_stream_result(
                            0,
                            stream_status::CLOSED,
                        ))])
                    }
                    Ok(StreamReadObs::EmptyOpen) => {
                        Ok(alloc::vec![Value::I32(pack_stream_result(
                            0,
                            stream_status::BLOCKED,
                        ))])
                    }
                    Ok(StreamReadObs::ItemsAvailable(_n)) => Err(
                        wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                            "canon stream.read trampoline (M12d tier A): the ring \
                             buffer has items to drain but the guest-side memory copy \
                             is not wired — use \
                             `RuntimeInstance::stream_read_host` from the host to \
                             observe values in tier A."
                                .into(),
                        )),
                    ),
                    Err(e) => Err(wasmcm_host_api::Error::Trap(
                        wasmcm_host_api::TrapCode::Other(alloc::format!(
                            "canon stream.read trampoline: {e}"
                        )),
                    )),
                }
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon stream.write $t $opts` — `[i32, i32, i32] -> [i32]`.
    ///
    /// Guest passes `[handle: i32, src_ptr: i32, src_len: i32]`; the
    /// trampoline returns a `{count, status}` bit-packed i32. Tier A
    /// cannot lift the payload out of guest memory into the ring
    /// buffer (no engine access from the callback), so:
    ///
    /// - Stale handle → trap.
    /// - Wrong end (reader handle used) → trap.
    /// - Writer-alive slot with a full ring buffer → `{count=0,
    ///   status=BLOCKED}`.
    /// - Writer-alive slot with capacity → trap: the ring can accept
    ///   items but the tier-A trampoline cannot lift them out of
    ///   guest memory. Use [`RuntimeInstance::stream_write_host`] from
    ///   the host to push items in tier A.
    fn synthesize_stream_write_trampoline(
        &mut self,
        target: TypeIdx,
        opts: &wasmcm_ir::CanonOpts,
        component: &Arc<Component>,
        core_instances: &[RuntimeCoreInstance],
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        // Task-#18 (M12d tier A guest-side write): resolve the caller's
        // linear memory once at synth time so the callback can lift
        // bytes via `engine.memory_read`. Falls back to the pre-#18
        // capacity-refusal when `opts.memory` is None — that shape (no
        // memory declared) is only meaningful for streams with a
        // scalar-flat element type wit-bindgen never emits, so the
        // refusal continues to be the correct diagnostic there.
        let guest_memory: Option<MemoryHandle> = match opts.memory {
            Some(mem_idx) => Some(self.resolve_core_mem(component, mem_idx, core_instances)?),
            None => None,
        };

        // Path B (M12d tier B for stream.write): resolve `target` from
        // the stream type-idx to the element type T (the `Some(_)`
        // payload of `DefValType::Stream`). For `T = u8` we keep the
        // fast bulk memory_read + per-byte U8 path. For all other T we
        // walk element-by-element through the memory-mode lifter so
        // the stream buffer stores fully-lifted `ComponentValue`s
        // (records, variants, lists, etc.) — which the JS-side
        // consumer receives verbatim through `wasmcm_stream_read`.
        let element_ty: Option<ValType> = {
            let td = crate::resolve_type_def(component, target).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "stream.write trampoline: could not resolve stream TypeIdx({}) to a type def",
                    target.0,
                ))
            })?;
            match td {
                TypeDef::Defined(dvt) => match &*dvt {
                    DefValType::Stream(inner) => {
                        inner.as_ref().map(|boxed| (**boxed).clone())
                    }
                    other => {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "stream.write trampoline: TypeIdx({}) resolved to non-stream defval {other:?}",
                            target.0,
                        )));
                    }
                },
                other => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "stream.write trampoline: TypeIdx({}) resolved to non-defined type {other:?}",
                        target.0,
                    )));
                }
            }
        };
        let is_u8_element = matches!(
            element_ty.as_ref(),
            Some(ValType::Prim(PrimValType::U8)),
        );
        let encoding = opts.string_encoding;
        // Clone the InstanceResources so the closure can construct a
        // ResourceCtx per-call (needed by load_value_at_dyn). Cheap:
        // two Arc::clones per the InstanceResources doc comment.
        let instance_resources = resources.clone();
        let component_arc = component.clone();

        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![
                wasmcm_host_api::ValType::I32,
                wasmcm_host_api::ValType::I32,
                wasmcm_host_api::ValType::I32,
            ],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        // Route through `create_host_func_ext` so the callback body
        // has `&dyn HostEngine` access for `memory_read`. The pre-#18
        // signature relied on the narrow `HostFuncCallback` (no engine
        // access) — the doc-string on `HostFuncCallbackExt` calls out
        // this exact use case (list<u8>-style memory-mode lifts).
        let callback: wasmcm_host_api::HostFuncCallbackExt = Arc::new(
            move |engine_dyn: &dyn wasmcm_host_api::HostEngine,
                  args: &[Value]|
                  -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (raw_handle, src_ptr, src_len) =
                    read_stream_read_write_args(args)
                        .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                match reg.streams.observe_write(raw_handle) {
                    Ok(StreamWriteObs::BufferFull) => {
                        Ok(alloc::vec![Value::I32(pack_stream_result(
                            0,
                            stream_status::BLOCKED,
                        ))])
                    }
                    Ok(StreamWriteObs::Capacity(cap)) => {
                        // Path B (M12d tier B for stream.write): the
                        // path splits by element type. For `stream<u8>`
                        // (Prim(U8)) the fast bulk-copy path stores
                        // each byte as `ComponentValue::U8` — that's
                        // the pre-tier-B behaviour. For any other
                        // element type T the memfull walker below
                        // lifts N = min(src_len, cap) elements from
                        // guest memory via `load_value_at_dyn`, so the
                        // stream buffer stores fully-lifted values.
                        // JS consumers read the values verbatim; no
                        // memory-mode decoder needed browser-side.
                        let memory = guest_memory.ok_or_else(|| {
                            wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                                "canon stream.write trampoline: \
                                 opts.memory is None but the buffer has capacity — \
                                 the guest passed a memory-backed pointer with no \
                                 memory declared on the canon op. Emit \
                                 `canon stream.write $t (memory $M)` in wit-bindgen \
                                 output, or use \
                                 `RuntimeInstance::stream_write_host` from the host."
                                    .into(),
                            ))
                        })?;
                        let take = core::cmp::min(src_len as usize, cap as usize);
                        let items_result: Result<
                            alloc::vec::Vec<ComponentValue>,
                            wasmcm_host_api::Error,
                        > = if is_u8_element {
                            let bytes = engine_dyn
                                .memory_read(memory, u64::from(src_ptr), take as u64)
                                .map_err(wasmcm_host_api::Error::from)?;
                            Ok(bytes.into_iter().map(ComponentValue::U8).collect())
                        } else {
                            // Drop the registry lock across the memory-
                            // mode lifts — load_value_at_dyn locks the
                            // shared registry internally via
                            // ResourceCtx::with_registry for resource
                            // resolution, and we can't hold two locks
                            // on the same Arc<Mutex>. Single-threaded
                            // wasm32 means no other writer races us
                            // between drop and re-lock.
                            drop(reg);
                            let Some(elem_vt) = element_ty.as_ref() else {
                                return Err(wasmcm_host_api::Error::Trap(
                                    wasmcm_host_api::TrapCode::Other(
                                        "canon stream.write trampoline: \
                                         non-u8 stream with no declared \
                                         element type (`stream<>`), don't \
                                         know how to lift"
                                            .into(),
                                    ),
                                ));
                            };
                            let elem_size = crate::marshal::size_of_vt(
                                &component_arc,
                                elem_vt,
                            )
                            .map_err(|e| {
                                wasmcm_host_api::Error::Trap(
                                    wasmcm_host_api::TrapCode::Other(alloc::format!(
                                        "canon stream.write trampoline: \
                                         size_of element: {e:?}"
                                    )),
                                )
                            })?;
                            let mut out: alloc::vec::Vec<ComponentValue> =
                                alloc::vec::Vec::with_capacity(take);
                            let mut ctx = crate::marshal::ResourceCtx {
                                resources: &instance_resources,
                                local_to_outer_res: None,
                            };
                            for i in 0..take {
                                let off = src_ptr.wrapping_add(
                                    (i as u32).wrapping_mul(elem_size),
                                );
                                let v = crate::marshal::load_value_at_dyn(
                                    engine_dyn,
                                    &component_arc,
                                    None,
                                    elem_vt,
                                    memory,
                                    off,
                                    encoding,
                                    &mut ctx,
                                )
                                .map_err(|e| {
                                    wasmcm_host_api::Error::Trap(
                                        wasmcm_host_api::TrapCode::Other(
                                            alloc::format!(
                                                "canon stream.write trampoline: \
                                                 memfull lift at elem {i}: {e:?}"
                                            ),
                                        ),
                                    )
                                })?;
                                out.push(v);
                            }
                            Ok(out)
                        };
                        let items = items_result?;
                        // Re-acquire the lock (was released for the
                        // memfull walk) and push. `push` on the same
                        // slot ordinal is safe because slot IDs are
                        // grow-only and the pre-check has already
                        // reserved capacity.
                        let mut reg2 = registry.try_lock().ok_or_else(|| {
                            wasmcm_host_api::Error::Trap(
                                wasmcm_host_api::TrapCode::Other(
                                    "wall27: stream.write memfull re-lock: \
                                     resource registry contended"
                                        .into(),
                                ),
                            )
                        })?;
                        let accepted = reg2.streams.push(raw_handle, items).map_err(|e| {
                            wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                                alloc::format!("canon stream.write trampoline: {e}"),
                            ))
                        })?;
                        Ok(alloc::vec![Value::I32(pack_stream_result(
                            accepted as u32,
                            stream_status::COMPLETED,
                        ))])
                    }
                    Err(e) => Err(wasmcm_host_api::Error::Trap(
                        wasmcm_host_api::TrapCode::Other(alloc::format!(
                            "canon stream.write trampoline: {e}"
                        )),
                    )),
                }
            },
        );
        self.engine
            .create_host_func_ext(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon stream.cancel-read $t` — `[i32] -> [i32]`.
    ///
    /// Tier A: no scheduler, no blocked read to unblock. Returns
    /// DONE synchronously for any live handle; stale handles trap.
    fn synthesize_stream_cancel_read_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = read_stream_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.streams.cancel(raw).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon stream.cancel-read trampoline: {e}"),
                    ))
                })?;
                Ok(alloc::vec![Value::I32(pack_stream_result(
                    0,
                    stream_status::COMPLETED,
                ))])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon stream.cancel-write $t` — `[i32] -> [i32]`. Mirror of
    /// [`Self::synthesize_stream_cancel_read_trampoline`].
    fn synthesize_stream_cancel_write_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = read_stream_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.streams.cancel(raw).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon stream.cancel-write trampoline: {e}"),
                    ))
                })?;
                Ok(alloc::vec![Value::I32(pack_stream_result(
                    0,
                    stream_status::COMPLETED,
                ))])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon stream.drop-readable $t` — `[i32] -> []`.
    ///
    /// Releases the readable end. When both ends have dropped, the
    /// slot itself is retired (see [`StreamTable::drop_end`]).
    fn synthesize_stream_drop_readable_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = read_stream_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.streams.drop_end(raw, true).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon stream.drop-readable trampoline: {e}"),
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon stream.drop-writable $t` — `[i32] -> []`. Mirror of
    /// [`Self::synthesize_stream_drop_readable_trampoline`]. When the
    /// writer drops with items still buffered, subsequent reads drain
    /// the buffer then observe the CLOSED status.
    fn synthesize_stream_drop_writable_trampoline(
        &mut self,
        _target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = read_stream_handle_arg(args)
                    .map_err(wasmcm_host_api::Error::Invalid)?;
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.streams.drop_end(raw, false).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon stream.drop-writable trampoline: {e}"),
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }


    // ---------------------------------------------------------------
    // M12c — Async-task minimal trampolines
    //
    // Every arm below is backed by the per-instance
    // [`AsyncTaskTable`] on [`CanonResourceRegistry`] — no scheduler,
    // no fibers, no waitables.  Single-task mode: the runtime treats
    // every canon lift as running one implicit task; `task.return`
    // captures into `AsyncTaskTable::return_value` and the host-facing
    // `RuntimeInstance::take_task_return` observes it.  See
    // `docs/holdout-1-async-cm-scoping.md` §M12c.
    // ---------------------------------------------------------------

    /// `canon task.return $result $opts` — capture the guest's async
    /// task-return value into the per-instance `TaskState`.
    ///
    /// Signature is `[<flat result>] -> []`.  Distinct trampoline
    /// flavour: the callback has no result on the wasm side — the
    /// value goes into instance state and the outer caller pulls it
    /// via `RuntimeInstance::take_task_return`.
    ///
    /// M12c minimal scope: `result` is `None` or a memory-free
    /// aggregate / scalar (parallel to Holdout 3's canon-lower
    /// aggregate boundary).  `string` / `list<T>` in the result surface
    /// as `Unsupported` at synthesis time — the trampoline has no
    /// engine handle to reach guest memory or drive realloc, so the
    /// same architectural boundary applies.
    fn synthesize_task_return_trampoline(
        &mut self,
        component: &Arc<Component>,
        result: Option<wasmcm_ir::ValType>,
        opts: &wasmcm_ir::CanonOpts,
        core_instances: &[RuntimeCoreInstance],
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        // M12c memory-mode follow-up: derive HostCallbackMemory from
        // the task.return's own canonical opts, adapted from the
        // `synthesize_canon_lower_func` pattern at commit 61da105.
        //
        // task.return is a LIFT-only site — the guest already spilled
        // its returned `string` / `list<T>` / aggregate into `(memory
        // M)` before invoking the trampoline; the trampoline reads
        // those bytes and never writes.  Concretely, wit-bindgen emits
        // `canon task.return (memory M) string-encoding=E` (no
        // `realloc R`) for the common cases because there is nothing
        // to allocate on the lift path.  Accept `memory`-only opts;
        // synthesize a null-slot `FuncHandle` for `realloc` — the
        // memfull-lift walker below never touches it (that field is
        // only relevant on lower paths).  Refuse when even `memory`
        // is missing.
        let opts_derived_memory: Option<HostCallbackMemory> =
            match opts.memory {
                Some(mem_idx) => {
                    let memory = self.resolve_core_mem(component, mem_idx, core_instances)?;
                    let realloc = match opts.realloc {
                        Some(realloc_idx) => {
                            self.resolve_core_func(component, realloc_idx, core_instances)?
                        }
                        // Null-sentinel slot 0: task.return's lift path
                        // never dereferences `realloc`. If a future
                        // caller adds a lower-side task.* op that reuses
                        // this trampoline shape, it must reject a
                        // null-sentinel realloc explicitly.
                        None => wasmcm_host_api::FuncHandle::new(0, 0),
                    };
                    Some(HostCallbackMemory {
                        memory,
                        realloc,
                        string_encoding: opts.string_encoding,
                    })
                }
                None => None,
            };
        // Classify the result type into a param-shape / flat-length
        // pair.  `None` collapses to zero params — a same-task guest
        // whose async body returns unit still calls task.return with
        // no wasm-side operands, matching wit-bindgen's emit.
        let (result_shape, result_flat_len) = match &result {
            None => (None, 0usize),
            Some(vt) => {
                let shape = val_shape_of(component, None, vt)?;
                let flat_len = match &shape {
                    ValShape::Scalar(_) => 1usize,
                    ValShape::Aggregate { flat, .. } => flat.len(),
                    ValShape::MemoryMode { flat, .. } => {
                        // M12c memory-mode follow-up: accept the shape
                        // when the task.return's opts named the guest's
                        // `(memory M)` — the callback body below lifts
                        // via `lift_flat_component_value_memfull` through
                        // the `HostCallbackMemory`. `realloc` is not
                        // required (task.return is a lift-only site);
                        // see the derivation above for the null-sentinel
                        // rationale. Refuse when even `memory` is missing.
                        if opts_derived_memory.is_none() {
                            return Err(RuntimeError::Unsupported(alloc::format!(
                                "canon task.return trampoline (M12c): memory-mode result \
                                 type requires (memory M) canonical opt for the lift path, \
                                 but this task.return has memory={m:?}. Callers producing \
                                 string / list<T> / aggregate results must emit the memory \
                                 opt on the task.return canon so the trampoline can lift \
                                 the payload from guest memory. See \
                                 docs/holdout-1-async-cm-scoping.md §M12c.",
                                m = opts.memory,
                            )));
                        }
                        flat.len()
                    }
                };
                (Some(shape), flat_len)
            }
        };
        let mut params: Vec<wasmcm_host_api::ValType> = Vec::with_capacity(result_flat_len);
        match &result_shape {
            None => {}
            Some(ValShape::Scalar(k)) => {
                params.push(core_valtype_of(*k));
            }
            Some(ValShape::Aggregate { flat, .. }) => {
                for f in flat {
                    params.push(*f);
                }
            }
            Some(ValShape::MemoryMode { flat, .. }) => {
                for f in flat {
                    params.push(*f);
                }
            }
        }
        let core_ty = wasmcm_host_api::FuncType {
            params,
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        // Session-14: capture the full [`InstanceResources`] so the
        // `ResourceCtx` this trampoline builds resolves TypeIdx via
        // THIS instance's own map — same isolation the m12c follow-up
        // gives the Resource* trampolines by pre-resolving at synth
        // time.
        let resources_captured = resources.clone();
        let async_task = Arc::clone(&self.async_task);
        let component_captured: Arc<Component> = Arc::clone(component);
        let result_shape_captured = result_shape;
        // The MemoryMode branch reaches for `&dyn HostEngine` to
        // pipe memory reads through the host — Scalar/Aggregate paths
        // ignore the engine binding.  Route through the Ext callback
        // surface uniformly so a single closure covers every shape;
        // the extra `_engine` bind on the memfree arms is a no-op.
        let mem_ctx_captured = opts_derived_memory;
        let callback: wasmcm_host_api::HostFuncCallbackExt = Arc::new(
            move |engine_dyn: &dyn wasmcm_host_api::HostEngine,
                  args: &[Value]|
                  -> Result<Vec<Value>, wasmcm_host_api::Error> {
                // Lift the flat wire into an owned ComponentValue.
                // Unit collapses to an empty tuple sentinel so the
                // host-facing take path can distinguish "task returned
                // unit" from "task never called task.return".
                let value: ComponentValue = match &result_shape_captured {
                    None => {
                        if !args.is_empty() {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "canon task.return trampoline: result type is unit \
                                 but callback received {n} arg(s)",
                                n = args.len(),
                            )));
                        }
                        ComponentValue::Tuple(Vec::new())
                    }
                    Some(ValShape::Scalar(k)) => {
                        if args.len() != 1 {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "canon task.return trampoline: scalar result expects 1 \
                                 arg, got {n}",
                                n = args.len(),
                            )));
                        }
                        scalar_value_to_component(args[0], *k)
                            .map_err(wasmcm_host_api::Error::Invalid)?
                    }
                    Some(ValShape::Aggregate { vt, flat }) => {
                        if args.len() != flat.len() {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "canon task.return trampoline: aggregate result expects \
                                 {want} flat slots, got {got}",
                                want = flat.len(),
                                got = args.len(),
                            )));
                        }
                        // Wall 27: build the ctx unguarded — leaf ops
                        // lock briefly via `with_registry`.
                        let mut resources_ctx = marshal::ResourceCtx {
                            resources: &resources_captured,
                            local_to_outer_res: None,
                        };
                        let core_vals = marshal::from_host_values(args).map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "canon task.return trampoline: from_host_values: {e}"
                            ))
                        })?;
                        let mut cursor = 0usize;
                        marshal::lift_flat_component_value_memfree(
                            &component_captured,
                            None,
                            vt,
                            &core_vals,
                            &mut cursor,
                            &mut resources_ctx,
                        )
                        .map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "canon task.return trampoline: lift aggregate: {e}"
                            ))
                        })?
                    }
                    Some(ValShape::MemoryMode { vt, flat }) => {
                        if args.len() != flat.len() {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "canon task.return trampoline (memfull): memory-mode \
                                 result expects {want} flat slots, got {got}",
                                want = flat.len(),
                                got = args.len(),
                            )));
                        }
                        let mem_ctx = mem_ctx_captured.as_ref().expect(
                            "MemoryMode task.return synthesized without \
                             HostCallbackMemory — synthesis-time refusal \
                             should have caught this",
                        );
                        // Wall 27: build the ctx unguarded — leaf ops
                        // lock briefly via `with_registry`.
                        let mut resources_ctx = marshal::ResourceCtx {
                            resources: &resources_captured,
                            local_to_outer_res: None,
                        };
                        let core_vals = marshal::from_host_values(args).map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "canon task.return trampoline (memfull): \
                                 from_host_values: {e}"
                            ))
                        })?;
                        let mut cursor = 0usize;
                        marshal::lift_flat_component_value_memfull(
                            engine_dyn,
                            mem_ctx.memory,
                            mem_ctx.string_encoding,
                            &component_captured,
                            None,
                            vt,
                            &core_vals,
                            &mut cursor,
                            &mut resources_ctx,
                        )
                        .map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "canon task.return trampoline (memfull): lift: {e}"
                            ))
                        })?
                    }
                };
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                drop(reg);
                async_task.lock().set_return_value(value).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::format!("canon task.return trampoline: {e}"),
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func_ext(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon context.get $ty $slot` — read a task-local context
    /// slot.  Signature is `[] -> [ty]` where `ty` is I32 or I64.
    ///
    /// Reads always succeed: an unset slot reads back as zero,
    /// matching the CanonicalABI spec's "context slots start
    /// zero-initialised" contract.
    fn synthesize_context_get_trampoline(
        &mut self,
        ty: wasmcm_ir::ContextValType,
        slot: u32,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let host_ty = context_valtype_to_host(ty);
        let core_ty = wasmcm_host_api::FuncType {
            params: Vec::new(),
            results: alloc::vec![host_ty],
        };
        let registry = resources.registry.clone();
        let async_task = Arc::clone(&self.async_task);
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                // Diagnostic entry trace — op=7 for context.get entry.
                trace_record(7, 0, slot, 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    trace_record(8, 0, slot, 0);
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                drop(reg);
                let raw = async_task.lock().get_context(slot);
                // Post-return trace — op=9 with the value we're about
                // to hand back. If this differs from op=2 (inside
                // AsyncTaskTable) something's re-writing it.
                trace_record(9, 0, slot, raw);
                let out = match ty {
                    wasmcm_ir::ContextValType::I32 => {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
                        Value::I32(raw as u32 as i32)
                    }
                    wasmcm_ir::ContextValType::I64 => {
                        #[allow(clippy::cast_possible_wrap)]
                        Value::I64(raw as i64)
                    }
                };
                Ok(alloc::vec![out])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon context.set $ty $slot` — write a task-local context
    /// slot.  Signature is `[ty] -> []`.
    fn synthesize_context_set_trampoline(
        &mut self,
        ty: wasmcm_ir::ContextValType,
        slot: u32,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let host_ty = context_valtype_to_host(ty);
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![host_ty],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let async_task = Arc::clone(&self.async_task);
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                if args.len() != 1 {
                    return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                        "canon context.set trampoline: expected 1 arg, got {n}",
                        n = args.len(),
                    )));
                }
                let raw: u64 = match (args[0], ty) {
                    #[allow(clippy::cast_sign_loss)]
                    (Value::I32(v), wasmcm_ir::ContextValType::I32) => u64::from(v as u32),
                    #[allow(clippy::cast_sign_loss)]
                    (Value::I64(v), wasmcm_ir::ContextValType::I64) => v as u64,
                    (other, want) => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "canon context.set trampoline: expected {want:?} arg, \
                             got {other:?}"
                        )));
                    }
                };
                // Diagnostic entry trace — fires BEFORE try_lock so we
                // can distinguish "trampoline was called" from "wall27
                // rejected the entry". Uses op=5 (distinct from the
                // in-store SET at op=1). value_hi channel unused here.
                trace_record(5, 0, slot, raw);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    trace_record(6, 0, slot, raw);
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                drop(reg);
                async_task.lock().set_context(slot, raw);
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon backpressure.inc` — bump the per-instance backpressure
    /// counter.  Signature `[] -> []`.  Guest-observable but no
    /// scheduler consults it in M12c single-task mode.
    fn synthesize_backpressure_inc_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: Vec::new(),
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let async_task = Arc::clone(&self.async_task);
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                drop(reg);
                async_task.lock().backpressure_inc();
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon backpressure.dec` — decrement the per-instance
    /// backpressure counter.  Symmetric to
    /// [`Self::synthesize_backpressure_inc_trampoline`].  Decrement
    /// below zero saturates at zero and does NOT trap — the CM
    /// spec's backpressure counter is unsigned, and single-task mode
    /// treats an over-decrement as a benign bookkeeping race.
    fn synthesize_backpressure_dec_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: Vec::new(),
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let async_task = Arc::clone(&self.async_task);
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                drop(reg);
                async_task.lock().backpressure_dec();
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// Resolve a `CoreMemIdx` to a runtime [`MemoryHandle`]. Only the
    /// `Origin::Alias -> CoreInstanceExport(CoreMem)` shape is
    /// accepted at M4; any other alias flavour surfaces as
    /// [`RuntimeError::Unsupported`].
    fn resolve_core_mem(
        &mut self,
        component: &Component,
        core_mem: CoreMemIdx,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<MemoryHandle, RuntimeError> {
        let entry = component
            .core_mems
            .get(core_mem.0 as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported(
                    "canon-opt memory references a core-mem index outside the core-mem space"
                        .into(),
                )
            })?;
        let Origin::Alias(alias_idx) = entry.origin else {
            return Err(RuntimeError::Unsupported(
                "canon-opt memory origin is not a core-instance-export alias at M4".into(),
            ));
        };
        let alias = component.aliases.get(alias_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported("canon-opt memory alias index outside the alias space".into())
        })?;
        let (instance_idx, name_id) = match alias {
            Alias::CoreInstanceExport {
                sort,
                instance,
                name,
            } => {
                if !matches!(sort, SortTag::CoreMem) {
                    return Err(RuntimeError::Unsupported(
                        "canon-opt memory alias is not a core-mem alias".into(),
                    ));
                }
                (*instance, *name)
            }
            _ => {
                return Err(RuntimeError::Unsupported(
                    "canon-opt memory alias is not a core-instance-export alias at M4".into(),
                ));
            }
        };
        let src = core_instances.get(instance_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported(
                "canon-opt memory alias references an unknown core instance".into(),
            )
        })?;
        let export_name = component.strings.get(name_id).ok_or_else(|| {
            RuntimeError::Unsupported(
                "canon-opt memory alias name missing from the string table".into(),
            )
        })?;
        match src {
            RuntimeCoreInstance::Engine(inst) => self
                .engine
                .instance_export_memory(*inst, export_name)?
                .ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "core instance is missing the memory export '{export_name}' referenced \
                         by a canon lift"
                    )))
                }),
            RuntimeCoreInstance::Inline(inline) => {
                inline.mems.get(export_name).copied().ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "inline core instance has no memory export '{export_name}'"
                    )))
                })
            }
        }
    }

    /// Resolve a core-table into a `TableHandle`, mirroring
    /// `resolve_core_mem`. Only the `Origin::Alias` shape is supported
    /// at this milestone — a `CoreInstanceExport` alias that names a
    /// table export on a source `RuntimeCoreInstance`. Used by the
    /// bag-of-exports form (`SortIdx::CoreTable` in an inline-exports
    /// core instance).
    fn resolve_core_table(
        &mut self,
        component: &Component,
        core_table: CoreTableIdx,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<TableHandle, RuntimeError> {
        let entry = component
            .core_tables
            .get(core_table.0 as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported(
                    "bag-of-exports table references a core-table index outside the \
                     core-table space"
                        .into(),
                )
            })?;
        let Origin::Alias(alias_idx) = entry.origin else {
            return Err(RuntimeError::Unsupported(
                "bag-of-exports table origin is not a core-instance-export alias at M11".into(),
            ));
        };
        let alias = component.aliases.get(alias_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports table alias index outside the alias space".into(),
            )
        })?;
        let (instance_idx, name_id) = match alias {
            Alias::CoreInstanceExport {
                sort,
                instance,
                name,
            } => {
                if !matches!(sort, SortTag::CoreTable) {
                    return Err(RuntimeError::Unsupported(
                        "bag-of-exports table alias is not a core-table alias".into(),
                    ));
                }
                (*instance, *name)
            }
            _ => {
                return Err(RuntimeError::Unsupported(
                    "bag-of-exports table alias is not a core-instance-export alias at M11".into(),
                ));
            }
        };
        let src = core_instances.get(instance_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports table alias references an unknown core instance".into(),
            )
        })?;
        let export_name = component.strings.get(name_id).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports table alias name missing from the string table".into(),
            )
        })?;
        match src {
            RuntimeCoreInstance::Engine(inst) => self
                .engine
                .instance_export_table(*inst, export_name)?
                .ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "core instance is missing the table export '{export_name}' referenced \
                         by a bag-of-exports"
                    )))
                }),
            RuntimeCoreInstance::Inline(inline) => {
                inline.tables.get(export_name).copied().ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "inline core instance has no table export '{export_name}'"
                    )))
                })
            }
        }
    }

    /// Resolve a core-global into a `GlobalHandle`, mirroring
    /// `resolve_core_mem` / `resolve_core_table`.
    fn resolve_core_global(
        &mut self,
        component: &Component,
        core_global: CoreGlobalIdx,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<GlobalHandle, RuntimeError> {
        let entry = component
            .core_globals
            .get(core_global.0 as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported(
                    "bag-of-exports global references a core-global index outside the \
                     core-global space"
                        .into(),
                )
            })?;
        let Origin::Alias(alias_idx) = entry.origin else {
            return Err(RuntimeError::Unsupported(
                "bag-of-exports global origin is not a core-instance-export alias at M11".into(),
            ));
        };
        let alias = component.aliases.get(alias_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports global alias index outside the alias space".into(),
            )
        })?;
        let (instance_idx, name_id) = match alias {
            Alias::CoreInstanceExport {
                sort,
                instance,
                name,
            } => {
                if !matches!(sort, SortTag::CoreGlobal) {
                    return Err(RuntimeError::Unsupported(
                        "bag-of-exports global alias is not a core-global alias".into(),
                    ));
                }
                (*instance, *name)
            }
            _ => {
                return Err(RuntimeError::Unsupported(
                    "bag-of-exports global alias is not a core-instance-export alias at M11".into(),
                ));
            }
        };
        let src = core_instances.get(instance_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports global alias references an unknown core instance".into(),
            )
        })?;
        let export_name = component.strings.get(name_id).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports global alias name missing from the string table".into(),
            )
        })?;
        match src {
            RuntimeCoreInstance::Engine(inst) => self
                .engine
                .instance_export_global(*inst, export_name)?
                .ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "core instance is missing the global export '{export_name}' referenced \
                         by a bag-of-exports"
                    )))
                }),
            RuntimeCoreInstance::Inline(inline) => {
                inline.globals.get(export_name).copied().ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "inline core instance has no global export '{export_name}'"
                    )))
                })
            }
        }
    }

    /// Resolve a canon-opt bag into runtime handles.
    ///
    /// Rejects async / callback / always-task-return opts up front —
    /// those are deferred features that would silently misbehave if
    /// we forwarded them. Also rejects the "memory required but no
    /// realloc" case — every M4 write path that needs memory also
    /// needs an allocator, so we surface that at bind time rather
    /// than crashing on the first string.
    fn resolve_canon_opts(
        &mut self,
        component: &Component,
        opts: &CanonOpts,
        core_instances: &[RuntimeCoreInstance],
        func_ty: &FuncType,
        component_for_layout: &Component,
    ) -> Result<ResolvedCanonOpts, RuntimeError> {
        // M12c (2026-07-26): relax `opts.async_` and
        // `opts.always_task_return` for the same-task synchronous case.
        // Both bits are accepted at bind time — the lift/lower still
        // takes the standard scalar/aggregate marshalling path; if the
        // guest body invokes `task.return`, the value ends up in
        // `TaskState.return_value` (see
        // `Runtime::synthesize_task_return_trampoline`) and the host-
        // facing caller pulls it via
        // `RuntimeInstance::take_task_return`.
        //
        // M12e-beta.2 (2026-07-26): also relax `opts.callback`. The
        // callback opt names a core func the runtime will invoke when
        // the lifted async task completes; beta.2 resolves the handle
        // at bind time and exposes it to the host caller via
        // [`RuntimeInstance::invoke_lift_callback`] so a scheduler-
        // aware embedder can wire it to `spawn_with_callback`'s
        // on-complete hook. Fully-automatic invocation from the
        // scheduler's completion path is deferred to a follow-up
        // (needs an engine-handle capture the current callback
        // surface doesn't thread — see the beta.2 docs).
        let callback = match opts.callback {
            Some(cb_idx) => Some(self.resolve_core_func(component, cb_idx, core_instances)?),
            None => None,
        };

        let memory = match opts.memory {
            Some(idx) => Some(self.resolve_core_mem(component, idx, core_instances)?),
            None => None,
        };
        let realloc = match opts.realloc {
            Some(idx) => Some(self.resolve_core_func(component, idx, core_instances)?),
            None => None,
        };
        let post_return = match opts.post_return {
            Some(idx) => Some(self.resolve_core_func(component, idx, core_instances)?),
            None => None,
        };

        // M3 review P0 #6: a scalar-only signature whose flat-param
        // count exceeds `MAX_FLAT_PARAMS` also spills to memory (the
        // spec's "indirect params" convention). We surface that with a
        // dedicated diagnostic so the caller sees "scalar signature
        // exceeds the flat cap" rather than the generic
        // aggregate-flavoured error — otherwise a well-formed guest
        // with 17 scalar params and no memory opts produces an
        // opaque wasmtime signature mismatch further down.
        let params_flat_count = {
            let mut n = 0usize;
            for (_, vt) in &func_ty.params {
                n += marshal::flatten_vt(component_for_layout, vt)?.len();
            }
            n
        };
        let scalars_only = func_ty
            .params
            .iter()
            .all(|(_, vt)| matches!(vt, ValType::Prim(p) if is_scalar_prim(*p)))
            && func_ty
                .result
                .as_ref()
                .is_none_or(|vt| matches!(vt, ValType::Prim(p) if is_scalar_prim(*p)));
        if scalars_only
            && params_flat_count > wasmcm_canonical::MAX_FLAT_PARAMS
            && (memory.is_none() || realloc.is_none())
        {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "canon lift's scalar signature exceeds the flat-param cap ({params_flat_count} \
                 flat slots > MAX_FLAT_PARAMS={cap}) — the spec requires memory-mode \
                 marshalling but no (memory)/(realloc) canon opts were declared",
                cap = wasmcm_canonical::MAX_FLAT_PARAMS,
            )));
        }

        // Bind-time canonical-opt sufficiency check. Split into
        // memory-vs-realloc because the two live-load into guest
        // memory on different sides of the call:
        //
        // - `(memory M)` is required whenever ANY param OR result
        //   needs memory-mode marshalling (host must read/write guest
        //   bytes at all).
        // - `(realloc R)` is only required when a PARAM needs host-
        //   allocated space in guest memory — the host writes the
        //   params tuple in via realloc. For memory-mode RESULTS the
        //   guest allocates its own buffer and hands the host a
        //   pointer; `post-return` releases it. No host realloc needed
        //   on the results-only path — that's the wit-bindgen shape
        //   `() -> string` with `(memory M) string-encoding=E
        //   (post-return N)` and no realloc.
        let needs_memory = func_signature_needs_memory(component_for_layout, func_ty)?;
        if needs_memory && memory.is_none() {
            return Err(RuntimeError::Unsupported(
                "canon lift declares aggregate/string/list params or results but does not \
                 supply a (memory) canon opt"
                    .into(),
            ));
        }
        let needs_realloc = func_params_need_realloc(component_for_layout, func_ty)?;
        if needs_realloc && realloc.is_none() {
            return Err(RuntimeError::Unsupported(
                "canon lift's params require host-allocated storage in guest memory \
                 (aggregate/string/list param, or params spill past the flat cap) but \
                 no (realloc) canon opt was declared"
                    .into(),
            ));
        }

        Ok(ResolvedCanonOpts {
            memory,
            realloc,
            post_return,
            string_encoding: opts.string_encoding,
            callback,
            // M12c call-export follow-up: capture the two bits that
            // signal an async lift. `call_export_core` uses this flag
            // to branch into the async dispatch loop. Both bits are
            // accepted at bind time (M12c relaxation above) but only
            // the async lift path knows how to marshal the packed
            // status word the guest returns.
            async_lift: opts.async_ || opts.always_task_return,
        })
    }
}





/// A pending post-return debt tracked on [`RuntimeInstance`].
///
/// Populated by [`RuntimeInstance::call_export_no_auto_post_return`]
/// when the just-invoked export declared a `post-return` opt. Cleared
/// by [`RuntimeInstance::consume_result_and_post_return`] (which
/// invokes the post-return with the stashed flat values) or by the
/// automatic path inside [`RuntimeInstance::call_export`].
///
/// Per `CanonicalABI.md` §Canonical Post-Return, the post-return func
/// receives the *same* flat core values the lift returned — for a
/// memory-mode return that's a single `i32` pointer, so the guest can
/// free the region it realloc'd for the caller.
#[derive(Debug, Clone)]
pub struct PendingPostReturn {
    /// Name of the export the debt was raised by.
    pub export_name: String,
    /// The `post-return` func handle to call to discharge the debt.
    pub post_return_func: FuncHandle,
    /// The flat result values from the lift, forwarded to the
    /// post-return call verbatim.
    pub flat_result_values: Vec<Value>,
}


/// nm3 (F2 landing): callback type for the "guest dropped an imported
/// resource" observer surface. Fires from
/// [`Runtime::synthesize_resource_drop_trampoline`] after a successful
/// [`CanonResourceRegistry::drop_own_by`] with the freed
/// [`ResourceHandle`] as its sole argument. Fire-and-forget — the
/// trampoline never awaits, inspects, or propagates the observer's
/// return; a panicking observer will still trap the guest call, but
/// a merely-throwing host callback the observer wraps is the caller's
/// responsibility to isolate.
///
/// Kept as `Arc<dyn Fn(..)>` (not `Box<dyn FnOnce(..)>`) so the
/// observer map can hand out clones under a very short lock and the
/// actual invocation happens outside the lock — see the fire site
/// for the two-phase pattern that keeps the shared-registry lock
/// contention story consistent with every other trampoline.
pub type ImportedResourceDropObserver =
    Arc<dyn Fn(ResourceHandle) + Send + Sync + 'static>;

/// nm3 (F2 landing): shared map of registered observers, keyed by the
/// stable [`ResourceId`] the runtime already speaks internally.
/// Populated via
/// [`RuntimeInstance::set_imported_resource_drop_observer`]; captured
/// by the drop trampoline via [`Arc::clone`] at synth time so
/// registrations racing with an in-flight drop still land before the
/// next drop fires. Kept behind [`nospin::Mutex`] to match the
/// `#![no_std]` synchronisation used elsewhere in this crate.
pub(crate) type ImportedDropObservers =
    Arc<nospin::Mutex<BTreeMap<ResourceId, ImportedResourceDropObserver>>>;

/// Per-instance resource-side context passed into synth functions,
/// trampolines, and marshalling walkers.
///
/// Bundles the (potentially parent-shared) [`SharedResourceRegistry`]
/// with this instance's own `TypeIdx` → [`ResourceId`] map. See
/// [`ParentInstantiationContext`] for the parent/nested sharing story:
///
/// - `registry` is `Arc::clone`d from the parent when a nested
///   composition shares tables (wit-bindgen 0.60 shim-component case),
///   so `resource.new` in either side writes to the same tables.
/// - `type_idx_to_id` is per-instance so shim / outer TypeIdx spaces
///   are structurally isolated. Pre Session-14 the map lived on the
///   shared registry and a nested's TypeIdx entry could silently
///   overwrite the outer's under the same key. That collision cannot
///   occur here — a lookup uses the caller's own map.
///
/// Cheap to clone (two `Arc::clone`s). Trampoline closures capture a
/// clone; per-call marshalling paths borrow `&InstanceResources`.
///
/// [`Debug`] is a hand-rolled impl (rather than a `derive`) because
/// the nm3-landing `imported_drop_observers` field holds
/// `dyn Fn(..)` closures that do not themselves implement Debug.
#[derive(Clone)]
pub(crate) struct InstanceResources {
    /// The shared registry — tables, error-contexts, futures,
    /// streams, waitable-sets, owner. See [`CanonResourceRegistry`]
    /// for the lock discipline.
    pub(crate) registry: SharedResourceRegistry,
    /// nm3 (F2 landing): host-registered per-resource observers fired
    /// from the canon-resource-drop trampoline when a successful drop
    /// reclaims a slot. Keyed by [`ResourceId`] so a caller with the
    /// stable id (typically minted for an *imported* resource type)
    /// can register a Rust closure to notify a JS driver / other
    /// host-side machinery — the "guest dropped an imported resource"
    /// callback the F2-era `dropDispatchers` seam in
    /// `@wasmos/runtime-guest-bridge` was scaffolded against but the
    /// runtime had no way to reach until this landing. See
    /// [`RuntimeInstance::set_imported_resource_drop_observer`] for
    /// the registration surface and
    /// [`Self::synthesize_resource_drop_trampoline`] for the fire
    /// site.
    ///
    /// `Arc<Mutex<..>>` because the observers map is captured by the
    /// synthesised drop trampoline (a `HostFuncCallback` closure) at
    /// instantiate time via [`Arc::clone`]. Registrations happen
    /// AFTER the trampoline is built (a caller wires observers up
    /// from a JS driver after `driver.instantiateWithImports`
    /// returns) — the shared map lets late registrations reach the
    /// already-live trampoline. Kept behind [`nospin::Mutex`] to
    /// match the rest of this crate's `#![no_std]` synchronisation
    /// story.
    pub(crate) imported_drop_observers: ImportedDropObservers,
    /// §16.9.1: this instance's own [`InstanceOwner`] — the ordinal
    /// minted by [`Runtime::mint_instance_owner`] at build time.
    /// Distinct from the shared registry's `owner` field, which
    /// tracks whichever instance FIRST populated the registry (the
    /// outer, under wac-plug composition).
    ///
    /// The canon-resource drop trampoline
    /// ([`Self::synthesize_resource_drop_trampoline`]) captures this
    /// owner and passes it as the drop's `caller` argument so a
    /// satisfier's guest-side `[resource-drop]T` on a resource it
    /// itself minted resolves against the correct owner even when
    /// the shared registry's own `owner` names the outer. Without
    /// this the wac-plug crossing hit
    /// [`ResourceError::WrongOwner`] on every guest-side drop of a
    /// self-minted resource — the M16.9.1 second-order trap once the
    /// handle-on-wire dialect switch closed the resource.rep gap.
    pub(crate) owner: wasmcm_resources::InstanceOwner,
    /// This instance's own `TypeIdx` → [`ResourceId`] map. Built once
    /// at [`Runtime::instantiate_with_ref_imports`] time by
    /// [`build_resource_id_index`], immutable thereafter. `Arc`-shared
    /// so closures can capture without cloning the map contents.
    pub(crate) type_idx_to_id: Arc<BTreeMap<u32, ResourceId>>,
    /// §16.9.1 (M16 wasi:nn wac-plug crossing fix): the set of
    /// [`ResourceId`]s whose defining component imports
    /// `[resource-rep]T` — i.e. the wit-bindgen 0.44+ "standard
    /// Canonical-ABI" dialect where the wire is the opaque handle-
    /// index the guest re-hands to `canon.resource.rep` to reach the
    /// rep pointer. The complement (types with `[resource-new]` but
    /// no `[resource-rep]`) is the wit-bindgen 0.36 "rep-on-wire"
    /// dialect wasi-p2-filesystem uses.
    ///
    /// Populated at instance build time by iterating `component.canon`
    /// for `Canon::ResourceRep(t)` entries and resolving each `t` to
    /// its `ResourceId` via the fresh `type_idx_to_id` map.
    ///
    /// Consumed by [`crate::marshal::ResourceCtx::wire_of`] /
    /// [`crate::marshal::ResourceCtx::wire_of_by_id`] and by
    /// [`Self::synthesize_resource_new_trampoline`] to pick the wire
    /// convention. Dialect 1 (rep-on-wire) is the a55c9e4 default;
    /// dialect 2 (handle-on-wire) is the wac-plug crossing case where
    /// a sibling nested component's `[resource-rep]T` closes the
    /// round-trip on the same wire the smoke consumer re-emits. Under
    /// dialect 1 with a wit-bindgen 0.44 consumer the consumer's
    /// `_resource_rep(handle=rep)` trampoline call unpacks the rep
    /// value as a handle-index and reads a nonexistent slot — that is
    /// the M16.9 trap ("resource slot 45872 out of bounds").
    pub(crate) types_with_rep_import: Arc<BTreeSet<ResourceId>>,
}

impl core::fmt::Debug for InstanceResources {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // `imported_drop_observers` reports its length rather than
        // its contents — a `dyn Fn` is not Debug.
        let observer_count = self.imported_drop_observers.try_lock().map_or(0, |m| m.len());
        f.debug_struct("InstanceResources")
            .field("registry", &self.registry)
            .field("owner", &self.owner)
            .field("type_idx_to_id", &self.type_idx_to_id)
            .field("types_with_rep_import", &self.types_with_rep_import)
            .field("imported_drop_observers", &observer_count)
            .finish()
    }
}

impl InstanceResources {
    /// Resolve a component-level [`TypeIdx`] to the [`ResourceId`] of
    /// the resource type it names via this instance's own map.
    ///
    /// The failure surface preserves the pre-Session-14 shape:
    /// [`RuntimeError::UnknownResourceType`] with the offending
    /// `TypeIdx`, so tests and diagnostics continue to see the
    /// caller-facing type name rather than an internal id.
    pub(crate) fn resource_id(&self, type_idx: TypeIdx) -> Result<ResourceId, RuntimeError> {
        self.type_idx_to_id
            .get(&type_idx.0)
            .copied()
            .ok_or(RuntimeError::UnknownResourceType { type_idx })
    }

    /// §16.9.1: does the resource with this [`ResourceId`] use the
    /// wit-bindgen 0.44+ "handle-on-wire" dialect? See
    /// [`Self::types_with_rep_import`] for the two-dialect story.
    ///
    /// Returns `false` for imported resources (they're conduit-only
    /// and their dialect is determined by whichever component defines
    /// the type — this instance's `types_with_rep_import` only
    /// enumerates resources whose defining component IS this
    /// instance's component).
    pub(crate) fn is_handle_on_wire_dialect(&self, id: ResourceId) -> bool {
        self.types_with_rep_import.contains(&id)
    }
}


/// Return shape of [`RuntimeInstance::call_export_core`]. First

/// M7 / Wall 5: given a nested-component instantiate arg whose target
/// is an index into one of the outer component's sort spaces, walk
/// back to a [`RefImportSource`] the target component's declared
/// import can consume.
///
/// Recognised shapes:
///
/// - `SortIdx::Func(FuncIdx)` with `Origin::Alias(...)` — the alias
///   must be `Alias::InstanceExport { sort: Func, instance, name }`.
///   The `instance` ordinal names a component-level instance which
///   must map back to a nested-component instantiate we already
///   materialised in `nested_instances`. Returned as
///   [`RefImportSource::Instance`].
/// - `SortIdx::Func(FuncIdx)` with `Origin::Canon(canon_ordinal)` —
///   the outer applied a `canon lift` (typically to expose a main-
///   module core-func at component level) and now passes that
///   component-func into a nested component's instantiation.
///   wit-bindgen 0.36's shim-component pattern relies on this shape:
///   the shim declares `import-func-<name>: func` and simply re-
///   exports it under an interface-conventional name.
///
///   The runtime satisfies this import with a [`RefImportSource::HostCallback`]
///   whose dispatch traps if invoked. The shim-component pattern
///   never invokes the passed-in func at instantiate time (it just
///   re-exports it), so the trap only ever fires if a later call path
///   drives the shim's exported func through this stub — which is
///   itself a wire not yet closed. The diagnostic pins the ordinal
///   so the eventual wire (Wall N+1) knows exactly what to route.
/// - `SortIdx::Instance(InstanceIdx)` with `Origin::Definition(k)` —
///   resolves to `nested_instances[k]` directly. Returned as
///   [`RefImportSource::Instance`].
///
/// Any other shape (canon lower on the func-space side, outer aliases,
/// funcs sourced from imports, ...) surfaces as
/// [`RuntimeError::Unsupported`] with a diagnostic that pinpoints the
/// offending sort / origin combination.
#[allow(clippy::too_many_lines)]
fn resolve_component_arg_source<'a>(
    outer: &Component,
    target: SortIdx,
    nested_instances: &'a [RuntimeInstance],
    outer_imports: &BTreeMap<String, RefImportSource<'a>>,
    // Wall 11: pre-resolved FuncHandles for canon-lift args, keyed by
    // canon ordinal. Populated by the caller (which owns `&mut self`
    // and can resolve core-func targets); this free function consults
    // the map without needing engine access. When the entry is
    // present, the arg is satisfied by a direct callable — the
    // canon-lift's core-func handle plus the func type; when absent
    // (either because the caller could not resolve or because the M4
    // Wall-5 test fixtures deliberately do not materialise a core
    // func), we fall back to the trapping HostCallback stub.
    //
    // The third tuple element carries the resolved canon opts when
    // available. `None` means the outer's canon-lift used
    // memory-mode-required signatures without declaring the necessary
    // opts (or the fixture didn't materialise them at all); the shim's
    // subsequent [`try_bind_imported_func_export`] handles either case,
    // recording only the sandwich-facing handle when `canon_opts` is
    // `None`.
    canon_lift_arg_handles: &BTreeMap<
        u32,
        (
            FuncHandle,
            FuncType,
            Option<ResolvedCanonOpts>,
            Option<alloc::string::String>,
        ),
    >,
) -> Result<RefImportSource<'a>, RuntimeError> {
    match target {
        SortIdx::Func(func_idx) => {
            let entry = outer.funcs.get(func_idx.0 as usize).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "component-instantiate arg targets func #{fx} which is outside the outer \
                     func space",
                    fx = func_idx.0,
                ))
            })?;
            match entry.origin {
                Origin::Alias(alias_idx) => {
                    let inst = resolve_alias_func_arg_to_nested_instance(
                        outer,
                        alias_idx,
                        nested_instances,
                    )?;
                    Ok(RefImportSource::Instance(inst))
                }
                Origin::Canon(canon_ordinal) => {
                    // Wall 11: prefer the pre-resolved FuncHandle when
                    // the caller was able to walk the canon-lift's
                    // core-func target. On miss (e.g. the M4 Wall-5
                    // fixture that does not materialise a core func),
                    // fall back to the trapping HostCallback stub so
                    // the pre-Wall-11 fixture-shape wire stays intact.
                    if let Some((handle, func_ty, canon_opts, canon_opts_err)) =
                        canon_lift_arg_handles.get(&canon_ordinal)
                    {
                        Ok(RefImportSource::Func {
                            handle: *handle,
                            func_ty: func_ty.clone(),
                            canon_opts: *canon_opts,
                            canon_opts_err: canon_opts_err.clone(),
                        })
                    } else {
                        canon_lift_arg_host_callback(outer, func_idx.0, canon_ordinal)
                    }
                }
                other => Err(RuntimeError::Unsupported(alloc::format!(
                    "component-instantiate arg targets outer func #{fx} whose origin is \
                     {other:?} — only Alias (sibling nested-instance projection) and Canon \
                     (canon-lift arg, Wall 5) are wired",
                    fx = func_idx.0,
                ))),
            }
        }
        SortIdx::Instance(instance_idx) => {
            // Wall 10a: instance-space arg source resolution now covers
            // three origins — the M7 classic Definition, Import (route
            // through the outer's own import-satisfaction map), and
            // Alias into a sibling-instance's instance-typed export.
            let entry = outer
                .instances_by_idx
                .get(instance_idx.0 as usize)
                .ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "component-instantiate arg targets instance-space ordinal \
                         #{ord} which is outside component.instances_by_idx",
                        ord = instance_idx.0,
                    ))
                })?;
            match entry.origin {
                Origin::Definition(k) => {
                    let inst = nested_instances.get(k as usize).ok_or_else(|| {
                        RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg targets nested instance #{k} which \
                             was not yet materialised (wire-order dependency violation)"
                        ))
                    })?;
                    Ok(RefImportSource::Instance(inst))
                }
                Origin::Import(import_ordinal) => {
                    let imp = outer.imports.get(import_ordinal as usize).ok_or_else(|| {
                        RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg targets instance-space ordinal \
                                 #{ord} with Origin::Import({import_ordinal}) but the \
                                 import ordinal is outside component.imports",
                            ord = instance_idx.0,
                        ))
                    })?;
                    let import_name = imp.name.name.as_ref();
                    let src = outer_imports.get(import_name).ok_or_else(|| {
                        RuntimeError::UnsatisfiedImport {
                            name: import_name.into(),
                        }
                    })?;
                    Ok(clone_ref_import_source(src))
                }
                Origin::Alias(alias_idx) => {
                    let alias = outer.aliases.get(alias_idx as usize).ok_or_else(|| {
                        RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg targets instance-space ordinal \
                             #{ord} with Origin::Alias({alias_idx}) but the alias ordinal \
                             is outside component.aliases",
                            ord = instance_idx.0,
                        ))
                    })?;
                    let Alias::InstanceExport {
                        sort,
                        instance,
                        name,
                    } = alias
                    else {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg's instance alias must be \
                             `alias export instance` — got {alias:?}"
                        )));
                    };
                    if !matches!(sort, SortTag::Instance) {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg's instance alias projects sort \
                             {sort:?} — expected Instance"
                        )));
                    }
                    let source_nested_idx =
                        resolve_instance_ordinal_to_nested_idx(outer, *instance)?;
                    let source_inst = nested_instances.get(source_nested_idx).ok_or_else(|| {
                        RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg targets instance-space ordinal \
                                 #{ord} via alias projecting sibling nested instance \
                                 #{source_nested_idx} which was not yet materialised",
                            ord = instance_idx.0,
                        ))
                    })?;
                    let export_name = outer.strings.get(*name).ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "component-instantiate arg's instance alias name missing \
                             from the string table"
                                .into(),
                        )
                    })?;
                    let binding = source_inst.exports.get(export_name).ok_or_else(|| {
                        RuntimeError::ImportedExportMissing {
                            import_name: "instance-space arg via alias projection".into(),
                            export_name: export_name.into(),
                        }
                    })?;
                    let ExportBindingKind::Instance(inst_bind) = &binding.kind else {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg's instance alias projects export \
                             '{export_name}' from sibling nested instance \
                             #{source_nested_idx} whose binding kind is not \
                             instance-typed — cannot re-wire as an instance arg",
                        )));
                    };
                    let projected = source_inst
                        .nested_instances
                        .get(inst_bind.nested_idx)
                        .ok_or_else(|| {
                            RuntimeError::Unsupported(alloc::format!(
                                "component-instantiate arg's instance alias projects \
                                 export '{export_name}' whose bound nested_idx \
                                 #{nested_idx} is outside the source instance's own \
                                 nested_instances",
                                nested_idx = inst_bind.nested_idx,
                            ))
                        })?;
                    // Wall 4 (M7 alias follow-through, layered shim
                    // composition): `inst_bind.projection` records the
                    // chain of interface-export names the alias must
                    // walk *inside* the resolved nested instance to
                    // reach the ultimate sub-instance. The classic
                    // Wall-3 shape has an empty projection so the
                    // arg is simply the nested instance itself; the
                    // wac-composed multi-shim shape (a wasi-rs big shim
                    // hosting per-interface sub-shims via
                    // `instantiate ...` + `export ... (instance ...)`)
                    // produces a non-empty projection that must be
                    // applied before handing the source out — otherwise
                    // downstream lookups (e.g. Wall 11's Instance-arm
                    // in `synthesize_canon_lower_func`) see the wrong
                    // shim level and fail to find the projected func.
                    let deep_projected =
                        project_through_instance_chain(projected, &inst_bind.projection)?;
                    Ok(RefImportSource::Instance(deep_projected))
                }
                other => Err(RuntimeError::Unsupported(alloc::format!(
                    "component-instantiate arg targets instance-space ordinal \
                     #{ord} whose origin is {other:?} — only Definition, Import \
                     (Wall 10a) and Alias (Wall 10a) are wired",
                    ord = instance_idx.0,
                ))),
            }
        }
        SortIdx::Type(type_idx) => {
            // Wall 6: wit-bindgen 0.36's shim-component pattern
            // includes type args alongside func args, e.g.
            // `(with "import-type-pollable" (type $pollable))`. Walk
            // the outer's type-space to confirm the ordinal is in
            // bounds and pass the TypeIdx through — the nested
            // component's declared import (which must itself be
            // `ExternType::Type(_)` — enforced by validate_ref_imports)
            // consumes it as an opaque handle. No subtype check
            // against the declared TypeBound is performed here; that
            // arm is orthogonal to closing the instantiation walk.
            if outer.types_by_idx.get(type_idx.0 as usize).is_none() {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "component-instantiate arg targets type #{tix} which is outside the outer \
                     type space",
                    tix = type_idx.0,
                )));
            }
            // The ordinal is authoritative in the *outer's* type
            // space. Carry the space's length so the eventual
            // `validate_ref_imports` on the nested component can
            // bounds-check against the producer's space rather than
            // the nested consumer's unrelated `types_by_idx`.
            Ok(RefImportSource::Type {
                type_idx,
                enclosing_type_space_len: outer.types_by_idx.len(),
            })
        }
        _ => Err(RuntimeError::Unsupported(alloc::format!(
            "component-instantiate arg targets sort {target:?} — only Func / Instance / Type \
             are wired at M7"
        ))),
    }
}

/// Walk an `Alias::InstanceExport { sort: Func, ... }` component-arg
/// entry back to the sibling nested [`RuntimeInstance`] the projected
/// func came from. Extracted so the alias branch of
/// [`resolve_component_arg_source`] can share the walk with a later
/// caller if one appears.
fn resolve_alias_func_arg_to_nested_instance<'a>(
    outer: &Component,
    alias_idx: u32,
    nested_instances: &'a [RuntimeInstance],
) -> Result<&'a RuntimeInstance, RuntimeError> {
    let alias = outer.aliases.get(alias_idx as usize).ok_or_else(|| {
        RuntimeError::Unsupported(
            "component-instantiate arg's func alias index is outside the alias space".into(),
        )
    })?;
    let (sort, instance) = match alias {
        Alias::InstanceExport { sort, instance, .. } => (*sort, *instance),
        _ => {
            return Err(RuntimeError::Unsupported(
                "component-instantiate arg's func alias is not an \
                 `alias export instance` projection"
                    .into(),
            ));
        }
    };
    if !matches!(sort, SortTag::Func) {
        return Err(RuntimeError::Unsupported(alloc::format!(
            "component-instantiate arg's func alias projects sort {sort:?} — expected Func"
        )));
    }
    let nested_idx = resolve_instance_ordinal_to_nested_idx(outer, instance)?;
    nested_instances.get(nested_idx).ok_or_else(|| {
        RuntimeError::Unsupported(alloc::format!(
            "component-instantiate arg targets nested instance #{nested_idx} which was \
             not yet materialised (wire-order dependency violation)"
        ))
    })
}

/// Wall 5: build a [`RefImportSource::HostCallback`] stub that
/// satisfies a nested-component's func-typed import when the outer
/// component passes in a canon-lifted func (`funcs[K].origin =
/// Origin::Canon(_)` pointing at a `Canon::Lift`).
///
/// The dispatch traps with a wire-clean diagnostic if invoked — every
/// wit-bindgen 0.36 shim-component seen so far re-exports the passed
/// func without calling it during instantiation, so a real invocation
/// only reaches this stub if a later call path drives the shim's
/// export through the arg. Wiring that call path is a separate wall.
fn canon_lift_arg_host_callback<'a>(
    outer: &Component,
    func_idx: u32,
    canon_ordinal: u32,
) -> Result<RefImportSource<'a>, RuntimeError> {
    let canon_entry = outer.canon.get(canon_ordinal as usize).ok_or_else(|| {
        RuntimeError::Unsupported(alloc::format!(
            "component-instantiate arg targets outer func #{func_idx} whose Origin::Canon \
             ordinal #{canon_ordinal} is outside the canon space",
        ))
    })?;
    match canon_entry {
        Canon::Lift { .. } => {}
        _ => {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "component-instantiate arg targets outer func #{func_idx} whose canon \
                 ordinal #{canon_ordinal} is not a `canon lift` entry — only Lift is a \
                 legal producer of a component-level func (Lower / Resource* / Deferred \
                 belong to the core-func or resource spaces)"
            )));
        }
    }
    let diag_owned = alloc::format!(
        "canon-lift arg wire not yet materialised: outer func #{func_idx} (canon-lift \
         ordinal #{canon_ordinal}) was accepted at instantiate time as a stub \
         HostCallback so the shim-component pattern re-exports it cleanly, but the \
         actual invocation path through the canon-lift's core-func target is Wall N+1"
    );
    let dispatch: HostCallbackDispatch = alloc::sync::Arc::new(
        move |_func_idx_in_iface: u32,
              _args: &[ComponentValue]|
              -> Result<Vec<ComponentValue>, RuntimeError> {
            Err(RuntimeError::Unsupported(diag_owned.clone()))
        },
    );
    Ok(RefImportSource::HostCallback {
        provider_id: HostProviderId(u32::MAX),
        num_funcs: 1,
        dispatch,
        memory: None,
        // Wall 11: this stub is not backed by a wire-declared
        // provider interface — the canon-lift-arg is a single func
        // handed directly through the sandwich, so subset/full
        // translation does not apply. Empty list disables the
        // translation path in `synthesize_canon_lower_func`.
        provider_func_names: alloc::sync::Arc::new(Vec::new()),
    })
}

/// Wall 10a helper — non-consuming clone of a [`RefImportSource`].
///
/// [`RefImportSource::Instance`] wraps a `&'a RuntimeInstance` which is
/// `Copy`; [`RefImportSource::HostCallback`] wraps an `Arc`-backed
/// dispatcher which clones cheaply; [`RefImportSource::Type`] wraps a
/// `TypeIdx` which is `Copy`. Used when the outer's own import table
/// backs a nested-component instantiate arg (Origin::Import routing
/// under composition).
fn clone_ref_import_source<'a>(src: &RefImportSource<'a>) -> RefImportSource<'a> {
    match src {
        RefImportSource::Instance(inst) => RefImportSource::Instance(inst),
        RefImportSource::HostCallback {
            provider_id,
            num_funcs,
            dispatch,
            memory,
            provider_func_names,
        } => RefImportSource::HostCallback {
            provider_id: *provider_id,
            num_funcs: *num_funcs,
            dispatch: alloc::sync::Arc::clone(dispatch),
            memory: memory.clone(),
            provider_func_names: alloc::sync::Arc::clone(provider_func_names),
        },
        RefImportSource::Type {
            type_idx,
            enclosing_type_space_len,
        } => RefImportSource::Type {
            type_idx: *type_idx,
            enclosing_type_space_len: *enclosing_type_space_len,
        },
        RefImportSource::Func {
            handle,
            func_ty,
            canon_opts,
            canon_opts_err,
        } => RefImportSource::Func {
            handle: *handle,
            func_ty: func_ty.clone(),
            canon_opts: *canon_opts,
            canon_opts_err: canon_opts_err.clone(),
        },
    }
}

/// Wall 3 (M7 alias-space follow-through): the outer component's
/// instance-space may address a nested instance either directly (a
/// definition slot) or via one or more `alias export instance` hops
/// through a sibling nested instance's own instance-typed exports.
/// [`NestedInstancePath`] carries both shapes uniformly: a
/// [`Self::nested_idx`] into the outer's own
/// [`RuntimeInstance::nested_instances`] plus a [`Self::projection`]
/// chain of interface-export names to follow *inside* that sibling to
/// reach the ultimately-projected instance.
///
/// An empty projection means the ordinal resolved to a direct
/// definition slot — the classic pre-Wall-3 shape.
#[derive(Debug, Clone)]
struct NestedInstancePath {
    /// Slot in the outer's [`RuntimeInstance::nested_instances`]. When
    /// [`Self::projection`] is empty this is the ordinal of the
    /// aliased-through target; when non-empty this is the ordinal of
    /// the sibling that roots the projection chain.
    nested_idx: usize,
    /// Chain of interface-export names to follow through
    /// instance-typed exports on `nested_instances[nested_idx]`. The
    /// first name is projected first; each subsequent name is projected
    /// off the previous step's resolved sub-instance. Empty for direct
    /// (non-aliased) resolution.
    projection: Vec<String>,
}

/// Translate a raw ordinal into `Component::instances_by_idx` to the
/// matching position in `RuntimeInstance::nested_instances`, following
/// `alias export instance` hops when the ordinal was introduced by an
/// alias entry (Wall 3, M7 follow-through).
///
/// A component-instance-space entry with `Origin::Definition(k)` maps
/// directly to `nested_instances[k]`. A slot with `Origin::Alias(k)`
/// whose alias is `Alias::InstanceExport { sort: Instance, instance,
/// name }` recursively resolves `instance` and appends `name` to the
/// projection chain (the sibling's instance-typed export the alias
/// picks out). Other origins — including outer-alias forms and non-
/// `Instance` sort tags — surface as [`RuntimeError::Unsupported`].
fn resolve_instance_ordinal_to_nested_path(
    outer: &Component,
    instance_ordinal: u32,
) -> Result<NestedInstancePath, RuntimeError> {
    let entry = outer
        .instances_by_idx
        .get(instance_ordinal as usize)
        .ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "instance-space ordinal #{instance_ordinal} is outside \
                 component.instances_by_idx"
            ))
        })?;
    match entry.origin {
        Origin::Definition(k) => Ok(NestedInstancePath {
            nested_idx: k as usize,
            projection: Vec::new(),
        }),
        Origin::Alias(alias_idx) => {
            let alias = outer.aliases.get(alias_idx as usize).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "instance-space ordinal #{instance_ordinal} has Origin::Alias({alias_idx}) \
                     but the alias ordinal is outside component.aliases"
                ))
            })?;
            let (sort, inner_instance, name_id) = match alias {
                Alias::InstanceExport {
                    sort,
                    instance,
                    name,
                } => (*sort, *instance, *name),
                Alias::CoreInstanceExport { .. } => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "instance-space ordinal #{instance_ordinal} aliases through a \
                         `core-instance` export — a component-level instance can only be \
                         introduced by `alias export instance` on a component instance"
                    )));
                }
                Alias::Outer { .. } => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "instance-space ordinal #{instance_ordinal} aliases through `alias \
                         outer` — outer-alias projection of a component instance is not wired \
                         at M7 (only `alias export instance` chains through sibling nested \
                         instances are handled)"
                    )));
                }
            };
            if !matches!(sort, SortTag::Instance) {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "instance-space ordinal #{instance_ordinal}'s `alias export instance` \
                     projects sort {sort:?} — expected Instance"
                )));
            }
            let name_str = outer.strings.get(name_id).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "instance-space ordinal #{instance_ordinal} aliases a projection whose \
                     name is missing from the string table"
                ))
            })?;
            let mut inner = resolve_instance_ordinal_to_nested_path(outer, inner_instance)?;
            inner.projection.push(name_str.into());
            Ok(inner)
        }
        other => Err(RuntimeError::Unsupported(alloc::format!(
            "instance-space ordinal #{instance_ordinal} has origin {other:?} — only \
             Definition (via ComponentInstance::Instantiate) and Alias (`alias export \
             instance` chains through sibling nested instances) are wired at M7"
        ))),
    }
}

/// Translate a raw ordinal into `Component::instances_by_idx` to the
/// matching position in `RuntimeInstance::nested_instances`. Both
/// vectors preserve wire order; a component-instance-space entry with
/// `Origin::Definition(k)` maps to `nested_instances[k]`. Alias
/// entries that resolve to a chain (`alias export instance` picking a
/// sub-instance out of a sibling's exports) refuse here because a
/// bare `usize` cannot carry the projection chain — callers that need
/// aliased-instance support go through
/// [`resolve_instance_ordinal_to_nested_path`] directly and interpret
/// the projection.
fn resolve_instance_ordinal_to_nested_idx(
    outer: &Component,
    instance_ordinal: u32,
) -> Result<usize, RuntimeError> {
    let path = resolve_instance_ordinal_to_nested_path(outer, instance_ordinal)?;
    if !path.projection.is_empty() {
        return Err(RuntimeError::Unsupported(alloc::format!(
            "instance-space ordinal #{instance_ordinal} resolves to an aliased sub-instance \
             chain (projection depth {depth}) — this caller only accepts direct nested \
             ordinals; the path-aware caller ({fn_name}) must be used instead",
            depth = path.projection.len(),
            fn_name = "resolve_instance_ordinal_to_nested_path",
        )));
    }
    Ok(path.nested_idx)
}

/// Wall 4 (layered wac shim projection): given a starting
/// [`RuntimeInstance`] and a chain of interface-export names, walk
/// through the instance's own instance-typed re-exports so the
/// caller receives the ultimate sub-instance the projection chain
/// names.
///
/// At each step the current instance's `exports[step]` must be
/// [`ExportBindingKind::Instance`]; the walk descends into
/// `nested_instances[inst_bind.nested_idx]` and then recursively
/// applies that binding's own `projection` chain before moving to
/// the next step from the caller's chain. This composes the classic
/// Wall-3 pattern (a sibling's own aliased instance-typed export)
/// with the multi-shim wac composition (a big shim aliasing per-
/// interface sub-shims via `alias export instance` chains).
///
/// An empty starting projection returns `start` unchanged — the
/// classic non-aliased-through-a-sibling shape needs no walk.
fn project_through_instance_chain<'a>(
    start: &'a RuntimeInstance,
    projection: &[String],
) -> Result<&'a RuntimeInstance, RuntimeError> {
    let mut current = start;
    for step in projection {
        let binding = current.exports.get(step).ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "instance projection step '{step}' is not present on the source \
                 instance's export map — the projection chain recorded at bind time \
                 no longer matches the source's actual exports"
            ))
        })?;
        let ExportBindingKind::Instance(inst_bind) = &binding.kind else {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "instance projection step '{step}' resolves to an export whose \
                 binding kind is not Instance — only instance-typed re-exports can \
                 carry a projection chain"
            )));
        };
        let next = current.nested_instances.get(inst_bind.nested_idx).ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "instance projection step '{step}' targets nested-instance ordinal \
                 #{nested_idx} which is outside the source's nested_instances",
                nested_idx = inst_bind.nested_idx,
            ))
        })?;
        current = project_through_instance_chain(next, &inst_bind.projection)?;
    }
    Ok(current)
}

fn feature_label(f: wasmcm_ir::Feature) -> &'static str {
    match f {
        wasmcm_ir::Feature::Async => "async component-model features at M4",
        // Kept for symmetry / future callers even though `Feature::Stream`
        // is no longer in the eager refuse-set at instantiate time as
        // of M12d (2026-07-26). Streams tier A dispatches through the
        // `Canon::Stream*` arms of `synthesize_canon_lower_func`.
        wasmcm_ir::Feature::Stream => "component-model streams at M4",
        wasmcm_ir::Feature::Future => "component-model futures at M4",
        wasmcm_ir::Feature::ErrorContext => "component-model error-context at M4",
        wasmcm_ir::Feature::Threads => "component-model threads at M4",
        wasmcm_ir::Feature::SharedThreads => "component-model shared-everything threads at M4",
        wasmcm_ir::Feature::Values => "component-model value section at M4",
        wasmcm_ir::Feature::MapType => "component-model map<K,V> type at M4",
        wasmcm_ir::Feature::FixedLengthList => "component-model fixed-length list at M4",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m12d_pack_stream_result_layout_low4_status_high28_count() {
        // Status in low 4 bits — COMPLETED (0), CLOSED (1), BLOCKED
        // (2), CANCELLED (3).  Zero-count clean.
        assert_eq!(pack_stream_result(0, stream_status::COMPLETED), 0);
        assert_eq!(pack_stream_result(0, stream_status::CLOSED), 1);
        assert_eq!(pack_stream_result(0, stream_status::BLOCKED), 2);
        assert_eq!(pack_stream_result(0, stream_status::CANCELLED), 3);
        // Count is bit-shifted 4 up.  count=1 lands at bit 4.
        assert_eq!(pack_stream_result(1, stream_status::COMPLETED), 1 << 4);
        // {count=42, status=CLOSED} → (42<<4) | 1.
        #[allow(clippy::cast_possible_wrap)]
        let expected = ((42u32 << 4) | 1) as i32;
        assert_eq!(pack_stream_result(42, stream_status::CLOSED), expected);
        // Status field masks to 4 bits so a caller passing 0xFF only
        // sets the low nibble.
        assert_eq!(pack_stream_result(0, 0xFF), 0x0F);
    }

    #[test]
    fn m12d_pack_stream_result_clamps_count_at_28_bits() {
        // 28-bit ceiling: values above 2^28-1 saturate rather than
        // wrap into the status nibble.  Guards the invariant that a
        // count-shift never corrupts the status word.
        let max_count = (1u32 << 28) - 1;
        let w = pack_stream_result(max_count, stream_status::COMPLETED);
        #[allow(clippy::cast_possible_wrap)]
        let expected_max = (max_count << 4) as i32;
        assert_eq!(w, expected_max);
        // Above ceiling — same output, does not spill into status.
        let over = pack_stream_result(u32::MAX, stream_status::COMPLETED);
        assert_eq!(over, w);
        // Status stays clean even at max count.
        let w = pack_stream_result(max_count, stream_status::CLOSED);
        assert_eq!(w & 0x0F, 1);
        #[allow(clippy::cast_sign_loss)]
        let count_out = (w as u32) >> 4;
        assert_eq!(count_out, max_count);
    }

    #[test]
    fn m12d_stream_table_pack_unpack_round_trip() {
        for slot in [0usize, 1, 42, 1_000_000] {
            for is_writer in [false, true] {
                let raw = StreamTable::pack(slot, is_writer);
                let (s2, w2) = StreamTable::unpack(raw);
                assert_eq!(s2, slot);
                assert_eq!(w2, is_writer);
            }
        }
    }

    #[test]
    fn m12d_stream_table_observe_read_emptyclosed_after_writer_drop() {
        let mut t = StreamTable::default();
        let (r, w) = t.allocate(TypeIdx(0));
        // Empty + writer alive → EmptyOpen.
        assert_eq!(t.observe_read(r).unwrap(), StreamReadObs::EmptyOpen);
        t.drop_end(w, false).unwrap();
        // Empty + writer dropped → EmptyClosed.
        assert_eq!(t.observe_read(r).unwrap(), StreamReadObs::EmptyClosed);
    }

    #[test]
    fn m12d_stream_table_observe_write_bufferfull_at_capacity() {
        let mut t = StreamTable::default();
        let (_r, w) = t.allocate_with_capacity(TypeIdx(0), 2);
        // Free = 2.
        assert_eq!(t.observe_write(w).unwrap(), StreamWriteObs::Capacity(2));
        t.push(w, [ComponentValue::U8(1), ComponentValue::U8(2)]).unwrap();
        // Full.
        assert_eq!(t.observe_write(w).unwrap(), StreamWriteObs::BufferFull);
    }

    #[test]
    fn feature_label_covers_every_deferred_arm() {
        let all = [
            wasmcm_ir::Feature::Async,
            wasmcm_ir::Feature::Stream,
            wasmcm_ir::Feature::Future,
            wasmcm_ir::Feature::ErrorContext,
            wasmcm_ir::Feature::Threads,
            wasmcm_ir::Feature::SharedThreads,
            wasmcm_ir::Feature::Values,
            wasmcm_ir::Feature::MapType,
            wasmcm_ir::Feature::FixedLengthList,
        ];
        for f in all {
            let s = feature_label(f);
            assert!(!s.is_empty());
            assert!(s.contains("M4"), "diagnostic {s:?} must anchor on M4");
        }
    }

    #[test]
    fn is_scalar_prim_admits_the_twelve_scalar_arms() {
        for p in [
            PrimValType::Bool,
            PrimValType::S8,
            PrimValType::U8,
            PrimValType::S16,
            PrimValType::U16,
            PrimValType::S32,
            PrimValType::U32,
            PrimValType::S64,
            PrimValType::U64,
            PrimValType::F32,
            PrimValType::F64,
            PrimValType::Char,
        ] {
            assert!(is_scalar_prim(p), "{p:?} is a scalar");
        }
        for p in [PrimValType::String, PrimValType::ErrorContext] {
            assert!(!is_scalar_prim(p), "{p:?} is NOT a scalar");
        }
    }

    #[test]
    fn signature_cache_extracts_scalar_shape() {
        use alloc::boxed::Box;
        let mut strings = wasmcm_ir::StringTable::new();
        let a = strings.intern("a");
        let b = strings.intern("b");
        let ty = wasmcm_ir::FuncType {
            params: Box::from([
                (a, ValType::Prim(PrimValType::U32)),
                (b, ValType::Prim(PrimValType::F64)),
            ]),
            result: Some(ValType::Prim(PrimValType::Bool)),
            is_async: false,
        };
        let sig = SignatureCache::from_func_type(&ty);
        assert_eq!(sig.params.len(), 2);
        assert!(matches!(sig.params[0], ParamSlot::Scalar(PrimValType::U32)));
        assert!(matches!(sig.params[1], ParamSlot::Scalar(PrimValType::F64)));
        assert!(matches!(sig.result, ResultSlot::Scalar(PrimValType::Bool)));
    }

    #[test]
    fn signature_cache_records_non_scalar_reason() {
        use alloc::boxed::Box;
        let mut strings = wasmcm_ir::StringTable::new();
        let a = strings.intern("s");
        let ty = wasmcm_ir::FuncType {
            params: Box::from([(a, ValType::Prim(PrimValType::String))]),
            result: None,
            is_async: false,
        };
        let sig = SignatureCache::from_func_type(&ty);
        assert!(matches!(
            sig.params[0],
            ParamSlot::NonScalar { kind: "string" }
        ));
        assert!(matches!(sig.result, ResultSlot::None));
    }

    /// M3 review P0 #6 regression: for a scalar-only signature, the
    /// flat-param count is exactly the number of params (each u32
    /// flattens to one i32 slot) so 17 u32 params yield 17 flat slots —
    /// one above `MAX_FLAT_PARAMS`. The bind-time check inside
    /// `resolve_canon_opts` refuses when this threshold is exceeded
    /// without a `(memory)/(realloc)` canon opt. This unit test pins
    /// the flat-count math the check consumes; the end-to-end bind
    /// path is not exercised here because it would require a full
    /// synthetic component (17 params + canon lift + core func alias +
    /// core instance), which is out of scope for a P0 fix regression
    /// test.
    #[test]
    fn scalar_seventeen_params_exceed_max_flat_params_cap() {
        use alloc::boxed::Box;
        let mut strings = wasmcm_ir::StringTable::new();
        let mut names = Vec::new();
        for i in 0..17 {
            names.push((
                strings.intern(&alloc::format!("p{i}")),
                ValType::Prim(PrimValType::U32),
            ));
        }
        let ty = wasmcm_ir::FuncType {
            params: Box::from(names.as_slice()),
            result: None,
            is_async: false,
        };
        // `SignatureCache` says the whole signature is scalar-only.
        let sig = SignatureCache::from_func_type(&ty);
        assert_eq!(sig.params.len(), 17);
        assert!(sig
            .params
            .iter()
            .all(|s| matches!(s, ParamSlot::Scalar(PrimValType::U32))));

        // The flat-slot count that `resolve_canon_opts` computes is
        // exactly `params.len()` for a scalar-only u32 signature (each
        // u32 flattens to one i32 slot); confirm it crosses the cap.
        let flat_count = sig.params.len();
        assert!(
            flat_count > wasmcm_canonical::MAX_FLAT_PARAMS,
            "17 flat slots must exceed MAX_FLAT_PARAMS ({})",
            wasmcm_canonical::MAX_FLAT_PARAMS,
        );
        // Also confirm 16 params sits at the boundary and does NOT
        // trip the check.
        assert_eq!(
            sig.params.len() - 1,
            wasmcm_canonical::MAX_FLAT_PARAMS,
            "sanity: 16 flat slots equals the cap"
        );
    }

    // -----------------------------------------------------------------
    // M12b — Futures tier A internal state-machine tests
    //
    // These tests exercise [`FutureTable`] directly so the tier-A
    // invariants (resolve-then-read, single-shot write, both-ends-
    // dropped-releases-slot, cancel-is-a-no-op) can be pinned without
    // scaffolding a full `RuntimeInstance` (which requires a synthetic
    // component + engine and dominates the test cost). The public
    // `RuntimeInstance::future_*` API is a lock+delegate wrapper; the
    // state machine below IS the behaviour it exposes.
    // -----------------------------------------------------------------

    #[test]
    fn m12b_pack_unpack_round_trips_across_the_slot_range() {
        for slot in [0usize, 1, 2, 42, 0x7FFF_FFFE] {
            for is_writer in [false, true] {
                let raw = FutureTable::pack(slot, is_writer);
                let (s, w) = FutureTable::unpack(raw);
                assert_eq!(s, slot);
                assert_eq!(w, is_writer);
            }
        }
    }

    #[test]
    fn m12b_allocate_returns_distinct_reader_and_writer_handles() {
        let mut t = FutureTable::default();
        let (r, w) = t.allocate(TypeIdx(7));
        // Reader has low bit clear; writer has low bit set. Slot
        // index is the same for both.
        assert_eq!(r & 1, 0);
        assert_eq!(w & 1, 1);
        assert_eq!(r >> 1, w >> 1);
        assert_eq!(t.live_count(), 1);
    }

    #[test]
    fn m12b_resolve_then_read_round_trip_returns_the_value() {
        let mut t = FutureTable::default();
        let (r, w) = t.allocate(TypeIdx(0));
        t.write(w, ComponentValue::U32(42)).expect("first write is single-shot ok");
        let out = t.read(r).expect("resolved slot reads clean");
        assert!(matches!(out, ComponentValue::U32(42)));
    }

    #[test]
    fn m12b_read_on_pending_traps_with_read_pending_and_leaves_slot_intact() {
        let mut t = FutureTable::default();
        let (r, w) = t.allocate(TypeIdx(0));
        let err = t.read(r).expect_err("pending read must fail");
        assert!(matches!(err, FutureError::ReadPending));
        // The failed read must not have consumed the slot — a
        // subsequent write + read still succeeds.
        t.write(w, ComponentValue::S64(-1)).expect("post-failed-read write ok");
        let out = t.read(r).expect("post-resolve read ok");
        assert!(matches!(out, ComponentValue::S64(-1)));
    }

    #[test]
    fn m12b_double_write_traps_with_already_resolved() {
        let mut t = FutureTable::default();
        let (_r, w) = t.allocate(TypeIdx(0));
        t.write(w, ComponentValue::Bool(true)).expect("first write ok");
        let err = t.write(w, ComponentValue::Bool(false)).expect_err("second write must fail");
        assert!(matches!(err, FutureError::AlreadyResolved));
    }

    #[test]
    fn m12b_double_read_after_consume_traps_with_already_consumed() {
        let mut t = FutureTable::default();
        let (r, w) = t.allocate(TypeIdx(0));
        t.write(w, ComponentValue::U8(9)).unwrap();
        let _ = t.read(r).unwrap();
        let err = t.read(r).expect_err("second read must fail");
        assert!(matches!(err, FutureError::AlreadyConsumed));
    }

    #[test]
    fn m12b_drop_both_ends_retires_slot_and_stale_handle_fires_on_reuse() {
        let mut t = FutureTable::default();
        let (r, w) = t.allocate(TypeIdx(3));
        assert_eq!(t.live_count(), 1);
        t.drop_end(r, true).expect("drop reader ok");
        // Slot still live — writable end has not dropped.
        assert_eq!(t.live_count(), 1);
        t.drop_end(w, false).expect("drop writer ok");
        // Both ends gone — slot retired.
        assert_eq!(t.live_count(), 0);
        // The ordinal is grow-only; the read raw still names the
        // now-`None` slot, which trips `StaleHandle`.
        let err = t.read(r).expect_err("post-retire read must fail");
        assert!(matches!(err, FutureError::StaleHandle { .. }));
    }

    #[test]
    fn m12b_double_drop_of_the_same_end_traps_end_already_dropped() {
        let mut t = FutureTable::default();
        let (r, _w) = t.allocate(TypeIdx(0));
        t.drop_end(r, true).expect("first drop ok");
        let err = t.drop_end(r, true).expect_err("second drop must fail");
        assert!(matches!(
            err,
            FutureError::EndAlreadyDropped { readable: true } | FutureError::StaleHandle { .. }
        ));
    }

    #[test]
    fn m12b_wrong_end_used_for_write_fails() {
        let mut t = FutureTable::default();
        let (r, _w) = t.allocate(TypeIdx(0));
        // Writing on the *reader* handle must fail — the low bit is
        // clear so the table refuses.
        let err = t.write(r, ComponentValue::U32(1)).expect_err("reader-side write must fail");
        assert!(matches!(
            err,
            FutureError::EndAlreadyDropped { readable: false }
        ));
    }

    #[test]
    fn m12b_wrong_end_used_for_read_fails() {
        let mut t = FutureTable::default();
        let (_r, w) = t.allocate(TypeIdx(0));
        // Reading on the *writer* handle must fail.
        let err = t.read(w).expect_err("writer-side read must fail");
        assert!(matches!(
            err,
            FutureError::EndAlreadyDropped { readable: true }
        ));
    }

    #[test]
    fn m12b_cancel_is_a_no_op_on_any_live_slot() {
        let mut t = FutureTable::default();
        let (r, w) = t.allocate(TypeIdx(0));
        // Pending: cancel succeeds without changing state.
        t.cancel(r).expect("cancel on pending reader ok");
        t.cancel(w).expect("cancel on pending writer ok");
        // Resolved: cancel still succeeds.
        t.write(w, ComponentValue::F32(1.5)).unwrap();
        t.cancel(r).expect("cancel on resolved reader ok");
        // Consumed: cancel still succeeds.
        let _ = t.read(r).unwrap();
        t.cancel(r).expect("cancel on consumed reader ok");
    }

    #[test]
    fn m12b_cancel_on_stale_slot_traps_stale_handle() {
        let mut t = FutureTable::default();
        let (r, w) = t.allocate(TypeIdx(0));
        t.drop_end(r, true).unwrap();
        t.drop_end(w, false).unwrap();
        let err = t.cancel(r).expect_err("cancel on retired slot must fail");
        assert!(matches!(err, FutureError::StaleHandle { .. }));
    }

    #[test]
    fn m12b_stale_handle_before_any_allocation_trips_stale_handle() {
        let mut t = FutureTable::default();
        // Reader handle for a slot that was never allocated.
        let raw = FutureTable::pack(99, false);
        assert!(matches!(t.read(raw), Err(FutureError::StaleHandle { .. })));
        assert!(matches!(
            t.write(FutureTable::pack(99, true), ComponentValue::U32(0)),
            Err(FutureError::StaleHandle { .. }),
        ));
    }

    // -----------------------------------------------------------------
    // M12e-alpha — WaitableSetTable state-machine unit tests.
    //
    // These pin the invariants the trampolines rely on. Integration
    // through the public `RuntimeInstance` API lives in
    // `tests/m12e_waitables_alpha.rs`.
    // -----------------------------------------------------------------

    #[test]
    fn m12e_alpha_allocate_returns_distinct_handles_starting_from_zero() {
        let mut t = WaitableSetTable::default();
        let h0 = t.allocate();
        let h1 = t.allocate();
        let h2 = t.allocate();
        assert_eq!(h0, 0);
        assert_eq!(h1, 1);
        assert_eq!(h2, 2);
        assert_eq!(t.live_count(), 3);
    }

    #[test]
    fn m12e_alpha_join_and_joined_count_track_insertion_order() {
        let mut t = WaitableSetTable::default();
        let s = t.allocate();
        t.join(s, 0xDEAD_BEEF).unwrap();
        t.join(s, 0xCAFE_F00D).unwrap();
        t.join(s, 0x1234_5678).unwrap();
        assert_eq!(t.joined_count(s).unwrap(), 3);
        // Insertion order preserved.
        assert_eq!(
            t.slots[s as usize].as_ref().unwrap().waitables,
            alloc::vec![0xDEAD_BEEF, 0xCAFE_F00D, 0x1234_5678],
        );
    }

    #[test]
    fn m12e_alpha_join_on_stale_set_trips_join_on_stale_set() {
        let mut t = WaitableSetTable::default();
        // No allocation — handle 0 is stale.
        let err = t.join(0, 42).expect_err("join on stale set must fail");
        assert!(matches!(err, WaitableSetError::JoinOnStaleSet { raw: 0 }));
    }

    #[test]
    fn m12e_alpha_poll_returns_none_unconditionally_for_live_set() {
        let mut t = WaitableSetTable::default();
        let s = t.allocate();
        // Empty set: NONE.
        assert!(matches!(t.poll(s), Ok(None)));
        // Non-empty set: still NONE (no wake-side wired in alpha).
        t.join(s, 0xDEAD_BEEF).unwrap();
        t.join(s, 0xCAFE_F00D).unwrap();
        assert!(matches!(t.poll(s), Ok(None)));
    }

    #[test]
    fn m12e_alpha_poll_on_stale_set_trips_stale_handle() {
        let t = WaitableSetTable::default();
        let err = t.poll(0).expect_err("poll on stale set must fail");
        assert!(matches!(err, WaitableSetError::StaleHandle { raw: 0 }));
    }

    #[test]
    fn m12e_alpha_wait_always_traps_with_wait_requires_scheduler_on_live_set() {
        let mut t = WaitableSetTable::default();
        let s = t.allocate();
        let err = t.wait(s).expect_err("alpha wait must trap");
        match err {
            WaitableSetError::WaitRequiresScheduler => {}
            other => panic!("expected WaitRequiresScheduler, got {other:?}"),
        }
        // Non-empty set: same trap.
        t.join(s, 0xDEAD_BEEF).unwrap();
        assert!(matches!(t.wait(s), Err(WaitableSetError::WaitRequiresScheduler)));
    }

    #[test]
    fn m12e_alpha_wait_on_stale_set_trips_stale_handle_before_scheduler_trap() {
        let t = WaitableSetTable::default();
        let err = t.wait(0).expect_err("wait on stale set must fail");
        assert!(matches!(err, WaitableSetError::StaleHandle { raw: 0 }));
    }

    #[test]
    fn m12e_alpha_drop_empty_set_retires_slot_and_stale_handle_fires_on_reuse() {
        let mut t = WaitableSetTable::default();
        let s = t.allocate();
        assert_eq!(t.live_count(), 1);
        t.drop_set(s).expect("drop empty ok");
        assert_eq!(t.live_count(), 0);
        // Second drop trips StaleHandle (grow-only — no ordinal reuse).
        assert!(matches!(
            t.drop_set(s),
            Err(WaitableSetError::StaleHandle { .. }),
        ));
    }

    #[test]
    fn m12e_alpha_drop_non_empty_set_refuses_and_leaves_slot_intact() {
        let mut t = WaitableSetTable::default();
        let s = t.allocate();
        t.join(s, 0xDEAD_BEEF).unwrap();
        t.join(s, 0xCAFE_F00D).unwrap();
        let err = t.drop_set(s).expect_err("alpha refuses non-empty drop");
        match err {
            WaitableSetError::DropNonEmpty { raw, len } => {
                assert_eq!(raw, s);
                assert_eq!(len, 2);
            }
            other => panic!("expected DropNonEmpty, got {other:?}"),
        }
        // Slot still live.
        assert_eq!(t.live_count(), 1);
        assert_eq!(t.joined_count(s).unwrap(), 2);
    }

    #[test]
    fn m12e_alpha_multiple_sets_track_independent_state() {
        let mut t = WaitableSetTable::default();
        let a = t.allocate();
        let b = t.allocate();
        let c = t.allocate();
        t.join(a, 100).unwrap();
        t.join(a, 101).unwrap();
        t.join(b, 200).unwrap();
        // c: empty.
        assert_eq!(t.joined_count(a).unwrap(), 2);
        assert_eq!(t.joined_count(b).unwrap(), 1);
        assert_eq!(t.joined_count(c).unwrap(), 0);
        // Drop c: retires; a + b still live.
        t.drop_set(c).unwrap();
        assert_eq!(t.live_count(), 2);
        // Drop the joined ones now (after clearing): the alpha refuses
        // non-empty drop, so simulating the "guest detached first"
        // shape requires draining.  We test the refusal path only.
        assert!(matches!(
            t.drop_set(a),
            Err(WaitableSetError::DropNonEmpty { .. }),
        ));
    }

    // -----------------------------------------------------------------
    // M12e-alpha — event-code constant sanity. Pinned so a scheduler
    // beta cannot silently renumber them.
    // -----------------------------------------------------------------
    #[test]
    fn m12e_alpha_event_codes_match_cm_canonical_abi() {
        assert_eq!(waitable_event::NONE, 0);
        assert_eq!(waitable_event::SUBTASK_RETURNED, 1);
        assert_eq!(waitable_event::STREAM_READ, 2);
        assert_eq!(waitable_event::FUTURE_READ, 3);
    }

    // -----------------------------------------------------------------
    // M12c — Async-task minimal internal state-machine tests
    //
    // Same rationale as the M12b block above: exercise
    // [`AsyncTaskTable`] directly so the single-task invariants
    // (task.return single-capture, context zero-init, backpressure
    // saturating arithmetic) pin without scaffolding a full
    // `RuntimeInstance`.  The public `RuntimeInstance::*` methods are
    // lock+delegate wrappers over the state machine below.
    // -----------------------------------------------------------------

    #[test]
    fn m12c_context_slot_unset_reads_back_zero() {
        let t = AsyncTaskTable::default();
        assert_eq!(t.get_context(0), 0);
        assert_eq!(t.get_context(42), 0);
        assert_eq!(t.get_context(u32::MAX), 0);
    }

    #[test]
    fn m12c_context_slot_set_then_get_round_trips_for_both_widths() {
        let mut t = AsyncTaskTable::default();
        // i32-shaped: high bits zero.
        t.set_context(0, u64::from(0xDEAD_BEEFu32));
        assert_eq!(t.get_context(0), u64::from(0xDEAD_BEEFu32));
        // i64-shaped: full width.
        t.set_context(1, 0x0123_4567_89AB_CDEFu64);
        assert_eq!(t.get_context(1), 0x0123_4567_89AB_CDEFu64);
        // A gap in slot ordinals reads back zero.
        assert_eq!(t.get_context(2), 0);
    }

    #[test]
    fn m12c_context_slot_overwrite_replaces_the_prior_value() {
        let mut t = AsyncTaskTable::default();
        t.set_context(3, 100);
        t.set_context(3, 200);
        assert_eq!(t.get_context(3), 200);
    }

    #[test]
    fn m12c_backpressure_inc_dec_saturate_at_the_bounds() {
        let mut t = AsyncTaskTable::default();
        assert_eq!(t.backpressure_count(), 0);
        // Decrement at zero is a benign no-op — CM counter is
        // unsigned; over-decrement in single-task mode is a race.
        t.backpressure_dec();
        assert_eq!(t.backpressure_count(), 0);
        t.backpressure_inc();
        t.backpressure_inc();
        t.backpressure_inc();
        assert_eq!(t.backpressure_count(), 3);
        t.backpressure_dec();
        assert_eq!(t.backpressure_count(), 2);
    }

    #[test]
    fn m12c_task_return_captures_and_take_clears() {
        let mut t = AsyncTaskTable::default();
        assert!(!t.task_return_completed());
        assert!(t.take_return_value().is_none());
        t.set_return_value(ComponentValue::U32(0x1234)).expect("first capture ok");
        assert!(t.task_return_completed());
        let out = t.take_return_value().expect("take after capture ok");
        assert!(matches!(out, ComponentValue::U32(0x1234)));
        assert!(!t.task_return_completed(), "take must clear the completed flag");
        assert!(t.take_return_value().is_none(), "second take yields None");
    }

    #[test]
    fn m12c_double_task_return_traps_before_take() {
        let mut t = AsyncTaskTable::default();
        t.set_return_value(ComponentValue::Bool(true)).unwrap();
        let err = t
            .set_return_value(ComponentValue::Bool(false))
            .expect_err("second capture before take must fail");
        assert!(matches!(err, AsyncTaskError::TaskReturnAlreadySet));
        // The captured value survives the failed second capture.
        let out = t.take_return_value().unwrap();
        assert!(matches!(out, ComponentValue::Bool(true)));
    }

    #[test]
    fn m12c_take_then_capture_succeeds_for_next_task() {
        let mut t = AsyncTaskTable::default();
        t.set_return_value(ComponentValue::S64(-1)).unwrap();
        assert!(matches!(t.take_return_value().unwrap(), ComponentValue::S64(-1)));
        t.set_return_value(ComponentValue::S64(-2)).expect("post-take capture ok");
        assert!(matches!(t.take_return_value().unwrap(), ComponentValue::S64(-2)));
    }

    // -----------------------------------------------------------------
    // Tier-B — task-id-keyed context store.
    //
    // These pin the behaviour the counter's mount body needs under JSPI:
    // context slots survive the whole task lifecycle, and are isolated
    // between successive tasks. wit-bindgen-rt 0.44's async_support
    // pattern is `context.set(0, FutureState*)` in the lift body, then
    // `context.get(0)` in a callback iteration; between those two
    // operations the browser JS host may unwind the wasm-cm dispatch
    // stack (JSPI-suspend) and later re-enter for the callback tick.
    // As long as `begin_task`/`end_task` bracket the whole cycle, the
    // pointer round-trips through the same task entry.
    // -----------------------------------------------------------------

    #[test]
    fn tier_b_begin_task_allocates_monotonic_ids_starting_at_one() {
        let mut t = AsyncTaskTable::default();
        assert!(t.current_task().is_none(), "no task at rest");
        let id1 = t.begin_task();
        assert_eq!(id1, 1, "id 0 is reserved for the implicit fallback");
        assert_eq!(t.current_task(), Some(1));
        t.end_task();
        assert!(t.current_task().is_none());
        let id2 = t.begin_task();
        assert_eq!(id2, 2, "next task id is monotonic across end_task");
        t.end_task();
    }

    #[test]
    fn tier_b_context_slots_are_isolated_across_task_lifecycles() {
        let mut t = AsyncTaskTable::default();
        // Task 1 writes slot 0.
        let id1 = t.begin_task();
        assert_eq!(id1, 1);
        t.set_context(0, 0xDEAD_BEEF_u64);
        assert_eq!(t.get_context(0), 0xDEAD_BEEF_u64);
        t.end_task();
        // Task 2 reads slot 0 back as zero — the pointer stashed
        // during task 1 must NOT leak into task 2, otherwise
        // wit-bindgen-rt's `assert!(context_get().is_null())` on the
        // setup path (async_support.rs:372) trips.
        let id2 = t.begin_task();
        assert_eq!(id2, 2);
        assert_eq!(
            t.get_context(0),
            0,
            "task 2's slot 0 must not observe task 1's pointer"
        );
        t.end_task();
    }

    #[test]
    fn tier_b_context_survives_within_a_single_task_lifetime() {
        // The load-bearing invariant for wit-bindgen-rt's async_support:
        // the pointer written by the lift body must round-trip to the
        // callback iteration under the same task. Simulates the setup
        // -> yield -> callback shape without spinning up a real
        // wasmtime instance.
        let mut t = AsyncTaskTable::default();
        t.begin_task();
        t.set_context(0, 0xC0FFEE_u64); // lift body stashes FutureState*
        // ...between here and the callback read, the JS host may
        // unwind the wasm-cm dispatch stack under JSPI; the guard
        // is that we don't touch context on this table until the
        // callback fires.
        assert_eq!(
            t.get_context(0),
            0xC0FFEE_u64,
            "callback iteration must read back the pointer the lift set"
        );
        t.end_task();
    }

    #[test]
    fn tier_b_implicit_fallback_survives_when_no_begin_task_active() {
        // Backwards compat: direct-host tests that touched context
        // without a task lifecycle land on the implicit task-0 entry
        // and round-trip identically.
        let mut t = AsyncTaskTable::default();
        assert!(t.current_task().is_none());
        t.set_context(5, 0x1234);
        assert_eq!(t.get_context(5), 0x1234);
    }

    #[test]
    fn tier_b_nested_begin_task_returns_existing_id_and_preserves_context() {
        // §15.9 regression: JSPI suspend/resume can nest a fresh
        // call_export_async_core entry inside a suspended callback
        // frame. Before the depth counter, that nested begin_task
        // allocated a new id and stranded the outer's context.set
        // pointer on the prior task — which manifested as
        // wit-bindgen's `assert!(!state.is_null())` firing on the
        // very next context.get.
        let mut t = AsyncTaskTable::default();
        let outer = t.begin_task();
        assert_eq!(outer, 1, "outer gets a fresh id");
        // Outer stashes a context pointer.
        t.set_context(0, 0xC0FFEE_u64);
        // Nested begin_task must return the SAME id and NOT allocate
        // fresh (otherwise current_task flips to a new id with empty
        // context and the outer's pointer is stranded).
        let nested = t.begin_task();
        assert_eq!(nested, outer, "nested begin_task returns existing id");
        // Context is still visible from the nested scope.
        assert_eq!(
            t.get_context(0),
            0xC0FFEE_u64,
            "context survives the nested scope"
        );
        // Nested end_task decrements depth but doesn't retire.
        t.end_task();
        assert_eq!(
            t.current_task(),
            Some(outer),
            "current_task still set after inner end_task"
        );
        assert_eq!(
            t.get_context(0),
            0xC0FFEE_u64,
            "outer context survives inner end_task"
        );
        // Outer end_task actually retires.
        t.end_task();
        assert!(t.current_task().is_none(), "outer end_task clears");
        assert_eq!(
            t.get_context(0),
            0,
            "context drops after outer retirement"
        );
    }

    #[test]
    fn tier_b_multiple_nested_scopes_track_depth_correctly() {
        // Three levels of nesting cycle 0 → 1 → 2 → 3 → 2 → 1 → 0.
        let mut t = AsyncTaskTable::default();
        let id1 = t.begin_task();
        let id2 = t.begin_task();
        let id3 = t.begin_task();
        assert_eq!(id1, id2);
        assert_eq!(id2, id3, "all three see the same task id");
        t.set_context(5, 0xABCD);
        // Unwind two levels — task still live.
        t.end_task();
        t.end_task();
        assert_eq!(t.current_task(), Some(id1));
        assert_eq!(t.get_context(5), 0xABCD);
        // Final end retires.
        t.end_task();
        assert!(t.current_task().is_none());
    }

    #[test]
    fn tier_b_over_end_task_is_a_safe_noop() {
        // Calling end_task without a matching begin_task must not
        // panic or corrupt state — the AsyncTaskGuard's Drop fires
        // once per guard, but a mis-scoped guard could otherwise
        // wrap-around depth into a huge count.
        let mut t = AsyncTaskTable::default();
        t.end_task();
        t.end_task();
        assert!(t.current_task().is_none());
        // Fresh begin/end still works after the over-ends.
        let id = t.begin_task();
        assert_eq!(id, 1);
        t.end_task();
        assert!(t.current_task().is_none());
    }

    #[test]
    fn tier_b_end_task_frees_the_entry_so_tasks_does_not_leak() {
        // Cycle many begin/end pairs; `tasks` should stay bounded
        // (implicit-0 + at most one in-flight).
        let mut t = AsyncTaskTable::default();
        for _ in 0..64 {
            t.begin_task();
            t.set_context(0, 42);
            t.end_task();
        }
        assert_eq!(
            t.tasks.len(),
            1,
            "only the implicit-task entry should remain after cycling"
        );
    }

    // -----------------------------------------------------------------
    // M12e-alpha — wake queue on RuntimeInstance.
    //
    // These pin the drain/enqueue contract call_export_async_core's
    // WAIT/POLL branch depends on: fire_wake_on_sets → wake_queue,
    // drain_wake_for_set → pop-front, isolation between distinct set
    // handles, empty-set cleanup so the map doesn't grow without
    // bound. The full loop-integration test lives at the async-lift
    // fixture level (crates/m12c-async-lift-fixture/) rather than
    // here — this block only verifies the storage.
    // -----------------------------------------------------------------

    fn make_wake_queue() -> Arc<nospin::Mutex<BTreeMap<u32, VecDeque<(u32, u32, u32)>>>> {
        Arc::new(nospin::Mutex::new(BTreeMap::new()))
    }

    fn enqueue(
        q: &Arc<nospin::Mutex<BTreeMap<u32, VecDeque<(u32, u32, u32)>>>>,
        set: u32,
        entry: (u32, u32, u32),
    ) {
        q.lock().entry(set).or_default().push_back(entry);
    }

    fn drain(
        q: &Arc<nospin::Mutex<BTreeMap<u32, VecDeque<(u32, u32, u32)>>>>,
        set: u32,
    ) -> Option<(u32, u32, u32)> {
        let mut g = q.lock();
        let entry = g.get_mut(&set)?;
        let out = entry.pop_front();
        if entry.is_empty() {
            g.remove(&set);
        }
        out
    }

    #[test]
    fn m12e_alpha_wake_queue_drain_returns_none_for_stale_set() {
        let q = make_wake_queue();
        assert!(drain(&q, 0).is_none());
        assert!(drain(&q, u32::MAX).is_none());
    }

    #[test]
    fn m12e_alpha_wake_queue_enqueue_then_drain_round_trips() {
        let q = make_wake_queue();
        enqueue(&q, 7, (waitable_event::STREAM_READ as u32, 0xDEAD, 0));
        let out = drain(&q, 7).expect("first drain returns the entry");
        assert_eq!(out, (waitable_event::STREAM_READ as u32, 0xDEAD, 0));
        assert!(drain(&q, 7).is_none(), "queue empties after one drain");
    }

    #[test]
    fn m12e_alpha_wake_queue_preserves_fifo_within_a_set() {
        let q = make_wake_queue();
        enqueue(&q, 1, (10, 100, 0));
        enqueue(&q, 1, (11, 101, 0));
        enqueue(&q, 1, (12, 102, 0));
        assert_eq!(drain(&q, 1), Some((10, 100, 0)));
        assert_eq!(drain(&q, 1), Some((11, 101, 0)));
        assert_eq!(drain(&q, 1), Some((12, 102, 0)));
        assert!(drain(&q, 1).is_none());
    }

    #[test]
    fn m12e_alpha_wake_queue_isolates_distinct_set_handles() {
        let q = make_wake_queue();
        enqueue(&q, 1, (waitable_event::STREAM_READ as u32, 1000, 0));
        enqueue(&q, 2, (waitable_event::FUTURE_READ as u32, 2000, 0));
        // Draining set 1 must not consume set 2's entry.
        assert_eq!(
            drain(&q, 1),
            Some((waitable_event::STREAM_READ as u32, 1000, 0))
        );
        assert_eq!(
            drain(&q, 2),
            Some((waitable_event::FUTURE_READ as u32, 2000, 0))
        );
    }

    #[test]
    fn m12e_alpha_wake_queue_drops_set_key_when_last_entry_removed() {
        // Prevents the map from growing without bound if a session
        // fires many wakes for many distinct sets over its lifetime.
        let q = make_wake_queue();
        for set in 0..64_u32 {
            enqueue(&q, set, (0, set, 0));
        }
        assert_eq!(q.lock().len(), 64);
        for set in 0..64_u32 {
            let _ = drain(&q, set);
        }
        assert!(q.lock().is_empty(), "all set keys freed after drain");
    }

    #[test]
    fn tier_b_reset_for_new_task_ends_in_flight_and_clears_implicit() {
        // Legacy tier-A entrypoint must still work — tier-A callers
        // used it to guarantee an empty slot before a fresh lift.
        let mut t = AsyncTaskTable::default();
        // Touch implicit slots.
        t.set_context(0, 111);
        // Also start (and forget to end) an explicit task.
        t.begin_task();
        t.set_context(0, 222);
        // Reset should end the in-flight task AND clear implicit.
        t.reset_for_new_task();
        assert!(t.current_task().is_none());
        assert_eq!(t.get_context(0), 0);
        assert!(!t.task_return_completed());
        assert!(t.take_return_value().is_none());
    }

    // -----------------------------------------------------------------
    // Wall 11 (provider-side ordering translation) — see
    // [`extract_iface_func_names`] and the canon-lower Instance-typed
    // arm in [`Runtime::synthesize_canon_lower_func`].
    //
    // A wac composition satisfies a nested-component's subset-typed
    // import from the outer component's FULL-typed HostCallback
    // provider. The nested's canon-lower on any subset export must
    // dispatch through the FULL provider's function-name ordering (the
    // JS-side host-provider registered against the FULL interface) —
    // not the subset's local Func-export index. These tests pin the
    // helper that extracts the FULL ordering.
    // -----------------------------------------------------------------

    #[test]
    fn wall11_extract_iface_func_names_orders_by_wire_export_order() {
        // Build a component with a single instance-typed import whose
        // body declares three funcs in wire order:
        //   a-func, b-func, c-func
        // extract_iface_func_names must return them in that exact
        // order — that is the ordering the FULL provider (JS host)
        // registered against, so a subset's projected_name lookup
        // must find them by index.
        use alloc::sync::Arc;
        use wasmcm_ir::instances::{Origin, ResolvedRef};
        use wasmcm_ir::{
            ComponentTypeExtern, Import, InstanceTypeBody, InstanceTypeDecl,
        };
        let mut c = Component::empty(0);
        // Placeholder func type (params/result irrelevant here).
        let func_ty = FuncType {
            params: alloc::boxed::Box::from([] as [(wasmcm_ir::StringId, ValType); 0]),
            result: Some(ValType::Prim(PrimValType::U32)),
            is_async: false,
        };
        c.types.push(TypeDef::Func(func_ty.clone()));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(0)));
        let a_name = c.strings.intern("a-func");
        let b_name = c.strings.intern("b-func");
        let c_name = c.strings.intern("c-func");
        let iface_body = InstanceTypeBody {
            decls: alloc::boxed::Box::from([
                InstanceTypeDecl::Export {
                    name: a_name,
                    ty: ComponentTypeExtern::Func(TypeIdx(0)),
                },
                InstanceTypeDecl::Export {
                    name: b_name,
                    ty: ComponentTypeExtern::Func(TypeIdx(0)),
                },
                InstanceTypeDecl::Export {
                    name: c_name,
                    ty: ComponentTypeExtern::Func(TypeIdx(0)),
                },
            ]),
        };
        c.types.push(TypeDef::Instance(iface_body));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(1)));
        // Register the import so component.imports is populated —
        // extract_iface_func_names only reads the type body, not
        // component.imports directly, but the outer instantiate path
        // walks imports to find the ty ordinal, so we mirror the wire.
        c.imports.push(Import {
            name: wasmcm_ir::ExternName {
                name: "iface:test/multi@0.1.0".into(),
                attrs: alloc::boxed::Box::from([] as [wasmcm_ir::ExternAttribute; 0]),
            },
            ty: ExternType::Instance(TypeIdx(1)),
        });
        // Also register instance-space so the wire is internally
        // consistent (this happens naturally in production but we
        // reproduce it here so future test-side invariants stay stable).
        c.instances_by_idx
            .push(ResolvedRef::new(Origin::Import(0)));
        // Silence Arc unused warning — extract_iface_func_names takes
        // a &Component reference; the Arc wrap mirrors production.
        let _ = Arc::new(&c);
        let names = extract_iface_func_names(&c, TypeIdx(1));
        assert_eq!(
            names,
            alloc::vec!["a-func".to_string(), "b-func".to_string(), "c-func".to_string()],
            "Wall 11: extract_iface_func_names must return func-export names in wire order"
        );
    }

    #[test]
    fn wall11_extract_iface_func_names_skips_non_func_exports_and_types() {
        // Type/alias decls and non-func exports (resources, types)
        // must not contribute to the returned ordering — the JS
        // provider only registers func slots, so only func-typed
        // exports count.
        use wasmcm_ir::instances::{Origin, ResolvedRef};
        use wasmcm_ir::{
            ComponentTypeExtern, InstanceTypeBody, InstanceTypeDecl, TypeBound,
        };
        let mut c = Component::empty(0);
        let func_ty = FuncType {
            params: alloc::boxed::Box::from([] as [(wasmcm_ir::StringId, ValType); 0]),
            result: Some(ValType::Prim(PrimValType::U32)),
            is_async: false,
        };
        c.types.push(TypeDef::Func(func_ty));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(0)));
        let variant_body = TypeDef::Defined(wasmcm_ir::DefValType::Variant(
            alloc::boxed::Box::from([wasmcm_ir::VariantCase {
                name: c.strings.intern("only-case"),
                ty: None,
                refines: None,
            }]),
        ));
        c.types.push(variant_body.clone());
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(1)));
        let err_name = c.strings.intern("some-error");
        let f_name = c.strings.intern("only-func");
        let iface_body = InstanceTypeBody {
            decls: alloc::boxed::Box::from([
                // Type decl — grows local type space, does NOT count
                // as a provider slot.
                InstanceTypeDecl::Type(alloc::boxed::Box::new(variant_body)),
                // Type-typed export — does NOT count as a provider
                // slot (this is `some-error = variant {…}` shape).
                InstanceTypeDecl::Export {
                    name: err_name,
                    ty: ComponentTypeExtern::Type(TypeBound::Eq(TypeIdx(0))),
                },
                // Func-typed export — the ONE provider slot.
                InstanceTypeDecl::Export {
                    name: f_name,
                    ty: ComponentTypeExtern::Func(TypeIdx(0)),
                },
            ]),
        };
        c.types.push(TypeDef::Instance(iface_body));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(2)));
        let names = extract_iface_func_names(&c, TypeIdx(2));
        assert_eq!(
            names,
            alloc::vec!["only-func".to_string()],
            "Wall 11: type decls and non-func exports must not contribute to the \
             provider's func-slot ordering — only Export{{ty: Func(_)}} entries count"
        );
    }

    // -----------------------------------------------------------------
    // Wall 20 (own<T> lower through the HostCallback trampoline)
    // -----------------------------------------------------------------
    //
    // Wall 20 surfaces at the wac-composed adopt-mode pipeline when the
    // ORT provider (satisfied via `ImportedInstance::HostCallback`)
    // returns an `own<session>` handle for
    // `host:onnx-runtime/runtime.session.load`. The result-side
    // `store_value_at_dyn` walker reaches `DefValType::Own(TypeIdx(0))`
    // in the interface's LOCAL type space (the interface declares an
    // abstract `type (sub resource) session` at local slot 0) and asks
    // `resolve_resource_id_local` for the outer `ResourceId`. Wall 20's
    // failure shape was that the trampoline's `ResourceCtx.local_to_outer_res`
    // was hardwired to `None`, so the wall-12 outer-preimage fallback
    // never fired and the walker fell through to `resources.resource_id(
    // TypeIdx(0))` against the OUTER type space — where TypeIdx(0) is
    // not a resource, surfacing as `UnknownResourceType { type_idx:
    // TypeIdx(0) }`.
    //
    // The fix threads `local_to_outer` from
    // [`resolve_interface_func_slot`] through
    // [`Runtime::mint_host_callback_handle_with_local`] →
    // [`Runtime::mint_host_callback_handle_memfull`] (and its async
    // sibling) into the trampoline's ResourceCtx capture. This test
    // pins the upstream half of the plumbing: given a wall-20-shaped
    // interface (abstract sub-resource + func returning `own<T>` for it)
    // and a matching outer `Alias::InstanceExport { sort: Type, name:
    // "session" }` slot at outer TypeIdx `k`, `resolve_interface_func_slot`
    // returns a `local_to_outer` vec whose slot for the func's ref
    // TypeIdx carries `Some(TypeIdx(k))` — exactly the preimage the
    // trampoline's `resolve_resource_id_local` needs to succeed. The
    // downstream half (that `resolve_resource_id_local` consumes the
    // preimage to reach the outer `ResourceId`) is pinned by
    // [`marshal::wall_12_layout_tests::wall_12_resolve_resource_id_local_uses_outer_preimage_for_abstract_slot`].
    #[test]
    fn wall_20_resolve_interface_func_slot_lifts_alias_instanceexport_onto_abstract_resource() {
        use wasmcm_ir::instances::{Origin, ResolvedRef};
        use wasmcm_ir::{
            Alias, ComponentTypeExtern, DefValType, Import, InstanceTypeBody,
            InstanceTypeDecl, TypeBound, TypeDef,
        };
        // Layout mirrors the wire wit-bindgen emits for wac-composed
        // host-side resource-returning imports (e.g.
        // host:onnx-runtime/runtime.session.load):
        //
        //   Interface body (Instance type):
        //     local 0: (export "session" (type (sub resource)))
        //       -> local_types[0] = None (abstract)
        //     local 1: type load-ty = func(x: u32) -> own<local[0]>
        //       -> TypeDef::Func(...)
        //     Export "load" (func local[1])
        //
        //   Outer types_by_idx:
        //     [0] Origin::Definition — the Instance body
        //     [1] Origin::Alias(k) — Alias::InstanceExport
        //           { sort: Type, instance: 0, name: "session" }
        //       -> this is the OUTER preimage of the interface's
        //          abstract sub-resource export.
        let mut c = Component::empty(0);
        let session_name = c.strings.intern("session");
        let load_name = c.strings.intern("load");
        let x_name = c.strings.intern("x");
        // Slot 0 of the outer's `types` (and types_by_idx) — the
        // interface body. Refs inside its InstanceTypeBody live in
        // the interface's LOCAL space, not the outer's.
        let load_func_ty = FuncType {
            params: alloc::boxed::Box::from([(x_name, ValType::Prim(PrimValType::U32))]),
            // `own<local[0]>` — local slot 0 (the abstract sub-resource
            // export). The `Ref(TypeIdx(0))` here is INSIDE the
            // Own body, which itself is a Defined type living at
            // local slot 1.
            result: Some(ValType::Ref(TypeIdx(1))),
            is_async: false,
        };
        let iface_body = InstanceTypeBody {
            decls: alloc::boxed::Box::from([
                InstanceTypeDecl::Export {
                    name: session_name,
                    ty: ComponentTypeExtern::Type(TypeBound::SubResource),
                },
                InstanceTypeDecl::Type(alloc::boxed::Box::new(TypeDef::Defined(
                    DefValType::Own(TypeIdx(0)),
                ))),
                InstanceTypeDecl::Type(alloc::boxed::Box::new(TypeDef::Func(load_func_ty))),
                InstanceTypeDecl::Export {
                    name: load_name,
                    ty: ComponentTypeExtern::Func(TypeIdx(2)),
                },
            ]),
        };
        c.types.push(TypeDef::Instance(iface_body));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(0)));
        c.imports.push(Import {
            name: wasmcm_ir::ExternName {
                name: "host:onnx-runtime/runtime".into(),
                attrs: alloc::boxed::Box::from([] as [wasmcm_ir::ExternAttribute; 0]),
            },
            ty: ExternType::Instance(TypeIdx(0)),
        });
        c.instances_by_idx
            .push(ResolvedRef::new(Origin::Import(0)));
        // Outer type-idx 1 — Alias::InstanceExport projecting the
        // interface's abstract `session` type export. This is the
        // outer preimage `build_resource_id_index` would key under
        // a synthetic `ResourceId` at type_idx_to_id[1]. The wall-20
        // fix threads this back to the trampoline so a returned
        // handle's on-wire lowering resolves cleanly rather than
        // falling through to the outer's TypeIdx(0) (which points at
        // the Instance body — NOT a resource — surfacing wall 20).
        c.aliases.push(Alias::InstanceExport {
            sort: wasmcm_ir::SortTag::Type,
            instance: 0,
            name: session_name,
        });
        c.types_by_idx.push(ResolvedRef::new(Origin::Alias(0)));
        let (func_slot, _func_ty, local_types, local_to_outer) =
            resolve_interface_func_slot(&c, TypeIdx(0), "load")
                .expect("wall-20 fixture: `load` func-slot must resolve");
        assert_eq!(
            func_slot, 0,
            "the interface has exactly one func-typed export; its \
             subset-local slot must be 0"
        );
        // The abstract sub-resource export lands at local slot 0 with
        // a None body — the local-slot-only path of
        // `resolve_resource_id_local` short-circuits with no direct
        // hit here, forcing the outer-preimage fallback.
        assert!(
            local_types.first().and_then(Clone::clone).is_none(),
            "local slot 0 (the sub-resource export) must have a None body"
        );
        // Wall 20 invariant: the named-export scan in
        // `resolve_interface_func_slot` layered the outer TypeIdx(1)
        // preimage onto local slot 0 by matching the
        // `Alias::InstanceExport { name: "session" }` slot against
        // the interface's type export named `session`. Without this
        // layering the trampoline's ResourceCtx would have no route
        // from local TypeIdx(0) to a valid outer resource id.
        assert_eq!(
            local_to_outer.first().copied().flatten(),
            Some(TypeIdx(1)),
            "wall-20 fix: `resolve_interface_func_slot` must lift the \
             outer `Alias::InstanceExport {{ sort: Type, name: \"session\" }}` \
             slot's TypeIdx onto the interface's abstract sub-resource local \
             slot — the trampoline consumes this via ResourceCtx.local_to_outer_res"
        );
    }

    // -----------------------------------------------------------------
    // M15.7g (eager sentinel for unaliased SubResource exports)
    // -----------------------------------------------------------------
    //
    // Companion to `wall_20_resolve_interface_func_slot_lifts_alias_instanceexport_onto_abstract_resource`.
    // The wall-20 test pins the shape where the outer DOES alias the
    // interface's SubResource; M15.7g pins the shape where the outer
    // does NOT (the wac-plug shim's browser:webgpu/gpu@0.8.0 shape
    // where the shim declares more resources than its Rust body
    // touches). After M15.7g, `resolve_interface_func_slot` layers a
    // sentinel preimage `SUBRES_SYNTH_BASE + slot` onto every
    // SubResource export that the outer-alias scan left as `None` —
    // so the trampoline's `resolve_resource_id_local` decodes the
    // sentinel to a synthetic imported-scope `ResourceId::new(
    // u32::MAX, slot)` rather than falling through to the
    // last-resort M15.7f fallback branch.
    #[test]
    fn m15_7g_resolve_interface_func_slot_layers_sentinel_preimage_on_unaliased_subresource() {
        use wasmcm_ir::instances::{Origin, ResolvedRef};
        use wasmcm_ir::{
            ComponentTypeExtern, DefValType, Import, InstanceTypeBody,
            InstanceTypeDecl, TypeBound, TypeDef,
        };
        // Layout mirrors the wall-20 fixture but OMITS the outer
        // `Alias::InstanceExport { sort: Type, name: "session" }` slot
        // — the interface still exports `session` as an abstract
        // SubResource, but the outer never aliased it.
        let mut c = Component::empty(0);
        let session_name = c.strings.intern("session");
        let load_name = c.strings.intern("load");
        let x_name = c.strings.intern("x");
        let load_func_ty = FuncType {
            params: alloc::boxed::Box::from([(x_name, ValType::Prim(PrimValType::U32))]),
            result: Some(ValType::Ref(TypeIdx(1))),
            is_async: false,
        };
        let iface_body = InstanceTypeBody {
            decls: alloc::boxed::Box::from([
                InstanceTypeDecl::Export {
                    name: session_name,
                    ty: ComponentTypeExtern::Type(TypeBound::SubResource),
                },
                InstanceTypeDecl::Type(alloc::boxed::Box::new(TypeDef::Defined(
                    DefValType::Own(TypeIdx(0)),
                ))),
                InstanceTypeDecl::Type(alloc::boxed::Box::new(TypeDef::Func(load_func_ty))),
                InstanceTypeDecl::Export {
                    name: load_name,
                    ty: ComponentTypeExtern::Func(TypeIdx(2)),
                },
            ]),
        };
        c.types.push(TypeDef::Instance(iface_body));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(0)));
        c.imports.push(Import {
            name: wasmcm_ir::ExternName {
                name: "browser:webgpu/gpu@0.8.0".into(),
                attrs: alloc::boxed::Box::from([] as [wasmcm_ir::ExternAttribute; 0]),
            },
            ty: ExternType::Instance(TypeIdx(0)),
        });
        c.instances_by_idx
            .push(ResolvedRef::new(Origin::Import(0)));
        // NB: no outer `Alias::InstanceExport { name: "session" }` slot
        // — the outer never touches the resource from Rust.
        let (func_slot, _func_ty, local_types, local_to_outer) =
            resolve_interface_func_slot(&c, TypeIdx(0), "load")
                .expect("M15.7g fixture: `load` func-slot must resolve");
        assert_eq!(func_slot, 0);
        assert!(
            local_types.first().and_then(Clone::clone).is_none(),
            "local slot 0 (the sub-resource export) must have a None body"
        );
        let outer0 = local_to_outer.first().copied().flatten();
        assert!(
            outer0.is_some(),
            "M15.7g: the sentinel scan must layer a preimage on the \
             unaliased SubResource local slot 0 — the trampoline's \
             ResourceCtx would otherwise have no route to a pass-through id"
        );
        let outer0 = outer0.expect("checked above");
        assert!(
            outer0.0 >= SUBRES_SYNTH_BASE,
            "M15.7g: the layered preimage for an unaliased SubResource \
             must land in the sentinel range [SUBRES_SYNTH_BASE, u32::MAX] \
             (got {outer0:?}) so `resolve_resource_id_local` decodes it \
             to a synthetic imported-scope id rather than probing \
             `type_idx_to_id` for a non-existent outer slot",
        );
        assert_eq!(
            outer0.0 - SUBRES_SYNTH_BASE,
            0,
            "M15.7g: sentinel encoding derives the resource-slot from \
             the local TypeIdx — slot 0 must decode back to slot 0 so \
             the id `ResourceId::new(u32::MAX, 0)` is stable across \
             re-entry into the same trampoline"
        );
    }
}
