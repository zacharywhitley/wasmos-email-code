//! Flat-mode lifting / lowering round-trips and validation.

use wasmcm_canonical::{flat_lift, flat_lower, CanonError, ComponentValue, CoreValue};
use wasmcm_ir::PrimValType;

fn assert_roundtrip(t: PrimValType, v: &ComponentValue) {
    let lowered = flat_lower(v);
    let lifted = flat_lift(&t, &lowered).expect("lift after lower should succeed");
    assert_eq!(&lifted, v, "round-trip mismatch for {t:?}");
}

// -- happy-path round-trips ----------------------------------------

#[test]
fn roundtrip_bool() {
    assert_roundtrip(PrimValType::Bool, &ComponentValue::Bool(false));
    assert_roundtrip(PrimValType::Bool, &ComponentValue::Bool(true));
}

#[test]
fn roundtrip_s8() {
    for v in [-128, -1, 0, 1, 127] {
        assert_roundtrip(PrimValType::S8, &ComponentValue::S8(v));
    }
}

#[test]
fn roundtrip_u8() {
    for v in [0, 1, 127, 128, 255] {
        assert_roundtrip(PrimValType::U8, &ComponentValue::U8(v));
    }
}

#[test]
fn roundtrip_s16() {
    for v in [i16::MIN, -1, 0, 1, i16::MAX] {
        assert_roundtrip(PrimValType::S16, &ComponentValue::S16(v));
    }
}

#[test]
fn roundtrip_u16() {
    for v in [0, 1, u16::MAX / 2, u16::MAX] {
        assert_roundtrip(PrimValType::U16, &ComponentValue::U16(v));
    }
}

#[test]
fn roundtrip_s32() {
    for v in [i32::MIN, -1, 0, 1, i32::MAX] {
        assert_roundtrip(PrimValType::S32, &ComponentValue::S32(v));
    }
}

#[test]
fn roundtrip_u32() {
    for v in [0, 1, u32::MAX / 2, u32::MAX] {
        assert_roundtrip(PrimValType::U32, &ComponentValue::U32(v));
    }
}

#[test]
fn roundtrip_s64() {
    for v in [i64::MIN, -1, 0, 1, i64::MAX] {
        assert_roundtrip(PrimValType::S64, &ComponentValue::S64(v));
    }
}

#[test]
fn roundtrip_u64() {
    for v in [0, 1, u64::MAX / 2, u64::MAX] {
        assert_roundtrip(PrimValType::U64, &ComponentValue::U64(v));
    }
}

#[test]
fn roundtrip_f32_normal() {
    for v in [
        0.0_f32,
        -1.0,
        1.0,
        f32::MIN,
        f32::MAX,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ] {
        assert_roundtrip(PrimValType::F32, &ComponentValue::F32(v));
    }
}

#[test]
fn roundtrip_f32_nan_bits_preserved() {
    // A signalling NaN payload must survive lift/lower/lift.
    let sn = f32::from_bits(0x7fc0_1234);
    let lowered = flat_lower(&ComponentValue::F32(sn));
    let lifted = flat_lift(&PrimValType::F32, &lowered).unwrap();
    match lifted {
        ComponentValue::F32(x) => assert_eq!(x.to_bits(), 0x7fc0_1234),
        other => panic!("expected F32, got {other:?}"),
    }
}

#[test]
fn roundtrip_f64_normal() {
    for v in [
        0.0_f64,
        -1.0,
        1.0,
        f64::MIN,
        f64::MAX,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        assert_roundtrip(PrimValType::F64, &ComponentValue::F64(v));
    }
}

#[test]
fn roundtrip_f64_nan_bits_preserved() {
    let sn = f64::from_bits(0x7ff8_0000_0000_1234);
    let lowered = flat_lower(&ComponentValue::F64(sn));
    let lifted = flat_lift(&PrimValType::F64, &lowered).unwrap();
    match lifted {
        ComponentValue::F64(x) => assert_eq!(x.to_bits(), 0x7ff8_0000_0000_1234),
        other => panic!("expected F64, got {other:?}"),
    }
}

#[test]
fn roundtrip_char() {
    for c in ['\0', 'a', 'Z', '9', 'é', '漢', '🦀', '\u{10FFFF}'] {
        assert_roundtrip(PrimValType::Char, &ComponentValue::Char(c));
    }
}

// -- signed / unsigned lowering shape ------------------------------

#[test]
fn lower_s8_sign_extends_to_i32() {
    let lowered = flat_lower(&ComponentValue::S8(-1));
    assert_eq!(lowered, [CoreValue::I32(-1)]);
}

#[test]
fn lower_u8_zero_extends_to_i32() {
    let lowered = flat_lower(&ComponentValue::U8(0xFF));
    assert_eq!(lowered, [CoreValue::I32(0xFF)]);
}

#[test]
fn lower_u32_max_lowers_to_negative_i32_bit_pattern() {
    // u32::MAX has the same bit pattern as i32(-1) — the flat wire
    // is bit-pattern only per `docs/dispatcher-frame.md`.
    let lowered = flat_lower(&ComponentValue::U32(u32::MAX));
    assert_eq!(lowered, [CoreValue::I32(-1)]);
}

#[test]
fn lower_u64_max_lowers_to_negative_i64_bit_pattern() {
    let lowered = flat_lower(&ComponentValue::U64(u64::MAX));
    assert_eq!(lowered, [CoreValue::I64(-1)]);
}

// -- validation errors ---------------------------------------------

#[test]
fn lift_bool_rejects_two() {
    let err = flat_lift(&PrimValType::Bool, &[CoreValue::I32(2)]).unwrap_err();
    assert_eq!(err, CanonError::InvalidBool(2));
}

#[test]
fn lift_bool_rejects_negative_one_byte() {
    // `-1` as i32 = 0xFFFF_FFFF; only 0/1 are valid.
    let err = flat_lift(&PrimValType::Bool, &[CoreValue::I32(-1)]).unwrap_err();
    assert_eq!(err, CanonError::InvalidBool(0xFFFF_FFFF));
}

#[test]
fn lift_char_rejects_above_max_codepoint() {
    let err = flat_lift(&PrimValType::Char, &[CoreValue::I32(-1)]).unwrap_err();
    // `-1` as u32 is 0xFFFF_FFFF, well past 0x0011_0000.
    assert_eq!(err, CanonError::InvalidChar(0xFFFF_FFFF));
}

#[test]
fn lift_char_rejects_low_surrogate() {
    let err = flat_lift(&PrimValType::Char, &[CoreValue::I32(0xD800)]).unwrap_err();
    assert_eq!(err, CanonError::InvalidChar(0xD800));
}

#[test]
fn lift_char_rejects_high_surrogate() {
    let err = flat_lift(&PrimValType::Char, &[CoreValue::I32(0xDFFF)]).unwrap_err();
    assert_eq!(err, CanonError::InvalidChar(0xDFFF));
}

#[test]
fn lift_char_accepts_boundary_max_codepoint() {
    let v = flat_lift(&PrimValType::Char, &[CoreValue::I32(0x0010_FFFF)]).unwrap();
    assert_eq!(v, ComponentValue::Char('\u{10FFFF}'));
}

#[test]
fn lift_wrong_arity_zero() {
    let err = flat_lift(&PrimValType::U32, &[]).unwrap_err();
    assert_eq!(
        err,
        CanonError::FlatArityMismatch {
            expected: 1,
            found: 0
        }
    );
}

#[test]
fn lift_wrong_arity_two() {
    let err = flat_lift(&PrimValType::U32, &[CoreValue::I32(1), CoreValue::I32(2)]).unwrap_err();
    assert_eq!(
        err,
        CanonError::FlatArityMismatch {
            expected: 1,
            found: 2
        }
    );
}

#[test]
fn lift_wrong_flat_type_i32_expected_gets_i64() {
    let err = flat_lift(&PrimValType::U32, &[CoreValue::I64(0)]).unwrap_err();
    assert!(matches!(
        err,
        CanonError::TypeMismatch {
            expected: "u32",
            found: "core:i64"
        }
    ));
}

#[test]
fn lift_wrong_flat_type_i64_expected_gets_i32() {
    let err = flat_lift(&PrimValType::S64, &[CoreValue::I32(0)]).unwrap_err();
    assert!(matches!(
        err,
        CanonError::TypeMismatch {
            expected: "s64",
            found: "core:i32"
        }
    ));
}

#[test]
fn lift_wrong_flat_type_f32_expected_gets_i32() {
    let err = flat_lift(&PrimValType::F32, &[CoreValue::I32(0)]).unwrap_err();
    assert!(matches!(
        err,
        CanonError::TypeMismatch {
            expected: "f32",
            found: "core:i32"
        }
    ));
}

#[test]
fn lift_wrong_flat_type_f64_expected_gets_f32() {
    let err = flat_lift(&PrimValType::F64, &[CoreValue::F32(0.0)]).unwrap_err();
    assert!(matches!(
        err,
        CanonError::TypeMismatch {
            expected: "f64",
            found: "core:f32"
        }
    ));
}

#[test]
fn lift_string_out_of_scope() {
    let err = flat_lift(&PrimValType::String, &[CoreValue::I32(0)]).unwrap_err();
    assert!(matches!(
        err,
        CanonError::TypeMismatch {
            found: "string",
            ..
        }
    ));
}

#[test]
fn lift_error_context_out_of_scope() {
    let err = flat_lift(&PrimValType::ErrorContext, &[CoreValue::I32(0)]).unwrap_err();
    assert!(matches!(
        err,
        CanonError::TypeMismatch {
            found: "error-context",
            ..
        }
    ));
}
