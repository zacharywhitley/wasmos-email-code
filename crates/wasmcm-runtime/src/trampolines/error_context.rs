//! `canon error-context.*` trampolines — new, debug-message, drop
//! (M12a).
//!
//! Extracted from `trampolines/mod.rs` as part of the sibling-split
//! reorganisation.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_host_api::{engine::HostFuncCallback, FuncHandle, HostEngine, Value};

use crate::{
    read_handle_u32_arg, read_ptr_len_args, InstanceResources, Runtime, RuntimeError,
};

impl<E: HostEngine> Runtime<E> {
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
}
