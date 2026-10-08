//! Canonical ABI value-preservation property tests.
//!
//! `Lift(Lower(v)) ≡ v` for the primitive-value axis of the
//! Canonical ABI contract (see `contracts/canonical-abi.md`).
//!
//! Not proptest-driven; representative values are enumerated. The
//! enumeration is close enough to exhaustive for 8/16/32-bit
//! primitives (every boundary value), and samples the extremes for
//! 64-bit + float. A future expansion will use `proptest` to shrink
//! counterexamples once an interesting one is discovered, but the
//! current enumeration is enough to catch sign-extension and
//! endianness regressions.
//!
//! This module exercises `wasmcm_canonical::flat::flat_lift` /
//! `flat_lower` directly — those are the production entry points.

use wasmcm_canonical::flat::{flat_lift, flat_lower};
use wasmcm_canonical::value::ComponentValue;
use wasmcm_canonical::StringEncoding;
use wasmcm_ir::PrimValType;

/// Round-trip one value through `flat_lower` → `flat_lift` and
/// return `true` iff the output equals the input under `PartialEq`.
///
/// # Errors
///
/// Returns `Err` with the ABI's own error on a lift/lower failure.
pub fn roundtrip_primitive(
    ty: PrimValType,
    v: &ComponentValue,
) -> Result<bool, wasmcm_canonical::CanonError> {
    let core_vals = flat_lower(v);
    let back = flat_lift(&ty, &core_vals)?;
    Ok(&back == v)
}

/// Canonical boundary-value corpus for a primitive type.
///
/// Returned values are intended to be passed to [`roundtrip_primitive`].
#[must_use]
pub fn boundary_values(ty: PrimValType) -> Vec<ComponentValue> {
    match ty {
        PrimValType::Bool => vec![ComponentValue::Bool(false), ComponentValue::Bool(true)],
        PrimValType::S8 => vec![
            ComponentValue::S8(i8::MIN),
            ComponentValue::S8(-1),
            ComponentValue::S8(0),
            ComponentValue::S8(1),
            ComponentValue::S8(i8::MAX),
        ],
        PrimValType::U8 => vec![
            ComponentValue::U8(0),
            ComponentValue::U8(1),
            ComponentValue::U8(u8::MAX / 2),
            ComponentValue::U8(u8::MAX),
        ],
        PrimValType::S16 => vec![
            ComponentValue::S16(i16::MIN),
            ComponentValue::S16(-1),
            ComponentValue::S16(0),
            ComponentValue::S16(1),
            ComponentValue::S16(i16::MAX),
        ],
        PrimValType::U16 => vec![
            ComponentValue::U16(0),
            ComponentValue::U16(1),
            ComponentValue::U16(u16::MAX / 2),
            ComponentValue::U16(u16::MAX),
        ],
        PrimValType::S32 => vec![
            ComponentValue::S32(i32::MIN),
            ComponentValue::S32(-1),
            ComponentValue::S32(0),
            ComponentValue::S32(1),
            ComponentValue::S32(i32::MAX),
        ],
        PrimValType::U32 => vec![
            ComponentValue::U32(0),
            ComponentValue::U32(1),
            ComponentValue::U32(u32::MAX / 2),
            ComponentValue::U32(u32::MAX),
        ],
        PrimValType::S64 => vec![
            ComponentValue::S64(i64::MIN),
            ComponentValue::S64(-1),
            ComponentValue::S64(0),
            ComponentValue::S64(1),
            ComponentValue::S64(i64::MAX),
        ],
        PrimValType::U64 => vec![
            ComponentValue::U64(0),
            ComponentValue::U64(1),
            ComponentValue::U64(u64::MAX / 2),
            ComponentValue::U64(u64::MAX),
        ],
        PrimValType::F32 => vec![
            ComponentValue::F32(0.0),
            ComponentValue::F32(-1.0),
            ComponentValue::F32(1.0),
            ComponentValue::F32(f32::MIN),
            ComponentValue::F32(f32::MAX),
            ComponentValue::F32(f32::EPSILON),
        ],
        PrimValType::F64 => vec![
            ComponentValue::F64(0.0),
            ComponentValue::F64(-1.0),
            ComponentValue::F64(1.0),
            ComponentValue::F64(f64::MIN),
            ComponentValue::F64(f64::MAX),
            ComponentValue::F64(f64::EPSILON),
        ],
        PrimValType::Char => vec![
            ComponentValue::Char('\u{0}'),
            ComponentValue::Char('a'),
            ComponentValue::Char('Z'),
            ComponentValue::Char('ß'),
            ComponentValue::Char('漢'),
            // Max valid Unicode scalar below the surrogate gap +
            // one above it. The ABI must preserve both.
            ComponentValue::Char('\u{D7FF}'),
            ComponentValue::Char('\u{E000}'),
            ComponentValue::Char('\u{10FFFF}'),
        ],
        // Strings and error-context are flattening-level primitives
        // in the ABI but their flat-ABI path goes through
        // pointer-ABI realloc (mem.rs); they're not single-value
        // round-trip candidates. The property-based coverage for
        // those lands with the pointer-ABI slice of Phase 3.
        PrimValType::String | PrimValType::ErrorContext => vec![],
    }
}

/// Every flat-ABI primitive type this module covers.
///
/// `PrimValType::String` and `PrimValType::ErrorContext` are not here
/// — they live in the pointer-ABI (mem.rs) layer and need separate
/// round-trip harnessing against a real linear memory. That slice
/// lands with Phase 3's pointer-ABI expansion.
#[must_use]
pub fn all_primitive_types() -> &'static [PrimValType] {
    &[
        PrimValType::Bool,
        PrimValType::S8,
        PrimValType::U8,
        PrimValType::S16,
        PrimValType::U16,
        PrimValType::S32,
        PrimValType::U32,
        PrimValType::S64,
        PrimValType::U64,
        PrimValType::F32,
        PrimValType::F64,
        PrimValType::Char,
    ]
}

// --- Pointer-ABI round-trips --------------------------------------------
//
// String + list values travel through linear memory via `store_*` /
// `load_*` in `wasmcm_canonical::mem`. The property we assert is:
// after a store into a scratch linear memory and a matching load, the
// decoded value equals the input.

/// Round-trip a string through `store_string` → `load_string` with a
/// scratch linear memory + a bump-allocator realloc.
///
/// # Errors
///
/// Propagates `CanonError` from the ABI layer.
pub fn roundtrip_string(
    s: &str,
    encoding: StringEncoding,
) -> Result<bool, wasmcm_canonical::CanonError> {
    use wasmcm_canonical::mem::{load_string, store_string};
    // 64 KiB scratch memory, bump-allocated. Header is placed at
    // offset 0 (8 bytes = ptr + tagged code units); payload lives at
    // whatever offset the realloc returns.
    const MEM_LEN: u32 = 65_536;
    let mut buf = vec![0u8; MEM_LEN as usize];
    let mut bump: u32 = 16;
    // Signature: realloc(old_ptr, old_size, align, new_size).
    // Captures `MEM_LEN` as a const so the closure does not borrow
    // `buf` immutably — that would conflict with `store_string`'s
    // outer &mut buf borrow.
    let mut realloc = |_old_ptr: u32, _old_size: u32, align: u32, new_size: u32| {
        let aligned = (bump + align - 1) & !(align - 1);
        let ptr = aligned;
        bump = aligned + new_size;
        if bump > MEM_LEN {
            Err(wasmcm_canonical::CanonError::OutOfBounds {
                offset: ptr,
                need: new_size,
                have: MEM_LEN,
            })
        } else {
            Ok(ptr)
        }
    };
    store_string(&mut buf, &mut realloc, encoding, 0, s)?;
    let back = load_string(&buf, 0, encoding)?;
    Ok(back == s)
}

/// String corpus — ASCII, empty, multi-byte UTF-8, 2-byte BMP, 4-byte
/// surrogate-pair in UTF-16, boundary around the surrogate gap.
#[must_use]
pub fn string_corpus() -> &'static [&'static str] {
    &[
        "",
        "a",
        "hello world",
        "日本語テスト",
        "surrogate boundary \u{D7FF}\u{E000}",
        "\u{10FFFF}",
    ]
}

/// Every string encoding the ABI supports.
#[must_use]
pub fn all_string_encodings() -> &'static [StringEncoding] {
    &[
        StringEncoding::Utf8,
        StringEncoding::Utf16,
        StringEncoding::Latin1Utf16,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitive_round_trips_every_boundary_value() {
        for ty in all_primitive_types() {
            for v in boundary_values(*ty) {
                match roundtrip_primitive(*ty, &v) {
                    Ok(true) => {}
                    Ok(false) => panic!("{ty:?}: round-trip changed value {v:?}"),
                    Err(e) => panic!("{ty:?}: round-trip failed on {v:?}: {e}"),
                }
            }
        }
    }

    #[test]
    fn string_round_trips_every_corpus_entry_in_utf8() {
        for s in string_corpus() {
            match roundtrip_string(s, StringEncoding::Utf8) {
                Ok(true) => {}
                Ok(false) => panic!("utf-8: string round-trip changed {s:?}"),
                Err(e) => panic!("utf-8: round-trip failed on {s:?}: {e}"),
            }
        }
    }

    #[test]
    fn string_round_trips_corpus_in_every_encoding() {
        // Each (string, encoding) pair must survive. The ABI's
        // encoding dispatch and tagged-code-unit layer are
        // encoding-sensitive; a bug in one encoding would not be
        // caught by UTF-8-only coverage.
        for s in string_corpus() {
            for enc in all_string_encodings() {
                match roundtrip_string(s, *enc) {
                    Ok(true) => {}
                    Ok(false) => panic!("{enc:?}: string round-trip changed {s:?}"),
                    Err(e) => panic!("{enc:?}: round-trip failed on {s:?}: {e}"),
                }
            }
        }
    }

    #[test]
    fn char_round_trips_boundary_of_surrogate_gap() {
        // Explicit single-case test so a regression that only
        // affects the surrogate boundary names the surrogate
        // boundary in the failure output.
        let v = ComponentValue::Char('\u{D7FF}');
        assert!(roundtrip_primitive(PrimValType::Char, &v).unwrap());
        let v = ComponentValue::Char('\u{E000}');
        assert!(roundtrip_primitive(PrimValType::Char, &v).unwrap());
    }
}
