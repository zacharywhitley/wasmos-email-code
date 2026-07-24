//! Memory-mode load / store round-trips and OOB / validation checks.

use wasmcm_canonical::{load_scalar, store_scalar, CanonError, ComponentValue};
use wasmcm_ir::PrimValType;

/// Round-trip helper: store `v` at `offset`, then re-load it and
/// assert equality.
fn roundtrip_at(t: PrimValType, v: &ComponentValue, offset: u32) {
    // Give ourselves a generous buffer so all offsets stay in-bounds.
    let mut mem = vec![0xAA_u8; 64];
    store_scalar(v, &mut mem, offset).expect("store should succeed");
    let loaded = load_scalar(&t, &mem, offset).expect("load should succeed");
    assert_eq!(&loaded, v, "round-trip mismatch for {t:?} at {offset}");
}

// -- round-trips at aligned offsets --------------------------------

#[test]
fn roundtrip_bool_aligned() {
    roundtrip_at(PrimValType::Bool, &ComponentValue::Bool(false), 0);
    roundtrip_at(PrimValType::Bool, &ComponentValue::Bool(true), 1);
}

#[test]
fn roundtrip_s8_u8_aligned() {
    roundtrip_at(PrimValType::S8, &ComponentValue::S8(-42), 0);
    roundtrip_at(PrimValType::U8, &ComponentValue::U8(0xFE), 5);
}

#[test]
fn roundtrip_s16_u16_aligned() {
    roundtrip_at(PrimValType::S16, &ComponentValue::S16(-30_000), 0);
    roundtrip_at(PrimValType::U16, &ComponentValue::U16(60_000), 2);
}

#[test]
fn roundtrip_s32_u32_aligned() {
    roundtrip_at(PrimValType::S32, &ComponentValue::S32(i32::MIN), 0);
    roundtrip_at(PrimValType::U32, &ComponentValue::U32(u32::MAX), 4);
}

#[test]
fn roundtrip_s64_u64_aligned() {
    roundtrip_at(PrimValType::S64, &ComponentValue::S64(i64::MIN), 0);
    roundtrip_at(PrimValType::U64, &ComponentValue::U64(u64::MAX), 8);
}

#[test]
fn roundtrip_f32_aligned() {
    roundtrip_at(PrimValType::F32, &ComponentValue::F32(1.5), 0);
    roundtrip_at(PrimValType::F32, &ComponentValue::F32(f32::INFINITY), 4);
}

#[test]
fn roundtrip_f32_nan_bits_preserved_through_memory() {
    let sn = f32::from_bits(0x7fc0_5678);
    let mut mem = [0u8; 4];
    store_scalar(&ComponentValue::F32(sn), &mut mem, 0).unwrap();
    let loaded = load_scalar(&PrimValType::F32, &mem, 0).unwrap();
    match loaded {
        ComponentValue::F32(x) => assert_eq!(x.to_bits(), 0x7fc0_5678),
        other => panic!("expected F32, got {other:?}"),
    }
}

#[test]
fn roundtrip_f64_aligned() {
    roundtrip_at(PrimValType::F64, &ComponentValue::F64(1.5), 0);
    roundtrip_at(PrimValType::F64, &ComponentValue::F64(f64::INFINITY), 8);
}

#[test]
fn roundtrip_f64_nan_bits_preserved_through_memory() {
    let sn = f64::from_bits(0x7ff8_1234_5678_9abc);
    let mut mem = [0u8; 8];
    store_scalar(&ComponentValue::F64(sn), &mut mem, 0).unwrap();
    let loaded = load_scalar(&PrimValType::F64, &mem, 0).unwrap();
    match loaded {
        ComponentValue::F64(x) => assert_eq!(x.to_bits(), 0x7ff8_1234_5678_9abc),
        other => panic!("expected F64, got {other:?}"),
    }
}

#[test]
fn roundtrip_char_aligned() {
    roundtrip_at(PrimValType::Char, &ComponentValue::Char('a'), 0);
    roundtrip_at(PrimValType::Char, &ComponentValue::Char('🦀'), 4);
    roundtrip_at(PrimValType::Char, &ComponentValue::Char('\u{10FFFF}'), 8);
}

// -- alignment enforcement on typed loads / stores -----------------
//
// M4 review — the Canonical ABI's alignment rules govern static layout
// (canon opts pick offsets that satisfy alignment), and the typed
// load / store entry points (`load_scalar`, `copy_into`, `load_handle`)
// now debug_assert on natural alignment. Debug builds catch a canon-
// opt-time layout math bug up front; release builds keep the fast
// path (the low-level `read_slice` / `write_slice` helpers still
// accept unaligned probes to preserve their `OutOfBounds` semantics
// on OOB tests).
//
// The following `should_panic` tests pin the debug-mode invariant.
// In release (`cargo test --release`) the `debug_assert!` is a no-op
// and misaligned probes round-trip cleanly — so these tests are gated
// on `#[cfg(debug_assertions)]` to avoid spurious `should_panic`
// failures under `--release`. A companion release-only test below
// asserts the inverse (release round-trips misaligned bytes fine) so
// the split behaviour cannot silently regress in either direction.
//
// Regression guard: do NOT drop the `cfg(debug_assertions)` gate
// without also removing `#[should_panic]`; running these under
// `--release` will fail because the alignment assert is compiled out.

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "unaligned offset")]
fn roundtrip_s16_misaligned_panics_in_debug() {
    roundtrip_at(PrimValType::S16, &ComponentValue::S16(-1234), 1);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "unaligned offset")]
fn roundtrip_s32_misaligned_panics_in_debug() {
    roundtrip_at(PrimValType::S32, &ComponentValue::S32(-987_654), 1);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "unaligned offset")]
fn roundtrip_s64_misaligned_panics_in_debug() {
    roundtrip_at(PrimValType::S64, &ComponentValue::S64(-1_234_567_890), 1);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "unaligned offset")]
fn roundtrip_char_misaligned_panics_in_debug() {
    roundtrip_at(PrimValType::Char, &ComponentValue::Char('漢'), 3);
}

// Release-only companion: pins the documented fast-path behaviour that
// `load_scalar` / `store_scalar` accept misaligned offsets when the
// debug alignment assert is compiled out. If the release path ever
// starts panicking on misalignment (e.g. someone swaps `debug_assert!`
// for `assert!`), this test flips to failing and forces a re-review.
#[cfg(not(debug_assertions))]
#[test]
fn roundtrip_misaligned_is_accepted_in_release() {
    // Same shapes as the debug-mode `should_panic` tests above.
    roundtrip_at(PrimValType::S16, &ComponentValue::S16(-1234), 1);
    roundtrip_at(PrimValType::S32, &ComponentValue::S32(-987_654), 1);
    roundtrip_at(PrimValType::S64, &ComponentValue::S64(-1_234_567_890), 1);
    roundtrip_at(PrimValType::Char, &ComponentValue::Char('漢'), 3);
}

// -- endianness sanity: the on-wire encoding is little-endian ------

#[test]
fn store_u32_is_little_endian() {
    let mut mem = [0u8; 4];
    store_scalar(&ComponentValue::U32(0x0403_0201), &mut mem, 0).unwrap();
    assert_eq!(mem, [0x01, 0x02, 0x03, 0x04]);
}

#[test]
fn load_u64_is_little_endian() {
    let mem = [0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01];
    let v = load_scalar(&PrimValType::U64, &mem, 0).unwrap();
    assert_eq!(v, ComponentValue::U64(0x0102_0304_0506_0708));
}

#[test]
fn store_bool_writes_single_byte() {
    let mut mem = [0xAA_u8; 4];
    store_scalar(&ComponentValue::Bool(true), &mut mem, 1).unwrap();
    assert_eq!(mem, [0xAA, 0x01, 0xAA, 0xAA]);
    store_scalar(&ComponentValue::Bool(false), &mut mem, 2).unwrap();
    assert_eq!(mem, [0xAA, 0x01, 0x00, 0xAA]);
}

// -- validation on load --------------------------------------------

#[test]
fn load_bool_rejects_invalid_byte() {
    let mem = [0x02_u8];
    let err = load_scalar(&PrimValType::Bool, &mem, 0).unwrap_err();
    assert_eq!(err, CanonError::InvalidBool(2));
}

#[test]
fn load_char_rejects_surrogate() {
    let mem = 0xD800_u32.to_le_bytes();
    let err = load_scalar(&PrimValType::Char, &mem, 0).unwrap_err();
    assert_eq!(err, CanonError::InvalidChar(0xD800));
}

#[test]
fn load_char_rejects_over_max() {
    let mem = 0x0011_0000_u32.to_le_bytes();
    let err = load_scalar(&PrimValType::Char, &mem, 0).unwrap_err();
    assert_eq!(err, CanonError::InvalidChar(0x0011_0000));
}

// -- OOB rejection --------------------------------------------------

#[test]
fn load_oob_offset_past_end() {
    let mem = [0u8; 4];
    let err = load_scalar(&PrimValType::U32, &mem, 1).unwrap_err();
    assert_eq!(
        err,
        CanonError::OutOfBounds {
            offset: 1,
            need: 4,
            have: 4
        }
    );
}

#[test]
fn load_oob_u64_requires_8_bytes() {
    let mem = [0u8; 4];
    let err = load_scalar(&PrimValType::U64, &mem, 0).unwrap_err();
    assert_eq!(
        err,
        CanonError::OutOfBounds {
            offset: 0,
            need: 8,
            have: 4
        }
    );
}

#[test]
fn load_oob_near_u32_max_does_not_wrap() {
    let mem = [0u8; 16];
    let err = load_scalar(&PrimValType::U32, &mem, u32::MAX - 1).unwrap_err();
    assert!(matches!(err, CanonError::OutOfBounds { .. }));
}

#[test]
fn store_oob_rejects_write_past_end() {
    let mut mem = [0u8; 3];
    let err = store_scalar(&ComponentValue::U32(0), &mut mem, 0).unwrap_err();
    assert_eq!(
        err,
        CanonError::OutOfBounds {
            offset: 0,
            need: 4,
            have: 3
        }
    );
}

// -- rejection of out-of-scope types on load -----------------------

#[test]
fn load_string_out_of_scope() {
    let mem = [0u8; 8];
    let err = load_scalar(&PrimValType::String, &mem, 0).unwrap_err();
    assert!(matches!(
        err,
        CanonError::TypeMismatch {
            expected: "scalar prim",
            found: "string"
        }
    ));
}

#[test]
fn load_error_context_out_of_scope() {
    let mem = [0u8; 8];
    let err = load_scalar(&PrimValType::ErrorContext, &mem, 0).unwrap_err();
    assert!(matches!(
        err,
        CanonError::TypeMismatch {
            expected: "scalar prim",
            found: "error-context"
        }
    ));
}
