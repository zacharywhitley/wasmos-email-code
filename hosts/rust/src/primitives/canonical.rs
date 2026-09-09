//! WIT Canonical-ABI helpers shared by [`super::transport`] and
//! the WIT-wire stubs in [`crate::stubs`].
//!
//! Extracted from `primitives.rs` on 2026-08-23 (mechanical split, no
//! behavioural changes).
//!
//! # Ret area layouts (wit-bindgen 0.36 for wasm32)
//!
//! ```text
//!   result<u64, error>       : 24 bytes  (disc@0, pad, body@8)
//!   result<u32, error>       : 20 bytes  (disc@0, body@4)
//!   result<_,   error>       : 20 bytes  (disc@0, err-body@4)
//!   result<list<u8>, error>  : 20 bytes  (disc@0, body@4)
//!   result<list<u8>, string> : 12 bytes  (disc@0, body@4)
//! ```
//!
//! `error = { tag: u32, message: string, trap-subtag: u32 }` is a
//! 16-byte struct: tag@0, msg_ptr@4, msg_len@8, trap_subtag@12.
//! Strings that live in the ret area (message, list contents) are
//! allocated inside the guest via `cabi_realloc`.

use wasmtime::{AsContextMut, Caller, Memory};

use super::HostState;

/// Import module name wit-bindgen 0.36 emits for the CM-native
/// `wasmos:host/transport@0.1.0` interface (ADR-010 Phase 2A).
pub(super) const WIT_TRANSPORT_MODULE: &str = "wasmos:host/transport@0.1.0";

/// Import module name wit-bindgen 0.36 emits for the CM-native
/// `wasmos:host/embedder-callbacks@0.1.0` interface. Public so
/// `hosts/rust-cm::CmHostedLinker` can register its own real dispatcher
/// against the same wire without redeclaring the constant.
pub const WIT_EMBEDDER_CALLBACKS_MODULE: &str = "wasmos:host/embedder-callbacks@0.1.0";

/// Allocate `size` bytes at `align` inside the guest via the
/// wit-bindgen-emitted `cabi_realloc(0, 0, align, size)` export.
///
/// Returns `None` when the runtime-guest instance isn't registered on
/// [`HostState`], the export is missing, or the allocation surfaces 0.
#[allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]
pub(crate) fn guest_cabi_realloc(
    caller: &mut Caller<'_, HostState>,
    size: u32,
    align: u32,
) -> Option<u32> {
    if size == 0 {
        return Some(0);
    }
    let rg = caller.data().runtime_guest?;
    let f = rg
        .get_typed_func::<(u32, u32, u32, u32), u32>(caller.as_context_mut(), "cabi_realloc")
        .ok()?;
    let ptr = f.call(caller.as_context_mut(), (0, 0, align, size)).ok()?;
    if ptr == 0 {
        None
    } else {
        Some(ptr)
    }
}

/// Write the 16-byte `error` record at `record_ptr`. If `msg` is
/// non-empty a copy is allocated inside the guest via `cabi_realloc`
/// and its `(ptr, len)` recorded in the `message` field; on allocation
/// failure the message is silently dropped (best-effort, tag preserved).
#[allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]
pub(super) fn write_wit_error_record(
    caller: &mut Caller<'_, HostState>,
    mem: Memory,
    record_ptr: u32,
    tag: u32,
    msg: &str,
    trap_sub: u32,
) {
    let mut msg_ptr = 0u32;
    let mut msg_len = 0u32;
    if !msg.is_empty() {
        let msg_bytes = msg.as_bytes();
        if let Some(p) = guest_cabi_realloc(caller, u32::try_from(msg_bytes.len()).unwrap_or(0), 1)
        {
            if mem
                .write(caller.as_context_mut(), p as usize, msg_bytes)
                .is_ok()
            {
                msg_ptr = p;
                msg_len = u32::try_from(msg_bytes.len()).unwrap_or(0);
            }
        }
    }
    let mut buf = [0u8; 16];
    buf[0..4].copy_from_slice(&tag.to_le_bytes());
    buf[4..8].copy_from_slice(&msg_ptr.to_le_bytes());
    buf[8..12].copy_from_slice(&msg_len.to_le_bytes());
    buf[12..16].copy_from_slice(&trap_sub.to_le_bytes());
    let _ = mem.write(caller.as_context_mut(), record_ptr as usize, &buf);
}

/// Write the discriminant byte (padded to 4 bytes) for the ok branch.
#[allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]
pub(super) fn write_wit_ok_disc(mem: Memory, caller: &mut Caller<'_, HostState>, ret_ptr: u32) {
    let _ = mem.write(
        caller.as_context_mut(),
        ret_ptr as usize,
        &0u32.to_le_bytes(),
    );
}

/// Write disc=1 + full error record. `body_offset` is where the error
/// record lives relative to `ret_ptr` (4 for `result<_/u32/list<u8>, error>`,
/// 8 for `result<u64, error>`).
#[allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]
pub(super) fn write_wit_err_result(
    caller: &mut Caller<'_, HostState>,
    mem: Memory,
    ret_ptr: u32,
    body_offset: u32,
    tag: u32,
    msg: &str,
    trap_sub: u32,
) {
    let _ = mem.write(
        caller.as_context_mut(),
        ret_ptr as usize,
        &1u32.to_le_bytes(),
    );
    write_wit_error_record(caller, mem, ret_ptr + body_offset, tag, msg, trap_sub);
}

/// Convenience: write a `result::err(invalid-handle)` value into the
/// ret area at `body_offset` with a canned "<site>: invalid handle" message.
pub(super) fn write_wit_invalid_handle(
    caller: &mut Caller<'_, HostState>,
    mem: Memory,
    ret_ptr: u32,
    body_offset: u32,
    site: &str,
) {
    use crate::errors::HOST_ERR_INVALID_HANDLE;
    let msg = format!("{site}: invalid handle");
    write_wit_err_result(
        caller,
        mem,
        ret_ptr,
        body_offset,
        HOST_ERR_INVALID_HANDLE,
        &msg,
        0,
    );
}
