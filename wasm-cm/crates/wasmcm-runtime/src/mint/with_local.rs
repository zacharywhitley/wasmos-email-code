//! `Runtime::mint_host_callback_handle_with_local` — scalar /
//! memfree-aggregate canon-lower trampoline mint. Holdout-3
//! widening lives here.
//!
//! Mechanically extracted from `mint/mod.rs` per the sibling-extract
//! second-pass pattern already applied to `runtime_instance/` and
//! `exports/`. No logic changes from the pre-split shape.
//!
//! The full extracted-from module doc lives in `mint/mod.rs`.

use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use wasmcm_canonical::ComponentValue;
use wasmcm_host_api::{engine::HostFuncCallback, FuncHandle, HostEngine, Value};
use wasmcm_ir::{Component, TypeDef, TypeIdx, ValType};

use crate::{
    any_shape_needs_memory, component_func_ty_to_core, component_value_to_scalar, marshal, plan,
    scalar_value_to_component, HostCallbackDispatch, HostCallbackMemory, InstanceResources,
    LowerCoreSignature, Runtime, RuntimeError, ValShape,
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
        let local_types_opt: Option<&[Option<TypeDef>]> = if local_types.is_empty() {
            None
        } else {
            Some(local_types)
        };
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
            let needs_memory =
                any_shape_needs_memory(param_shapes.iter().chain(result_shape.iter()));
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
        let needs_memory = any_shape_needs_memory(param_shapes.iter().chain(result_shape.iter()));
        if needs_memory || params_spilled || results_spilled {
            let Some(mem_ctx) = memory_ctx else {
                let offender_desc: String = if params_spilled {
                    "params flat sequence exceeds MAX_FLAT_PARAMS — the \
                     canon-lower spill rule collapses all params into a single \
                     i32 retptr into guest memory"
                        .to_string()
                } else if results_spilled {
                    "results flat sequence exceeds MAX_FLAT_RESULTS — the \
                     canon-lower spill rule appends a synthetic i32 retptr to \
                     params and writes results into guest memory"
                        .to_string()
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
                let l2o_ref: Option<&[Option<TypeIdx>]> = if local_to_outer_res_captured.is_empty()
                {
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
                        plan::lift_params_via_plan(plan, args, &mut resources_ctx).map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm canon-lower trampoline: \
                                     lift_params_via_plan: {e:?}"
                            ))
                        })?
                    };
                    let cm_out =
                        (dispatch_captured)(func_idx_in_interface, &cm_args).map_err(|e| {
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
                            let cvs =
                                plan::lower_result_via_plan(plan, &cm_out[0], &mut resources_ctx)
                                    .map_err(|e| {
                                    // Include `func_idx_in_interface`
                                    // + a short kind_str of the value
                                    // the plan tried to lower — turns
                                    // an opaque "expected u32, found
                                    // result" into an actionable trace
                                    // pointing at the exact host func
                                    // whose plan is drifted.
                                    wasmcm_host_api::Error::Invalid(alloc::format!(
                                        "wasmcm canon-lower trampoline (plan, \
                                         func_idx={fi}): lower_result_via_plan \
                                         over value_kind={vk}: {e:?}",
                                        fi = func_idx_in_interface,
                                        vk = cm_out[0].kind_str(),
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
                                let core_vals = marshal::from_host_values(slice).map_err(|e| {
                                    wasmcm_host_api::Error::Invalid(alloc::format!(
                                        "wasmcm canon-lower trampoline: \
                                             from_host_values: {e}"
                                    ))
                                })?;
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
}
