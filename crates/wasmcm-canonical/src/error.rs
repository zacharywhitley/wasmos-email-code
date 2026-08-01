//! Error type surfaced by every Canonical ABI operation in this crate.
//!
//! The variant set is intentionally small — every failure mode in the
//! Canonical ABI (`CanonicalABI.md`) supported today maps onto one of
//! the arms below. New variants are added judiciously, since a
//! proliferating error enum makes the runtime error surface harder to
//! reason about.

extern crate alloc;

use alloc::string::String;

/// The error returned by canonical-ABI operations.
///
/// - [`Self::InvalidChar`] — the raw `u32` is either ≥ `0x0011_0000`
///   or falls inside the surrogate range `0xD800..=0xDFFF`, so it is
///   not a valid Unicode scalar value.
/// - [`Self::InvalidBool`] — the raw byte is not `0` or `1`. The
///   Canonical ABI historically accepted any non-zero as truthy; we
///   are stricter to catch bugs in guest lowering during M3–M5.
/// - [`Self::OutOfBounds`] — memory-mode load/store would read or
///   write past the end of the linear-memory slice presented to us.
/// - [`Self::TypeMismatch`] — the caller asked to lift/lower a type
///   that has no representation supported today, or a flat value whose
///   core kind does not match the expected scalar.
/// - [`Self::FlatArityMismatch`] — the caller passed the wrong number
///   of flat core values for a type.
/// - [`Self::EnumDiscriminantOutOfRange`] — a memory-mode or flat
///   load produced a discriminant value that does not name a valid
///   enum case.
/// - [`Self::UnknownEnumCase`] — the caller attempted to lower or
///   store an enum whose selected case label is not one of the enum
///   type's declared cases.
/// - [`Self::UnknownFlagLabel`] — the caller attempted to lower or
///   store a flags value that includes a label not declared by the
///   flags type.
/// - [`Self::InvalidVariantCase`] — a memory-mode or flat load produced
///   a variant discriminant value that does not name a valid case. Kept
///   distinct from [`Self::EnumDiscriminantOutOfRange`] so callers can
///   tell an enum discriminant from a variant discriminant in
///   diagnostics; the two carry the same numeric context but arise from
///   different type paths.
/// - [`Self::UnknownVariantCase`] — the caller attempted to lower or
///   store a variant whose selected case label is not one of the
///   variant type's declared cases. Symmetric to
///   [`Self::UnknownEnumCase`] for the same distinction reason.
/// - [`Self::MisalignedPointer`] — a memory-mode load or store was
///   handed a `ptr` that is not aligned to the natural alignment
///   required for the operand type. CanonicalABI.md §Loading /
///   §Storing mandate that these operations trap on misalignment; the
///   variant is kept distinct from [`Self::OutOfBounds`] so parity
///   with wasmtime's own alignment traps is preserved in diagnostics.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum CanonError {
    /// The raw `u32` is not a Unicode scalar value.
    #[error("invalid unicode scalar value 0x{0:x}")]
    InvalidChar(u32),

    /// The raw byte is not `0` or `1`.
    #[error("invalid bool byte {0}")]
    InvalidBool(u32),

    /// A load or store fell outside the linear-memory slice.
    #[error(
        "out of bounds memory access at offset {offset}, need {need} bytes, have {have}"
    )]
    OutOfBounds {
        /// Start offset of the access, in bytes.
        offset: u32,
        /// Number of bytes the access required.
        need: u32,
        /// Length of the memory slice, in bytes.
        have: u32,
    },

    /// The caller supplied a value / type combination that is not
    /// covered by any supported arm.
    #[error("type mismatch: expected {expected}, got {found}")]
    TypeMismatch {
        /// Human-readable name of the expected type or kind.
        expected: &'static str,
        /// Human-readable name of the offending type or kind.
        found: &'static str,
    },

    /// The flat-lift caller supplied the wrong number of core values.
    #[error("wrong number of flat values: expected {expected}, got {found}")]
    FlatArityMismatch {
        /// The number of flat values the type expected.
        expected: usize,
        /// The number of flat values the caller actually supplied.
        found: usize,
    },

    /// A raw discriminant does not name a valid enum case.
    #[error("enum discriminant {discriminant} out of range for {cases} cases")]
    EnumDiscriminantOutOfRange {
        /// The raw discriminant value that was decoded from memory
        /// or flat form.
        discriminant: u32,
        /// The number of cases the enum type declares.
        cases: u32,
    },

    /// The caller supplied an enum value whose selected case label
    /// does not appear in the enum type.
    #[error("unknown enum case {0:?}")]
    UnknownEnumCase(String),

    /// The caller supplied a flags value with a label not declared
    /// in the flags type.
    #[error("unknown flag label {0:?}")]
    UnknownFlagLabel(String),

    /// A raw discriminant does not name a valid variant case.
    #[error("variant discriminant {discriminant} out of range for {cases} cases")]
    InvalidVariantCase {
        /// The raw discriminant value that was decoded from memory
        /// or flat form.
        discriminant: u32,
        /// The number of cases the variant type declares.
        cases: u32,
    },

    /// The caller supplied a variant value whose selected case label
    /// does not appear in the variant type.
    #[error("unknown variant case {0:?}")]
    UnknownVariantCase(String),

    /// A memory-mode load or store was handed a `ptr` that violates
    /// the operand's natural alignment. CanonicalABI.md `§Loading`
    /// (`load_string_from_range`, `load_list_from_range`) and
    /// `§Storing` require these traps.
    #[error(
        "misaligned pointer {ptr:#x} for {operand}: expected {expected}-byte alignment"
    )]
    MisalignedPointer {
        /// The `ptr` value that was decoded from the operand header.
        ptr: u32,
        /// The alignment (bytes) the operation required.
        expected: u32,
        /// Human-readable name of the operand type (`"utf-16 string
        /// payload"`, `"list<u32> payload"`, …).
        operand: &'static str,
    },
}
