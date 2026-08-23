//! Wall 8: host-func synthesis dispatch.
//!
//! The mirror side of `HostEngineWasm::create_host_func`: whenever the
//! host invokes a synthesised func handle it minted for us, it comes
//! back through this export. The export decodes the value-frame args,
//! looks up the closure the guest stashed under `callback_id` in the
//! [`host_func_registry`] singleton, runs it, and encodes the results
//! back into a fresh dispatch-scratch frame the host reads + frees.
//!
//! Wire encoding of the value frame matches the one `host_call` uses:
//! `u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } * count`. Same
//! per-value 24-byte stride the runtime already speaks in both
//! directions, so a host adapter that already implements `host_call`
//! can share its codec verbatim.

#![allow(
    clippy::cast_ptr_alignment,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_lossless,
    clippy::match_same_arms,
)]

use alloc::string::String;
use alloc::vec::Vec;

use crate::allocator::dispatch_alloc;
use crate::host_func_registry;
use crate::host_imports as h;

use super::entry_points::write_err;


/// Dispatch a host-invoked call for a `create_host_func`-synthesised
/// handle. Called by the host adapter's synthetic-func trampoline when
/// the guest-side runtime hands the resulting handle to another
/// instantiation as an `ExternBinding::CoreFunc` import.
///
/// # Safety
///
/// `args_frame_ptr` must reference a valid guest-memory value-frame
/// buffer of `args_frame_len` bytes. `out_result_ptr_slot` and
/// `out_result_len_slot` must each reference a writable `u32` (4-byte
/// aligned). `out_err_ptr` must reference a writable 16-byte err slot
/// (or be zero to opt out of diagnostics).
#[no_mangle]
pub extern "C" fn wasmcm_dispatch_host_func(
    callback_id: u64,
    args_frame_ptr: u32,
    args_frame_len: u32,
    out_result_ptr_slot: u32,
    out_result_len_slot: u32,
    out_err_ptr: u32,
) -> u32 {
    // SAFETY: single-threaded registry lookup; the clone releases the
    // borrow before we invoke the callback.
    let Some(cb) = (unsafe { host_func_registry::get(callback_id) }) else {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID_HANDLE,
            "wasmcm_dispatch_host_func: unknown callback id",
            0,
        );
        // SAFETY: caller warrants writable 4-byte regions.
        unsafe {
            core::ptr::write_unaligned(out_result_ptr_slot as *mut u32, 0);
            core::ptr::write_unaligned(out_result_len_slot as *mut u32, 0);
        }
        return 0;
    };
    let args = match decode_value_frame(args_frame_ptr, args_frame_len) {
        Ok(v) => v,
        Err(msg) => {
            write_err(out_err_ptr, h::HOST_ERR_INVALID, msg, 0);
            unsafe {
                core::ptr::write_unaligned(out_result_ptr_slot as *mut u32, 0);
                core::ptr::write_unaligned(out_result_len_slot as *mut u32, 0);
            }
            return 0;
        }
    };
    let results = match (cb)(&args) {
        Ok(r) => r,
        Err(err) => {
            let (tag, msg, sub) = err_of_engine(&err);
            write_err(out_err_ptr, tag, &msg, sub);
            unsafe {
                core::ptr::write_unaligned(out_result_ptr_slot as *mut u32, 0);
                core::ptr::write_unaligned(out_result_len_slot as *mut u32, 0);
            }
            return 0;
        }
    };
    if results.is_empty() {
        unsafe {
            core::ptr::write_unaligned(out_result_ptr_slot as *mut u32, 0);
            core::ptr::write_unaligned(out_result_len_slot as *mut u32, 0);
        }
        return 0;
    }
    // Encode the result frame into fresh dispatch scratch. Host reads,
    // then frees via `wasmcm_free(ptr, len)`.
    let frame_len = 4 + 24 * results.len();
    // SAFETY: dispatch scratch; host frees.
    let frame_ptr = unsafe { dispatch_alloc(frame_len, 8) };
    if frame_ptr.is_null() {
        write_err(
            out_err_ptr,
            h::HOST_ERR_IO,
            "dispatch scratch exhausted encoding host-func result frame",
            0,
        );
        unsafe {
            core::ptr::write_unaligned(out_result_ptr_slot as *mut u32, 0);
            core::ptr::write_unaligned(out_result_len_slot as *mut u32, 0);
        }
        return 0;
    }
    #[allow(clippy::cast_possible_truncation)]
    unsafe {
        core::ptr::write_unaligned(frame_ptr.cast::<u32>(), results.len() as u32);
    }
    for (i, v) in results.iter().enumerate() {
        let (tag, lo, hi) = encode_wasmcm_value(*v);
        let entry = unsafe { frame_ptr.add(4 + i * 24) };
        unsafe {
            core::ptr::write_unaligned(entry.cast::<u32>(), tag);
            core::ptr::write_unaligned(entry.add(4).cast::<u32>(), 0);
            core::ptr::write_unaligned(entry.add(8).cast::<u64>(), lo);
            core::ptr::write_unaligned(entry.add(16).cast::<u64>(), hi);
        }
    }
    #[allow(clippy::cast_possible_truncation)]
    unsafe {
        core::ptr::write_unaligned(out_result_ptr_slot as *mut u32, frame_ptr as u32);
        core::ptr::write_unaligned(out_result_len_slot as *mut u32, frame_len as u32);
    }
    0
}

/// Decode a value-frame buffer produced by the host (or written by
/// [`crate::host_engine::HostEngineWasm::call`]) into a
/// [`wasmcm_host_api::Value`] list. Same 24-byte stride layout as the
/// call/host_call frames.
fn decode_value_frame(
    ptr: u32,
    len: u32,
) -> Result<Vec<wasmcm_host_api::Value>, &'static str> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if len < 4 {
        return Err("value frame too short for count header");
    }
    // SAFETY: caller warrants the range.
    let base = ptr as *const u8;
    let count = unsafe { core::ptr::read_unaligned(base.cast::<u32>()) };
    let expected = 4u32.checked_add(count.checked_mul(24).ok_or("value frame overflow")?)
        .ok_or("value frame overflow")?;
    if len < expected {
        return Err("value frame shorter than declared count implies");
    }
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let entry = unsafe { base.add(4 + i as usize * 24) };
        let tag = unsafe { core::ptr::read_unaligned(entry.cast::<u32>()) };
        let lo = unsafe { core::ptr::read_unaligned(entry.add(8).cast::<u64>()) };
        let hi = unsafe { core::ptr::read_unaligned(entry.add(16).cast::<u64>()) };
        out.push(decode_wasmcm_value(tag, lo, hi).ok_or("unknown value tag")?);
    }
    Ok(out)
}

/// Serialise a [`wasmcm_host_api::Value`] into the `(tag, lo, hi)`
/// triple used by the value-frame wire encoding.
fn encode_wasmcm_value(v: wasmcm_host_api::Value) -> (u32, u64, u64) {
    match v {
        wasmcm_host_api::Value::I32(x) => (h::HOST_VT_I32, u64::from(x as u32), 0),
        wasmcm_host_api::Value::I64(x) => (h::HOST_VT_I64, x as u64, 0),
        wasmcm_host_api::Value::F32(x) => (h::HOST_VT_F32, u64::from(x.to_bits()), 0),
        wasmcm_host_api::Value::F64(x) => (h::HOST_VT_F64, x.to_bits(), 0),
        wasmcm_host_api::Value::V128(x) => (h::HOST_VT_V128, x as u64, (x >> 64) as u64),
        wasmcm_host_api::Value::FuncRef(Some(fh)) => (h::HOST_VT_FUNCREF, fh.to_raw(), 0),
        wasmcm_host_api::Value::FuncRef(None) => (h::HOST_VT_FUNCREF, 0, 0),
        wasmcm_host_api::Value::ExternRef(Some(id)) => (h::HOST_VT_EXTERNREF, id, 0),
        wasmcm_host_api::Value::ExternRef(None) => (h::HOST_VT_EXTERNREF, 0, 0),
    }
}

fn decode_wasmcm_value(tag: u32, lo: u64, hi: u64) -> Option<wasmcm_host_api::Value> {
    Some(match tag {
        h::HOST_VT_I32 => wasmcm_host_api::Value::I32(lo as u32 as i32),
        h::HOST_VT_I64 => wasmcm_host_api::Value::I64(lo as i64),
        h::HOST_VT_F32 => wasmcm_host_api::Value::F32(f32::from_bits(lo as u32)),
        h::HOST_VT_F64 => wasmcm_host_api::Value::F64(f64::from_bits(lo)),
        h::HOST_VT_V128 => wasmcm_host_api::Value::V128((u128::from(hi) << 64) | u128::from(lo)),
        h::HOST_VT_FUNCREF => {
            if lo == 0 {
                wasmcm_host_api::Value::FuncRef(None)
            } else {
                wasmcm_host_api::Value::FuncRef(Some(wasmcm_host_api::FuncHandle::from_raw(lo)))
            }
        }
        h::HOST_VT_EXTERNREF => {
            if lo == 0 {
                wasmcm_host_api::Value::ExternRef(None)
            } else {
                wasmcm_host_api::Value::ExternRef(Some(lo))
            }
        }
        _ => return None,
    })
}

/// Map a [`wasmcm_host_api::Error`] onto the `(tag, msg, trap_subtag)`
/// triple [`write_err`] wants. Mirrors the `err_of_runtime` helper
/// used elsewhere in this module but for a bare engine error rather
/// than a [`RuntimeError`].
pub(super) fn err_of_engine(e: &wasmcm_host_api::Error) -> (u32, String, u32) {
    match e {
        wasmcm_host_api::Error::Malformed(s) => (h::HOST_ERR_MALFORMED, s.clone(), 0),
        wasmcm_host_api::Error::Invalid(s) => (h::HOST_ERR_INVALID, s.clone(), 0),
        wasmcm_host_api::Error::Unlinkable(s) => (h::HOST_ERR_UNLINKABLE, s.clone(), 0),
        wasmcm_host_api::Error::Uninstantiable(s) => (h::HOST_ERR_UNINSTANTIABLE, s.clone(), 0),
        wasmcm_host_api::Error::Compile(s) => (h::HOST_ERR_COMPILE, s.clone(), 0),
        wasmcm_host_api::Error::Trap(code) => {
            let (sub, msg) = match code {
                wasmcm_host_api::TrapCode::Unreachable => {
                    (h::HOST_TRAP_UNREACHABLE, String::new())
                }
                wasmcm_host_api::TrapCode::MemoryOutOfBounds => {
                    (h::HOST_TRAP_MEMORY_OUT_OF_BOUNDS, String::new())
                }
                wasmcm_host_api::TrapCode::TableOutOfBounds => {
                    (h::HOST_TRAP_TABLE_OUT_OF_BOUNDS, String::new())
                }
                wasmcm_host_api::TrapCode::IndirectCallTypeMismatch => {
                    (h::HOST_TRAP_INDIRECT_CALL_TYPE_MISMATCH, String::new())
                }
                wasmcm_host_api::TrapCode::IntegerDivideByZero => {
                    (h::HOST_TRAP_INTEGER_DIVIDE_BY_ZERO, String::new())
                }
                wasmcm_host_api::TrapCode::IntegerOverflow => {
                    (h::HOST_TRAP_INTEGER_OVERFLOW, String::new())
                }
                wasmcm_host_api::TrapCode::InvalidConversionToInteger => {
                    (h::HOST_TRAP_INVALID_CONVERSION_TO_INTEGER, String::new())
                }
                wasmcm_host_api::TrapCode::NullReference => {
                    (h::HOST_TRAP_NULL_REFERENCE, String::new())
                }
                wasmcm_host_api::TrapCode::CastFailure => {
                    (h::HOST_TRAP_CAST_FAILURE, String::new())
                }
                wasmcm_host_api::TrapCode::StackOverflow => {
                    (h::HOST_TRAP_STACK_OVERFLOW, String::new())
                }
                wasmcm_host_api::TrapCode::Interrupted => {
                    (h::HOST_TRAP_INTERRUPTED, String::new())
                }
                wasmcm_host_api::TrapCode::Other(s) => (h::HOST_TRAP_OTHER, s.clone()),
            };
            (h::HOST_ERR_TRAP, msg, sub)
        }
        wasmcm_host_api::Error::UnsupportedFeature(s) => {
            (h::HOST_ERR_UNSUPPORTED, s.clone(), 0)
        }
        wasmcm_host_api::Error::InvalidHandle => {
            (h::HOST_ERR_INVALID_HANDLE, String::new(), 0)
        }
        wasmcm_host_api::Error::Io(s) => (h::HOST_ERR_IO, s.clone(), 0),
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::{decode_wasmcm_value, encode_wasmcm_value};
    use wasmcm_host_api::Value;

    /// Every `Value` arm the `wasmcm_dispatch_host_func` result frame
    /// carries must round-trip through the (tag, lo, hi) triple layout
    /// the wire uses.
    #[test]
    fn wasmcm_value_frame_roundtrip() {
        for v in [
            Value::I32(-1),
            Value::I32(0),
            Value::I32(i32::MAX),
            Value::I64(i64::MIN),
            Value::I64(0),
            Value::F32(f32::from_bits(0x7fc0_0000)),
            Value::F64(f64::from_bits(0x7ff0_0000_0000_0000)),
            Value::V128(0x0123_4567_89ab_cdef_fedc_ba98_7654_3210_u128),
            Value::FuncRef(None),
            Value::ExternRef(Some(0x1234_5678_9abc_def0_u64)),
        ] {
            let (tag, lo, hi) = encode_wasmcm_value(v);
            let back = decode_wasmcm_value(tag, lo, hi).expect("decode round-trip");
            assert_eq!(back, v, "value {v:?} did not round-trip");
        }
    }
}
