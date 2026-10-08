//! `impl<E: HostEngine> Runtime<E>` — the runtime's main entry
//! surface + bind-time synthesis machinery.
//!
//! Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! Mechanical move only — no logic changes from the pre-split shape.
//!
//! Contains BOTH `impl<E: HostEngine> Runtime<E>` blocks that lived
//! in lib.rs — split at the top of this arc to keep them adjacent
//! to the `pub struct Runtime<E>` definition, now co-located here:
//!
//!   - First block (~215 lines): constructors + basic accessors
//!     (`new`, `set_adapter_policy`, `adapter_policy`,
//!     `set_marshal_plan_enabled`, `marshal_plan_enabled`,
//!     `adapter_cache_len`, `trampoline_plan_used_count`,
//!     `trampoline_plan_fallback_count`, `__reentrancy_test_enter`,
//!     `force_release_all_reentry_entries_for_recovery`, `engine`,
//!     `engine_mut`)
//!
//!   - Second block (~7900 lines): the entire bind-time synthesis +
//!     dispatch machinery:
//!     * `instantiate` / `instantiate_with_imports` — the public
//!       entry points
//!     * `instantiate_with_ref_imports` — nested/composition path
//!     * `validate_ref_imports` + `import_satisfactions` — extern-
//!       type validation (Wall 7a + girder-handover Layer 1 fixes
//!       live here)
//!     * `mint_host_callback_handle_with_local` — scalar / memfree-
//!       aggregate canon-lower trampoline mint
//!     * `mint_host_callback_handle_memfull` — memory-mode canon-
//!       lower trampoline mint (holdout-3 / holdout-3.5)
//!     * `mint_host_callback_handle_async` — M12e async-lift
//!       trampoline mint
//!     * `synthesize_canon_lower_func` +
//!       `synthesize_lift_to_lower_adapter` — canon-lower / canon-
//!       lift synthesis
//!     * `synthesize_resource_drop_trampoline` +
//!       `synthesize_resource_new_trampoline` +
//!       `synthesize_resource_rep_trampoline` — resource-canon
//!       synthesis
//!     * Various M12c / M12d / M12e async / future / stream
//!       synthesis paths
//!     * `resolve_canon_opts` — canon-opt cache builder
//!     * `try_bind_export` + `try_bind_imported_func_export` —
//!       bind-time export/import wiring
//!     * Adapter cache management
//!
//! `Runtime<E>` struct fields were bumped to `pub(crate)` in the
//! commit before this extraction so the impl methods reach them
//! from a sibling file.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use wasmcm_adapter_gen::generate_lift_adapter;
use wasmcm_canonical::{ComponentValue, CoreValue};
use wasmcm_host_api::engine::HostFuncCallback;
use wasmcm_host_api::{
    ExternBinding, ExternImport, FuncHandle, GlobalHandle, HostEngine, ImportKey, MemoryHandle,
    ModuleHandle, TableHandle, Value,
};
use wasmcm_ir::{
    Alias, Canon, CanonOpts, Component, ComponentInstance, CoreFuncIdx, CoreGlobalIdx,
    CoreInstance, CoreMemIdx, CoreTableIdx, DefValType, ExternType, FuncType, Origin, PrimValType,
    ResourceId, ResourceType, SortIdx, SortTag, TypeBound, TypeDef, TypeIdx, ValType,
};
use wasmcm_resources::InstanceOwner;

use crate::{
    // More function re-exports
    any_shape_needs_memory,
    build_resource_id_index,
    component_func_ty_to_core,
    component_value_to_scalar,
    context_valtype_to_host,
    core_valtype_of,
    detect_wasi_reactor_start_shim,
    export_ascribed_func_type,
    extern_binding_from_source,
    extract_iface_func_names,
    feature_label,
    fingerprint_func_type,
    func_params_need_realloc,
    func_signature_needs_memory,
    future_status,
    gen_error_reason,
    is_scalar_prim,
    // Sibling modules (for `foo::bar` in-body references)
    marshal,
    nospin,
    pack_stream_result,
    parse_core_module_imports,
    plan,
    read_future_handle_arg,
    read_future_read_write_args,
    read_handle_arg,
    read_handle_u32_arg,
    read_ptr_len_args,
    read_rep_arg,
    read_stream_handle_arg,
    read_stream_read_write_args,
    read_waitable_join_args,
    read_waitable_set_handle_arg,
    read_waitable_set_mem_args,
    reentrancy,
    rep_value_to_core,
    resolve_component_arg_source,
    resolve_instance_ordinal_to_nested_idx,
    resolve_instance_ordinal_to_nested_path,
    resolve_instance_type_func_count,
    resolve_interface_func_slot,
    resolve_resource_slot,
    resolve_type_def,
    resolve_type_def_alias_ref,
    resource_rep_core_ty,
    scalar_value_to_component,
    shim_ascribed_func_type,
    // Const + module re-exports
    stream_status,
    string_encoding_tag,
    // Trace helper
    trace_record,
    val_shape_of,
    waitable_event,
    // Type re-exports at crate root
    AdapterCacheEntry,
    AdapterCacheKey,
    AdapterDirection,
    AdapterPolicy,
    AsyncTaskTable,
    CanonResourceRegistry,
    // Function re-exports at crate root
    ComponentTypeResolver,
    DelegateBinding,
    ErrorContextTable,
    ExportBinding,
    ExportBindingKind,
    FutureTable,
    GeneratedAdapter,
    HostCallbackDispatch,
    HostCallbackMemory,
    ImportSatisfaction,
    ImportSource,
    ImportedFuncBinding,
    ImportedInstance,
    InlineCoreInstance,
    InstanceExportBinding,
    InstanceResources,
    LocalBinding,
    LowerCoreSignature,
    NestedInstancePath,
    OuterCtx,
    ParentInstantiationContext,
    PreemptClass,
    RefImportSource,
    ResolvedCanonOpts,
    ResourceSlot,
    Runtime,
    RuntimeCoreInstance,
    RuntimeError,
    RuntimeInstance,
    SharedResourceRegistry,
    SignatureCache,
    StreamReadObs,
    StreamTable,
    StreamWriteObs,
    ValShape,
    WaitableSetError,
    WaitableSetTable,
};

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
        #[cfg(feature = "verification-hooks")]
        crate::verification_hooks::fire(crate::verification_hooks::Phase::ImportsResolved);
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
        #[cfg(feature = "verification-hooks")]
        crate::verification_hooks::fire(crate::verification_hooks::Phase::CoreModulesCompiled {
            count: modules.len(),
        });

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
        #[cfg(feature = "verification-hooks")]
        crate::verification_hooks::fire(crate::verification_hooks::Phase::InstanceAllocated);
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
        let type_idx_to_id: Arc<BTreeMap<u32, ResourceId>> = Arc::new(initial_type_idx_to_id);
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
        let mut deferred_reactor_init: alloc::vec::Vec<FuncHandle> = alloc::vec::Vec::new();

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
                                                let mut rows: alloc::vec::Vec<
                                                    alloc::string::String,
                                                > = alloc::vec::Vec::new();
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
                                                    "source is Engine — bag dump not applicable",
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
                                            canon_rows
                                                .push(alloc::format!("\n    #{i} -> {canon:?}"));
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
                                        for (i, resolved) in
                                            component.types_by_idx.iter().enumerate()
                                        {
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
                                            alias_rows
                                                .push(alloc::format!("\n    #{i} -> {alias:?}"));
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
                        if let Some(_start_idx) = detect_wasi_reactor_start_shim(core_module_bytes)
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
                            core_instances
                                .push(RuntimeCoreInstance::Inline(InlineCoreInstance::default()));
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
                                            Origin::Alias(a) => {
                                                alloc::format!("CoreFunc({cfx:?}) Alias(#{a})")
                                            }
                                            Origin::Canon(c) => {
                                                alloc::format!("CoreFunc({cfx:?}) Canon(#{c})")
                                            }
                                            other => {
                                                alloc::format!("CoreFunc({cfx:?}) origin={other:?}")
                                            }
                                        },
                                        None => alloc::format!("CoreFunc({cfx:?}) <oob>"),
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
                        let Canon::Lift {
                            core_func,
                            ty,
                            opts,
                        } = canon_entry
                        else {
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
                        canon_lift_arg_handles
                            .insert(canon_ordinal, (handle, func_ty, opts_resolved, opts_err));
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
                    let outer_type_idx_to_id_snapshot = Arc::clone(&resources.type_idx_to_id);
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
        #[cfg(feature = "verification-hooks")]
        crate::verification_hooks::fire(crate::verification_hooks::Phase::ExportsBound {
            count: exports.len(),
        });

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
                        ExternType::Type(TypeBound::Eq(type_idx)) => ImportSource::Type(*type_idx),
                        ExternType::Type(TypeBound::SubResource) => {
                            // SubResource has no ordinal; use TypeIdx(0)
                            // as a placeholder — reachable only if a
                            // future emitter path emits SubResource type
                            // imports (wit-js-bindgen's runtime-guest
                            // role does not today).
                            ImportSource::Type(TypeIdx(0))
                        }
                        // Type-only instance imports — identity-only per
                        // roadmap-post-second-adapter §A2. Companion to
                        // the `None` skip in `validate_ref_imports` for
                        // `ExternType::Instance(idx)` whose instance-type
                        // declares zero function exports. Record the
                        // instance-type's own TypeIdx via
                        // `ImportSource::Type` so the introspection diary
                        // preserves the type-identity — the dispatch
                        // surface never touches a zero-function-export
                        // interface. Instance imports that declare any
                        // function exports still hit the
                        // `UnsatisfiedImport` diagnostic below (a real
                        // caller-supplied source is required for those).
                        ExternType::Instance(idx)
                            if resolve_instance_type_func_count(&component, *idx) == Some(0) =>
                        {
                            ImportSource::Type(*idx)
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

        #[cfg(feature = "verification-hooks")]
        crate::verification_hooks::fire(crate::verification_hooks::Phase::InstanceInitialized);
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
}
