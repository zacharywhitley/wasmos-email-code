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
/// `impl<E: HostEngine> Runtime<E>` — both impl blocks (~8130 lines
/// combined) that carry the runtime's main entry surface + bind-time
/// synthesis machinery. Split from `lib.rs` to sit adjacent to the
/// pub struct definition itself which stays in lib.rs. Extracted per
/// rec #4.
mod runtime_impl;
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
pub(crate) use val_shape::{val_shape_of, ScalarKind, ValShape};
// Same rationale as the val_shape re-export block above: keep the
// callsites unqualified after the type_resolve.rs extraction so the
// still-in-lib.rs canon-lower / canon-lift / validate_ref_imports
// paths don't need a `crate::type_resolve::` prefix at every call.
pub(crate) use type_resolve::{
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
pub(crate) use type_needs_memory::{
    func_params_need_realloc, func_signature_needs_memory, type_needs_memory,
};
// ir_helpers re-exports — every fn is `pub(crate)` in the module,
// unqualified here to keep the ~50 callsites unchanged.
pub(crate) use ir_helpers::{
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
pub(crate) use imports::{
    export_ascribed_func_type, shim_ascribed_func_type, ImportSatisfaction, ImportSource,
    OuterCtx, RefImportSource, ResolvedCanonOpts,
};
// interface_slot re-exports.
pub(crate) use interface_slot::{
    extract_iface_func_names, inline_local_type_refs, inline_local_val_ref,
    resolve_interface_func_slot,
};
// resource_slot re-exports.
pub(crate) use resource_slot::{build_resource_id_index, resolve_resource_slot, ResourceSlot};
// binding_types re-exports. `AdapterPolicy` is `pub` at crate root
// (surface on `Runtime::set_adapter_policy`); everything else is
// `pub(crate)`.
pub use binding_types::AdapterPolicy;
// runtime_instance re-exports. `RuntimeInstance` + `WakeSink` are
// `pub` at crate root; the internal state family is `pub(crate)`.
pub use runtime_instance::{RuntimeInstance, WakeSink};
pub(crate) use runtime_instance::{AsyncTaskGuard, SharedAsyncTaskTable};
pub(crate) use binding_types::{
    is_scalar_prim, marshal_align, marshal_size, params_tuple_layout, string_encoding_tag,
    AdapterCacheEntry, AdapterCacheKey, AdapterDirection, CallExportCoreOutcome,
    DefValFingerprint, DelegateBinding, ExportBinding, ExportBindingKind, FuncTypeFingerprint,
    GeneratedAdapter, ImportedFuncBinding, InstanceExportBinding, LocalBinding, ParamSlot,
    ResultSlot, SignatureCache,
};
pub(crate) use canon_helpers::{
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
    pub(crate) engine: E,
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
    pub(crate) next_instance_id: u32,
    /// §15.7 (option A): the runtime-scoped shared async-task table.
    /// Every [`RuntimeInstance`] this runtime produces (outer + nested)
    /// receives a clone of this Arc, so a task.return trampoline
    /// synthesized against the outer's instantiate flow and a
    /// dispatch-loop reader living on the nested instance see the same
    /// table. See [`SharedAsyncTaskTable`] for the rationale.
    pub(crate) async_task: SharedAsyncTaskTable,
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
    pub(crate) adapter_cache: BTreeMap<AdapterCacheKey, AdapterCacheEntry>,
    /// M10 R3 (ADR-007): whether the precompiled marshal plan is
    /// engaged for eligible exports. Default `true`; benches flip it
    /// to `false` to isolate the plan's contribution to the wall-clock
    /// cost from the compiled-adapter wire's contribution.
    pub(crate) plan_enabled: bool,
    /// M10 R1: policy switch for the generated-adapter path. Default
    /// [`AdapterPolicy::AutoCompile`] — every eligible canon-lift
    /// shape is generated + compiled at instantiate time AND
    /// dispatched at call time through the target-import wire
    /// ([`wasmcm_host_api::ExternBinding::CoreFunc`]).
    /// [`AdapterPolicy::Disabled`] skips generation entirely — a
    /// no-cost bypass for callers that want the pre-M10 behaviour.
    pub(crate) adapter_policy: AdapterPolicy,
    /// ADR-015 INV-1 (Gap A + Gap C): the runtime-scoped MAY_ENTER
    /// guard. Shared with every [`RuntimeInstance`] this runtime
    /// produces so cross-instance nesting (outer X → nested Y →
    /// callback-into-X) is caught by a single set of currently-entered
    /// [`InstanceOwner`]s.  See
    /// [`crate::reentrancy`] for the enforcement contract.
    pub(crate) reentrancy: reentrancy::ReentrancyGuard,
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
    pub(crate) trampoline_plan_used_count: Arc<AtomicUsize>,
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
    pub(crate) trampoline_plan_fallback_count: Arc<AtomicUsize>,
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
pub(crate) struct ComponentTypeResolver<'a>(pub(crate) &'a Component);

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
pub(crate) fn resolve_component_arg_source<'a>(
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
pub(crate) struct NestedInstancePath {
    /// Slot in the outer's [`RuntimeInstance::nested_instances`]. When
    /// [`Self::projection`] is empty this is the ordinal of the
    /// aliased-through target; when non-empty this is the ordinal of
    /// the sibling that roots the projection chain.
    pub(crate) nested_idx: usize,
    /// Chain of interface-export names to follow through
    /// instance-typed exports on `nested_instances[nested_idx]`. The
    /// first name is projected first; each subsequent name is projected
    /// off the previous step's resolved sub-instance. Empty for direct
    /// (non-aliased) resolution.
    pub(crate) projection: Vec<String>,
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
pub(crate) fn resolve_instance_ordinal_to_nested_path(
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
pub(crate) fn resolve_instance_ordinal_to_nested_idx(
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

pub(crate) fn feature_label(f: wasmcm_ir::Feature) -> &'static str {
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
