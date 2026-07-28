//! Guest-dispatch callback protocol — spec-encoded frame helpers +
//! real resource constructor + host-side function-binding wiring.
//!
//! # Protocol summary (dispatcher-frame v1)
//!
//! Authoritative source: `docs/dispatcher-frame.md` at the wasm-cm
//! repo root. The guest CM runtime exports three functions:
//!
//! ```text
//! wasmcm_alloc:    (size: u32, align: u32) -> ptr: u32
//! wasmcm_free:     (ptr: u32, size: u32)
//! wasmcm_dispatch: (callback_id: u64, arg_ptr: u32) -> result_ptr: u32
//! ```
//!
//! # Invocation sequence (host adapter, given callback-id + args + sig)
//!
//! ```text
//! 1. arg_size, arg_align = frame_size(sig.params), frame_align(sig.params)
//! 2. arg_ptr = wasmcm_alloc(arg_size, arg_align)
//! 3. write_frame(arg_ptr, sig.params, args)
//! 4. result_ptr = wasmcm_dispatch(callback_id, arg_ptr)
//! 5. results = read_frame(result_ptr, sig.results)
//! 6. wasmcm_free(result_ptr, frame_size(sig.results))
//! 7. wasmcm_free(arg_ptr, arg_size)
//! ```
//!
//! Empty results: `result_ptr` is undefined and MUST NOT be freed.
//! Empty args: implementations MAY skip alloc/free (pass arg_ptr = 0).
//!
//! # Frame layout (per dispatcher-frame v1 §Layout)
//!
//! | val-type   | bytes | align |
//! |------------|------:|------:|
//! | i32        |     4 |     4 |
//! | i64        |     8 |     8 |
//! | f32        |     4 |     4 |
//! | f64        |     8 |     8 |
//! | v128       |    16 |    16 |
//! | funcref    |     8 |     8 |
//! | externref  |     8 |     8 |
//!
//! Frame size = last-value-offset rounded up to frame alignment
//! (= max value alignment; 1 if empty).

use crate::bindings::wasmcm::host::core_engine as ce;
use wasmtime::Val;

/// Metadata for a registered guest-dispatch. Stored in the
/// ResourceTable.
///
/// The `dispatcher_instance_id` is the raw rep of a
/// `Resource<CoreInstance>` — the caller-side view types don't cross
/// this crate's public API, so we store the rep and cast at lookup
/// time. `export_name` is the name of the dispatch export
/// (typically `"wasmcm_dispatch"`).
pub struct GuestDispatch {
    /// Raw rep of the `Resource<CoreInstance>` that owns the dispatch
    /// export. Stored as a rep because the concrete view types don't
    /// cross this crate's public API — cast at lookup time.
    pub dispatcher_instance_id: u32,
    /// Name of the dispatch export — typically `"wasmcm_dispatch"`.
    pub export_name: String,
}

/// Byte size of a single core value type per dispatcher-frame v1.
pub const fn value_bytes(t: &ce::CoreValType) -> u32 {
    match t {
        ce::CoreValType::I32 | ce::CoreValType::F32 => 4,
        ce::CoreValType::I64
        | ce::CoreValType::F64
        | ce::CoreValType::Funcref
        | ce::CoreValType::Externref => 8,
        ce::CoreValType::V128 => 16,
    }
}

/// Natural alignment of a single core value type. For every
/// core-Wasm type dispatcher-frame v1 defines, alignment == bytes.
pub const fn value_align(t: &ce::CoreValType) -> u32 {
    value_bytes(t)
}

/// Compute (frame_size, frame_align) for a sequence of value types
/// per dispatcher-frame v1 §Layout. Empty sequence yields (0, 1).
pub fn frame_layout(types: &[ce::CoreValType]) -> (u32, u32) {
    if types.is_empty() {
        return (0, 1);
    }
    let mut offset: u32 = 0;
    let mut max_align: u32 = 1;
    for t in types {
        let align = value_align(t);
        let bytes = value_bytes(t);
        if align > max_align {
            max_align = align;
        }
        offset = align_up(offset, align);
        offset = offset.saturating_add(bytes);
    }
    let total = align_up(offset, max_align);
    (total, max_align)
}

/// Compute individual field offsets for values in a frame, in order.
/// Returns (offsets, total_size, frame_align).
pub fn frame_offsets(types: &[ce::CoreValType]) -> (Vec<u32>, u32, u32) {
    let mut offsets = Vec::with_capacity(types.len());
    if types.is_empty() {
        return (offsets, 0, 1);
    }
    let mut offset: u32 = 0;
    let mut max_align: u32 = 1;
    for t in types {
        let align = value_align(t);
        let bytes = value_bytes(t);
        if align > max_align {
            max_align = align;
        }
        offset = align_up(offset, align);
        offsets.push(offset);
        offset = offset.saturating_add(bytes);
    }
    let total = align_up(offset, max_align);
    (offsets, total, max_align)
}

const fn align_up(x: u32, align: u32) -> u32 {
    // align is a power of two per the spec; standard alignment formula.
    (x + align - 1) & !(align - 1)
}

/// Encode a list of wasmtime `Val`s into dispatcher-frame v1 byte layout.
/// Panics if `vals.len() != types.len()`; the caller validates that.
/// Funcref/externref carry the low 8 bytes of a null-or-index; MVP
/// treats non-null refs as unsupported and writes zeros for null.
pub fn encode_frame(vals: &[Val], types: &[ce::CoreValType]) -> Vec<u8> {
    assert_eq!(vals.len(), types.len(), "encode_frame arity mismatch");
    let (offsets, total, _align) = frame_offsets(types);
    let mut buf = vec![0u8; total as usize];
    for (i, t) in types.iter().enumerate() {
        let off = offsets[i] as usize;
        match (t, &vals[i]) {
            (ce::CoreValType::I32, Val::I32(v)) => {
                buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
            }
            (ce::CoreValType::I64, Val::I64(v)) => {
                buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
            }
            (ce::CoreValType::F32, Val::F32(bits)) => {
                buf[off..off + 4].copy_from_slice(&bits.to_le_bytes());
            }
            (ce::CoreValType::F64, Val::F64(bits)) => {
                buf[off..off + 8].copy_from_slice(&bits.to_le_bytes());
            }
            (ce::CoreValType::V128, Val::V128(v)) => {
                let raw: u128 = (*v).into();
                buf[off..off + 16].copy_from_slice(&raw.to_le_bytes());
            }
            // Funcref/Externref: MVP writes zero (null); non-null
            // refs across the WIT boundary aren't supported yet.
            (ce::CoreValType::Funcref | ce::CoreValType::Externref, _) => {
                buf[off..off + 8].copy_from_slice(&0u64.to_le_bytes());
            }
            _ => {
                // Type mismatch — leave zeros. The wasmtime call will
                // surface the error at the calling side.
            }
        }
    }
    buf
}

/// Decode a dispatcher-frame v1 byte layout into wasmtime `Val`s.
/// Writes into the pre-sized `out` slice which must have length
/// == types.len(). Panics on length mismatch.
pub fn decode_frame(bytes: &[u8], types: &[ce::CoreValType], out: &mut [Val]) {
    assert_eq!(out.len(), types.len(), "decode_frame arity mismatch");
    let (offsets, _total, _align) = frame_offsets(types);
    for (i, t) in types.iter().enumerate() {
        let off = offsets[i] as usize;
        out[i] = match t {
            ce::CoreValType::I32 => {
                let arr = [bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]];
                Val::I32(i32::from_le_bytes(arr))
            }
            ce::CoreValType::I64 => {
                let mut arr = [0u8; 8];
                arr.copy_from_slice(&bytes[off..off + 8]);
                Val::I64(i64::from_le_bytes(arr))
            }
            ce::CoreValType::F32 => {
                let arr = [bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]];
                Val::F32(u32::from_le_bytes(arr))
            }
            ce::CoreValType::F64 => {
                let mut arr = [0u8; 8];
                arr.copy_from_slice(&bytes[off..off + 8]);
                Val::F64(u64::from_le_bytes(arr))
            }
            ce::CoreValType::V128 => {
                let mut arr = [0u8; 16];
                arr.copy_from_slice(&bytes[off..off + 16]);
                Val::V128(u128::from_le_bytes(arr).into())
            }
            ce::CoreValType::Funcref | ce::CoreValType::Externref => {
                // MVP: null-ref only. See encode_frame note.
                Val::I64(0)
            }
        };
    }
}
