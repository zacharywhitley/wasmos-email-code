//! `list<T>` load / store — round-trip and validation coverage.
//!
//! Exercises `wasmcm_canonical::mem::load_list` /
//! `wasmcm_canonical::mem::store_list` for u32 elements (a scalar leaf)
//! and char elements (which stress the surrogate / range validation
//! inside the per-element callback).

use std::cell::Cell;

use wasmcm_canonical::{
    alignment_list, flatten_list, load_list, load_scalar, size_of_list, store_list,
    store_scalar, CanonError, ComponentValue, CoreFlatType,
};
use wasmcm_ir::PrimValType;

fn make_realloc(next: &Cell<u32>) -> impl FnMut(u32, u32, u32, u32) -> Result<u32, CanonError> + '_ {
    move |_orig_ptr, _orig_size, align, new_size| {
        let base = next.get();
        let base = (base + align - 1) & !(align - 1);
        next.set(base + new_size);
        Ok(base)
    }
}

fn roundtrip_u32_list(items: &[u32]) {
    let cvs: Vec<ComponentValue> = items.iter().copied().map(ComponentValue::U32).collect();
    let mut mem = vec![0u8; 65_536];
    let next = Cell::new(64_u32);
    let mut realloc = make_realloc(&next);
    store_list(
        &mut mem,
        &mut realloc,
        0,
        4, // elem_size
        4, // elem_align
        &cvs,
        |m, off, v| store_scalar(v, m, off),
    )
    .expect("store_list");
    let loaded = load_list(&mem, 0, 4, |m, off| load_scalar(&PrimValType::U32, m, off))
        .expect("load_list");
    assert_eq!(loaded, cvs, "u32 list of {} elements", items.len());
}

// -- layout constants ----------------------------------------------

#[test]
fn size_of_list_is_eight() {
    assert_eq!(size_of_list(4, 4), 8);
    assert_eq!(size_of_list(0, 1), 8, "size is header-only");
    assert_eq!(size_of_list(1024, 8), 8, "elem size is out-of-line");
}

#[test]
fn alignment_list_is_four() {
    assert_eq!(alignment_list(), 4);
}

#[test]
fn flatten_list_is_two_i32() {
    assert_eq!(flatten_list(), [CoreFlatType::I32, CoreFlatType::I32]);
}

// -- u32 round-trips ------------------------------------------------

#[test]
fn roundtrip_empty_u32_list() {
    roundtrip_u32_list(&[]);
}

#[test]
fn roundtrip_single_element_u32_list() {
    roundtrip_u32_list(&[42]);
}

#[test]
fn roundtrip_ten_element_u32_list() {
    let v: Vec<u32> = (1..=10).collect();
    roundtrip_u32_list(&v);
}

#[test]
fn roundtrip_hundred_element_u32_list() {
    let v: Vec<u32> = (0..100).collect();
    roundtrip_u32_list(&v);
}

#[test]
fn empty_list_uses_null_ptr_header() {
    let mut mem = vec![0u8; 32];
    let next = Cell::new(16_u32);
    let mut realloc = make_realloc(&next);
    store_list(
        &mut mem,
        &mut realloc,
        0,
        4,
        4,
        &[],
        |m, off, v| store_scalar(v, m, off),
    )
    .unwrap();
    // Header: ptr = 0, count = 0.
    assert_eq!(&mem[..8], &[0u8; 8]);
    // Realloc was never called (bump pointer unchanged).
    assert_eq!(next.get(), 16);
}

// -- list<char> ----------------------------------------------------

#[test]
fn roundtrip_char_list_ascii() {
    let items = vec![
        ComponentValue::Char('a'),
        ComponentValue::Char('b'),
        ComponentValue::Char('c'),
    ];
    let mut mem = vec![0u8; 4096];
    let next = Cell::new(64_u32);
    let mut realloc = make_realloc(&next);
    store_list(
        &mut mem,
        &mut realloc,
        0,
        4,
        4,
        &items,
        |m, off, v| store_scalar(v, m, off),
    )
    .unwrap();
    let loaded = load_list(&mem, 0, 4, |m, off| load_scalar(&PrimValType::Char, m, off))
        .unwrap();
    assert_eq!(loaded, items);
}

#[test]
fn roundtrip_char_list_mixed_ascii_and_astral() {
    let items = vec![
        ComponentValue::Char('a'),
        ComponentValue::Char('é'),
        ComponentValue::Char('🦀'),
        ComponentValue::Char('\u{10FFFF}'),
    ];
    let mut mem = vec![0u8; 4096];
    let next = Cell::new(64_u32);
    let mut realloc = make_realloc(&next);
    store_list(
        &mut mem,
        &mut realloc,
        0,
        4,
        4,
        &items,
        |m, off, v| store_scalar(v, m, off),
    )
    .unwrap();
    let loaded = load_list(&mem, 0, 4, |m, off| load_scalar(&PrimValType::Char, m, off))
        .unwrap();
    assert_eq!(loaded, items);
}

#[test]
fn load_char_list_rejects_surrogate_element() {
    // Manually build a header + 1-element payload containing an invalid
    // codepoint. Header: ptr = 8, count = 1. Payload: 0xD800 (low
    // surrogate).
    let mut mem = vec![0u8; 16];
    mem[0..4].copy_from_slice(&8u32.to_le_bytes());
    mem[4..8].copy_from_slice(&1u32.to_le_bytes());
    mem[8..12].copy_from_slice(&0xD800u32.to_le_bytes());
    let err = load_list(&mem, 0, 4, |m, off| load_scalar(&PrimValType::Char, m, off))
        .unwrap_err();
    assert_eq!(err, CanonError::InvalidChar(0xD800));
}

// -- overflow / OOB -------------------------------------------------

#[test]
fn load_list_oob_short_header() {
    let mem = vec![0u8; 4];
    let err = load_list(&mem, 0, 4, |m, off| load_scalar(&PrimValType::U32, m, off))
        .unwrap_err();
    assert!(matches!(err, CanonError::OutOfBounds { .. }));
}

#[test]
fn load_list_oob_payload_past_end() {
    // Header: ptr = 100 (out of bounds), count = 1, elem_size = 4.
    let mut mem = vec![0u8; 16];
    mem[0..4].copy_from_slice(&100u32.to_le_bytes());
    mem[4..8].copy_from_slice(&1u32.to_le_bytes());
    let err = load_list(&mem, 0, 4, |m, off| load_scalar(&PrimValType::U32, m, off))
        .unwrap_err();
    assert!(matches!(err, CanonError::OutOfBounds { .. }));
}

#[test]
fn load_list_rejects_count_times_elem_size_overflow() {
    // count = u32::MAX, elem_size = 4 — total does not fit in u32.
    let mut mem = vec![0u8; 16];
    mem[0..4].copy_from_slice(&0u32.to_le_bytes());
    mem[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    let err = load_list(&mem, 0, 4, |_m, _off| unreachable!())
        .unwrap_err();
    assert!(matches!(err, CanonError::TypeMismatch { .. }));
}
