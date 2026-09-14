//! The four flat core types that appear in the Canonical ABI.
//!
//! Per `CanonicalABI.md` §Flattening the flat representation of a
//! component value is a sequence drawn from exactly four core-Wasm
//! types: `i32`, `i64`, `f32`, `f64`. Vector, reference, and other
//! core-Wasm types never appear on the flat wire — they exist in the
//! host-facing value enum (`wasmcm-host-api::Value`) but are outside
//! the Canonical ABI's flat vocabulary.
//!
//! We keep this vocabulary local rather than reusing
//! `wasmcm_host_api::ValType`/`Value`:
//!   - the canonical layer is `no_std`-portable and must not depend
//!     on `wasmcm-host-api` (which lives one layer up in the
//!     dependency graph);
//!   - the four-arm form makes the flat-lift/lower match exhaustive
//!     without a `_ => unreachable!()` branch;
//!   - it lets us keep `ExternRef` / `V128` / `FuncRef` out of every
//!     canonical-ABI code path where they have no meaning.

/// A flat core type slot in a Canonical-ABI flat sequence.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum CoreFlatType {
    /// A `core:i32` slot.
    I32,
    /// A `core:i64` slot.
    I64,
    /// A `core:f32` slot.
    F32,
    /// A `core:f64` slot.
    F64,
}

impl CoreFlatType {
    /// A human-readable tag for the flat type, for
    /// [`crate::CanonError::TypeMismatch`] diagnostics. Returns the
    /// same strings as [`CoreValue::kind_str`] on a matching
    /// [`CoreValue`], so error messages line up between the "expected
    /// core kind" and "found core kind" fields.
    #[must_use]
    pub const fn kind_str_static(self) -> &'static str {
        match self {
            Self::I32 => "core:i32",
            Self::I64 => "core:i64",
            Self::F32 => "core:f32",
            Self::F64 => "core:f64",
        }
    }
}

/// A concrete flat core value, tagged by its core type.
///
/// `PartialEq` compares floats by bit pattern — a NaN with a specific
/// payload equals itself. Matches the transport policy in
/// `docs/dispatcher-frame.md` (NaN canonicalization is a canon-ABI
/// concern, not a wire concern; the flat representation preserves
/// bits verbatim).
#[derive(Copy, Clone, Debug)]
pub enum CoreValue {
    /// An `i32` bit pattern.
    I32(i32),
    /// An `i64` bit pattern.
    I64(i64),
    /// An `f32` value; NaN payload preserved.
    F32(f32),
    /// An `f64` value; NaN payload preserved.
    F64(f64),
}

impl CoreValue {
    /// The [`CoreFlatType`] discriminator of this value.
    #[must_use]
    pub const fn ty(self) -> CoreFlatType {
        match self {
            Self::I32(_) => CoreFlatType::I32,
            Self::I64(_) => CoreFlatType::I64,
            Self::F32(_) => CoreFlatType::F32,
            Self::F64(_) => CoreFlatType::F64,
        }
    }

    /// A human-readable tag for the value's kind, for
    /// [`crate::CanonError::TypeMismatch`] diagnostics.
    #[must_use]
    pub const fn kind_str(self) -> &'static str {
        match self {
            Self::I32(_) => "core:i32",
            Self::I64(_) => "core:i64",
            Self::F32(_) => "core:f32",
            Self::F64(_) => "core:f64",
        }
    }
}

impl PartialEq for CoreValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::I32(a), Self::I32(b)) => a == b,
            (Self::I64(a), Self::I64(b)) => a == b,
            (Self::F32(a), Self::F32(b)) => a.to_bits() == b.to_bits(),
            (Self::F64(a), Self::F64(b)) => a.to_bits() == b.to_bits(),
            _ => false,
        }
    }
}

impl Eq for CoreValue {}
