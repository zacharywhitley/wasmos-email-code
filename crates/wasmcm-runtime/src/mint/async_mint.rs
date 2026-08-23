//! `Runtime::mint_host_callback_handle_async` — M12e async-callback
//! canon-lower trampoline mint.
//!
//! Mechanically extracted from `mint/mod.rs` per the sibling-extract
//! second-pass pattern already applied to `runtime_instance/` and
//! `exports/`. No logic changes from the pre-split shape.
//!
//! Filename is `async_mint.rs` (not `async.rs`) to avoid the reserved
//! `async` keyword in the `mod` declaration.
//!
//! The full extracted-from module doc lives in `mint/mod.rs`.

use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_canonical::ComponentValue;
use wasmcm_host_api::{FuncHandle, HostEngine, Value};
use wasmcm_ir::{Component, TypeDef, TypeIdx};

use crate::{
    component_value_to_scalar, marshal, scalar_value_to_component,
    HostCallbackDispatch, InstanceResources, Runtime, RuntimeError, ValShape,
};

impl<E: HostEngine> Runtime<E> {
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
