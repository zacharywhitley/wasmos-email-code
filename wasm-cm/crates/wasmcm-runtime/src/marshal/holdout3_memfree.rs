//! Memory-free flat lift / lower for the canon-lower trampoline
//! (holdout 3).
//!
//! Walkers that cover prims + own/borrow + aggregates whose transitive
//! flat form uses only i32 / i64 / f32 / f64 slots. Runs inside the
//! guest's core call with NO engine handle, so any `string` / `list`
//! / memory-touching leaf refuses at synthesis time.
//!
//! Public `pub(crate)` entries:
//! - `is_flat_only_type`
//! - `flatten_vt_local`
//! - `lift_flat_component_value_memfree`
//! - `lower_flat_component_value_memfree`

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use wasmcm_canonical::{CanonError, ComponentValue, CoreFlatType, CoreValue};
use wasmcm_ir::{Component, DefValType, PrimValType, TypeDef, ValType, VariantCase};

use crate::RuntimeError;

#[cfg(feature = "runtime-guest-diag-recursion")]
use super::guards::recursion_error_diag;
use super::guards::{
    depth_error, recursion_error, resolve_local_or_outer, RefScope, RefVisited,
    FLATTEN_RECURSION_DEPTH_CAP,
};
use super::layout_local::{
    def_kind_str, label_of, resolve_resource_id_local, variant_case_flats_local,
};
use super::{
    handle_slot_i32, resolve_labels, scalar_lower, type_mismatch, unsupported_overflow,
    ResourceCtx, WireKind,
};

// -----------------------------------------------------------------------------
// Memory-free flat lift / lower for the canon-lower trampoline.
//
// Holdout 3: the canon-lower `HostFuncCallback` synthesized in
// `synthesize_canon_lower_func` runs inside the guest's core call and
// has no engine handle.  `string` / `list` and any aggregate whose
// flat form leaks memory pointers require engine access to read guest
// memory or drive realloc, which the callback surface cannot provide
// today (see the trampoline notes in `mint_host_callback_handle`).
//
// These walkers cover the remaining shape space: prims + own / borrow
// + aggregates whose entire transitive flat form uses only i32 / i64
// / f32 / f64 slots.  That widens canon-lower's scalar-only ceiling
// to admit interface funcs whose signatures use enums, flags,
// records, tuples, options, results, and variants over flat leaves —
// without touching the engine-access architecture.
// -----------------------------------------------------------------------------

/// Whether a value type's transitive flat form is memory-free — i.e.
/// no `string` / `list` / `error-context` leaves and no aggregate
/// arm whose canonical flattening would inject a memory pointer.
///
/// Used at synthesis time to gate the canon-lower trampoline path:
/// `true` means the memory-free walkers below can round-trip the
/// value; `false` means the trampoline must refuse with a diagnostic
/// naming the offending leaf.
///
/// `local_types` (optional) provides an override map that resolves
/// interface-local Refs against the interface's own type space rather
/// than the outer component's.  Populated by
/// [`crate::resolve_interface_func_slot`] when the canon-lower target
/// projects out of an instance-typed import; empty (`None` / `&[]`)
/// for bare func-typed imports whose Refs live in the outer space.
pub(crate) fn is_flat_only_type(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
) -> Result<bool, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    is_flat_only_type_guarded(component, local_types, vt, &mut visited)
}

pub(super) fn is_flat_only_type_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    visited: &mut RefVisited,
) -> Result<bool, RuntimeError> {
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match vt {
        ValType::Prim(p) => Ok(is_flat_only_prim(*p)),
        ValType::Ref(idx) => {
            let local_hit = local_types
                .and_then(|lts| lts.get(idx.0 as usize))
                .and_then(Option::as_ref);
            let scope = if local_hit.is_some() {
                RefScope::Local
            } else {
                RefScope::Outer
            };
            if !visited.insert((scope, idx.0)) {
                return Err(recursion_error(*idx));
            }
            let td = resolve_local_or_outer(component, local_types, *idx)?;
            let out = match td.as_ref() {
                TypeDef::Defined(dvt) => {
                    is_flat_only_def_guarded(component, local_types, dvt, visited)
                }
                _ => Ok(false),
            };
            visited.remove(&(scope, idx.0));
            out
        }
    }
}

// resolve_local_or_outer / resolve_local_or_outer_public were lifted to
// `super::guards`; see that module for the current definitions.

const fn is_flat_only_prim(p: PrimValType) -> bool {
    matches!(
        p,
        PrimValType::Bool
            | PrimValType::S8
            | PrimValType::U8
            | PrimValType::S16
            | PrimValType::U16
            | PrimValType::S32
            | PrimValType::U32
            | PrimValType::S64
            | PrimValType::U64
            | PrimValType::F32
            | PrimValType::F64
            | PrimValType::Char
    )
}

pub(super) fn is_flat_only_def_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    dvt: &DefValType,
    visited: &mut RefVisited,
) -> Result<bool, RuntimeError> {
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match dvt {
        DefValType::Prim(p) => Ok(is_flat_only_prim(*p)),
        DefValType::Record(fields) => {
            for f in fields {
                if !is_flat_only_type_guarded(component, local_types, &f.ty, visited)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        DefValType::Tuple(elements) => {
            for e in elements {
                if !is_flat_only_type_guarded(component, local_types, e, visited)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        DefValType::Variant(cases) => {
            for c in cases {
                if let Some(payload) = &c.ty {
                    if !is_flat_only_type_guarded(component, local_types, payload, visited)? {
                        return Ok(false);
                    }
                }
            }
            Ok(true)
        }
        DefValType::Option(inner) => {
            is_flat_only_type_guarded(component, local_types, inner, visited)
        }
        DefValType::Result { ok, err } => {
            if let Some(v) = ok {
                if !is_flat_only_type_guarded(component, local_types, v, visited)? {
                    return Ok(false);
                }
            }
            if let Some(v) = err {
                if !is_flat_only_type_guarded(component, local_types, v, visited)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        DefValType::Enum(_) | DefValType::Flags(_) => Ok(true),
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(true),
        // `list` and `string` inject a `(ptr, len)` pair that the
        // trampoline would have to dereference against guest memory.
        DefValType::List(_) => Ok(false),
        _ => Ok(false),
    }
}

// FLATTEN_RECURSION_DEPTH_CAP / RefScope / RefVisited / recursion_error /
// recursion_error_diag / depth_error moved to `super::guards` as part of
// the 7/7-split follow-up (extract shared depth-guard scaffolding).

/// Local-space-aware [`flatten_vt`] used by the memory-free walkers.
///
/// `local_types` (optional) is consulted before falling back to the
/// outer component's `types_by_idx` for `ValType::Ref` resolution.
///
/// **Cycle-guarded.** The public entry point mints an empty
/// [`RefVisited`] set and delegates to
/// [`flatten_vt_local_guarded`]. Every `ValType::Ref` descent inserts
/// `(scope, idx.0)` before recursing and removes it after; a duplicate
/// hit surfaces [`recursion_error`] rather than blowing the guest
/// wasm stack. This is the safety-net the pre-fix walker lacked when
/// cross-scope `Alias::InstanceExport` projection substituted an
/// outer TypeIdx that landed on a slot whose body re-projected back
/// through the same alias — each projection call had its own visited
/// set, so the loop only surfaced as
/// `RangeError: Maximum call stack size exceeded` on V8 (DuckLink
/// smoke-boot, 2026-08-08).
pub(crate) fn flatten_vt_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
) -> Result<Vec<CoreFlatType>, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    flatten_vt_local_guarded(component, local_types, vt, &mut visited)
}

pub(super) fn flatten_vt_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    visited: &mut RefVisited,
) -> Result<Vec<CoreFlatType>, RuntimeError> {
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match vt {
        ValType::Prim(p) => Ok(wasmcm_canonical::flatten(p)),
        ValType::Ref(idx) => {
            // Resource-typed refs in value position flatten to a single
            // i32 handle, same as own/borrow. Route through
            // `resolve_resource_slot` first so aliased/imported
            // projections resolve too (see flatten_vt for the analog).
            //
            // Interface-local override wins over the outer resource
            // check. Instance-type-body Refs point at the interface's
            // *local* type space; the outer's `types_by_idx` at the
            // same numeric index is an unrelated slot, and a multi-
            // shim WAC composition routinely mints outer resources at
            // low indices that overlap the shim interface's inline
            // list / result / func-type slots. When `local_types[idx]`
            // has a materialised body we treat that as authoritative
            // and defer the resource-slot fallback to the resolver
            // branch below; the `TypeDef::Resource` arm still catches
            // a genuinely resource-typed local override with the same
            // `[i32]` handle flat.
            let local_hit = local_types
                .and_then(|lts| lts.get(idx.0 as usize))
                .and_then(Option::as_ref);
            if local_hit.is_none() && crate::resolve_resource_slot(component, *idx).is_some() {
                return Ok(vec![CoreFlatType::I32]);
            }
            let scope = if local_hit.is_some() {
                RefScope::Local
            } else {
                RefScope::Outer
            };
            if !visited.insert((scope, idx.0)) {
                #[cfg(feature = "runtime-guest-diag-recursion")]
                {
                    let resolved_kind = match resolve_local_or_outer(component, local_types, *idx) {
                        Ok(cow) => match cow.as_ref() {
                            TypeDef::Defined(_) => "Defined",
                            TypeDef::Resource(_) => "Resource",
                            TypeDef::Func(_) => "Func",
                            TypeDef::Component(_) => "Component",
                            TypeDef::Instance(_) => "Instance",
                        },
                        Err(_) => "resolve-failed",
                    };
                    return Err(recursion_error_diag(*idx, scope, visited, resolved_kind));
                }
                #[cfg(not(feature = "runtime-guest-diag-recursion"))]
                return Err(recursion_error(*idx));
            }
            let resolved = resolve_local_or_outer(component, local_types, *idx)?;
            let flat = match resolved.as_ref() {
                TypeDef::Defined(dvt) => {
                    flatten_def_local_guarded(component, local_types, dvt, visited)
                }
                TypeDef::Resource(_) => Ok(vec![CoreFlatType::I32]),
                TypeDef::Func(_) => Err(RuntimeError::Unsupported(format!(
                    "type index {} resolves to a functype in value position (local)",
                    idx.0
                ))),
                TypeDef::Component(_) => Err(RuntimeError::Unsupported(format!(
                    "type index {} resolves to a componenttype in value position (local)",
                    idx.0
                ))),
                TypeDef::Instance(_) => Err(RuntimeError::Unsupported(format!(
                    "type index {} resolves to an instancetype in value position (local)",
                    idx.0
                ))),
            };
            visited.remove(&(scope, idx.0));
            flat
        }
    }
}

pub(super) fn flatten_def_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    dvt: &DefValType,
    visited: &mut RefVisited,
) -> Result<Vec<CoreFlatType>, RuntimeError> {
    use wasmcm_canonical::{
        flatten_enum, flatten_flags, flatten_list, flatten_record, flatten_tuple, flatten_variant,
    };
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match dvt {
        DefValType::Prim(p) => Ok(wasmcm_canonical::flatten(p)),
        DefValType::Record(fields) => {
            let mut flats: Vec<Vec<CoreFlatType>> = Vec::with_capacity(fields.len());
            for f in fields {
                flats.push(flatten_vt_local_guarded(
                    component,
                    local_types,
                    &f.ty,
                    visited,
                )?);
            }
            Ok(flatten_record(flats.iter().map(Vec::as_slice)))
        }
        DefValType::Tuple(elements) => {
            let mut flats: Vec<Vec<CoreFlatType>> = Vec::with_capacity(elements.len());
            for e in elements {
                flats.push(flatten_vt_local_guarded(
                    component,
                    local_types,
                    e,
                    visited,
                )?);
            }
            Ok(flatten_tuple(flats.iter().map(Vec::as_slice)))
        }
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Flags(labels) => Ok(flatten_flags(labels.len() as u32)),
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Enum(cases) => Ok(flatten_enum(cases.len() as u32)),
        DefValType::List(_) => Ok(flatten_list()),
        DefValType::Variant(cases) => {
            let mut case_flats: Vec<Option<Vec<CoreFlatType>>> = Vec::with_capacity(cases.len());
            for c in cases {
                match &c.ty {
                    None => case_flats.push(None),
                    Some(vt) => {
                        case_flats.push(Some(flatten_vt_local_guarded(
                            component,
                            local_types,
                            vt,
                            visited,
                        )?));
                    }
                }
            }
            let borrowed: Vec<Option<&[CoreFlatType]>> =
                case_flats.iter().map(|o| o.as_deref()).collect();
            Ok(flatten_variant(&borrowed))
        }
        DefValType::Option(inner) => {
            let some_flat = flatten_vt_local_guarded(component, local_types, inner, visited)?;
            let borrowed: [Option<&[CoreFlatType]>; 2] = [None, Some(&some_flat)];
            Ok(flatten_variant(&borrowed))
        }
        DefValType::Result { ok, err } => {
            let ok_flat = match ok {
                None => None,
                Some(v) => Some(flatten_vt_local_guarded(
                    component,
                    local_types,
                    v,
                    visited,
                )?),
            };
            let err_flat = match err {
                None => None,
                Some(v) => Some(flatten_vt_local_guarded(
                    component,
                    local_types,
                    v,
                    visited,
                )?),
            };
            let borrowed: [Option<&[CoreFlatType]>; 2] = [ok_flat.as_deref(), err_flat.as_deref()];
            Ok(flatten_variant(&borrowed))
        }
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(vec![CoreFlatType::I32]),
        // See flatten_def's Stream/Future/ErrorContext arm — same wire
        // shape (i32 handle).
        DefValType::Stream(_) | DefValType::Future(_) | DefValType::ErrorContext => {
            Ok(vec![CoreFlatType::I32])
        }
        other => Err(RuntimeError::Unsupported(format!(
            "flatten not implemented for {}",
            def_kind_str(other)
        ))),
    }
}

/// Lift a `ComponentValue` out of a flat core-value slice without
/// consulting guest memory. Refuses on `string` / `list` and on any
/// aggregate arm the trampoline's memory-free ceiling excludes.
///
/// Advances `cursor` by the number of flat slots consumed.
///
/// `local_types` overrides `ValType::Ref` resolution against the
/// interface's own type space (holdout-3).  Pass `None` (or `&[]`)
/// when Refs live in the outer component.
#[allow(clippy::too_many_lines)]
pub(crate) fn lift_flat_component_value_memfree(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    core_vals: &[CoreValue],
    cursor: &mut usize,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    let flat = flatten_vt_local(component, local_types, vt)?;
    let start = *cursor;
    let end = start
        .checked_add(flat.len())
        .ok_or_else(|| unsupported_overflow("flat cursor"))?;
    if end > core_vals.len() {
        return Err(RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: flat.len(),
            found: core_vals.len().saturating_sub(start),
        }));
    }
    let slice = &core_vals[start..end];
    *cursor = end;

    if let ValType::Prim(p) = vt {
        return match p {
            PrimValType::String => Err(RuntimeError::Unsupported(
                "canon-lower memory-free lift: `string` needs guest memory access".into(),
            )),
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "canon-lower memory-free lift: `error-context` is deferred (M12a)".into(),
            )),
            _ => Ok(wasmcm_canonical::flat_lift(p, slice)?),
        };
    }
    let ValType::Ref(idx) = vt else {
        unreachable!("ValType::Prim handled above");
    };
    let td = resolve_local_or_outer(component, local_types, *idx)?;
    let dvt = match td.as_ref() {
        TypeDef::Defined(dvt) => dvt,
        other => {
            return Err(RuntimeError::Unsupported(format!(
                "canon-lower memory-free lift: type index {} does not resolve to a \
                 defined value type (chased to {:?})",
                idx.0, other
            )));
        }
    };
    match dvt {
        DefValType::Prim(p) => match p {
            PrimValType::String => Err(RuntimeError::Unsupported(
                "canon-lower memory-free lift: `string` needs guest memory access".into(),
            )),
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "canon-lower memory-free lift: `error-context` is deferred (M12a)".into(),
            )),
            _ => Ok(wasmcm_canonical::flat_lift(p, slice)?),
        },
        DefValType::Record(fields) => {
            let mut sub_cursor = 0usize;
            let mut out = Vec::with_capacity(fields.len());
            for f in fields {
                let name = label_of(component, f.name)?.to_string();
                let v = lift_flat_component_value_memfree(
                    component,
                    local_types,
                    &f.ty,
                    slice,
                    &mut sub_cursor,
                    resources,
                )?;
                out.push((name, v));
            }
            Ok(ComponentValue::Record(out))
        }
        DefValType::Tuple(elements) => {
            let mut sub_cursor = 0usize;
            let mut out = Vec::with_capacity(elements.len());
            for elem in elements {
                let v = lift_flat_component_value_memfree(
                    component,
                    local_types,
                    elem,
                    slice,
                    &mut sub_cursor,
                    resources,
                )?;
                out.push(v);
            }
            Ok(ComponentValue::Tuple(out))
        }
        DefValType::Flags(labels) => {
            let label_strs = resolve_labels(component, labels)?;
            let borrowed: Vec<&str> = label_strs.iter().map(String::as_str).collect();
            let mut sub_cursor = 0usize;
            Ok(wasmcm_canonical::flat_lift_flags(
                &borrowed,
                slice,
                &mut sub_cursor,
            )?)
        }
        DefValType::Enum(cases) => {
            let case_strs = resolve_labels(component, cases)?;
            let borrowed: Vec<&str> = case_strs.iter().map(String::as_str).collect();
            let mut sub_cursor = 0usize;
            Ok(wasmcm_canonical::flat_lift_enum(
                &borrowed,
                slice,
                &mut sub_cursor,
            )?)
        }
        DefValType::List(_) => Err(RuntimeError::Unsupported(
            "canon-lower memory-free lift: `list<T>` needs guest memory access".into(),
        )),
        DefValType::Variant(cases) => {
            lift_flat_variant_memfree(component, local_types, cases, slice, resources)
        }
        DefValType::Option(inner) => {
            let some_flat = flatten_vt_local(component, local_types, inner)?;
            let smuggled: core::cell::RefCell<Option<RuntimeError>> =
                core::cell::RefCell::new(None);
            let mut sub_cursor = 0usize;
            let out = wasmcm_canonical::flat_lift_option(
                &some_flat,
                slice,
                &mut sub_cursor,
                |coerced_slots| {
                    let mut c = 0usize;
                    match lift_flat_component_value_memfree(
                        component,
                        local_types,
                        inner,
                        coerced_slots,
                        &mut c,
                        resources,
                    ) {
                        Ok(v) => Ok(v),
                        Err(e) => {
                            *smuggled.borrow_mut() = Some(e);
                            Err(CanonError::TypeMismatch {
                                expected: "runtime error smuggled",
                                found: "runtime error smuggled",
                            })
                        }
                    }
                },
            );
            if let Some(re) = smuggled.into_inner() {
                return Err(re);
            }
            Ok(out?)
        }
        DefValType::Result { ok, err } => {
            let ok_flat = match ok {
                None => None,
                Some(v) => Some(flatten_vt_local(component, local_types, v)?),
            };
            let err_flat = match err {
                None => None,
                Some(v) => Some(flatten_vt_local(component, local_types, v)?),
            };
            let cases_for_lift: [(&str, Option<&[CoreFlatType]>); 2] =
                [("ok", ok_flat.as_deref()), ("err", err_flat.as_deref())];
            let smuggled: core::cell::RefCell<Option<RuntimeError>> =
                core::cell::RefCell::new(None);
            let mut sub_cursor = 0usize;
            let variant = wasmcm_canonical::flat_lift_variant(
                &cases_for_lift,
                slice,
                &mut sub_cursor,
                |case_idx, coerced_slots| {
                    let payload_ty = if case_idx == 0 {
                        ok.as_deref().ok_or(CanonError::TypeMismatch {
                            expected: "result ok payload declared",
                            found: "no ok type but callback fired for ok",
                        })?
                    } else {
                        err.as_deref().ok_or(CanonError::TypeMismatch {
                            expected: "result err payload declared",
                            found: "no err type but callback fired for err",
                        })?
                    };
                    let mut c = 0usize;
                    match lift_flat_component_value_memfree(
                        component,
                        local_types,
                        payload_ty,
                        coerced_slots,
                        &mut c,
                        resources,
                    ) {
                        Ok(v) => Ok(v),
                        Err(e) => {
                            *smuggled.borrow_mut() = Some(e);
                            Err(CanonError::TypeMismatch {
                                expected: "runtime error smuggled",
                                found: "runtime error smuggled",
                            })
                        }
                    }
                },
            );
            if let Some(re) = smuggled.into_inner() {
                return Err(re);
            }
            Ok(wasmcm_canonical::variant_to_result(variant?)?)
        }
        // Wall 15: handle-typed leaves — read the single-slot i32 and
        // adopt it as either a STD-canon-ABI handle-index or a fresh
        // M6-mode rep. See [`ResourceCtx::adopt_wire_handle`].
        DefValType::Own(target) => {
            let raw = handle_slot_i32(slice)?;
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let handle = resources.adopt_wire_handle(id, raw)?;
            Ok(ComponentValue::Own(handle))
        }
        DefValType::Borrow(target) => {
            let raw = handle_slot_i32(slice)?;
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let handle = resources.adopt_wire_handle(id, raw)?;
            Ok(ComponentValue::Borrow(handle))
        }
        // Path B (M12d follow-up): a `stream<T?>`/`future<T?>` return
        // is a single-slot i32 handle into the runtime's Stream/Future
        // table. We lift it verbatim — the JS-side consumer drives
        // `canon stream.read` against the handle via a runtime-guest
        // export. Element-typed in-band lifting (Path A) is deferred.
        DefValType::Stream(_) => {
            let raw = handle_slot_i32(slice)?;
            Ok(ComponentValue::Stream(raw))
        }
        DefValType::Future(_) => {
            let raw = handle_slot_i32(slice)?;
            Ok(ComponentValue::Future(raw))
        }
        other => Err(RuntimeError::Unsupported(format!(
            "canon-lower memory-free lift: unsupported shape {}",
            def_kind_str(other)
        ))),
    }
}

pub(super) fn lift_flat_variant_memfree(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[VariantCase],
    slice: &[CoreValue],
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    let case_flats = variant_case_flats_local(component, local_types, cases)?;
    let labels: Vec<String> = cases
        .iter()
        .map(|c| label_of(component, c.name).map(ToString::to_string))
        .collect::<Result<_, _>>()?;
    let borrowed: Vec<Option<&[CoreFlatType]>> = case_flats.iter().map(|o| o.as_deref()).collect();
    let cases_for_lift: Vec<(&str, Option<&[CoreFlatType]>)> = labels
        .iter()
        .zip(borrowed.iter())
        .map(|(l, f)| (l.as_str(), *f))
        .collect();

    let smuggled: core::cell::RefCell<Option<RuntimeError>> = core::cell::RefCell::new(None);
    let mut sub_cursor = 0usize;
    let out = wasmcm_canonical::flat_lift_variant(
        &cases_for_lift,
        slice,
        &mut sub_cursor,
        |case_idx, coerced_slots| {
            let payload_ty = cases[case_idx]
                .ty
                .as_ref()
                .expect("callback only fires when case has payload");
            let mut c = 0usize;
            match lift_flat_component_value_memfree(
                component,
                local_types,
                payload_ty,
                coerced_slots,
                &mut c,
                resources,
            ) {
                Ok(v) => Ok(v),
                Err(e) => {
                    *smuggled.borrow_mut() = Some(e);
                    Err(CanonError::TypeMismatch {
                        expected: "runtime error smuggled",
                        found: "runtime error smuggled",
                    })
                }
            }
        },
    );
    if let Some(re) = smuggled.into_inner() {
        return Err(re);
    }
    Ok(out?)
}

/// Lower a `ComponentValue` into a flat core-value sequence without
/// touching guest memory.  Mirror of
/// [`lift_flat_component_value_memfree`].
#[allow(clippy::too_many_lines)]
pub(crate) fn lower_flat_component_value_memfree(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    value: &ComponentValue,
    resources: &mut ResourceCtx<'_>,
) -> Result<Vec<CoreValue>, RuntimeError> {
    if let ValType::Prim(p) = vt {
        return match p {
            PrimValType::String => Err(RuntimeError::Unsupported(
                "canon-lower memory-free lower: `string` needs guest memory access".into(),
            )),
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "canon-lower memory-free lower: `error-context` is deferred (M12a)".into(),
            )),
            _ => Ok(scalar_lower(vt, value)?),
        };
    }
    let ValType::Ref(idx) = vt else {
        unreachable!("ValType::Prim handled above");
    };
    let td = resolve_local_or_outer(component, local_types, *idx)?;
    let dvt = match td.as_ref() {
        TypeDef::Defined(dvt) => dvt,
        other => {
            return Err(RuntimeError::Unsupported(format!(
                "canon-lower memory-free lower: type index {} does not resolve to a \
                 defined value type (chased to {:?})",
                idx.0, other
            )));
        }
    };
    match dvt {
        DefValType::Prim(p) => match p {
            PrimValType::String => Err(RuntimeError::Unsupported(
                "canon-lower memory-free lower: `string` needs guest memory access".into(),
            )),
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "canon-lower memory-free lower: `error-context` is deferred (M12a)".into(),
            )),
            _ => Ok(scalar_lower(&ValType::Prim(*p), value)?),
        },
        DefValType::Record(fields) => {
            let ComponentValue::Record(field_values) = value else {
                return Err(type_mismatch("record", value));
            };
            if field_values.len() != fields.len() {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "record with declared field count",
                    found: "record with mismatched field count",
                }));
            }
            let mut out = Vec::new();
            for (declared, (val_name, val)) in fields.iter().zip(field_values.iter()) {
                let decl_name = label_of(component, declared.name)?;
                if decl_name != val_name.as_str() {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "record field name matches type declaration",
                        found: "record field name mismatch",
                    }));
                }
                let mut sub = lower_flat_component_value_memfree(
                    component,
                    local_types,
                    &declared.ty,
                    val,
                    resources,
                )?;
                out.append(&mut sub);
            }
            Ok(out)
        }
        DefValType::Tuple(elements) => {
            let ComponentValue::Tuple(element_values) = value else {
                return Err(type_mismatch("tuple", value));
            };
            if element_values.len() != elements.len() {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "tuple with declared element count",
                    found: "tuple with mismatched element count",
                }));
            }
            let mut out = Vec::new();
            for (elem_ty, val) in elements.iter().zip(element_values.iter()) {
                let mut sub = lower_flat_component_value_memfree(
                    component,
                    local_types,
                    elem_ty,
                    val,
                    resources,
                )?;
                out.append(&mut sub);
            }
            Ok(out)
        }
        DefValType::Flags(labels) => {
            let label_strs = resolve_labels(component, labels)?;
            let borrowed: Vec<&str> = label_strs.iter().map(String::as_str).collect();
            Ok(wasmcm_canonical::flat_lower_flags(&borrowed, value)?)
        }
        DefValType::Enum(cases) => {
            let case_strs = resolve_labels(component, cases)?;
            let borrowed: Vec<&str> = case_strs.iter().map(String::as_str).collect();
            Ok(wasmcm_canonical::flat_lower_enum(&borrowed, value)?)
        }
        DefValType::List(_) => Err(RuntimeError::Unsupported(
            "canon-lower memory-free lower: `list<T>` needs guest memory access".into(),
        )),
        DefValType::Variant(cases) => {
            lower_flat_variant_memfree(component, local_types, cases, value, resources)
        }
        DefValType::Option(inner) => {
            let some_flat = flatten_vt_local(component, local_types, inner)?;
            let mut sub_err: Option<RuntimeError> = None;
            let out = wasmcm_canonical::flat_lower_option(&some_flat, value, |pv| {
                match lower_flat_component_value_memfree(
                    component,
                    local_types,
                    inner,
                    pv,
                    resources,
                ) {
                    Ok(v) => Ok(v),
                    Err(e) => {
                        sub_err = Some(e);
                        Err(CanonError::TypeMismatch {
                            expected: "runtime error smuggled",
                            found: "runtime error smuggled",
                        })
                    }
                }
            });
            if let Some(e) = sub_err {
                return Err(e);
            }
            Ok(out?)
        }
        DefValType::Result { ok, err } => {
            let ok_flat = match ok {
                None => None,
                Some(v) => Some(flatten_vt_local(component, local_types, v)?),
            };
            let err_flat = match err {
                None => None,
                Some(v) => Some(flatten_vt_local(component, local_types, v)?),
            };
            let variant = wasmcm_canonical::result_to_variant(value)?;
            let cases_for_lower: [(&str, Option<&[CoreFlatType]>); 2] =
                [("ok", ok_flat.as_deref()), ("err", err_flat.as_deref())];
            let mut sub_err: Option<RuntimeError> = None;
            let out =
                wasmcm_canonical::flat_lower_variant(&cases_for_lower, &variant, |case_idx, pv| {
                    let payload_ty = if case_idx == 0 {
                        ok.as_deref().ok_or(CanonError::TypeMismatch {
                            expected: "result ok payload declared",
                            found: "no ok type but ok arm carries a payload",
                        })?
                    } else {
                        err.as_deref().ok_or(CanonError::TypeMismatch {
                            expected: "result err payload declared",
                            found: "no err type but err arm carries a payload",
                        })?
                    };
                    match lower_flat_component_value_memfree(
                        component,
                        local_types,
                        payload_ty,
                        pv,
                        resources,
                    ) {
                        Ok(v) => Ok(v),
                        Err(e) => {
                            sub_err = Some(e);
                            Err(CanonError::TypeMismatch {
                                expected: "runtime error smuggled",
                                found: "runtime error smuggled",
                            })
                        }
                    }
                });
            if let Some(e) = sub_err {
                return Err(e);
            }
            Ok(out?)
        }
        // Wall 15: emit the handle's raw i32 (standard Canonical-ABI
        // wire) so wit-bindgen-compiled counterparts' subsequent
        // `canon.resource.rep/drop` lookups resolve to the same
        // entry. See [`ResourceCtx::wire_of_by_id`].
        DefValType::Own(target) => {
            let ComponentValue::Own(handle) = value else {
                return Err(type_mismatch("own", value));
            };
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let raw = resources.wire_of_by_id(id, *handle, WireKind::Own)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(vec![CoreValue::I32(raw as i32)])
        }
        DefValType::Borrow(target) => {
            let ComponentValue::Borrow(handle) = value else {
                return Err(type_mismatch("borrow", value));
            };
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let raw = resources.wire_of_by_id(id, *handle, WireKind::Borrow)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(vec![CoreValue::I32(raw as i32)])
        }
        other => Err(RuntimeError::Unsupported(format!(
            "canon-lower memory-free lower: unsupported shape {}",
            def_kind_str(other)
        ))),
    }
}

pub(super) fn lower_flat_variant_memfree(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[VariantCase],
    value: &ComponentValue,
    resources: &mut ResourceCtx<'_>,
) -> Result<Vec<CoreValue>, RuntimeError> {
    let case_flats = variant_case_flats_local(component, local_types, cases)?;
    let labels: Vec<String> = cases
        .iter()
        .map(|c| label_of(component, c.name).map(ToString::to_string))
        .collect::<Result<_, _>>()?;
    let borrowed: Vec<Option<&[CoreFlatType]>> = case_flats.iter().map(|o| o.as_deref()).collect();
    let cases_for_lower: Vec<(&str, Option<&[CoreFlatType]>)> = labels
        .iter()
        .zip(borrowed.iter())
        .map(|(l, f)| (l.as_str(), *f))
        .collect();

    let mut sub_err: Option<RuntimeError> = None;
    let out = wasmcm_canonical::flat_lower_variant(&cases_for_lower, value, |case_idx, pv| {
        let payload_ty = cases[case_idx]
            .ty
            .as_ref()
            .expect("callback only fires when case has payload");
        match lower_flat_component_value_memfree(component, local_types, payload_ty, pv, resources)
        {
            Ok(v) => Ok(v),
            Err(e) => {
                sub_err = Some(e);
                Err(CanonError::TypeMismatch {
                    expected: "runtime error smuggled",
                    found: "runtime error smuggled",
                })
            }
        }
    });
    if let Some(e) = sub_err {
        return Err(e);
    }
    Ok(out?)
}
