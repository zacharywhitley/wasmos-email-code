//! Shared depth-guard scaffolding for the marshal walkers.
//!
//! Extracted from `marshal/holdout3.rs` as the 7/7-split follow-up.
//! The 7-file split of `marshal.rs` left `holdout3.rs` owning both
//! its memfree + memfull walkers AND the depth-guard primitives that
//! every sibling marshal submodule (`layout`, `layout_local`,
//! `lower_flat`, `lift_flat`, `memory`) needed to import via
//! `super::holdout3::{...}` — an architectural quirk the 7/7 commit
//! flagged as an option to lift out. This module is that lift.
//!
//! Items live here:
//! - [`FLATTEN_RECURSION_DEPTH_CAP`] — hard cap on cross-scope Ref
//!   resolution depth.
//! - [`RefScope`] / [`RefVisited`] — scope-tagged visited-set threaded
//!   through the flatten walker.
//! - [`depth_error`] / [`recursion_error`] — walker-refusal diagnostics.
//! - [`recursion_error_diag`] — feature-gated diagnostic variant.
//! - [`resolve_local_or_outer`] and its `pub(crate)` re-export
//!   [`resolve_local_or_outer_public`] — the interface-local-aware Ref
//!   resolver. Strictly a type-resolution helper rather than a
//!   depth-guard primitive, but co-located here because every sibling
//!   that needs the depth-guard vocabulary also needs the paired
//!   resolver (the two travel as a bundle at every consumer). Keeping
//!   the resolver in `holdout3` would have left the "siblings import
//!   from holdout3" quirk half-alive.

use alloc::borrow::Cow;
use alloc::collections::BTreeSet;
use alloc::format;

use wasmcm_ir::{Component, TypeDef, TypeIdx};

use crate::RuntimeError;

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
                }) => {
                    "origin=Alias(InstanceExport{sort:Type}) — cross-scope \
                       projection produced no self-contained body (inner Ref \
                       without an outer projection, non-Prim source-local leaf, \
                       or projection cycle)"
                }
                Some(wasmcm_ir::Alias::Outer {
                    sort: wasmcm_ir::OuterSortTag::Type,
                    count,
                    ..
                }) if *count >= 1 => {
                    "origin=Alias(Outer{count>=1}) — nested-component type-\
                     scope walk not wired"
                }
                _ => {
                    "origin=Alias(_) — alias flavour not handled by the \
                      borrow-returning outer resolver"
                }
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
