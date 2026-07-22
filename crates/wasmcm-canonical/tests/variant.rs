//! Round-trips for the M4 Phase 2 aggregate arms — variant, option,
//! result — plus the join-of-variants flattening / coercion rules.
//!
//! Layout math (§Alignment, §Element Size, §Flattening, §Loading,
//! §Storing) is exercised directly on hand-computed expected values.
//! Flat lift / lower is exercised through the coercion path so the
//! `I32 → I64` widen, `I64 → I32` truncate, `F32 → I32` bitcast and
//! zero-pad-of-trailing-slots behaviors are all covered.

extern crate alloc;

use alloc::boxed::Box;

use wasmcm_canonical::{
    alignment_of_variant, enum_to_variant, flat_lift_option, flat_lift_result,
    flat_lift_variant, flat_lower_option, flat_lower_result, flat_lower_variant,
    flatten_variant, join_types, load_option, load_result, load_scalar, load_variant,
    max_alignment_of_payloads, option_to_variant, result_to_variant, size_of_variant,
    store_option, store_result, store_scalar, store_string, store_variant,
    variant_payload_offset, variant_to_option, variant_to_result, CanonError,
    ComponentValue, CoreFlatType, CoreValue, FieldLayout, StringEncoding,
};
use wasmcm_ir::PrimValType;

// ---------------------------------------------------------------------
// Layout — variant { none, some(u32) }.
// ---------------------------------------------------------------------

#[test]
fn variant_none_some_u32_size_alignment_flatten() {
    // Two cases → discr = 1 byte. some's payload = u32 (align 4, size
    // 4). max_alignment_of_payloads = 4. Offset = align_up(1, 4) = 4.
    // max_payload = 4. Size = align_up(4 + 4, 4) = 8. Alignment =
    // max(1, 4) = 4. Flatten = [I32] ++ join([], [I32]) = [I32, I32].
    let payloads: [Option<FieldLayout>; 2] =
        [None, Some(FieldLayout::from_prim(&PrimValType::U32))];
    assert_eq!(alignment_of_variant(&payloads), 4);
    assert_eq!(size_of_variant(&payloads), 8);
    assert_eq!(variant_payload_offset(&payloads), 4);
    let some_flat = [CoreFlatType::I32];
    let case_flats: [Option<&[CoreFlatType]>; 2] = [None, Some(&some_flat)];
    assert_eq!(
        flatten_variant(&case_flats),
        vec![CoreFlatType::I32, CoreFlatType::I32]
    );
}

// ---------------------------------------------------------------------
// Layout — variant { a(i32), b(f64), c }.
// ---------------------------------------------------------------------

#[test]
fn variant_i32_f64_none_size_alignment_flatten() {
    // Three cases → discr = 1 byte. Payloads: i32 (align 4, size 4),
    // f64 (align 8, size 8), none. max_alignment_of_payloads = 8;
    // offset = align_up(1, 8) = 8; max_payload = 8. Size =
    // align_up(8 + 8, 8) = 16. Alignment = max(1, 8) = 8.
    // Flatten = [I32] ++ join(flatten(i32), flatten(f64), flatten(c)) —
    //   iter a: flat = [I32]
    //   iter b: flat[0] = join(I32, F64) = I64  → flat = [I64]
    //   iter c: no payload, skip
    // Result: [I32, I64].
    let payloads: [Option<FieldLayout>; 3] = [
        Some(FieldLayout::from_prim(&PrimValType::S32)),
        Some(FieldLayout::from_prim(&PrimValType::F64)),
        None,
    ];
    assert_eq!(alignment_of_variant(&payloads), 8);
    assert_eq!(size_of_variant(&payloads), 16);
    assert_eq!(variant_payload_offset(&payloads), 8);
    let a_flat = [CoreFlatType::I32];
    let b_flat = [CoreFlatType::F64];
    let case_flats: [Option<&[CoreFlatType]>; 3] =
        [Some(&a_flat), Some(&b_flat), None];
    assert_eq!(
        flatten_variant(&case_flats),
        vec![CoreFlatType::I32, CoreFlatType::I64]
    );
    assert_eq!(max_alignment_of_payloads(&payloads), 8);
}

#[test]
fn variant_all_payloadless_matches_enum_layout() {
    // A variant whose every case is payload-less collapses to the
    // enum shape: alignment / size / flatten equal the enum's.
    let payloads: [Option<FieldLayout>; 3] = [None, None, None];
    assert_eq!(
        alignment_of_variant(&payloads),
        wasmcm_canonical::alignment_of_enum(3)
    );
    assert_eq!(
        size_of_variant(&payloads),
        wasmcm_canonical::size_of_enum(3)
    );
    let case_flats: [Option<&[CoreFlatType]>; 3] = [None, None, None];
    // Flatten yields just the discriminant slot.
    assert_eq!(flatten_variant(&case_flats), vec![CoreFlatType::I32]);
}

#[test]
fn variant_257_cases_uses_u16_discriminant() {
    // 257 cases → discr_size = 2.
    let mut payloads = Vec::with_capacity(257);
    for _ in 0..257 {
        payloads.push(None);
    }
    assert_eq!(alignment_of_variant(&payloads), 2);
    // Payload region is 0 bytes wide; size = align_up(2, 2) = 2.
    assert_eq!(size_of_variant(&payloads), 2);
    assert_eq!(variant_payload_offset(&payloads), 2);
}

// ---------------------------------------------------------------------
// join_types — exhaustive spot checks.
// ---------------------------------------------------------------------

#[test]
fn join_types_rules_match_spec() {
    use CoreFlatType::*;
    // Same-type identity.
    assert_eq!(join_types(I32, I32), I32);
    assert_eq!(join_types(I64, I64), I64);
    assert_eq!(join_types(F32, F32), F32);
    assert_eq!(join_types(F64, F64), F64);
    // 4-byte mix collapses to i32.
    assert_eq!(join_types(I32, F32), I32);
    assert_eq!(join_types(F32, I32), I32);
    // Any wider mix widens to i64.
    assert_eq!(join_types(I32, I64), I64);
    assert_eq!(join_types(I64, I32), I64);
    assert_eq!(join_types(I32, F64), I64);
    assert_eq!(join_types(F64, I32), I64);
    assert_eq!(join_types(F32, F64), I64);
    assert_eq!(join_types(F64, F32), I64);
    assert_eq!(join_types(I64, F32), I64);
    assert_eq!(join_types(F32, I64), I64);
    assert_eq!(join_types(I64, F64), I64);
    assert_eq!(join_types(F64, I64), I64);
}

// ---------------------------------------------------------------------
// option<u32> — memory round-trip.
// ---------------------------------------------------------------------

#[test]
fn option_u32_none_and_some_round_trip_through_memory() {
    let some_layout = FieldLayout::from_prim(&PrimValType::U32);
    let mut mem = vec![0xAAu8; 8];

    // None.
    let none_val = ComponentValue::Option(None);
    store_option(some_layout, &none_val, &mut mem, 0, |_, _, _| {
        panic!("store_some must not be invoked for None")
    })
    .unwrap();
    // Discriminant = 0.
    assert_eq!(mem[0], 0);
    let loaded = load_option(some_layout, &mem, 0, |_, _| {
        panic!("load_some must not be invoked for None")
    })
    .unwrap();
    assert_eq!(loaded, none_val);

    // Some(42).
    let some_val =
        ComponentValue::Option(Some(Box::new(ComponentValue::U32(42))));
    mem.fill(0xAA);
    store_option(some_layout, &some_val, &mut mem, 0, store_scalar).unwrap();
    // Discriminant = 1 at offset 0; payload at offset 4 = little-endian
    // 42 = [0x2A, 0x00, 0x00, 0x00].
    assert_eq!(mem[0], 1);
    assert_eq!(&mem[4..8], &[0x2A, 0x00, 0x00, 0x00]);
    let loaded = load_option(some_layout, &mem, 0, |m, off| {
        load_scalar(&PrimValType::U32, m, off)
    })
    .unwrap();
    assert_eq!(loaded, some_val);
}

// ---------------------------------------------------------------------
// result<i32, string> — memory round-trip.
// ---------------------------------------------------------------------

#[test]
fn result_i32_string_ok_and_err_round_trip_through_memory() {
    // ok = s32 (align 4, size 4); err = string (align 4, size 8).
    let ok_layout = Some(FieldLayout::from_prim(&PrimValType::S32));
    let err_layout = Some(FieldLayout::new(4, 8));

    // Total: discr = 1 → align_up(1, 4) = 4 (payload_off), max_payload
    // = max(4, 8) = 8, size = align_up(4 + 8, 4) = 12. Give ourselves
    // 32 bytes so realloc can be stubbed to allocate at offset 12.
    let mut mem = vec![0u8; 64];

    // Ok(1).
    let ok_val = ComponentValue::Result(Ok(Some(Box::new(ComponentValue::S32(1)))));
    store_result(
        ok_layout,
        err_layout,
        &ok_val,
        &mut mem,
        0,
        store_scalar,
        |_, _, _| panic!("store_err must not fire for Ok"),
    )
    .unwrap();
    assert_eq!(mem[0], 0); // ok discriminant
    assert_eq!(&mem[4..8], &[0x01, 0x00, 0x00, 0x00]);
    let loaded = load_result(
        ok_layout,
        err_layout,
        &mem,
        0,
        |m, off| load_scalar(&PrimValType::S32, m, off),
        |_, _| panic!("load_err must not fire for Ok"),
    )
    .unwrap();
    assert_eq!(loaded, ok_val);

    // Err("bad").
    mem.fill(0);
    let err_val =
        ComponentValue::Result(Err(Some(Box::new(ComponentValue::Str("bad".into())))));
    // Give the string helper a bump-allocator to work with.
    let mut bump: u32 = 32;
    let mut realloc = |_orig: u32, _old_sz: u32, _align: u32, sz: u32| {
        let ret = bump;
        bump = bump.saturating_add(sz);
        Ok::<u32, CanonError>(ret)
    };
    store_result(
        ok_layout,
        err_layout,
        &err_val,
        &mut mem,
        0,
        |_, _, _| panic!("store_ok must not fire for Err"),
        |v, m, off| {
            let ComponentValue::Str(s) = v else {
                panic!("expected string in Err payload")
            };
            store_string(m, &mut realloc, StringEncoding::Utf8, off, s)
        },
    )
    .unwrap();
    assert_eq!(mem[0], 1); // err discriminant
    // Payload at offset 4 is a (ptr, tagged_len) pair.
    let ptr = u32::from_le_bytes([mem[4], mem[5], mem[6], mem[7]]);
    let tagged = u32::from_le_bytes([mem[8], mem[9], mem[10], mem[11]]);
    assert_eq!(ptr, 32);
    assert_eq!(tagged, 3);
    assert_eq!(&mem[32..35], b"bad");
    let loaded = load_result(
        ok_layout,
        err_layout,
        &mem,
        0,
        |_, _| panic!("load_ok must not fire for Err"),
        |m, off| {
            let s = wasmcm_canonical::load_string(m, off, StringEncoding::Utf8)?;
            Ok(ComponentValue::Str(s))
        },
    )
    .unwrap();
    assert_eq!(loaded, err_val);
}

// ---------------------------------------------------------------------
// Variant discriminant OOR.
// ---------------------------------------------------------------------

#[test]
fn load_variant_rejects_out_of_range_discriminant() {
    let cases: [(&str, Option<FieldLayout>); 2] = [("a", None), ("b", None)];
    let mem = [7u8];
    let err = load_variant(&cases, &mem, 0, |_, _, _| unreachable!()).unwrap_err();
    assert_eq!(
        err,
        CanonError::InvalidVariantCase {
            discriminant: 7,
            cases: 2
        }
    );
}

#[test]
fn flat_lift_variant_rejects_out_of_range_discriminant() {
    let cases: [(&str, Option<&[CoreFlatType]>); 2] = [("a", None), ("b", None)];
    let vals = [CoreValue::I32(5)];
    let mut cursor = 0;
    let err =
        flat_lift_variant(&cases, &vals, &mut cursor, |_, _| unreachable!()).unwrap_err();
    assert_eq!(
        err,
        CanonError::InvalidVariantCase {
            discriminant: 5,
            cases: 2
        }
    );
}

#[test]
fn store_variant_rejects_unknown_case_label() {
    let cases: [(&str, Option<FieldLayout>); 2] = [("a", None), ("b", None)];
    let value = ComponentValue::Variant {
        case: "c".into(),
        case_index: 0,
        payload: None,
    };
    let mut mem = [0u8; 1];
    let err = store_variant(&cases, &value, &mut mem, 0, |_, _, _, _| Ok(())).unwrap_err();
    assert!(matches!(err, CanonError::UnknownVariantCase(ref s) if s == "c"));
}

#[test]
fn store_variant_rejects_non_variant_value() {
    let cases: [(&str, Option<FieldLayout>); 2] = [("a", None), ("b", None)];
    let value = ComponentValue::S32(0);
    let mut mem = [0u8; 1];
    let err = store_variant(&cases, &value, &mut mem, 0, |_, _, _, _| Ok(())).unwrap_err();
    assert!(matches!(err, CanonError::TypeMismatch { .. }));
}

// ---------------------------------------------------------------------
// Flat lift/lower — join coercion and zero-padding.
// ---------------------------------------------------------------------

/// variant { a(i32), b(i64) } — joined payload slot = I64. Lifting
/// case a requires reading its i32 payload out of an I64 wire slot
/// (truncation); lowering case a widens back into I64 (zero-extend).
#[test]
fn flat_variant_i32_i64_lifts_low_bits_and_lowers_zero_extend() {
    let a_flat = [CoreFlatType::I32];
    let b_flat = [CoreFlatType::I64];
    let cases: [(&str, Option<&[CoreFlatType]>); 2] =
        [("a", Some(&a_flat)), ("b", Some(&b_flat))];

    // Lower case a with payload -1 (i32). Expected joined wire slot =
    // zero-extended i32 as i64 = 0xFFFF_FFFF (positive when read as
    // i64).
    let value = ComponentValue::Variant {
        case: "a".into(),
        case_index: 0,
        payload: Some(Box::new(ComponentValue::S32(-1))),
    };
    let lowered = flat_lower_variant(&cases, &value, |_idx, payload_val| {
        Ok(wasmcm_canonical::flat_lower(payload_val))
    })
    .unwrap();
    assert_eq!(lowered.len(), 2);
    assert_eq!(lowered[0], CoreValue::I32(0));
    // Zero-extend of -1_i32 is 0xFFFF_FFFF_u64, which as i64 stays
    // positive (u32 max = 4_294_967_295).
    assert_eq!(lowered[1], CoreValue::I64(0xFFFF_FFFF));

    // Lift it back: the I64 slot truncates back to the low i32.
    let types = [PrimValType::S32, PrimValType::S64];
    let mut cursor = 0;
    let lifted = flat_lift_variant(&cases, &lowered, &mut cursor, |idx, slots| {
        wasmcm_canonical::flat_lift(&types[idx], slots)
    })
    .unwrap();
    assert_eq!(cursor, 2);
    assert_eq!(lifted, value);
}

/// variant { a(i32, i32), b(i32) } — joined length = 2. Lowering case
/// b (which has only one payload slot) must pad the trailing joined
/// slot with I32(0).
#[test]
fn flat_variant_short_case_pads_trailing_slots_with_zero() {
    let a_flat = [CoreFlatType::I32, CoreFlatType::I32];
    let b_flat = [CoreFlatType::I32];
    let cases: [(&str, Option<&[CoreFlatType]>); 2] =
        [("a", Some(&a_flat)), ("b", Some(&b_flat))];

    // Sanity: joined has two payload slots.
    let case_flats: [Option<&[CoreFlatType]>; 2] = [Some(&a_flat), Some(&b_flat)];
    assert_eq!(
        flatten_variant(&case_flats),
        vec![CoreFlatType::I32, CoreFlatType::I32, CoreFlatType::I32]
    );

    // Lower case b: one payload slot + one padded zero.
    let value = ComponentValue::Variant {
        case: "b".into(),
        case_index: 1,
        payload: Some(Box::new(ComponentValue::S32(0x1234_5678))),
    };
    let lowered = flat_lower_variant(&cases, &value, |_idx, v| {
        Ok(wasmcm_canonical::flat_lower(v))
    })
    .unwrap();
    assert_eq!(
        lowered,
        vec![
            CoreValue::I32(1),
            CoreValue::I32(0x1234_5678),
            CoreValue::I32(0),
        ]
    );

    // And lift back — the trailing zero is ignored on lift; case b's
    // flat_types has length 1.
    let mut cursor = 0;
    let lifted = flat_lift_variant(&cases, &lowered, &mut cursor, |_idx, slots| {
        // Case b's payload is a single i32.
        wasmcm_canonical::flat_lift(&PrimValType::S32, slots)
    })
    .unwrap();
    assert_eq!(cursor, 3);
    assert_eq!(lifted, value);
}

/// variant { a(f32), b(i32) } — joined slot = I32 (4-byte mix). Lower
/// case a: reinterpret the f32 bits as i32 for the wire. Lift back:
/// reinterpret the I32 wire slot back as f32.
#[test]
fn flat_variant_f32_i32_joins_to_i32_with_bit_reinterpret() {
    let a_flat = [CoreFlatType::F32];
    let b_flat = [CoreFlatType::I32];
    let cases: [(&str, Option<&[CoreFlatType]>); 2] =
        [("a", Some(&a_flat)), ("b", Some(&b_flat))];
    let case_flats: [Option<&[CoreFlatType]>; 2] = [Some(&a_flat), Some(&b_flat)];
    assert_eq!(
        flatten_variant(&case_flats),
        vec![CoreFlatType::I32, CoreFlatType::I32]
    );

    let value = ComponentValue::Variant {
        case: "a".into(),
        case_index: 0,
        payload: Some(Box::new(ComponentValue::F32(1.5))),
    };
    let lowered = flat_lower_variant(&cases, &value, |_idx, v| {
        Ok(wasmcm_canonical::flat_lower(v))
    })
    .unwrap();
    // 1.5f32 = 0x3FC0_0000, reinterpret as i32 = 0x3FC0_0000.
    assert_eq!(lowered[0], CoreValue::I32(0));
    assert_eq!(lowered[1], CoreValue::I32(0x3FC0_0000));

    let mut cursor = 0;
    let lifted = flat_lift_variant(&cases, &lowered, &mut cursor, |_idx, slots| {
        wasmcm_canonical::flat_lift(&PrimValType::F32, slots)
    })
    .unwrap();
    assert_eq!(cursor, 2);
    assert_eq!(lifted, value);
}

/// variant { a(i32), b(f64) } — joined slot = I64. Case a's i32
/// payload widens to I64 for the wire and truncates back on lift. Case
/// b's f64 payload bit-reinterprets to/from I64.
#[test]
fn flat_variant_i32_f64_joins_to_i64_both_directions() {
    let a_flat = [CoreFlatType::I32];
    let b_flat = [CoreFlatType::F64];
    let cases: [(&str, Option<&[CoreFlatType]>); 2] =
        [("a", Some(&a_flat)), ("b", Some(&b_flat))];

    // Case b: 2.5 f64 = 0x4004_0000_0000_0000.
    let value = ComponentValue::Variant {
        case: "b".into(),
        case_index: 1,
        payload: Some(Box::new(ComponentValue::F64(2.5))),
    };
    let lowered = flat_lower_variant(&cases, &value, |_idx, v| {
        Ok(wasmcm_canonical::flat_lower(v))
    })
    .unwrap();
    #[allow(clippy::cast_possible_wrap)]
    let expected_bits = 2.5f64.to_bits() as i64;
    assert_eq!(lowered, vec![CoreValue::I32(1), CoreValue::I64(expected_bits)]);

    let mut cursor = 0;
    let lifted = flat_lift_variant(&cases, &lowered, &mut cursor, |_idx, slots| {
        wasmcm_canonical::flat_lift(&PrimValType::F64, slots)
    })
    .unwrap();
    assert_eq!(cursor, 2);
    assert_eq!(lifted, value);
}

// ---------------------------------------------------------------------
// option<u32> — flat round-trip.
// ---------------------------------------------------------------------

#[test]
fn flat_option_u32_round_trips_via_flat_wire() {
    let some_flat = [CoreFlatType::I32];

    // None.
    let none_val = ComponentValue::Option(None);
    let lowered = flat_lower_option(&some_flat, &none_val, |_| unreachable!()).unwrap();
    // Discriminant + one padded slot (joined length = 1).
    assert_eq!(lowered, vec![CoreValue::I32(0), CoreValue::I32(0)]);
    let mut cursor = 0;
    let lifted = flat_lift_option(&some_flat, &lowered, &mut cursor, |_| unreachable!())
        .unwrap();
    assert_eq!(cursor, 2);
    assert_eq!(lifted, none_val);

    // Some(7).
    let some_val = ComponentValue::Option(Some(Box::new(ComponentValue::U32(7))));
    let lowered = flat_lower_option(&some_flat, &some_val, |v| {
        Ok(wasmcm_canonical::flat_lower(v))
    })
    .unwrap();
    assert_eq!(lowered, vec![CoreValue::I32(1), CoreValue::I32(7)]);
    let mut cursor = 0;
    let lifted = flat_lift_option(&some_flat, &lowered, &mut cursor, |slots| {
        wasmcm_canonical::flat_lift(&PrimValType::U32, slots)
    })
    .unwrap();
    assert_eq!(cursor, 2);
    assert_eq!(lifted, some_val);
}

// ---------------------------------------------------------------------
// result<i32, i32> — flat round-trip.
// ---------------------------------------------------------------------

#[test]
fn flat_result_i32_i32_round_trips_ok_and_err() {
    let ok_flat = [CoreFlatType::I32];
    let err_flat = [CoreFlatType::I32];

    // Ok(3).
    let ok_val = ComponentValue::Result(Ok(Some(Box::new(ComponentValue::S32(3)))));
    let lowered = flat_lower_result(
        Some(&ok_flat),
        Some(&err_flat),
        &ok_val,
        |v| Ok(wasmcm_canonical::flat_lower(v)),
        |_| unreachable!("err lowerer must not fire for Ok"),
    )
    .unwrap();
    assert_eq!(lowered, vec![CoreValue::I32(0), CoreValue::I32(3)]);
    let mut cursor = 0;
    let lifted = flat_lift_result(
        Some(&ok_flat),
        Some(&err_flat),
        &lowered,
        &mut cursor,
        |slots| wasmcm_canonical::flat_lift(&PrimValType::S32, slots),
        |_| unreachable!("err lifter must not fire for Ok"),
    )
    .unwrap();
    assert_eq!(cursor, 2);
    assert_eq!(lifted, ok_val);

    // Err(-2).
    let err_val = ComponentValue::Result(Err(Some(Box::new(ComponentValue::S32(-2)))));
    let lowered = flat_lower_result(
        Some(&ok_flat),
        Some(&err_flat),
        &err_val,
        |_| unreachable!("ok lowerer must not fire for Err"),
        |v| Ok(wasmcm_canonical::flat_lower(v)),
    )
    .unwrap();
    assert_eq!(lowered, vec![CoreValue::I32(1), CoreValue::I32(-2)]);
    let mut cursor = 0;
    let lifted = flat_lift_result(
        Some(&ok_flat),
        Some(&err_flat),
        &lowered,
        &mut cursor,
        |_| unreachable!("ok lifter must not fire for Err"),
        |slots| wasmcm_canonical::flat_lift(&PrimValType::S32, slots),
    )
    .unwrap();
    assert_eq!(cursor, 2);
    assert_eq!(lifted, err_val);
}

// ---------------------------------------------------------------------
// Despecialization helpers.
// ---------------------------------------------------------------------

#[test]
fn option_and_variant_round_trip_through_despec_helpers() {
    let opt = ComponentValue::Option(Some(Box::new(ComponentValue::U32(9))));
    let var = option_to_variant(&opt).unwrap();
    assert_eq!(
        var,
        ComponentValue::Variant {
            case: "some".into(),
            case_index: 1,
            payload: Some(Box::new(ComponentValue::U32(9))),
        }
    );
    let opt2 = variant_to_option(var).unwrap();
    assert_eq!(opt2, opt);
}

#[test]
fn result_and_variant_round_trip_through_despec_helpers() {
    let res =
        ComponentValue::Result(Err(Some(Box::new(ComponentValue::Str("no".into())))));
    let var = result_to_variant(&res).unwrap();
    assert_eq!(
        var,
        ComponentValue::Variant {
            case: "err".into(),
            case_index: 1,
            payload: Some(Box::new(ComponentValue::Str("no".into()))),
        }
    );
    let res2 = variant_to_result(var).unwrap();
    assert_eq!(res2, res);
}

#[test]
fn enum_reduces_to_variant_with_no_payloads() {
    let e = ComponentValue::Enum {
        case: "east".into(),
        case_index: 1,
    };
    let var = enum_to_variant(&e).unwrap();
    assert_eq!(
        var,
        ComponentValue::Variant {
            case: "east".into(),
            case_index: 1,
            payload: None,
        }
    );
}

#[test]
fn variant_to_option_rejects_wrong_shape() {
    let bogus = ComponentValue::Variant {
        case: "extra".into(),
        case_index: 2,
        payload: None,
    };
    let err = variant_to_option(bogus).unwrap_err();
    assert!(matches!(err, CanonError::TypeMismatch { .. }));
}

#[test]
fn variant_to_result_rejects_wrong_shape() {
    let bogus = ComponentValue::Variant {
        case: "extra".into(),
        case_index: 2,
        payload: None,
    };
    let err = variant_to_result(bogus).unwrap_err();
    assert!(matches!(err, CanonError::TypeMismatch { .. }));
}

// ---------------------------------------------------------------------
// Shape errors — payload/no-payload mismatch between value and case.
// ---------------------------------------------------------------------

#[test]
fn store_variant_rejects_missing_payload_when_case_expects_one() {
    let payload_layout = FieldLayout::from_prim(&PrimValType::S32);
    let cases: [(&str, Option<FieldLayout>); 2] =
        [("a", None), ("b", Some(payload_layout))];
    let value = ComponentValue::Variant {
        case: "b".into(),
        case_index: 1,
        payload: None,
    };
    let mut mem = vec![0u8; 8];
    let err =
        store_variant(&cases, &value, &mut mem, 0, |_, _, _, _| Ok(())).unwrap_err();
    assert!(matches!(err, CanonError::TypeMismatch { .. }));
}

#[test]
fn store_variant_rejects_payload_when_case_declares_none() {
    let cases: [(&str, Option<FieldLayout>); 2] = [("a", None), ("b", None)];
    let value = ComponentValue::Variant {
        case: "a".into(),
        case_index: 0,
        payload: Some(Box::new(ComponentValue::S32(1))),
    };
    let mut mem = vec![0u8; 1];
    let err =
        store_variant(&cases, &value, &mut mem, 0, |_, _, _, _| Ok(())).unwrap_err();
    assert!(matches!(err, CanonError::TypeMismatch { .. }));
}

// ---------------------------------------------------------------------
// Flat arity mismatch — variant expects at least joined_len slots.
// ---------------------------------------------------------------------

#[test]
fn flat_lift_variant_rejects_slice_shorter_than_joined_flat() {
    let some_flat = [CoreFlatType::I32];
    let cases: [(&str, Option<&[CoreFlatType]>); 2] =
        [("none", None), ("some", Some(&some_flat))];
    // Joined length = 2 (discr + one payload slot). Provide only one.
    let vals = [CoreValue::I32(1)];
    let mut cursor = 0;
    let err = flat_lift_variant(&cases, &vals, &mut cursor, |_, _| unreachable!())
        .unwrap_err();
    assert!(matches!(err, CanonError::FlatArityMismatch { .. }));
}

// ---------------------------------------------------------------------
// Nested variant — variant inside option.
// ---------------------------------------------------------------------

#[test]
fn nested_option_variant_round_trips_through_memory() {
    // option<variant { a(u32), b }> — some_layout = variant layout.
    let inner_payloads: [Option<FieldLayout>; 2] =
        [Some(FieldLayout::from_prim(&PrimValType::U32)), None];
    let inner_size = size_of_variant(&inner_payloads);
    let inner_align = alignment_of_variant(&inner_payloads);
    let inner_layout = FieldLayout::new(inner_align, inner_size);

    let inner_value = ComponentValue::Variant {
        case: "a".into(),
        case_index: 0,
        payload: Some(Box::new(ComponentValue::U32(0xDEAD_BEEF))),
    };
    let value = ComponentValue::Option(Some(Box::new(inner_value.clone())));

    let outer_payloads: [Option<FieldLayout>; 2] = [None, Some(inner_layout)];
    let mut mem = vec![0u8; size_of_variant(&outer_payloads) as usize];

    let inner_cases: [(&str, Option<FieldLayout>); 2] =
        [("a", Some(FieldLayout::from_prim(&PrimValType::U32))), ("b", None)];
    store_option(inner_layout, &value, &mut mem, 0, |v, m, off| {
        store_variant(&inner_cases, v, m, off, |_i, iv, im, ioff| {
            store_scalar(iv, im, ioff)
        })
    })
    .unwrap();

    let loaded = load_option(inner_layout, &mem, 0, |m, off| {
        load_variant(&inner_cases, m, off, |_i, im, ioff| {
            load_scalar(&PrimValType::U32, im, ioff)
        })
    })
    .unwrap();
    assert_eq!(loaded, value);
}

// ---------------------------------------------------------------------
// Result with no payloads at all — flat form is just a discriminant.
// ---------------------------------------------------------------------

#[test]
fn flat_result_both_arms_payloadless_flattens_to_single_i32() {
    let case_flats: [Option<&[CoreFlatType]>; 2] = [None, None];
    assert_eq!(flatten_variant(&case_flats), vec![CoreFlatType::I32]);

    let ok_val: ComponentValue = ComponentValue::Result(Ok(None));
    let lowered = flat_lower_result(
        None,
        None,
        &ok_val,
        |_| unreachable!("no payload lowerer"),
        |_| unreachable!("no payload lowerer"),
    )
    .unwrap();
    assert_eq!(lowered, vec![CoreValue::I32(0)]);

    let mut cursor = 0;
    let lifted = flat_lift_result(
        None,
        None,
        &lowered,
        &mut cursor,
        |_| unreachable!("no payload lifter"),
        |_| unreachable!("no payload lifter"),
    )
    .unwrap();
    assert_eq!(cursor, 1);
    assert_eq!(lifted, ok_val);
}
