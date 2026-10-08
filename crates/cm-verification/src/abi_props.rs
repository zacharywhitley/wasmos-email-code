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
