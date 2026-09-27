//! Slice 3.7 (2026-09-27) — scalar `Value` ↔ core-Wasm slot
//! byte-frame codec. Matches the wire the runtime-guest's JS
//! transport uses at `wit-js-bindgen/examples/wasmos-browser/
//! src/transport-impl.mjs` (functions `encodeValueFrame` /
//! `decodeValueFrame`):
//!
//! ```text
//! u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } × count
//! ```
//!
//! All little-endian. Tags:
//!
//! * `0` — `HOST_VT_I32`. Value fits in low 32 bits.
//! * `1` — `HOST_VT_I64`.
//! * `2` — `HOST_VT_F32`. Bit-pattern in low 32 bits.
//! * `3` — `HOST_VT_F64`. Bit-pattern in `lo`.
//!
//! Slice 3.7 handles the SCALAR subset of `Value` — the
//! integer/float/bool/char primitives that map directly to a
//! core-Wasm slot. Complex types (String, List, Record,
//! Variant, Option, Result, Resource) need canonical-ABI
//! lowering into guest linear memory + a pointer/length in the
//! slot, which is the Slice 3.9+ scope.

use bytes::Bytes;
use wasmos_runtime_api::Value;

// Match transport-impl.mjs's HOST_VT_* constants.
const HOST_VT_I32: u32 = 0;
const HOST_VT_I64: u32 = 1;
const HOST_VT_F32: u32 = 2;
const HOST_VT_F64: u32 = 3;

const SLOT_BYTES: usize = 24;
const COUNT_HEADER_BYTES: usize = 4;

/// Encode a slice of scalar `Value`s into the wire byte-frame.
/// Returns an error naming the offending value on any complex
/// type (List, Record, Variant, ...).
pub fn encode_value_frame(values: &[Value]) -> Result<Bytes, String> {
    let mut buf = Vec::with_capacity(COUNT_HEADER_BYTES + values.len() * SLOT_BYTES);
    #[allow(clippy::cast_possible_truncation)]
    let count = values.len() as u32;
    buf.extend_from_slice(&count.to_le_bytes());
    for (i, v) in values.iter().enumerate() {
        let (tag, lo) = encode_scalar(v)
            .ok_or_else(|| format!("value at index {i} is not a scalar: {v:?}"))?;
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes()); // pad
        buf.extend_from_slice(&lo.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes()); // hi
    }
    Ok(Bytes::from(buf))
}

fn encode_scalar(v: &Value) -> Option<(u32, u64)> {
    match v {
        Value::Bool(b) => Some((HOST_VT_I32, u64::from(u32::from(*b)))),
        Value::S8(x) => Some((HOST_VT_I32, u64::from(*x as u32))),
        Value::S16(x) => Some((HOST_VT_I32, u64::from(*x as u32))),
        Value::S32(x) => Some((HOST_VT_I32, u64::from(*x as u32))),
        Value::S64(x) => Some((HOST_VT_I64, *x as u64)),
        Value::U8(x) => Some((HOST_VT_I32, u64::from(*x))),
        Value::U16(x) => Some((HOST_VT_I32, u64::from(*x))),
        Value::U32(x) => Some((HOST_VT_I32, u64::from(*x))),
        Value::U64(x) => Some((HOST_VT_I64, *x)),
        Value::F32(x) => Some((HOST_VT_F32, u64::from(x.to_bits()))),
        Value::F64(x) => Some((HOST_VT_F64, x.to_bits())),
        Value::Char(c) => Some((HOST_VT_I32, u64::from(*c as u32))),
        _ => None,
    }
}

/// Decode a byte-frame produced by
/// `wasmcm_call_export_v2` / `callExport` into `Value`s. Slot
/// tag → `Value` variant is a best-effort mapping without WIT
/// type context:
///
/// * I32 → `Value::S32` (sign preserved via `as i32`)
/// * I64 → `Value::S64`
/// * F32 → `Value::F32`
/// * F64 → `Value::F64`
///
/// Callers that need `u32` / `u16` / `u8` shape should cast at
/// their layer with WIT type info. Slice 3.9+ layers WIT-typed
/// decoding on top.
pub fn decode_value_frame(bytes: &[u8]) -> Result<Vec<Value>, String> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if bytes.len() < COUNT_HEADER_BYTES {
        return Err(format!(
            "value frame too short for count header: {}",
            bytes.len()
        ));
    }
    let count = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let need = COUNT_HEADER_BYTES + count * SLOT_BYTES;
    if bytes.len() < need {
        return Err(format!(
            "value frame truncated: need {need}, got {}",
            bytes.len()
        ));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = COUNT_HEADER_BYTES + i * SLOT_BYTES;
        let tag = u32::from_le_bytes(bytes[base..base + 4].try_into().unwrap());
        let lo = u64::from_le_bytes(bytes[base + 8..base + 16].try_into().unwrap());
        out.push(match tag {
            HOST_VT_I32 => Value::S32((lo as u32) as i32),
            HOST_VT_I64 => Value::S64(lo as i64),
            #[allow(clippy::cast_possible_truncation)]
            HOST_VT_F32 => Value::F32(f32::from_bits(lo as u32)),
            HOST_VT_F64 => Value::F64(f64::from_bits(lo)),
            other => {
                return Err(format!(
                    "value frame slot {i} has unsupported tag {other}"
                ))
            }
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_frame_roundtrips() {
        let encoded = encode_value_frame(&[]).unwrap();
        assert_eq!(encoded.len(), 4);
        assert_eq!(&encoded[..], &[0, 0, 0, 0]);
        assert_eq!(decode_value_frame(&encoded).unwrap(), Vec::<Value>::new());
    }

    #[test]
    fn decode_empty_bytes_returns_empty() {
        assert_eq!(decode_value_frame(&[]).unwrap(), Vec::<Value>::new());
    }

    #[test]
    fn scalar_i32_roundtrip_through_decode() {
        let encoded = encode_value_frame(&[Value::S32(-7)]).unwrap();
        assert_eq!(encoded.len(), 4 + 24);
        let decoded = decode_value_frame(&encoded).unwrap();
        assert_eq!(decoded, vec![Value::S32(-7)]);
    }

    #[test]
    fn scalar_u32_encodes_as_i32_slot() {
        // U32 encodes with HOST_VT_I32 tag; decode surfaces as
        // S32 with the same bit pattern (0xFFFF_FFFF as i32 = -1).
        let encoded = encode_value_frame(&[Value::U32(0xFFFF_FFFF)]).unwrap();
        let decoded = decode_value_frame(&encoded).unwrap();
        assert_eq!(decoded, vec![Value::S32(-1)]);
    }

    #[test]
    fn scalar_i64_roundtrip() {
        let encoded = encode_value_frame(&[Value::S64(-1)]).unwrap();
        let decoded = decode_value_frame(&encoded).unwrap();
        assert_eq!(decoded, vec![Value::S64(-1)]);
    }

    #[test]
    fn scalar_f32_bit_pattern_roundtrip() {
        let encoded = encode_value_frame(&[Value::F32(2.5)]).unwrap();
        let decoded = decode_value_frame(&encoded).unwrap();
        assert_eq!(decoded, vec![Value::F32(2.5)]);
    }

    #[test]
    fn scalar_f64_bit_pattern_roundtrip() {
        let encoded = encode_value_frame(&[Value::F64(std::f64::consts::PI)]).unwrap();
        let decoded = decode_value_frame(&encoded).unwrap();
        assert_eq!(decoded, vec![Value::F64(std::f64::consts::PI)]);
    }

    #[test]
    fn multiple_scalars_encode_in_order() {
        let encoded =
            encode_value_frame(&[Value::S32(1), Value::S64(2), Value::F32(3.0)])
                .unwrap();
        assert_eq!(encoded.len(), 4 + 3 * 24);
        let decoded = decode_value_frame(&encoded).unwrap();
        assert_eq!(
            decoded,
            vec![Value::S32(1), Value::S64(2), Value::F32(3.0)]
        );
    }

    #[test]
    fn char_encodes_as_i32_slot() {
        let encoded = encode_value_frame(&[Value::Char('A')]).unwrap();
        let decoded = decode_value_frame(&encoded).unwrap();
        assert_eq!(decoded, vec![Value::S32(65)]);
    }

    #[test]
    fn bool_encodes_as_i32_slot() {
        let encoded =
            encode_value_frame(&[Value::Bool(true), Value::Bool(false)]).unwrap();
        let decoded = decode_value_frame(&encoded).unwrap();
        assert_eq!(decoded, vec![Value::S32(1), Value::S32(0)]);
    }

    #[test]
    fn complex_value_returns_error() {
        let err =
            encode_value_frame(&[Value::String("hi".to_string())]).expect_err("String");
        assert!(err.contains("not a scalar"), "got: {err}");
        let err =
            encode_value_frame(&[Value::List(vec![Value::S32(1)])]).expect_err("List");
        assert!(err.contains("not a scalar"), "got: {err}");
    }

    #[test]
    fn truncated_frame_errors() {
        // Header says 2 slots but only 1 slot worth of body bytes.
        let mut bad = Vec::new();
        bad.extend_from_slice(&2u32.to_le_bytes());
        bad.extend_from_slice(&[0u8; 24]);
        let err = decode_value_frame(&bad).expect_err("truncated");
        assert!(err.contains("truncated"), "got: {err}");
    }
}
