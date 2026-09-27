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
//! core-Wasm slot. Slice 3.9(a) (2026-09-27) extends the
//! ENCODE side to `Value::String` + `Value::Bytes` — these
//! lower to two `HOST_VT_I32` slots (`ptr`, `len`) with the
//! bytes copied into guest memory via the `GuestMemory`
//! trait. Records / Variants / Option / Result / general lists
//! remain follow-on scope.

use bytes::Bytes;
use wasmos_runtime_api::Value;

// Match transport-impl.mjs's HOST_VT_* constants.
const HOST_VT_I32: u32 = 0;
const HOST_VT_I64: u32 = 1;
const HOST_VT_F32: u32 = 2;
const HOST_VT_F64: u32 = 3;

const SLOT_BYTES: usize = 24;
const COUNT_HEADER_BYTES: usize = 4;

/// Slice 3.9(a) (2026-09-27) — abstraction over the runtime-
/// guest's dispatch-scratch allocator + memory-write seam.
/// Implemented by `SharedDriver` on the browser adapter side;
/// unit tests use a `FakeGuestMemory` in-memory implementation
/// so the codec's complex-value encode path is host-testable
/// without a JS runtime.
pub trait GuestMemory {
    /// Allocate `size` bytes of dispatch scratch at the given
    /// alignment. Returns the guest-memory pointer or an error
    /// (typically "out of dispatch scratch" — cap is 64 KiB).
    fn alloc(&self, size: u32, align: u32) -> Result<u32, String>;

    /// Copy `bytes` into guest memory starting at `ptr`. Caller
    /// guarantees `ptr..ptr+bytes.len()` is a valid region
    /// (obtained via `alloc`).
    fn write_bytes(&self, ptr: u32, bytes: &[u8]);
}

/// Slice 3.7(b) — encode a slice of SCALAR `Value`s into the
/// wire byte-frame. Errors on any complex type. For scalar-
/// only exports; complex-arg exports use
/// [`encode_value_frame_with_memory`].
pub fn encode_value_frame(values: &[Value]) -> Result<Bytes, String> {
    let mut slots = Vec::with_capacity(values.len());
    for (i, v) in values.iter().enumerate() {
        let (tag, lo) = encode_scalar(v)
            .ok_or_else(|| format!("value at index {i} is not a scalar: {v:?}"))?;
        slots.push((tag, lo));
    }
    Ok(frame_bytes(&slots))
}

/// Slice 3.9(a) (2026-09-27) — encode a slice of `Value`s
/// where String + Bytes may be present. String / Bytes lower
/// to a `(ptr, len)` pair of `HOST_VT_I32` slots — the bytes
/// are allocated in the guest's dispatch scratch via
/// [`GuestMemory::alloc`] and copied via
/// [`GuestMemory::write_bytes`]. Other complex types (List,
/// Record, Variant, Option, Result, Resource) still error.
pub fn encode_value_frame_with_memory(
    values: &[Value],
    memory: &dyn GuestMemory,
) -> Result<Bytes, String> {
    let mut slots = Vec::with_capacity(values.len());
    for (i, v) in values.iter().enumerate() {
        match v {
            Value::String(s) => {
                let bytes = s.as_bytes();
                let (ptr, len) = lower_bytes(bytes, memory)
                    .map_err(|e| format!("value at index {i} (String): {e}"))?;
                slots.push((HOST_VT_I32, u64::from(ptr)));
                slots.push((HOST_VT_I32, u64::from(len)));
            }
            Value::Bytes(b) => {
                let (ptr, len) = lower_bytes(b.as_ref(), memory)
                    .map_err(|e| format!("value at index {i} (Bytes): {e}"))?;
                slots.push((HOST_VT_I32, u64::from(ptr)));
                slots.push((HOST_VT_I32, u64::from(len)));
            }
            other => {
                if let Some((tag, lo)) = encode_scalar(other) {
                    slots.push((tag, lo));
                } else {
                    return Err(format!(
                        "value at index {i} is not lowerable in Slice 3.9(a): {other:?}"
                    ));
                }
            }
        }
    }
    Ok(frame_bytes(&slots))
}

/// Slice 3.9(a) helper — allocate `bytes.len()` bytes of
/// dispatch scratch, copy `bytes` there, return `(ptr, len)`.
/// UTF-8 strings pass their raw bytes; alignment=1 for both
/// String and Bytes (canonical ABI alignment for `list<u8>`).
fn lower_bytes(
    bytes: &[u8],
    memory: &dyn GuestMemory,
) -> Result<(u32, u32), String> {
    #[allow(clippy::cast_possible_truncation)]
    let len = bytes.len() as u32;
    if len == 0 {
        // Canonical-ABI: zero-length lists lower to (0, 0).
        return Ok((0, 0));
    }
    let ptr = memory.alloc(len, 1)?;
    if ptr == 0 {
        return Err(format!(
            "GuestMemory::alloc returned null pointer for {len}-byte allocation \
             (dispatch scratch exhausted — 64 KiB cap)"
        ));
    }
    memory.write_bytes(ptr, bytes);
    Ok((ptr, len))
}

/// Slice 3.9(a) helper — pack the raw slot tuples into the
/// wire byte-frame. Shared by the scalar-only and memory-aware
/// encoders.
fn frame_bytes(slots: &[(u32, u64)]) -> Bytes {
    let mut buf = Vec::with_capacity(COUNT_HEADER_BYTES + slots.len() * SLOT_BYTES);
    #[allow(clippy::cast_possible_truncation)]
    let count = slots.len() as u32;
    buf.extend_from_slice(&count.to_le_bytes());
    for (tag, lo) in slots {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes()); // pad
        buf.extend_from_slice(&lo.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes()); // hi
    }
    Bytes::from(buf)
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

    // ---- Slice 3.9(a) — complex-value lowering ----

    use std::cell::RefCell;
    use std::collections::HashMap;

    /// Fake guest-memory implementation for host-side codec
    /// tests. Bump-allocates from an ever-growing buffer;
    /// `writes` records the (ptr, bytes) log so tests can
    /// assert the bytes actually landed.
    #[derive(Default)]
    struct FakeGuestMemory {
        next_ptr: RefCell<u32>,
        writes: RefCell<HashMap<u32, Vec<u8>>>,
    }

    impl FakeGuestMemory {
        fn new_at(base: u32) -> Self {
            Self {
                next_ptr: RefCell::new(base),
                writes: RefCell::new(HashMap::new()),
            }
        }
    }

    impl GuestMemory for FakeGuestMemory {
        fn alloc(&self, size: u32, _align: u32) -> Result<u32, String> {
            let mut np = self.next_ptr.borrow_mut();
            let ptr = *np;
            *np += size;
            Ok(ptr)
        }
        fn write_bytes(&self, ptr: u32, bytes: &[u8]) {
            self.writes.borrow_mut().insert(ptr, bytes.to_vec());
        }
    }

    /// Read `(tag, lo)` pairs back out of a frame for
    /// assertions.
    fn parse_slots(bytes: &[u8]) -> Vec<(u32, u64)> {
        let count =
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let base = 4 + i * 24;
            let tag =
                u32::from_le_bytes(bytes[base..base + 4].try_into().unwrap());
            let lo =
                u64::from_le_bytes(bytes[base + 8..base + 16].try_into().unwrap());
            out.push((tag, lo));
        }
        out
    }

    #[test]
    fn string_lowers_to_ptr_len_slot_pair() {
        let mem = FakeGuestMemory::new_at(0x100);
        let encoded = encode_value_frame_with_memory(
            &[Value::String("hello".to_string())],
            &mem,
        )
        .unwrap();
        let slots = parse_slots(&encoded);
        assert_eq!(slots.len(), 2, "String → 2 slots");
        assert_eq!(slots[0], (HOST_VT_I32, 0x100));
        assert_eq!(slots[1], (HOST_VT_I32, 5));
        let writes = mem.writes.borrow();
        assert_eq!(writes.get(&0x100), Some(&b"hello".to_vec()));
    }

    #[test]
    fn bytes_lowers_to_ptr_len_slot_pair() {
        let mem = FakeGuestMemory::new_at(0x200);
        let encoded = encode_value_frame_with_memory(
            &[Value::Bytes(bytes::Bytes::from_static(&[1, 2, 3, 4]))],
            &mem,
        )
        .unwrap();
        let slots = parse_slots(&encoded);
        assert_eq!(slots.len(), 2);
        assert_eq!(slots[0], (HOST_VT_I32, 0x200));
        assert_eq!(slots[1], (HOST_VT_I32, 4));
        assert_eq!(
            mem.writes.borrow().get(&0x200),
            Some(&vec![1, 2, 3, 4])
        );
    }

    #[test]
    fn empty_string_lowers_to_null_zero() {
        let mem = FakeGuestMemory::new_at(0x300);
        let encoded = encode_value_frame_with_memory(
            &[Value::String(String::new())],
            &mem,
        )
        .unwrap();
        let slots = parse_slots(&encoded);
        assert_eq!(slots, vec![(HOST_VT_I32, 0), (HOST_VT_I32, 0)]);
        // No write should have happened for a zero-length allocation.
        assert!(mem.writes.borrow().is_empty());
    }

    #[test]
    fn mixed_scalar_and_string_lowers_in_order() {
        let mem = FakeGuestMemory::new_at(0x400);
        let encoded = encode_value_frame_with_memory(
            &[
                Value::U32(42),
                Value::String("hi".to_string()),
                Value::S32(-1),
            ],
            &mem,
        )
        .unwrap();
        let slots = parse_slots(&encoded);
        assert_eq!(slots.len(), 4, "u32 + (ptr, len) + s32 = 4 slots");
        assert_eq!(slots[0], (HOST_VT_I32, 42));
        assert_eq!(slots[1], (HOST_VT_I32, 0x400));
        assert_eq!(slots[2], (HOST_VT_I32, 2));
        assert_eq!(slots[3], (HOST_VT_I32, (-1i32 as u32) as u64));
    }

    #[test]
    fn complex_type_still_errors_in_memory_aware_encode() {
        let mem = FakeGuestMemory::new_at(0x500);
        let err = encode_value_frame_with_memory(
            &[Value::List(vec![Value::S32(1)])],
            &mem,
        )
        .expect_err("List not yet supported");
        assert!(
            err.contains("not lowerable"),
            "expected 'not lowerable', got: {err}"
        );
    }
}
