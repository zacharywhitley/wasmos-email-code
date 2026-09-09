//! ComponentValue codec for wasmcm:host/component-runtime.invoke.
//!
//! Encodes / decodes the runtime-guest wire format documented in
//! wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs. Handles the subset
//! wasmos:runtime/types.value (mirrored here as wasmcm:host/types.value)
//! can express — 7 arms: VI32, VI64, VF32, VF64, VString, VBytes, VNull.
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
//! On decode, tags outside the 7-arm mapping surface as Unsupported
//! error — component returned a shape wasmos:runtime.value can't express.
//!
//! Distinct from guest_dispatch's `encode_frame` / `decode_frame` — that
//! codec handles the dispatcher-frame v1 fixed byte layout for core-Wasm
//! callback protocol. This codec handles the tagged ComponentValue
//! wire for the higher-level component-runtime.invoke path.

use crate::bindings::wasmcm::host::core_engine as ce;
use crate::bindings::wasmcm::host::types as crt;

// Tags — must stay in sync with wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs.
const TAG_BOOL: u32 = 0;
const TAG_S8: u32 = 1;
const TAG_U8: u32 = 2;
const TAG_U16: u32 = 4;
const TAG_S32: u32 = 5;
const TAG_U32: u32 = 6;
const TAG_S64: u32 = 7;
const TAG_U64: u32 = 8;
const TAG_F32: u32 = 9;
const TAG_F64: u32 = 10;
const TAG_CHAR: u32 = 11;
const TAG_STRING: u32 = 12;
const TAG_LIST: u32 = 13;
const TAG_RECORD: u32 = 14;
const TAG_TUPLE: u32 = 15;
const TAG_VARIANT: u32 = 16;
const TAG_OPTION: u32 = 17;
const TAG_RESULT: u32 = 18;
const TAG_FLAGS: u32 = 19;
const TAG_ENUM: u32 = 20;
const TAG_OWN: u32 = 21;
const TAG_BORROW: u32 = 22;

fn invalid(msg: impl Into<String>) -> ce::Error {
    ce::Error::Invalid(msg.into())
}

fn unsupported(msg: impl Into<String>) -> ce::Error {
    ce::Error::UnsupportedFeature(msg.into())
}

/// Encode a list of Values into a runtime-guest frame.
///
/// Empty input returns an empty Vec — caller may pass args_ptr=0
/// / args_len=0 to `wasmcm_call_export_v2` in that case.
pub fn encode_frame(values: &[crt::Value]) -> Vec<u8> {
    if values.is_empty() {
        return Vec::new();
    }
    let mut buf = Vec::with_capacity(16 + values.len() * 8);
    buf.extend_from_slice(&[0u8; 4]); // total_bytes header, patched below
    put_u32(&mut buf, values.len() as u32); // count
    for v in values {
        encode_value(&mut buf, v);
    }
    let total = buf.len() as u32;
    buf[..4].copy_from_slice(&total.to_le_bytes());
    buf
}

/// Decode a runtime-guest frame into a Value list.
///
/// The frame must begin with `[u32 total_bytes] [u32 count]`. The buffer
/// may be exactly `total_bytes` long or longer (extra bytes ignored).
pub fn decode_frame(bytes: &[u8]) -> Result<Vec<crt::Value>, ce::Error> {
    if bytes.len() < 8 {
        return Err(invalid(format!(
            "result frame smaller than 8-byte header: {} bytes",
            bytes.len()
        )));
    }
    let total = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if total > bytes.len() {
        return Err(invalid(format!(
            "frame total_bytes={total} exceeds buffer len={}",
            bytes.len()
        )));
    }
    let mut cur = 4usize;
    let count = get_u32(bytes, &mut cur)? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(decode_value(bytes, &mut cur)?);
    }
    Ok(out)
}

fn encode_value(buf: &mut Vec<u8>, v: &crt::Value) {
    match v {
        crt::Value::VI32(x) => {
            put_u32(buf, TAG_S32);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        crt::Value::VI64(x) => {
            put_u32(buf, TAG_S64);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        crt::Value::VF32(x) => {
            put_u32(buf, TAG_F32);
            buf.extend_from_slice(&x.to_bits().to_le_bytes());
        }
        crt::Value::VF64(x) => {
            put_u32(buf, TAG_F64);
            buf.extend_from_slice(&x.to_bits().to_le_bytes());
        }
        crt::Value::VString(s) => {
            put_u32(buf, TAG_STRING);
            put_u32(buf, s.len() as u32);
            buf.extend_from_slice(s.as_bytes());
        }
        crt::Value::VBytes(b) => {
            put_u32(buf, TAG_LIST);
            put_u32(buf, b.len() as u32);
            for &byte in b {
                put_u32(buf, TAG_U8);
                buf.push(byte);
            }
        }
        crt::Value::VNull => {
            put_u32(buf, TAG_OPTION);
            buf.push(0);
        }
    }
}

fn decode_value(bytes: &[u8], cur: &mut usize) -> Result<crt::Value, ce::Error> {
    let tag = get_u32(bytes, cur)?;
    match tag {
        TAG_S32 => Ok(crt::Value::VI32(i32::from_le_bytes(get_arr::<4>(
            bytes, cur,
        )?))),
        TAG_S64 => Ok(crt::Value::VI64(i64::from_le_bytes(get_arr::<8>(
            bytes, cur,
        )?))),
        TAG_F32 => Ok(crt::Value::VF32(f32::from_bits(u32::from_le_bytes(
            get_arr::<4>(bytes, cur)?,
        )))),
        TAG_F64 => Ok(crt::Value::VF64(f64::from_bits(u64::from_le_bytes(
            get_arr::<8>(bytes, cur)?,
        )))),
        TAG_STRING => {
            let len = get_u32(bytes, cur)? as usize;
            if *cur + len > bytes.len() {
                return Err(invalid("string payload truncated"));
            }
            let s = std::str::from_utf8(&bytes[*cur..*cur + len])
                .map_err(|_| invalid("string payload not valid UTF-8"))?;
            *cur += len;
            Ok(crt::Value::VString(s.to_string()))
        }
        TAG_LIST => decode_list(bytes, cur),
        TAG_OPTION => match get_u8(bytes, cur)? {
            0 => Ok(crt::Value::VNull),
            1 => decode_value(bytes, cur),
            b => Err(invalid(format!("invalid option discriminant: {b}"))),
        },
        TAG_BOOL => match get_u8(bytes, cur)? {
            0 => Ok(crt::Value::VI32(0)),
            1 => Ok(crt::Value::VI32(1)),
            b => Err(invalid(format!("invalid bool discriminant: {b}"))),
        },
        TAG_S8 => Ok(crt::Value::VI32(i32::from(get_u8(bytes, cur)? as i8))),
        TAG_U8 => Ok(crt::Value::VI32(i32::from(get_u8(bytes, cur)?))),
        TAG_U16 => Ok(crt::Value::VI32(i32::from(u16::from_le_bytes(
            get_arr::<2>(bytes, cur)?,
        )))),
        TAG_U32 => Ok(crt::Value::VI32(
            u32::from_le_bytes(get_arr::<4>(bytes, cur)?) as i32,
        )),
        TAG_U64 => Ok(crt::Value::VI64(
            u64::from_le_bytes(get_arr::<8>(bytes, cur)?) as i64,
        )),
        TAG_CHAR => {
            let cp = get_u32(bytes, cur)?;
            Ok(crt::Value::VI32(cp as i32))
        }
        TAG_RECORD | TAG_TUPLE | TAG_VARIANT | TAG_RESULT | TAG_FLAGS | TAG_ENUM | TAG_OWN
        | TAG_BORROW => Err(unsupported(format!(
            "component returned tag {tag} — wasmos:runtime/types.value has no arm for this. \
             Consumer needs a richer value type."
        ))),
        other => Err(invalid(format!("unknown tag {other}"))),
    }
}

fn decode_list(bytes: &[u8], cur: &mut usize) -> Result<crt::Value, ce::Error> {
    let count = get_u32(bytes, cur)? as usize;
    // Peek: if every element is TAG_U8, this is our VBytes shape.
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
        *cur += 5;
    }
    if all_u8 {
        *cur = saved;
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            let _tag = get_u32(bytes, cur)?;
            out.push(get_u8(bytes, cur)?);
        }
        Ok(crt::Value::VBytes(out))
    } else {
        Err(unsupported(
            "component returned list of non-u8 — wasmos:runtime/types.value only expresses \
             bytes (as list<u8>). Consumer needs a richer value type.",
        ))
    }
}

fn put_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn get_u8(bytes: &[u8], cur: &mut usize) -> Result<u8, ce::Error> {
    if *cur >= bytes.len() {
        return Err(invalid("truncated frame"));
    }
    let v = bytes[*cur];
    *cur += 1;
    Ok(v)
}

fn get_u32(bytes: &[u8], cur: &mut usize) -> Result<u32, ce::Error> {
    Ok(u32::from_le_bytes(get_arr::<4>(bytes, cur)?))
}

fn get_arr<const N: usize>(bytes: &[u8], cur: &mut usize) -> Result<[u8; N], ce::Error> {
    if *cur + N > bytes.len() {
        return Err(invalid("truncated frame"));
    }
    let mut out = [0u8; N];
    out.copy_from_slice(&bytes[*cur..*cur + N]);
    *cur += N;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip_single(v: crt::Value) -> crt::Value {
        let frame = encode_frame(&[v]);
        let mut got = decode_frame(&frame).unwrap();
        assert_eq!(got.len(), 1);
        got.pop().unwrap()
    }

    #[test]
    fn i32_roundtrip() {
        match roundtrip_single(crt::Value::VI32(42)) {
            crt::Value::VI32(v) => assert_eq!(v, 42),
            other => panic!("shape: {other:?}"),
        }
        match roundtrip_single(crt::Value::VI32(-1)) {
            crt::Value::VI32(v) => assert_eq!(v, -1),
            other => panic!("shape: {other:?}"),
        }
    }

    #[test]
    fn i64_roundtrip() {
        match roundtrip_single(crt::Value::VI64(i64::MIN)) {
            crt::Value::VI64(v) => assert_eq!(v, i64::MIN),
            other => panic!("shape: {other:?}"),
        }
    }

    #[test]
    fn f32_nan_bit_preservation() {
        let bits = 0x7fc0_0001u32;
        match roundtrip_single(crt::Value::VF32(f32::from_bits(bits))) {
            crt::Value::VF32(v) => assert_eq!(v.to_bits(), bits),
            other => panic!("shape: {other:?}"),
        }
    }

    #[test]
    fn string_roundtrip() {
        match roundtrip_single(crt::Value::VString("hello".into())) {
            crt::Value::VString(s) => assert_eq!(s, "hello"),
            other => panic!("shape: {other:?}"),
        }
    }

    #[test]
    fn bytes_roundtrip_via_list_u8() {
        let want = vec![1u8, 2, 3, 255, 0];
        match roundtrip_single(crt::Value::VBytes(want.clone())) {
            crt::Value::VBytes(got) => assert_eq!(got, want),
            other => panic!("shape: {other:?}"),
        }
    }

    #[test]
    fn null_via_option_none() {
        match roundtrip_single(crt::Value::VNull) {
            crt::Value::VNull => {}
            other => panic!("shape: {other:?}"),
        }
    }

    #[test]
    fn empty_input_returns_empty_bytes() {
        let frame = encode_frame(&[]);
        assert!(frame.is_empty());
    }

    #[test]
    fn multi_value_frame_roundtrip() {
        let values = vec![
            crt::Value::VI32(1),
            crt::Value::VI64(2),
            crt::Value::VString("three".into()),
        ];
        let frame = encode_frame(&values);
        let stored_total = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
        assert_eq!(stored_total as usize, frame.len());
        let got = decode_frame(&frame).unwrap();
        assert_eq!(got.len(), 3);
    }

    #[test]
    fn record_return_surfaces_unsupported() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&0u32.to_le_bytes()); // total placeholder
        buf.extend_from_slice(&1u32.to_le_bytes()); // count
        put_u32(&mut buf, TAG_RECORD);
        put_u32(&mut buf, 0);
        let total = buf.len() as u32;
        buf[..4].copy_from_slice(&total.to_le_bytes());
        let err = decode_frame(&buf).unwrap_err();
        assert!(matches!(err, ce::Error::UnsupportedFeature(_)));
    }

    #[test]
    fn u32_decodes_via_i32_slot() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        put_u32(&mut buf, TAG_U32);
        put_u32(&mut buf, 0xdead_beef);
        let total = buf.len() as u32;
        buf[..4].copy_from_slice(&total.to_le_bytes());
        let got = decode_frame(&buf).unwrap();
        assert_eq!(got.len(), 1);
        match got[0] {
            crt::Value::VI32(v) => assert_eq!(v, 0xdead_beef_u32 as i32),
            ref other => panic!("shape: {other:?}"),
        }
    }
}
