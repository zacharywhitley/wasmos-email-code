//! Dispatcher-frame v1 encode / decode against a mock memory store.
//!
//! The mock's fast path for function-import invocation is a direct
//! Rust closure (see [`crate::MockEngine::register_dispatcher`]), so
//! nothing in the mock's [`HostEngine`](wasmcm_host_api::HostEngine)
//! implementation actually walks the wire format. But tests that
//! exercise the wire format itself — the codegen crate's frame
//! marshalling, the runtime's dispatcher glue — need a peer they can
//! round-trip against.
//!
//! This module is that peer. It uses the size / alignment / offset
//! primitives frozen in
//! [`wasmcm_host_api::dispatcher`](wasmcm_host_api::dispatcher) and
//! reads / writes each frame value with the typed
//! [`MemoryStore`](crate::storage::MemoryStore) helpers.

use wasmcm_host_api::dispatcher::{frame_size, offset_of};
use wasmcm_host_api::error::Error;
use wasmcm_host_api::value::{ValType, Value};

use crate::storage::MemoryStore;

// Re-export the frozen constants so callers that only depend on the
// mock crate have a single import point.
pub use wasmcm_host_api::dispatcher::{
    align_of, align_up, frame_align, size_of, ALIGN_EXTERNREF, ALIGN_F32, ALIGN_F64, ALIGN_FUNCREF,
    ALIGN_I32, ALIGN_I64, ALIGN_V128, DISPATCHER_FRAME_VERSION, SIZE_EXTERNREF, SIZE_F32, SIZE_F64,
    SIZE_FUNCREF, SIZE_I32, SIZE_I64, SIZE_V128,
};

/// Encode `values` into `mem` starting at `base`, using the layout
/// derived from `types`.
///
/// The caller allocates the frame region (via the guest's
/// `wasmcm_alloc` in production; a scratch offset in tests) and
/// promises `mem` has at least `base + frame_size(types)` bytes.
///
/// # Errors
///
/// - Returns [`Error::Invalid`] if `values.len() != types.len()` or
///   if any `values[i].ty() != types[i]`. Neither is a hardware fault
///   — they indicate a bug on the caller's side; using `Error::Invalid`
///   surfaces the mismatch through the same channel a real engine
///   would use for signature failures.
/// - Returns [`Error::Invalid`] if a `Value::ExternRef(Some(0))` is
///   encountered; the wire format reserves `0` for the null value
///   (see `docs/dispatcher-frame.md` §Per-type layout — "Zero is
///   reserved for null and never assigned").
/// - Any memory-write error is propagated verbatim.
///
/// # Panics
///
/// Panics if `base + frame_size(types)` overflows `u64`.
pub fn encode_frame(
    mem: &mut MemoryStore,
    base: u64,
    types: &[ValType],
    values: &[Value],
) -> Result<(), Error> {
    if values.len() != types.len() {
        return Err(Error::Invalid(format!(
            "dispatcher-frame encode: expected {} values, got {}",
            types.len(),
            values.len(),
        )));
    }
    for (i, (t, v)) in types.iter().zip(values.iter()).enumerate() {
        if v.ty() != *t {
            return Err(Error::Invalid(format!(
                "dispatcher-frame encode: value {i} has type {:?}, expected {t:?}",
                v.ty(),
            )));
        }
        let off = base + u64::from(offset_of(types, i));
        write_one(mem, off, *v)?;
    }
    Ok(())
}

/// Decode `types.len()` values from `mem` starting at `base`.
///
/// # Errors
///
/// Any memory-read error is propagated verbatim.
pub fn decode_frame(mem: &MemoryStore, base: u64, types: &[ValType]) -> Result<Vec<Value>, Error> {
    let mut out = Vec::with_capacity(types.len());
    for (i, t) in types.iter().enumerate() {
        let off = base + u64::from(offset_of(types, i));
        out.push(read_one(mem, off, *t)?);
    }
    Ok(out)
}

/// Convenience for tests: total frame size for `types`.
#[must_use]
pub fn frame_len(types: &[ValType]) -> u64 {
    u64::from(frame_size(types))
}

fn write_one(mem: &mut MemoryStore, off: u64, v: Value) -> Result<(), Error> {
    match v {
        // i32/i64 → u32/u64 cast is a bit-pattern reinterpretation: the
        // frame stores raw bytes and signedness is a canon-ABI concern
        // (see docs/dispatcher-frame.md §Per-type layout).
        #[allow(clippy::cast_sign_loss)]
        Value::I32(x) => mem.write_u32(off, x as u32),
        #[allow(clippy::cast_sign_loss)]
        Value::I64(x) => mem.write_u64(off, x as u64),
        Value::F32(x) => mem.write_f32(off, x),
        Value::F64(x) => mem.write_f64(off, x),
        Value::V128(x) => {
            let bytes = x.to_le_bytes();
            mem.write(off, &bytes)
        }
        Value::FuncRef(h) => {
            let raw = h.map_or(0u64, wasmcm_host_api::handle::FuncHandle::to_raw);
            mem.write_u64(off, raw)
        }
        Value::ExternRef(id) => {
            // The wire format reserves 0 for null. `Some(0)` at the
            // encoder boundary would silently collapse to `None` on
            // decode, so we reject it as a caller bug rather than
            // trash the round-trip contract.
            if let Some(raw) = id {
                if raw == 0 {
                    return Err(Error::Invalid(
                        "mock dispatcher: externref id 0 is reserved for null".into(),
                    ));
                }
                mem.write_u64(off, raw)
            } else {
                mem.write_u64(off, 0)
            }
        }
    }
}

fn read_one(mem: &MemoryStore, off: u64, t: ValType) -> Result<Value, Error> {
    Ok(match t {
        // Inverse of write_one — bit-pattern reinterpretation.
        #[allow(clippy::cast_possible_wrap)]
        ValType::I32 => Value::I32(mem.read_u32(off)? as i32),
        #[allow(clippy::cast_possible_wrap)]
        ValType::I64 => Value::I64(mem.read_u64(off)? as i64),
        ValType::F32 => Value::F32(mem.read_f32(off)?),
        ValType::F64 => Value::F64(mem.read_f64(off)?),
        ValType::V128 => {
            let bytes = mem.read(off, 16)?;
            let mut buf = [0u8; 16];
            buf.copy_from_slice(&bytes);
            Value::V128(u128::from_le_bytes(buf))
        }
        ValType::FuncRef => {
            let raw = mem.read_u64(off)?;
            let h = if raw == 0 {
                None
            } else {
                Some(wasmcm_host_api::handle::FuncHandle::from_raw(raw))
            };
            Value::FuncRef(h)
        }
        ValType::ExternRef => {
            let raw = mem.read_u64(off)?;
            Value::ExternRef(if raw == 0 { None } else { Some(raw) })
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmcm_host_api::value::MemoryType;

    fn mem_1p() -> MemoryStore {
        MemoryStore::new(MemoryType {
            min_pages: 1,
            max_pages: None,
            shared: false,
            is64: false,
        })
        .unwrap()
    }

    /// Round-trip the `(i32 f64 i32)` example from
    /// `docs/dispatcher-frame.md` §Layout §Examples.
    #[test]
    fn round_trip_i32_f64_i32() {
        let types = vec![ValType::I32, ValType::F64, ValType::I32];
        let values = vec![Value::I32(-1), Value::F64(1.5), Value::I32(42)];
        let mut mem = mem_1p();
        encode_frame(&mut mem, 0, &types, &values).unwrap();
        assert_eq!(frame_len(&types), 24, "matches dispatcher-frame doc");
        let out = decode_frame(&mem, 0, &types).unwrap();
        assert_eq!(out, values);
    }

    /// A frame containing every value type must round-trip bit-exact,
    /// including NaN payload bits (dispatcher preserves them per spec).
    #[test]
    fn round_trip_all_types_with_nan_bits() {
        let types = vec![
            ValType::I32,
            ValType::I64,
            ValType::F32,
            ValType::F64,
            ValType::V128,
            ValType::ExternRef,
        ];
        let nan_f32 = f32::from_bits(0x7fc0_1234);
        let nan_f64 = f64::from_bits(0x7ff8_0000_0000_0001);
        let values = vec![
            Value::I32(-1),
            Value::I64(i64::MIN),
            Value::F32(nan_f32),
            Value::F64(nan_f64),
            Value::V128(0xdead_beef_1234_5678_1234_5678_dead_beef),
            Value::ExternRef(Some(0xabc)),
        ];
        let mut mem = mem_1p();
        encode_frame(&mut mem, 0, &types, &values).unwrap();
        let out = decode_frame(&mem, 0, &types).unwrap();
        assert_eq!(out, values, "bit-exact round trip");
    }

    #[test]
    fn length_mismatch_rejected() {
        let types = vec![ValType::I32];
        let values = vec![Value::I32(1), Value::I32(2)];
        let mut mem = mem_1p();
        let err = encode_frame(&mut mem, 0, &types, &values).unwrap_err();
        assert!(matches!(err, Error::Invalid(_)));
    }

    /// Regression test for mock-review finding #2. `Some(0)` on the
    /// wire would decode as `None`, so the encoder must reject it as
    /// a caller bug rather than silently drop the payload.
    #[test]
    fn externref_some_zero_rejected() {
        let types = vec![ValType::ExternRef];
        let values = vec![Value::ExternRef(Some(0))];
        let mut mem = mem_1p();
        let err = encode_frame(&mut mem, 0, &types, &values).unwrap_err();
        match err {
            Error::Invalid(msg) => assert!(
                msg.contains("externref id 0 is reserved for null"),
                "unexpected error text: {msg}",
            ),
            other => panic!("expected Error::Invalid, got {other:?}"),
        }
    }

    /// Regression test for mock-review finding #1. The
    /// `HandleTable::insert` fix now permanently reserves slot 0, so
    /// the *first* real `FuncHandle` handed out no longer encodes to
    /// the raw sentinel `0`. A funcref round-trip through the frame
    /// must therefore preserve `Some(h)` — not collapse to `None`.
    #[test]
    fn first_funcref_round_trip_is_not_null_collision() {
        use wasmcm_host_api::handle::{FuncKind, HandleTable};

        let mut table: HandleTable<u32, FuncKind> = HandleTable::new();
        let handle = table.insert(0xdead_beef);
        assert_ne!(
            handle.to_raw(),
            0,
            "HandleTable must not hand out the null-sentinel raw value 0",
        );

        let types = vec![ValType::FuncRef];
        let values = vec![Value::FuncRef(Some(handle))];
        let mut mem = mem_1p();
        encode_frame(&mut mem, 0, &types, &values).unwrap();
        let out = decode_frame(&mem, 0, &types).unwrap();
        assert_eq!(out, values, "first funcref must round-trip as Some, not None");
    }
}
