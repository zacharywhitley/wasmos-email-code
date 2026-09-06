//! `Runtime<E>` canon-lower synthesis cluster — the six fns that
//! resolve canon-lift targets, walk core-func aliases, and synthesize
//! the canon-lower trampoline that dispatches through the host-side
//! callback machinery.
//!
//! Extracted from `runtime_impl.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4
//! (second-pass sibling extraction, followup 4/5).
//!
//! - `resolve_canon_lift_target` — thin wrapper over
//!   `resolve_core_func` for the canon-lift target-func path.
//! - `resolve_core_func` — walk `core_funcs[core_func] → aliases →
//!   core_instances` to obtain the runtime FuncHandle.
//! - `resolve_core_func_with_synth` — canon-lower-aware sibling that
//!   synthesizes the target on demand when the core-func slot is a
//!   canon-lower placeholder.
//! - `resolve_core_func_via_alias` — the shared alias-chain leg used
//!   by both resolvers.
//! - `synthesize_canon_lower_func` — the ~800-line body that mints
//!   the canon-lower trampoline for every wall variant.
//! - `func_type_of_canon_lower_target` — resolves the declared
//!   FuncType for a canon-lower's target import.
//!
//! Promoted `resolve_core_func_with_synth`, `_via_alias`,
//! `synthesize_canon_lower_func`, and `func_type_of_canon_lower_target`
//! to `pub(crate)` for cross-module access from the residual
//! `runtime_impl.rs` orchestration methods.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_host_api::{
    engine::HostFuncCallback, ExternBinding, ExternImport, FuncHandle, HostEngine,
    ImportKey, Value,
};
use wasmcm_ir::{
    Alias, Canon, CanonOpts, Component, ComponentInstance, CoreFuncIdx, CoreInstance,
    ExternType, FuncType, Origin, PrimValType, ResourceId, ResourceType, SortIdx,
    SortTag, TypeDef, TypeIdx, ValType,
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
    /// Walk `core_funcs[core_func] → aliases[..] → core_instances[..]`
    /// to obtain the runtime [`FuncHandle`] for a canon lift's target.
    pub(crate) fn resolve_canon_lift_target(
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
    pub(crate) fn resolve_core_func(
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
    pub(crate) fn resolve_core_func_with_synth(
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
    pub(crate) fn resolve_core_func_via_alias(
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
    pub(crate) fn synthesize_canon_lower_func(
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
                let _shim_local_err = shim_inst
                    .imported_func_handle_opts_and_err(projected_name)
                    .and_then(|(_, _, _, e)| e);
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
                                                     shim_stored_ft={shim_func_ty:?} \
                                                     shim_local_err={shim_local_err:?}",
                                                    expected_ty = expected_sig.core_ty,
                                                    shim_local_err = _shim_local_err,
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
    pub(crate) fn func_type_of_canon_lower_target(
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
}
