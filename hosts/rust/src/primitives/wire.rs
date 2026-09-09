//! Low-level memory / err-slot / value-tag helpers shared by every
//! primitive installer.
//!
//! Extracted from `primitives.rs` on 2026-08-23 (mechanical split, no
//! behavioural changes). Wire layouts are load-bearing — see the
//! [`super`] docstring for the guest-side contract.

use wasmtime::{AsContextMut, Caller, Memory};

use crate::errors::{
    HOST_OK, HOST_VT_F32, HOST_VT_F64, HOST_VT_FUNCREF, HOST_VT_I32, HOST_VT_I64, HOST_VT_V128,
};

use super::HostState;

/// Helper: fetch the caller's `memory` export.
pub(crate) fn caller_memory(caller: &mut Caller<'_, HostState>) -> Option<Memory> {
    caller.get_export("memory").and_then(|e| e.into_memory())
}

/// Write the error slot in caller memory.
///
/// Layout: `u32 tag | u32 sub | u32 msg_ptr | u32 msg_len` (16 bytes).
pub(crate) fn write_err(
    mem: Memory,
    caller: &mut Caller<'_, HostState>,
    err_ptr: u32,
    tag: u32,
    sub: u32,
) {
    if err_ptr == 0 {
        return;
    }
    let mut buf = [0u8; 16];
    buf[0..4].copy_from_slice(&tag.to_le_bytes());
    buf[4..8].copy_from_slice(&sub.to_le_bytes());
    let _ = mem.write(caller.as_context_mut(), err_ptr as usize, &buf);
}

/// Set error slot to `HOST_OK`.
pub(super) fn clear_err(mem: Memory, caller: &mut Caller<'_, HostState>, err_ptr: u32) {
    write_err(mem, caller, err_ptr, HOST_OK, 0);
}

/// Read a byte slice out of caller memory as owned bytes.
pub(super) fn read_bytes(
    mem: Memory,
    caller: &mut Caller<'_, HostState>,
    ptr: u32,
    len: u32,
) -> Option<Vec<u8>> {
    let data = mem.data(&mut *caller);
    let start = ptr as usize;
    let end = start.checked_add(len as usize)?;
    if end > data.len() {
        return None;
    }
    Some(data[start..end].to_vec())
}

/// Read a UTF-8 string out of caller memory (owned).
pub(super) fn read_string(
    mem: Memory,
    caller: &mut Caller<'_, HostState>,
    ptr: u32,
    len: u32,
) -> Option<String> {
    read_bytes(mem, caller, ptr, len).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Write bytes to caller memory.
pub(super) fn write_bytes(
    mem: Memory,
    caller: &mut Caller<'_, HostState>,
    ptr: u32,
    src: &[u8],
) -> bool {
    mem.write(caller.as_context_mut(), ptr as usize, src)
        .is_ok()
}

/// Convert wasmtime `ValType` → `HOST_VT_*` tag.
///
/// Note: distinguishing funcref vs externref requires walking the
/// `RefType`'s heap-type kind, which changes between wasmtime minor
/// versions. We map every ref to `HOST_VT_FUNCREF` (matching the JS
/// shim, which likewise cannot introspect the ref subtype via
/// `WebAssembly.Function`).
pub(super) fn tag_for_valtype(vt: &wasmtime::ValType) -> u32 {
    use wasmtime::ValType;
    match vt {
        ValType::I32 => HOST_VT_I32,
        ValType::I64 => HOST_VT_I64,
        ValType::F32 => HOST_VT_F32,
        ValType::F64 => HOST_VT_F64,
        ValType::V128 => HOST_VT_V128,
        ValType::Ref(_) => HOST_VT_FUNCREF,
    }
}
