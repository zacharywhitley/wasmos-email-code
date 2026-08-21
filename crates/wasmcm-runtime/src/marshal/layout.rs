//! Outer type walker — size / alignment / flatten for `ValType` and
//! `TypeDef`, using the enclosing component's type space.
//!
//! Extracted from `marshal/mod.rs` per the marshal.rs split plan
//! (2/7). Cluster boundary matches the source's own `// --- Type
//! walker` section header. See sibling `layout_local.rs` for the
//! Wall 12 interface-local mirror.
//!
//! Exposed via `crate::marshal::{size_of_vt, align_of_vt, flatten_vt}`
//! (re-exported from mod.rs; unchanged for callers).

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;

use wasmcm_canonical::{
    align_up, alignment, alignment_list, alignment_of_enum, alignment_of_flags,
    alignment_of_record, alignment_of_tuple, alignment_of_variant, discriminant_size,
    flatten, flatten_enum, flatten_flags, flatten_list, flatten_record, flatten_tuple,
    flatten_variant, size_of, size_of_enum, size_of_flags, size_of_list, size_of_record,
    size_of_tuple, size_of_variant, CoreFlatType, FieldLayout,
};
use wasmcm_ir::{
    Component, DefValType, PrimValType, RecordField, TypeDef, TypeIdx, ValType,
    VariantCase,
};

use crate::RuntimeError;

use super::holdout3::{
    depth_error, recursion_error, resolve_local_or_outer,
    FLATTEN_RECURSION_DEPTH_CAP, RefScope, RefVisited,
};
use super::layout_local::def_kind_str;
use super::{
    flatten_vt_local,
};

// -----------------------------------------------------------------------------
// Type walker.
//
// Recursively resolves size / alignment / flat-type sequence for a
// component-level ValType by chasing `TypeIdx` references through
// `component.types`. Aggregate arms outside the M4 scope surface as
// `RuntimeError::Unsupported` with a diagnostic naming the offending
// arm.
// -----------------------------------------------------------------------------

/// Compute the canonical-ABI size of a value type.
pub(crate) fn size_of_vt(component: &Component, vt: &ValType) -> Result<u32, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    size_of_vt_guarded(component, vt, &mut visited)
}

pub(super) fn size_of_vt_guarded(
    component: &Component,
    vt: &ValType,
    visited: &mut RefVisited,
) -> Result<u32, RuntimeError> {
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match vt {
        ValType::Prim(p) => Ok(size_of(p)),
        ValType::Ref(idx) => {
            // Resource-typed refs (Defined or SubResource, possibly via
            // Alias/Import) are handle-shaped u32s. Match the own/borrow
            // 4-byte size without needing them to resolve as DefValType.
            if crate::resolve_resource_slot(component, *idx).is_some() {
                return Ok(4);
            }
            // FU-3: mirror `flatten_vt_local_guarded` — insert before
            // descending so a cross-scope projection that loops back
            // through the same alias surfaces `recursion_error` instead
            // of blowing the wasm stack. Layout walkers were previously
            // unguarded; the value walkers bound recursion via the
            // ComponentValue shape, but a bind-time size/align probe
            // over a canon-lift with a self-referential aggregate
            // (variant→record→variant chain projected through outer
            // aliases) would recurse to death here.
            if !visited.insert((RefScope::Outer, idx.0)) {
                return Err(recursion_error(*idx));
            }
            let result = size_of_def_guarded(component, resolve_def(component, vt)?, visited);
            visited.remove(&(RefScope::Outer, idx.0));
            result
        }
    }
}

/// Compute the canonical-ABI alignment of a value type.
pub(crate) fn align_of_vt(component: &Component, vt: &ValType) -> Result<u32, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    align_of_vt_guarded(component, vt, &mut visited)
}

pub(super) fn align_of_vt_guarded(
    component: &Component,
    vt: &ValType,
    visited: &mut RefVisited,
) -> Result<u32, RuntimeError> {
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match vt {
        ValType::Prim(p) => Ok(alignment(p)),
        ValType::Ref(idx) => {
            if crate::resolve_resource_slot(component, *idx).is_some() {
                return Ok(4);
            }
            if !visited.insert((RefScope::Outer, idx.0)) {
                return Err(recursion_error(*idx));
            }
            let result = align_of_def_guarded(component, resolve_def(component, vt)?, visited);
            visited.remove(&(RefScope::Outer, idx.0));
            result
        }
    }
}

/// Compute the canonical-ABI flat-type sequence for a value type.
pub(crate) fn flatten_vt(
    component: &Component,
    vt: &ValType,
) -> Result<Vec<CoreFlatType>, RuntimeError> {
    // Wall 8: delegate to the alias-aware `flatten_vt_local` with a
    // `None` local scope. The `_local` variant routes through
    // `resolve_local_or_outer`, which chases `Alias::Outer { count: 0 }`
    // chains (via `resolve_type_def_alias_ref`) AND
    // `Alias::InstanceExport { sort: Type, .. }` chains (via
    // `project_instance_body_type_export_inlined`). Both surface in the
    // WAC-composed multi-shim shape when a canon-lift's params or
    // results transitively `use pkg:iface.{some-type}` at the enclosing
    // scope — the outer's `types_by_idx` lands those at `Origin::Alias`
    // rather than `Origin::Definition`, and the bind-time
    // `resolve_canon_opts` check (which calls `func_signature_needs_memory`
    // and `func_params_need_realloc`, both of which walk types via
    // `flatten_vt`) would otherwise refuse a valid canon-lift with
    // "resolve_type_def cannot follow (Origin::Definition only)". The
    // `None` local scope preserves the original `flatten_vt` contract —
    // the resource-slot short-circuit inside `flatten_vt_local` behaves
    // identically when `local_types` is `None`.
    flatten_vt_local(component, None, vt)
}

/// Combined layout (align + size) descriptor for use with the canonical
/// aggregate helpers.
pub(super) fn field_layout_vt(
    component: &Component,
    vt: &ValType,
) -> Result<FieldLayout, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    field_layout_vt_guarded(component, vt, &mut visited)
}

/// FU-3: cycle-guarded companion. Value-walker call sites keep calling
/// the un-guarded wrapper (bounded by the ComponentValue shape); the
/// layout-family internals thread `visited` through so a self-referential
/// aggregate reached via `size_of_def_guarded` / `align_of_def_guarded`
/// surfaces `recursion_error` on second entry instead of blowing the
/// wasm stack.
pub(super) fn field_layout_vt_guarded(
    component: &Component,
    vt: &ValType,
    visited: &mut RefVisited,
) -> Result<FieldLayout, RuntimeError> {
    Ok(FieldLayout {
        align: align_of_vt_guarded(component, vt, visited)?,
        size: size_of_vt_guarded(component, vt, visited)?,
    })
}

pub(super) fn resolve_def<'a>(
    component: &'a Component,
    vt: &ValType,
) -> Result<&'a DefValType, RuntimeError> {
    let ValType::Ref(idx) = vt else {
        return Err(RuntimeError::Unsupported(
            "resolve_def called on a primitive value type".into(),
        ));
    };
    // Route through `types_by_idx` — the aggregate types the M4
    // fixtures reference are declared once (`component.types[k]`) and
    // then re-projected via `(export "name" (type $t))`, which grows
    // the typeidx space. Reading `component.types.get(idx.0)` directly
    // hits the producer vector, whose length no longer matches the
    // logical typeidx space, so re-projected records / flags / enums
    // silently resolve to the wrong entry (or `None`). The
    // `resolve_type_def` helper in `crate::lib` already does the
    // dispatch — reuse it.
    //
    // Wall 8: when `resolve_type_def` (Origin::Definition only) fails,
    // fall back to `resolve_type_def_alias_ref` which walks
    // `Alias::Outer { sort: Type, count: 0, index }` chains through
    // `types_by_idx` until it reaches a Definition slot. This is the
    // WAC-composed shim shape — each interface's outer-alias-only type
    // slots (introduced by wit-bindgen when a shim's func signature
    // uses aggregate types declared at the enclosing component scope)
    // land at `Origin::Alias(_)` in the outer's `types_by_idx`, so the
    // bind-time `func_signature_needs_memory` / `flatten_vt` walks
    // over a canon-lift's params/results transitively hit those alias
    // slots and previously refused with "resolve_type_def cannot
    // follow" — cleanly resolved here without changing semantics for
    // the Origin::Definition base case.
    let td_opt = crate::resolve_type_def(component, *idx)
        .or_else(|| crate::resolve_type_def_alias_ref(component, *idx));
    let td = td_opt.ok_or_else(|| {
        // Diagnose the alias chain — probably an Origin::Alias into
        // an imported interface's type export that resolve_type_def
        // (Origin::Definition only) doesn't follow.
        let origin_dbg = component
            .types_by_idx
            .get(idx.0 as usize)
            .map(|r| alloc::format!("{:?}", r.origin))
            .unwrap_or_else(|| "out-of-range".into());
        RuntimeError::Unsupported(alloc::format!(
            "value type references type index {} (origin={}) which \
             resolve_type_def cannot follow (Origin::Definition only)",
            idx.0,
            origin_dbg
        ))
    })?;
    match td {
        TypeDef::Defined(dvt) => Ok(dvt),
        _ => Err(RuntimeError::Unsupported(alloc::format!(
            "type index {} does not resolve to a defined value type (got {:?})",
            idx.0,
            core::mem::discriminant(td)
        ))),
    }
}

pub(super) fn size_of_def_guarded(
    component: &Component,
    dvt: &DefValType,
    visited: &mut RefVisited,
) -> Result<u32, RuntimeError> {
    match dvt {
        DefValType::Prim(p) => Ok(size_of(p)),
        DefValType::Record(fields) => {
            let layouts = record_field_layouts_guarded(component, fields, visited)?;
            Ok(size_of_record(&layouts))
        }
        DefValType::Tuple(elements) => {
            let layouts = tuple_element_layouts_guarded(component, elements, visited)?;
            Ok(size_of_tuple(&layouts))
        }
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Flags(labels) => Ok(size_of_flags(labels.len() as u32)),
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Enum(cases) => Ok(size_of_enum(cases.len() as u32)),
        DefValType::List(_) => Ok(size_of_list(0, 0)),
        DefValType::Variant(cases) => {
            let payloads = variant_payload_layouts_guarded(component, cases, visited)?;
            Ok(size_of_variant(&payloads))
        }
        DefValType::Option(inner) => {
            let some = field_layout_vt_guarded(component, inner, visited)?;
            let payloads = [None, Some(some)];
            Ok(size_of_variant(&payloads))
        }
        DefValType::Result { ok, err } => {
            let payloads = result_case_layouts_guarded(
                component,
                ok.as_deref(),
                err.as_deref(),
                visited,
            )?;
            Ok(size_of_variant(&payloads))
        }
        // M6: `own<T>` and `borrow<T>` are a single-slot i32 handle on
        // the wire, per CanonicalABI.md §Element Size.
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(4),
        // M12d Path-B: `stream<T?>` and `future<T?>` are the same wire
        // shape as own/borrow — a single-slot i32 handle. The handle
        // indexes into the runtime's Stream/Future tables; the element
        // payload never appears in this frame.
        DefValType::Stream(_) | DefValType::Future(_) => Ok(4),
        other => Err(RuntimeError::Unsupported(format!(
            "size_of not implemented at M4 for {}",
            def_kind_str(other)
        ))),
    }
}

pub(super) fn align_of_def_guarded(
    component: &Component,
    dvt: &DefValType,
    visited: &mut RefVisited,
) -> Result<u32, RuntimeError> {
    match dvt {
        DefValType::Prim(p) => Ok(alignment(p)),
        DefValType::Record(fields) => {
            let layouts = record_field_layouts_guarded(component, fields, visited)?;
            Ok(alignment_of_record(&layouts))
        }
        DefValType::Tuple(elements) => {
            let layouts = tuple_element_layouts_guarded(component, elements, visited)?;
            Ok(alignment_of_tuple(&layouts))
        }
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Flags(labels) => Ok(alignment_of_flags(labels.len() as u32)),
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Enum(cases) => Ok(alignment_of_enum(cases.len() as u32)),
        DefValType::List(_) => Ok(alignment_list()),
        DefValType::Variant(cases) => {
            let payloads = variant_payload_layouts_guarded(component, cases, visited)?;
            Ok(alignment_of_variant(&payloads))
        }
        DefValType::Option(inner) => {
            let some = field_layout_vt_guarded(component, inner, visited)?;
            let payloads = [None, Some(some)];
            Ok(alignment_of_variant(&payloads))
        }
        DefValType::Result { ok, err } => {
            let payloads = result_case_layouts_guarded(
                component,
                ok.as_deref(),
                err.as_deref(),
                visited,
            )?;
            Ok(alignment_of_variant(&payloads))
        }
        // M6: same shape as `size_of_def`.
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(4),
        // M12d Path-B: single-slot i32 handle, aligned to 4. Same
        // rationale as size_of_def.
        DefValType::Stream(_) | DefValType::Future(_) => Ok(4),
        other => Err(RuntimeError::Unsupported(format!(
            "alignment not implemented at M4 for {}",
            def_kind_str(other)
        ))),
    }
}

// Kept alongside `flatten_def_local` for documentation of the
// outer-only flatten contract, even though Wall 8 rerouted
// `flatten_vt` through `flatten_vt_local(None, ...)` (the alias-aware
// sibling). The symmetry helps a reader diffing the two paths — the
// only wire-shape delta between `flatten_def` and `flatten_def_local`
// is the type-ref resolver, so the flat-form arms stay identical.
#[allow(dead_code)]
pub(super) fn flatten_def(
    component: &Component,
    dvt: &DefValType,
) -> Result<Vec<CoreFlatType>, RuntimeError> {
    match dvt {
        DefValType::Prim(p) => Ok(flatten(p)),
        DefValType::Record(fields) => {
            let mut flats: Vec<Vec<CoreFlatType>> = Vec::with_capacity(fields.len());
            for f in fields {
                flats.push(flatten_vt(component, &f.ty)?);
            }
            Ok(flatten_record(flats.iter().map(Vec::as_slice)))
        }
        DefValType::Tuple(elements) => {
            let mut flats: Vec<Vec<CoreFlatType>> = Vec::with_capacity(elements.len());
            for e in elements {
                flats.push(flatten_vt(component, e)?);
            }
            Ok(flatten_tuple(flats.iter().map(Vec::as_slice)))
        }
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Flags(labels) => Ok(flatten_flags(labels.len() as u32)),
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Enum(cases) => Ok(flatten_enum(cases.len() as u32)),
        DefValType::List(_) => Ok(flatten_list()),
        DefValType::Variant(cases) => {
            let case_flats = variant_case_flats(component, cases)?;
            let borrowed: Vec<Option<&[CoreFlatType]>> =
                case_flats.iter().map(|o| o.as_deref()).collect();
            Ok(flatten_variant(&borrowed))
        }
        DefValType::Option(inner) => {
            let some_flat = flatten_vt(component, inner)?;
            let borrowed: [Option<&[CoreFlatType]>; 2] = [None, Some(&some_flat)];
            Ok(flatten_variant(&borrowed))
        }
        DefValType::Result { ok, err } => {
            let ok_flat = match ok {
                None => None,
                Some(v) => Some(flatten_vt(component, v)?),
            };
            let err_flat = match err {
                None => None,
                Some(v) => Some(flatten_vt(component, v)?),
            };
            let borrowed: [Option<&[CoreFlatType]>; 2] =
                [ok_flat.as_deref(), err_flat.as_deref()];
            Ok(flatten_variant(&borrowed))
        }
        // M6: `own<T>` / `borrow<T>` flatten to a single i32 slot per
        // CanonicalABI.md §Flattening. Under M6's runtime-side handle
        // <-> rep translation the wire value is the underlying rep,
        // not the handle — but the wire type is unchanged.
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(vec![CoreFlatType::I32]),
        // M12a/b/e: `stream<T?>` / `future<T?>` / `error-context`
        // flatten to a single i32 handle slot per CanonicalABI.md
        // §Flattening (waitable-shaped types). The M12 tables (Stream,
        // Future, ErrorContext) mint u32 handles that the guest sees
        // via i32 slots. Same wire shape as `own`/`borrow`.
        DefValType::Stream(_) | DefValType::Future(_) | DefValType::ErrorContext => {
            Ok(vec![CoreFlatType::I32])
        }
        other => Err(RuntimeError::Unsupported(format!(
            "flatten not implemented at M4 for {}",
            def_kind_str(other)
        ))),
    }
}

/// Materialise the (ok, err) case layout pair a `result<T, E>` needs
/// for variant-substrate layout math. Handles the four presence-arm
/// combinations (both / ok-only / err-only / neither).
pub(super) fn result_case_layouts(
    component: &Component,
    ok: Option<&ValType>,
    err: Option<&ValType>,
) -> Result<[Option<FieldLayout>; 2], RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    result_case_layouts_guarded(component, ok, err, &mut visited)
}

pub(super) fn result_case_layouts_guarded(
    component: &Component,
    ok: Option<&ValType>,
    err: Option<&ValType>,
    visited: &mut RefVisited,
) -> Result<[Option<FieldLayout>; 2], RuntimeError> {
    let ok_l = match ok {
        None => None,
        Some(v) => Some(field_layout_vt_guarded(component, v, visited)?),
    };
    let err_l = match err {
        None => None,
        Some(v) => Some(field_layout_vt_guarded(component, v, visited)?),
    };
    Ok([ok_l, err_l])
}

pub(super) fn record_field_layouts(
    component: &Component,
    fields: &[RecordField],
) -> Result<Vec<FieldLayout>, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    record_field_layouts_guarded(component, fields, &mut visited)
}

pub(super) fn record_field_layouts_guarded(
    component: &Component,
    fields: &[RecordField],
    visited: &mut RefVisited,
) -> Result<Vec<FieldLayout>, RuntimeError> {
    let mut out = Vec::with_capacity(fields.len());
    for f in fields {
        out.push(field_layout_vt_guarded(component, &f.ty, visited)?);
    }
    Ok(out)
}

pub(super) fn tuple_element_layouts(
    component: &Component,
    elements: &[ValType],
) -> Result<Vec<FieldLayout>, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    tuple_element_layouts_guarded(component, elements, &mut visited)
}

pub(super) fn tuple_element_layouts_guarded(
    component: &Component,
    elements: &[ValType],
    visited: &mut RefVisited,
) -> Result<Vec<FieldLayout>, RuntimeError> {
    let mut out = Vec::with_capacity(elements.len());
    for e in elements {
        out.push(field_layout_vt_guarded(component, e, visited)?);
    }
    Ok(out)
}

/// Compute each variant case's payload layout — `None` for payload-less
/// cases. Used by `size_of_variant`, `alignment_of_variant`, and the
/// memory-mode `variant_payload_offset` computation from the canonical
/// crate.
pub(super) fn variant_payload_layouts(
    component: &Component,
    cases: &[VariantCase],
) -> Result<Vec<Option<FieldLayout>>, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    variant_payload_layouts_guarded(component, cases, &mut visited)
}

pub(super) fn variant_payload_layouts_guarded(
    component: &Component,
    cases: &[VariantCase],
    visited: &mut RefVisited,
) -> Result<Vec<Option<FieldLayout>>, RuntimeError> {
    let mut out = Vec::with_capacity(cases.len());
    for c in cases {
        out.push(match &c.ty {
            None => None,
            Some(vt) => Some(field_layout_vt_guarded(component, vt, visited)?),
        });
    }
    Ok(out)
}

/// Compute each variant case's flat-type sequence — `None` for payload-
/// less cases. Owned Vecs (rather than `&[CoreFlatType]`) because the
/// callback-driven canonical helpers borrow the flats *by slice* for the
/// duration of the call; we materialise the borrows just before invoking
/// them via `case_flats_to_borrowed`.
pub(super) fn variant_case_flats(
    component: &Component,
    cases: &[VariantCase],
) -> Result<Vec<Option<Vec<CoreFlatType>>>, RuntimeError> {
    let mut out = Vec::with_capacity(cases.len());
    for c in cases {
        out.push(match &c.ty {
            None => None,
            Some(vt) => Some(flatten_vt(component, vt)?),
        });
    }
    Ok(out)
}
