//! Memory-mode load / store for Component-Model types.
//!
//! Implements `CanonicalABI.md` §Loading and §Storing. The scalar
//! path from M3 (`load_scalar` / `store_scalar`) is the workhorse for
//! aggregate leaves; M4 adds callback-shaped helpers for `record` /
//! `tuple` / `flags` / `enum` that dispatch through it (and through
//! the parallel agent's `list` / `string` helpers). Every aggregate
//! helper takes the caller's own per-field descriptors so the
//! canonical crate does not have to know the specific type
//! representation.
//!
//! # Endianness
//!
//! Little-endian on the wire. This matches core-Wasm memory ordering
//! and `CanonicalABI.md` §Storing (`int.to_bytes(N, 'little', ...)`).
//!
//! # Bounds
//!
//! Every load and store performs a bounds check first; overflow of
//! `offset + size` is checked with `checked_add` so a
//! near-`u32::MAX` offset does not wrap around to a valid-looking
//! small address.
//!
//! # NaN
//!
//! Load / store preserve NaN bit patterns via `f32::from_bits` /
//! `to_bits`. Canonical NaN forcing is a canon-opt deferred beyond
//! M3.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use wasmcm_ir::PrimValType;

use crate::canon::StringEncoding;
use crate::error::CanonError;
use crate::layout::{
    align_up, discriminant_size, size_of, variant_payload_offset, FieldLayout,
    CANON_ABI_MAX_STRING_BYTES,
};
use crate::value::ComponentValue;

/// Sentinel bit on the `latin1+utf16` tagged-code-units word marking a
/// UTF-16 payload. SPEC NOTE: matches `UTF16_TAG = 1 << 31` from
/// `CanonicalABI.md` §Storing / §Loading (`load_string_from_range`).
pub const UTF16_TAG: u32 = 1u32 << 31;

/// Load a scalar Component-Model value from `mem` at `offset`.
///
/// The load width is [`crate::size_of`]`(t)`; the caller is
/// responsible for whatever alignment convention the calling context
/// requires. (Rust `[u8]` slice access has no alignment requirement,
/// and core-Wasm load/store instructions likewise permit unaligned
/// access — natural alignment is a canon-opt-time layout property,
/// not a runtime prohibition, per §Alignment.)
///
/// # Errors
///
/// - [`CanonError::OutOfBounds`] if the load would read past the end
///   of `mem`.
/// - [`CanonError::InvalidBool`] / [`CanonError::InvalidChar`] on
///   malformed byte patterns.
/// - [`CanonError::TypeMismatch`] if `t` is `String` or
///   `ErrorContext` (aggregate / deferred; land in M4 / M6).
pub fn load_scalar(t: &PrimValType, mem: &[u8], offset: u32) -> Result<ComponentValue, CanonError> {
    // Reject the pointer-shaped primitives up front so callers that
    // pass them by mistake see a `TypeMismatch` regardless of whether
    // 8 / 4 bytes happen to be readable at `offset`.
    if matches!(t, PrimValType::String) {
        return Err(CanonError::TypeMismatch {
            expected: "scalar prim",
            found: "string",
        });
    }
    if matches!(t, PrimValType::ErrorContext) {
        return Err(CanonError::TypeMismatch {
            expected: "scalar prim",
            found: "error-context",
        });
    }
    let need = size_of(t);
    let bytes = read_slice(mem, offset, need)?;
    // M4 review — natural alignment is a Canonical-ABI invariant on
    // scalar loads. Debug builds catch a layout-math regression here
    // rather than at the round-trip value comparison much later.
    // The check runs AFTER the bounds check so out-of-bounds tests
    // (which may deliberately use unaligned probe offsets) still
    // surface the intended `OutOfBounds` diagnostic.
    debug_assert!(
        offset.is_multiple_of(crate::layout::alignment(t)),
        "load_scalar: unaligned offset {offset} for {t:?}"
    );

    match t {
        PrimValType::Bool => {
            let b = bytes[0];
            match b {
                0 => Ok(ComponentValue::Bool(false)),
                1 => Ok(ComponentValue::Bool(true)),
                other => Err(CanonError::InvalidBool(u32::from(other))),
            }
        }
        PrimValType::S8 => Ok(ComponentValue::S8(i8::from_le_bytes([bytes[0]]))),
        PrimValType::U8 => Ok(ComponentValue::U8(bytes[0])),
        PrimValType::S16 => Ok(ComponentValue::S16(i16::from_le_bytes(fixed::<2>(bytes)))),
        PrimValType::U16 => Ok(ComponentValue::U16(u16::from_le_bytes(fixed::<2>(bytes)))),
        PrimValType::S32 => Ok(ComponentValue::S32(i32::from_le_bytes(fixed::<4>(bytes)))),
        PrimValType::U32 => Ok(ComponentValue::U32(u32::from_le_bytes(fixed::<4>(bytes)))),
        PrimValType::S64 => Ok(ComponentValue::S64(i64::from_le_bytes(fixed::<8>(bytes)))),
        PrimValType::U64 => Ok(ComponentValue::U64(u64::from_le_bytes(fixed::<8>(bytes)))),
        PrimValType::F32 => {
            let bits = u32::from_le_bytes(fixed::<4>(bytes));
            // SPEC NOTE: `from_bits` preserves NaN payload; canonical
            // NaN forcing is a canon-opt deferred beyond M3.
            Ok(ComponentValue::F32(f32::from_bits(bits)))
        }
        PrimValType::F64 => {
            let bits = u64::from_le_bytes(fixed::<8>(bytes));
            Ok(ComponentValue::F64(f64::from_bits(bits)))
        }
        PrimValType::Char => {
            let codepoint = u32::from_le_bytes(fixed::<4>(bytes));
            let c = crate::flat::validate_char(codepoint)?;
            Ok(ComponentValue::Char(c))
        }
        PrimValType::String => Err(CanonError::TypeMismatch {
            expected: "scalar prim",
            found: "string",
        }),
        PrimValType::ErrorContext => Err(CanonError::TypeMismatch {
            expected: "scalar prim",
            found: "error-context",
        }),
    }
}

/// Store a scalar Component-Model value into `mem` at `offset`.
///
/// # Errors
///
/// - [`CanonError::OutOfBounds`] if the store would write past the
///   end of `mem`.
/// - [`CanonError::TypeMismatch`] never arises today — every
///   [`ComponentValue`] arm in M3 has a scalar layout — but the
///   signature returns `Result` for M4 forward-compatibility where
///   aggregate arms will start to appear.
pub fn store_scalar(v: &ComponentValue, mem: &mut [u8], offset: u32) -> Result<(), CanonError> {
    match v {
        ComponentValue::Bool(b) => {
            let slot = write_slice(mem, offset, 1)?;
            slot[0] = u8::from(*b);
        }
        ComponentValue::S8(x) => {
            let slot = write_slice(mem, offset, 1)?;
            slot[0] = x.to_le_bytes()[0];
        }
        ComponentValue::U8(x) => {
            let slot = write_slice(mem, offset, 1)?;
            slot[0] = *x;
        }
        ComponentValue::S16(x) => copy_into::<2>(mem, offset, x.to_le_bytes())?,
        ComponentValue::U16(x) => copy_into::<2>(mem, offset, x.to_le_bytes())?,
        ComponentValue::S32(x) => copy_into::<4>(mem, offset, x.to_le_bytes())?,
        ComponentValue::U32(x) => copy_into::<4>(mem, offset, x.to_le_bytes())?,
        ComponentValue::S64(x) => copy_into::<8>(mem, offset, x.to_le_bytes())?,
        ComponentValue::U64(x) => copy_into::<8>(mem, offset, x.to_le_bytes())?,
        // SPEC NOTE: bit-pattern preserving via `to_bits`.
        ComponentValue::F32(x) => copy_into::<4>(mem, offset, x.to_bits().to_le_bytes())?,
        ComponentValue::F64(x) => copy_into::<8>(mem, offset, x.to_bits().to_le_bytes())?,
        ComponentValue::Char(c) => {
            copy_into::<4>(mem, offset, (*c as u32).to_le_bytes())?;
        }
        // SPEC NOTE: §Storing — `own` / `borrow` are a single u32
        // resource-table index in memory. Little-endian, 4 bytes,
        // 4-byte-aligned (see [`crate::size_of`]). Alignment enforcement
        // is a caller obligation (the aggregate layout math threads the
        // right offset in), matching the scalar arms above.
        ComponentValue::Own(h) => copy_into::<4>(mem, offset, h.as_u32().to_le_bytes())?,
        ComponentValue::Borrow(h) => {
            copy_into::<4>(mem, offset, h.as_u32().to_le_bytes())?;
        }
        // Non-scalar arms go through dedicated helpers (`store_record`,
        // `store_tuple`, `store_flags`, `store_enum`, `store_variant`,
        // and — from the parallel M4 agent — `store_string`,
        // `store_list`). Emit a clean `TypeMismatch` so a caller that
        // forgets to dispatch sees the mistake immediately.
        other => {
            return Err(CanonError::TypeMismatch {
                expected: "scalar prim",
                found: other.kind_str(),
            });
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Aggregate load / store.
//
// Recursion is expressed as callbacks so the canonical crate does not
// depend on the caller's specific type representation. The caller
// walks its own `Type` shape, computes each field's `FieldLayout`
// via `layout::alignment` / `layout::size_of` / recursive calls into
// `layout::alignment_of_record` / `layout::size_of_record`, and passes
// a closure that loads / stores each individual member.
// ---------------------------------------------------------------------

/// Load a `record` value from `mem` at `offset`.
///
/// `fields` is a slice of `(field_name, field_layout)` pairs in
/// declaration order. `load_field(idx, mem, offset)` is invoked once
/// per field to load its value at the padded offset; the callback owns
/// dispatch through the caller's type shape and reads directly out of
/// `mem`. The returned [`ComponentValue::Record`] uses the field names
/// verbatim from `fields`.
///
/// # Errors
///
/// Propagates whatever the callback returns.
pub fn load_record<F>(
    fields: &[(&str, FieldLayout)],
    mem: &[u8],
    offset: u32,
    mut load_field: F,
) -> Result<ComponentValue, CanonError>
where
    F: FnMut(usize, &[u8], u32) -> Result<ComponentValue, CanonError>,
{
    let mut cursor = offset;
    let mut out: Vec<(String, ComponentValue)> = Vec::with_capacity(fields.len());
    for (idx, (name, layout)) in fields.iter().enumerate() {
        cursor = align_up(cursor, layout.align);
        let value = load_field(idx, mem, cursor)?;
        cursor = cursor.saturating_add(layout.size);
        out.push(((*name).into(), value));
    }
    Ok(ComponentValue::Record(out))
}

/// Store a `record` value into `mem` at `offset`.
///
/// `fields` is the declared field layout (same shape as
/// [`load_record`]); `values` is a slice of `(field_name,
/// component_value)` pairs.  The two slices must carry the same
/// set of field names; ORDER-INDEPENDENT — records lower into memory
/// in DECLARATION order, but the caller may supply values in any
/// order (name-lookup at store time picks the right pair).
///
/// Name-based lookup landed 2026-09-18 for the `browser:webgpu@0.9.0
/// record limits` case, where the composed guest's WIT declaration
/// ordering diverges from cognition's JS-side
/// `WIT_LIMITS_FIELDS` ordering.  Both sides carry the same 32
/// fields with identical names, but position-based zipping produced
/// a false `field name mismatch` at every offset.  Name-lookup
/// makes the wire tolerant to JS-side ordering without a per-guest
/// override.
///
/// # Errors
///
/// - [`CanonError::TypeMismatch`] if `values.len() != fields.len()`
///   or if any declared field name is missing from `values`.
/// - Propagates whatever the callback returns.
pub fn store_record<F>(
    fields: &[(&str, FieldLayout)],
    values: &[(String, ComponentValue)],
    mem: &mut [u8],
    offset: u32,
    mut store_field: F,
) -> Result<(), CanonError>
where
    F: FnMut(usize, &ComponentValue, &mut [u8], u32) -> Result<(), CanonError>,
{
    if values.len() != fields.len() {
        return Err(CanonError::TypeMismatch {
            expected: "record with declared field count",
            found: "record with mismatched field count",
        });
    }
    // Fast path: positional match works — walk once.
    let positional_match = fields
        .iter()
        .zip(values.iter())
        .all(|((decl_name, _), (val_name, _))| *decl_name == val_name.as_str());
    let mut cursor = offset;
    if positional_match {
        for (idx, ((_decl_name, layout), (_val_name, val))) in
            fields.iter().zip(values.iter()).enumerate()
        {
            cursor = align_up(cursor, layout.align);
            store_field(idx, val, mem, cursor)?;
            cursor = cursor.saturating_add(layout.size);
        }
        return Ok(());
    }
    // Slow path: look up each declared field by name in `values`.
    // Linear scan is fine — record widths are small (10s of fields).
    for (idx, (decl_name, layout)) in fields.iter().enumerate() {
        let (_, val) = values
            .iter()
            .find(|(name, _)| name.as_str() == *decl_name)
            .ok_or(CanonError::TypeMismatch {
                expected: "record field name matches type declaration",
                found: "record field name mismatch",
            })?;
        cursor = align_up(cursor, layout.align);
        store_field(idx, val, mem, cursor)?;
        cursor = cursor.saturating_add(layout.size);
    }
    Ok(())
}

/// Load a `tuple` value from `mem` at `offset`.
///
/// `element_layouts` are the per-element `FieldLayout`s in declaration
/// order. Callback semantics match [`load_record`].
///
/// # Errors
///
/// Propagates whatever the callback returns.
pub fn load_tuple<F>(
    element_layouts: &[FieldLayout],
    mem: &[u8],
    offset: u32,
    mut load_element: F,
) -> Result<ComponentValue, CanonError>
where
    F: FnMut(usize, &[u8], u32) -> Result<ComponentValue, CanonError>,
{
    let mut cursor = offset;
    let mut out: Vec<ComponentValue> = Vec::with_capacity(element_layouts.len());
    for (idx, layout) in element_layouts.iter().enumerate() {
        cursor = align_up(cursor, layout.align);
        let value = load_element(idx, mem, cursor)?;
        cursor = cursor.saturating_add(layout.size);
        out.push(value);
    }
    Ok(ComponentValue::Tuple(out))
}

/// Store a `tuple` value into `mem` at `offset`.
///
/// # Errors
///
/// - [`CanonError::TypeMismatch`] if the value vector's length does
///   not match the declared element count.
/// - Propagates whatever the callback returns.
pub fn store_tuple<F>(
    element_layouts: &[FieldLayout],
    values: &[ComponentValue],
    mem: &mut [u8],
    offset: u32,
    mut store_element: F,
) -> Result<(), CanonError>
where
    F: FnMut(usize, &ComponentValue, &mut [u8], u32) -> Result<(), CanonError>,
{
    if values.len() != element_layouts.len() {
        return Err(CanonError::TypeMismatch {
            expected: "tuple with declared element count",
            found: "tuple with mismatched element count",
        });
    }
    let mut cursor = offset;
    for (idx, (layout, val)) in element_layouts.iter().zip(values.iter()).enumerate() {
        cursor = align_up(cursor, layout.align);
        store_element(idx, val, mem, cursor)?;
        cursor = cursor.saturating_add(layout.size);
    }
    Ok(())
}

/// Load a `flags` value from `mem` at `offset`.
///
/// `labels` is the declared flag-label list, in declaration order.
/// Bits are packed little-endian across the ceil(N/32) i32 slots the
/// spec §Storing describes: label `i` occupies bit `i` of the
/// concatenated bit-stream.
///
/// SPEC NOTE: §Loading — the on-wire size is 0/1/2/4·ceil(N/32) bytes
/// (see [`crate::layout::size_of_flags`]); the returned
/// [`ComponentValue::Flags`] lists the labels whose bit is set, in
/// declaration order.
///
/// # Errors
///
/// [`CanonError::OutOfBounds`] if the load would read past the end of
/// `mem`.
pub fn load_flags(labels: &[&str], mem: &[u8], offset: u32) -> Result<ComponentValue, CanonError> {
    #[allow(clippy::cast_possible_truncation)]
    let n = labels.len() as u32;
    let need = crate::layout::size_of_flags(n);
    if need == 0 {
        // Empty flags: 0 bytes on the wire, empty label set.
        return Ok(ComponentValue::Flags(Vec::new()));
    }
    let bytes = read_slice(mem, offset, need)?;
    let mut out: Vec<String> = Vec::new();
    for (i, label) in labels.iter().enumerate() {
        let byte_idx = i / 8;
        let bit_idx = i % 8;
        // `byte_idx` is always < bytes.len() because `need` covers
        // every bit up to (and including) the highest label bit.
        let byte = bytes[byte_idx];
        if (byte >> bit_idx) & 1 == 1 {
            out.push((*label).into());
        }
    }
    Ok(ComponentValue::Flags(out))
}

/// Store a `flags` value into `mem` at `offset`.
///
/// `labels` is the declared flag-label list; `set` is the labels that
/// should be marked. `set` MUST be a subset of `labels`; any label
/// in `set` not appearing in `labels` yields
/// [`CanonError::UnknownFlagLabel`].
///
/// # Errors
///
/// - [`CanonError::OutOfBounds`] if the store would write past the
///   end of `mem`.
/// - [`CanonError::UnknownFlagLabel`] if `set` names a label not in
///   `labels`.
pub fn store_flags(
    labels: &[&str],
    set: &[String],
    mem: &mut [u8],
    offset: u32,
) -> Result<(), CanonError> {
    #[allow(clippy::cast_possible_truncation)]
    let n = labels.len() as u32;
    let need = crate::layout::size_of_flags(n);
    if need == 0 {
        // Empty flags on the wire; still validate the caller's set.
        if let Some(first) = set.first() {
            return Err(CanonError::UnknownFlagLabel(first.clone()));
        }
        return Ok(());
    }
    let slot = write_slice(mem, offset, need)?;
    for byte in slot.iter_mut() {
        *byte = 0;
    }
    // Build a bitmap of which label positions are set. Reject unknown
    // labels up-front so the caller sees a precise diagnostic.
    for name in set {
        let Some(idx) = labels.iter().position(|l| *l == name.as_str()) else {
            return Err(CanonError::UnknownFlagLabel(name.clone()));
        };
        let byte_idx = idx / 8;
        let bit_idx = idx % 8;
        slot[byte_idx] |= 1u8 << bit_idx;
    }
    Ok(())
}

/// Load an `enum` value from `mem` at `offset`.
///
/// `cases` is the declared case list in declaration order. The
/// discriminant width follows [`crate::layout::discriminant_size`]:
/// 1 byte for ≤ 256 cases, 2 for ≤ 65 536, 4 otherwise. The
/// discriminant is loaded little-endian and validated against the
/// case count.
///
/// # Errors
///
/// - [`CanonError::OutOfBounds`] if the load would read past the end
///   of `mem`.
/// - [`CanonError::EnumDiscriminantOutOfRange`] if the raw
///   discriminant is ≥ `cases.len()`.
pub fn load_enum(cases: &[&str], mem: &[u8], offset: u32) -> Result<ComponentValue, CanonError> {
    #[allow(clippy::cast_possible_truncation)]
    let n_cases = cases.len() as u32;
    let width = discriminant_size(n_cases);
    let bytes = read_slice(mem, offset, width)?;
    let raw: u32 = match width {
        1 => u32::from(bytes[0]),
        2 => u32::from(u16::from_le_bytes(fixed::<2>(bytes))),
        _ => u32::from_le_bytes(fixed::<4>(bytes)),
    };
    if raw >= n_cases {
        return Err(CanonError::EnumDiscriminantOutOfRange {
            discriminant: raw,
            cases: n_cases,
        });
    }
    // Safe: raw < n_cases <= cases.len(), and cases.len() fits u32.
    let case_label = cases[raw as usize];
    Ok(ComponentValue::Enum {
        case: case_label.into(),
        case_index: raw,
    })
}

/// Store an `enum` value into `mem` at `offset`.
///
/// The `value` MUST be a [`ComponentValue::Enum`] whose `case` label
/// appears in `cases`. `case_index` is recomputed from the label to
/// guarantee it matches the declared case order; a caller-supplied
/// `case_index` that disagrees is ignored (the label is authoritative).
///
/// # Errors
///
/// - [`CanonError::TypeMismatch`] if `value` is not an enum arm.
/// - [`CanonError::UnknownEnumCase`] if the value's case label is not
///   in `cases`.
/// - [`CanonError::OutOfBounds`] if the store would write past the
///   end of `mem`.
pub fn store_enum(
    cases: &[&str],
    value: &ComponentValue,
    mem: &mut [u8],
    offset: u32,
) -> Result<(), CanonError> {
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
    #[allow(clippy::cast_possible_truncation)]
    let n_cases = cases.len() as u32;
    let width = discriminant_size(n_cases);
    #[allow(clippy::cast_possible_truncation)]
    let raw = idx as u32;
    match width {
        1 => {
            #[allow(clippy::cast_possible_truncation)]
            let byte = raw as u8;
            let slot = write_slice(mem, offset, 1)?;
            slot[0] = byte;
        }
        2 => {
            #[allow(clippy::cast_possible_truncation)]
            let half = raw as u16;
            copy_into::<2>(mem, offset, half.to_le_bytes())?;
        }
        _ => copy_into::<4>(mem, offset, raw.to_le_bytes())?,
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Variant / option / result — memory load / store.
//
// Variant is the substrate: option and result reduce to variant per
// §Despecialization. Callers pass per-case `Option<FieldLayout>` for
// payload sizing / alignment; the discriminant width and payload
// offset come from [`crate::layout::discriminant_size`] and
// [`crate::layout::variant_payload_offset`] respectively.
// ---------------------------------------------------------------------

/// Load a `variant` value from `mem` at `offset`.
///
/// `cases` supplies each case's `(label, payload_layout)` pair —
/// `payload_layout` is `None` for payload-less cases. The
/// discriminant is read at `offset` (width per
/// [`crate::layout::discriminant_size`]) and validated against
/// `cases.len()`; the payload — if the case has one — is loaded via
/// `load_payload(case_idx, mem, payload_offset)` at
/// `offset + variant_payload_offset(cases_payload_layouts)`.
///
/// SPEC NOTE: §Loading — the payload offset is *shared* across every
/// case (union-style layout), which matches
/// [`crate::layout::variant_payload_offset`].
///
/// # Errors
///
/// - [`CanonError::OutOfBounds`] if the discriminant read is out of
///   bounds.
/// - [`CanonError::InvalidVariantCase`] if the raw discriminant is
///   `>= cases.len()`.
/// - Whatever `load_payload` returns is propagated verbatim.
pub fn load_variant<F>(
    cases: &[(&str, Option<FieldLayout>)],
    mem: &[u8],
    offset: u32,
    mut load_payload: F,
) -> Result<ComponentValue, CanonError>
where
    F: FnMut(usize, &[u8], u32) -> Result<ComponentValue, CanonError>,
{
    #[allow(clippy::cast_possible_truncation)]
    let n_cases = cases.len() as u32;
    let width = discriminant_size(n_cases);
    let bytes = read_slice(mem, offset, width)?;
    let raw: u32 = match width {
        1 => u32::from(bytes[0]),
        2 => u32::from(u16::from_le_bytes(fixed::<2>(bytes))),
        _ => u32::from_le_bytes(fixed::<4>(bytes)),
    };
    if raw >= n_cases {
        return Err(CanonError::InvalidVariantCase {
            discriminant: raw,
            cases: n_cases,
        });
    }
    let case_idx = raw as usize;
    let (case_label, case_payload) = cases[case_idx];

    let payloads: Vec<Option<FieldLayout>> = cases.iter().map(|(_, p)| *p).collect();
    let payload_off = offset.saturating_add(variant_payload_offset(&payloads));

    let payload_val = if case_payload.is_some() {
        Some(Box::new(load_payload(case_idx, mem, payload_off)?))
    } else {
        None
    };
    Ok(ComponentValue::Variant {
        case: case_label.into(),
        case_index: raw,
        payload: payload_val,
    })
}

/// Store a `variant` value into `mem` at `offset`.
///
/// `cases` supplies each case's `(label, payload_layout)` pair. The
/// discriminant width is derived from `cases.len()`; the payload —
/// if the case has one — is written via `store_payload(case_idx, val,
/// mem, payload_offset)`.
///
/// The value's `case` label is authoritative; a caller-supplied
/// `case_index` that disagrees is ignored (looked up from the label).
///
/// # Errors
///
/// - [`CanonError::TypeMismatch`] if `value` is not
///   [`ComponentValue::Variant`], or if the case's payload declaration
///   disagrees with the value's `payload` shape (declared payload
///   present but value missing, or vice-versa).
/// - [`CanonError::UnknownVariantCase`] if the case label is not in
///   `cases`.
/// - [`CanonError::OutOfBounds`] on any out-of-bounds write.
/// - Whatever `store_payload` returns is propagated verbatim.
pub fn store_variant<F>(
    cases: &[(&str, Option<FieldLayout>)],
    value: &ComponentValue,
    mem: &mut [u8],
    offset: u32,
    mut store_payload: F,
) -> Result<(), CanonError>
where
    F: FnMut(usize, &ComponentValue, &mut [u8], u32) -> Result<(), CanonError>,
{
    let (case_label, payload) = match value {
        ComponentValue::Variant { case, payload, .. } => (case.as_str(), payload.as_deref()),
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
    let (_, case_payload) = cases[idx];

    // Shape check: payload presence in the value must match the case
    // declaration.
    match (payload.is_some(), case_payload.is_some()) {
        (true, true) | (false, false) => {}
        (true, false) => {
            return Err(CanonError::TypeMismatch {
                expected: "payload-less variant case",
                found: "variant case with payload",
            });
        }
        (false, true) => {
            return Err(CanonError::TypeMismatch {
                expected: "variant case with payload",
                found: "payload-less variant value",
            });
        }
    }

    // Write discriminant.
    #[allow(clippy::cast_possible_truncation)]
    let n_cases = cases.len() as u32;
    let width = discriminant_size(n_cases);
    #[allow(clippy::cast_possible_truncation)]
    let raw = idx as u32;
    match width {
        1 => {
            #[allow(clippy::cast_possible_truncation)]
            let byte = raw as u8;
            let slot = write_slice(mem, offset, 1)?;
            slot[0] = byte;
        }
        2 => {
            #[allow(clippy::cast_possible_truncation)]
            let half = raw as u16;
            copy_into::<2>(mem, offset, half.to_le_bytes())?;
        }
        _ => copy_into::<4>(mem, offset, raw.to_le_bytes())?,
    }

    // Zero the payload region (union-style layout — the entire payload
    // slot is reserved even if this case's payload is shorter than the
    // widest one). SPEC NOTE: §Storing does not require zero-fill of
    // trailing bytes but doing so keeps the wire deterministic across
    // repeated writes into the same region, which matches the
    // parity-oracle expectation.
    let payloads: Vec<Option<FieldLayout>> = cases.iter().map(|(_, p)| *p).collect();
    let payload_off = offset.saturating_add(variant_payload_offset(&payloads));
    // vtk-wasm task-66: the invariant the comment above promises was
    // not being enforced — store_payload wrote only the current case's
    // bytes, leaving the trailing bytes of the widest-payload union
    // slot filled with whatever realloc handed back. For variant<record>
    // lists (e.g. browser:webgpu#bind-group-entry, widest arm 32B,
    // narrow arms 4B) this shipped up to 28B of raw heap contents per
    // narrow-arm element across the wire and downstream lifts fed the
    // wasm-cm resource-table freelist a garbage own-handle — the next
    // guest allocator call then trapped OOB. Fill as the comment says.
    let max_payload_size: u32 = payloads
        .iter()
        .filter_map(|p| p.map(|f| f.size))
        .max()
        .unwrap_or(0);
    if max_payload_size > 0 {
        let slot = write_slice(mem, payload_off, max_payload_size)?;
        slot.fill(0);
    }
    if let Some(payload_val) = payload {
        store_payload(idx, payload_val, mem, payload_off)?;
    }
    Ok(())
}

/// Load an `option<T>` value from `mem` at `offset`.
///
/// Thin wrapper around [`load_variant`] with the despecialized
/// `{none, some(T)}` case list; the returned value is wrapped in
/// [`ComponentValue::Option`] for ergonomics.
///
/// # Errors
///
/// Same as [`load_variant`], plus the [`CanonError::TypeMismatch`]
/// paths from reshaping through
/// [`crate::flat::variant_to_option`].
pub fn load_option<F>(
    some_layout: FieldLayout,
    mem: &[u8],
    offset: u32,
    mut load_some: F,
) -> Result<ComponentValue, CanonError>
where
    F: FnMut(&[u8], u32) -> Result<ComponentValue, CanonError>,
{
    let cases: [(&str, Option<FieldLayout>); 2] = [("none", None), ("some", Some(some_layout))];
    let variant = load_variant(&cases, mem, offset, |idx, m, off| {
        if idx == 1 {
            load_some(m, off)
        } else {
            // Never invoked: cases[0] has no payload, load_variant
            // only calls this closure when the case has one.
            Err(CanonError::TypeMismatch {
                expected: "no payload for option::none",
                found: "load_payload invoked for none",
            })
        }
    })?;
    crate::flat::variant_to_option(variant)
}

/// Store an `option<T>` value into `mem` at `offset`.
///
/// Thin wrapper around [`store_variant`] via
/// [`crate::flat::option_to_variant`].
///
/// # Errors
///
/// Same as [`store_variant`].
pub fn store_option<F>(
    some_layout: FieldLayout,
    value: &ComponentValue,
    mem: &mut [u8],
    offset: u32,
    mut store_some: F,
) -> Result<(), CanonError>
where
    F: FnMut(&ComponentValue, &mut [u8], u32) -> Result<(), CanonError>,
{
    let variant = crate::flat::option_to_variant(value)?;
    let cases: [(&str, Option<FieldLayout>); 2] = [("none", None), ("some", Some(some_layout))];
    store_variant(&cases, &variant, mem, offset, |_idx, v, m, o| {
        store_some(v, m, o)
    })
}

/// Load a `result<T, E>` value from `mem` at `offset`.
///
/// Thin wrapper around [`load_variant`] with the despecialized
/// `{ok(T)?, err(E)?}` case list; the returned value is wrapped in
/// [`ComponentValue::Result`] for ergonomics.
///
/// # Errors
///
/// Same as [`load_variant`].
pub fn load_result<F, G>(
    ok_layout: Option<FieldLayout>,
    err_layout: Option<FieldLayout>,
    mem: &[u8],
    offset: u32,
    mut load_ok: F,
    mut load_err: G,
) -> Result<ComponentValue, CanonError>
where
    F: FnMut(&[u8], u32) -> Result<ComponentValue, CanonError>,
    G: FnMut(&[u8], u32) -> Result<ComponentValue, CanonError>,
{
    let cases: [(&str, Option<FieldLayout>); 2] = [("ok", ok_layout), ("err", err_layout)];
    let variant = load_variant(&cases, mem, offset, |idx, m, off| {
        if idx == 0 {
            load_ok(m, off)
        } else {
            load_err(m, off)
        }
    })?;
    crate::flat::variant_to_result(variant)
}

/// Store a `result<T, E>` value into `mem` at `offset`.
///
/// Thin wrapper around [`store_variant`] via
/// [`crate::flat::result_to_variant`].
///
/// # Errors
///
/// Same as [`store_variant`].
pub fn store_result<F, G>(
    ok_layout: Option<FieldLayout>,
    err_layout: Option<FieldLayout>,
    value: &ComponentValue,
    mem: &mut [u8],
    offset: u32,
    mut store_ok: F,
    mut store_err: G,
) -> Result<(), CanonError>
where
    F: FnMut(&ComponentValue, &mut [u8], u32) -> Result<(), CanonError>,
    G: FnMut(&ComponentValue, &mut [u8], u32) -> Result<(), CanonError>,
{
    let variant = crate::flat::result_to_variant(value)?;
    let cases: [(&str, Option<FieldLayout>); 2] = [("ok", ok_layout), ("err", err_layout)];
    store_variant(&cases, &variant, mem, offset, |idx, v, m, o| {
        if idx == 0 {
            store_ok(v, m, o)
        } else {
            store_err(v, m, o)
        }
    })
}

// ---------------------------------------------------------------------
// Resource-handle load / store.
//
// SPEC NOTE: §Loading / §Storing — `own<T>` and `borrow<T>` are a
// single u32 resource-table index in memory. Little-endian, 4 bytes,
// 4-byte-aligned. The wire is identical for both arms; the helpers
// stay separate so callers surface the right [`ComponentValue`] arm
// on the way out.
// ---------------------------------------------------------------------

/// Load an `own<T>` value from `mem` at `offset`.
///
/// # Errors
///
/// [`CanonError::OutOfBounds`] if the load would read past the end of
/// `mem`.
pub fn load_own(mem: &[u8], offset: u32) -> Result<ComponentValue, CanonError> {
    let raw = load_handle(mem, offset)?;
    Ok(ComponentValue::Own(crate::resource::ResourceHandle::new(
        raw,
    )))
}

/// Store an `own<T>` value into `mem` at `offset`.
///
/// # Errors
///
/// - [`CanonError::TypeMismatch`] if `value` is not
///   [`ComponentValue::Own`].
/// - [`CanonError::OutOfBounds`] if the store would write past the end
///   of `mem`.
pub fn store_own(value: &ComponentValue, mem: &mut [u8], offset: u32) -> Result<(), CanonError> {
    let ComponentValue::Own(h) = value else {
        return Err(CanonError::TypeMismatch {
            expected: "own",
            found: value.kind_str(),
        });
    };
    copy_into::<4>(mem, offset, h.as_u32().to_le_bytes())
}

/// Load a `borrow<T>` value from `mem` at `offset`.
///
/// # Errors
///
/// [`CanonError::OutOfBounds`] if the load would read past the end of
/// `mem`.
pub fn load_borrow(mem: &[u8], offset: u32) -> Result<ComponentValue, CanonError> {
    let raw = load_handle(mem, offset)?;
    Ok(ComponentValue::Borrow(
        crate::resource::ResourceHandle::new(raw),
    ))
}

/// Store a `borrow<T>` value into `mem` at `offset`.
///
/// # Errors
///
/// - [`CanonError::TypeMismatch`] if `value` is not
///   [`ComponentValue::Borrow`].
/// - [`CanonError::OutOfBounds`] if the store would write past the end
///   of `mem`.
pub fn store_borrow(value: &ComponentValue, mem: &mut [u8], offset: u32) -> Result<(), CanonError> {
    let ComponentValue::Borrow(h) = value else {
        return Err(CanonError::TypeMismatch {
            expected: "borrow",
            found: value.kind_str(),
        });
    };
    copy_into::<4>(mem, offset, h.as_u32().to_le_bytes())
}

/// Shared decoder for `own` / `borrow` — reads 4 little-endian bytes at
/// `offset` and returns the raw u32 handle.
///
/// M4 review — natural alignment (4) is a Canonical-ABI invariant on
/// resource-handle loads (SPEC NOTE at the top of this module's
/// "Resource-handle load / store" block). The debug_assert catches a
/// caller-supplied offset that would silently produce a corrupt handle
/// in release.
fn load_handle(mem: &[u8], offset: u32) -> Result<u32, CanonError> {
    let bytes = read_slice(mem, offset, 4)?;
    debug_assert!(
        offset.is_multiple_of(4),
        "load_handle: unaligned offset {offset} (own/borrow requires 4-byte alignment)"
    );
    Ok(u32::from_le_bytes(fixed::<4>(bytes)))
}

// ---------------------------------------------------------------------
// String load / store.
// ---------------------------------------------------------------------

/// Load a `string` value from `mem` at `offset`, decoding with the
/// canon-opt string encoding.
///
/// SPEC NOTE: §Loading — reads `(ptr, tagged_code_units)` at `offset`
/// (8 bytes), computes the payload byte length per encoding + tag
/// bit, then decodes the payload into a UTF-8 `String`.
///
/// # Errors
///
/// - [`CanonError::OutOfBounds`] if the header or the payload does not
///   fit inside `mem`.
/// - [`CanonError::InvalidChar`] if the payload contains an unpaired
///   UTF-16 surrogate or an invalid Unicode scalar value.
/// - [`CanonError::TypeMismatch`] if the payload is invalid UTF-8
///   (only for the `Utf8` encoding), or if a `utf16` payload has odd
///   byte length, or if the encoded length overflows `u32`.
pub fn load_string(
    mem: &[u8],
    offset: u32,
    encoding: StringEncoding,
) -> Result<String, CanonError> {
    // Header: 8 bytes = (u32 ptr, u32 tagged_code_units), LE.
    let hdr = read_slice(mem, offset, 8)?;
    let ptr = u32::from_le_bytes(fixed::<4>(&hdr[..4]));
    let tagged = u32::from_le_bytes(fixed::<4>(&hdr[4..]));

    // Resolve (payload_byte_length, effective_encoding). SPEC NOTE:
    // §Loading — `load_string_from_range`.
    let (byte_len, effective) = resolve_tagged_code_units(tagged, encoding)?;

    // Empty payloads skip the ptr bounds check — matches the spec's
    // `load_string_from_range` early-return for zero-length strings and
    // lets guests pass a NULL sentinel ptr for the empty string.
    if byte_len == 0 {
        return Ok(String::new());
    }

    // Alignment check per CanonicalABI.md §Loading —
    // `load_string_from_range` traps if
    // `ptr != align_to(ptr, encoding_alignment)`. utf-8 / latin-1 need
    // 1-byte (trivially met); utf-16 needs 2-byte. The `latin1+utf16`
    // case has already been demoted to the concrete branch above via
    // `resolve_tagged_code_units`, so `effective` names the true
    // encoding of the payload we are about to decode.
    let expected_align = load_string_ptr_alignment(effective);
    if expected_align > 1 && !ptr.is_multiple_of(expected_align) {
        return Err(CanonError::MisalignedPointer {
            ptr,
            expected: expected_align,
            operand: load_string_operand_name(effective),
        });
    }

    let payload = read_slice(mem, ptr, byte_len)?;
    decode_bytes(payload, effective)
}

/// Natural alignment required of the string payload `ptr` at load time.
/// Mirrors `encoding_align`'s intent on the store side.
const fn load_string_ptr_alignment(effective: StringEncoding) -> u32 {
    match effective {
        StringEncoding::Utf8 | StringEncoding::Latin1Utf16 => 1,
        StringEncoding::Utf16 => 2,
    }
}

/// Human-readable operand tag used by [`CanonError::MisalignedPointer`]
/// for a string payload with a resolved effective encoding.
const fn load_string_operand_name(effective: StringEncoding) -> &'static str {
    match effective {
        StringEncoding::Utf8 => "utf-8 string payload",
        StringEncoding::Utf16 => "utf-16 string payload",
        StringEncoding::Latin1Utf16 => "latin-1 string payload",
    }
}

/// Store a `string` value into `mem` at `offset`, using `realloc` to
/// allocate the payload buffer.
///
/// SPEC NOTE: §Storing — encodes `s` in the canon-opt encoding, calls
/// `realloc(0, 0, align, payload_len)` to place the payload, writes
/// the payload, then writes `(ptr, tagged_code_units)` at `offset`.
/// For `latin1+utf16` the encoder tries latin1 first and only falls
/// back to utf16-with-tag if any code point is > `0x00FF`.
///
/// # Errors
///
/// - [`CanonError::OutOfBounds`] if the header write or the payload
///   write falls outside `mem`.
/// - [`CanonError::TypeMismatch`] if the encoded payload exceeds
///   [`CANON_ABI_MAX_STRING_BYTES`] — the tagged-code-units word
///   cannot carry a length that large without colliding with
///   [`UTF16_TAG`].
/// - Any error the `realloc` closure returns is propagated.
pub fn store_string(
    mem: &mut [u8],
    realloc: &mut dyn FnMut(u32, u32, u32, u32) -> Result<u32, CanonError>,
    encoding: StringEncoding,
    offset: u32,
    s: &str,
) -> Result<(), CanonError> {
    // Encode into a target-encoding byte buffer.
    let (payload, tagged) = encode_string(s, encoding)?;

    // Empty payloads skip the realloc: use ptr = 0 as a canonical
    // NULL sentinel per the spec's `store_string_dynamic` short-path.
    #[allow(clippy::cast_possible_truncation)]
    let payload_len = payload.len() as u32;
    let ptr = if payload_len == 0 {
        0u32
    } else {
        let align = encoding_align(encoding, tagged);
        realloc(0, 0, align, payload_len)?
    };

    // Write the payload at ptr (if any), then the (ptr, tagged) header
    // at offset. Two disjoint writes into `mem`, sequenced.
    if payload_len != 0 {
        let slot = write_slice(mem, ptr, payload_len)?;
        slot.copy_from_slice(&payload);
    }
    {
        let slot = write_slice(mem, offset, 8)?;
        slot[..4].copy_from_slice(&ptr.to_le_bytes());
        slot[4..].copy_from_slice(&tagged.to_le_bytes());
    }
    Ok(())
}

/// Natural alignment of the encoded payload buffer.
///
/// utf-8 / latin-1 are 1-byte-aligned; utf-16 is 2-byte-aligned. For
/// latin1+utf16 the tag bit decides.
fn encoding_align(encoding: StringEncoding, tagged: u32) -> u32 {
    match encoding {
        StringEncoding::Utf8 => 1,
        StringEncoding::Utf16 => 2,
        StringEncoding::Latin1Utf16 => {
            if tagged & UTF16_TAG == 0 {
                1
            } else {
                2
            }
        }
    }
}

/// Compute `(payload_byte_length, effective_encoding)` from a tagged
/// code-units word.
///
/// SPEC NOTE: matches `CanonicalABI.md` §Loading —
/// `load_string_from_range` — the tag-bit demux for `latin1+utf16`.
fn resolve_tagged_code_units(
    tagged: u32,
    declared: StringEncoding,
) -> Result<(u32, StringEncoding), CanonError> {
    match declared {
        StringEncoding::Utf8 => Ok((tagged, StringEncoding::Utf8)),
        StringEncoding::Utf16 => {
            let byte_len = tagged.checked_mul(2).ok_or(CanonError::TypeMismatch {
                expected: "utf-16 length fits in u32",
                found: "overflow",
            })?;
            Ok((byte_len, StringEncoding::Utf16))
        }
        StringEncoding::Latin1Utf16 => {
            if tagged & UTF16_TAG == 0 {
                // Latin-1 branch: length is the byte count.
                Ok((tagged, StringEncoding::Latin1Utf16))
            } else {
                // UTF-16 branch: strip tag, then 2 bytes per code unit.
                let code_units = tagged ^ UTF16_TAG;
                let byte_len = code_units.checked_mul(2).ok_or(CanonError::TypeMismatch {
                    expected: "utf-16 length fits in u32",
                    found: "overflow",
                })?;
                Ok((byte_len, StringEncoding::Utf16))
            }
        }
    }
}

/// Decode an encoded payload into an owned UTF-8 [`String`].
fn decode_bytes(bytes: &[u8], encoding: StringEncoding) -> Result<String, CanonError> {
    match encoding {
        StringEncoding::Utf8 => core::str::from_utf8(bytes)
            .map(alloc::string::ToString::to_string)
            .map_err(|_| CanonError::TypeMismatch {
                expected: "valid utf-8",
                found: "invalid utf-8",
            }),
        StringEncoding::Utf16 => {
            if !bytes.len().is_multiple_of(2) {
                return Err(CanonError::TypeMismatch {
                    expected: "even byte count for utf-16",
                    found: "odd byte count",
                });
            }
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let mut out = String::with_capacity(units.len());
            for r in core::char::decode_utf16(units) {
                let c =
                    r.map_err(|e| CanonError::InvalidChar(u32::from(e.unpaired_surrogate())))?;
                out.push(c);
            }
            Ok(out)
        }
        StringEncoding::Latin1Utf16 => {
            // At load time, resolve_tagged_code_units has already
            // demoted the "utf-16 branch" of latin1+utf16 to plain
            // Utf16; hitting Latin1Utf16 here means the bit was clear,
            // i.e. the payload is 1-byte-per-code-point latin-1. Every
            // byte 0..=0xFF is a valid Unicode scalar value (surrogates
            // start at 0xD800, well above 0xFF).
            let mut out = String::with_capacity(bytes.len());
            for &b in bytes {
                out.push(char::from(b));
            }
            Ok(out)
        }
    }
}

/// Encode a `&str` into (payload bytes, tagged code-units word) for
/// the target encoding.
fn encode_string(s: &str, encoding: StringEncoding) -> Result<(Vec<u8>, u32), CanonError> {
    match encoding {
        StringEncoding::Utf8 => {
            let bytes = s.as_bytes();
            if bytes.len() as u64 > CANON_ABI_MAX_STRING_BYTES {
                return Err(CanonError::TypeMismatch {
                    expected: "utf-8 length <= MAX_STRING_BYTES",
                    found: "oversized string",
                });
            }
            #[allow(clippy::cast_possible_truncation)]
            let tagged = bytes.len() as u32;
            Ok((bytes.to_vec(), tagged))
        }
        StringEncoding::Utf16 => {
            let units: Vec<u16> = s.encode_utf16().collect();
            let byte_len = units.len().saturating_mul(2);
            if byte_len as u64 > CANON_ABI_MAX_STRING_BYTES {
                return Err(CanonError::TypeMismatch {
                    expected: "utf-16 length <= MAX_STRING_BYTES",
                    found: "oversized string",
                });
            }
            let mut out = Vec::with_capacity(byte_len);
            for u in &units {
                out.extend_from_slice(&u.to_le_bytes());
            }
            #[allow(clippy::cast_possible_truncation)]
            let tagged = units.len() as u32;
            Ok((out, tagged))
        }
        StringEncoding::Latin1Utf16 => {
            // Try latin-1 first: every code point must fit in a u8.
            if s.chars().all(|c| (c as u32) <= 0xFF) {
                let mut out = Vec::with_capacity(s.chars().count());
                for c in s.chars() {
                    #[allow(clippy::cast_possible_truncation)]
                    let b = c as u32 as u8;
                    out.push(b);
                }
                if out.len() as u64 > CANON_ABI_MAX_STRING_BYTES {
                    return Err(CanonError::TypeMismatch {
                        expected: "latin-1 length <= MAX_STRING_BYTES",
                        found: "oversized string",
                    });
                }
                #[allow(clippy::cast_possible_truncation)]
                let tagged = out.len() as u32;
                // Tag bit clear -> latin-1 branch.
                Ok((out, tagged))
            } else {
                let units: Vec<u16> = s.encode_utf16().collect();
                let byte_len = units.len().saturating_mul(2);
                if byte_len as u64 > CANON_ABI_MAX_STRING_BYTES {
                    return Err(CanonError::TypeMismatch {
                        expected: "utf-16 length <= MAX_STRING_BYTES",
                        found: "oversized string",
                    });
                }
                let mut out = Vec::with_capacity(byte_len);
                for u in &units {
                    out.extend_from_slice(&u.to_le_bytes());
                }
                #[allow(clippy::cast_possible_truncation)]
                let tagged = (units.len() as u32) | UTF16_TAG;
                Ok((out, tagged))
            }
        }
    }
}

// ---------------------------------------------------------------------
// List load / store.
// ---------------------------------------------------------------------

/// Load a `list<T>` from `mem` at `offset`.
///
/// Reads `(ptr, count)` at `offset` (8 bytes), then walks each of the
/// `count` elements at `ptr + i * elem_size`, dispatching to
/// `load_elem` for the per-element decode. Element alignment is the
/// caller's responsibility — `load_list` steps in units of `elem_size`
/// and assumes the caller has picked an `elem_size` that is already
/// rounded up to the element's natural alignment (per §Element Size
/// for aggregate element types).
///
/// # Errors
///
/// - [`CanonError::OutOfBounds`] if the header, or the payload region,
///   falls outside `mem`.
/// - [`CanonError::TypeMismatch`] on a `count * elem_size` or
///   `ptr + offset` overflow.
/// - Any error `load_elem` returns is propagated.
pub fn load_list<F>(
    mem: &[u8],
    offset: u32,
    elem_size: u32,
    mut load_elem: F,
) -> Result<Vec<ComponentValue>, CanonError>
where
    F: FnMut(&[u8], u32) -> Result<ComponentValue, CanonError>,
{
    let hdr = read_slice(mem, offset, 8)?;
    let ptr = u32::from_le_bytes(fixed::<4>(&hdr[..4]));
    let count = u32::from_le_bytes(fixed::<4>(&hdr[4..]));

    // Empty list — no payload access, no bounds check needed on ptr.
    if count == 0 {
        return Ok(Vec::new());
    }

    // Bounds-check the whole payload region upfront so a partially-
    // decoded list never surfaces on OOB.
    let total = elem_size
        .checked_mul(count)
        .ok_or(CanonError::TypeMismatch {
            expected: "list payload size fits in u32",
            found: "overflow",
        })?;
    let _ = read_slice(mem, ptr, total)?;

    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let step = i.checked_mul(elem_size).ok_or(CanonError::TypeMismatch {
            expected: "list element offset fits in u32",
            found: "overflow",
        })?;
        let elem_off = ptr.checked_add(step).ok_or(CanonError::TypeMismatch {
            expected: "list element offset fits in u32",
            found: "overflow",
        })?;
        out.push(load_elem(mem, elem_off)?);
    }
    Ok(out)
}

/// Store a `list<T>` into `mem` at `offset`.
///
/// Allocates `items.len() * elem_size` bytes via `realloc` (aligned to
/// `elem_align`), writes each element via `store_elem`, then writes
/// `(ptr, count)` at `offset`. Empty lists skip the realloc and store
/// `ptr = 0`.
///
/// # Errors
///
/// - [`CanonError::OutOfBounds`] on any write beyond `mem`.
/// - [`CanonError::TypeMismatch`] on a `count * elem_size` overflow.
/// - Any error `realloc` or `store_elem` returns is propagated.
pub fn store_list<F>(
    mem: &mut [u8],
    realloc: &mut dyn FnMut(u32, u32, u32, u32) -> Result<u32, CanonError>,
    offset: u32,
    elem_size: u32,
    elem_align: u32,
    items: &[ComponentValue],
    mut store_elem: F,
) -> Result<(), CanonError>
where
    F: FnMut(&mut [u8], u32, &ComponentValue) -> Result<(), CanonError>,
{
    #[allow(clippy::cast_possible_truncation)]
    let count = items.len() as u32;

    // For empty lists, ptr = 0 (spec's `store_list` short-path — the
    // count is zero, no allocation is required).
    let ptr = if count == 0 {
        0u32
    } else {
        let total = elem_size
            .checked_mul(count)
            .ok_or(CanonError::TypeMismatch {
                expected: "list payload size fits in u32",
                found: "overflow",
            })?;
        let ptr = realloc(0, 0, elem_align, total)?;
        for (i, item) in items.iter().enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            let i_u32 = i as u32;
            let step = i_u32
                .checked_mul(elem_size)
                .ok_or(CanonError::TypeMismatch {
                    expected: "list element offset fits in u32",
                    found: "overflow",
                })?;
            let elem_off = ptr.checked_add(step).ok_or(CanonError::TypeMismatch {
                expected: "list element offset fits in u32",
                found: "overflow",
            })?;
            store_elem(mem, elem_off, item)?;
        }
        ptr
    };

    let slot = write_slice(mem, offset, 8)?;
    slot[..4].copy_from_slice(&ptr.to_le_bytes());
    slot[4..].copy_from_slice(&count.to_le_bytes());
    Ok(())
}

// ---------------------------------------------------------------------
// Private helpers — shared across scalar / string / list / aggregate
// paths.
// ---------------------------------------------------------------------

/// Read a slice out of `mem` at `offset` of `need` bytes.
///
/// # Alignment
///
/// This helper does NOT enforce natural alignment — the caller is
/// responsible for that. The typed load helpers ([`load_scalar`],
/// [`load_handle`], the aggregate loaders) `debug_assert!` their
/// caller-supplied offset against the expected alignment before
/// delegating here (M4 review — unaligned reads accepted in
/// `read_slice` / `write_slice`). Debug builds catch canon-opt-time
/// layout math bugs that would otherwise surface as value-round-trip
/// corruption; release builds keep the fast path.
fn read_slice(mem: &[u8], offset: u32, need: u32) -> Result<&[u8], CanonError> {
    let start = usize_from(offset);
    let end = start
        .checked_add(usize_from(need))
        .ok_or(CanonError::OutOfBounds {
            offset,
            need,
            #[allow(clippy::cast_possible_truncation)]
            have: mem.len().min(u32::MAX as usize) as u32,
        })?;
    mem.get(start..end).ok_or(CanonError::OutOfBounds {
        offset,
        need,
        #[allow(clippy::cast_possible_truncation)]
        have: mem.len().min(u32::MAX as usize) as u32,
    })
}

/// Write-side counterpart to [`read_slice`]. Same alignment contract:
/// the caller `debug_assert!`s natural alignment at the typed store
/// layer; this helper only bounds-checks.
fn write_slice(mem: &mut [u8], offset: u32, need: u32) -> Result<&mut [u8], CanonError> {
    let start = usize_from(offset);
    let end = start
        .checked_add(usize_from(need))
        .ok_or_else(|| CanonError::OutOfBounds {
            offset,
            need,
            #[allow(clippy::cast_possible_truncation)]
            have: mem.len().min(u32::MAX as usize) as u32,
        })?;
    let have_u32 = {
        #[allow(clippy::cast_possible_truncation)]
        let h = mem.len().min(u32::MAX as usize) as u32;
        h
    };
    mem.get_mut(start..end).ok_or(CanonError::OutOfBounds {
        offset,
        need,
        have: have_u32,
    })
}

fn copy_into<const N: usize>(
    mem: &mut [u8],
    offset: u32,
    bytes: [u8; N],
) -> Result<(), CanonError> {
    #[allow(clippy::cast_possible_truncation)]
    let n = N as u32;
    let slot = write_slice(mem, offset, n)?;
    // M4 review — natural alignment is a Canonical-ABI invariant on
    // every typed store that reaches this helper (scalars s16..u64,
    // f32/f64, char, resource handles). `N` is exactly the store's
    // natural alignment for those types, so a modulo check catches a
    // layout-math bug before the corrupted bytes ever land in `mem`.
    // Bool / s8 / u8 stores bypass this helper (they use a direct
    // 1-byte `write_slice`), which needs no alignment guard. The
    // check runs AFTER `write_slice` so OOB tests that use unaligned
    // probe offsets still surface a clean `OutOfBounds`.
    debug_assert!(
        offset.is_multiple_of(n),
        "copy_into::<{N}>: unaligned offset {offset}"
    );
    slot.copy_from_slice(&bytes);
    Ok(())
}

fn fixed<const N: usize>(bytes: &[u8]) -> [u8; N] {
    // Precondition: `bytes.len() == N`. Guaranteed by `read_slice`
    // returning exactly `need` bytes.
    debug_assert_eq!(bytes.len(), N);
    let mut out = [0u8; N];
    out.copy_from_slice(&bytes[..N]);
    out
}

#[allow(clippy::cast_possible_truncation)]
fn usize_from(v: u32) -> usize {
    // `u32 → usize` is always widening on 32-bit-and-larger targets,
    // which is every platform this crate cares about.
    v as usize
}
