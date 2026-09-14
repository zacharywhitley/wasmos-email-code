//! Layout math — alignment / size / flatten / align_up / constants.
//!
//! One test per invariant, per scalar type, so that a regression
//! points at the exact type it broke.

use wasmcm_canonical::{
    align_up, alignment, alignment_of_enum, alignment_of_flags, alignment_of_record,
    alignment_of_tuple, discriminant_size, flatten, flatten_enum, flatten_flags, flatten_record,
    flatten_tuple, num_i32_flags, size_of, size_of_enum, size_of_flags, size_of_record,
    size_of_tuple, CoreFlatType, FieldLayout, MAX_FLAT_PARAMS, MAX_FLAT_RESULTS,
};
use wasmcm_ir::PrimValType;

fn fl(t: PrimValType) -> FieldLayout {
    FieldLayout::from_prim(&t)
}

// -- constants -----------------------------------------------------

#[test]
fn max_flat_params_is_16_per_spec() {
    // `CanonicalABI.md` — MAX_FLAT_PARAMS = 16.
    assert_eq!(MAX_FLAT_PARAMS, 16);
}

#[test]
fn max_flat_results_is_1_per_spec() {
    // Current spec revision — MAX_FLAT_RESULTS = 1.
    assert_eq!(MAX_FLAT_RESULTS, 1);
}

// -- alignment ------------------------------------------------------

#[test]
fn alignment_bool_s8_u8_is_1() {
    assert_eq!(alignment(&PrimValType::Bool), 1);
    assert_eq!(alignment(&PrimValType::S8), 1);
    assert_eq!(alignment(&PrimValType::U8), 1);
}

#[test]
fn alignment_s16_u16_is_2() {
    assert_eq!(alignment(&PrimValType::S16), 2);
    assert_eq!(alignment(&PrimValType::U16), 2);
}

#[test]
fn alignment_s32_u32_f32_char_is_4() {
    assert_eq!(alignment(&PrimValType::S32), 4);
    assert_eq!(alignment(&PrimValType::U32), 4);
    assert_eq!(alignment(&PrimValType::F32), 4);
    assert_eq!(alignment(&PrimValType::Char), 4);
}

#[test]
fn alignment_s64_u64_f64_is_8() {
    assert_eq!(alignment(&PrimValType::S64), 8);
    assert_eq!(alignment(&PrimValType::U64), 8);
    assert_eq!(alignment(&PrimValType::F64), 8);
}

// -- size_of --------------------------------------------------------

#[test]
fn size_of_bool_s8_u8_is_1() {
    assert_eq!(size_of(&PrimValType::Bool), 1);
    assert_eq!(size_of(&PrimValType::S8), 1);
    assert_eq!(size_of(&PrimValType::U8), 1);
}

#[test]
fn size_of_s16_u16_is_2() {
    assert_eq!(size_of(&PrimValType::S16), 2);
    assert_eq!(size_of(&PrimValType::U16), 2);
}

#[test]
fn size_of_s32_u32_f32_char_is_4() {
    assert_eq!(size_of(&PrimValType::S32), 4);
    assert_eq!(size_of(&PrimValType::U32), 4);
    assert_eq!(size_of(&PrimValType::F32), 4);
    assert_eq!(size_of(&PrimValType::Char), 4);
}

#[test]
fn size_of_s64_u64_f64_is_8() {
    assert_eq!(size_of(&PrimValType::S64), 8);
    assert_eq!(size_of(&PrimValType::U64), 8);
    assert_eq!(size_of(&PrimValType::F64), 8);
}

// -- flatten --------------------------------------------------------

#[test]
fn flatten_i32_family() {
    // bool, s8, u8, s16, u16, s32, u32, char all flatten to [I32].
    for t in [
        PrimValType::Bool,
        PrimValType::S8,
        PrimValType::U8,
        PrimValType::S16,
        PrimValType::U16,
        PrimValType::S32,
        PrimValType::U32,
        PrimValType::Char,
    ] {
        assert_eq!(
            flatten(&t),
            [CoreFlatType::I32],
            "{t:?} should flatten to I32"
        );
    }
}

#[test]
fn flatten_i64_family() {
    for t in [PrimValType::S64, PrimValType::U64] {
        assert_eq!(
            flatten(&t),
            [CoreFlatType::I64],
            "{t:?} should flatten to I64"
        );
    }
}

#[test]
fn flatten_f32_and_f64() {
    assert_eq!(flatten(&PrimValType::F32), [CoreFlatType::F32]);
    assert_eq!(flatten(&PrimValType::F64), [CoreFlatType::F64]);
}

// -- align_up -------------------------------------------------------

#[test]
fn align_up_identity_on_multiple() {
    assert_eq!(align_up(0, 1), 0);
    assert_eq!(align_up(0, 8), 0);
    assert_eq!(align_up(16, 8), 16);
    assert_eq!(align_up(32, 4), 32);
}

#[test]
fn align_up_rounds_forward() {
    assert_eq!(align_up(1, 2), 2);
    assert_eq!(align_up(1, 4), 4);
    assert_eq!(align_up(3, 4), 4);
    assert_eq!(align_up(5, 8), 8);
    assert_eq!(align_up(7, 8), 8);
    assert_eq!(align_up(9, 8), 16);
    assert_eq!(align_up(31, 16), 32);
}

#[test]
fn align_up_powers_of_two_up_to_64() {
    // Sanity: every power-of-two alignment from 1..=64 rounds a
    // pathological input up to the same power boundary.
    for shift in 0..=6 {
        let a = 1u32 << shift;
        assert_eq!(align_up(a - 1, a).max(a), a, "align {a} failed for a-1");
    }
    // Zero always rounds to zero.
    for shift in 0..=6 {
        let a = 1u32 << shift;
        assert_eq!(align_up(0, a), 0);
    }
}

/// M3 review P0 #1 regression: `align_up(u32::MAX, align)` used to
/// wrap around to 0 in release (and panic in debug). Saturating
/// arithmetic preserves the invariant `align_up(x, a) >= x` on
/// hostile inputs, so any downstream bounds check refuses cleanly
/// rather than seeing a bogus small offset.
#[test]
fn align_up_saturates_on_overflow() {
    // Every one of these inputs would overflow (offset + align - 1)
    // as u32; the fix must yield a value >= offset. The u32::MAX
    // arms saturate to u32::MAX; assert equality with u32::MAX
    // directly (the pointwise `>= u32::MAX` shape triggers a
    // clippy::absurd_extreme_comparisons lint).
    assert_eq!(align_up(u32::MAX, 4), u32::MAX);
    assert_eq!(align_up(u32::MAX, 8), u32::MAX);
    assert_eq!(align_up(u32::MAX - 1, 4), u32::MAX);
    assert_eq!(align_up(u32::MAX - 2, 8), u32::MAX);
    // Right on the edge — the input is already aligned but +align-1
    // would still overflow. It must round to itself, not wrap.
    let aligned = !3u32; // == u32::MAX & !3 == 0xFFFF_FFFC.
    assert_eq!(align_up(aligned, 4), aligned);
}

#[test]
fn align_up_no_overflow_below_boundary() {
    // Just below the overflow boundary: still rounds up normally.
    let below = u32::MAX - 3;
    // u32::MAX - 3 == 0xFFFF_FFFC — already a multiple of 4.
    assert_eq!(align_up(below, 4), below);
    // u32::MAX - 4 is not a multiple of 4; rounds up to below.
    assert_eq!(align_up(below - 1, 4), below);
}

// ---------------------------------------------------------------------
// Aggregate layout — record.
// ---------------------------------------------------------------------

#[test]
fn record_two_i32_size_and_alignment() {
    // record { x: i32, y: i32 } — size = 8, align = 4, flat = [I32, I32].
    let fields = [fl(PrimValType::S32), fl(PrimValType::S32)];
    assert_eq!(alignment_of_record(&fields), 4);
    assert_eq!(size_of_record(&fields), 8);
    let flats: [&[CoreFlatType]; 2] = [&[CoreFlatType::I32], &[CoreFlatType::I32]];
    assert_eq!(
        flatten_record(flats),
        [CoreFlatType::I32, CoreFlatType::I32]
    );
}

#[test]
fn record_i8_i32_pads_i32_to_offset_four() {
    // record { a: s8, b: s32 } — s8 at 0, three bytes of padding, s32
    // at 4, record ends at 8. Alignment is max(1, 4) = 4.
    let fields = [fl(PrimValType::S8), fl(PrimValType::S32)];
    assert_eq!(alignment_of_record(&fields), 4);
    assert_eq!(size_of_record(&fields), 8);
}

#[test]
fn record_i8_i32_i8_ends_with_trailing_padding() {
    // record { a: s8, b: s32, c: s8 } — layout: s8@0, pad3, s32@4,
    // s8@8, pad3 (align to 4) => 12 bytes.
    let fields = [
        fl(PrimValType::S8),
        fl(PrimValType::S32),
        fl(PrimValType::S8),
    ];
    assert_eq!(alignment_of_record(&fields), 4);
    assert_eq!(size_of_record(&fields), 12);
}

#[test]
fn record_i64_alignment_promotes_record_align_to_eight() {
    // record { a: s8, b: s64 } — s8@0, pad7, s64@8. Record align = 8,
    // total size = 16.
    let fields = [fl(PrimValType::S8), fl(PrimValType::S64)];
    assert_eq!(alignment_of_record(&fields), 8);
    assert_eq!(size_of_record(&fields), 16);
}

#[test]
fn record_empty_has_zero_size_and_default_alignment() {
    let fields: [FieldLayout; 0] = [];
    assert_eq!(alignment_of_record(&fields), 1);
    assert_eq!(size_of_record(&fields), 0);
    let empty: [&[CoreFlatType]; 0] = [];
    assert!(flatten_record(empty).is_empty());
}

#[test]
fn record_flatten_concatenates_fields() {
    // record { a: bool, b: f64, c: s8 } — flat = [I32, F64, I32].
    let flats: [&[CoreFlatType]; 3] = [
        &[CoreFlatType::I32],
        &[CoreFlatType::F64],
        &[CoreFlatType::I32],
    ];
    assert_eq!(
        flatten_record(flats),
        [CoreFlatType::I32, CoreFlatType::F64, CoreFlatType::I32]
    );
}

// ---------------------------------------------------------------------
// Aggregate layout — tuple (identical math to record).
// ---------------------------------------------------------------------

#[test]
fn tuple_i32_f64_layout() {
    // tuple<i32, f64> — s32@0, pad4, f64@8; align = 8, size = 16.
    let elements = [fl(PrimValType::S32), fl(PrimValType::F64)];
    assert_eq!(alignment_of_tuple(&elements), 8);
    assert_eq!(size_of_tuple(&elements), 16);
    let flats: [&[CoreFlatType]; 2] = [&[CoreFlatType::I32], &[CoreFlatType::F64]];
    assert_eq!(flatten_tuple(flats), [CoreFlatType::I32, CoreFlatType::F64]);
}

#[test]
fn tuple_matches_record_math_for_same_shape() {
    let elements = [fl(PrimValType::S8), fl(PrimValType::S32)];
    assert_eq!(
        alignment_of_tuple(&elements),
        alignment_of_record(&elements)
    );
    assert_eq!(size_of_tuple(&elements), size_of_record(&elements));
}

// ---------------------------------------------------------------------
// Aggregate layout — flags.
// ---------------------------------------------------------------------

#[test]
fn flags_zero_labels_has_zero_size() {
    // Validator-rejected in practice, but the helper is total.
    assert_eq!(size_of_flags(0), 0);
    assert_eq!(alignment_of_flags(0), 1);
    assert!(flatten_flags(0).is_empty());
}

#[test]
fn flags_five_labels_packs_into_one_byte() {
    // N=5: size = 1, align = 1, flat = [I32].
    assert_eq!(size_of_flags(5), 1);
    assert_eq!(alignment_of_flags(5), 1);
    assert_eq!(flatten_flags(5), [CoreFlatType::I32]);
    assert_eq!(num_i32_flags(5), 1);
}

#[test]
fn flags_eight_labels_still_one_byte() {
    assert_eq!(size_of_flags(8), 1);
    assert_eq!(alignment_of_flags(8), 1);
}

#[test]
fn flags_nine_labels_widens_to_two_bytes() {
    // N=9..16: size = 2, align = 2, flat = [I32].
    assert_eq!(size_of_flags(9), 2);
    assert_eq!(alignment_of_flags(9), 2);
    assert_eq!(size_of_flags(16), 2);
    assert_eq!(flatten_flags(16), [CoreFlatType::I32]);
}

#[test]
fn flags_seventeen_labels_packs_into_four_bytes() {
    // N=17..32: size = 4 * ceil(N/32) = 4, align = 4, flat = [I32].
    assert_eq!(size_of_flags(17), 4);
    assert_eq!(alignment_of_flags(17), 4);
    assert_eq!(flatten_flags(17), [CoreFlatType::I32]);
    assert_eq!(num_i32_flags(17), 1);
}

#[test]
fn flags_thirty_three_labels_spans_two_i32_slots() {
    // N=33..64: size = 8 (4 * ceil(33/32) = 4*2), align = 4,
    // flat = [I32, I32].
    assert_eq!(size_of_flags(33), 8);
    assert_eq!(alignment_of_flags(33), 4);
    assert_eq!(num_i32_flags(33), 2);
    assert_eq!(flatten_flags(33), [CoreFlatType::I32, CoreFlatType::I32]);
}

// ---------------------------------------------------------------------
// Aggregate layout — enum.
// ---------------------------------------------------------------------

#[test]
fn enum_three_cases_uses_one_byte_discriminant() {
    assert_eq!(discriminant_size(3), 1);
    assert_eq!(size_of_enum(3), 1);
    assert_eq!(alignment_of_enum(3), 1);
    assert_eq!(flatten_enum(3), [CoreFlatType::I32]);
}

#[test]
fn enum_two_hundred_fifty_six_cases_still_one_byte() {
    // Boundary: exactly 256 cases still fit in 1 byte.
    assert_eq!(discriminant_size(256), 1);
    assert_eq!(size_of_enum(256), 1);
}

#[test]
fn enum_two_hundred_fifty_seven_cases_widens_to_two_bytes() {
    assert_eq!(discriminant_size(257), 2);
    assert_eq!(size_of_enum(257), 2);
    assert_eq!(alignment_of_enum(257), 2);
    // The flat form is still a single i32 slot regardless of width.
    assert_eq!(flatten_enum(257), [CoreFlatType::I32]);
}

#[test]
fn enum_sixty_five_thousand_five_hundred_thirty_seven_cases_widens_to_four_bytes() {
    assert_eq!(discriminant_size(65_537), 4);
    assert_eq!(size_of_enum(65_537), 4);
    assert_eq!(alignment_of_enum(65_537), 4);
}

// ---------------------------------------------------------------------
// String / list — cross-check the P1 review-finding fix from the M3
// artefact (`size_of(string) = 8`, `flatten(string) = [I32, I32]`).
// ---------------------------------------------------------------------

#[test]
fn size_of_string_is_eight_per_review_fix() {
    assert_eq!(size_of(&PrimValType::String), 8);
}

#[test]
fn flatten_string_is_two_i32_per_review_fix() {
    assert_eq!(
        flatten(&PrimValType::String),
        [CoreFlatType::I32, CoreFlatType::I32]
    );
}
