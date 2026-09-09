//! Body for the `env.host_create_host_func` / WIT-wire
//! `host-create-host-func` callback stubs.
//!
//! Extracted from `primitives.rs` on 2026-08-23 (mechanical split, no
//! behavioural changes).
//!
//! Routes back into runtime-guest via its exported
//! `wasmcm_dispatch_host_func(cb_id, args_ptr, args_len,
//! out_result_ptr_slot, out_result_len_slot, out_err_ptr) -> i32`.
//!
//! Wire — args-frame (matches `wit_host_call`'s decode):
//!     [u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } × count]
//!
//! Wire — err slot (matches runtime-guest's `write_err` in
//! `exports.rs`): `[u32 tag, u32 payload_len, u32 payload_ptr, u32 trap_subtag]`.
//!
//! Signals the callback panicked / errored via `wasmtime::Error`,
//! which wasmtime will convert into a Trap the calling wasm body
//! (the async-lift) observes. That matches the pre-task-#10 stub's
//! error-propagation shape.

use wasmtime::{AsContextMut, Caller, Val};

use crate::errors::{HOST_VT_F32, HOST_VT_F64, HOST_VT_I32, HOST_VT_I64};

use super::HostState;

/// Task #10: real body for the callback stub minted by
/// `host-create-host-func`. See the module docstring for the full wire
/// contract.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
pub(super) fn dispatch_m12c_callback(
    caller: &mut Caller<'_, HostState>,
    cb_id: u64,
    args: &[Val],
    results: &mut [Val],
) -> Result<(), wasmtime::Error> {
    let rt_guest = caller
        .data()
        .runtime_guest
        .ok_or_else(|| wasmtime::Error::msg(
            "m12c-callback: HostState.runtime_guest is None — attach the runtime-guest instance before invoking a host-created callback",
        ))?;
    let dispatch = rt_guest
        .get_typed_func::<(u64, u32, u32, u32, u32, u32), u32>(
            caller.as_context_mut(),
            "wasmcm_dispatch_host_func",
        )
        .map_err(|e| {
            wasmtime::Error::msg(format!(
                "m12c-callback: runtime-guest missing wasmcm_dispatch_host_func: {e}"
            ))
        })?;
    let alloc = rt_guest
        .get_typed_func::<(u32, u32), u32>(caller.as_context_mut(), "wasmcm_alloc")
        .map_err(|e| {
            wasmtime::Error::msg(format!(
                "m12c-callback: runtime-guest missing wasmcm_alloc: {e}"
            ))
        })?;
    let mem = rt_guest
        .get_memory(caller.as_context_mut(), "memory")
        .ok_or_else(|| {
            wasmtime::Error::msg(
                "m12c-callback: runtime-guest has no exported memory named 'memory'",
            )
        })?;

    // Encode value-frame from args.
    let count = args.len();
    let frame_len = 4 + count * 24;
    let mut buf: Vec<u8> = Vec::with_capacity(frame_len);
    buf.extend_from_slice(&(count as u32).to_le_bytes());
    for val in args {
        let (tag, lo) = match val {
            Val::I32(v) => (HOST_VT_I32, u64::from(*v as u32)),
            Val::I64(v) => (HOST_VT_I64, *v as u64),
            Val::F32(bits) => (HOST_VT_F32, u64::from(*bits)),
            Val::F64(bits) => (HOST_VT_F64, *bits),
            _ => (HOST_VT_I32, 0u64),
        };
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&lo.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
    }

    // Allocate args frame in guest memory.
    let args_ptr = alloc.call(caller.as_context_mut(), (frame_len as u32, 8))?;
    if args_ptr == 0 {
        return Err(wasmtime::Error::msg(
            "m12c-callback: wasmcm_alloc returned null for args frame",
        ));
    }
    mem.write(caller.as_context_mut(), args_ptr as usize, &buf)?;

    // Allocate output slots: out_result_ptr (u32), out_result_len (u32), out_err (16 bytes) = 24 bytes.
    let out_slots_len: u32 = 24;
    let out_slots_ptr = alloc.call(caller.as_context_mut(), (out_slots_len, 4))?;
    if out_slots_ptr == 0 {
        return Err(wasmtime::Error::msg(
            "m12c-callback: wasmcm_alloc returned null for output slots",
        ));
    }
    // Zero-init the slot region.
    mem.write(caller.as_context_mut(), out_slots_ptr as usize, &[0u8; 24])?;
    let out_result_ptr_slot = out_slots_ptr;
    let out_result_len_slot = out_slots_ptr + 4;
    let out_err_ptr = out_slots_ptr + 8;

    // Call dispatch. Return value is unused per the JS docs; err slot signals success/failure.
    let _ret = dispatch.call(
        caller.as_context_mut(),
        (
            cb_id,
            args_ptr,
            frame_len as u32,
            out_result_ptr_slot,
            out_result_len_slot,
            out_err_ptr,
        ),
    )?;

    // Read err slot (runtime-guest's format: tag | len | ptr | trap_subtag).
    let mut err_buf = [0u8; 16];
    mem.read(caller.as_context_mut(), out_err_ptr as usize, &mut err_buf)?;
    let err_tag = u32::from_le_bytes(err_buf[0..4].try_into().unwrap());
    if err_tag != 0 {
        let payload_len = u32::from_le_bytes(err_buf[4..8].try_into().unwrap()) as usize;
        let payload_ptr = u32::from_le_bytes(err_buf[8..12].try_into().unwrap());
        let trap_subtag = u32::from_le_bytes(err_buf[12..16].try_into().unwrap());
        let mut msg_buf = vec![0u8; payload_len];
        if payload_ptr != 0 && payload_len > 0 {
            let _ = mem.read(caller.as_context_mut(), payload_ptr as usize, &mut msg_buf);
        }
        let msg = String::from_utf8_lossy(&msg_buf);
        return Err(wasmtime::Error::msg(format!(
            "m12c-callback dispatch (cb={cb_id}): tag={err_tag} sub={trap_subtag} msg='{msg}'"
        )));
    }

    // Read out_result_ptr + out_result_len.
    let mut ptr_bytes = [0u8; 4];
    mem.read(
        caller.as_context_mut(),
        out_result_ptr_slot as usize,
        &mut ptr_bytes,
    )?;
    let mut len_bytes = [0u8; 4];
    mem.read(
        caller.as_context_mut(),
        out_result_len_slot as usize,
        &mut len_bytes,
    )?;
    let result_ptr = u32::from_le_bytes(ptr_bytes);
    let result_len = u32::from_le_bytes(len_bytes) as usize;

    if result_len == 0 {
        if !results.is_empty() {
            return Err(wasmtime::Error::msg(format!(
                "m12c-callback (cb={cb_id}): dispatch returned empty frame but stub declares {} result(s)",
                results.len()
            )));
        }
        return Ok(());
    }

    let mut rbuf = vec![0u8; result_len];
    mem.read(caller.as_context_mut(), result_ptr as usize, &mut rbuf)?;
    if rbuf.len() < 4 {
        return Err(wasmtime::Error::msg(format!(
            "m12c-callback (cb={cb_id}): result frame too short ({} bytes)",
            rbuf.len()
        )));
    }
    let rcount = u32::from_le_bytes(rbuf[0..4].try_into().unwrap()) as usize;
    if rcount != results.len() {
        return Err(wasmtime::Error::msg(format!(
            "m12c-callback (cb={cb_id}): expected {} result(s), got {rcount}",
            results.len()
        )));
    }
    for i in 0..rcount {
        let base = 4 + i * 24;
        if base + 24 > rbuf.len() {
            return Err(wasmtime::Error::msg(format!(
                "m12c-callback (cb={cb_id}): result frame truncated at row {i}"
            )));
        }
        let tag = u32::from_le_bytes(rbuf[base..base + 4].try_into().unwrap());
        let lo = u64::from_le_bytes(rbuf[base + 8..base + 16].try_into().unwrap());
        results[i] = match tag {
            HOST_VT_I32 => Val::I32(lo as u32 as i32),
            HOST_VT_I64 => Val::I64(lo as i64),
            HOST_VT_F32 => Val::F32((lo & 0xffff_ffff) as u32),
            HOST_VT_F64 => Val::F64(lo),
            other => {
                return Err(wasmtime::Error::msg(format!(
                    "m12c-callback (cb={cb_id}): unsupported result tag {other} at row {i}"
                )))
            }
        };
    }

    Ok(())
}
