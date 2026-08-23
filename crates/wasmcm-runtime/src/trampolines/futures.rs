//! M12b — `canon future.*` tier-A trampolines: allocate, read,
//! write, cancel-read/write, drop-readable/writable.
//!
//! Extracted from `trampolines/mod.rs` as part of the sibling-split
//! reorganisation.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_host_api::{engine::HostFuncCallback, FuncHandle, HostEngine, Value};
use wasmcm_ir::TypeIdx;

use crate::{
    future_status, read_future_handle_arg, read_future_read_write_args,
    InstanceResources, Runtime, RuntimeError,
};

impl<E: HostEngine> Runtime<E> {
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
}
