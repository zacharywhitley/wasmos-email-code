//! Dispatcher-frame v1 wire-format helpers.
//!
//! Freezes the byte-level layout described in
//! `docs/dispatcher-frame.md`. Both the host adapter and the guest CM
//! runtime implement the same reference algorithm — divergence is a
//! wire-format bug.
//!
//! This module is pure arithmetic. No allocations; no I/O; no unsafe.
//! Adapters that need to serialise a frame call [`frame_size`] and
//! [`offset_of`] to obtain byte positions, then write each value with
//! `HostEngine::memory_write_*` at the offset.

use crate::value::ValType;

/// Version of the dispatcher frame this module implements. See
/// `docs/dispatcher-frame.md`. Any change is a breaking change.
pub const DISPATCHER_FRAME_VERSION: u32 = 1;

/// Size in bytes of an `i32` in a dispatcher frame.
pub const SIZE_I32: u32 = 4;
/// Size in bytes of an `i64` in a dispatcher frame.
pub const SIZE_I64: u32 = 8;
/// Size in bytes of an `f32` in a dispatcher frame.
pub const SIZE_F32: u32 = 4;
/// Size in bytes of an `f64` in a dispatcher frame.
pub const SIZE_F64: u32 = 8;
/// Size in bytes of a `v128` in a dispatcher frame.
pub const SIZE_V128: u32 = 16;
/// Size in bytes of a `funcref` slot id in a dispatcher frame.
pub const SIZE_FUNCREF: u32 = 8;
/// Size in bytes of an `externref` slot id in a dispatcher frame.
pub const SIZE_EXTERNREF: u32 = 8;

/// Natural alignment of an `i32`.
pub const ALIGN_I32: u32 = 4;
/// Natural alignment of an `i64`.
pub const ALIGN_I64: u32 = 8;
/// Natural alignment of an `f32`.
pub const ALIGN_F32: u32 = 4;
/// Natural alignment of an `f64`.
pub const ALIGN_F64: u32 = 8;
/// Natural alignment of a `v128`.
pub const ALIGN_V128: u32 = 16;
/// Natural alignment of a `funcref` slot id.
pub const ALIGN_FUNCREF: u32 = 8;
/// Natural alignment of an `externref` slot id.
pub const ALIGN_EXTERNREF: u32 = 8;

/// Round `x` up to the next multiple of `align` (`align` must be a
/// non-zero power of two).
#[must_use]
#[inline]
pub const fn align_up(x: u32, align: u32) -> u32 {
    debug_assert!(align.is_power_of_two());
    (x + align - 1) & !(align - 1)
}

/// Size in bytes of a single value of the given type on the wire.
#[must_use]
#[inline]
pub const fn size_of(t: ValType) -> u32 {
    t.wire_size()
}

/// Natural alignment in bytes of a single value of the given type.
#[must_use]
#[inline]
pub const fn align_of(t: ValType) -> u32 {
    t.wire_align()
}

/// Alignment in bytes of a full frame consisting of `types`.
///
/// Empty frames have alignment `1`, matching the reference algorithm.
#[must_use]
pub fn frame_align(types: &[ValType]) -> u32 {
    let mut a = 1;
    for &t in types {
        let ta = align_of(t);
        if ta > a {
            a = ta;
        }
    }
    a
}

/// Total size in bytes of a frame consisting of `types`, laid out
/// per the reference algorithm.
///
/// The returned size includes trailing padding needed to bring the
/// frame's end to a multiple of [`frame_align`], so that consecutive
/// frames placed back-to-back stay naturally aligned.
#[must_use]
pub fn frame_size(types: &[ValType]) -> u32 {
    let mut off: u32 = 0;
    for &t in types {
        off = align_up(off, align_of(t));
        off += size_of(t);
    }
    align_up(off, frame_align(types))
}

/// Offset of the `index`-th value inside a frame consisting of `types`.
///
/// # Panics
///
/// Panics if `index >= types.len()`.
#[must_use]
pub fn offset_of(types: &[ValType], index: usize) -> u32 {
    assert!(
        index < types.len(),
        "offset_of index {} out of range for {} params",
        index,
        types.len(),
    );
    let mut off: u32 = 0;
    for (i, &t) in types.iter().enumerate() {
        off = align_up(off, align_of(t));
        if i == index {
            return off;
        }
        off += size_of(t);
    }
    unreachable!("index bounds-checked above")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Round-trip against the reference examples from
    /// `docs/dispatcher-frame.md` §Layout §Examples.
    #[test]
    fn frame_size_examples() {
        use ValType::{ExternRef, F64, I32, I64, V128};

        assert_eq!(frame_size(&[]), 0, "empty frame");
        assert_eq!(frame_size(&[I32]), 4);
        assert_eq!(frame_size(&[I32, I32]), 8);
        assert_eq!(frame_size(&[I32, I64]), 16, "i32 then i64 pads to 8");
        assert_eq!(frame_size(&[I32, V128]), 32, "i32 then v128 pads to 16");
        assert_eq!(
            frame_size(&[I32, F64, I32]),
            24,
            "i32 f64 i32 with trailing pad to 8"
        );
        assert_eq!(frame_size(&[ExternRef]), 8);
    }

    #[test]
    fn frame_align_examples() {
        use ValType::{ExternRef, F64, I32, I64, V128};

        assert_eq!(frame_align(&[]), 1, "empty frame align is 1");
        assert_eq!(frame_align(&[I32]), 4);
        assert_eq!(frame_align(&[I32, I32]), 4);
        assert_eq!(frame_align(&[I32, I64]), 8);
        assert_eq!(frame_align(&[I32, V128]), 16);
        assert_eq!(frame_align(&[I32, F64, I32]), 8);
        assert_eq!(frame_align(&[ExternRef]), 8);
    }

    #[test]
    fn offset_of_i32_f64_i32() {
        use ValType::{F64, I32};
        // Per docs: [0..4) i32, [8..16) f64, [16..20) i32.
        assert_eq!(offset_of(&[I32, F64, I32], 0), 0);
        assert_eq!(offset_of(&[I32, F64, I32], 1), 8);
        assert_eq!(offset_of(&[I32, F64, I32], 2), 16);
    }

    #[test]
    fn align_up_powers_of_two() {
        assert_eq!(align_up(0, 4), 0);
        assert_eq!(align_up(1, 4), 4);
        assert_eq!(align_up(4, 4), 4);
        assert_eq!(align_up(5, 4), 8);
        assert_eq!(align_up(9, 16), 16);
        assert_eq!(align_up(17, 16), 32);
    }
}
