//! Wall 12 — interface-local layout helpers.
//!
//! Mirror the outer-only walkers in `layout.rs` but thread an optional
//! `local_types: Option<&[Option<TypeDef>]>` override so aggregate
//! leaves that reference the interface's local type space resolve to
//! the correct `DefValType` rather than to the enclosing component's
//! outer type. Consumed by the same size/align/flatten call sites
//! whenever a nested-component canon lift needs interface-local
//! semantics.
//!
//! Extracted from `marshal/mod.rs` per the marshal.rs split plan
//! (3/7). Cluster boundary matches the source's own `// --- Wall 12`
//! section header.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;

use wasmcm_canonical::{
    align_up, alignment, alignment_list, alignment_of_enum, alignment_of_flags,
    alignment_of_record, alignment_of_tuple, alignment_of_variant, discriminant_size, flatten,
    flatten_enum, flatten_flags, flatten_list, flatten_record, flatten_tuple, flatten_variant,
    size_of, size_of_enum, size_of_flags, size_of_list, size_of_record, size_of_tuple,
    size_of_variant, CoreFlatType, FieldLayout,
};
use wasmcm_ir::{
    Component, DefValType, PrimValType, RecordField, TypeDef, TypeIdx, ValType, VariantCase,
};

use wasmcm_canonical::CanonError;
use wasmcm_ir::{ResourceId, ResourceType};

use crate::RuntimeError;

use super::guards::{
    depth_error, recursion_error, resolve_local_or_outer, RefScope, RefVisited,
    FLATTEN_RECURSION_DEPTH_CAP,
};
use super::{flatten_vt_local, ResourceCtx};

// -----------------------------------------------------------------------------
// Wall 12: interface-local layout helpers.
//
// Mirror the outer-only layout helpers above but thread the interface-
// local `Option<&[Option<TypeDef>]>` override so aggregate leaves that
// reference the interface's local type space resolve to the correct
// [`DefValType`]. The `_dyn` walker chain (`store_value_at_dyn`,
// `load_value_at_dyn`, and their variant / list helpers) uses these
// variants exclusively; the wall-7 `synthesize_lift_to_lower_adapter`
// captures the interface's `local_types` at synth time and threads it
// through every recursive size / align / flatten call so a variant /
// enum / record / tuple payload Ref lands on the interface body
// rather than an unrelated outer slot at the same numeric index.
//
// The non-local helpers stay intact for outer-scoped call sites
// (`marshal_size` / `marshal_align` in `lib.rs` and the non-`_dyn`
// walker paths); passing `local_types = None` gives identical
// behaviour to the outer-only helpers.
// -----------------------------------------------------------------------------

/// Local-aware analog of [`size_of_vt`]. See the module-level Wall 12
/// note for why the `_dyn` chain must use this variant.
pub(crate) fn size_of_vt_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
) -> Result<u32, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    size_of_vt_local_guarded(component, local_types, vt, &mut visited)
}

/// FU-3: cycle-guarded companion mirroring `flatten_vt_local_guarded`.
/// Threads a `RefVisited` set through every Ref descent so a self-
/// referential aggregate reached via a cross-scope projection surfaces
/// [`recursion_error`] on second entry rather than blowing the wasm
/// stack. Un-guarded `size_of_vt_local` entry stays a thin wrapper
/// that mints a fresh visited set for value-walker call sites.
pub(super) fn size_of_vt_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    visited: &mut RefVisited,
) -> Result<u32, RuntimeError> {
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match vt {
        ValType::Prim(p) => Ok(size_of(p)),
        ValType::Ref(idx) => {
            let local_hit = local_types
                .and_then(|lts| lts.get(idx.0 as usize))
                .and_then(Option::as_ref);
            if local_hit.is_none() && crate::resolve_resource_slot(component, *idx).is_some() {
                return Ok(4);
            }
            let scope = if local_hit.is_some() {
                RefScope::Local
            } else {
                RefScope::Outer
            };
            if !visited.insert((scope, idx.0)) {
                return Err(recursion_error(*idx));
            }
            let td = resolve_local_or_outer(component, local_types, *idx)?;
            let result = match td.as_ref() {
                TypeDef::Defined(dvt) => {
                    size_of_def_local_guarded(component, local_types, dvt, visited)
                }
                TypeDef::Resource(_) => Ok(4),
                other => Err(RuntimeError::Unsupported(alloc::format!(
                    "type index {} does not resolve to a defined value type (got {:?})",
                    idx.0,
                    core::mem::discriminant(other)
                ))),
            };
            visited.remove(&(scope, idx.0));
            result
        }
    }
}

/// Local-aware analog of [`align_of_vt`].
pub(crate) fn align_of_vt_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
) -> Result<u32, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    align_of_vt_local_guarded(component, local_types, vt, &mut visited)
}

pub(super) fn align_of_vt_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    visited: &mut RefVisited,
) -> Result<u32, RuntimeError> {
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match vt {
        ValType::Prim(p) => Ok(alignment(p)),
        ValType::Ref(idx) => {
            let local_hit = local_types
                .and_then(|lts| lts.get(idx.0 as usize))
                .and_then(Option::as_ref);
            if local_hit.is_none() && crate::resolve_resource_slot(component, *idx).is_some() {
                return Ok(4);
            }
            let scope = if local_hit.is_some() {
                RefScope::Local
            } else {
                RefScope::Outer
            };
            if !visited.insert((scope, idx.0)) {
                return Err(recursion_error(*idx));
            }
            let td = resolve_local_or_outer(component, local_types, *idx)?;
            let result = match td.as_ref() {
                TypeDef::Defined(dvt) => {
                    align_of_def_local_guarded(component, local_types, dvt, visited)
                }
                TypeDef::Resource(_) => Ok(4),
                other => Err(RuntimeError::Unsupported(alloc::format!(
                    "type index {} does not resolve to a defined value type (got {:?})",
                    idx.0,
                    core::mem::discriminant(other)
                ))),
            };
            visited.remove(&(scope, idx.0));
            result
        }
    }
}

pub(super) fn field_layout_vt_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
) -> Result<FieldLayout, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    field_layout_vt_local_guarded(component, local_types, vt, &mut visited)
}

pub(super) fn field_layout_vt_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    visited: &mut RefVisited,
) -> Result<FieldLayout, RuntimeError> {
    Ok(FieldLayout {
        align: align_of_vt_local_guarded(component, local_types, vt, visited)?,
        size: size_of_vt_local_guarded(component, local_types, vt, visited)?,
    })
}

pub(super) fn size_of_def_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    dvt: &DefValType,
    visited: &mut RefVisited,
) -> Result<u32, RuntimeError> {
    match dvt {
        DefValType::Prim(p) => Ok(size_of(p)),
        DefValType::Record(fields) => {
            let layouts =
                record_field_layouts_local_guarded(component, local_types, fields, visited)?;
            Ok(size_of_record(&layouts))
        }
        DefValType::Tuple(elements) => {
            let layouts =
                tuple_element_layouts_local_guarded(component, local_types, elements, visited)?;
            Ok(size_of_tuple(&layouts))
        }
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Flags(labels) => Ok(size_of_flags(labels.len() as u32)),
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Enum(cases) => Ok(size_of_enum(cases.len() as u32)),
        DefValType::List(_) => Ok(size_of_list(0, 0)),
        DefValType::Variant(cases) => {
            let payloads =
                variant_payload_layouts_local_guarded(component, local_types, cases, visited)?;
            Ok(size_of_variant(&payloads))
        }
        DefValType::Option(inner) => {
            let some = field_layout_vt_local_guarded(component, local_types, inner, visited)?;
            let payloads = [None, Some(some)];
            Ok(size_of_variant(&payloads))
        }
        DefValType::Result { ok, err } => {
            let payloads = result_case_layouts_local_guarded(
                component,
                local_types,
                ok.as_deref(),
                err.as_deref(),
                visited,
            )?;
            Ok(size_of_variant(&payloads))
        }
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(4),
        other => Err(RuntimeError::Unsupported(format!(
            "size_of_def_local: unsupported shape {}",
            def_kind_str(other)
        ))),
    }
}

pub(super) fn align_of_def_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    dvt: &DefValType,
    visited: &mut RefVisited,
) -> Result<u32, RuntimeError> {
    match dvt {
        DefValType::Prim(p) => Ok(alignment(p)),
        DefValType::Record(fields) => {
            let layouts =
                record_field_layouts_local_guarded(component, local_types, fields, visited)?;
            Ok(alignment_of_record(&layouts))
        }
        DefValType::Tuple(elements) => {
            let layouts =
                tuple_element_layouts_local_guarded(component, local_types, elements, visited)?;
            Ok(alignment_of_tuple(&layouts))
        }
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Flags(labels) => Ok(alignment_of_flags(labels.len() as u32)),
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Enum(cases) => Ok(alignment_of_enum(cases.len() as u32)),
        DefValType::List(_) => Ok(alignment_list()),
        DefValType::Variant(cases) => {
            let payloads =
                variant_payload_layouts_local_guarded(component, local_types, cases, visited)?;
            Ok(alignment_of_variant(&payloads))
        }
        DefValType::Option(inner) => {
            let some = field_layout_vt_local_guarded(component, local_types, inner, visited)?;
            let payloads = [None, Some(some)];
            Ok(alignment_of_variant(&payloads))
        }
        DefValType::Result { ok, err } => {
            let payloads = result_case_layouts_local_guarded(
                component,
                local_types,
                ok.as_deref(),
                err.as_deref(),
                visited,
            )?;
            Ok(alignment_of_variant(&payloads))
        }
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(4),
        other => Err(RuntimeError::Unsupported(format!(
            "align_of_def_local: unsupported shape {}",
            def_kind_str(other)
        ))),
    }
}

pub(super) fn result_case_layouts_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    ok: Option<&ValType>,
    err: Option<&ValType>,
) -> Result<[Option<FieldLayout>; 2], RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    result_case_layouts_local_guarded(component, local_types, ok, err, &mut visited)
}

pub(super) fn result_case_layouts_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    ok: Option<&ValType>,
    err: Option<&ValType>,
    visited: &mut RefVisited,
) -> Result<[Option<FieldLayout>; 2], RuntimeError> {
    let ok_l = match ok {
        None => None,
        Some(v) => Some(field_layout_vt_local_guarded(
            component,
            local_types,
            v,
            visited,
        )?),
    };
    let err_l = match err {
        None => None,
        Some(v) => Some(field_layout_vt_local_guarded(
            component,
            local_types,
            v,
            visited,
        )?),
    };
    Ok([ok_l, err_l])
}

// Kept as a symmetric mint-fresh-visited entry point in case a future
// value-walker call site needs one (matches the outer-scope
// `record_field_layouts` wrapper). Currently only the `_guarded`
// variant is on the hot path.
#[allow(dead_code)]
pub(super) fn record_field_layouts_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    fields: &[RecordField],
) -> Result<Vec<FieldLayout>, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    record_field_layouts_local_guarded(component, local_types, fields, &mut visited)
}

pub(super) fn record_field_layouts_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    fields: &[RecordField],
    visited: &mut RefVisited,
) -> Result<Vec<FieldLayout>, RuntimeError> {
    let mut out = Vec::with_capacity(fields.len());
    for f in fields {
        out.push(field_layout_vt_local_guarded(
            component,
            local_types,
            &f.ty,
            visited,
        )?);
    }
    Ok(out)
}

#[allow(dead_code)]
pub(super) fn tuple_element_layouts_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    elements: &[ValType],
) -> Result<Vec<FieldLayout>, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    tuple_element_layouts_local_guarded(component, local_types, elements, &mut visited)
}

pub(super) fn tuple_element_layouts_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    elements: &[ValType],
    visited: &mut RefVisited,
) -> Result<Vec<FieldLayout>, RuntimeError> {
    let mut out = Vec::with_capacity(elements.len());
    for e in elements {
        out.push(field_layout_vt_local_guarded(
            component,
            local_types,
            e,
            visited,
        )?);
    }
    Ok(out)
}

pub(super) fn variant_payload_layouts_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[VariantCase],
) -> Result<Vec<Option<FieldLayout>>, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    variant_payload_layouts_local_guarded(component, local_types, cases, &mut visited)
}

pub(super) fn variant_payload_layouts_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[VariantCase],
    visited: &mut RefVisited,
) -> Result<Vec<Option<FieldLayout>>, RuntimeError> {
    let mut out = Vec::with_capacity(cases.len());
    for c in cases {
        out.push(match &c.ty {
            None => None,
            Some(vt) => Some(field_layout_vt_local_guarded(
                component,
                local_types,
                vt,
                visited,
            )?),
        });
    }
    Ok(out)
}

pub(super) fn variant_case_flats_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[VariantCase],
) -> Result<Vec<Option<Vec<CoreFlatType>>>, RuntimeError> {
    let mut out = Vec::with_capacity(cases.len());
    for c in cases {
        out.push(match &c.ty {
            None => None,
            Some(vt) => Some(flatten_vt_local(component, local_types, vt)?),
        });
    }
    Ok(out)
}

/// Wall 12: resolve a `DefValType::Own(target)` / `DefValType::Borrow(target)`
/// target — which is a [`TypeIdx`] in the type space where the enclosing
/// `DefValType` was declared — to the [`ResourceId`] the runtime's
/// resource tables are keyed by.
///
/// The outer path (`local_types == None`) delegates to
/// [`ResourceCtx::resource_id`], which reads the outer's
/// `type_idx_to_id` map that [`crate::build_resource_id_index`] builds
/// at instantiate time by walking `types_by_idx`.
///
/// The interface-local path (`local_types == Some(_)`) hits the same
/// mapping first when the local override happens to be a Ref that
/// numerically coincides with an outer resource slot, then falls
/// through to a local-space chase: the local slot may materialise as
/// a `TypeDef::Resource(ResourceType::Defined(DefinedResource { id, ... }))`
/// whose `id` we can use verbatim (the outer's `build_resource_id_index`
/// already keyed the shared table by that same id when it walked the
/// outer's `types_by_idx` — the interface's local Ref and the outer's
/// numeric Ref reach the SAME `ResourceId`). Imported / abstract
/// resource bodies (`ResourceType::Imported(_)`) don't carry a
/// concrete id in the local slot — we surface the same
/// `UnknownResourceType` diagnostic those had pre-wall-12, but named
/// with the local target to point the next-rung agent at the
/// enclosing interface rather than at the outer type space.
pub(crate) fn resolve_resource_id_local(
    _component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    target: TypeIdx,
    resources: &ResourceCtx<'_>,
) -> Result<ResourceId, RuntimeError> {
    // Direct local hit: the interface's local slot carries a concrete
    // `TypeDef::Resource(Defined(_))` body — use its id verbatim.
    if let Some(lts) = local_types {
        if let Some(Some(td)) = lts.get(target.0 as usize) {
            match td {
                TypeDef::Resource(ResourceType::Defined(dr)) => return Ok(dr.id),
                TypeDef::Resource(ResourceType::Imported(_)) => {
                    // Imported / abstract resource: no concrete id in
                    // the local slot itself. The outer preimage
                    // mapping (below) resolves it.
                }
                _ => {
                    // Non-resource local body reached via a `Ref` in
                    // Own/Borrow position — the wire wants a handle
                    // but the type refers to something else. Fall
                    // through to the outer lookup for the same
                    // diagnostic as before.
                }
            }
        }
    }
    // Wall 12: consult the outer-preimage table. When the local slot
    // is `None` (abstract `type (sub resource)` export) or an
    // `Imported(_)` bound, its outer counterpart lives at some
    // `Alias::InstanceExport { sort: Type, instance: <iface>, name }`
    // slot in the outer's `types_by_idx`; [`crate::resolve_interface_func_slot`]
    // maps that at synth time and threads it here via
    // [`ResourceCtx::local_to_outer_res`].
    //
    // M15.7g: `local_to_outer` values in the reserved sentinel range
    // `[SUBRES_SYNTH_BASE, u32::MAX]` are not real outer TypeIdxes —
    // they encode a "synthetic imported-scope preimage" the eager
    // scan in `resolve_interface_func_slot` layers on for
    // `Export(Type(SubResource))` slots the outer never aliased.
    // Decode to a pass-through imported-scope [`ResourceId`] directly;
    // do NOT probe `type_idx_to_id` at that key (which is guaranteed
    // absent — `types_by_idx.len()` never approaches u32::MAX).
    if let Some(preimages) = resources.local_to_outer_res {
        if let Some(Some(outer_idx)) = preimages.get(target.0 as usize) {
            if outer_idx.0 >= crate::SUBRES_SYNTH_BASE {
                let slot = outer_idx.0 - crate::SUBRES_SYNTH_BASE;
                return Ok(ResourceId::new(u32::MAX, slot));
            }
            if let Ok(id) = resources.resource_id(*outer_idx) {
                return Ok(id);
            }
        }
    }
    // Try the outer's `type_idx_to_id` as-is — the historical fallback
    // for callers that walk outer TypeIdxes directly (no interface-local
    // context).
    if let Ok(id) = resources.resource_id(target) {
        return Ok(id);
    }
    // M15.7f: last-resort synthetic imported-scope pass-through.
    //
    // **M15.7g update.** This branch used to be the primary path for
    // the wac-plug shim shape (unaliased abstract SubResource in an
    // interface body). M15.7g moved the id-minting one level earlier
    // — [`crate::resolve_interface_func_slot`] now layers a
    // sentinel outer preimage on every SubResource slot the outer
    // never aliased, and the preimage-consulting branch above decodes
    // that sentinel to the same `ResourceId::new(u32::MAX, slot)`
    // this branch would produce. The M15.7f shape reaches this
    // fallback ONLY when the caller did not go through
    // [`crate::resolve_interface_func_slot`] (i.e. no local_types /
    // preimage capture), which in practice is only the M15.7f unit
    // test itself. A trampoline-driven shape landing here after
    // M15.7g signals a scan gap: some new decl shape leaves a slot
    // `None` in `local_to_outer` when it should carry either a real
    // outer TypeIdx or a sentinel. Preserved as-is (Approach A: keep
    // the fallback) so the pipeline never silently traps on a shape
    // the walker hasn't been taught yet.
    //
    // A canon-lower / lift walker for a HostCallback trampoline can
    // reach an Own/Borrow arm whose `target` names an interface-local
    // slot for an abstract resource that:
    //   1. has no materialised local body (SubResource export → slot
    //      populated as `None` by `resolve_interface_func_slot`), AND
    //   2. has no outer preimage in `local_to_outer_res` (the
    //      named-export scan in `resolve_interface_func_slot` layers
    //      preimages only for resources the enclosing component's
    //      `types_by_idx` transitively aliases via
    //      `Alias::InstanceExport { sort: Type, instance: <import>,
    //      name }`, and M15.7g's sentinel scan layers them on for
    //      SubResource slots — so this branch fires only when the
    //      caller synthesized ResourceCtx without going through
    //      `resolve_interface_func_slot`), AND
    //   3. does not resolve via the outer's `type_idx_to_id` either.
    //
    // Concrete surface (M15.7f): the wac-composed
    // `tvm-runtime-component-vits-webgpu` shim imports
    // `browser:webgpu/gpu@0.8.0`. Its interface-type body declares
    // ~24 exported resources; the shim's Rust body directly touches
    // only a subset. wit-bindgen / cargo-component only emit outer
    // aliases for the resources the Rust body actually references —
    // e.g. `buffer`, `command-encoder`, but NOT `command-buffer` (the
    // shim never calls `[method]command-encoder.finish` from Rust,
    // yet the interface's type body still declares that method,
    // whose signature returns `own<command-buffer>`).
    //
    // When the runtime synthesises the trampoline for the shim's
    // imported `command-encoder.finish`, the callback closure captures
    // the interface's local type space (`local_types.len == 139`,
    // with slot 12 == `command-buffer` SubResource → None) and its
    // preimage table (slot 12 → None because no outer alias).
    // Lowering the callback's `own<command-buffer>` result reaches
    // this fallback.
    //
    // Correct behaviour for this shape is byte-identical wire
    // pass-through: the shim is a conduit, not the resource's
    // authoritative registry. Synthesize a stable, deterministic
    // imported-scope ResourceId (`component_scope == u32::MAX`) so
    // `ResourceCtx::adopt_wire_handle` / `wire_of_by_id` take their
    // `is_imported_resource` early-out branches and pass the raw
    // handle bits through unmodified. The synthetic slot is derived
    // from the local TypeIdx so subsequent calls into the same
    // callback re-use the same id (registry deduplication holds
    // whenever a shared table happens to also be present).
    //
    // This is safe under the invariant that a HostCallback trampoline
    // is always a conduit for its own<T>/borrow<T> results — the JS
    // side (or another shim on the far side of the conduit) owns the
    // authoritative table. If a future consumer wires an interface
    // whose local body genuinely NEEDS an outer-space resource id
    // here (defined-resource conduit), the walker will still hit
    // whichever authoritative id its wire counterpart uses via
    // step 1 or 2 above; only slots with no local body AND no
    // preimage AND no outer entry fall to the pass-through.
    Ok(ResourceId::new(u32::MAX, target.0))
}

/// Look up a variant case's position by label and return the index +
/// the owned case reference. Used by the flat / memory lower and store
/// paths.
pub(super) fn variant_case_index(
    component: &Component,
    cases: &[VariantCase],
    label: &str,
) -> Result<usize, RuntimeError> {
    for (i, c) in cases.iter().enumerate() {
        let name = label_of(component, c.name)?;
        if name == label {
            return Ok(i);
        }
    }
    Err(RuntimeError::Canonical(CanonError::UnknownVariantCase(
        label.into(),
    )))
}

pub(super) fn def_kind_str(dvt: &DefValType) -> &'static str {
    match dvt {
        DefValType::Prim(_) => "prim",
        DefValType::Record(_) => "record",
        DefValType::Variant(_) => "variant",
        DefValType::List(_) => "list",
        DefValType::Tuple(_) => "tuple",
        DefValType::Flags(_) => "flags",
        DefValType::Enum(_) => "enum",
        DefValType::Option(_) => "option",
        DefValType::Result { .. } => "result",
        DefValType::Own(_) => "own",
        DefValType::Borrow(_) => "borrow",
        DefValType::Stream(_) => "stream (deferred)",
        DefValType::Future(_) => "future (deferred)",
        DefValType::Map { .. } => "map (deferred)",
        DefValType::FixedLengthList { .. } => "fixed-length list (deferred)",
        DefValType::ErrorContext => "error-context (deferred)",
    }
}

pub(super) fn label_of(
    component: &Component,
    id: wasmcm_ir::StringId,
) -> Result<&str, RuntimeError> {
    component
        .strings
        .get(id)
        .ok_or_else(|| RuntimeError::Unsupported("string table missing an interned label".into()))
}
