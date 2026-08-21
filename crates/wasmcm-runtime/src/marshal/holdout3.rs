//! Holdout 3: memory-free + memory-mode flat lift / lower for the
//! canon-lower trampoline.
//!
//! Extracted from `marshal/mod.rs` per the marshal.rs split plan
//! (7/7 — the final extraction). Cluster boundary matches the
//! source's own two section headers:
//!
//! - `// --- Memory-free flat lift / lower for the canon-lower
//!   trampoline` (Holdout 3): walkers that cover prims + own/borrow
//!   + aggregates whose transitive flat form uses only
//!   i32/i64/f32/f64 slots. Runs inside the guest's core call with
//!   NO engine handle, so any `string` / `list` / memory-touching
//!   leaf refuses at synthesis time.
//! - `// --- Memory-mode flat lift / lower for the canon-lower
//!   trampoline (holdout-3 memory-mode follow-up)`: `&dyn HostEngine`-
//!   flavoured mirrors (`*_dyn` variants) that extend canon-lower to
//!   admit signatures needing memory access.
//!
//! Public `pub(crate)` entries:
//! - `is_flat_only_type`, `resolve_local_or_outer_public`,
//!   `flatten_vt_local`, `lift_flat_component_value_memfree`,
//!   `lower_flat_component_value_memfree`, `call_realloc_dyn`,
//!   `load_string_dyn`, `load_value_at_dyn`, `store_value_at_dyn`,
//!   `lift_flat_component_value_memfull`,
//!   `lower_flat_component_value_memfull`.

use alloc::borrow::Cow;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use wasmcm_canonical::{
    align_up, alignment, alignment_list, alignment_of_enum, alignment_of_flags,
    alignment_of_record, alignment_of_tuple, alignment_of_variant, discriminant_size,
    flatten, flatten_enum, flatten_flags, flatten_list, flatten_record, flatten_tuple,
    flatten_variant, size_of, size_of_enum, size_of_flags, size_of_list, size_of_record,
    size_of_tuple, size_of_variant, variant_payload_offset, CanonError, ComponentValue,
    CoreFlatType, CoreValue, FieldLayout, ResourceHandle, StringEncoding,
    CANON_ABI_MAX_STRING_BYTES, UTF16_TAG,
};
use wasmcm_host_api::{FuncHandle, HostEngine, MemoryHandle, Value};
use wasmcm_ir::{
    Alias, Component, DefValType, PrimValType, RecordField, ResourceId, ResourceType,
    TypeDef, TypeIdx, ValType, VariantCase,
};

use crate::{CanonResourceRegistry, RuntimeError, SharedResourceRegistry};

// Note: holdout3.rs OWNS RefScope / RefVisited / FLATTEN_RECURSION_DEPTH_CAP /
// depth_error / recursion_error / resolve_local_or_outer — the depth-guard
// scaffolding sibling submodules import via `super::holdout3::X`. So this
// module does NOT import them from super:: (they're local).
use super::{
    align_of_vt, call_realloc, cv_to_host, decode_string, encode_string, field_layout_vt,
    flatten_vt, from_host_values, handle_slot_i32, host_to_cv, load_list, load_string,
    load_value_at, lower_flat_value, lift_flat_value, pair_i32, record_field_layouts,
    resolve_def, resolve_labels, scalar_lower, size_of_vt,
    store_value_at, to_host_values, tuple_element_layouts, type_mismatch,
    unsupported_missing, unsupported_overflow, variant_case_flats, variant_case_index,
    variant_payload_layouts, ResourceCtx, WireKind,
};
use super::layout_local::{
    align_of_vt_local, def_kind_str, label_of, resolve_resource_id_local, size_of_vt_local,
    variant_case_flats_local, variant_payload_layouts_local,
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

/// Crate-visible re-export of [`resolve_local_or_outer`] so
/// `lib.rs`'s memory-mode shape walker can chase Refs against the
/// same interface-local override the memfree lift / lower use.
pub(crate) fn resolve_local_or_outer_public<'a>(
    component: &'a Component,
    local_types: Option<&'a [Option<TypeDef>]>,
    idx: TypeIdx,
) -> Result<Cow<'a, TypeDef>, RuntimeError> {
    resolve_local_or_outer(component, local_types, idx)
}

/// Two-tier ref resolver: check `local_types` first when present
/// (holdout-3 interface-local space), fall back to the outer
/// component's `types_by_idx`.
///
/// **Cow return.** Almost every resolution path is a borrow into
/// `component.types` / the caller's `local_types`. The exception is
/// [`crate::project_instance_body_type_export_inlined`], invoked when
/// the requested slot's origin is
/// `Alias::InstanceExport { sort: Type, .. }` — that helper
/// materialises a fresh, self-contained `TypeDef` where every inner
/// source-instance-local `Ref` has been rewritten to an outer TypeIdx
/// (or inlined to a Prim leaf). We return that as `Cow::Owned` so
/// callers can consume `&TypeDef` uniformly regardless of provenance.
/// See the design note on
/// [`crate::project_instance_body_type_export_inlined`] for why the
/// projection cannot hand back a borrow.
pub(super) fn resolve_local_or_outer<'a>(
    component: &'a Component,
    local_types: Option<&'a [Option<TypeDef>]>,
    idx: TypeIdx,
) -> Result<Cow<'a, TypeDef>, RuntimeError> {
    // wasmos ADR-0026 F.6 (2026-08-10): synthetic-marker check comes
    // FIRST, before the local_types lookup — synthetic TypeIdx values
    // never overlap the wire-parsed idx space (their high bit is set,
    // real wire idx values are well under 2^31), so they can't
    // legitimately match a local_types slot either. Dispatch to the
    // Component's synthetic sidecar; return the cloned entry as
    // `Cow::Owned`.
    if idx.is_synthetic() {
        if let Some(td) = component.resolve_synthetic(idx) {
            return Ok(Cow::Owned(td));
        }
        return Err(RuntimeError::Unsupported(alloc::format!(
            "synthetic TypeIdx({:#x}) has no matching entry in the \
             Component's synthetic_type_store — a projection produced \
             a synthetic idx that the store has since forgotten (or a \
             stale idx crossed Component boundaries)",
            idx.0
        )));
    }
    if let Some(lts) = local_types {
        if let Some(slot) = lts.get(idx.0 as usize) {
            if let Some(td) = slot.as_ref() {
                return Ok(Cow::Borrowed(td));
            }
        }
    }
    // Wall 10c: the outer-fallback path used to route only through
    // [`crate::resolve_type_def`], which returns `Some` only for
    // `Origin::Definition` slots. Any `Ref(TypeIdx(k))` whose outer
    // `types_by_idx[k]` origin is `Origin::Alias(_)` — introduced by
    // wit-bindgen when the enclosing func's params or results
    // transitively `use pkg:iface.{some-type}` (or its `type X = Y`
    // sugar) at component-level — landed on that None arm and
    // surfaced as "value type references type index N which is
    // outside the outer component's type space" even when the alias
    // chain resolves cleanly through
    // [`crate::resolve_type_def_alias_ref`] to a `Definition(k)`
    // slot in the same outer type space.
    //
    // The M12c task.return trampoline synthesis (Endive smoke-ladder
    // rung, 2026-07-27) is the concrete surface: its `result: Some(
    // Ref(TypeIdx(42)))` chases into a body containing
    // `Ref(TypeIdx(20))`, and `types_by_idx[20].origin = Alias(_)`
    // pointing at another Definition slot one hop away. Fall back
    // to the alias-chasing borrow variant before erroring out.
    if let Some(td) = crate::resolve_type_def(component, idx) {
        return Ok(Cow::Borrowed(td));
    }
    if let Some(td) = crate::resolve_type_def_alias_ref(component, idx) {
        return Ok(Cow::Borrowed(td));
    }
    // Cross-scope InstanceExport projection (2026-07-27, Endive rung
    // after Alias(InstanceExport{sort:Type}) fell out of the earlier
    // borrow-returning walkers). Approach (A) from the design note on
    // `resolve_type_def_alias_ref` — recursive Ref inliner returning
    // an owned `TypeDef` whose inner refs are rewritten to outer-scope
    // TypeIdx / Prim leaves. Cycle-guarded via a fresh `visited`
    // BTreeSet — the previous attempt's stack blow-out was caused by
    // an inner Ref numerically colliding with an unrelated outer slot;
    // the projection helper rewrites Refs BEFORE they can be handed
    // back to the outer walker so that pathological chain is impossible
    // by construction, and the BTreeSet is a belt-and-braces guard
    // against a component whose type export body cycles back through
    // the same (instance, name) pair.
    if let Some(resolved) = component.types_by_idx.get(idx.0 as usize) {
        if let wasmcm_ir::Origin::Alias(k) = resolved.origin {
            if let Some(wasmcm_ir::Alias::InstanceExport {
                sort: wasmcm_ir::SortTag::Type,
                instance,
                name,
            }) = component.aliases.get(k as usize)
            {
                let mut visited: BTreeSet<(u32, wasmcm_ir::StringId)> = BTreeSet::new();
                if let Some(td) = crate::project_instance_body_type_export_inlined(
                    component,
                    *instance,
                    *name,
                    &mut visited,
                ) {
                    return Ok(Cow::Owned(td));
                }
            }
        }
    }
    // Distinguish the two remaining failure modes so downstream
    // agents get a next-rung diagnostic they can act on rather than
    // a generic "type-idx out of range":
    //   1. slot is genuinely OOB (mis-decoded / wire-format gap).
    //   2. slot's origin is `Alias::InstanceExport { sort: Type }`
    //      pointing at an imported instance's type-export whose
    //      body reference-arms could NOT be rewritten by the
    //      cross-scope inliner — either an aggregate inner Ref had
    //      no matching outer projection (and was not a Prim leaf),
    //      or the projection walked into a cycle. The diagnostic
    //      below names the alias flavour + the failed-projection
    //      hint so the next rung agent has actionable telemetry.
    let hint = component
        .types_by_idx
        .get(idx.0 as usize)
        .map(|r| match r.origin {
            wasmcm_ir::Origin::Alias(k) => match component.aliases.get(k as usize) {
                Some(wasmcm_ir::Alias::InstanceExport {
                    sort: wasmcm_ir::SortTag::Type,
                    ..
                }) => "origin=Alias(InstanceExport{sort:Type}) — cross-scope \
                       projection produced no self-contained body (inner Ref \
                       without an outer projection, non-Prim source-local leaf, \
                       or projection cycle)",
                Some(wasmcm_ir::Alias::Outer {
                    sort: wasmcm_ir::OuterSortTag::Type,
                    count,
                    ..
                }) if *count >= 1 => {
                    "origin=Alias(Outer{count>=1}) — nested-component type-\
                     scope walk not wired"
                }
                _ => "origin=Alias(_) — alias flavour not handled by the \
                      borrow-returning outer resolver",
            },
            wasmcm_ir::Origin::Definition(_) => {
                "origin=Definition — should not fail here; investigate \
                 resolve_type_def"
            }
            wasmcm_ir::Origin::Import(k) => {
                match component.imports.get(k as usize).map(|i| &i.ty) {
                    Some(wasmcm_ir::ExternType::Type(wasmcm_ir::TypeBound::SubResource)) => {
                        "origin=Import(Type(SubResource)) — abstract \
                         resource-type import; route through \
                         resolve_resource_slot rather than the value-\
                         position walker"
                    }
                    Some(wasmcm_ir::ExternType::Type(wasmcm_ir::TypeBound::Eq(_))) => {
                        "origin=Import(Type(Eq(_))) — should not fail \
                         here; investigate resolve_type_def_alias_ref \
                         Import arm"
                    }
                    _ => "origin=Import(non-Type) — not a value-position type",
                }
            }
            _ => "origin=other (Canon / Instance / CoreInstance) not a value-position type",
        })
        .unwrap_or("slot out-of-range");
    Err(RuntimeError::Unsupported(format!(
        "value type references type index {} which is outside the outer \
         component's type space (and not present in the interface-local \
         override, if any) [{}]",
        idx.0, hint
    )))
}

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

/// Hard cap on cross-scope Ref-resolution depth. Real corpora don't
/// stack more than a handful of aggregate levels; hitting this cap is
/// a proxy for "the type graph looped around in a way the visited-set
/// couldn't catch" (e.g. the projection substituted an outer TypeIdx
/// that landed on a different-but-structurally-identical slot).
/// Surfaces as `RuntimeError::Unsupported` so callers get an
/// actionable diagnostic rather than a wasm stack-overflow trap
/// (`RangeError` on the JS side / SIGSEGV via wasmtime).
pub(super) const FLATTEN_RECURSION_DEPTH_CAP: usize = 512;
/// Scope discriminator paired with a `TypeIdx` value inside the
/// [`RefVisited`] set. Interface-local Refs live in a different index
/// space from the outer component's `types_by_idx`, so a naïve
/// `BTreeSet<u32>` would false-positive when an interface's local
/// slot 3 and the outer's slot 3 both appear on the walk stack — a
/// completely legal shape. Threading a scope tag alongside the index
/// keeps the guard precise while still catching every real cycle.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum RefScope {
    /// Resolved via the outer component's `types_by_idx`.
    Outer,
    /// Resolved via the caller's `local_types` interface-local override.
    Local,
}

/// Cycle-guarded visited-set threaded through the flatten walker.
///
/// Populated at each `ValType::Ref` descent with the `(scope, idx.0)`
/// pair that resolved. A duplicate insertion surfaces
/// `RuntimeError::Unsupported("recursive value type at TypeIdx N")`
/// which is finite and diagnosable, unlike the `RangeError` /
/// `wasm-function[…] stack overflow` the un-guarded walker used to
/// produce when a cross-scope InstanceExport projection re-entered
/// itself across a fresh `resolve_local_or_outer` call boundary.
pub(super) type RefVisited = BTreeSet<(RefScope, u32)>;

pub(super) fn recursion_error(idx: TypeIdx) -> RuntimeError {
    RuntimeError::Unsupported(format!(
        "recursive value type at TypeIdx({}) — the marshal walker \
         re-entered the same type on a single resolution chain; \
         cross-scope projection may have substituted an outer Ref \
         that loops back to itself",
        idx.0
    ))
}

/// Diagnostic variant — includes the full visited-set path, the resolved
/// TypeDef shape summary, and the (scope, idx) that collided. Used only
/// on the second-invocation cycle detection so we can distinguish a
/// genuine self-referential type from a cross-scope false-positive.
///
/// Enabled by the `runtime-guest-diag-recursion` crate feature so the
/// hot path stays clean on the release runtime-guest ship.
#[cfg(feature = "runtime-guest-diag-recursion")]
pub(super) fn recursion_error_diag(
    idx: TypeIdx,
    scope: RefScope,
    visited: &RefVisited,
    resolved_kind: &'static str,
) -> RuntimeError {
    let mut path: alloc::vec::Vec<alloc::string::String> = visited
        .iter()
        .map(|(s, n)| alloc::format!("({:?},{})", s, n))
        .collect();
    path.sort();
    RuntimeError::Unsupported(alloc::format!(
        "recursive value type at TypeIdx({}) scope={:?} kind={} \
         visited=[{}] — the walker re-entered the same (scope, idx). If \
         `kind` is `Defined` and the source WIT has no self-reference, \
         this is the cross-scope InstanceExport false-positive documented \
         at marshal.rs RefVisited (2026-08-08 DuckLink); the projection \
         helper substituted an outer Ref that numerically collides with a \
         Ref already on the walker's path.",
        idx.0,
        scope,
        resolved_kind,
        path.join(",")
    ))
}

pub(super) fn depth_error() -> RuntimeError {
    RuntimeError::Unsupported(format!(
        "value type recursion depth exceeded {} — refusing to blow \
         the wasm stack; the type graph is too deep or the scope \
         threading missed a projection cycle",
        FLATTEN_RECURSION_DEPTH_CAP
    ))
}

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
            if local_hit.is_none()
                && crate::resolve_resource_slot(component, *idx).is_some()
            {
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
        flatten_enum, flatten_flags, flatten_list, flatten_record, flatten_tuple,
        flatten_variant,
    };
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match dvt {
        DefValType::Prim(p) => Ok(wasmcm_canonical::flatten(p)),
        DefValType::Record(fields) => {
            let mut flats: Vec<Vec<CoreFlatType>> = Vec::with_capacity(fields.len());
            for f in fields {
                flats.push(flatten_vt_local_guarded(component, local_types, &f.ty, visited)?);
            }
            Ok(flatten_record(flats.iter().map(Vec::as_slice)))
        }
        DefValType::Tuple(elements) => {
            let mut flats: Vec<Vec<CoreFlatType>> = Vec::with_capacity(elements.len());
            for e in elements {
                flats.push(flatten_vt_local_guarded(component, local_types, e, visited)?);
            }
            Ok(flatten_tuple(flats.iter().map(Vec::as_slice)))
        }
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Flags(labels) => Ok(flatten_flags(labels.len() as u32)),
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Enum(cases) => Ok(flatten_enum(cases.len() as u32)),
        DefValType::List(_) => Ok(flatten_list()),
        DefValType::Variant(cases) => {
            let mut case_flats: Vec<Option<Vec<CoreFlatType>>> =
                Vec::with_capacity(cases.len());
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
                Some(v) => Some(flatten_vt_local_guarded(component, local_types, v, visited)?),
            };
            let err_flat = match err {
                None => None,
                Some(v) => Some(flatten_vt_local_guarded(component, local_types, v, visited)?),
            };
            let borrowed: [Option<&[CoreFlatType]>; 2] =
                [ok_flat.as_deref(), err_flat.as_deref()];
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
            let cases_for_lift: [(&str, Option<&[CoreFlatType]>); 2] = [
                ("ok", ok_flat.as_deref()),
                ("err", err_flat.as_deref()),
            ];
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
    let borrowed: Vec<Option<&[CoreFlatType]>> =
        case_flats.iter().map(|o| o.as_deref()).collect();
    let cases_for_lift: Vec<(&str, Option<&[CoreFlatType]>)> = labels
        .iter()
        .zip(borrowed.iter())
        .map(|(l, f)| (l.as_str(), *f))
        .collect();

    let smuggled: core::cell::RefCell<Option<RuntimeError>> =
        core::cell::RefCell::new(None);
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
            let out = wasmcm_canonical::flat_lower_option(
                &some_flat,
                value,
                |pv| match lower_flat_component_value_memfree(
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
                },
            );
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
            let out = wasmcm_canonical::flat_lower_variant(
                &cases_for_lower,
                &variant,
                |case_idx, pv| {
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
                },
            );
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
    let borrowed: Vec<Option<&[CoreFlatType]>> =
        case_flats.iter().map(|o| o.as_deref()).collect();
    let cases_for_lower: Vec<(&str, Option<&[CoreFlatType]>)> = labels
        .iter()
        .zip(borrowed.iter())
        .map(|(l, f)| (l.as_str(), *f))
        .collect();

    let mut sub_err: Option<RuntimeError> = None;
    let out = wasmcm_canonical::flat_lower_variant(
        &cases_for_lower,
        value,
        |case_idx, pv| {
            let payload_ty = cases[case_idx]
                .ty
                .as_ref()
                .expect("callback only fires when case has payload");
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
        },
    );
    if let Some(e) = sub_err {
        return Err(e);
    }
    Ok(out?)
}

// -----------------------------------------------------------------------------
// Memory-mode flat lift / lower for the canon-lower trampoline
// (holdout-3 memory-mode follow-up).
//
// Where the `_memfree` walkers refuse `string` / `list<T>` because the
// [`wasmcm_host_api::HostFuncCallback`] surface has no engine handle,
// the `_memfull` walkers below take a `&dyn HostEngine` + late-bound
// memory + realloc and lift / lower those leaves against guest linear
// memory.  Used by [`crate::Runtime::mint_host_callback_handle_with_local`]
// when the trampoline's [`ImportedInstance::HostCallback`] slot
// supplied a [`crate::HostCallbackMemory`].
//
// The engine argument is `&dyn HostEngine` because it originates in a
// callback closure captured from an `Arc<dyn HostEngine>` — the wider
// `&mut impl HostEngine` used by [`lift_flat_value`] et al. would
// require exclusive access we do not have from inside the trampoline
// (the engine's `call` path already holds it).  All the engine methods
// we invoke (`memory_read` / `memory_write` / `call`) take `&self`,
// so `&dyn HostEngine` is sufficient — the widened surface is just
// about who owns the borrow, not what shape the API takes.
// -----------------------------------------------------------------------------

/// `&dyn HostEngine`-flavoured mirror of [`call_realloc`].
///
/// The canonical bump allocator wire (`cabi_realloc(old_ptr=0,
/// old_size=0, align, size) -> ptr`) is unchanged; the only
/// difference is that we route the call through `engine.call` on the
/// dyn borrow.
pub(crate) fn call_realloc_dyn(
    engine: &dyn HostEngine,
    realloc: FuncHandle,
    align: u32,
    size: u32,
) -> Result<u32, RuntimeError> {
    #[allow(clippy::cast_possible_wrap)]
    let args = [
        Value::I32(0),
        Value::I32(0),
        Value::I32(align as i32),
        Value::I32(size as i32),
    ];
    let out = engine
        .call(realloc, &args)
        .map_err(RuntimeError::Engine)?;
    match out.as_slice() {
        [Value::I32(p)] => {
            #[allow(clippy::cast_sign_loss)]
            Ok(*p as u32)
        }
        other => Err(RuntimeError::Unsupported(format!(
            "cabi_realloc returned {other:?}, expected one i32",
        ))),
    }
}

/// `&dyn HostEngine` mirror of [`load_string`].
pub(crate) fn load_string_dyn(
    engine: &dyn HostEngine,
    memory: MemoryHandle,
    ptr: u32,
    tagged: u32,
    encoding: StringEncoding,
) -> Result<String, RuntimeError> {
    let byte_len = match encoding {
        StringEncoding::Utf8 => tagged,
        StringEncoding::Utf16 => tagged
            .checked_mul(2)
            .ok_or_else(|| unsupported_overflow("utf-16 byte length"))?,
        StringEncoding::Latin1Utf16 => {
            if tagged & UTF16_TAG == 0 {
                tagged
            } else {
                (tagged ^ UTF16_TAG)
                    .checked_mul(2)
                    .ok_or_else(|| unsupported_overflow("latin1+utf16 byte length"))?
            }
        }
    };
    if byte_len == 0 {
        return Ok(String::new());
    }
    let bytes = engine
        .memory_read(memory, u64::from(ptr), u64::from(byte_len))
        .map_err(RuntimeError::Engine)?;
    decode_string(&bytes, encoding, tagged)
}

/// `&dyn HostEngine` mirror of the memory-mode load walker.  Only
/// implements the shapes the canon-lower trampoline actually needs
/// (records / tuples / variants / options / results / enums / flags
/// / own / borrow / lists / strings / scalars).
#[allow(clippy::too_many_arguments)]
pub(crate) fn load_value_at_dyn(
    engine: &dyn HostEngine,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    memory: MemoryHandle,
    offset: u32,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    if let ValType::Prim(p) = vt {
        return load_prim_at_dyn(engine, component, *p, memory, offset, encoding);
    }
    let td = resolve_local_or_outer(component, local_types, match vt {
        ValType::Ref(idx) => *idx,
        ValType::Prim(_) => unreachable!("Prim handled above"),
    })?;
    let dvt = match td.as_ref() {
        TypeDef::Defined(dvt) => dvt,
        other => {
            return Err(RuntimeError::Unsupported(format!(
                "memory-mode load_value_at_dyn: Ref does not resolve to a defined \
                 value type (chased to {other:?})"
            )));
        }
    };
    match dvt {
        DefValType::Prim(p) => load_prim_at_dyn(engine, component, *p, memory, offset, encoding),
        DefValType::Record(fields) => {
            let mut cursor = offset;
            let mut out = Vec::with_capacity(fields.len());
            for f in fields {
                let name = label_of(component, f.name)?.to_string();
                let field_align = align_of_vt_local(component, local_types, &f.ty)?;
                let field_size = size_of_vt_local(component, local_types, &f.ty)?;
                cursor = align_up(cursor, field_align);
                let val = load_value_at_dyn(
                    engine, component, local_types, &f.ty, memory, cursor, encoding,
                    resources,
                )?;
                cursor = cursor.saturating_add(field_size);
                out.push((name, val));
            }
            Ok(ComponentValue::Record(out))
        }
        DefValType::Tuple(elements) => {
            let mut cursor = offset;
            let mut out = Vec::with_capacity(elements.len());
            for elem in elements {
                let elem_align = align_of_vt_local(component, local_types, elem)?;
                let elem_size = size_of_vt_local(component, local_types, elem)?;
                cursor = align_up(cursor, elem_align);
                let val = load_value_at_dyn(
                    engine, component, local_types, elem, memory, cursor, encoding, resources,
                )?;
                cursor = cursor.saturating_add(elem_size);
                out.push(val);
            }
            Ok(ComponentValue::Tuple(out))
        }
        DefValType::Flags(labels) => {
            let label_strs = resolve_labels(component, labels)?;
            let borrowed: Vec<&str> = label_strs.iter().map(String::as_str).collect();
            #[allow(clippy::cast_possible_truncation)]
            let n = labels.len() as u32;
            let need = size_of_flags(n);
            if need == 0 {
                return Ok(ComponentValue::Flags(Vec::new()));
            }
            let bytes = engine
                .memory_read(memory, u64::from(offset), u64::from(need))
                .map_err(RuntimeError::Engine)?;
            Ok(wasmcm_canonical::load_flags(&borrowed, &bytes, 0)?)
        }
        DefValType::Enum(cases) => {
            let case_strs = resolve_labels(component, cases)?;
            let borrowed: Vec<&str> = case_strs.iter().map(String::as_str).collect();
            #[allow(clippy::cast_possible_truncation)]
            let n = cases.len() as u32;
            let width = discriminant_size(n);
            let bytes = engine
                .memory_read(memory, u64::from(offset), u64::from(width))
                .map_err(RuntimeError::Engine)?;
            Ok(wasmcm_canonical::load_enum(&borrowed, &bytes, 0)?)
        }
        DefValType::List(elem_ty) => {
            let header = engine
                .memory_read(memory, u64::from(offset), 8)
                .map_err(RuntimeError::Engine)?;
            let mut ptr_b = [0u8; 4];
            let mut cnt_b = [0u8; 4];
            ptr_b.copy_from_slice(&header[0..4]);
            cnt_b.copy_from_slice(&header[4..8]);
            let ptr = u32::from_le_bytes(ptr_b);
            let count = u32::from_le_bytes(cnt_b);
            load_list_dyn(
                engine, component, local_types, elem_ty, memory, ptr, count, encoding,
                resources,
            )
        }
        DefValType::Variant(cases) => load_variant_at_dyn(
            engine, component, local_types, cases, memory, offset, encoding, resources,
        ),
        DefValType::Option(inner) => {
            let v = load_option_or_result_variant_at_dyn(
                engine,
                component,
                local_types,
                &[("none", None), ("some", Some(inner))],
                memory,
                offset,
                encoding,
                resources,
            )?;
            Ok(wasmcm_canonical::variant_to_option(v)?)
        }
        DefValType::Result { ok, err } => {
            let v = load_option_or_result_variant_at_dyn(
                engine,
                component,
                local_types,
                &[("ok", ok.as_deref()), ("err", err.as_deref())],
                memory,
                offset,
                encoding,
                resources,
            )?;
            Ok(wasmcm_canonical::variant_to_result(v)?)
        }
        // Wall 15: dyn walker's memory-mode load. Adopt as either a
        // STD-canon-ABI handle-index or a fresh M6-mode rep. See
        // [`ResourceCtx::adopt_wire_handle`].
        DefValType::Own(target) => {
            let bytes = engine
                .memory_read(memory, u64::from(offset), 4)
                .map_err(RuntimeError::Engine)?;
            let raw = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let handle = resources.adopt_wire_handle(id, raw)?;
            Ok(ComponentValue::Own(handle))
        }
        DefValType::Borrow(target) => {
            let bytes = engine
                .memory_read(memory, u64::from(offset), 4)
                .map_err(RuntimeError::Engine)?;
            let raw = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let handle = resources.adopt_wire_handle(id, raw)?;
            Ok(ComponentValue::Borrow(handle))
        }
        // Path B (M12d follow-up): stream/future handle stored as a
        // single-slot i32 in memory. No resource-table adoption;
        // the handle indexes StreamTable/FutureTable directly.
        // Used by the async-lift return path when a WIT method
        // returns `stream<T>` / `future<T>`.
        DefValType::Stream(_) => {
            let bytes = engine
                .memory_read(memory, u64::from(offset), 4)
                .map_err(RuntimeError::Engine)?;
            let raw = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            Ok(ComponentValue::Stream(raw))
        }
        DefValType::Future(_) => {
            let bytes = engine
                .memory_read(memory, u64::from(offset), 4)
                .map_err(RuntimeError::Engine)?;
            let raw = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            Ok(ComponentValue::Future(raw))
        }
        other => Err(RuntimeError::Unsupported(format!(
            "memory-mode load_value_at_dyn: unsupported shape {}",
            def_kind_str(other)
        ))),
    }
}

/// Read + interpret the leaf primitive at `offset`.
pub(super) fn load_prim_at_dyn(
    engine: &dyn HostEngine,
    _component: &Component,
    p: PrimValType,
    memory: MemoryHandle,
    offset: u32,
    encoding: StringEncoding,
) -> Result<ComponentValue, RuntimeError> {
    use PrimValType::*;
    match p {
        Bool => {
            let b = engine
                .memory_read_u8(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            Ok(ComponentValue::Bool(b != 0))
        }
        S8 => {
            let b = engine
                .memory_read_u8(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(ComponentValue::S8(b as i8))
        }
        U8 => {
            let b = engine
                .memory_read_u8(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            Ok(ComponentValue::U8(b))
        }
        S16 => {
            let v = engine
                .memory_read_u16(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(ComponentValue::S16(v as i16))
        }
        U16 => {
            let v = engine
                .memory_read_u16(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            Ok(ComponentValue::U16(v))
        }
        S32 => {
            let v = engine
                .memory_read_u32(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(ComponentValue::S32(v as i32))
        }
        U32 => {
            let v = engine
                .memory_read_u32(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            Ok(ComponentValue::U32(v))
        }
        S64 => {
            let v = engine
                .memory_read_u64(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(ComponentValue::S64(v as i64))
        }
        U64 => {
            let v = engine
                .memory_read_u64(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            Ok(ComponentValue::U64(v))
        }
        F32 => {
            let v = engine
                .memory_read_f32(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            Ok(ComponentValue::F32(v))
        }
        F64 => {
            let v = engine
                .memory_read_f64(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            Ok(ComponentValue::F64(v))
        }
        Char => {
            let v = engine
                .memory_read_u32(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            let ch = char::from_u32(v).ok_or_else(|| {
                RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "valid Unicode scalar",
                    found: "out-of-range u32",
                })
            })?;
            Ok(ComponentValue::Char(ch))
        }
        String => {
            let ptr_b = engine
                .memory_read(memory, u64::from(offset), 8)
                .map_err(RuntimeError::Engine)?;
            let mut ptr_a = [0u8; 4];
            let mut len_a = [0u8; 4];
            ptr_a.copy_from_slice(&ptr_b[0..4]);
            len_a.copy_from_slice(&ptr_b[4..8]);
            let ptr = u32::from_le_bytes(ptr_a);
            let tagged = u32::from_le_bytes(len_a);
            let s = load_string_dyn(engine, memory, ptr, tagged, encoding)?;
            Ok(ComponentValue::Str(s))
        }
        ErrorContext => Err(RuntimeError::Unsupported(
            "memory-mode load_prim_at_dyn: error-context is deferred (M12a)".into(),
        )),
    }
}

/// `&dyn HostEngine` mirror of [`load_list`].
#[allow(clippy::too_many_arguments)]
pub(super) fn load_list_dyn(
    engine: &dyn HostEngine,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    elem_ty: &ValType,
    memory: MemoryHandle,
    ptr: u32,
    count: u32,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    if count == 0 {
        return Ok(ComponentValue::List(Vec::new()));
    }
    // ADR-018 MARSHAL-LIST-U8-BULK: `list<u8>` fast path — dyn walker
    // mirror of `load_list`'s fast path. See that fn's comment for
    // rationale + the ORT bench attribution.
    if matches!(elem_ty, ValType::Prim(PrimValType::U8)) {
        // ADR-018 Option B: emit `Bytes` (see `load_list`'s sibling
        // comment). Dominant hot path — 13.8% of the symbolicated
        // ORT-adopt session.run profile.
        let bytes = engine
            .memory_read(memory, u64::from(ptr), u64::from(count))
            .map_err(RuntimeError::Engine)?;
        return Ok(ComponentValue::Bytes(bytes));
    }
    let elem_size = size_of_vt_local(component, local_types, elem_ty)?;
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let step = i
            .checked_mul(elem_size)
            .ok_or_else(|| unsupported_overflow("list element step"))?;
        let addr = ptr
            .checked_add(step)
            .ok_or_else(|| unsupported_overflow("list element address"))?;
        out.push(load_value_at_dyn(
            engine, component, local_types, elem_ty, memory, addr, encoding, resources,
        )?);
    }
    Ok(ComponentValue::List(out))
}

/// `&dyn HostEngine` mirror of [`load_variant_at`].  Structurally
/// identical: read discriminant, dispatch to case payload's
/// `load_value_at_dyn` at the union-style offset.
#[allow(clippy::too_many_arguments)]
pub(super) fn load_variant_at_dyn(
    engine: &dyn HostEngine,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[VariantCase],
    memory: MemoryHandle,
    offset: u32,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    #[allow(clippy::cast_possible_truncation)]
    let n = cases.len() as u32;
    let disc_width = discriminant_size(n);
    let disc = read_discriminant_dyn(engine, memory, offset, disc_width)?;
    if disc >= cases.len() as u32 {
        return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
            expected: "variant discriminant in range",
            found: "out-of-range variant discriminant",
        }));
    }
    let case = &cases[disc as usize];
    let label = label_of(component, case.name)?.to_string();
    let payload_layouts = variant_payload_layouts_local(component, local_types, cases)?;
    let payload_off = offset
        .saturating_add(variant_payload_offset(&payload_layouts));
    let payload = match &case.ty {
        None => None,
        Some(payload_ty) => Some(alloc::boxed::Box::new(load_value_at_dyn(
            engine, component, local_types, payload_ty, memory, payload_off, encoding,
            resources,
        )?)),
    };
    Ok(ComponentValue::Variant {
        case: label,
        case_index: disc,
        payload,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn load_option_or_result_variant_at_dyn(
    engine: &dyn HostEngine,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[(&str, Option<&ValType>)],
    memory: MemoryHandle,
    offset: u32,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    #[allow(clippy::cast_possible_truncation)]
    let n = cases.len() as u32;
    let disc_width = discriminant_size(n);
    let disc = read_discriminant_dyn(engine, memory, offset, disc_width)?;
    if disc >= cases.len() as u32 {
        return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
            expected: "option/result discriminant in range",
            found: "out-of-range discriminant",
        }));
    }
    let (label, payload_ty) = cases[disc as usize];
    // Compute payload offset via the shared canonical helper.
    let payload_layouts_owned: Vec<Option<FieldLayout>> = cases
        .iter()
        .map(|(_, ty)| {
            ty.map(|pt| -> Result<FieldLayout, RuntimeError> {
                Ok(FieldLayout {
                    size: size_of_vt_local(component, local_types, pt)?,
                    align: align_of_vt_local(component, local_types, pt)?,
                })
            })
            .transpose()
        })
        .collect::<Result<_, _>>()?;
    let payload_off = offset
        .saturating_add(variant_payload_offset(&payload_layouts_owned));
    let payload = match payload_ty {
        None => None,
        Some(pt) => Some(alloc::boxed::Box::new(load_value_at_dyn(
            engine, component, local_types, pt, memory, payload_off, encoding, resources,
        )?)),
    };
    Ok(ComponentValue::Variant {
        case: label.to_string(),
        case_index: disc,
        payload,
    })
}

pub(super) fn read_discriminant_dyn(
    engine: &dyn HostEngine,
    memory: MemoryHandle,
    offset: u32,
    width: u32,
) -> Result<u32, RuntimeError> {
    // Wall 13: route discriminant reads through the bulk
    // [`HostEngine::memory_read`] primitive rather than the per-scalar
    // `memory_read_u{8,16,32}` FFI shims. The scalar shims return
    // `result<u32, error>` on the wire; the retptr layout wit-bindgen
    // emits reads the OK value at offset 4 (`align_up(disc=1, align=4)`),
    // but certain in-tree host bindings (notably the JS runtime-guest.js
    // used by the adopt-mode Endive lane at `~/git/cognition/web/src/adopt/`)
    // write the OK value at offset 8 — the `result<u64, error>` layout —
    // for every scalar width. That mismatch surfaces here as
    // out-of-range discriminants whenever a callee-allocated retptr is
    // being walked; the bulk `host-memory-read` primitive uses a
    // distinct retptr shape (list<u8>) that the same JS bindings write
    // correctly, so decoding the discriminant from a bulk-read slice
    // sidesteps the JS-side gap entirely. See M7 wall #13 landing
    // notes; the JS host bug should be fixed independently.
    let need = width;
    let bytes = engine
        .memory_read(memory, u64::from(offset), u64::from(need))
        .map_err(RuntimeError::Engine)?;
    match width {
        1 => Ok(u32::from(bytes[0])),
        2 => Ok(u32::from(u16::from_le_bytes([bytes[0], bytes[1]]))),
        4 => Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
        other => Err(RuntimeError::Unsupported(format!(
            "unexpected discriminant width {other}"
        ))),
    }
}

/// Symmetric store — used by the memory-mode lower walker below.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn store_value_at_dyn(
    engine: &dyn HostEngine,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    value: &ComponentValue,
    memory: MemoryHandle,
    offset: u32,
    realloc: FuncHandle,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<(), RuntimeError> {
    if let ValType::Prim(p) = vt {
        return store_prim_at_dyn(engine, *p, value, memory, offset, realloc, encoding);
    }
    let td = resolve_local_or_outer(component, local_types, match vt {
        ValType::Ref(idx) => *idx,
        ValType::Prim(_) => unreachable!("Prim handled above"),
    })?;
    let dvt = match td.as_ref() {
        TypeDef::Defined(dvt) => dvt,
        other => {
            return Err(RuntimeError::Unsupported(format!(
                "memory-mode store_value_at_dyn: Ref does not resolve to a defined \
                 value type (chased to {other:?})"
            )));
        }
    };
    match dvt {
        DefValType::Prim(p) => {
            store_prim_at_dyn(engine, *p, value, memory, offset, realloc, encoding)
        }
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
            let mut cursor = offset;
            for (declared, (val_name, val)) in fields.iter().zip(field_values.iter()) {
                let decl_name = label_of(component, declared.name)?;
                if decl_name != val_name.as_str() {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "record field name matches type declaration",
                        found: "record field name mismatch",
                    }));
                }
                let field_align = align_of_vt_local(component, local_types, &declared.ty)?;
                let field_size = size_of_vt_local(component, local_types, &declared.ty)?;
                cursor = align_up(cursor, field_align);
                store_value_at_dyn(
                    engine, component, local_types, &declared.ty, val, memory, cursor,
                    realloc, encoding, resources,
                )?;
                cursor = cursor.saturating_add(field_size);
            }
            Ok(())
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
            let mut cursor = offset;
            for (elem_ty, val) in elements.iter().zip(element_values.iter()) {
                let elem_align = align_of_vt_local(component, local_types, elem_ty)?;
                let elem_size = size_of_vt_local(component, local_types, elem_ty)?;
                cursor = align_up(cursor, elem_align);
                store_value_at_dyn(
                    engine, component, local_types, elem_ty, val, memory, cursor,
                    realloc, encoding, resources,
                )?;
                cursor = cursor.saturating_add(elem_size);
            }
            Ok(())
        }
        DefValType::Flags(labels) => {
            let label_strs = resolve_labels(component, labels)?;
            let borrowed: Vec<&str> = label_strs.iter().map(String::as_str).collect();
            let ComponentValue::Flags(set) = value else {
                return Err(type_mismatch("flags", value));
            };
            #[allow(clippy::cast_possible_truncation)]
            let n = labels.len() as u32;
            let need = size_of_flags(n);
            if need == 0 {
                if let Some(first) = set.first() {
                    return Err(RuntimeError::Canonical(CanonError::UnknownFlagLabel(
                        first.clone(),
                    )));
                }
                return Ok(());
            }
            let mut scratch = vec![0u8; need as usize];
            wasmcm_canonical::store_flags(&borrowed, set, &mut scratch, 0)?;
            engine
                .memory_write(memory, u64::from(offset), &scratch)
                .map_err(RuntimeError::Engine)?;
            Ok(())
        }
        DefValType::Enum(cases) => {
            let case_strs = resolve_labels(component, cases)?;
            let borrowed: Vec<&str> = case_strs.iter().map(String::as_str).collect();
            #[allow(clippy::cast_possible_truncation)]
            let n = cases.len() as u32;
            let width = discriminant_size(n);
            let mut scratch = vec![0u8; width as usize];
            wasmcm_canonical::store_enum(&borrowed, value, &mut scratch, 0)?;
            engine
                .memory_write(memory, u64::from(offset), &scratch)
                .map_err(RuntimeError::Engine)?;
            Ok(())
        }
        DefValType::List(elem_ty) => {
            // ADR-018 Option B: `Bytes` fast path — dyn walker
            // mirror. Attacks 11.3% of the symbolicated ORT-adopt
            // session.run profile (`store_value_at_dyn`) plus its
            // Vec<ComponentValue> drop-glue tail (~17.3% share of
            // total profile, prorated to the U8-heavy payloads).
            if let ComponentValue::Bytes(bytes) = value {
                if !matches!(&**elem_ty, ValType::Prim(PrimValType::U8)) {
                    return Err(type_mismatch("list", value));
                }
                let elem_align =
                    align_of_vt_local(component, local_types, elem_ty)?;
                #[allow(clippy::cast_possible_truncation)]
                let count = bytes.len() as u32;
                // Same Wall-18 realloc-even-empty rule as the slow path
                // below — see that comment block for the adapter contract.
                let ptr = call_realloc_dyn(engine, realloc, elem_align, count)?;
                if count > 0 {
                    engine
                        .memory_write(memory, u64::from(ptr), bytes)
                        .map_err(RuntimeError::Engine)?;
                }
                let mut header = [0u8; 8];
                header[..4].copy_from_slice(&ptr.to_le_bytes());
                header[4..].copy_from_slice(&count.to_le_bytes());
                engine
                    .memory_write(memory, u64::from(offset), &header)
                    .map_err(RuntimeError::Engine)?;
                return Ok(());
            }
            let ComponentValue::List(items) = value else {
                return Err(type_mismatch("list", value));
            };
            let elem_size = size_of_vt_local(component, local_types, elem_ty)?;
            let elem_align = align_of_vt_local(component, local_types, elem_ty)?;
            #[allow(clippy::cast_possible_truncation)]
            let count = items.len() as u32;
            // Wall 18: always call `cabi_realloc` even for empty
            // lists, so the wasi-preview1 adapter's
            // `with_one_import_alloc(ptr, len, callback)` override
            // (see the vendored `wasi-preview1-component-adapter`
            // `cabi_import_realloc` → `ImportAlloc::OneAlloc`) sees
            // its one expected allocation happen and returns the
            // caller-fixed `ptr`. Without this, an empty read (EOF
            // from `input-stream.blocking-read`) writes a `(0, 0)`
            // list header, wit-bindgen materialises a Vec<u8> whose
            // `data.as_ptr()` is `null`, and the adapter's
            // `assert_eq!(data.as_ptr(), ptr)` at ~line 1257 of
            // `wasi-preview1-component-adapter/src/lib.rs` traps
            // with `unreachable` — surfacing as the "assertion
            // failed at adapter line 1257" text the adapter writes
            // to stderr right before its wasm32 `unreachable()`.
            let total = elem_size
                .checked_mul(count)
                .ok_or_else(|| unsupported_overflow("list payload size"))?;
            let ptr = call_realloc_dyn(engine, realloc, elem_align, total)?;
            if count > 0 {
                // ADR-018 MARSHAL-LIST-U8-BULK (Option A): retained
                // for producers that still hand us `List(Vec<U8>)`.
                if matches!(&**elem_ty, ValType::Prim(PrimValType::U8)) {
                    let mut bytes = Vec::with_capacity(items.len());
                    for item in items {
                        let ComponentValue::U8(b) = item else {
                            return Err(type_mismatch("u8", item));
                        };
                        bytes.push(*b);
                    }
                    engine
                        .memory_write(memory, u64::from(ptr), &bytes)
                        .map_err(RuntimeError::Engine)?;
                } else {
                    for (i, item) in items.iter().enumerate() {
                        #[allow(clippy::cast_possible_truncation)]
                        let step = (i as u32)
                            .checked_mul(elem_size)
                            .ok_or_else(|| unsupported_overflow("list element step"))?;
                        let addr = ptr
                            .checked_add(step)
                            .ok_or_else(|| unsupported_overflow("list element address"))?;
                        store_value_at_dyn(
                            engine, component, local_types, elem_ty, item, memory, addr,
                            realloc, encoding, resources,
                        )?;
                    }
                }
            }
            let mut header = [0u8; 8];
            header[..4].copy_from_slice(&ptr.to_le_bytes());
            header[4..].copy_from_slice(&count.to_le_bytes());
            engine
                .memory_write(memory, u64::from(offset), &header)
                .map_err(RuntimeError::Engine)?;
            Ok(())
        }
        DefValType::Variant(cases) => store_variant_at_dyn(
            engine, component, local_types, cases, value, memory, offset, realloc,
            encoding, resources,
        ),
        DefValType::Option(inner) => {
            let variant = wasmcm_canonical::option_to_variant(value)?;
            store_option_or_result_variant_dyn(
                engine,
                component,
                local_types,
                &[("none", None), ("some", Some(inner))],
                &variant,
                memory,
                offset,
                realloc,
                encoding,
                resources,
            )
        }
        DefValType::Result { ok, err } => {
            let variant = wasmcm_canonical::result_to_variant(value)?;
            store_option_or_result_variant_dyn(
                engine,
                component,
                local_types,
                &[("ok", ok.as_deref()), ("err", err.as_deref())],
                &variant,
                memory,
                offset,
                realloc,
                encoding,
                resources,
            )
        }
        // Wall 15: dyn walker's memory-mode store — see
        // [`ResourceCtx::wire_of_by_id`] for why the wire carries the
        // raw handle rather than the rep.
        DefValType::Own(target) => {
            let ComponentValue::Own(handle) = value else {
                return Err(type_mismatch("own", value));
            };
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let raw = resources.wire_of_by_id(id, *handle, WireKind::Own)?;
            let bytes = raw.to_le_bytes();
            engine
                .memory_write(memory, u64::from(offset), &bytes)
                .map_err(RuntimeError::Engine)?;
            Ok(())
        }
        DefValType::Borrow(target) => {
            let ComponentValue::Borrow(handle) = value else {
                return Err(type_mismatch("borrow", value));
            };
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let raw = resources.wire_of_by_id(id, *handle, WireKind::Borrow)?;
            let bytes = raw.to_le_bytes();
            engine
                .memory_write(memory, u64::from(offset), &bytes)
                .map_err(RuntimeError::Engine)?;
            Ok(())
        }
        other => Err(RuntimeError::Unsupported(format!(
            "memory-mode store_value_at_dyn: unsupported shape {}",
            def_kind_str(other)
        ))),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn store_variant_at_dyn(
    engine: &dyn HostEngine,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[VariantCase],
    value: &ComponentValue,
    memory: MemoryHandle,
    offset: u32,
    realloc: FuncHandle,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<(), RuntimeError> {
    let ComponentValue::Variant { case, payload, .. } = value else {
        return Err(type_mismatch("variant", value));
    };
    let case_idx = variant_case_index(component, cases, case)?;
    #[allow(clippy::cast_possible_truncation)]
    let n = cases.len() as u32;
    let disc_width = discriminant_size(n);
    #[allow(clippy::cast_possible_truncation)]
    write_discriminant_dyn(engine, memory, offset, disc_width, case_idx as u32)?;
    let payload_layouts = variant_payload_layouts_local(component, local_types, cases)?;
    let payload_off = offset.saturating_add(variant_payload_offset(&payload_layouts));
    if let Some(payload_ty) = &cases[case_idx].ty {
        let payload_val = payload.as_deref().ok_or_else(|| {
            RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "variant case has payload; value carries one",
                found: "variant case payload missing",
            })
        })?;
        store_value_at_dyn(
            engine, component, local_types, payload_ty, payload_val, memory, payload_off,
            realloc, encoding, resources,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn store_option_or_result_variant_dyn(
    engine: &dyn HostEngine,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[(&str, Option<&ValType>)],
    variant: &ComponentValue,
    memory: MemoryHandle,
    offset: u32,
    realloc: FuncHandle,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<(), RuntimeError> {
    let ComponentValue::Variant { case, payload, .. } = variant else {
        return Err(type_mismatch("variant (from option/result)", variant));
    };
    #[allow(clippy::cast_possible_truncation)]
    let case_idx: u32 = cases
        .iter()
        .position(|(l, _)| *l == case.as_str())
        .ok_or_else(|| {
            RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "one of the declared option/result cases",
                found: "unknown case label",
            })
        })? as u32;
    #[allow(clippy::cast_possible_truncation)]
    let n = cases.len() as u32;
    let disc_width = discriminant_size(n);
    write_discriminant_dyn(engine, memory, offset, disc_width, case_idx)?;
    let payload_layouts: Vec<Option<FieldLayout>> = cases
        .iter()
        .map(|(_, ty)| {
            ty.map(|pt| -> Result<FieldLayout, RuntimeError> {
                Ok(FieldLayout {
                    size: size_of_vt_local(component, local_types, pt)?,
                    align: align_of_vt_local(component, local_types, pt)?,
                })
            })
            .transpose()
        })
        .collect::<Result<_, _>>()?;
    let payload_off = offset.saturating_add(variant_payload_offset(&payload_layouts));
    if let Some(pt) = cases[case_idx as usize].1 {
        let payload_val = payload.as_deref().ok_or_else(|| {
            RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "option/result case has payload; value carries one",
                found: "option/result payload missing",
            })
        })?;
        store_value_at_dyn(
            engine, component, local_types, pt, payload_val, memory, payload_off,
            realloc, encoding, resources,
        )?;
    }
    Ok(())
}

pub(super) fn write_discriminant_dyn(
    engine: &dyn HostEngine,
    memory: MemoryHandle,
    offset: u32,
    width: u32,
    disc: u32,
) -> Result<(), RuntimeError> {
    match width {
        1 => engine
            .memory_write_u8(memory, u64::from(offset), disc as u8)
            .map_err(RuntimeError::Engine),
        2 => engine
            .memory_write_u16(memory, u64::from(offset), disc as u16)
            .map_err(RuntimeError::Engine),
        4 => engine
            .memory_write_u32(memory, u64::from(offset), disc)
            .map_err(RuntimeError::Engine),
        other => Err(RuntimeError::Unsupported(format!(
            "unexpected discriminant width {other}"
        ))),
    }
}

/// Symmetric prim store for memory-mode lower.
pub(super) fn store_prim_at_dyn(
    engine: &dyn HostEngine,
    p: PrimValType,
    value: &ComponentValue,
    memory: MemoryHandle,
    offset: u32,
    realloc: FuncHandle,
    encoding: StringEncoding,
) -> Result<(), RuntimeError> {
    use PrimValType::*;
    match (p, value) {
        (Bool, ComponentValue::Bool(b)) => engine
            .memory_write_u8(memory, u64::from(offset), if *b { 1 } else { 0 })
            .map_err(RuntimeError::Engine),
        (S8, ComponentValue::S8(v)) => engine
            .memory_write_u8(memory, u64::from(offset), *v as u8)
            .map_err(RuntimeError::Engine),
        (U8, ComponentValue::U8(v)) => engine
            .memory_write_u8(memory, u64::from(offset), *v)
            .map_err(RuntimeError::Engine),
        (S16, ComponentValue::S16(v)) => engine
            .memory_write_u16(memory, u64::from(offset), *v as u16)
            .map_err(RuntimeError::Engine),
        (U16, ComponentValue::U16(v)) => engine
            .memory_write_u16(memory, u64::from(offset), *v)
            .map_err(RuntimeError::Engine),
        (S32, ComponentValue::S32(v)) => engine
            .memory_write_u32(memory, u64::from(offset), *v as u32)
            .map_err(RuntimeError::Engine),
        (U32, ComponentValue::U32(v)) => engine
            .memory_write_u32(memory, u64::from(offset), *v)
            .map_err(RuntimeError::Engine),
        (S64, ComponentValue::S64(v)) => engine
            .memory_write_u64(memory, u64::from(offset), *v as u64)
            .map_err(RuntimeError::Engine),
        (U64, ComponentValue::U64(v)) => engine
            .memory_write_u64(memory, u64::from(offset), *v)
            .map_err(RuntimeError::Engine),
        (F32, ComponentValue::F32(v)) => engine
            .memory_write_f32(memory, u64::from(offset), *v)
            .map_err(RuntimeError::Engine),
        (F64, ComponentValue::F64(v)) => engine
            .memory_write_f64(memory, u64::from(offset), *v)
            .map_err(RuntimeError::Engine),
        (Char, ComponentValue::Char(c)) => engine
            .memory_write_u32(memory, u64::from(offset), *c as u32)
            .map_err(RuntimeError::Engine),
        (String, ComponentValue::Str(s)) => {
            let (payload, tagged, align) = encode_string(s, encoding)?;
            #[allow(clippy::cast_possible_truncation)]
            let payload_len = payload.len() as u32;
            let ptr = if payload_len == 0 {
                0
            } else {
                let p_ = call_realloc_dyn(engine, realloc, align, payload_len)?;
                engine
                    .memory_write(memory, u64::from(p_), &payload)
                    .map_err(RuntimeError::Engine)?;
                p_
            };
            let mut header = [0u8; 8];
            header[..4].copy_from_slice(&ptr.to_le_bytes());
            header[4..].copy_from_slice(&tagged.to_le_bytes());
            engine
                .memory_write(memory, u64::from(offset), &header)
                .map_err(RuntimeError::Engine)
        }
        (ErrorContext, _) => Err(RuntimeError::Unsupported(
            "memory-mode store_prim_at_dyn: error-context is deferred (M12a)".into(),
        )),
        (_, v) => Err(type_mismatch("prim", v)),
    }
}

/// Widened flat-lift walker for the canon-lower trampoline — handles
/// every shape [`lift_flat_component_value_memfree`] does, PLUS
/// `string` / `list<T>` / aggregates containing them.
///
/// Recursion mirrors the memfree walker; the only new work is at the
/// leaves: `string` reads `[i32 ptr, i32 tagged_len]` off the flat
/// wire and dereferences into `memory`; `list<T>` reads
/// `[i32 ptr, i32 count]` and calls [`load_list_dyn`] to walk each
/// element via [`load_value_at_dyn`].
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
pub(crate) fn lift_flat_component_value_memfull(
    engine: &dyn HostEngine,
    memory: MemoryHandle,
    encoding: StringEncoding,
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
            PrimValType::String => {
                let (ptr, tagged) = pair_i32(slice)?;
                Ok(ComponentValue::Str(load_string_dyn(
                    engine, memory, ptr, tagged, encoding,
                )?))
            }
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "memory-mode lift: `error-context` is deferred (M12a)".into(),
            )),
            _ => Ok(wasmcm_canonical::flat_lift(p, slice)?),
        };
    }
    let td = resolve_local_or_outer(component, local_types, match vt {
        ValType::Ref(idx) => *idx,
        ValType::Prim(_) => unreachable!("Prim handled above"),
    })?;
    let dvt = match td.as_ref() {
        TypeDef::Defined(dvt) => dvt,
        other => {
            return Err(RuntimeError::Unsupported(format!(
                "memory-mode lift: Ref does not resolve to a defined value type \
                 (chased to {other:?})"
            )));
        }
    };
    match dvt {
        DefValType::Prim(p) => match p {
            PrimValType::String => {
                let (ptr, tagged) = pair_i32(slice)?;
                Ok(ComponentValue::Str(load_string_dyn(
                    engine, memory, ptr, tagged, encoding,
                )?))
            }
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "memory-mode lift: `error-context` is deferred (M12a)".into(),
            )),
            _ => Ok(wasmcm_canonical::flat_lift(p, slice)?),
        },
        DefValType::Record(fields) => {
            let mut sub_cursor = 0usize;
            let mut out = Vec::with_capacity(fields.len());
            for f in fields {
                let name = label_of(component, f.name)?.to_string();
                let v = lift_flat_component_value_memfull(
                    engine, memory, encoding, component, local_types, &f.ty, slice,
                    &mut sub_cursor, resources,
                )?;
                out.push((name, v));
            }
            Ok(ComponentValue::Record(out))
        }
        DefValType::Tuple(elements) => {
            let mut sub_cursor = 0usize;
            let mut out = Vec::with_capacity(elements.len());
            for elem in elements {
                let v = lift_flat_component_value_memfull(
                    engine, memory, encoding, component, local_types, elem, slice,
                    &mut sub_cursor, resources,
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
        DefValType::List(elem_ty) => {
            let (ptr, count) = pair_i32(slice)?;
            load_list_dyn(
                engine, component, local_types, elem_ty, memory, ptr, count, encoding,
                resources,
            )
        }
        DefValType::Variant(cases) => {
            lift_flat_variant_memfull(
                engine, memory, encoding, component, local_types, cases, slice, resources,
            )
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
                    match lift_flat_component_value_memfull(
                        engine, memory, encoding, component, local_types, inner,
                        coerced_slots, &mut c, resources,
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
            let cases_for_lift: [(&str, Option<&[CoreFlatType]>); 2] = [
                ("ok", ok_flat.as_deref()),
                ("err", err_flat.as_deref()),
            ];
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
                    match lift_flat_component_value_memfull(
                        engine, memory, encoding, component, local_types, payload_ty,
                        coerced_slots, &mut c, resources,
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
        // Wall 15: memfull lift path — the wall-7 lift-to-lower
        // adapter's LIFT side. Adopt the wire's i32 as either a live
        // STD-canon-ABI handle-index or a fresh M6-mode rep. See
        // [`ResourceCtx::adopt_wire_handle`] for the disambiguation
        // rule and the M6-vs-STD reconciliation that lets the counter
        // fixture and the adopt-mode inflect+shim pipeline share the
        // same lift wire.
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
        // Path B: stream/future handles ride the same single-slot i32
        // wire in memfull lift too. Handle indexes StreamTable/
        // FutureTable directly, no resource-table adoption.
        DefValType::Stream(_) => {
            let raw = handle_slot_i32(slice)?;
            Ok(ComponentValue::Stream(raw))
        }
        DefValType::Future(_) => {
            let raw = handle_slot_i32(slice)?;
            Ok(ComponentValue::Future(raw))
        }
        other => Err(RuntimeError::Unsupported(format!(
            "memory-mode lift: unsupported shape {}",
            def_kind_str(other)
        ))),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn lift_flat_variant_memfull(
    engine: &dyn HostEngine,
    memory: MemoryHandle,
    encoding: StringEncoding,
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
    let borrowed: Vec<Option<&[CoreFlatType]>> =
        case_flats.iter().map(|o| o.as_deref()).collect();
    let cases_for_lift: Vec<(&str, Option<&[CoreFlatType]>)> = labels
        .iter()
        .zip(borrowed.iter())
        .map(|(l, f)| (l.as_str(), *f))
        .collect();

    let smuggled: core::cell::RefCell<Option<RuntimeError>> =
        core::cell::RefCell::new(None);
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
            match lift_flat_component_value_memfull(
                engine, memory, encoding, component, local_types, payload_ty,
                coerced_slots, &mut c, resources,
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

/// Widened flat-lower walker.  Mirror of
/// [`lift_flat_component_value_memfull`]: aggregates recurse,
/// scalars go through [`scalar_lower`], `string` / `list<T>` write
/// their payloads into `memory` via `realloc` and emit
/// `[i32 ptr, i32 tagged]` / `[i32 ptr, i32 count]` on the wire.
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
pub(crate) fn lower_flat_component_value_memfull(
    engine: &dyn HostEngine,
    memory: MemoryHandle,
    realloc: FuncHandle,
    encoding: StringEncoding,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    value: &ComponentValue,
    resources: &mut ResourceCtx<'_>,
) -> Result<Vec<CoreValue>, RuntimeError> {
    if let ValType::Prim(p) = vt {
        return match p {
            PrimValType::String => {
                let ComponentValue::Str(s) = value else {
                    return Err(type_mismatch("string", value));
                };
                let (payload, tagged, align) = encode_string(s, encoding)?;
                #[allow(clippy::cast_possible_truncation)]
                let payload_len = payload.len() as u32;
                let ptr = if payload_len == 0 {
                    0
                } else {
                    let p_ = call_realloc_dyn(engine, realloc, align, payload_len)?;
                    engine
                        .memory_write(memory, u64::from(p_), &payload)
                        .map_err(RuntimeError::Engine)?;
                    p_
                };
                #[allow(clippy::cast_possible_wrap)]
                Ok(vec![
                    CoreValue::I32(ptr as i32),
                    CoreValue::I32(tagged as i32),
                ])
            }
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "memory-mode lower: `error-context` is deferred (M12a)".into(),
            )),
            _ => Ok(scalar_lower(vt, value)?),
        };
    }
    let td = resolve_local_or_outer(component, local_types, match vt {
        ValType::Ref(idx) => *idx,
        ValType::Prim(_) => unreachable!("Prim handled above"),
    })?;
    let dvt = match td.as_ref() {
        TypeDef::Defined(dvt) => dvt,
        other => {
            return Err(RuntimeError::Unsupported(format!(
                "memory-mode lower: Ref does not resolve to a defined value type \
                 (chased to {other:?})"
            )));
        }
    };
    match dvt {
        DefValType::Prim(p) => match p {
            PrimValType::String => {
                lower_flat_component_value_memfull(
                    engine, memory, realloc, encoding, component, local_types,
                    &ValType::Prim(PrimValType::String), value, resources,
                )
            }
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "memory-mode lower: `error-context` is deferred (M12a)".into(),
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
                let mut sub = lower_flat_component_value_memfull(
                    engine, memory, realloc, encoding, component, local_types, &declared.ty,
                    val, resources,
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
                let mut sub = lower_flat_component_value_memfull(
                    engine, memory, realloc, encoding, component, local_types, elem_ty, val,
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
        DefValType::List(elem_ty) => {
            // ADR-018 Option B: `Bytes` fast path (memfull dyn walker).
            if let ComponentValue::Bytes(bytes) = value {
                if !matches!(&**elem_ty, ValType::Prim(PrimValType::U8)) {
                    return Err(type_mismatch("list", value));
                }
                let elem_align =
                    align_of_vt_local(component, local_types, elem_ty)?;
                #[allow(clippy::cast_possible_truncation)]
                let count = bytes.len() as u32;
                let ptr = if count == 0 {
                    0
                } else {
                    let ptr =
                        call_realloc_dyn(engine, realloc, elem_align, count)?;
                    engine
                        .memory_write(memory, u64::from(ptr), bytes)
                        .map_err(RuntimeError::Engine)?;
                    ptr
                };
                #[allow(clippy::cast_possible_wrap)]
                return Ok(vec![
                    CoreValue::I32(ptr as i32),
                    CoreValue::I32(count as i32),
                ]);
            }
            let ComponentValue::List(items) = value else {
                return Err(type_mismatch("list", value));
            };
            let elem_size = size_of_vt_local(component, local_types, elem_ty)?;
            let elem_align = align_of_vt_local(component, local_types, elem_ty)?;
            #[allow(clippy::cast_possible_truncation)]
            let count = items.len() as u32;
            let ptr = if count == 0 {
                0
            } else {
                let total = elem_size
                    .checked_mul(count)
                    .ok_or_else(|| unsupported_overflow("list payload size"))?;
                let ptr = call_realloc_dyn(engine, realloc, elem_align, total)?;
                // ADR-018 MARSHAL-LIST-U8-BULK (Option A): retained
                // for producers that still hand us `List(Vec<U8>)`.
                if matches!(&**elem_ty, ValType::Prim(PrimValType::U8)) {
                    let mut bytes = Vec::with_capacity(items.len());
                    for item in items {
                        let ComponentValue::U8(b) = item else {
                            return Err(type_mismatch("u8", item));
                        };
                        bytes.push(*b);
                    }
                    engine
                        .memory_write(memory, u64::from(ptr), &bytes)
                        .map_err(RuntimeError::Engine)?;
                } else {
                    for (i, item) in items.iter().enumerate() {
                        #[allow(clippy::cast_possible_truncation)]
                        let step = (i as u32)
                            .checked_mul(elem_size)
                            .ok_or_else(|| unsupported_overflow("list element step"))?;
                        let addr = ptr
                            .checked_add(step)
                            .ok_or_else(|| unsupported_overflow("list element address"))?;
                        store_value_at_dyn(
                            engine, component, local_types, elem_ty, item, memory, addr,
                            realloc, encoding, resources,
                        )?;
                    }
                }
                ptr
            };
            #[allow(clippy::cast_possible_wrap)]
            Ok(vec![
                CoreValue::I32(ptr as i32),
                CoreValue::I32(count as i32),
            ])
        }
        DefValType::Variant(cases) => lower_flat_variant_memfull(
            engine, memory, realloc, encoding, component, local_types, cases, value,
            resources,
        ),
        DefValType::Option(inner) => {
            let some_flat = flatten_vt_local(component, local_types, inner)?;
            let mut sub_err: Option<RuntimeError> = None;
            let out = wasmcm_canonical::flat_lower_option(
                &some_flat,
                value,
                |pv| match lower_flat_component_value_memfull(
                    engine, memory, realloc, encoding, component, local_types, inner, pv,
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
                },
            );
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
            let out = wasmcm_canonical::flat_lower_variant(
                &cases_for_lower,
                &variant,
                |case_idx, pv| {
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
                    match lower_flat_component_value_memfull(
                        engine, memory, realloc, encoding, component, local_types,
                        payload_ty, pv, resources,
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
                },
            );
            if let Some(e) = sub_err {
                return Err(e);
            }
            Ok(out?)
        }
        // Wall 15: memfull lower path — the wall-7 lift-to-lower
        // adapter's LOWER side. See [`ResourceCtx::wire_of_by_id`]
        // for why the wire carries the raw handle rather than the
        // rep.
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
            "memory-mode lower: unsupported shape {}",
            def_kind_str(other)
        ))),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn lower_flat_variant_memfull(
    engine: &dyn HostEngine,
    memory: MemoryHandle,
    realloc: FuncHandle,
    encoding: StringEncoding,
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
    let borrowed: Vec<Option<&[CoreFlatType]>> =
        case_flats.iter().map(|o| o.as_deref()).collect();
    let cases_for_lower: Vec<(&str, Option<&[CoreFlatType]>)> = labels
        .iter()
        .zip(borrowed.iter())
        .map(|(l, f)| (l.as_str(), *f))
        .collect();

    let mut sub_err: Option<RuntimeError> = None;
    let out = wasmcm_canonical::flat_lower_variant(
        &cases_for_lower,
        value,
        |case_idx, pv| {
            let payload_ty = cases[case_idx]
                .ty
                .as_ref()
                .expect("callback only fires when case has payload");
            match lower_flat_component_value_memfull(
                engine, memory, realloc, encoding, component, local_types, payload_ty, pv,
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
        },
    );
    if let Some(e) = sub_err {
        return Err(e);
    }
    Ok(out?)
}
