//! `Runtime<E>` mint cluster — the three host-callback-handle mint
//! variants plus the interleaved `synthesize_lift_to_lower_adapter`.
//!
//! Extracted from `runtime_impl.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4
//! (second-pass sibling extraction, followup 6/5 — the final one).
//!
//! - `mint_host_callback_handle_with_local` (~670 LOC) — scalar /
//!   memfree-aggregate canon-lower trampoline mint. Holdout-3
//!   widening lives here.
//! - `synthesize_lift_to_lower_adapter` (~589 LOC) — canon-lift
//!   synthesis, interleaved between the mint variants in the
//!   original file order because canon-lower shim generation
//!   reaches for it mid-mint.
//! - `mint_host_callback_handle_memfull` (~817 LOC) — memory-mode
//!   canon-lower trampoline mint (holdout-3 memory-mode path).
//! - `mint_host_callback_handle_async` — M12e async-lift trampoline
//!   mint.
//!
//! All four fns were already `pub(crate)` from the 4/5 landing.
//! Pure mechanical relocation; no visibility change.
//!
//! The order is preserved from `runtime_impl.rs` to keep
//! `git blame -L` cross-references stable.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use wasmcm_canonical::{ComponentValue, CoreValue};
use wasmcm_host_api::{
    engine::HostFuncCallback, ExternBinding, ExternImport, FuncHandle, HostEngine,
    ImportKey, MemoryHandle, Value,
};
use wasmcm_ir::{
    Alias, Canon, CanonOpts, Component, ComponentInstance, CoreFuncIdx, CoreInstance,
    DefValType, ExternType, FuncType, Origin, PrimValType, ResourceId, ResourceType,
    SortIdx, SortTag, TypeDef, TypeIdx, ValType,
};

use crate::{
    any_shape_needs_memory, build_resource_id_index, component_func_ty_to_core,
    component_value_to_scalar, context_valtype_to_host, core_valtype_of,
    export_ascribed_func_type, extern_binding_from_source, extract_iface_func_names,
    feature_label, fingerprint_func_type, func_params_need_realloc,
    func_signature_needs_memory, gen_error_reason, is_scalar_prim,
    marshal, nospin, pack_stream_result, parse_core_module_imports, plan,
    read_future_handle_arg, read_future_read_write_args, read_handle_arg,
    read_handle_u32_arg, read_ptr_len_args, read_rep_arg, read_stream_handle_arg,
    read_stream_read_write_args, read_waitable_join_args, read_waitable_set_handle_arg,
    read_waitable_set_mem_args, rep_value_to_core, resolve_component_arg_source,
    resolve_instance_ordinal_to_nested_idx, resolve_instance_ordinal_to_nested_path,
    resolve_interface_func_slot, resolve_resource_slot, resolve_type_def,
    resolve_type_def_alias_ref, resource_rep_core_ty, scalar_value_to_component,
    shim_ascribed_func_type, stream_status, string_encoding_tag, trace_record,
    val_shape_of, waitable_event,
    AdapterCacheEntry, AdapterCacheKey, AdapterDirection, AdapterPolicy,
    AsyncTaskTable, CanonResourceRegistry, ComponentTypeResolver, DelegateBinding,
    ErrorContextTable, ExportBinding, ExportBindingKind, FutureTable,
    GeneratedAdapter, HostCallbackDispatch, HostCallbackMemory, ImportSource,
    ImportSatisfaction, ImportedFuncBinding, ImportedInstance, InlineCoreInstance,
    InstanceExportBinding, InstanceResources, LocalBinding, LowerCoreSignature,
    NestedInstancePath, OuterCtx, ParentInstantiationContext, PreemptClass,
    RefImportSource, ResolvedCanonOpts, ResourceSlot, Runtime, RuntimeCoreInstance,
    RuntimeError, RuntimeInstance, SharedResourceRegistry, SignatureCache,
    StreamReadObs, StreamTable, StreamWriteObs, ValShape, WaitableSetError,
    WaitableSetTable, future_status,
};

impl<E: HostEngine> Runtime<E> {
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
    pub(crate) fn mint_host_callback_handle_with_local(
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
    pub(crate) fn synthesize_lift_to_lower_adapter(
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
    pub(crate) fn mint_host_callback_handle_memfull(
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
    pub(crate) fn mint_host_callback_handle_async(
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
}
