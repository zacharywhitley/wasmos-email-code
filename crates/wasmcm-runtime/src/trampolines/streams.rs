//! M12d — `canon stream.*` tier-A trampolines: allocate, read,
//! write, cancel-read/write, drop-readable/writable.
//!
//! Extracted from `trampolines/mod.rs` as part of the sibling-split
//! reorganisation.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_canonical::ComponentValue;
use wasmcm_host_api::{engine::HostFuncCallback, FuncHandle, HostEngine, MemoryHandle, Value};
use wasmcm_ir::{Component, DefValType, PrimValType, TypeDef, TypeIdx, ValType};

use crate::{
    marshal, pack_stream_result, read_stream_handle_arg, read_stream_read_write_args,
    stream_status, trace_record, InstanceResources, Runtime, RuntimeCoreInstance,
    RuntimeError, StreamReadObs, StreamWriteObs,
};

impl<E: HostEngine> Runtime<E> {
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
}
