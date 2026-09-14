//! Per-param plan classifier for the fused lift emitter.
//!
//! Extracted from `lib.rs` as part of the M10 R4 file-split refactor
//! — no behavioural change. `FusedParamPlan` and `CopyPlan` are
//! exposed at `pub(crate)` because the fused code-section emitter in
//! `emit_fused` consumes them; the small type-classification helpers
//! stay private to this module.

use wasmcm_canonical::{alignment, size_of, StringEncoding};
use wasmcm_ir::{DefValType, PrimValType, ValType};

use crate::error::GenError;
use crate::flatten::flatten_val_type;
use crate::resolver::TypeResolver;

/// Per-param strategy the fused emitter uses.
///
/// Every `Copy(_)` variant emits the same skeleton — derive `byte_len`
/// and `align` from the two-slot `(src_ptr, second_slot)` wire,
/// `realloc(0, 0, align, byte_len) -> tgt_ptr`, `memory.copy` from
/// `src_mem` to `tgt_mem`, and stage `(tgt_ptr, second_slot)` for the
/// target call. Only the `byte_len` / `align` derivation differs
/// between the variants.
#[derive(Debug, Clone, Copy)]
pub(crate) enum FusedParamPlan {
    /// Scalar / plain aggregate — flat-passthrough. No memory ops
    /// emitted for this param.
    Passthrough { flat_slots: u32 },
    /// One of the memory-copy shapes.
    Copy(CopyPlan),
}

/// The `byte_len` / `align` derivation used inside a `Copy`.
#[derive(Debug, Clone, Copy)]
pub(crate) enum CopyPlan {
    /// `list<u8>` or utf-8 `string`: the second flat slot IS the
    /// byte length; `align = 1`. R4.1's original landing surface.
    Bytes,
    /// utf-16 `string`: the second flat slot is a code-unit count;
    /// `byte_len = code_units * 2`, `align = 2`. Passed verbatim to
    /// the target (the target sees the code-unit count, not the
    /// byte length). Landed in R4.2.
    Utf16,
    /// `latin1+utf16` `string`: the second flat slot is a tagged
    /// code-units word (bit-31 = 1 -> utf-16 branch, else latin-1).
    /// `align` and `byte_len` are derived at runtime via
    /// branch-free arithmetic (`shift = tagged >> 31`;
    /// `align = 1 << shift`; `code_units = tagged & 0x7FFF_FFFF`;
    /// `byte_len = code_units << shift`). The tagged word passes
    /// through to the target unchanged so the target sees the same
    /// tag bit it received. Landed in R4.2.
    Latin1Utf16,
    /// `list<T>` for a trivially-copyable `T` (scalar prim other
    /// than string / error-context): the second flat slot is the
    /// element count; `byte_len = count * elem_size`, `align =
    /// elem_align`. Landed in R4.2.
    ///
    /// Element types that themselves carry out-of-line data
    /// (`list<string>`, `list<list<_>>`, `list<own<_>>`, or lists
    /// of aggregates containing any of those) stay
    /// `TODO(M10 R4.N)` — a per-element marshal loop is needed to
    /// copy the sub-payloads and (for `own`) remap resource-handle
    /// indices, neither of which a bulk `memory.copy` covers.
    List { elem_size: u32, elem_align: u32 },
    /// `list<string>` with `StringEncoding::Utf8` — R4.N holdout 2's
    /// landing shape. Each header row is `[i32 sub_ptr, i32
    /// byte_len]` (8 bytes, align 4); the emitter walks the header
    /// buffer in `src_mem`, for each row calls
    /// `tgt_realloc(0, 0, 1, byte_len)` to allocate the sub-payload
    /// in `tgt_mem`, `memory.copy`s the sub-payload bytes, and writes
    /// the target-side row `[tgt_sub_ptr, byte_len]` into the target
    /// header buffer. The outer header buffer itself is allocated via
    /// `tgt_realloc(0, 0, 4, count * 8)` before the loop.
    ///
    /// The non-utf-8 encodings (`Utf16`, `Latin1Utf16`) stay
    /// [M10 R4.N-holdout] — the per-element `byte_len` derivation
    /// differs (utf-16 shifts, tag-bit demux) and the write-back of
    /// the header row would need to preserve the tag bit, which adds
    /// enough shape to warrant its own round.
    ///
    /// [M10 R4.N-holdout]: ../../../docs/decisions/ADR-004-adapter-emission-strategy.md
    ListString,
}

pub(crate) fn classify_fused_param(
    ty: &ValType,
    resolver: &dyn TypeResolver,
    string_encoding: StringEncoding,
) -> Result<FusedParamPlan, GenError> {
    // Reject the deferred value families up front — same shape as
    // the R1 path so callers get identical error surfaces on the
    // deferred arms.
    let flat = flatten_val_type(ty, resolver)?;
    #[allow(clippy::cast_possible_truncation)]
    let flat_slots = flat.len() as u32;

    if is_string_prim(ty, resolver) {
        return Ok(FusedParamPlan::Copy(match string_encoding {
            StringEncoding::Utf8 => CopyPlan::Bytes,
            StringEncoding::Utf16 => CopyPlan::Utf16,
            StringEncoding::Latin1Utf16 => CopyPlan::Latin1Utf16,
        }));
    }
    if let Some(elem_ty) = list_element_type(ty, resolver) {
        // Element classification order matters — check the covered
        // out-of-line shape (`list<string>` under utf-8) BEFORE the
        // trivially-copyable-layout fallthrough, since strings do
        // not satisfy `trivially_copyable_layout`.
        if is_string_prim(elem_ty, resolver) {
            return match string_encoding {
                StringEncoding::Utf8 => Ok(FusedParamPlan::Copy(CopyPlan::ListString)),
                StringEncoding::Utf16 | StringEncoding::Latin1Utf16 => {
                    Err(GenError::MemoryModeNotYetImplemented {
                        reason: "TODO(M10 R4.N-holdout): list<string> for utf-16 / \
                                 latin1+utf16 encodings needs per-element byte_len \
                                 derivation matching the top-level Utf16 / Latin1Utf16 \
                                 arithmetic + tag-bit-preserving header write-back; \
                                 only utf-8 list<string> is landed in the R4.N \
                                 per-element loop",
                    })
                }
            };
        }
        // list<list<_>> — sub-heldout with a specific reason. The
        // header row would be `[i32 sub_ptr, i32 sub_count]` (same
        // shape as list<string>), but the per-row inner-list copy
        // needs the same emission machinery recursively, which the
        // current single-pass emitter does not expose.
        if list_element_type(elem_ty, resolver).is_some() {
            return Err(GenError::MemoryModeNotYetImplemented {
                reason: "TODO(M10 R4.N-holdout): list<list<T>> needs a recursive per-element \
                         marshal loop — each row is [i32 sub_ptr, i32 sub_count] with the \
                         sub-list itself carrying an out-of-line element buffer. The R4.N \
                         emitter lands the flat and list<string> loops but not recursive \
                         invocation; extending it means letting the emitter reference-emit \
                         its own inner loop per element type",
            });
        }
        // list<own<T>> / list<borrow<T>> — sub-heldout with a
        // specific reason. Each header row is a single `i32` handle
        // in the *source* instance's resource table. The per-element
        // loop needs to mint a fresh handle in the *target*
        // instance's table (or forward a `borrow`) — which is a
        // runtime-side operation with no core-wasm equivalent, so
        // the adapter would need a new imported "handle_remap"
        // primitive the runtime does not yet expose.
        if is_handle_element(elem_ty, resolver) {
            return Err(GenError::MemoryModeNotYetImplemented {
                reason: "TODO(M10 R4.N-holdout): list<own<T>> / list<borrow<T>> needs a \
                         host-side `handle_remap(src_handle) -> tgt_handle` primitive that \
                         mints a fresh entry in the target instance's resource table — \
                         no core-wasm memory op covers this. Land the runtime-side \
                         handle-remap import first, then wire a per-element loop that \
                         reads src_handle, calls the import, and writes tgt_handle",
            });
        }
        // `list<u8>` collapses to the R4.1 `Bytes` shape (elem_size
        // = elem_align = 1) — same encoded skeleton as utf-8 string.
        // Every other trivially-copyable element type resolves to
        // its natural (size, align) pair and goes through the
        // `CopyPlan::List` arm (same skeleton, non-unit
        // elem_size / elem_align).
        return match trivially_copyable_layout(elem_ty, resolver) {
            Some((1, 1)) => Ok(FusedParamPlan::Copy(CopyPlan::Bytes)),
            Some((elem_size, elem_align)) => Ok(FusedParamPlan::Copy(CopyPlan::List {
                elem_size,
                elem_align,
            })),
            None => Err(GenError::MemoryModeNotYetImplemented {
                reason: "TODO(M10 R4.N-holdout): fused-mode list<T> for a T that carries \
                         out-of-line data (record / tuple / variant of payload-bearing \
                         leaves) needs a per-element marshal loop specialised to T's \
                         layout; R4.N lands the list<string> subcase only",
            }),
        };
    }
    Ok(FusedParamPlan::Passthrough { flat_slots })
}

/// If `ty` names a `list<T>`, return `T`. `None` for every other
/// shape (scalars, non-list aggregates, unresolved refs).
fn list_element_type<'a>(ty: &ValType, resolver: &'a dyn TypeResolver) -> Option<&'a ValType> {
    let ValType::Ref(idx) = ty else { return None };
    let def = resolver.resolve(*idx)?;
    let DefValType::List(elem) = def else {
        return None;
    };
    Some(elem.as_ref())
}

/// Layout pair `(size, align)` for a value type whose in-memory
/// representation is a bulk-copyable byte range — no out-of-line
/// payloads, no resource-handle indices needing remap.
///
/// R4.2 covers the scalar-prim leaves. Aggregates (records / tuples
/// of trivially-copyable leaves) would extend this cleanly by
/// recursing through the type table and consulting
/// `wasmcm_canonical::size_of_record` /
/// `wasmcm_canonical::alignment_of_record`; that expansion stays
/// R4.N because it needs additional resolver walks the current
/// classifier does not exercise.
fn trivially_copyable_layout(ty: &ValType, resolver: &dyn TypeResolver) -> Option<(u32, u32)> {
    match ty {
        ValType::Prim(p) => trivially_copyable_prim(*p),
        // A `ValType::Ref` that resolves to a `DefValType::Prim` — the
        // canonical form of a user-defined type-alias `type X = u32`
        // — should behave identically to the bare prim, so unwrap
        // one level of type alias.
        ValType::Ref(idx) => match resolver.resolve(*idx)? {
            DefValType::Prim(p) => trivially_copyable_prim(*p),
            _ => None,
        },
    }
}

fn trivially_copyable_prim(p: PrimValType) -> Option<(u32, u32)> {
    match p {
        PrimValType::String | PrimValType::ErrorContext => None,
        _ => Some((size_of(&p), alignment(&p))),
    }
}

/// `true` for a value type that resolves to a `DefValType::Own(_)`
/// or `DefValType::Borrow(_)` — the two resource-handle shapes.
/// Used by [`classify_fused_param`] to sub-hold-out `list<own<T>>`
/// / `list<borrow<T>>` with a specific reason.
fn is_handle_element(ty: &ValType, resolver: &dyn TypeResolver) -> bool {
    let ValType::Ref(idx) = ty else { return false };
    matches!(
        resolver.resolve(*idx),
        Some(DefValType::Own(_) | DefValType::Borrow(_))
    )
}

fn is_string_prim(ty: &ValType, resolver: &dyn TypeResolver) -> bool {
    match ty {
        ValType::Prim(PrimValType::String) => true,
        ValType::Prim(_) => false,
        ValType::Ref(idx) => matches!(
            resolver.resolve(*idx),
            Some(DefValType::Prim(PrimValType::String))
        ),
    }
}
