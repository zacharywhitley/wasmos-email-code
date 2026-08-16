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
/// Nested-instantiate argument walkers — the small cluster of helpers
/// that resolve `Alias::InstanceExport` / `Alias::CoreExport` chains
/// into concrete arg sources feeding `Runtime::instantiate_component`
/// (`resolve_component_arg_source`,
/// `resolve_alias_func_arg_to_nested_instance`,
/// `canon_lift_arg_host_callback`, `clone_ref_import_source`).
/// Extracted per rec #4.
mod arg_resolve;
/// Per-instance resource-side context types — `PendingPostReturn`,
/// `ImportedResourceDropObserver` / `ImportedDropObservers`, and
/// `InstanceResources`. Extracted per rec #4.
mod instance_state;
/// Nested-instance ordinal resolution + Wall 3 / Wall 4 instance-
/// projection walkers (`NestedInstancePath`,
/// `resolve_instance_ordinal_to_nested_path/idx`,
/// `project_through_instance_chain`, `feature_label`).
/// Extracted per rec #4.
mod nested_instance;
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
// arg_resolve re-exports — nested-instantiate arg walkers, all
// `pub(crate)` in the module.
pub(crate) use arg_resolve::{
    canon_lift_arg_host_callback, clone_ref_import_source,
    resolve_alias_func_arg_to_nested_instance, resolve_component_arg_source,
};
// instance_state re-exports. `PendingPostReturn` and
// `ImportedResourceDropObserver` are truly `pub` at crate root (both
// are surface types callers name); the rest is `pub(crate)`.
pub use instance_state::{ImportedResourceDropObserver, PendingPostReturn};
pub(crate) use instance_state::{ImportedDropObservers, InstanceResources};
// nested_instance re-exports — all `pub(crate)`.
pub(crate) use nested_instance::{
    feature_label, project_through_instance_chain, resolve_instance_ordinal_to_nested_idx,
    resolve_instance_ordinal_to_nested_path, NestedInstancePath,
};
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









#[cfg(test)]
mod tests;
