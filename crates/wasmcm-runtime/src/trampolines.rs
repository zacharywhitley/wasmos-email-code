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

impl<E: HostEngine> Runtime<E> {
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
    pub(crate) fn synthesize_resource_new_trampoline(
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
    pub(crate) fn synthesize_resource_drop_trampoline(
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
    pub(crate) fn synthesize_resource_rep_trampoline(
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
    pub(crate) fn synthesize_error_context_new_trampoline(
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
    pub(crate) fn synthesize_error_context_debug_message_trampoline(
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
    pub(crate) fn synthesize_error_context_drop_trampoline(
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
    pub(crate) fn synthesize_future_new_trampoline(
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
    pub(crate) fn synthesize_future_read_trampoline(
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
    pub(crate) fn synthesize_future_write_trampoline(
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
    pub(crate) fn synthesize_future_cancel_read_trampoline(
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
    pub(crate) fn synthesize_future_cancel_write_trampoline(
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
    pub(crate) fn synthesize_future_drop_readable_trampoline(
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
    pub(crate) fn synthesize_future_drop_writable_trampoline(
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
    pub(crate) fn synthesize_waitable_set_new_trampoline(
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
    pub(crate) fn synthesize_waitable_join_trampoline(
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
    pub(crate) fn synthesize_waitable_set_poll_trampoline(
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
    pub(crate) fn synthesize_waitable_set_wait_trampoline(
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
    pub(crate) fn synthesize_waitable_set_drop_trampoline(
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
    pub(crate) fn synthesize_task_cancel_trampoline(&mut self) -> Result<FuncHandle, RuntimeError> {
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
    pub(crate) fn synthesize_subtask_cancel_trampoline(&mut self) -> Result<FuncHandle, RuntimeError> {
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
    pub(crate) fn synthesize_subtask_drop_trampoline(&mut self) -> Result<FuncHandle, RuntimeError> {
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
    pub(crate) fn synthesize_stream_new_trampoline(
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
    pub(crate) fn synthesize_stream_read_trampoline(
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
    pub(crate) fn synthesize_stream_write_trampoline(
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
                        // Split the two element-kind paths: `stream<u8>`
                        // does a bulk copy while still holding `reg`, so
                        // it can push into the registry directly; the
                        // memfull walker must release the lock across
                        // `load_value_at_dyn` (which re-enters the same
                        // registry via `ResourceCtx::with_registry` for
                        // handle resolution) and then re-acquire it to
                        // push. Both arms end with an `accepted` count
                        // returned back to the caller.
                        let accepted: usize = if is_u8_element {
                            let bytes = engine_dyn
                                .memory_read(memory, u64::from(src_ptr), take as u64)
                                .map_err(wasmcm_host_api::Error::from)?;
                            let items: alloc::vec::Vec<ComponentValue> =
                                bytes.into_iter().map(ComponentValue::U8).collect();
                            // `reg` is still held from the try_lock at
                            // the top of the callback — push through it
                            // instead of a second try_lock (which would
                            // self-contend and trap).
                            reg.streams.push(raw_handle, items).map_err(|e| {
                                wasmcm_host_api::Error::Trap(
                                    wasmcm_host_api::TrapCode::Other(alloc::format!(
                                        "canon stream.write trampoline: {e}"
                                    )),
                                )
                            })?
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
                            let mut items: alloc::vec::Vec<ComponentValue> =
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
                                items.push(v);
                            }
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
                            reg2.streams.push(raw_handle, items).map_err(|e| {
                                wasmcm_host_api::Error::Trap(
                                    wasmcm_host_api::TrapCode::Other(alloc::format!(
                                        "canon stream.write trampoline: {e}"
                                    )),
                                )
                            })?
                        };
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
    pub(crate) fn synthesize_stream_cancel_read_trampoline(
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
    pub(crate) fn synthesize_stream_cancel_write_trampoline(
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
    pub(crate) fn synthesize_stream_drop_readable_trampoline(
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
    pub(crate) fn synthesize_stream_drop_writable_trampoline(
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
