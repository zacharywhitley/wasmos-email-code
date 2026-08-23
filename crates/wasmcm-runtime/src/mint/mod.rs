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

mod synth_lift_lower;
mod with_local;

impl<E: HostEngine> Runtime<E> {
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
