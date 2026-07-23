//! ComponentValue codec for adapter-wasm-cm's Instance::invoke.
//!
//! Encodes / decodes the runtime-guest wire format documented in
//! wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs. Handles the subset
//! wasmos:runtime/types.value can express — 7 arms:
//!
//!   VI32, VI64, VF32, VF64, VString, VBytes, VNull
//!
//! Frame layout (from runtime-guest codec.rs):
//!   [u32 total_bytes] [u32 count] [encoded_value * count]
//!
//! Per-arm mapping to runtime-guest tags:
//!   VI32(x)     → TAG_S32(5)  + i32 LE
//!   VI64(x)     → TAG_S64(7)  + i64 LE
//!   VF32(x)     → TAG_F32(9)  + u32 bits LE
//!   VF64(x)     → TAG_F64(10) + u64 bits LE
//!   VString(s)  → TAG_STRING(12) + u32 len LE + UTF-8 bytes
//!   VBytes(b)   → TAG_LIST(13) + u32 count LE + (TAG_U8(2) + u8) × count
//!   VNull       → TAG_OPTION(17) + u8(0)
//!
//! On decode, tags outside the 7-arm mapping return InvalidArgument —
//! component returned a value shape wasmos:runtime.value can't express.

use crate::{err, invalid, wasmcm_alloc, wasmcm_free};
use bindings::exports::wasmos::runtime::component_model::{Error, Value};
use bindings::tegmentum::common::errors::ErrorCategory;
use bindings::wasmos::runtime::core::CoreInstance;

use crate::bindings;

// Tags — must stay in sync with wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs.
const TAG_U8: u32 = 2;
const TAG_S32: u32 = 5;
const TAG_S64: u32 = 7;
const TAG_F32: u32 = 9;
const TAG_F64: u32 = 10;
const TAG_STRING: u32 = 12;
const TAG_LIST: u32 = 13;
const TAG_OPTION: u32 = 17;

// Tags accepted on decode-only (component may return these; we only
// need to recognize enough to detect and error cleanly).
const TAG_BOOL: u32 = 0;
const TAG_S8: u32 = 1;
const TAG_U16: u32 = 4;
const TAG_U32: u32 = 6;
const TAG_U64: u32 = 8;
const TAG_CHAR: u32 = 11;
const TAG_RECORD: u32 = 14;
const TAG_TUPLE: u32 = 15;
const TAG_VARIANT: u32 = 16;
const TAG_RESULT: u32 = 18;
const TAG_FLAGS: u32 = 19;
const TAG_ENUM: u32 = 20;
const TAG_OWN: u32 = 21;
const TAG_BORROW: u32 = 22;

/// Encode a Value list into a runtime-guest frame, alloc a buffer in
/// runtime-guest memory, and write it there. Returns (ptr, len).
///
/// Empty values → returns (0, 0). Caller passes args_ptr=0, args_len=0
/// to wasmcm_call_export_v2 which the runtime-guest treats as empty.
pub fn encode_args(rt: &CoreInstance, values: &[Value]) -> Result<(u32, u32), Error> {
    if values.is_empty() {
        return Ok((0, 0));
    }
    let mut buf = Vec::with_capacity(16 + values.len() * 8);
    buf.extend_from_slice(&[0u8; 4]); // total_bytes header, patched below
    put_u32(&mut buf, values.len() as u32); // count
    for v in values {
        encode_value(&mut buf, v)?;
    }
    let total = buf.len() as u32;
    buf[..4].copy_from_slice(&total.to_le_bytes());

    let ptr = wasmcm_alloc(rt, total, 4)?;
    let written = rt
        .write_memory(ptr, &buf)
        .map_err(|e| err(e.category, format!("write args frame: {}", e.message)))?;
    if written as usize != buf.len() {
        wasmcm_free(rt, ptr, total);
        return Err(invalid(format!(
            "short write to runtime-guest memory: {written}/{}",
            buf.len()
        )));
    }
    Ok((ptr, total))
}

/// Decode the result frame runtime-guest returned. Frees the frame's
/// backing buffer via wasmcm_free. Returns the decoded Value list.
///
/// A `frame_ptr` of 0 means "no results, no error" (per runtime-guest
/// wasmcm_call_export_v2 docstring) — caller checks err_ptr separately.
pub fn decode_results(rt: &CoreInstance, frame_ptr: u32) -> Result<Vec<Value>, Error> {
    if frame_ptr == 0 {
        return Ok(Vec::new());
    }
    let header = rt
        .read_memory(frame_ptr, 4)
        .map_err(|e| err(e.category, format!("read result total_bytes: {}", e.message)))?;
    if header.len() < 4 {
        return Err(invalid("result frame header truncated"));
    }
    let total_bytes = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    if total_bytes < 8 {
        wasmcm_free(rt, frame_ptr, total_bytes);
        return Err(invalid(format!(
            "result frame total_bytes={total_bytes} < 8"
        )));
    }
    let frame = rt
        .read_memory(frame_ptr, total_bytes)
        .map_err(|e| err(e.category, format!("read result frame: {}", e.message)))?;
    wasmcm_free(rt, frame_ptr, total_bytes);

    if frame.len() < total_bytes as usize {
        return Err(invalid(format!(
            "short read of result frame: {}/{}",
            frame.len(),
            total_bytes
        )));
    }

    let mut cur = 4usize; // skip total_bytes
    let count = get_u32(&frame, &mut cur)? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(decode_value(&frame, &mut cur)?);
    }
    Ok(out)
}

// -----------------------------------------------------------------------------
// Encoder
// -----------------------------------------------------------------------------

fn encode_value(buf: &mut Vec<u8>, v: &Value) -> Result<(), Error> {
    match v {
        Value::VI32(x) => {
            put_u32(buf, TAG_S32);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        Value::VI64(x) => {
            put_u32(buf, TAG_S64);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        Value::VF32(x) => {
            put_u32(buf, TAG_F32);
            buf.extend_from_slice(&x.to_bits().to_le_bytes());
        }
        Value::VF64(x) => {
            put_u32(buf, TAG_F64);
            buf.extend_from_slice(&x.to_bits().to_le_bytes());
        }
        Value::VString(s) => {
            put_u32(buf, TAG_STRING);
            put_u32(buf, s.len() as u32);
            buf.extend_from_slice(s.as_bytes());
        }
        Value::VBytes(b) => {
            // List<U8>: verbose (5 bytes per byte) but self-describing
            // and matches how the runtime-guest codec expresses bytes.
            put_u32(buf, TAG_LIST);
            put_u32(buf, b.len() as u32);
            for &byte in b {
                put_u32(buf, TAG_U8);
                buf.push(byte);
            }
        }
        Value::VNull => {
            put_u32(buf, TAG_OPTION);
            buf.push(0);
        }
    }
    Ok(())
}

fn put_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

// -----------------------------------------------------------------------------
// Decoder
// -----------------------------------------------------------------------------

fn decode_value(bytes: &[u8], cur: &mut usize) -> Result<Value, Error> {
    let tag = get_u32(bytes, cur)?;
    match tag {
        TAG_S32 => Ok(Value::VI32(i32::from_le_bytes(get_arr::<4>(bytes, cur)?))),
        TAG_S64 => Ok(Value::VI64(i64::from_le_bytes(get_arr::<8>(bytes, cur)?))),
        TAG_F32 => Ok(Value::VF32(f32::from_bits(u32::from_le_bytes(get_arr::<4>(bytes, cur)?)))),
        TAG_F64 => Ok(Value::VF64(f64::from_bits(u64::from_le_bytes(get_arr::<8>(bytes, cur)?)))),
        TAG_STRING => {
            let len = get_u32(bytes, cur)? as usize;
            if *cur + len > bytes.len() {
                return Err(invalid("string payload truncated"));
            }
            let s = std::str::from_utf8(&bytes[*cur..*cur + len])
                .map_err(|_| invalid("string payload not valid UTF-8"))?;
            *cur += len;
            Ok(Value::VString(s.to_string()))
        }
        TAG_LIST => decode_list(bytes, cur),
        TAG_OPTION => match get_u8(bytes, cur)? {
            0 => Ok(Value::VNull),
            1 => {
                // Option::Some — unwrap the inner and return that.
                // Loses "wrapped in option" info; caller shouldn't rely
                // on it since wasmos:runtime.value has no Option arm.
                decode_value(bytes, cur)
            }
            b => Err(invalid(format!("invalid option discriminant: {b}"))),
        },
        // Widened numerics — accept and lossy-fit to nearest Value arm.
        TAG_BOOL => match get_u8(bytes, cur)? {
            0 => Ok(Value::VI32(0)),
            1 => Ok(Value::VI32(1)),
            b => Err(invalid(format!("invalid bool discriminant: {b}"))),
        },
        TAG_S8 => Ok(Value::VI32(i32::from(get_u8(bytes, cur)? as i8))),
        TAG_U8 => Ok(Value::VI32(i32::from(get_u8(bytes, cur)?))),
        TAG_U16 => Ok(Value::VI32(i32::from(u16::from_le_bytes(get_arr::<2>(bytes, cur)?)))),
        TAG_U32 => Ok(Value::VI32(u32::from_le_bytes(get_arr::<4>(bytes, cur)?) as i32)),
        TAG_U64 => Ok(Value::VI64(u64::from_le_bytes(get_arr::<8>(bytes, cur)?) as i64)),
        TAG_CHAR => {
            let cp = get_u32(bytes, cur)?;
            Ok(Value::VI32(cp as i32))
        }
        // Shapes wasmos:runtime.value can't express — surface as error.
        TAG_RECORD | TAG_TUPLE | TAG_VARIANT | TAG_RESULT | TAG_FLAGS | TAG_ENUM | TAG_OWN
        | TAG_BORROW => Err(err(
            ErrorCategory::Unsupported,
            format!(
                "component returned tag {tag} — wasmos:runtime/types.value has no arm for this. \
                 Consumer needs a richer value type."
            ),
        )),
        other => Err(invalid(format!("unknown tag {other}"))),
    }
}

fn decode_list(bytes: &[u8], cur: &mut usize) -> Result<Value, Error> {
    let count = get_u32(bytes, cur)? as usize;
    // Peek: if every element is TAG_U8, this is our VBytes shape.
    // Otherwise it's a real List<T> which wasmos:runtime.value can't express.
    let saved = *cur;
    let mut all_u8 = true;
    for _ in 0..count {
        if *cur + 5 > bytes.len() {
            all_u8 = false;
            break;
        }
        let elem_tag = u32::from_le_bytes([
            bytes[*cur],
            bytes[*cur + 1],
            bytes[*cur + 2],
            bytes[*cur + 3],
        ]);
        if elem_tag != TAG_U8 {
            all_u8 = false;
            break;
        }
        *cur += 5; // tag + u8
    }
    if all_u8 {
        // Restore and read the actual bytes.
        *cur = saved;
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            let _tag = get_u32(bytes, cur)?;
            out.push(get_u8(bytes, cur)?);
        }
        Ok(Value::VBytes(out))
    } else {
        Err(err(
            ErrorCategory::Unsupported,
            "component returned list of non-u8 — wasmos:runtime/types.value only expresses \
             bytes (as list<u8>). Consumer needs a richer value type.",
        ))
    }
}

fn get_u8(bytes: &[u8], cur: &mut usize) -> Result<u8, Error> {
    if *cur >= bytes.len() {
        return Err(invalid("truncated frame"));
    }
    let v = bytes[*cur];
    *cur += 1;
    Ok(v)
}

fn get_u32(bytes: &[u8], cur: &mut usize) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(get_arr::<4>(bytes, cur)?))
}

fn get_arr<const N: usize>(bytes: &[u8], cur: &mut usize) -> Result<[u8; N], Error> {
    if *cur + N > bytes.len() {
        return Err(invalid("truncated frame"));
    }
    let mut out = [0u8; N];
    out.copy_from_slice(&bytes[*cur..*cur + N]);
    *cur += N;
    Ok(out)
}

// -----------------------------------------------------------------------------
// Tests — run against the wire format the runtime-guest expects. These
// are pure-Rust unit tests that don't need a wasm host.
// -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_bytes(v: &Value) -> Vec<u8> {
        let mut buf = Vec::new();
        encode_value(&mut buf, v).unwrap();
        buf
    }

    fn roundtrip_via_wire(v: Value) -> Value {
        let bytes = encode_bytes(&v);
        let mut cur = 0;
        let back = decode_value(&bytes, &mut cur).unwrap();
        assert_eq!(cur, bytes.len(), "consumed all bytes");
        back
    }

    fn assert_i32(v: &Value, want: i32) {
        match v {
            Value::VI32(x) => assert_eq!(*x, want),
            other => panic!("expected VI32({want}), got {other:?}"),
        }
    }

    fn assert_i64(v: &Value, want: i64) {
        match v {
            Value::VI64(x) => assert_eq!(*x, want),
            other => panic!("expected VI64({want}), got {other:?}"),
        }
    }

    fn assert_string(v: &Value, want: &str) {
        match v {
            Value::VString(s) => assert_eq!(s, want),
            other => panic!("expected VString({want:?}), got {other:?}"),
        }
    }

    #[test]
    fn i32_roundtrip() {
        assert_i32(&roundtrip_via_wire(Value::VI32(42)), 42);
        assert_i32(&roundtrip_via_wire(Value::VI32(-1)), -1);
        assert_i32(&roundtrip_via_wire(Value::VI32(i32::MIN)), i32::MIN);
    }

    #[test]
    fn i64_roundtrip() {
        assert_i64(&roundtrip_via_wire(Value::VI64(i64::MIN)), i64::MIN);
    }

    #[test]
    fn f32_nan_bit_preservation() {
        let v = Value::VF32(f32::from_bits(0x7fc0_0001));
        let back = roundtrip_via_wire(v);
        match back {
            Value::VF32(x) => assert_eq!(x.to_bits(), 0x7fc0_0001),
            other => panic!("shape mismatch: {other:?}"),
        }
    }

    #[test]
    fn string_roundtrip() {
        assert_string(&roundtrip_via_wire(Value::VString("hello".into())), "hello");
        assert_string(&roundtrip_via_wire(Value::VString(String::new())), "");
        assert_string(
            &roundtrip_via_wire(Value::VString("naïveté 🙂".into())),
            "naïveté 🙂",
        );
    }

    #[test]
    fn bytes_roundtrip_via_list_u8() {
        let want = vec![1u8, 2, 3, 255, 0];
        match roundtrip_via_wire(Value::VBytes(want.clone())) {
            Value::VBytes(got) => assert_eq!(got, want),
            other => panic!("expected VBytes, got {other:?}"),
        }
    }

    #[test]
    fn null_via_option_none() {
        match roundtrip_via_wire(Value::VNull) {
            Value::VNull => {}
            other => panic!("expected VNull, got {other:?}"),
        }
    }

    #[test]
    fn u32_decodes_via_i32_slot() {
        // Runtime-guest may return TAG_U32 for a wasi u32 export.
        let mut buf = Vec::new();
        put_u32(&mut buf, TAG_U32);
        put_u32(&mut buf, 0xdead_beef);
        let mut cur = 0;
        assert_i32(&decode_value(&buf, &mut cur).unwrap(), 0xdead_beef_u32 as i32);
    }

    #[test]
    fn record_return_surfaces_error() {
        let mut buf = Vec::new();
        put_u32(&mut buf, TAG_RECORD);
        put_u32(&mut buf, 0);
        let mut cur = 0;
        let e = decode_value(&buf, &mut cur).unwrap_err();
        match e.category {
            ErrorCategory::Unsupported => {}
            other => panic!("expected Unsupported, got {other:?}"),
        }
    }

    #[test]
    fn frame_header_size_matches_buffer_len() {
        let values = vec![Value::VI32(1), Value::VI32(2)];
        let mut buf = Vec::new();
        buf.extend_from_slice(&[0u8; 4]);
        put_u32(&mut buf, values.len() as u32);
        for v in &values {
            encode_value(&mut buf, v).unwrap();
        }
        let total = buf.len() as u32;
        buf[..4].copy_from_slice(&total.to_le_bytes());
        // 4 bytes header + 4 bytes count + 2 × (4 tag + 4 payload) = 24
        assert_eq!(buf.len(), 24);
        let stored = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        assert_eq!(stored as usize, buf.len());
    }
}
