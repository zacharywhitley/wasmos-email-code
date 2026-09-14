//! Layout math for Component-Model value types.
//!
//! Follows `CanonicalABI.md` §Alignment, §Element Size, §Flattening
//! verbatim. Any deviation is called out with a `SPEC NOTE:` comment.
//!
//! # Scope
//!
//! M3 landed the twelve scalar arms. M4 extends this module with the
//! `string` and `error-context` primitive arms (both stored as a
//! pointer-and-length pair or a single handle, respectively) plus
//! stand-alone helpers for `list<T>`. The remaining aggregate
//! layouts (`record`, `tuple`, `variant`, `option`, `result`,
//! `flags`, `enum`) are computed by walking the caller's own type
//! shape — `record`, `tuple`, `flags`, and `enum` layout is exposed
//! here as callback-shaped helpers that accept pre-computed
//! [`FieldLayout`]s / `n_labels` / `n_cases` rather than a full
//! `DefValType`; this keeps the canonical crate independent of any
//! specific type representation.

use alloc::vec;
use alloc::vec::Vec;

use wasmcm_ir::PrimValType;

use crate::core_ty::CoreFlatType;

/// Maximum number of flat parameters permitted by the Canonical ABI
/// before a function is required to use the memory ("indirect")
/// convention. Matches `MAX_FLAT_PARAMS = 16` in `CanonicalABI.md`.
pub const MAX_FLAT_PARAMS: usize = 16;

/// Maximum number of flat results permitted by the Canonical ABI
/// before a function is required to return via memory. The current
/// spec revision sets this to `1`; historical revisions used `2`.
pub const MAX_FLAT_RESULTS: usize = 1;

/// Maximum size in bytes of a canonical-ABI `string` payload.
///
/// SPEC NOTE: matches the `MAX_STRING_BYTE_LENGTH = (1 << 31) - 1`
/// constant used in `CanonicalABI.md` §Storing (`store_string_dynamic`
/// / `store_string_into_range` trap when the encoded byte length
/// exceeds this value). Chosen so the tagged-code-units word can
/// carry the length as a signed 31-bit integer alongside the
/// latin1/utf16 high-bit tag without ambiguity.
pub const CANON_ABI_MAX_STRING_BYTES: u64 = (1u64 << 31) - 1;

/// Alignment in bytes of a Component-Model *primitive* type in linear
/// memory.
///
/// SPEC NOTE: `char` is a `u32` in memory per §Alignment, hence align
/// 4. `bool` is stored as one byte, hence align 1. `string` alignment
/// is 4 (aligned pair of `u32`s on the wire); `error-context`
/// alignment is 4 (single `u32` handle).
#[must_use]
// Arms for `string` and `error-context` share the same integer body
// as the 4-byte scalar arm but stay separate for spec-note clarity.
#[allow(clippy::match_same_arms)]
pub fn alignment(t: &PrimValType) -> u32 {
    match t {
        PrimValType::Bool | PrimValType::S8 | PrimValType::U8 => 1,
        PrimValType::S16 | PrimValType::U16 => 2,
        PrimValType::S32
        | PrimValType::U32
        | PrimValType::F32
        | PrimValType::Char
        | PrimValType::String
        | PrimValType::ErrorContext => 4,
        PrimValType::S64 | PrimValType::U64 | PrimValType::F64 => 8,
    }
}

/// Size in bytes of a Component-Model *primitive* type in linear
/// memory.
///
/// SPEC NOTE: `string` occupies 8 bytes on the wire — a `(u32 ptr,
/// u32 tagged_code_units)` pair — per §Element Size. `error-context`
/// occupies 4 bytes, a single `u32` handle.
#[must_use]
// Arms for `string` (8) and `error-context` (4) share integer bodies
// with the scalar arms but stay separate for spec-note clarity.
#[allow(clippy::match_same_arms)]
pub fn size_of(t: &PrimValType) -> u32 {
    match t {
        PrimValType::Bool | PrimValType::S8 | PrimValType::U8 => 1,
        PrimValType::S16 | PrimValType::U16 => 2,
        PrimValType::S32 | PrimValType::U32 | PrimValType::F32 | PrimValType::Char => 4,
        PrimValType::S64 | PrimValType::U64 | PrimValType::F64 => 8,
        // (ptr, code-units-or-bytes) pair — two `u32`s.
        PrimValType::String => 8,
        // Single `u32` handle.
        PrimValType::ErrorContext => 4,
    }
}

/// Flatten a Component-Model *primitive* type into its Canonical-ABI
/// flat core-type sequence.
///
/// Scalars flatten to exactly one slot each. `string` flattens to
/// `[I32, I32]` (the ptr + tagged-code-units pair). `error-context`
/// flattens to `[I32]` (the handle). `Vec<CoreFlatType>` leaves room
/// for aggregate types whose flat sequences are longer.
///
/// SPEC NOTE: `char` flattens to `i32` per §Flattening.
#[must_use]
// The `error-context` arm shares its `[I32]` body with the scalar
// arms but stays separate for spec-note clarity.
#[allow(clippy::match_same_arms)]
pub fn flatten(t: &PrimValType) -> Vec<CoreFlatType> {
    match t {
        PrimValType::Bool
        | PrimValType::S8
        | PrimValType::U8
        | PrimValType::S16
        | PrimValType::U16
        | PrimValType::S32
        | PrimValType::U32
        | PrimValType::Char => vec![CoreFlatType::I32],
        PrimValType::S64 | PrimValType::U64 => vec![CoreFlatType::I64],
        PrimValType::F32 => vec![CoreFlatType::F32],
        PrimValType::F64 => vec![CoreFlatType::F64],
        // `string` flat form: `(ptr, tagged_code_units)` — both i32.
        PrimValType::String => vec![CoreFlatType::I32, CoreFlatType::I32],
        // `error-context` flat form: single i32 handle.
        PrimValType::ErrorContext => vec![CoreFlatType::I32],
    }
}

/// Size in bytes of a `list<T>` in linear memory.
///
/// SPEC NOTE: always 8 bytes — a `(u32 ptr, u32 count)` pair. The
/// element type's `size` / `alignment` govern the *out-of-line*
/// element buffer, not the in-line list header — hence the
/// intentional `_elem_size` / `_elem_align` non-use here. They are
/// kept on the signature so callers computing aggregate layouts have
/// a place to route them (and so tests document the calling
/// convention).
#[must_use]
pub const fn size_of_list(_elem_size: u32, _elem_align: u32) -> u32 {
    8
}

/// Alignment in bytes of a `list<T>` in linear memory.
///
/// SPEC NOTE: always 4 — the header is a pair of naturally-aligned
/// `u32`s.
#[must_use]
pub const fn alignment_list() -> u32 {
    4
}

/// Flatten a `list<T>` into its Canonical-ABI flat core-type sequence.
///
/// SPEC NOTE: always `[I32, I32]` — the ptr and count of the list's
/// out-of-line element buffer. The element type does not appear on
/// the flat wire.
#[must_use]
pub fn flatten_list() -> Vec<CoreFlatType> {
    vec![CoreFlatType::I32, CoreFlatType::I32]
}

/// Round `offset` up to the next multiple of `align`.
///
/// `align` MUST be a power of two. Debug builds assert this; release
/// builds saturate on overflow instead of wrapping — an offset near
/// `u32::MAX` that would spill past `u32::MAX` after rounding is
/// clamped to `u32::MAX` so downstream `align_up` checks see the
/// saturated value rather than a wrapped-to-zero result (M3 review
/// P0 #1).
///
/// SPEC NOTE: `CanonicalABI.md`'s `align_to` helper is defined over
/// mathematical integers, so overflow is not addressed there. The
/// spec-legal input range is any offset that keeps the resulting
/// aggregate's total size within `u32`; a saturating result on
/// pathological inputs still lets any subsequent bounds check refuse
/// cleanly (a saturated offset never fits in guest memory).
#[must_use]
pub fn align_up(offset: u32, align: u32) -> u32 {
    debug_assert!(
        align > 0 && align.is_power_of_two(),
        "align must be a power of two"
    );
    // SPEC NOTE: matches the `align_to` helper in CanonicalABI.md,
    // with `checked_add` guarding against `u32`-wraparound on
    // hostile inputs. On overflow we saturate to `u32::MAX` — the
    // invariant `align_up(x, a) >= x` is preserved, and any downstream
    // bounds check refuses cleanly (a `u32::MAX` offset never fits in
    // guest memory). `align - 1` cannot underflow because the
    // debug_assert above requires `align > 0`.
    match offset.checked_add(align - 1) {
        Some(sum) => sum & !(align - 1),
        None => u32::MAX,
    }
}

// ---------------------------------------------------------------------
// Aggregate layout: record / tuple / flags / enum.
//
// These accept pre-computed per-member descriptors rather than a
// canonical `Type` enum. Callers walking a recursive type shape resolve
// each member with `alignment` + `size_of` (for scalar leaves), with
// `alignment_list` + `size_of_list` (for list members), or with a
// recursive call to `alignment_of_record` / `size_of_record` (for
// aggregate members) and then pass the resulting [`FieldLayout`] slice
// down. This is the callback pattern from the M4 task brief.
// ---------------------------------------------------------------------

/// Per-field / per-element layout descriptor.
///
/// Aggregate layout algorithms consume this pre-computed pair so the
/// canonical crate does not need to know the specific type
/// representation the caller uses.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct FieldLayout {
    /// The member's natural alignment in bytes. MUST be a power of two.
    pub align: u32,
    /// The member's element-size in bytes (post-alignment padding is
    /// not baked in here — the enclosing aggregate handles that).
    pub size: u32,
}

impl FieldLayout {
    /// Construct a [`FieldLayout`] from its alignment and size.
    #[must_use]
    pub const fn new(align: u32, size: u32) -> Self {
        Self { align, size }
    }

    /// Convenience: build a layout from a scalar primitive type.
    #[must_use]
    pub fn from_prim(t: &PrimValType) -> Self {
        Self {
            align: alignment(t),
            size: size_of(t),
        }
    }
}

/// Compute the alignment of a `record` type given its fields' layouts.
///
/// SPEC NOTE: §Alignment — `alignment(record) = max(alignment(field)
/// for field in record.fields)`, with an alignment of 1 for the empty
/// record. Validators reject empty records; we tolerate the case to
/// keep the function total.
#[must_use]
pub fn alignment_of_record(fields: &[FieldLayout]) -> u32 {
    fields.iter().map(|f| f.align).max().unwrap_or(1)
}

/// Compute the size of a `record` type given its fields' layouts.
///
/// SPEC NOTE: §Element Size performs
/// ```text
/// s = 0
/// for f in fields:
///     s = align_to(s, alignment(f))
///     s += size_of(f)
/// return align_to(s, alignment(record))
/// ```
///
/// Empty records return 0 without panicking. `saturating_add` on the
/// offset accumulator is defensive against pathological aggregate
/// shapes; a well-formed component never overflows u32 here.
#[must_use]
pub fn size_of_record(fields: &[FieldLayout]) -> u32 {
    if fields.is_empty() {
        return 0;
    }
    let mut offset: u32 = 0;
    for f in fields {
        offset = align_up(offset, f.align);
        offset = offset.saturating_add(f.size);
    }
    let record_align = alignment_of_record(fields);
    align_up(offset, record_align)
}

/// Flatten a `record` type by concatenating each field's flat types
/// in declaration order.
///
/// SPEC NOTE: §Flattening — `flat_types(record) =
/// concat(flat_types(f) for f in fields)`.
#[must_use]
pub fn flatten_record<'a, I>(field_flats: I) -> Vec<CoreFlatType>
where
    I: IntoIterator<Item = &'a [CoreFlatType]>,
{
    let mut out = Vec::new();
    for slice in field_flats {
        out.extend_from_slice(slice);
    }
    out
}

/// Compute the alignment of a `tuple` type given its elements' layouts.
///
/// Identical to `alignment_of_record`.
#[must_use]
pub fn alignment_of_tuple(elements: &[FieldLayout]) -> u32 {
    alignment_of_record(elements)
}

/// Compute the size of a `tuple` type given its elements' layouts.
///
/// Identical to `size_of_record`.
#[must_use]
pub fn size_of_tuple(elements: &[FieldLayout]) -> u32 {
    size_of_record(elements)
}

/// Flatten a `tuple` type. Identical to `flatten_record`.
#[must_use]
pub fn flatten_tuple<'a, I>(element_flats: I) -> Vec<CoreFlatType>
where
    I: IntoIterator<Item = &'a [CoreFlatType]>,
{
    flatten_record(element_flats)
}

/// Number of `i32` slots that `flags(N)` packs into on the flat wire.
///
/// `ceil(N / 32)`, with `N == 0` mapping to zero slots.
#[must_use]
pub const fn num_i32_flags(n_labels: u32) -> u32 {
    n_labels.div_ceil(32)
}

/// Compute the alignment of a `flags` type with `n_labels` labels.
///
/// SPEC NOTE: §Alignment — `alignment(flags(N)) = 1 if N <= 8, 2 if
/// N <= 16, else 4`. The `else 4` bucket covers every `N >= 17`
/// (including `N > 32`, whose in-memory rep is multiple i32 slots).
#[must_use]
pub const fn alignment_of_flags(n_labels: u32) -> u32 {
    if n_labels <= 8 {
        1
    } else if n_labels <= 16 {
        2
    } else {
        4
    }
}

/// Compute the size of a `flags` type with `n_labels` labels.
///
/// SPEC NOTE: §Element Size —
/// ```text
/// size(flags(N)) = 0                if N == 0
///                = 1                if N <=  8
///                = 2                if N <= 16
///                = 4 * ceil(N / 32) otherwise
/// ```
///
/// `N == 0` is validator-rejected but we return 0 rather than
/// panicking to keep the function total.
#[must_use]
pub const fn size_of_flags(n_labels: u32) -> u32 {
    if n_labels == 0 {
        0
    } else if n_labels <= 8 {
        1
    } else if n_labels <= 16 {
        2
    } else {
        4 * num_i32_flags(n_labels)
    }
}

/// Flatten a `flags` type with `n_labels` labels.
///
/// SPEC NOTE: §Flattening — `flat_types(flags(N)) = ['i32'] *
/// ceil(N / 32)`. `N == 0` returns an empty vector; validators reject
/// empty flags in practice.
#[must_use]
pub fn flatten_flags(n_labels: u32) -> Vec<CoreFlatType> {
    let count = num_i32_flags(n_labels) as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(CoreFlatType::I32);
    }
    out
}

/// Discriminant width of an enum / variant with `n_cases` cases.
///
/// SPEC NOTE: §Element Size —
/// ```text
/// discriminant_size(N) = 1 if N <=   256
///                      = 2 if N <= 65536
///                      = 4 otherwise
/// ```
///
/// `N == 0` is validator-rejected; we return 1 (the smallest bucket)
/// to keep the function total.
#[must_use]
pub const fn discriminant_size(n_cases: u32) -> u32 {
    if n_cases <= 256 {
        1
    } else if n_cases <= 65_536 {
        2
    } else {
        4
    }
}

/// Compute the alignment of an `enum` type with `n_cases` cases.
///
/// SPEC NOTE: §Alignment — an enum reduces to a variant whose cases
/// all have no payload, so alignment collapses to
/// `discriminant_size(n_cases)`.
#[must_use]
pub const fn alignment_of_enum(n_cases: u32) -> u32 {
    discriminant_size(n_cases)
}

/// Compute the size of an `enum` type with `n_cases` cases.
///
/// SPEC NOTE: §Element Size — an enum reduces to a variant whose cases
/// all have `size_of(case.t) == 0`, so the total size collapses to
/// `discriminant_size(n_cases)`.
#[must_use]
pub const fn size_of_enum(n_cases: u32) -> u32 {
    discriminant_size(n_cases)
}

/// Flatten an `enum` type with `n_cases` cases.
///
/// SPEC NOTE: §Flattening — the discriminant lifts as `i32`
/// unconditionally, regardless of its in-memory width.
#[must_use]
pub fn flatten_enum(_n_cases: u32) -> Vec<CoreFlatType> {
    vec![CoreFlatType::I32]
}

// ---------------------------------------------------------------------
// Aggregate layout: variant / option / result.
//
// Per §Despecialization, `option<T>` reduces to `variant { none,
// some(T) }` and `result<T, E>` to `variant { ok(T)?, err(E)? }`;
// `enum` reduces to a variant whose cases all have `None` payload. The
// variant layout is the substrate — the option / result helpers below
// are thin adapters.
//
// Callers pass a `payloads: &[Option<FieldLayout>]` slice — one entry
// per case, `None` for payload-less cases — mirroring the callback
// pattern the record / tuple helpers use.
// ---------------------------------------------------------------------

/// Maximum alignment of any payload in a variant's case list.
///
/// SPEC NOTE: §Alignment — `max_alignment_of_payloads(cases) =
/// max(alignment(c.t) for c in cases if c.t is not None, default = 1)`.
/// A variant whose cases all have no payload collapses to the
/// discriminant-only enum shape, which is handled by
/// [`alignment_of_enum`].
#[must_use]
pub fn max_alignment_of_payloads(payloads: &[Option<FieldLayout>]) -> u32 {
    payloads
        .iter()
        .filter_map(|p| p.map(|f| f.align))
        .max()
        .unwrap_or(1)
}

/// Compute the alignment of a `variant` type.
///
/// SPEC NOTE: §Alignment — `alignment(variant) =
/// max(alignment(discriminant_int), max_alignment_of_payloads(cases))`.
/// The discriminant int alignment equals its size — 1 / 2 / 4 for the
/// respective case-count buckets.
#[must_use]
pub fn alignment_of_variant(payloads: &[Option<FieldLayout>]) -> u32 {
    #[allow(clippy::cast_possible_truncation)]
    let n_cases = payloads.len() as u32;
    let disc_align = discriminant_size(n_cases);
    let payload_align = max_alignment_of_payloads(payloads);
    core::cmp::max(disc_align, payload_align)
}

/// Compute the size of a `variant` type.
///
/// SPEC NOTE: §Element Size —
/// ```text
/// s  = discriminant_size(n_cases)
/// s  = align_to(s, max_alignment_of_payloads(cases))
/// cs = max(size_of(c.t) for c in cases if c.t is not None, default 0)
/// return align_to(s + cs, alignment(variant))
/// ```
///
/// A variant whose cases all have no payload collapses to the
/// discriminant-only enum shape, which agrees with
/// [`size_of_enum`] for the same `n_cases`.
#[must_use]
pub fn size_of_variant(payloads: &[Option<FieldLayout>]) -> u32 {
    #[allow(clippy::cast_possible_truncation)]
    let n_cases = payloads.len() as u32;
    let disc_size = discriminant_size(n_cases);
    let payload_align = max_alignment_of_payloads(payloads);
    let post_disc_offset = align_up(disc_size, payload_align);
    let max_payload_size: u32 = payloads
        .iter()
        .filter_map(|p| p.map(|f| f.size))
        .max()
        .unwrap_or(0);
    let variant_align = alignment_of_variant(payloads);
    align_up(
        post_disc_offset.saturating_add(max_payload_size),
        variant_align,
    )
}

/// The offset at which a variant's payload starts, relative to the
/// variant's own base offset.
///
/// SPEC NOTE: §Element Size / §Loading — the payload starts at
/// `align_to(discriminant_size, max_alignment_of_payloads(cases))`.
/// Exposed publicly so `load_variant` / `store_variant` in
/// [`crate::mem`] can compute the payload address without re-deriving
/// the math.
#[must_use]
pub fn variant_payload_offset(payloads: &[Option<FieldLayout>]) -> u32 {
    #[allow(clippy::cast_possible_truncation)]
    let n_cases = payloads.len() as u32;
    let disc_size = discriminant_size(n_cases);
    let payload_align = max_alignment_of_payloads(payloads);
    align_up(disc_size, payload_align)
}

/// Join two flat core-slot types per `CanonicalABI.md` §Flattening
/// (`join`).
///
/// The full rule:
/// - identical types collapse to themselves
/// - `{i32, f32}` — both 4-byte slots — collapses to `i32`
///   (int-reinterpret is lossless for both directions)
/// - every other mixed pair widens to `i64` — the 8-byte slot can hold
///   any 4-byte or 8-byte flat value with an appropriate reinterpret
///
/// The one-argument `None` case ("only one side has a slot at this
/// position") is handled by the caller: the shorter case simply does
/// not contribute to the flat position, so the existing type wins.
#[must_use]
// Spec-note clarity: keep the `(I32, I32) -> I32` and `(F32, F32) -> F32`
// arms explicit even though they collapse under
// `if a == b { return a; }` — matching the spec's `if a == b: return a`
// case ordering makes the intent obvious. Same rationale for keeping
// `(I32, F32) | (F32, I32) -> I32` above the wildcard arm.
#[allow(clippy::match_same_arms)]
pub const fn join_types(a: CoreFlatType, b: CoreFlatType) -> CoreFlatType {
    // `matches!` alone would be cleaner but `const fn` restrictions in
    // MSRV make an explicit `match` more portable.
    match (a, b) {
        (CoreFlatType::I32, CoreFlatType::I32) => CoreFlatType::I32,
        (CoreFlatType::I64, CoreFlatType::I64) => CoreFlatType::I64,
        (CoreFlatType::F32, CoreFlatType::F32) => CoreFlatType::F32,
        (CoreFlatType::F64, CoreFlatType::F64) => CoreFlatType::F64,
        // Both 4-byte int-or-float slots: collapse to i32.
        (CoreFlatType::I32, CoreFlatType::F32) | (CoreFlatType::F32, CoreFlatType::I32) => {
            CoreFlatType::I32
        }
        // Every other mixed pair widens to i64.
        _ => CoreFlatType::I64,
    }
}

/// Flatten a `variant` type per `CanonicalABI.md` §Flattening.
///
/// SPEC NOTE: the flat form is `['i32']` (the discriminant slot) plus
/// the *join* of every payload's flat sequence:
/// ```text
/// flat = []
/// for c in cases:
///     if c.t is None: continue
///     for i, ft in enumerate(flatten(c.t)):
///         if i < len(flat): flat[i] = join(flat[i], ft)
///         else:             flat.append(ft)
/// return ['i32'] + flat
/// ```
///
/// `case_flats` supplies each case's flat-type sequence, or `None` for
/// payload-less cases. The returned vector always starts with `I32`
/// (the discriminant) and grows to the maximum flat-length across all
/// cases; positions where only one case contributes preserve that
/// case's flat type verbatim.
#[must_use]
pub fn flatten_variant(case_flats: &[Option<&[CoreFlatType]>]) -> Vec<CoreFlatType> {
    let mut flat: Vec<CoreFlatType> = Vec::new();
    for case_flat in case_flats.iter().flatten() {
        for (i, ft) in case_flat.iter().enumerate() {
            if i < flat.len() {
                flat[i] = join_types(flat[i], *ft);
            } else {
                flat.push(*ft);
            }
        }
    }
    let mut out = Vec::with_capacity(flat.len() + 1);
    out.push(CoreFlatType::I32);
    out.extend_from_slice(&flat);
    out
}
