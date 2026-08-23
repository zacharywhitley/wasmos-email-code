//! `Runtime<E>` trampoline synthesis cluster — the 33 fns that mint
//! canon-lower trampolines for every runtime built-in the wasm-cm
//! spec exposes (resource-canon, error-context, future, waitable-set,
//! stream, task, subtask, context, backpressure).
//!
//! Extracted from `runtime_impl.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4
//! (second-pass sibling extraction, followup 5/5).
//!
//! All 33 fns were already `pub(crate)` from the followup 4/5
//! landing (canon-lower dispatches into every trampoline synth via
//! `synthesize_canon_lower_func`'s big match arm) — pure mechanical
//! relocation, no visibility change.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_canonical::ComponentValue;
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

mod error_context;
mod futures;
mod resource;
mod streams;
mod task_subtask;
mod waitable_set;

impl<E: HostEngine> Runtime<E> {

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
    pub(crate) fn synthesize_task_return_trampoline(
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
    pub(crate) fn synthesize_context_get_trampoline(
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
    pub(crate) fn synthesize_context_set_trampoline(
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
    pub(crate) fn synthesize_backpressure_inc_trampoline(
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
    pub(crate) fn synthesize_backpressure_dec_trampoline(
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
}
