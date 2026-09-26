//! Component-Model type resolution and cross-scope Ref rewriting.
//!
//! Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! Mechanical move only — no logic changes from the pre-split shape.
//!
//! Contains the alias-chase family that resolves a component-level
//! [`TypeIdx`] to a concrete [`TypeDef`], including the Wall 8 Layer 3
//! `mint_synthetic` routing that unblocked girder's browser Slice 1:
//!
//! - [`resolve_type_def`] / [`resolve_type_def_alias_ref`] — base
//!   TypeIdx lookup + alias-chain chase
//! - [`resolve_type_def_through_aliases`] +
//!   [`project_instance_body_type_export`] +
//!   [`project_instance_body_type_export_inlined`] — Wall 8 alias-
//!   chase resolver that mints synthetic type entries via
//!   [`wasmcm_ir::Component::synthetic_type_store`] when embedding a
//!   cross-scope Ref, so the memfree/memfull walkers see fresh non-
//!   colliding indices
//! - [`inline_source_local_refs_in_def_val`] +
//!   [`inline_source_local_ref_in_val`] +
//!   [`resolve_outer_type_for_local_scope`] +
//!   [`rewrite_def_val_source_local_to_outer`] — the source-local /
//!   outer-scope Ref rewriting family the alias-chase drives
//!
//! Every private helper is `pub(crate)` so the still-in-lib.rs canon-
//! lower / canon-lift / validate_ref_imports paths can call them
//! unchanged.

use alloc::collections::BTreeSet;
use alloc::vec::Vec;

use wasmcm_ir::{
    Alias, Component, ComponentTypeExtern, DefValType, ExternType, InstanceTypeDecl, Origin,
    SortTag, TypeDef, TypeIdx, ValType,
};

/// Look up the [`TypeDef`] at a component-level [`TypeIdx`].
///
/// The typeidx space is the union of type-section entries + imports +
/// aliases + component-level exports (which per the CM spec introduce
/// new type-space entries). `component.types` is the producer-keyed
/// vector — only entries with `Origin::Definition(k)` in
/// `types_by_idx` are reachable by direct indexing. Any typeidx
/// introduced by an alias or by a re-projecting export lives at a
/// position where `component.types.get(idx)` would return the wrong
/// value or `None`. Everything must go through `types_by_idx`.
pub(crate) fn resolve_type_def(component: &Component, ty: TypeIdx) -> Option<&TypeDef> {
    let resolved = component.types_by_idx.get(ty.0 as usize)?;
    match resolved.origin {
        Origin::Definition(k) => component.types.get(k as usize),
        // Alias / Import / Canon etc: not needed by the M4 aggregate
        // fixtures; returning None yields a clean Unsupported error
        // from the caller.
        _ => None,
    }
}

/// Count the function-exports of an instance-type at `ty_idx`.
///
/// Returns:
/// - `Some(0)` for a type-only instance-type (an interface exporting
///   only `type`, `alias`, and non-func-typed `export` decls — e.g.
///   `tegmentum:tpm/types@0.1.0` whose WIT declares only records +
///   aliases + resource-type stubs, no functions).
/// - `Some(n)` when `n >= 1` exports have `ComponentTypeExtern::Func(_)`.
/// - `None` when `ty_idx` does not resolve to a `TypeDef::Instance`
///   (either the idx is out of range, points at a non-instance
///   TypeDef, or lives in an alias / import / canon origin slot that
///   [`resolve_type_def`] refuses to chase).
///
/// Used by [`crate::import_validation`] and
/// [`crate::runtime_impl`]'s `import_satisfactions` walk to
/// short-circuit callers of `instantiate_with_imports` that supplied
/// no entry for a type-only instance-typed component-level import.
/// The Runtime treats those (like [`ExternType::Type`] imports) as
/// identity-only — no caller-supplied bag-of-exports is needed
/// because the guest cannot CALL an interface with zero function
/// exports, only reference its types structurally.
///
/// Instance-type-scoped nested `Alias`/`Type` decls extend the local
/// type space but do NOT contribute functions; only
/// `Export { ty: ComponentTypeExtern::Func(_), .. }` decls count.
pub(crate) fn resolve_instance_type_func_count(
    component: &Component,
    ty_idx: TypeIdx,
) -> Option<usize> {
    let td = resolve_type_def(component, ty_idx)?;
    let TypeDef::Instance(body) = td else {
        return None;
    };
    let count = body
        .decls
        .iter()
        .filter(|d| {
            matches!(
                d,
                InstanceTypeDecl::Export {
                    ty: ComponentTypeExtern::Func(_),
                    ..
                }
            )
        })
        .count();
    Some(count)
}

/// Reference-returning alias-chaser used by
/// [`crate::marshal::resolve_local_or_outer`]'s outer-fallback path.
///
/// [`resolve_type_def`] only follows `Origin::Definition` slots; any
/// value-position `Ref(TypeIdx(k))` whose `types_by_idx[k]` origin is
/// `Origin::Alias(_)` — the outer-component alias slots wit-bindgen
/// emits when a func's params or results transitively `use
/// pkg:iface.{some-type}` at component-level — fell through to a
/// "value type references type index N which is outside the outer
/// component's type space" diagnostic even when the alias chain
/// resolves to a perfectly-good `TypeDef::Defined` body.
///
/// This helper closes that gap for the borrow-returning `&TypeDef`
/// pathway by walking `Alias::Outer { sort: Type, count: 0, index }`
/// chains through `types_by_idx` until it reaches an
/// `Origin::Definition(k)` slot, then hands back `&component.types[k]`
/// — no clones, so `marshal::resolve_local_or_outer`'s existing
/// `Result<&'a TypeDef, _>` return type stays.
///
/// **Alias::InstanceExport is intentionally NOT handled here.** The
/// owned-return [`resolve_type_def_through_aliases`] does project
/// InstanceExport bodies out of imported-instance type-bodies, but
/// the projected body's inner `Ref(TypeIdx(_))` arms are scoped to
/// the SOURCE instance body's local type-space, not the outer
/// component's — handing such a body to the marshal walkers (which
/// resolve inner Refs against `types_by_idx`) produces cross-scope
/// mis-resolution (unbounded recursion when a local Ref happens to
/// numerically collide with an outer alias slot). Closing that
/// requires either (i) `Cow<'a, TypeDef>` + a recursive Ref-inliner
/// that rewrites the body's inner Refs against the source instance
/// body's local space, or (ii) threading a local-types override
/// down through every marshal walker so inner Refs resolve in the
/// correct scope — both are wider refactors than a single-rung
/// smoke-ladder step scopes. Endive's `TaskReturn { result:
/// Some(Ref(TypeIdx(N))) }` synthesis where TypeIdx(N)'s origin is
/// `Alias::InstanceExport { sort: Type }` is the concrete surface
/// waiting on that follow-up.
///
/// Depth-bounded at 16 hops for cycle safety, matching
/// [`resolve_type_def_through_aliases_inner`].
pub(crate) fn resolve_type_def_alias_ref(component: &Component, ty: TypeIdx) -> Option<&TypeDef> {
    resolve_type_def_alias_ref_inner(component, ty, 0)
}

pub(crate) fn resolve_type_def_alias_ref_inner(
    component: &Component,
    ty: TypeIdx,
    depth: u32,
) -> Option<&TypeDef> {
    if depth > 16 {
        return None;
    }
    let resolved = component.types_by_idx.get(ty.0 as usize)?;
    match resolved.origin {
        Origin::Definition(k) => component.types.get(k as usize),
        Origin::Alias(k) => {
            let alias = component.aliases.get(k as usize)?;
            match alias {
                Alias::Outer {
                    sort: wasmcm_ir::OuterSortTag::Type,
                    count: 0,
                    index,
                } => resolve_type_def_alias_ref_inner(component, TypeIdx(*index), depth + 1),
                // Outer count>=1 and InstanceExport are intentionally
                // not walked here — see the doc-comment on
                // [`resolve_type_def_alias_ref`] for the cross-scope
                // Ref-rewriting follow-up.
                _ => None,
            }
        }
        // cargo-component 0.21 (wit-component 0.227) emits per-export
        // shim components that hoist every transitively-referenced
        // interface type through a chain of `(import "import-type-X"
        // (type (eq K)))` decls, then re-`(export "X" (type M))`s them
        // out. `absorb_export` inherits the target's origin verbatim,
        // so the re-exported slot lands with `Origin::Import(K)` — the
        // same origin the imported slot carries. Chase through the
        // import's `TypeBound::Eq(target)` to reach the underlying
        // `Definition` body in this same type-space; the shim's
        // instantiate-line `(with "import-type-X" (type OUTER_IDX))`
        // makes the substitution outer-scope-visible at wire time,
        // but for the memory-free walker (which resolves against the
        // shim component's own `types_by_idx`) the intra-component Eq
        // chain is what closes the loop. `SubResource` bounds stay
        // `None` — they are abstract, so the caller must route
        // through `resolve_resource_slot` for handle typing rather
        // than materialising a body here.
        Origin::Import(k) => {
            let imp = component.imports.get(k as usize)?;
            match imp.ty {
                ExternType::Type(wasmcm_ir::TypeBound::Eq(target)) => {
                    resolve_type_def_alias_ref_inner(component, target, depth + 1)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// Alias-chasing companion to [`resolve_type_def`].
///
/// Where [`resolve_type_def`] bails on any origin other than
/// `Origin::Definition`, this walker follows outer aliases and
/// imported-instance projections so that a `TypeIdx` produced by
/// `(alias export $iface "T")` — or by an outer alias inside a nested
/// interface's instance-type body — resolves through to the ultimate
/// [`TypeDef`] body.
///
/// Cycle protection: the walker is bounded by a hard depth cap (16
/// hops). Real corpora don't chain aliases more than 3-4 deep; the
/// cap is defence in depth against a malformed component that
/// self-references. When it triggers we fall back to `None` so the
/// caller surfaces its own diagnostic.
///
/// Returns an owned [`TypeDef`] rather than a borrowed one because
/// the projection-through-instance-body path synthesises a value
/// (walking [`InstanceTypeDecl::Export`] with `Type(Eq(K))` yields the
/// pointed-at slot, which may itself be an alias hop away — the
/// result stitches back-references we can't safely lend a reference
/// into).
pub(crate) fn resolve_type_def_through_aliases(
    component: &Component,
    ty: TypeIdx,
) -> Option<TypeDef> {
    // ADR-0026 Wall 8 Layer 3 (2026-08-13): synthetic TypeIdx entries
    // (high-bit set — see [`wasmcm_ir::index::SYNTHETIC_TYPE_IDX_MARKER`])
    // live in the Component's
    // [`wasmcm_ir::Component::synthetic_type_store`] sidecar populated by
    // the alias-chase resolver below (via the Ref-rewriting inliner
    // [`project_instance_body_type_export_inlined`]). Dispatch there
    // first — synthetic ordinals never overlap the wire-parsed
    // `types_by_idx` space so the raw lookup below would silently miss
    // and callers would surface a spurious "outside the type space"
    // diagnostic. Mirrors the marshal-side dispatch at
    // [`crate::marshal::resolve_local_or_outer`].
    if ty.is_synthetic() {
        return component.resolve_synthetic(ty);
    }
    resolve_type_def_through_aliases_inner(component, ty, 0)
}

pub(crate) fn resolve_type_def_through_aliases_inner(
    component: &Component,
    ty: TypeIdx,
    depth: u32,
) -> Option<TypeDef> {
    if depth > 16 {
        return None;
    }
    let resolved = component.types_by_idx.get(ty.0 as usize)?;
    match resolved.origin {
        Origin::Definition(k) => component.types.get(k as usize).cloned(),
        Origin::Alias(k) => {
            let alias = component.aliases.get(k as usize)?;
            match alias {
                Alias::Outer {
                    sort: wasmcm_ir::OuterSortTag::Type,
                    // Wall-13: at the outer component's `types_by_idx`
                    // scope, the CM `count` field walks parent scopes.
                    // `count == 0` refers to the enclosing scope (this
                    // component's own type space); `count >= 1` walks
                    // out through nested-component boundaries which we
                    // haven't wired for cross-component alias chasing.
                    count: 0,
                    index,
                } => resolve_type_def_through_aliases_inner(component, TypeIdx(*index), depth + 1),
                Alias::InstanceExport {
                    sort: SortTag::Type,
                    instance,
                    name,
                } => {
                    // ADR-0026 Wall 8 Layer 3 (2026-08-13): route through
                    // the Ref-rewriting projection helper FIRST so any
                    // inner `ValType::Ref(source_local_N)` in the returned
                    // body is rewritten to either an outer-scope Ref (when
                    // the source-local slot has an outer preimage), a
                    // `Prim` leaf (when the source-local slot is a bare
                    // primitive), or a synthetic Ref minted into
                    // [`wasmcm_ir::Component::synthetic_type_store`] (when
                    // the source-local slot is a `Defined` aggregate with
                    // no outer preimage). The un-inlined
                    // `project_instance_body_type_export` returns the raw
                    // source-instance-local body verbatim; its inner Refs'
                    // numerals silently collide with unrelated outer
                    // `types_by_idx` slots when downstream walkers
                    // (`type_needs_memory` / `flatten_vt`) chase them, and
                    // the walkers' cycle guard fires as a same-scope
                    // recursion inside a single aliased descent — the
                    // girder-actor `message` record pattern (record with
                    // nested record + list<u8> + list<tuple<string,string>>
                    // projected through an imported types instance) is the
                    // concrete surface this closes. See the tesseract
                    // marshal-side precedent (commit 7000309) for the
                    // pattern. The fallback below preserves pre-fix
                    // acceptance for shapes the inliner refuses (an inner
                    // Ref points at a resource-typed source-local slot
                    // without an outer preimage).
                    let mut visited: BTreeSet<(u32, wasmcm_ir::StringId)> = BTreeSet::new();
                    if let Some(td) = project_instance_body_type_export_inlined(
                        component,
                        *instance,
                        *name,
                        &mut visited,
                    ) {
                        return Some(td);
                    }
                    let inst_entry = component.instances_by_idx.get(*instance as usize)?;
                    let import_ordinal = match inst_entry.origin {
                        Origin::Import(k) => k,
                        _ => return None,
                    };
                    let imp = component.imports.get(import_ordinal as usize)?;
                    let inst_ty_idx = match imp.ty {
                        ExternType::Instance(idx) => idx,
                        _ => return None,
                    };
                    let inst_body = match resolve_type_def(component, inst_ty_idx)? {
                        TypeDef::Instance(b) => b,
                        _ => return None,
                    };
                    project_instance_body_type_export(component, inst_body, *name, depth + 1)
                }
                _ => None,
            }
        }
        // Mirror the borrow-returning
        // [`resolve_type_def_alias_ref_inner`]'s `Origin::Import(k)`
        // chase — see its arm for the cargo-component 0.21 shim-export
        // pattern this closes. `TypeBound::Eq(target)` recurses on
        // `target`; `SubResource` stays `None`.
        Origin::Import(k) => {
            let imp = component.imports.get(k as usize)?;
            match imp.ty {
                ExternType::Type(wasmcm_ir::TypeBound::Eq(target)) => {
                    resolve_type_def_through_aliases_inner(component, target, depth + 1)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// Walk an instance-type body's decls in wire order and project the
/// [`TypeDef`] named `wanted_name`. Handles the three type-export
/// flavours that surface at an instance boundary:
///
/// - `Export { ty: Type(SubResource) }`  → abstract resource. We can't
///   materialise a body — the resource identity is what matters, and
///   for that the caller should route through [`resolve_resource_slot`]
///   instead. Returns `None` here.
/// - `Export { ty: Type(Eq(local_k)) }`  → project the local-space
///   slot at `local_k`. That slot may itself be:
///     - an inline `Type(body)` decl (materialise directly),
///     - an `Alias::Outer { sort: Type, ... }` (chase into
///       `component.types_by_idx`),
///     - or an earlier `Export { Eq(...) }` chain (recurse).
/// - Any other export shape (Func / Value / Instance / CoreModule /
///   Component) → returns `None`; those aren't types in the CM
///   value-position sense.
pub(crate) fn project_instance_body_type_export(
    component: &Component,
    body: &wasmcm_ir::InstanceTypeBody,
    wanted_name: wasmcm_ir::StringId,
    depth: u32,
) -> Option<TypeDef> {
    if depth > 16 {
        return None;
    }
    // First, materialise the body's local type space so `Eq(K)`
    // projections can chase inline `Type` bodies and outer-alias
    // decls to their resolved targets — mirroring the walk in
    // [`resolve_interface_func_slot`].
    let mut local: alloc::vec::Vec<Option<TypeDef>> = alloc::vec::Vec::new();
    for decl in &body.decls {
        match decl {
            InstanceTypeDecl::Type(t) => local.push(Some((**t).clone())),
            InstanceTypeDecl::Alias(alias) => {
                let resolved = match alias {
                    Alias::Outer {
                        sort: wasmcm_ir::OuterSortTag::Type,
                        count: 1,
                        index,
                    } => resolve_type_def_through_aliases_inner(
                        component,
                        TypeIdx(*index),
                        depth + 1,
                    ),
                    Alias::Outer {
                        sort: wasmcm_ir::OuterSortTag::Type,
                        count: 0,
                        index,
                    } => local.get(*index as usize).and_then(Clone::clone),
                    _ => None,
                };
                local.push(resolved);
            }
            InstanceTypeDecl::Export {
                ty: wasmcm_ir::ComponentTypeExtern::Type(bound),
                ..
            } => match bound {
                wasmcm_ir::TypeBound::Eq(target) => {
                    local.push(local.get(target.0 as usize).and_then(Clone::clone));
                }
                wasmcm_ir::TypeBound::SubResource => local.push(None),
            },
            _ => {}
        }
    }
    for decl in &body.decls {
        if let InstanceTypeDecl::Export {
            name,
            ty: wasmcm_ir::ComponentTypeExtern::Type(bound),
        } = decl
        {
            if *name != wanted_name {
                continue;
            }
            return match bound {
                wasmcm_ir::TypeBound::Eq(target) => {
                    local.get(target.0 as usize).and_then(Clone::clone)
                }
                wasmcm_ir::TypeBound::SubResource => None,
            };
        }
    }
    None
}

/// Cross-scope Ref-inlining projection for
/// `Alias::InstanceExport { sort: Type, instance, name }`.
///
/// **Why this exists** — see the design note on
/// [`resolve_type_def_alias_ref`]. [`project_instance_body_type_export`]
/// (the un-inlined companion) hands back a `TypeDef` whose inner
/// `ValType::Ref(TypeIdx(N))` arms are scoped to the SOURCE instance's
/// local type space. Handing that body to the marshal walkers — which
/// resolve inner Refs against the OUTER component's `types_by_idx` — is
/// unsafe: a source-local index N will either miss (spurious
/// "out of range") or numerically collide with an unrelated outer slot
/// (unbounded recursion). The prior attempt reverted for exactly this
/// reason.
///
/// **What this does** — rewrites every inner Ref in the projected body
/// so it is safe to consume in the outer scope:
///
/// - If the source-local slot has a matching outer alias projection —
///   `component.types_by_idx[k].origin ==
///   Alias(InstanceExport { sort: Type, instance == source_instance,
///   name == source_export_name })` — substitute the source-local Ref
///   with `ValType::Ref(TypeIdx(k))`. The downstream walker will chase
///   THAT outer Ref via its own `resolve_local_or_outer` (recursively
///   through this helper if it too is an InstanceExport alias).
/// - Else if the source-local slot resolves to `Defined(Prim(p))`,
///   substitute with `ValType::Prim(p)`.
/// - Else refuse (return `None`) — the Ref points at a source-local
///   aggregate / resource without an outer projection and there is no
///   way to hand it to the outer walker without a fresh outer TypeIdx.
///
/// **Cycle safety.** `visited: &mut BTreeSet<(u32, StringId)>` records
/// every `(instance_ord, export_name)` pair currently on the projection
/// stack. Re-entering the same pair returns `None` rather than
/// recursing — protects against a component whose type body cross-
/// references itself through an alias-export chain (which blew the
/// guest wasm stack on the previous attempt).
///
/// # Approach choice
///
/// This is design-note approach **(A)** — `Cow<'a, TypeDef>` return
/// with a recursive Ref-inliner. Chosen over (B) — threading a
/// per-scope `local_types` override down through every marshal walker
/// — because (A) keeps every downstream signature unchanged; the
/// walkers still see a single `local_types: Option<&[Option<TypeDef>]>`
/// context and consume a `&TypeDef`. (B) would touch every walker fn
/// signature in `marshal.rs` and introduce a scope-stack lifetime the
/// borrow checker fights on the memory-mode path.
pub(crate) fn project_instance_body_type_export_inlined(
    component: &Component,
    instance_ord: u32,
    wanted_name: wasmcm_ir::StringId,
    visited: &mut BTreeSet<(u32, wasmcm_ir::StringId)>,
) -> Option<TypeDef> {
    if !visited.insert((instance_ord, wanted_name)) {
        // Cycle: this (instance, name) pair is already on the
        // projection stack. Bail rather than recurse.
        return None;
    }
    let result = project_instance_body_type_export_inlined_inner(
        component,
        instance_ord,
        wanted_name,
        visited,
    );
    visited.remove(&(instance_ord, wanted_name));
    result
}

pub(crate) fn project_instance_body_type_export_inlined_inner(
    component: &Component,
    instance_ord: u32,
    wanted_name: wasmcm_ir::StringId,
    visited: &mut BTreeSet<(u32, wasmcm_ir::StringId)>,
) -> Option<TypeDef> {
    // 2026-09-06 fuse-hosttest / wasmos-compose closure — handle the
    // `Alias::InstanceExport { sort: Type }` case where the instance
    // comes from an INLINE nested-component instantiation (its origin
    // is `Origin::Definition(k)` indexing into
    // `component.component_instances`) rather than an outer-declared
    // import. wasmos_compose-emitted bundles express
    // `wasmos:buffer/types@0.1.0` as an inline `(component ...)`
    // followed by `(instance (;N;) (instantiate M))` + alias-exports;
    // without this arm the walker returned None and Wall 7 refused
    // the composed `[method]buffer.seal` shim with the misleading
    // "outside the type space" diagnostic (see the enriched Wall 7
    // refuse message in canon_lower.rs). Short-circuits into the
    // nested component's own type space (or the outer's, for the
    // `InlineExports` bag-of-exports flavour) — the fall-through
    // materialisation below the outer let-binding is bypassed
    // because the definition-side path has no cross-scope Ref
    // rewriting to do.
    let inst_entry = component.instances_by_idx.get(instance_ord as usize)?;
    let _ = visited; // Reserved for a future cross-scope Ref-rewrite pass on the definition path.
    let import_ordinal = match inst_entry.origin {
        Origin::Import(k) => k,
        Origin::Definition(k) => {
            let ci = component.component_instances.get(k as usize)?;
            match ci {
                wasmcm_ir::ComponentInstance::Instantiate {
                    component: nested_ord,
                    ..
                } => {
                    let nested = component.components.get(nested_ord.0 as usize)?;
                    let wanted_str = component.strings.get(wanted_name)?;
                    for exp in nested.exports.iter() {
                        if exp.name.name.as_ref() == wanted_str {
                            if let wasmcm_ir::SortIdx::Type(tidx) = exp.target {
                                return resolve_type_def(nested, tidx).cloned();
                            }
                        }
                    }
                    return None;
                }
                wasmcm_ir::ComponentInstance::InlineExports(exports) => {
                    let wanted_str = component.strings.get(wanted_name)?;
                    for exp in exports.iter() {
                        if exp.name.name.as_ref() == wanted_str {
                            if let wasmcm_ir::SortIdx::Type(tidx) = exp.target {
                                return resolve_type_def(component, tidx).cloned();
                            }
                        }
                    }
                    return None;
                }
            }
        }
        _ => return None,
    };
    let imp = component.imports.get(import_ordinal as usize)?;
    let inst_ty_idx = match imp.ty {
        ExternType::Instance(idx) => idx,
        _ => return None,
    };
    let inst_body = match resolve_type_def(component, inst_ty_idx)? {
        TypeDef::Instance(b) => b,
        _ => return None,
    };
    // Materialise the source instance's local type space AND, in
    // parallel, capture each slot's outer-scope preimage (where one
    // exists) so we can substitute a source-local `Ref(local_k)` with
    // an outer `Ref(outer_j)` when the walker later chases it. Every
    // slot picks up an outer preimage from one of three sources:
    //
    // 1. `Alias::Outer { count: 1, sort: Type, index: N }` decls — the
    //    source-local slot IS `outer.types_by_idx[N]`; substitute
    //    directly with `TypeIdx(N)`.
    // 2. `Export { name: X, ty: Type(_) }` decls — resolved after this
    //    walk by scanning outer `types_by_idx` for `Alias::InstanceExport
    //    { sort: Type, instance: instance_ord, name: X }` slots (that IS
    //    the outer projection of this named type export).
    // 3. `Type(_)` inline decls — no outer preimage; substitution only
    //    works when the inline body is a bare `Prim`.
    //
    // Mirrors the local-space walk in
    // [`project_instance_body_type_export`] and
    // [`resolve_interface_func_slot`].
    let mut source_local: alloc::vec::Vec<Option<TypeDef>> = alloc::vec::Vec::new();
    let mut source_local_export_names: alloc::vec::Vec<Option<wasmcm_ir::StringId>> =
        alloc::vec::Vec::new();
    let mut source_local_to_outer: alloc::vec::Vec<Option<TypeIdx>> = alloc::vec::Vec::new();
    for decl in &inst_body.decls {
        match decl {
            InstanceTypeDecl::Type(t) => {
                source_local.push(Some((**t).clone()));
                source_local_export_names.push(None);
                source_local_to_outer.push(None);
            }
            InstanceTypeDecl::Alias(alias) => {
                let (resolved, outer_pre) = match alias {
                    Alias::Outer {
                        sort: wasmcm_ir::OuterSortTag::Type,
                        count: 1,
                        index,
                    } => (
                        // Route through the scope-safe helper: if the
                        // outer TypeIdx traces through
                        // `Alias::InstanceExport { sort: Type, ... }`,
                        // its raw body carries source-instance-local
                        // Refs whose numerals silently collide with
                        // unrelated slots when stored into
                        // `source_local`. See the doc-comment on
                        // [`resolve_outer_type_for_local_scope`] for
                        // the DuckLink surface this closes.
                        resolve_outer_type_for_local_scope(component, TypeIdx(*index), visited),
                        Some(TypeIdx(*index)),
                    ),
                    Alias::Outer {
                        sort: wasmcm_ir::OuterSortTag::Type,
                        count: 0,
                        index,
                    } => (
                        source_local.get(*index as usize).and_then(Clone::clone),
                        source_local_to_outer.get(*index as usize).and_then(|o| *o),
                    ),
                    _ => (None, None),
                };
                source_local.push(resolved);
                source_local_export_names.push(None);
                source_local_to_outer.push(outer_pre);
            }
            InstanceTypeDecl::Export {
                name,
                ty: wasmcm_ir::ComponentTypeExtern::Type(bound),
            } => {
                match bound {
                    wasmcm_ir::TypeBound::Eq(target) => {
                        let td = source_local.get(target.0 as usize).and_then(Clone::clone);
                        source_local.push(td);
                        // The Eq(K) export re-exports slot K under a new
                        // name. Inherit K's outer preimage if any — the
                        // named-export scan below will layer its own
                        // preimage on top when the outer component
                        // projects THIS export by name.
                        source_local_to_outer.push(
                            source_local_to_outer
                                .get(target.0 as usize)
                                .and_then(|o| *o),
                        );
                    }
                    wasmcm_ir::TypeBound::SubResource => {
                        source_local.push(None);
                        source_local_to_outer.push(None);
                    }
                }
                source_local_export_names.push(Some(*name));
            }
            _ => {}
        }
    }
    // Layer named-export outer preimages on top: scan outer
    // `types_by_idx` for `Alias::InstanceExport { sort: Type, instance
    // == instance_ord, name == <slot's export name> }` and record the
    // outer TypeIdx. This picks up type exports that don't have an
    // Alias::Outer origin (i.e. the interface declared the type
    // directly, and the outer component aliased it out by name).
    for (outer_idx, r) in component.types_by_idx.iter().enumerate() {
        let Origin::Alias(k) = r.origin else { continue };
        let Some(alias) = component.aliases.get(k as usize) else {
            continue;
        };
        let a_name = match alias {
            Alias::InstanceExport {
                sort: SortTag::Type,
                instance,
                name,
            } if *instance == instance_ord => *name,
            _ => continue,
        };
        for (slot, maybe_name) in source_local_export_names.iter().enumerate() {
            if maybe_name == &Some(a_name) && source_local_to_outer[slot].is_none() {
                source_local_to_outer[slot] = Some(TypeIdx(outer_idx as u32));
            }
        }
    }
    // Find the wanted export's TypeDef body in the source instance.
    //
    // Re-export short-circuit: when the export is `Type(Eq(target))`
    // and the source-local slot for `target` has an outer preimage
    // (source_local_to_outer[target] = Some(outer_idx)), the export is
    // SEMANTICALLY IDENTICAL to that outer TypeIdx.  Return the outer
    // preimage's body directly — chased through the alias — rather
    // than the inlined-Refs copy the walk below would produce.
    //
    // Rationale: source_local's TypeDef bodies carry source-instance-
    // local Refs (`Ref(TypeIdx(k))` bound to the SOURCE instance's
    // local type space).  Copying them into the destination scope and
    // rewriting via `inline_source_local_refs_in_def_val` walks
    // each Ref through `source_local_to_outer[k]` — but for a body
    // whose target IS a re-export (the source_local slot itself was
    // built from a source-scope Alias/Eq to another slot), the
    // rewriter substitutes destination-scope Refs that, when
    // downstream `flatten_vt_local` re-projects them, produce
    // structurally-larger flat forms than the semantically-identical
    // outer preimage.
    //
    // Concrete case that surfaced this bug at the M12c-adjacent
    // Endive smoke rung (2026-07-29):
    // * TypeIdx(20) = `Alias::InstanceExport { instance: 1, name: "type" }`
    // * Instance 1's decl 0 = `Alias::Outer { count: 1, index: 1 }` →
    //   source_local[0] = resolve_through_aliases(TypeIdx(1)) =
    //   `Record { Ref(local 1 = Enum), String }` (from instance 0's
    //   projection).
    // * Instance 1's decl 1 = `Export { name: "type", ty: Type(Eq(0)) }` →
    //   source_local[1] = clone of local[0].
    // * source_local_to_outer[0] = Some(TypeIdx(1)) (from the Alias::Outer
    //   line), and [1] = clone.
    // * Without this short-circuit: return the Record body, walker
    //   flattens field `Ref(local 1 = Enum)` = 1 slot but the Ref
    //   substitution rewrites to outer TypeIdx(1), whose downstream
    //   flatten re-projects the same Record → 3 slot flat. Field sum
    //   = 3 + 2 = 5 slots.
    // * With this short-circuit: chase outer TypeIdx(1) directly →
    //   flatten sees the outer body ONCE, produces 3 slot flat.
    // Both TypeIdx(1) and TypeIdx(20) now flatten to 3 slots, and
    // the enclosing Result{ok=4-slot Record, err=3-slot Record} flat
    // = 1 + max(4, 3) = 5 slots — matches wit-bindgen's emit for
    // slot .4 in the wasi:http adapter-wasm-cm.
    let mut wanted_body: Option<TypeDef> = None;
    for decl in &inst_body.decls {
        if let InstanceTypeDecl::Export {
            name,
            ty: wasmcm_ir::ComponentTypeExtern::Type(bound),
        } = decl
        {
            if *name != wanted_name {
                continue;
            }
            wanted_body = match bound {
                wasmcm_ir::TypeBound::Eq(target) => {
                    if let Some(Some(outer_preimage)) = source_local_to_outer.get(target.0 as usize)
                    {
                        // Alias to an outer TypeIdx. First try the
                        // borrow-returning alias chase (Outer-count-0
                        // hops through outer Definition slots).  If
                        // that fails, the outer preimage is itself an
                        // InstanceExport projection — recurse via the
                        // full projection so the returned body chases
                        // all the way through nested re-exports to a
                        // scope-safe body.
                        if let Some(td) = resolve_type_def_alias_ref(component, *outer_preimage) {
                            return Some(td.clone());
                        }
                        if let Some(resolved) =
                            component.types_by_idx.get(outer_preimage.0 as usize)
                        {
                            if let Origin::Alias(k) = resolved.origin {
                                if let Some(Alias::InstanceExport {
                                    sort: SortTag::Type,
                                    instance: inner_instance,
                                    name: inner_name,
                                }) = component.aliases.get(k as usize)
                                {
                                    if let Some(td) = project_instance_body_type_export_inlined(
                                        component,
                                        *inner_instance,
                                        *inner_name,
                                        visited,
                                    ) {
                                        return Some(td);
                                    }
                                }
                            }
                        }
                    }
                    source_local.get(target.0 as usize).and_then(Clone::clone)
                }
                wasmcm_ir::TypeBound::SubResource => None,
            };
            break;
        }
    }
    let wanted_body = wanted_body?;
    // Rewrite inner Refs. Only `TypeDef::Defined(_)` bodies need
    // rewriting — Func / Component / Instance / Resource are not in
    // value position from the perspective of the walkers that consult
    // this projection, and their inner refs would be Bug #other's
    // problem.
    match wanted_body {
        TypeDef::Defined(dvt) => {
            let inlined = inline_source_local_refs_in_def_val(
                component,
                &source_local,
                &source_local_to_outer,
                &dvt,
                visited,
            )?;
            Some(TypeDef::Defined(inlined))
        }
        other => Some(other),
    }
}

/// Recursive Ref rewriter for [`DefValType`].
///
/// Walks a `DefValType` and rewrites every inner `ValType::Ref` whose
/// index is source-instance-local. Returns `None` on any leaf we
/// cannot safely rewrite (aggregate / resource / func without an outer
/// projection) — the caller surfaces that as a diagnostic naming the
/// original alias.
pub(crate) fn inline_source_local_refs_in_def_val(
    component: &Component,
    source_local: &[Option<TypeDef>],
    source_local_to_outer: &[Option<TypeIdx>],
    dvt: &DefValType,
    visited: &mut BTreeSet<(u32, wasmcm_ir::StringId)>,
) -> Option<DefValType> {
    use alloc::boxed::Box;
    match dvt {
        DefValType::Prim(p) => Some(DefValType::Prim(*p)),
        DefValType::Record(fields) => {
            let mut out = alloc::vec::Vec::with_capacity(fields.len());
            for f in fields.iter() {
                let ty = inline_source_local_ref_in_val(
                    component,
                    source_local,
                    source_local_to_outer,
                    &f.ty,
                    visited,
                )?;
                out.push(wasmcm_ir::RecordField { name: f.name, ty });
            }
            Some(DefValType::Record(out.into_boxed_slice()))
        }
        DefValType::Variant(cases) => {
            let mut out = alloc::vec::Vec::with_capacity(cases.len());
            for c in cases.iter() {
                let ty = match &c.ty {
                    None => None,
                    Some(v) => Some(inline_source_local_ref_in_val(
                        component,
                        source_local,
                        source_local_to_outer,
                        v,
                        visited,
                    )?),
                };
                out.push(wasmcm_ir::VariantCase {
                    name: c.name,
                    ty,
                    refines: c.refines,
                });
            }
            Some(DefValType::Variant(out.into_boxed_slice()))
        }
        DefValType::List(inner) => {
            let inner = inline_source_local_ref_in_val(
                component,
                source_local,
                source_local_to_outer,
                inner,
                visited,
            )?;
            Some(DefValType::List(Box::new(inner)))
        }
        DefValType::Tuple(elements) => {
            let mut out = alloc::vec::Vec::with_capacity(elements.len());
            for e in elements.iter() {
                out.push(inline_source_local_ref_in_val(
                    component,
                    source_local,
                    source_local_to_outer,
                    e,
                    visited,
                )?);
            }
            Some(DefValType::Tuple(out.into_boxed_slice()))
        }
        DefValType::Flags(labels) => Some(DefValType::Flags(labels.clone())),
        DefValType::Enum(labels) => Some(DefValType::Enum(labels.clone())),
        DefValType::Option(inner) => {
            let inner = inline_source_local_ref_in_val(
                component,
                source_local,
                source_local_to_outer,
                inner,
                visited,
            )?;
            Some(DefValType::Option(Box::new(inner)))
        }
        DefValType::Result { ok, err } => {
            let ok = match ok {
                None => None,
                Some(v) => Some(Box::new(inline_source_local_ref_in_val(
                    component,
                    source_local,
                    source_local_to_outer,
                    v,
                    visited,
                )?)),
            };
            let err = match err {
                None => None,
                Some(v) => Some(Box::new(inline_source_local_ref_in_val(
                    component,
                    source_local,
                    source_local_to_outer,
                    v,
                    visited,
                )?)),
            };
            Some(DefValType::Result { ok, err })
        }
        // `own<T>` / `borrow<T>` carry a TypeIdx that resolves via
        // `resolve_resource_slot` — that resolver already handles the
        // aliased/imported InstanceExport shape correctly, so the outer
        // walker's resource-first probe in `flatten_vt` will succeed
        // even when the resource TypeIdx is source-local. Substitute
        // to the outer projection when we can find one (keeps
        // diagnostics stable); otherwise leave the TypeIdx as-is and
        // hope resolve_resource_slot lifts it. If neither works, the
        // walker surfaces `UnknownResourceType` cleanly.
        DefValType::Own(idx) => {
            let outer = source_local_to_outer
                .get(idx.0 as usize)
                .and_then(|s| *s)
                .unwrap_or(*idx);
            Some(DefValType::Own(outer))
        }
        DefValType::Borrow(idx) => {
            let outer = source_local_to_outer
                .get(idx.0 as usize)
                .and_then(|s| *s)
                .unwrap_or(*idx);
            Some(DefValType::Borrow(outer))
        }
        // Deferred value-type variants — surface as None so the
        // caller falls back to its existing Unsupported diagnostic
        // rather than silently mis-inlining.
        DefValType::Stream(_)
        | DefValType::Future(_)
        | DefValType::Map { .. }
        | DefValType::FixedLengthList { .. }
        | DefValType::ErrorContext => None,
    }
}

/// Resolve an outer-scope `TypeIdx` into a [`TypeDef`] whose inner
/// `Ref` arms are safe to consume when the body will be stored into a
/// downstream local scope (an interface's `local_types` for
/// [`resolve_interface_func_slot`], or the source instance's
/// `source_local` for
/// [`project_instance_body_type_export_inlined_inner`]).
///
/// **Why not just [`resolve_type_def_through_aliases`]?** — that walker
/// resolves `Alias::InstanceExport { sort: Type, ... }` by handing back
/// the source-instance's raw `TypeDef` body via
/// [`project_instance_body_type_export`]. The body's inner
/// `Ref(TypeIdx(N))` arms are source-instance-local — `N` counts into
/// the source instance's type space. When that body lands in the
/// destination scope's `local_types` slot, the marshal walker's
/// [`marshal::resolve_local_or_outer`] resolves inner Refs against the
/// destination `local_types` FIRST — and a source-local `N` numerically
/// colliding with an unrelated destination slot silently walks the
/// wrong body (produces the "spurious cycle" fingerprint that Wall
/// 13's cycle guard trips on).
///
/// This helper detects the `Alias::InstanceExport` case and routes
/// through [`project_instance_body_type_export_inlined`] instead —
/// that inliner rewrites every source-local Ref to an outer-scope Ref
/// (via the source-local → outer preimage map) or a `Prim` leaf. The
/// returned body is scope-safe for the destination.  Non-InstanceExport
/// chains fall back to [`resolve_type_def_through_aliases`] unchanged —
/// those are pure outer-scope chains whose inner Refs are already
/// outer-scope.
///
/// The `visited` set is threaded so the caller's projection stack
/// (when a `project_instance_body_type_export_inlined_inner` frame
/// invokes this helper) still guards against `(instance, name)`
/// re-entry across the inlining hop.
///
/// # Concrete surface (2026-08-10, DuckLink smoke)
///
/// `duckdb:extension/storage-host@4.0.0` imports the shared `types`
/// interface and re-projects its `duckvalue` type via
/// `Alias::Outer { count: 1, index: N }` inside the storage-host
/// interface body. Outer TypeIdx `N` is `Alias::InstanceExport
/// { sort: Type, instance: types_instance, name: "duckvalue" }`. The
/// `duckvalue` variant's `blob` case payload is `Ref(TypeIdx(10))`
/// meaning "types-instance-local slot 10 = `list<u8>`". Storage-host's
/// own local slot 10 is `scan-filter` (unrelated). Without this
/// helper the walker's `resolve_local_or_outer` chased `scan-filter`
/// via storage-host's local slot and Wall 13's cycle guard tripped
/// on the manufactured recursion. With this helper the inliner
/// substitutes source-local `Ref(10)` for the outer projection of
/// `list<u8>` BEFORE storage into `local_types` — the walker sees
/// an outer-scope Ref that resolves cleanly to `list<u8>`, and the
/// chain flattens.
pub(crate) fn resolve_outer_type_for_local_scope(
    component: &Component,
    outer_idx: TypeIdx,
    visited: &mut BTreeSet<(u32, wasmcm_ir::StringId)>,
) -> Option<TypeDef> {
    if let Some(resolved) = component.types_by_idx.get(outer_idx.0 as usize) {
        if let Origin::Alias(k) = resolved.origin {
            if let Some(Alias::InstanceExport {
                sort: SortTag::Type,
                instance,
                name,
            }) = component.aliases.get(k as usize)
            {
                if let Some(td) =
                    project_instance_body_type_export_inlined(component, *instance, *name, visited)
                {
                    return Some(td);
                }
                // Projection refused (an inner Ref had no outer
                // preimage / Prim leaf, or the projection walked into
                // a cycle its visited set caught). Fall through to
                // the raw alias-chase below — still returns the
                // pre-fix (potentially source-local-Ref) body, so the
                // caller's downstream diagnostic surface matches the
                // pre-fix shape rather than silently regressing.
            }
        }
    }
    resolve_type_def_through_aliases(component, outer_idx)
}

/// Recursive Ref rewriter for [`ValType`]. See
/// [`inline_source_local_refs_in_def_val`] for the substitution rules.
///
/// **Cycle detection across projections.** When the substituted outer
/// TypeIdx is itself an `Alias::InstanceExport { sort: Type }`, we
/// recursively invoke [`project_instance_body_type_export_inlined`]
/// with the SAME `visited` set. That descent doesn't consume the
/// result — its purpose is to prove the type graph reachable from this
/// point is acyclic (returns `Some(_)`) or to trip the cycle guard
/// (returns `None`, which we propagate as `None` from here). Without
/// this hop the walker would happily emit a body pointing at outer
/// Ref X whose projected body points at outer Ref Y whose projected
/// body points at outer Ref X — the walker re-enters
/// `resolve_local_or_outer` for each Ref with a fresh visited set,
/// and the loop only surfaces as a `call stack exhausted` guest-side
/// trap. That was the failure mode of the previous revert.
pub(crate) fn inline_source_local_ref_in_val(
    component: &Component,
    source_local: &[Option<TypeDef>],
    source_local_to_outer: &[Option<TypeIdx>],
    vt: &ValType,
    visited: &mut BTreeSet<(u32, wasmcm_ir::StringId)>,
) -> Option<ValType> {
    match vt {
        ValType::Prim(p) => Some(ValType::Prim(*p)),
        ValType::Ref(idx) => {
            // If the source-local slot has a matching outer projection,
            // substitute the source-local Ref with the outer Ref.
            if let Some(Some(outer)) = source_local_to_outer.get(idx.0 as usize) {
                // Cycle probe: if the outer TypeIdx is another
                // InstanceExport, recursively project through the same
                // visited set. Discard the projected body — this is
                // purely a graph-reachability check that surfaces
                // `None` when a cycle would loop the walker.
                if let Some(resolved) = component.types_by_idx.get(outer.0 as usize) {
                    if let Origin::Alias(k) = resolved.origin {
                        if let Some(Alias::InstanceExport {
                            sort: SortTag::Type,
                            instance,
                            name,
                        }) = component.aliases.get(k as usize)
                        {
                            project_instance_body_type_export_inlined(
                                component, *instance, *name, visited,
                            )?;
                        }
                    }
                }
                return Some(ValType::Ref(*outer));
            }
            // No outer projection. Fall back to inlining a Prim leaf
            // if the source-local body is a bare primitive.
            let slot = source_local.get(idx.0 as usize)?.as_ref()?;
            match slot {
                TypeDef::Defined(DefValType::Prim(p)) => Some(ValType::Prim(*p)),
                // wasmos ADR-0026 F.6 (2026-08-10): source-local Ref
                // to an aggregate `TypeDef::Defined` — mint a fresh
                // outer TypeIdx into the Component's synthetic type
                // store. The lifted body is the source-local Def with
                // its inner Refs recursively rewritten to outer /
                // Prim leaves — WITHOUT that recursive rewrite the
                // synthetic entry would still reference source-local
                // Refs the outer walker can't resolve.
                //
                // Refuse (return `None`, matching pre-fix behaviour)
                // when:
                // - No synthetic store is attached (caller didn't run
                //   attach_synthetic_type_store_if_missing yet), OR
                // - The inner rewrite couldn't complete for one of the
                //   sub-refs (e.g. a resource-typed field, an inner
                //   cross-scope projection that itself refused).
                //
                // The refusal falls through to the caller's existing
                // `Unsupported` diagnostic surface unchanged, so
                // pre-fix callers without a store see identical
                // behaviour.
                TypeDef::Defined(def) => {
                    let lifted = rewrite_def_val_source_local_to_outer(
                        component,
                        source_local,
                        source_local_to_outer,
                        def,
                        visited,
                    )?;
                    let synth_idx = component.mint_synthetic(TypeDef::Defined(lifted));
                    Some(ValType::Ref(synth_idx))
                }
                // Non-Defined slot — resource / func / component /
                // instance. Refuse; the caller drops back to the
                // existing Unsupported diagnostic.
                _ => None,
            }
        }
    }
}

/// wasmos ADR-0026 F.6 (2026-08-10) — walk a source-local
/// [`DefValType`] and rewrite every embedded source-local `Ref` to
/// its outer preimage (or inlined Prim leaf), producing a fully-
/// self-contained `DefValType` the caller can mint into a synthetic
/// outer TypeIdx.
///
/// Returns `None` (which the caller propagates as the pre-fix
/// refusal) when any inner Ref can't be resolved. That preserves the
/// pre-fix "we refused" shape rather than silently producing a
/// half-lifted body that would later trip a downstream resolver on
/// an unresolvable inner Ref.
///
/// Cycle detection: reuses the caller's `visited` set. If a Ref
/// resolves to an aggregate that then references itself (or the
/// original starting slot), the recursive call re-enters and the
/// projection walker's own cycle guard trips (returns `None` from
/// `inline_source_local_ref_in_val`).
pub(crate) fn rewrite_def_val_source_local_to_outer(
    component: &Component,
    source_local: &[Option<TypeDef>],
    source_local_to_outer: &[Option<TypeIdx>],
    def: &DefValType,
    visited: &mut BTreeSet<(u32, wasmcm_ir::StringId)>,
) -> Option<DefValType> {
    use alloc::boxed::Box;
    use wasmcm_ir::{RecordField, VariantCase};
    let rewrite = |vt: &ValType,
                   visited: &mut BTreeSet<(u32, wasmcm_ir::StringId)>|
     -> Option<ValType> {
        inline_source_local_ref_in_val(component, source_local, source_local_to_outer, vt, visited)
    };
    match def {
        // Prim / bare cases pass through — no inner Refs to rewrite.
        DefValType::Prim(p) => Some(DefValType::Prim(*p)),
        DefValType::Enum(labels) => Some(DefValType::Enum(labels.clone())),
        DefValType::Flags(labels) => Some(DefValType::Flags(labels.clone())),

        // Homogeneous element types — walk the element.
        DefValType::List(inner) => {
            let inner_out = rewrite(inner, visited)?;
            Some(DefValType::List(Box::new(inner_out)))
        }
        DefValType::Option(inner) => {
            let inner_out = rewrite(inner, visited)?;
            Some(DefValType::Option(Box::new(inner_out)))
        }

        // Tuple / Record / Variant / Result — walk every field/case.
        DefValType::Tuple(types) => {
            let mut out = Vec::with_capacity(types.len());
            for t in types.iter() {
                out.push(rewrite(t, visited)?);
            }
            Some(DefValType::Tuple(out.into_boxed_slice()))
        }
        DefValType::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for f in fields.iter() {
                out.push(RecordField {
                    name: f.name,
                    ty: rewrite(&f.ty, visited)?,
                });
            }
            Some(DefValType::Record(out.into_boxed_slice()))
        }
        DefValType::Variant(cases) => {
            let mut out = Vec::with_capacity(cases.len());
            for c in cases.iter() {
                let ty_out = match &c.ty {
                    Some(t) => Some(rewrite(t, visited)?),
                    None => None,
                };
                out.push(VariantCase {
                    name: c.name,
                    ty: ty_out,
                    refines: c.refines,
                });
            }
            Some(DefValType::Variant(out.into_boxed_slice()))
        }
        DefValType::Result { ok, err } => {
            let ok_out = match ok {
                Some(t) => Some(rewrite(t, visited)?),
                None => None,
            };
            let err_out = match err {
                Some(t) => Some(rewrite(t, visited)?),
                None => None,
            };
            Some(DefValType::Result {
                ok: ok_out.map(Box::new),
                err: err_out.map(Box::new),
            })
        }

        // Own / Borrow / Stream / Future / ErrorContext — resource-
        // family arms. Refuse: rewriting resource identity across
        // scope boundaries needs the resource-table machinery
        // (Wall 12) that this helper doesn't wire. Falling back to
        // the pre-fix refusal is correct — the caller's Unsupported
        // diagnostic shape is preserved.
        _ => None,
    }
}
