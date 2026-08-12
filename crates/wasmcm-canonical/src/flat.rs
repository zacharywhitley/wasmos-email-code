//! Flat-mode lifting and lowering for Component-Model values.
//!
//! Implements `CanonicalABI.md` §Flat Lifting and §Flat Lowering for
//! the twelve scalar arms. Aggregate values (strings, lists, records,
//! tuples, flags, enums) are marshalled via memory-mode helpers in
//! [`crate::mem`] — the flat path in this module only handles values
//! whose canonical flat representation is a single [`CoreValue`].
//!
//! # Spill detection
//!
//! `CanonicalABI.md` caps the flat-parameter and flat-result counts at
//! [`crate::MAX_FLAT_PARAMS`] and [`crate::MAX_FLAT_RESULTS`]. When a
//! function's flat vocabulary exceeds either cap, the ABI spills the
//! argument or result tuple into linear memory and passes only a
//! pointer through the flat wire. [`flat_or_memory_params`] and
//! [`flat_or_memory_results`] compute which convention applies.
//!
//! # Validation
//!
//! - `bool` — reject flat values other than `0` or `1`. The Canonical
//!   ABI historically accepted "any non-zero as truthy"; we are
//!   stricter to catch guest lowering bugs early. See
//!   [`CanonError::InvalidBool`].
//! - `char` — reject values ≥ `0x0011_0000` and the surrogate range
//!   `0xD800..=0xDFFF`. See [`CanonError::InvalidChar`].
//! - Every other scalar type has no runtime-invalid bit pattern; the
//!   core flat value is reinterpreted with `as` casts (`i32 as u32`,
//!   `i32 as i16`, etc.), which is the exact reinterpretation the
//!   spec's §Flat Lifting pseudo-code performs.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use wasmcm_ir::PrimValType;

use crate::core_ty::{CoreFlatType, CoreValue};
use crate::error::CanonError;
use crate::layout::{
    flatten_variant, num_i32_flags, MAX_FLAT_PARAMS, MAX_FLAT_RESULTS,
};
use crate::value::ComponentValue;

/// Whether a function's params / results ride flat on the core wire or
/// spill into linear memory.
///
/// SPEC NOTE: matches the "direct / indirect" split in
/// `CanonicalABI.md` §Flattening — when the flat-type sequence exceeds
/// [`MAX_FLAT_PARAMS`] (resp. [`MAX_FLAT_RESULTS`]) the tuple is stored
/// out-of-line and a single `i32` pointer travels through the flat
/// wire.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ParamMode {
    /// The parameters ride flat — each flat slot is passed as a core
    /// arg.
    Flat,
    /// The parameters spill into linear memory as a single tuple whose
    /// size and alignment are carried here so the caller can `realloc`
    /// an appropriately-shaped region.
    Memory {
        /// Total size in bytes of the params / results tuple.
        size: u32,
        /// Alignment in bytes of the params / results tuple.
        align: u32,
    },
}

/// Decide whether a function's *parameter* list rides flat or spills
/// into linear memory.
///
/// Callers compute `func_flat_types` (the concatenation of each
/// param's flat-type sequence) and separately the tuple's
/// `params_size` / `params_align` (which the M4 layout helpers give
/// for primitives; aggregate layouts are computed one level up in
/// `wasmcm-runtime`).
#[must_use]
pub fn flat_or_memory_params(
    func_flat_types: &[CoreFlatType],
    params_size: u32,
    params_align: u32,
) -> ParamMode {
    if func_flat_types.len() <= MAX_FLAT_PARAMS {
        ParamMode::Flat
    } else {
        ParamMode::Memory {
            size: params_size,
            align: params_align,
        }
    }
}

/// Decide whether a function's *result* list rides flat or spills into
/// linear memory. See [`flat_or_memory_params`] — the only difference
/// is the flat cap ([`MAX_FLAT_RESULTS`] vs [`MAX_FLAT_PARAMS`]).
#[must_use]
pub fn flat_or_memory_results(
    func_flat_types: &[CoreFlatType],
    results_size: u32,
    results_align: u32,
) -> ParamMode {
    if func_flat_types.len() <= MAX_FLAT_RESULTS {
        ParamMode::Flat
    } else {
        ParamMode::Memory {
            size: results_size,
            align: results_align,
        }
    }
}

/// Lift a single scalar Component-Model value out of a flat
/// core-value slice.
///
/// Requires exactly one core value, whose kind matches the expected
/// scalar's [`CoreFlatType`] (see [`crate::flatten`]).
///
/// # Errors
///
/// - [`CanonError::FlatArityMismatch`] if `core_vals.len() != 1`.
/// - [`CanonError::TypeMismatch`] if the sole core value's kind does
///   not match the expected scalar's flat kind, or if `t` is
///   [`PrimValType::String`] / [`PrimValType::ErrorContext`] (which
///   require the memory / handle-table context in
///   [`crate::mem::load_string`] and are not lift-able from a raw
///   flat slice alone).
/// - [`CanonError::InvalidBool`] / [`CanonError::InvalidChar`] on
///   invalid raw byte / codepoint patterns.
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
pub fn flat_lift(
    t: &PrimValType,
    core_vals: &[CoreValue],
) -> Result<ComponentValue, CanonError> {
    // Every scalar consumes exactly one flat slot in M3.
    if core_vals.len() != 1 {
        return Err(CanonError::FlatArityMismatch {
            expected: 1,
            found: core_vals.len(),
        });
    }
    let v = core_vals[0];

    match t {
        PrimValType::Bool => {
            let raw = expect_i32(v, "bool")?;
            // SPEC NOTE: stricter than the historical spec — we
            // validate the bit pattern is 0 or 1 instead of treating
            // any non-zero as truthy. Guarded rationale documented in
            // `error.rs`.
            match raw {
                0 => Ok(ComponentValue::Bool(false)),
                1 => Ok(ComponentValue::Bool(true)),
                other => Err(CanonError::InvalidBool(other as u32)),
            }
        }
        PrimValType::S8 => {
            let raw = expect_i32(v, "s8")?;
            // §Flat Lifting: `int(vi.next('i32'), 8, signed=True)`.
            Ok(ComponentValue::S8(raw as i8))
        }
        PrimValType::U8 => {
            let raw = expect_i32(v, "u8")?;
            Ok(ComponentValue::U8(raw as u8))
        }
        PrimValType::S16 => {
            let raw = expect_i32(v, "s16")?;
            Ok(ComponentValue::S16(raw as i16))
        }
        PrimValType::U16 => {
            let raw = expect_i32(v, "u16")?;
            Ok(ComponentValue::U16(raw as u16))
        }
        PrimValType::S32 => {
            let raw = expect_i32(v, "s32")?;
            Ok(ComponentValue::S32(raw))
        }
        PrimValType::U32 => {
            let raw = expect_i32(v, "u32")?;
            Ok(ComponentValue::U32(raw as u32))
        }
        PrimValType::S64 => {
            let raw = expect_i64(v, "s64")?;
            Ok(ComponentValue::S64(raw))
        }
        PrimValType::U64 => {
            let raw = expect_i64(v, "u64")?;
            Ok(ComponentValue::U64(raw as u64))
        }
        PrimValType::F32 => {
            let raw = expect_f32(v, "f32")?;
            // SPEC NOTE: NaN bits are preserved verbatim; canonical
            // NaN forcing is a canon-opt deferred to M6+.
            Ok(ComponentValue::F32(raw))
        }
        PrimValType::F64 => {
            let raw = expect_f64(v, "f64")?;
            Ok(ComponentValue::F64(raw))
        }
        PrimValType::Char => {
            let raw = expect_i32(v, "char")?;
            let codepoint = raw as u32;
            let c = validate_char(codepoint)?;
            Ok(ComponentValue::Char(c))
        }
        // `string` and `error-context` cannot be lifted from a raw
        // flat slice — `string` requires the (memory + encoding)
        // context to decode the payload; `error-context` requires a
        // resolved handle table. Use [`crate::mem::load_string`] or
        // the resource-crate helpers instead.
        PrimValType::String => Err(CanonError::TypeMismatch {
            expected: "scalar prim (use load_string for string)",
            found: "string",
        }),
        PrimValType::ErrorContext => Err(CanonError::TypeMismatch {
            expected: "scalar prim (error-context is deferred)",
            found: "error-context",
        }),
    }
}

/// Lower a Component-Model value into its flat core-value sequence.
///
/// For scalar arms this always returns a single-element `Vec`
/// (per §Flat Lowering's `pack_flat_int` — signed values are
/// sign-extended to i32, unsigned values are zero-extended).
///
/// For aggregate arms (`Str`, `List`, `Record`, `Tuple`, `Flags`,
/// `Enum`) the flat-only path cannot produce a payload without the
/// canon-opt context (memory + realloc + encoding + element type),
/// so this function returns an empty `Vec`. Callers holding an
/// aggregate MUST route through the memory-mode helpers in
/// [`crate::mem`]; the returned empty vector is a "wrong function"
/// signal, not a valid marshalling. The current runtime pre-filters
/// non-scalar signatures at bind time (see `SignatureCache` in
/// `wasmcm-runtime`), so this branch is unreachable in the M3
/// scalar-only call path — the empty return exists only to keep this
/// match exhaustive over `ComponentValue`'s growing arm set without
/// widening the return type.
#[must_use]
#[allow(clippy::cast_lossless)]
pub fn flat_lower(v: &ComponentValue) -> Vec<CoreValue> {
    match *v {
        ComponentValue::Bool(b) => vec![CoreValue::I32(i32::from(b))],
        // Signed extend: cast to i32 through the narrower signed type.
        ComponentValue::S8(x) => vec![CoreValue::I32(i32::from(x))],
        // Zero extend: cast through the unsigned type first.
        ComponentValue::U8(x) => vec![CoreValue::I32(i32::from(x))],
        ComponentValue::S16(x) => vec![CoreValue::I32(i32::from(x))],
        ComponentValue::U16(x) => vec![CoreValue::I32(i32::from(x))],
        ComponentValue::S32(x) => vec![CoreValue::I32(x)],
        // `u32 as i32` reinterprets the bit pattern — the spec sends
        // an i32 bit-pattern down the flat wire.
        #[allow(clippy::cast_possible_wrap)]
        ComponentValue::U32(x) => vec![CoreValue::I32(x as i32)],
        ComponentValue::S64(x) => vec![CoreValue::I64(x)],
        #[allow(clippy::cast_possible_wrap)]
        ComponentValue::U64(x) => vec![CoreValue::I64(x as i64)],
        ComponentValue::F32(x) => vec![CoreValue::F32(x)],
        ComponentValue::F64(x) => vec![CoreValue::F64(x)],
        // `char as u32` is guaranteed to be a valid Unicode scalar
        // value; reinterpret to i32 bits.
        #[allow(clippy::cast_possible_wrap)]
        ComponentValue::Char(c) => vec![CoreValue::I32(c as u32 as i32)],
        // SPEC NOTE: §Flat Lowering — `own` / `borrow` lower as a
        // single i32 slot carrying the resource-table index. The
        // `own` / `borrow` distinction is a runtime concern (ownership
        // transfer vs borrow-scope tracking); the flat wire cares only
        // about the u32 handle bits, so the two arms share a body.
        #[allow(clippy::cast_possible_wrap)]
        ComponentValue::Own(h) | ComponentValue::Borrow(h) => {
            vec![CoreValue::I32(h.as_u32() as i32)]
        }
        // Path B (M12d): `stream<T?>` / `future<T?>` flat-lower the
        // same way — one i32 slot carrying the runtime-table handle.
        #[allow(clippy::cast_possible_wrap)]
        ComponentValue::Stream(h) | ComponentValue::Future(h) => {
            vec![CoreValue::I32(h as i32)]
        }
        // Aggregates require memory-mode marshalling — see doc above.
        ComponentValue::Str(_)
        | ComponentValue::List(_)
        | ComponentValue::Bytes(_)
        | ComponentValue::Record(_)
        | ComponentValue::Tuple(_)
        | ComponentValue::Flags(_)
        | ComponentValue::Enum { .. }
        | ComponentValue::Variant { .. }
        | ComponentValue::Option(_)
        | ComponentValue::Result(_) => Vec::new(),
    }
}

// ---------------------------------------------------------------------
// Resource handles — flat lift / lower.
//
// `own<T>` and `borrow<T>` are indistinguishable on the flat wire — both
// occupy exactly one i32 slot carrying the resource-table index. The
// separate helpers below exist so callers naming an `own` vs a `borrow`
// on the runtime side surface the correct [`ComponentValue`] arm; the
// wire bytes are identical.
// ---------------------------------------------------------------------

/// Lift an `own<T>` value out of a single-slot flat sequence.
///
/// SPEC NOTE: §Flat Lifting — `own` occupies exactly one `i32` slot;
/// the raw bits are the resource-table index, reinterpreted as `u32`.
///
/// # Errors
///
/// - [`CanonError::FlatArityMismatch`] if `core_vals.len() != 1`.
/// - [`CanonError::TypeMismatch`] if the sole core value is not `I32`.
pub fn flat_lift_own(core_vals: &[CoreValue]) -> Result<ComponentValue, CanonError> {
    let handle = lift_handle(core_vals)?;
    Ok(ComponentValue::Own(crate::resource::ResourceHandle::new(
        handle,
    )))
}

/// Lower an `own<T>` value into its single-slot flat sequence.
///
/// # Errors
///
/// [`CanonError::TypeMismatch`] if `value` is not a
/// [`ComponentValue::Own`].
#[allow(clippy::cast_possible_wrap)]
pub fn flat_lower_own(value: &ComponentValue) -> Result<Vec<CoreValue>, CanonError> {
    match value {
        ComponentValue::Own(h) => Ok(vec![CoreValue::I32(h.as_u32() as i32)]),
        other => Err(CanonError::TypeMismatch {
            expected: "own",
            found: other.kind_str(),
        }),
    }
}

/// Lift a `borrow<T>` value out of a single-slot flat sequence.
///
/// Same wire shape as [`flat_lift_own`]; the returned value is wrapped
/// in [`ComponentValue::Borrow`] rather than [`ComponentValue::Own`] so
/// downstream code can enforce the borrow-scope discipline.
///
/// # Errors
///
/// Same as [`flat_lift_own`].
pub fn flat_lift_borrow(core_vals: &[CoreValue]) -> Result<ComponentValue, CanonError> {
    let handle = lift_handle(core_vals)?;
    Ok(ComponentValue::Borrow(
        crate::resource::ResourceHandle::new(handle),
    ))
}

/// Lower a `borrow<T>` value into its single-slot flat sequence.
///
/// # Errors
///
/// [`CanonError::TypeMismatch`] if `value` is not a
/// [`ComponentValue::Borrow`].
#[allow(clippy::cast_possible_wrap)]
pub fn flat_lower_borrow(value: &ComponentValue) -> Result<Vec<CoreValue>, CanonError> {
    match value {
        ComponentValue::Borrow(h) => Ok(vec![CoreValue::I32(h.as_u32() as i32)]),
        other => Err(CanonError::TypeMismatch {
            expected: "borrow",
            found: other.kind_str(),
        }),
    }
}

/// Shared decoder for `own` / `borrow` — reads a single `i32` slot and
/// reinterprets its bit pattern as a `u32` resource-table index.
#[allow(clippy::cast_sign_loss)]
fn lift_handle(core_vals: &[CoreValue]) -> Result<u32, CanonError> {
    if core_vals.len() != 1 {
        return Err(CanonError::FlatArityMismatch {
            expected: 1,
            found: core_vals.len(),
        });
    }
    // The flat wire carries a u32 bit-pattern; sign-loss on the
    // reinterpret is required.
    Ok(expect_i32(core_vals[0], "resource-handle")? as u32)
}

/// Validate a raw `u32` as a Unicode scalar value and return the
/// corresponding `char`.
///
/// Rejects codepoints ≥ `0x0011_0000` and the surrogate range
/// `0xD800..=0xDFFF`, matching `CanonicalABI.md` §Loading.
///
/// # Errors
///
/// Returns [`CanonError::InvalidChar`] for out-of-range or surrogate
/// codepoints.
pub fn validate_char(codepoint: u32) -> Result<char, CanonError> {
    // `char::from_u32` already enforces both the maximum-scalar-value
    // and the surrogate exclusion; if it succeeds the codepoint is
    // a Unicode scalar value.
    char::from_u32(codepoint).ok_or(CanonError::InvalidChar(codepoint))
}

fn expect_i32(v: CoreValue, expected: &'static str) -> Result<i32, CanonError> {
    match v {
        CoreValue::I32(x) => Ok(x),
        other => Err(CanonError::TypeMismatch {
            expected,
            found: other.kind_str(),
        }),
    }
}

fn expect_i64(v: CoreValue, expected: &'static str) -> Result<i64, CanonError> {
    match v {
        CoreValue::I64(x) => Ok(x),
        other => Err(CanonError::TypeMismatch {
            expected,
            found: other.kind_str(),
        }),
    }
}

fn expect_f32(v: CoreValue, expected: &'static str) -> Result<f32, CanonError> {
    match v {
        CoreValue::F32(x) => Ok(x),
        other => Err(CanonError::TypeMismatch {
            expected,
            found: other.kind_str(),
        }),
    }
}

fn expect_f64(v: CoreValue, expected: &'static str) -> Result<f64, CanonError> {
    match v {
        CoreValue::F64(x) => Ok(x),
        other => Err(CanonError::TypeMismatch {
            expected,
            found: other.kind_str(),
        }),
    }
}

// ---------------------------------------------------------------------
// Aggregate flat lift / lower.
//
// Aggregate values whose flat sequence stays within `MAX_FLAT_PARAMS` /
// `MAX_FLAT_RESULTS` ride the flat wire; otherwise the runtime spills
// them to memory. The helpers below cover the flat-mode path for
// records / tuples / flags / enums; recursion is expressed with a
// callback so the canonical crate does not need to know the caller's
// specific type representation.
// ---------------------------------------------------------------------

/// Lift a `record` value out of a flat core-value slice.
///
/// `field_names` supplies each field's declared name in declaration
/// order. `cursor` is advanced by exactly the number of flat slots the
/// lifted record consumed (the callback is expected to advance it for
/// each field).
///
/// # Errors
///
/// Propagates whatever the callback returns.
pub fn flat_lift_record<F>(
    field_names: &[&str],
    core_vals: &[CoreValue],
    cursor: &mut usize,
    mut lift_field: F,
) -> Result<ComponentValue, CanonError>
where
    F: FnMut(usize, &[CoreValue], &mut usize) -> Result<ComponentValue, CanonError>,
{
    let mut out: Vec<(String, ComponentValue)> = Vec::with_capacity(field_names.len());
    for (idx, name) in field_names.iter().enumerate() {
        let value = lift_field(idx, core_vals, cursor)?;
        out.push(((*name).into(), value));
    }
    Ok(ComponentValue::Record(out))
}

/// Lower a `record` value into its flat core-value sequence.
///
/// # Errors
///
/// - [`CanonError::TypeMismatch`] if `value` is not a
///   [`ComponentValue::Record`].
/// - Propagates whatever the callback returns.
pub fn flat_lower_record<F>(
    value: &ComponentValue,
    mut lower_field: F,
) -> Result<Vec<CoreValue>, CanonError>
where
    F: FnMut(usize, &ComponentValue) -> Result<Vec<CoreValue>, CanonError>,
{
    let ComponentValue::Record(fields) = value else {
        return Err(CanonError::TypeMismatch {
            expected: "record",
            found: value.kind_str(),
        });
    };
    let mut out: Vec<CoreValue> = Vec::new();
    for (idx, (_name, val)) in fields.iter().enumerate() {
        let mut slots = lower_field(idx, val)?;
        out.append(&mut slots);
    }
    Ok(out)
}

/// Lift a `tuple` value out of a flat core-value slice.
///
/// `n_elements` is the declared element count. Otherwise identical to
/// [`flat_lift_record`].
///
/// # Errors
///
/// Propagates whatever the callback returns.
pub fn flat_lift_tuple<F>(
    n_elements: usize,
    core_vals: &[CoreValue],
    cursor: &mut usize,
    mut lift_element: F,
) -> Result<ComponentValue, CanonError>
where
    F: FnMut(usize, &[CoreValue], &mut usize) -> Result<ComponentValue, CanonError>,
{
    let mut out: Vec<ComponentValue> = Vec::with_capacity(n_elements);
    for idx in 0..n_elements {
        let value = lift_element(idx, core_vals, cursor)?;
        out.push(value);
    }
    Ok(ComponentValue::Tuple(out))
}

/// Lower a `tuple` value into its flat core-value sequence.
///
/// # Errors
///
/// - [`CanonError::TypeMismatch`] if `value` is not a
///   [`ComponentValue::Tuple`].
/// - Propagates whatever the callback returns.
pub fn flat_lower_tuple<F>(
    value: &ComponentValue,
    mut lower_element: F,
) -> Result<Vec<CoreValue>, CanonError>
where
    F: FnMut(usize, &ComponentValue) -> Result<Vec<CoreValue>, CanonError>,
{
    let ComponentValue::Tuple(elements) = value else {
        return Err(CanonError::TypeMismatch {
            expected: "tuple",
            found: value.kind_str(),
        });
    };
    let mut out: Vec<CoreValue> = Vec::new();
    for (idx, val) in elements.iter().enumerate() {
        let mut slots = lower_element(idx, val)?;
        out.append(&mut slots);
    }
    Ok(out)
}

/// Lift a `flags` value out of a flat core-value slice.
///
/// SPEC NOTE: §Flat Lifting — the flat form is a sequence of
/// `ceil(N / 32)` `i32` slots. Bit `i` of the concatenated stream
/// corresponds to `labels[i]`. `cursor` is advanced by the number of
/// slots consumed.
///
/// # Errors
///
/// - [`CanonError::FlatArityMismatch`] if `core_vals` does not carry
///   enough slots from `cursor` onwards.
/// - [`CanonError::TypeMismatch`] if any consumed slot is not `I32`.
pub fn flat_lift_flags(
    labels: &[&str],
    core_vals: &[CoreValue],
    cursor: &mut usize,
) -> Result<ComponentValue, CanonError> {
    #[allow(clippy::cast_possible_truncation)]
    let n = labels.len() as u32;
    let slots_needed = num_i32_flags(n) as usize;
    let start = *cursor;
    let end = start
        .checked_add(slots_needed)
        .ok_or(CanonError::FlatArityMismatch {
            expected: slots_needed,
            found: 0,
        })?;
    if end > core_vals.len() {
        return Err(CanonError::FlatArityMismatch {
            expected: slots_needed,
            found: core_vals.len().saturating_sub(start),
        });
    }
    let mut bits: u128 = 0;
    for (i, slot) in core_vals[start..end].iter().enumerate() {
        // Reinterpret the i32 bit-pattern as u32; the spec sends
        // flags on the flat wire as raw bit-patterns so sign-loss
        // here is not just OK, it is required.
        #[allow(clippy::cast_sign_loss)]
        let raw = expect_i32(*slot, "flags-slot")? as u32;
        bits |= u128::from(raw) << (32 * i);
    }
    *cursor = end;
    let mut out: Vec<String> = Vec::new();
    for (i, label) in labels.iter().enumerate() {
        if (bits >> i) & 1 == 1 {
            out.push((*label).into());
        }
    }
    Ok(ComponentValue::Flags(out))
}

/// Lower a `flags` value into its flat core-value sequence.
///
/// # Errors
///
/// - [`CanonError::TypeMismatch`] if `value` is not a
///   [`ComponentValue::Flags`].
/// - [`CanonError::UnknownFlagLabel`] if `value` names a label not in
///   `labels`.
pub fn flat_lower_flags(
    labels: &[&str],
    value: &ComponentValue,
) -> Result<Vec<CoreValue>, CanonError> {
    let ComponentValue::Flags(set) = value else {
        return Err(CanonError::TypeMismatch {
            expected: "flags",
            found: value.kind_str(),
        });
    };
    #[allow(clippy::cast_possible_truncation)]
    let n = labels.len() as u32;
    let slots = num_i32_flags(n) as usize;
    let mut bits: u128 = 0;
    for name in set {
        let Some(idx) = labels.iter().position(|l| *l == name.as_str()) else {
            return Err(CanonError::UnknownFlagLabel(name.clone()));
        };
        bits |= 1u128 << idx;
    }
    let mut out: Vec<CoreValue> = Vec::with_capacity(slots);
    for i in 0..slots {
        #[allow(clippy::cast_possible_truncation)]
        let word = (bits >> (32 * i)) as u32;
        #[allow(clippy::cast_possible_wrap)]
        out.push(CoreValue::I32(word as i32));
    }
    Ok(out)
}

/// Lift an `enum` value out of a flat core-value slice.
///
/// SPEC NOTE: §Flat Lifting — the discriminant is a single `i32` slot
/// regardless of the in-memory discriminant width. `cursor` advances
/// by exactly one.
///
/// # Errors
///
/// - [`CanonError::FlatArityMismatch`] if `core_vals[*cursor..]` is
///   empty.
/// - [`CanonError::TypeMismatch`] if the consumed slot is not `I32`.
/// - [`CanonError::EnumDiscriminantOutOfRange`] if the raw
///   discriminant is ≥ `cases.len()`.
#[allow(clippy::cast_sign_loss)]
pub fn flat_lift_enum(
    cases: &[&str],
    core_vals: &[CoreValue],
    cursor: &mut usize,
) -> Result<ComponentValue, CanonError> {
    if *cursor >= core_vals.len() {
        return Err(CanonError::FlatArityMismatch {
            expected: 1,
            found: 0,
        });
    }
    // The wire discriminant is a u32 bit-pattern; sign-loss on the
    // reinterpret is required by the spec.
    #[allow(clippy::cast_sign_loss)]
    let raw = expect_i32(core_vals[*cursor], "enum-discriminant")? as u32;
    *cursor += 1;
    #[allow(clippy::cast_possible_truncation)]
    let n_cases = cases.len() as u32;
    if raw >= n_cases {
        return Err(CanonError::EnumDiscriminantOutOfRange {
            discriminant: raw,
            cases: n_cases,
        });
    }
    let case_label = cases[raw as usize];
    Ok(ComponentValue::Enum {
        case: case_label.into(),
        case_index: raw,
    })
}

/// Lower an `enum` value into its single-slot flat sequence.
///
/// The case label in `value` is authoritative; a caller-supplied
/// `case_index` that disagrees is ignored — the label's position in
/// `cases` is looked up and lowered as an `i32`.
///
/// # Errors
///
/// - [`CanonError::TypeMismatch`] if `value` is not a
///   [`ComponentValue::Enum`].
/// - [`CanonError::UnknownEnumCase`] if the case label is not in
///   `cases`.
pub fn flat_lower_enum(
    cases: &[&str],
    value: &ComponentValue,
) -> Result<Vec<CoreValue>, CanonError> {
    let case_label = match value {
        ComponentValue::Enum { case, .. } => case.as_str(),
        other => {
            return Err(CanonError::TypeMismatch {
                expected: "enum",
                found: other.kind_str(),
            });
        }
    };
    let Some(idx) = cases.iter().position(|c| *c == case_label) else {
        return Err(CanonError::UnknownEnumCase(case_label.into()));
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
    let word = idx as i32;
    Ok(vec![CoreValue::I32(word)])
}

// ---------------------------------------------------------------------
// Variant / option / result — flat lift / lower.
//
// Variant is the substrate: `option<T>` despecializes to `variant {
// none, some(T) }` and `result<T, E>` to `variant { ok(T)?, err(E)? }`
// per §Despecialization. The option / result helpers below are thin
// adapters that reduce through the variant path.
//
// The join-of-variants flattening rule is implemented in
// [`crate::layout::flatten_variant`] / [`crate::layout::join_types`].
// This module implements the matching flat lift / flat lower
// coercions.
// ---------------------------------------------------------------------

/// Coerce a single core slot from the *joined* type on the wire back
/// to the *case's* expected flat type.
///
/// SPEC NOTE: `CanonicalABI.md` §Flat Lifting — this is the inverse of
/// the `lower_flat_variant` coercion. Reads:
///
/// - identical types: pass through
/// - `I64 → I32`: take the low 32 bits (truncation)
/// - `I32 → F32`: bit-reinterpret the 32 bits as an `f32`
/// - `I64 → F32`: truncate to 32 bits, then bit-reinterpret as `f32`
/// - `I64 → F64`: bit-reinterpret the 64 bits as an `f64`
/// - `F32 → I32` / `F64 → I64` never arise: `join(a, b)` collapses
///   `{i32, f32}` to `i32`, and every wider mix to `i64`, so a joined
///   float slot only appears when *every* case at that position is the
///   same float type.
/// - `F32 ↔ F64` / `I32 → I64` / other widenings never arise as a
///   "joined → case" pair for the same reason.
///
/// Any pair not covered above returns [`CanonError::TypeMismatch`] —
/// hitting one means the caller passed a joined-type / case-type pair
/// the join rule can't produce, which is a genuine layout bug.
///
/// # Errors
///
/// - [`CanonError::TypeMismatch`] on any joined/case pair the join
///   rule does not produce, or when the input `value`'s kind does not
///   match `joined`.
///
/// Public since M10 R3.1: the runtime's marshal plan (crate
/// `wasmcm-runtime`, module `plan`) invokes this per-slot when
/// lifting variant / option / result payloads without going through
/// [`flat_lift_variant`]'s callback shape.
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
pub fn coerce_lift(
    joined: CoreFlatType,
    expected: CoreFlatType,
    value: CoreValue,
) -> Result<CoreValue, CanonError> {
    if joined == expected {
        // Fast path plus a defensive kind check — a mismatch here means
        // the wire slot was manufactured with the wrong core kind.
        if value.ty() != joined {
            return Err(CanonError::TypeMismatch {
                expected: joined.kind_str_static(),
                found: value.kind_str(),
            });
        }
        return Ok(value);
    }
    match (joined, expected) {
        (CoreFlatType::I64, CoreFlatType::I32) => {
            let raw = expect_i64(value, "joined-i64-slot")?;
            // Truncation: take the low 32 bits.
            Ok(CoreValue::I32(raw as i32))
        }
        (CoreFlatType::I32, CoreFlatType::F32) => {
            let raw = expect_i32(value, "joined-i32-slot")?;
            Ok(CoreValue::F32(f32::from_bits(raw as u32)))
        }
        (CoreFlatType::I64, CoreFlatType::F32) => {
            let raw = expect_i64(value, "joined-i64-slot")?;
            // Truncate to i32-worth, then bit-reinterpret as f32.
            let low = raw as i32 as u32;
            Ok(CoreValue::F32(f32::from_bits(low)))
        }
        (CoreFlatType::I64, CoreFlatType::F64) => {
            let raw = expect_i64(value, "joined-i64-slot")?;
            Ok(CoreValue::F64(f64::from_bits(raw as u64)))
        }
        _ => Err(CanonError::TypeMismatch {
            expected: expected.kind_str_static(),
            found: joined.kind_str_static(),
        }),
    }
}

/// Coerce a single core slot from the *case's* flat type up to the
/// *joined* type sent on the wire.
///
/// SPEC NOTE: `CanonicalABI.md` §Flat Lowering — inverse of
/// [`coerce_lift`]:
///
/// - identical types: pass through
/// - `I32 → I64`: zero-extend (`x as u32 as i64`) — the spec masks
///   with `0xffff_ffff`, i.e. treats the source bit-pattern as
///   unsigned before widening
/// - `F32 → I32`: bit-reinterpret the `f32` bits as an `i32`
/// - `F32 → I64`: bit-reinterpret to `i32`, then zero-extend
/// - `F64 → I64`: bit-reinterpret the 64 bits as an `i64`
///
/// Every other pair either can't arise (the join rule never produces
/// them) or would represent a genuine type error; those return
/// [`CanonError::TypeMismatch`].
///
/// # Errors
///
/// - [`CanonError::TypeMismatch`] on any case/joined pair the join
///   rule does not produce, or when the input `value`'s kind does not
///   match `case_type`.
///
/// Public since M10 R3.1: paired with [`coerce_lift`] to let the
/// runtime marshal plan lower variant / option / result payloads
/// slot-by-slot without going through [`flat_lower_variant`]'s
/// callback shape.
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
pub fn coerce_lower(
    case_type: CoreFlatType,
    joined: CoreFlatType,
    value: CoreValue,
) -> Result<CoreValue, CanonError> {
    if case_type == joined {
        if value.ty() != case_type {
            return Err(CanonError::TypeMismatch {
                expected: case_type.kind_str_static(),
                found: value.kind_str(),
            });
        }
        return Ok(value);
    }
    match (case_type, joined) {
        (CoreFlatType::I32, CoreFlatType::I64) => {
            let raw = expect_i32(value, "case-i32-slot")?;
            // SPEC NOTE: zero-extend to i64 — matches
            // `CanonicalABI.md`'s `& 0xffff_ffff` mask on the source.
            let widened = i64::from(raw as u32);
            Ok(CoreValue::I64(widened))
        }
        (CoreFlatType::F32, CoreFlatType::I32) => {
            let raw = expect_f32(value, "case-f32-slot")?;
            Ok(CoreValue::I32(raw.to_bits() as i32))
        }
        (CoreFlatType::F32, CoreFlatType::I64) => {
            let raw = expect_f32(value, "case-f32-slot")?;
            let widened = i64::from(raw.to_bits());
            Ok(CoreValue::I64(widened))
        }
        (CoreFlatType::F64, CoreFlatType::I64) => {
            let raw = expect_f64(value, "case-f64-slot")?;
            Ok(CoreValue::I64(raw.to_bits() as i64))
        }
        _ => Err(CanonError::TypeMismatch {
            expected: joined.kind_str_static(),
            found: case_type.kind_str_static(),
        }),
    }
}

/// A "zero" flat value of the given joined type — used to pad the
/// unused tail slots when a case's payload is shorter than the joined
/// flat sequence's length.
const fn zero_of(t: CoreFlatType) -> CoreValue {
    match t {
        CoreFlatType::I32 => CoreValue::I32(0),
        CoreFlatType::I64 => CoreValue::I64(0),
        CoreFlatType::F32 => CoreValue::F32(0.0),
        CoreFlatType::F64 => CoreValue::F64(0.0),
    }
}

/// Lift a `variant` value out of a flat core-value slice.
///
/// `case_flats` supplies each case's flat-type sequence (or `None` for
/// payload-less cases) so the coercion path can compute the joined
/// slot types with [`crate::layout::flatten_variant`] and reverse them
/// through [`coerce_lift`] before invoking the caller-provided
/// `lift_payload` callback with the *already-coerced* slots for the
/// selected case.
///
/// `cursor` advances by exactly the number of joined slots the variant
/// consumed — one for the discriminant plus
/// `flatten_variant(cases).len() - 1` for the payload region —
/// regardless of whether the selected case's payload is shorter than
/// the joined length.
///
/// # Errors
///
/// - [`CanonError::FlatArityMismatch`] if the slice is shorter than the
///   variant's flat sequence.
/// - [`CanonError::TypeMismatch`] if the discriminant slot is not
///   `I32`, or if a payload slot's core kind doesn't match its joined
///   type.
/// - [`CanonError::InvalidVariantCase`] if the raw discriminant is
///   `>= cases.len()`.
/// - Whatever `lift_payload` returns is propagated verbatim.
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
pub fn flat_lift_variant<F>(
    cases: &[(&str, Option<&[CoreFlatType]>)],
    core_vals: &[CoreValue],
    cursor: &mut usize,
    mut lift_payload: F,
) -> Result<ComponentValue, CanonError>
where
    F: FnMut(usize, &[CoreValue]) -> Result<ComponentValue, CanonError>,
{
    let case_flats: Vec<Option<&[CoreFlatType]>> =
        cases.iter().map(|(_, f)| *f).collect();
    let joined = flatten_variant(&case_flats);
    // joined[0] is the discriminant I32; joined[1..] is the payload
    // region. The variant always consumes `joined.len()` slots.
    let start = *cursor;
    let end = start
        .checked_add(joined.len())
        .ok_or(CanonError::FlatArityMismatch {
            expected: joined.len(),
            found: 0,
        })?;
    if end > core_vals.len() {
        return Err(CanonError::FlatArityMismatch {
            expected: joined.len(),
            found: core_vals.len().saturating_sub(start),
        });
    }

    // Read discriminant.
    let disc_raw = expect_i32(core_vals[start], "variant-discriminant")? as u32;
    let n_cases = cases.len() as u32;
    if disc_raw >= n_cases {
        return Err(CanonError::InvalidVariantCase {
            discriminant: disc_raw,
            cases: n_cases,
        });
    }
    let case_idx = disc_raw as usize;
    let (case_label, case_flat) = cases[case_idx];

    // Advance cursor past the entire variant region — regardless of
    // whether the selected case's payload is shorter than the joined
    // length, the caller supplied `joined.len()` slots on the wire.
    *cursor = end;

    let payload_start = start + 1; // skip discriminant
    let payload_end = end;

    match case_flat {
        None => Ok(ComponentValue::Variant {
            case: case_label.into(),
            case_index: disc_raw,
            payload: None,
        }),
        Some(case_flat_types) => {
            // Coerce each payload slot from joined-type back to
            // case-flat-type. The joined payload starts at index 1 in
            // `joined` (index 0 is the discriminant slot).
            let mut coerced: Vec<CoreValue> = Vec::with_capacity(case_flat_types.len());
            for (i, ft) in case_flat_types.iter().enumerate() {
                let joined_ty = joined[1 + i];
                let raw = core_vals[payload_start + i];
                coerced.push(coerce_lift(joined_ty, *ft, raw)?);
            }
            // Payload region on the wire may be longer than the case's
            // flat sequence — the trailing joined slots are ignored on
            // lift. Callers see only the case's own flat types.
            debug_assert!(payload_start + case_flat_types.len() <= payload_end);
            let payload_val = lift_payload(case_idx, &coerced)?;
            Ok(ComponentValue::Variant {
                case: case_label.into(),
                case_index: disc_raw,
                payload: Some(Box::new(payload_val)),
            })
        }
    }
}

/// Lower a `variant` value into its flat core-value sequence.
///
/// SPEC NOTE: §Flat Lowering — writes the discriminant as an `i32`,
/// invokes `lower_payload` to lower the case's payload into its own
/// flat-type sequence, coerces each payload slot up to the joined type
/// via [`coerce_lower`], and pads the trailing slots (the ones the
/// joined flat has but this case's payload doesn't) with `zero_of` the
/// joined type.
///
/// The case label in `value` is authoritative; a caller-supplied
/// `case_index` that disagrees is ignored — the label's position in
/// `cases` is looked up and used.
///
/// # Errors
///
/// - [`CanonError::TypeMismatch`] if `value` is not a
///   [`ComponentValue::Variant`], or on any coercion type mismatch.
/// - [`CanonError::UnknownVariantCase`] if the case label is not in
///   `cases`.
/// - Whatever `lower_payload` returns is propagated verbatim.
#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
pub fn flat_lower_variant<F>(
    cases: &[(&str, Option<&[CoreFlatType]>)],
    value: &ComponentValue,
    mut lower_payload: F,
) -> Result<Vec<CoreValue>, CanonError>
where
    F: FnMut(usize, &ComponentValue) -> Result<Vec<CoreValue>, CanonError>,
{
    let (case_label, payload) = match value {
        ComponentValue::Variant {
            case, payload, ..
        } => (case.as_str(), payload.as_deref()),
        other => {
            return Err(CanonError::TypeMismatch {
                expected: "variant",
                found: other.kind_str(),
            });
        }
    };
    let Some(idx) = cases.iter().position(|(l, _)| *l == case_label) else {
        return Err(CanonError::UnknownVariantCase(case_label.into()));
    };
    let (_, case_flat) = cases[idx];

    let case_flats: Vec<Option<&[CoreFlatType]>> =
        cases.iter().map(|(_, f)| *f).collect();
    let joined = flatten_variant(&case_flats);

    let mut out: Vec<CoreValue> = Vec::with_capacity(joined.len());
    // Discriminant.
    out.push(CoreValue::I32(idx as i32));

    // Payload — coerce each per-case slot up to the joined type, then
    // pad remaining joined slots with zero of the joined type.
    let case_flat_types = case_flat.unwrap_or(&[]);
    let raw_payload_slots: Vec<CoreValue> = match (payload, case_flat) {
        (None, None) => Vec::new(),
        (Some(_), None) => {
            return Err(CanonError::TypeMismatch {
                expected: "payload-less variant case",
                found: "variant case with payload",
            });
        }
        (None, Some(_)) => {
            return Err(CanonError::TypeMismatch {
                expected: "variant case with payload",
                found: "payload-less variant value",
            });
        }
        (Some(pv), Some(_)) => lower_payload(idx, pv)?,
    };
    if raw_payload_slots.len() != case_flat_types.len() {
        return Err(CanonError::FlatArityMismatch {
            expected: case_flat_types.len(),
            found: raw_payload_slots.len(),
        });
    }
    for (i, raw) in raw_payload_slots.into_iter().enumerate() {
        let case_ty = case_flat_types[i];
        let joined_ty = joined[1 + i];
        out.push(coerce_lower(case_ty, joined_ty, raw)?);
    }
    // Pad trailing joined slots this case didn't fill.
    for joined_ty in &joined[1 + case_flat_types.len()..] {
        out.push(zero_of(*joined_ty));
    }
    Ok(out)
}

/// Lift an `option<T>` value from a flat core-value slice.
///
/// Reduces to [`flat_lift_variant`] with cases `[("none", None),
/// ("some", Some(some_flat))]`; the returned value is wrapped in
/// [`ComponentValue::Option`] rather than [`ComponentValue::Variant`]
/// for ergonomics.
///
/// # Errors
///
/// Same as [`flat_lift_variant`].
pub fn flat_lift_option<F>(
    some_flat: &[CoreFlatType],
    core_vals: &[CoreValue],
    cursor: &mut usize,
    mut lift_some: F,
) -> Result<ComponentValue, CanonError>
where
    F: FnMut(&[CoreValue]) -> Result<ComponentValue, CanonError>,
{
    let cases: [(&str, Option<&[CoreFlatType]>); 2] =
        [("none", None), ("some", Some(some_flat))];
    let lifted =
        flat_lift_variant(&cases, core_vals, cursor, |_idx, slots| lift_some(slots))?;
    variant_to_option(lifted)
}

/// Lower an `option<T>` value into its flat core-value sequence.
///
/// Reduces to [`flat_lower_variant`].
///
/// # Errors
///
/// - [`CanonError::TypeMismatch`] if `value` is not
///   [`ComponentValue::Option`].
/// - Same lift/lower error surface as [`flat_lower_variant`].
pub fn flat_lower_option<F>(
    some_flat: &[CoreFlatType],
    value: &ComponentValue,
    mut lower_some: F,
) -> Result<Vec<CoreValue>, CanonError>
where
    F: FnMut(&ComponentValue) -> Result<Vec<CoreValue>, CanonError>,
{
    let variant = option_to_variant(value)?;
    let cases: [(&str, Option<&[CoreFlatType]>); 2] =
        [("none", None), ("some", Some(some_flat))];
    flat_lower_variant(&cases, &variant, |_idx, v| lower_some(v))
}

/// Lift a `result<T, E>` value from a flat core-value slice.
///
/// Reduces to [`flat_lift_variant`] with cases `[("ok",
/// ok_flat_or_none), ("err", err_flat_or_none)]`; the returned value
/// is wrapped in [`ComponentValue::Result`] for ergonomics.
///
/// # Errors
///
/// Same as [`flat_lift_variant`].
pub fn flat_lift_result<F, G>(
    ok_flat: Option<&[CoreFlatType]>,
    err_flat: Option<&[CoreFlatType]>,
    core_vals: &[CoreValue],
    cursor: &mut usize,
    mut lift_ok: F,
    mut lift_err: G,
) -> Result<ComponentValue, CanonError>
where
    F: FnMut(&[CoreValue]) -> Result<ComponentValue, CanonError>,
    G: FnMut(&[CoreValue]) -> Result<ComponentValue, CanonError>,
{
    let cases: [(&str, Option<&[CoreFlatType]>); 2] = [("ok", ok_flat), ("err", err_flat)];
    let lifted = flat_lift_variant(&cases, core_vals, cursor, |idx, slots| {
        if idx == 0 {
            lift_ok(slots)
        } else {
            lift_err(slots)
        }
    })?;
    variant_to_result(lifted)
}

/// Lower a `result<T, E>` value into its flat core-value sequence.
///
/// Reduces to [`flat_lower_variant`].
///
/// # Errors
///
/// - [`CanonError::TypeMismatch`] if `value` is not
///   [`ComponentValue::Result`].
/// - Same as [`flat_lower_variant`].
pub fn flat_lower_result<F, G>(
    ok_flat: Option<&[CoreFlatType]>,
    err_flat: Option<&[CoreFlatType]>,
    value: &ComponentValue,
    mut lower_ok: F,
    mut lower_err: G,
) -> Result<Vec<CoreValue>, CanonError>
where
    F: FnMut(&ComponentValue) -> Result<Vec<CoreValue>, CanonError>,
    G: FnMut(&ComponentValue) -> Result<Vec<CoreValue>, CanonError>,
{
    let variant = result_to_variant(value)?;
    let cases: [(&str, Option<&[CoreFlatType]>); 2] = [("ok", ok_flat), ("err", err_flat)];
    flat_lower_variant(&cases, &variant, |idx, v| {
        if idx == 0 {
            lower_ok(v)
        } else {
            lower_err(v)
        }
    })
}

// ---------------------------------------------------------------------
// Despecialization helpers — expose the option / result reductions as
// standalone functions so runtime code that wants to uniformly hit the
// variant path can do so without hard-coding the case labels.
// ---------------------------------------------------------------------

/// Reduce an `option<T>` value to its equivalent
/// [`ComponentValue::Variant`] shape.
///
/// SPEC NOTE: §Despecialization — `option<T>` == `variant { none,
/// some(T) }`. `None` maps to case_index 0 with no payload; `Some(v)`
/// to case_index 1 with `v` as the payload.
///
/// # Errors
///
/// [`CanonError::TypeMismatch`] if `value` is not
/// [`ComponentValue::Option`].
pub fn option_to_variant(value: &ComponentValue) -> Result<ComponentValue, CanonError> {
    let opt = match value {
        ComponentValue::Option(o) => o,
        other => {
            return Err(CanonError::TypeMismatch {
                expected: "option",
                found: other.kind_str(),
            });
        }
    };
    Ok(match opt {
        None => ComponentValue::Variant {
            case: "none".into(),
            case_index: 0,
            payload: None,
        },
        Some(v) => ComponentValue::Variant {
            case: "some".into(),
            case_index: 1,
            payload: Some(v.clone()),
        },
    })
}

/// Reduce a `result<T, E>` value to its equivalent
/// [`ComponentValue::Variant`] shape.
///
/// SPEC NOTE: §Despecialization — `result<T, E>` == `variant { ok(T)?,
/// err(E)? }`. `Ok(x)` maps to case_index 0; `Err(e)` to case_index 1.
///
/// # Errors
///
/// [`CanonError::TypeMismatch`] if `value` is not
/// [`ComponentValue::Result`].
pub fn result_to_variant(value: &ComponentValue) -> Result<ComponentValue, CanonError> {
    let res = match value {
        ComponentValue::Result(r) => r,
        other => {
            return Err(CanonError::TypeMismatch {
                expected: "result",
                found: other.kind_str(),
            });
        }
    };
    Ok(match res {
        Ok(payload) => ComponentValue::Variant {
            case: "ok".into(),
            case_index: 0,
            payload: payload.clone(),
        },
        Err(payload) => ComponentValue::Variant {
            case: "err".into(),
            case_index: 1,
            payload: payload.clone(),
        },
    })
}

/// Inverse of [`option_to_variant`] — reshape a
/// [`ComponentValue::Variant`] whose cases are `{none, some(T)}` back
/// into a [`ComponentValue::Option`].
///
/// # Errors
///
/// [`CanonError::TypeMismatch`] if `value` is not a
/// [`ComponentValue::Variant`], or if its `case_index` is neither 0
/// (none) nor 1 (some).
pub fn variant_to_option(value: ComponentValue) -> Result<ComponentValue, CanonError> {
    let (case_index, payload) = match value {
        ComponentValue::Variant {
            case_index,
            payload,
            ..
        } => (case_index, payload),
        other => {
            return Err(CanonError::TypeMismatch {
                expected: "variant (from option)",
                found: other.kind_str(),
            });
        }
    };
    match (case_index, payload) {
        (0, None) => Ok(ComponentValue::Option(None)),
        (1, Some(p)) => Ok(ComponentValue::Option(Some(p))),
        _ => Err(CanonError::TypeMismatch {
            expected: "variant {none|some(T)}",
            found: "shape does not match option",
        }),
    }
}

/// Inverse of [`result_to_variant`] — reshape a
/// [`ComponentValue::Variant`] whose cases are `{ok(T)?, err(E)?}`
/// back into a [`ComponentValue::Result`].
///
/// # Errors
///
/// [`CanonError::TypeMismatch`] if `value` is not a
/// [`ComponentValue::Variant`], or if its `case_index` is neither 0
/// (ok) nor 1 (err).
pub fn variant_to_result(value: ComponentValue) -> Result<ComponentValue, CanonError> {
    let (case_index, payload) = match value {
        ComponentValue::Variant {
            case_index,
            payload,
            ..
        } => (case_index, payload),
        other => {
            return Err(CanonError::TypeMismatch {
                expected: "variant (from result)",
                found: other.kind_str(),
            });
        }
    };
    match case_index {
        0 => Ok(ComponentValue::Result(Ok(payload))),
        1 => Ok(ComponentValue::Result(Err(payload))),
        _ => Err(CanonError::TypeMismatch {
            expected: "variant {ok?, err?}",
            found: "shape does not match result",
        }),
    }
}

/// Reduce an `enum` value to its equivalent
/// [`ComponentValue::Variant`] shape.
///
/// SPEC NOTE: §Despecialization — `enum { a, b, c }` == `variant {
/// a, b, c }` with every case's payload set to `None`.
///
/// # Errors
///
/// [`CanonError::TypeMismatch`] if `value` is not
/// [`ComponentValue::Enum`].
pub fn enum_to_variant(value: &ComponentValue) -> Result<ComponentValue, CanonError> {
    match value {
        ComponentValue::Enum { case, case_index } => Ok(ComponentValue::Variant {
            case: case.clone(),
            case_index: *case_index,
            payload: None,
        }),
        other => Err(CanonError::TypeMismatch {
            expected: "enum",
            found: other.kind_str(),
        }),
    }
}
