//! Round-trips for the M4 aggregate arms — record, tuple, flags, enum.
//!
//! Recursion is expressed with callbacks; these tests exercise the
//! `load_record` / `store_record` / `load_tuple` / `store_tuple` /
//! `load_flags` / `store_flags` / `load_enum` / `store_enum` helpers
//! and the corresponding `flat_lift_*` / `flat_lower_*` helpers.
//!
//! Nested records exercise the recursive path (a record whose fields
//! include another record).

use wasmcm_canonical::{
    flat_lift_enum, flat_lift_flags, flat_lift_record, flat_lift_tuple, flat_lower_enum,
    flat_lower_flags, flat_lower_record, flat_lower_tuple, load_enum, load_flags,
    load_record, load_scalar, load_tuple, store_enum, store_flags, store_record,
    store_scalar, store_tuple, CanonError, ComponentValue, CoreValue, FieldLayout,
};
use wasmcm_ir::PrimValType;

// ---------------------------------------------------------------------
// Record — memory round-trips.
// ---------------------------------------------------------------------

#[test]
fn record_two_i32_stores_and_loads_via_callbacks() {
    // record { x: i32, y: i32 } — 8 bytes.
    let fields: [(&str, FieldLayout); 2] = [
        ("x", FieldLayout::from_prim(&PrimValType::S32)),
        ("y", FieldLayout::from_prim(&PrimValType::S32)),
    ];
    let value = ComponentValue::Record(vec![
        ("x".into(), ComponentValue::S32(-7)),
        ("y".into(), ComponentValue::S32(42)),
    ]);
    let mut mem = vec![0u8; 16];
    let ComponentValue::Record(field_values) = &value else {
        unreachable!()
    };
    store_record(&fields, field_values, &mut mem, 0, |_idx, val, m, off| {
        store_scalar(val, m, off)
    })
    .unwrap();
    let loaded = load_record(&fields, &mem, 0, |_idx, m, off| {
        load_scalar(&PrimValType::S32, m, off)
    })
    .unwrap();
    assert_eq!(loaded, value);
}

#[test]
fn record_i8_i32_pads_i32_field_to_offset_four_in_memory() {
    // record { a: s8, b: s32 } — s8@0, pad3, s32@4.
    let fields: [(&str, FieldLayout); 2] = [
        ("a", FieldLayout::from_prim(&PrimValType::S8)),
        ("b", FieldLayout::from_prim(&PrimValType::S32)),
    ];
    let value = ComponentValue::Record(vec![
        ("a".into(), ComponentValue::S8(-1)),
        ("b".into(), ComponentValue::S32(0x0403_0201)),
    ]);
    let mut mem = vec![0xAAu8; 12];
    let ComponentValue::Record(vals) = &value else {
        unreachable!()
    };
    let types = [PrimValType::S8, PrimValType::S32];
    store_record(&fields, vals, &mut mem, 0, |idx, v, m, off| {
        // Sanity: field b must land at offset 4, not 1.
        if idx == 1 {
            assert_eq!(off, 4, "b field should be aligned to offset 4");
        }
        let _ = types[idx]; // keep the array in scope for symmetry.
        store_scalar(v, m, off)
    })
    .unwrap();
    // Bytes 1..4 remain the pre-existing 0xAA sentinel — no zeroing
    // has been forced on the padding.
    assert_eq!(&mem[1..4], &[0xAA, 0xAA, 0xAA]);
    assert_eq!(&mem[4..8], &[0x01, 0x02, 0x03, 0x04]);
    let loaded = load_record(&fields, &mem, 0, |idx, m, off| {
        load_scalar(&types[idx], m, off)
    })
    .unwrap();
    assert_eq!(loaded, value);
}

#[test]
fn record_nested_round_trips_through_memory() {
    // outer { p: i32, inner { q: s16, r: s16 }, s: s8 }
    // Inner layout: s16@0, s16@2 -> size 4, align 2.
    // Outer layout: i32@0, inner@4 (align 2 satisfied), s8@8 -> pad3
    //   to align 4 -> total 12.
    let inner_fields: [(&str, FieldLayout); 2] = [
        ("q", FieldLayout::from_prim(&PrimValType::S16)),
        ("r", FieldLayout::from_prim(&PrimValType::S16)),
    ];
    let inner_layout = FieldLayout::new(2, 4);
    let outer_fields: [(&str, FieldLayout); 3] = [
        ("p", FieldLayout::from_prim(&PrimValType::S32)),
        ("inner", inner_layout),
        ("s", FieldLayout::from_prim(&PrimValType::S8)),
    ];
    let inner_value = ComponentValue::Record(vec![
        ("q".into(), ComponentValue::S16(-1)),
        ("r".into(), ComponentValue::S16(2)),
    ]);
    let value = ComponentValue::Record(vec![
        ("p".into(), ComponentValue::S32(0x0102_0304)),
        ("inner".into(), inner_value.clone()),
        ("s".into(), ComponentValue::S8(9)),
    ]);
    let ComponentValue::Record(outer_vals) = &value else {
        unreachable!()
    };
    let mut mem = vec![0u8; 16];
    store_record(&outer_fields, outer_vals, &mut mem, 0, |idx, v, m, off| {
        match idx {
            0 | 2 => store_scalar(v, m, off),
            1 => {
                let ComponentValue::Record(inner_vals) = v else {
                    panic!("expected record");
                };
                store_record(&inner_fields, inner_vals, m, off, |_i, iv, im, ioff| {
                    store_scalar(iv, im, ioff)
                })
            }
            _ => unreachable!(),
        }
    })
    .unwrap();
    let loaded = load_record(&outer_fields, &mem, 0, |idx, m, off| match idx {
        0 => load_scalar(&PrimValType::S32, m, off),
        1 => load_record(&inner_fields, m, off, |_i, im, ioff| {
            load_scalar(&PrimValType::S16, im, ioff)
        }),
        2 => load_scalar(&PrimValType::S8, m, off),
        _ => unreachable!(),
    })
    .unwrap();
    assert_eq!(loaded, value);
}

#[test]
fn store_record_rejects_arity_mismatch() {
    let fields: [(&str, FieldLayout); 2] = [
        ("x", FieldLayout::from_prim(&PrimValType::S32)),
        ("y", FieldLayout::from_prim(&PrimValType::S32)),
    ];
    let vals = vec![("x".into(), ComponentValue::S32(0))];
    let mut mem = vec![0u8; 16];
    let err = store_record(&fields, &vals, &mut mem, 0, |_, v, m, o| {
        store_scalar(v, m, o)
    })
    .unwrap_err();
    assert!(matches!(err, CanonError::TypeMismatch { .. }));
}

#[test]
fn store_record_rejects_field_name_mismatch() {
    let fields: [(&str, FieldLayout); 2] = [
        ("x", FieldLayout::from_prim(&PrimValType::S32)),
        ("y", FieldLayout::from_prim(&PrimValType::S32)),
    ];
    let vals = vec![
        ("x".into(), ComponentValue::S32(0)),
        ("wrong".into(), ComponentValue::S32(0)),
    ];
    let mut mem = vec![0u8; 16];
    let err = store_record(&fields, &vals, &mut mem, 0, |_, v, m, o| {
        store_scalar(v, m, o)
    })
    .unwrap_err();
    assert!(matches!(err, CanonError::TypeMismatch { .. }));
}

// ---------------------------------------------------------------------
// Tuple — memory round-trips.
// ---------------------------------------------------------------------

#[test]
fn tuple_i32_f64_stores_and_loads() {
    // tuple<i32, f64> — i32@0, pad4, f64@8; size 16, align 8.
    let elements = [
        FieldLayout::from_prim(&PrimValType::S32),
        FieldLayout::from_prim(&PrimValType::F64),
    ];
    let value = ComponentValue::Tuple(vec![
        ComponentValue::S32(-99),
        ComponentValue::F64(1.5),
    ]);
    let ComponentValue::Tuple(vals) = &value else {
        unreachable!()
    };
    let mut mem = vec![0u8; 24];
    let types = [PrimValType::S32, PrimValType::F64];
    store_tuple(&elements, vals, &mut mem, 0, |idx, v, m, off| {
        if idx == 1 {
            assert_eq!(off, 8, "f64 element should be aligned to offset 8");
        }
        let _ = types[idx];
        store_scalar(v, m, off)
    })
    .unwrap();
    let loaded = load_tuple(&elements, &mem, 0, |idx, m, off| {
        load_scalar(&types[idx], m, off)
    })
    .unwrap();
    assert_eq!(loaded, value);
}

// ---------------------------------------------------------------------
// Flags — memory round-trips + bit-packing checks.
// ---------------------------------------------------------------------

#[test]
fn flags_five_labels_packs_bits_into_one_byte() {
    let labels: [&str; 5] = ["red", "green", "blue", "alpha", "extra"];
    let set: Vec<String> = vec!["red".into(), "blue".into(), "extra".into()];
    let mut mem = [0u8; 1];
    store_flags(&labels, &set, &mut mem, 0).unwrap();
    // bit 0 (red), bit 2 (blue), bit 4 (extra) => 0b0001_0101 = 0x15.
    assert_eq!(mem, [0x15]);
    let loaded = load_flags(&labels, &mem, 0).unwrap();
    assert_eq!(loaded, ComponentValue::Flags(set));
}

#[test]
fn flags_seventeen_labels_packs_into_four_bytes() {
    // Labels a..q. Set the last one — bit 16 — and one other.
    let labels: [&str; 17] = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p",
        "q",
    ];
    let set: Vec<String> = vec!["a".into(), "q".into()];
    let mut mem = [0xFFu8; 4];
    store_flags(&labels, &set, &mut mem, 0).unwrap();
    // Bit 0 in byte 0, bit 16 in byte 2 (bit 0 within it) => 0x01,
    // 0x00, 0x01, 0x00.
    assert_eq!(mem, [0x01, 0x00, 0x01, 0x00]);
    let loaded = load_flags(&labels, &mem, 0).unwrap();
    assert_eq!(loaded, ComponentValue::Flags(vec!["a".into(), "q".into()]));
}

#[test]
fn flags_empty_set_writes_all_zero_bytes() {
    let labels: [&str; 5] = ["a", "b", "c", "d", "e"];
    let mut mem = [0xFFu8; 1];
    store_flags(&labels, &[], &mut mem, 0).unwrap();
    assert_eq!(mem, [0x00]);
    let loaded = load_flags(&labels, &mem, 0).unwrap();
    assert_eq!(loaded, ComponentValue::Flags(Vec::new()));
}

#[test]
fn store_flags_rejects_unknown_label() {
    let labels: [&str; 3] = ["red", "green", "blue"];
    let set: Vec<String> = vec!["purple".into()];
    let mut mem = [0u8; 1];
    let err = store_flags(&labels, &set, &mut mem, 0).unwrap_err();
    assert!(matches!(err, CanonError::UnknownFlagLabel(ref s) if s == "purple"));
}

// ---------------------------------------------------------------------
// Enum — memory round-trips.
// ---------------------------------------------------------------------

#[test]
fn enum_three_cases_writes_one_byte_discriminant() {
    let cases: [&str; 3] = ["north", "east", "south"];
    let value = ComponentValue::Enum {
        case: "east".into(),
        case_index: 1,
    };
    let mut mem = [0xFFu8; 4];
    store_enum(&cases, &value, &mut mem, 0).unwrap();
    assert_eq!(mem[0], 1);
    // Bytes 1..4 are left alone (the discriminant is 1 byte wide).
    assert_eq!(&mem[1..], &[0xFF, 0xFF, 0xFF]);
    let loaded = load_enum(&cases, &mem, 0).unwrap();
    assert_eq!(loaded, value);
}

#[test]
fn enum_two_hundred_fifty_seven_cases_writes_two_byte_discriminant() {
    // 257 cases forces a u16 discriminant.
    let case_labels: Vec<String> = (0..257).map(|i| alloc::format!("c{i}")).collect();
    let cases: Vec<&str> = case_labels.iter().map(String::as_str).collect();
    let idx: u32 = 200;
    let value = ComponentValue::Enum {
        case: case_labels[idx as usize].clone(),
        case_index: idx,
    };
    let mut mem = [0u8; 4];
    store_enum(&cases, &value, &mut mem, 0).unwrap();
    #[allow(clippy::cast_possible_truncation)]
    let expected = (idx as u16).to_le_bytes();
    assert_eq!(&mem[..2], &expected);
    let loaded = load_enum(&cases, &mem, 0).unwrap();
    assert_eq!(loaded, value);
}

#[test]
fn load_enum_rejects_out_of_range_discriminant() {
    let cases: [&str; 3] = ["a", "b", "c"];
    let mem = [5u8];
    let err = load_enum(&cases, &mem, 0).unwrap_err();
    assert_eq!(
        err,
        CanonError::EnumDiscriminantOutOfRange {
            discriminant: 5,
            cases: 3
        }
    );
}

#[test]
fn store_enum_rejects_unknown_case() {
    let cases: [&str; 2] = ["north", "south"];
    let value = ComponentValue::Enum {
        case: "east".into(),
        case_index: 5,
    };
    let mut mem = [0u8; 1];
    let err = store_enum(&cases, &value, &mut mem, 0).unwrap_err();
    assert!(matches!(err, CanonError::UnknownEnumCase(ref s) if s == "east"));
}

#[test]
fn store_enum_rejects_non_enum_value() {
    let cases: [&str; 2] = ["north", "south"];
    let value = ComponentValue::S32(0);
    let mut mem = [0u8; 1];
    let err = store_enum(&cases, &value, &mut mem, 0).unwrap_err();
    assert!(matches!(err, CanonError::TypeMismatch { .. }));
}

// ---------------------------------------------------------------------
// Flat lift / lower — aggregates.
// ---------------------------------------------------------------------

#[test]
fn flat_record_two_i32_round_trips() {
    let value = ComponentValue::Record(vec![
        ("x".into(), ComponentValue::S32(-3)),
        ("y".into(), ComponentValue::S32(7)),
    ]);
    let lowered = flat_lower_record(&value, |_idx, v| Ok(wasmcm_canonical::flat_lower(v)))
        .unwrap();
    assert_eq!(lowered, vec![CoreValue::I32(-3), CoreValue::I32(7)]);
    let names = ["x", "y"];
    let types = [PrimValType::S32, PrimValType::S32];
    let mut cursor = 0;
    let lifted =
        flat_lift_record(&names, &lowered, &mut cursor, |idx, slots, cur| {
            let start = *cur;
            let end = start + 1; // scalars occupy one slot
            *cur = end;
            wasmcm_canonical::flat_lift(&types[idx], &slots[start..end])
        })
        .unwrap();
    assert_eq!(cursor, 2);
    assert_eq!(lifted, value);
}

#[test]
fn flat_tuple_i32_f64_round_trips() {
    let value = ComponentValue::Tuple(vec![
        ComponentValue::S32(-11),
        ComponentValue::F64(2.5),
    ]);
    let lowered = flat_lower_tuple(&value, |_idx, v| Ok(wasmcm_canonical::flat_lower(v)))
        .unwrap();
    assert_eq!(lowered, vec![CoreValue::I32(-11), CoreValue::F64(2.5)]);
    let types = [PrimValType::S32, PrimValType::F64];
    let mut cursor = 0;
    let lifted =
        flat_lift_tuple(types.len(), &lowered, &mut cursor, |idx, slots, cur| {
            let start = *cur;
            let end = start + 1;
            *cur = end;
            wasmcm_canonical::flat_lift(&types[idx], &slots[start..end])
        })
        .unwrap();
    assert_eq!(cursor, 2);
    assert_eq!(lifted, value);
}

#[test]
fn flat_flags_five_labels_round_trips() {
    let labels: [&str; 5] = ["a", "b", "c", "d", "e"];
    let value = ComponentValue::Flags(vec!["b".into(), "e".into()]);
    let lowered = flat_lower_flags(&labels, &value).unwrap();
    // Bit 1 (b) + bit 4 (e) => 0b0001_0010 = 0x12.
    assert_eq!(lowered, vec![CoreValue::I32(0x12)]);
    let mut cursor = 0;
    let lifted = flat_lift_flags(&labels, &lowered, &mut cursor).unwrap();
    assert_eq!(cursor, 1);
    assert_eq!(lifted, value);
}

#[test]
fn flat_flags_thirty_three_labels_uses_two_i32_slots() {
    let labels_owned: Vec<String> = (0..33).map(|i| alloc::format!("f{i}")).collect();
    let labels: Vec<&str> = labels_owned.iter().map(String::as_str).collect();
    // Set bit 0 and bit 32.
    let set = vec!["f0".into(), "f32".into()];
    let value = ComponentValue::Flags(set.clone());
    let lowered = flat_lower_flags(&labels, &value).unwrap();
    assert_eq!(lowered.len(), 2);
    assert_eq!(lowered[0], CoreValue::I32(1)); // bit 0
    assert_eq!(lowered[1], CoreValue::I32(1)); // bit 32 => bit 0 in second slot
    let mut cursor = 0;
    let lifted = flat_lift_flags(&labels, &lowered, &mut cursor).unwrap();
    assert_eq!(cursor, 2);
    assert_eq!(lifted, ComponentValue::Flags(set));
}

#[test]
fn flat_enum_three_cases_round_trips() {
    let cases: [&str; 3] = ["north", "east", "south"];
    let value = ComponentValue::Enum {
        case: "east".into(),
        case_index: 1,
    };
    let lowered = flat_lower_enum(&cases, &value).unwrap();
    assert_eq!(lowered, vec![CoreValue::I32(1)]);
    let mut cursor = 0;
    let lifted = flat_lift_enum(&cases, &lowered, &mut cursor).unwrap();
    assert_eq!(cursor, 1);
    assert_eq!(lifted, value);
}

#[test]
fn flat_lift_enum_rejects_out_of_range_discriminant() {
    let cases: [&str; 2] = ["a", "b"];
    let lowered = vec![CoreValue::I32(5)];
    let mut cursor = 0;
    let err = flat_lift_enum(&cases, &lowered, &mut cursor).unwrap_err();
    assert_eq!(
        err,
        CanonError::EnumDiscriminantOutOfRange {
            discriminant: 5,
            cases: 2
        }
    );
}

#[test]
fn flat_lower_flags_rejects_unknown_label() {
    let labels: [&str; 2] = ["x", "y"];
    let value = ComponentValue::Flags(vec!["z".into()]);
    let err = flat_lower_flags(&labels, &value).unwrap_err();
    assert!(matches!(err, CanonError::UnknownFlagLabel(ref s) if s == "z"));
}

#[test]
fn flat_lower_enum_rejects_unknown_case() {
    let cases: [&str; 2] = ["a", "b"];
    let value = ComponentValue::Enum {
        case: "c".into(),
        case_index: 0,
    };
    let err = flat_lower_enum(&cases, &value).unwrap_err();
    assert!(matches!(err, CanonError::UnknownEnumCase(ref s) if s == "c"));
}

#[test]
fn flat_lower_record_rejects_non_record() {
    let value = ComponentValue::S32(0);
    let err = flat_lower_record(&value, |_idx, _v| Ok(vec![])).unwrap_err();
    assert!(matches!(err, CanonError::TypeMismatch { .. }));
}

#[test]
fn flat_lower_tuple_rejects_non_tuple() {
    let value = ComponentValue::S32(0);
    let err = flat_lower_tuple(&value, |_idx, _v| Ok(vec![])).unwrap_err();
    assert!(matches!(err, CanonError::TypeMismatch { .. }));
}

// Test needs `alloc::format!` — pull it in for the whole test file.
extern crate alloc;
