//! Interface func-slot resolution + interface-local type inlining.
//!
//! Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! Mechanical move only — no logic changes from the pre-split shape.
//!
//! Contains the interface-side type-resolution family the canon-lower
//! trampoline mint synthesizers reach for:
//!
//!   - `resolve_interface_func_slot` — locate a `func_name` inside an
//!     interface (instance-typed) import's declarations and return
//!     the 0-based `func_idx` + resolved `FuncType` + interface-
//!     local type space
//!   - `extract_iface_func_names` — enumerate an interface's declared
//!     func-export names in wire order (Wall 11 ordering translation)
//!   - `inline_local_type_refs` / `inline_local_val_ref` — resolve
//!     interface-local `ValType::Ref` slots against the interface's
//!     own type space (Prim-only inlining; aggregates stay as Refs
//!     the trampoline chases at call time)
//!
//! Every extracted top-level item is `pub(crate)` — the internal
//! call graph is unchanged from the pre-split shape.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use wasmcm_ir::{
    Alias, Component, DefValType, ExternType, FuncType, InstanceTypeDecl, Origin, SortTag,
    TypeDef, TypeIdx, ValType,
};

use crate::{
    marshal, resolve_outer_type_for_local_scope, resolve_type_def, RuntimeError,
    SUBRES_SYNTH_BASE,
};

pub(crate) fn resolve_interface_func_slot(
    component: &Component,
    interface_ty_idx: TypeIdx,
    func_name: &str,
) -> Result<
    (
        u32,
        wasmcm_ir::FuncType,
        Vec<Option<TypeDef>>,
        Vec<Option<TypeIdx>>,
    ),
    RuntimeError,
> {
    let td = resolve_type_def(component, interface_ty_idx).ok_or_else(|| {
        RuntimeError::Unsupported(alloc::format!(
            "canon-lower target interface type-idx {interface_ty_idx:?} does not \
             resolve to a component-level TypeDef",
        ))
    })?;
    let TypeDef::Instance(instance_body) = td else {
        return Err(RuntimeError::Unsupported(alloc::format!(
            "canon-lower target interface type-idx {interface_ty_idx:?} is not an \
             instance-type"
        )));
    };
    let mut func_slot: u32 = 0;
    // Interface-scoped type-idx resolution: `ComponentTypeExtern::Func(TypeIdx(i))`
    // inside the export decl is *local* to the instance-type body —
    // `i` counts the type-space-introducing decls in wire order, NOT
    // into the outer component's `types_by_idx`. Wall 10b: the local
    // type space grows through THREE flavours of decl, all mixed in
    // wire order — `Type` (inline body), `Alias` whose sort is Type
    // (project a sibling instance's exported type, e.g. the wit
    // `use wasi:io/poll.{pollable}` idiom), and `Export` whose
    // extern-type is `Type(bound)` (a type-export like
    // `(export "instant" (type (eq 0)))` bumps the slot count with a
    // body that is either `Eq(k)` — same TypeDef as local[k] — or
    // `SubResource` — abstract). Pre-Wall-10b the loop only counted
    // `Type` decls; the alias- and export-slotted entries fell into
    // the interstitial indices and any func-idx that pointed at one
    // of them landed as "local type-idx out of range".
    let mut local_types: Vec<Option<TypeDef>> = Vec::new();
    // Wall 12: per-local-slot outer [`TypeIdx`] preimage. When the
    // interface's declaration is an `Alias::Outer { sort: Type, count:
    // 1, index }`, the local slot IS `outer.types_by_idx[index]` —
    // record that idx verbatim. For `Alias::Outer { count: 0, index }`
    // (project a sibling local slot), inherit its outer preimage.
    // Type-export decls (`Export { ty: Type(_) }`) initially get None;
    // the named-export scan below layers in outer preimages found via
    // `Alias::InstanceExport { sort: Type, instance: <iface>, name }`
    // slots in the outer's `types_by_idx`. Threaded into the
    // trampoline's [`marshal::ResourceCtx::local_to_outer_res`] so
    // Own / Borrow arms of the walker can resolve interface-local
    // resource Refs (in particular abstract `type (sub resource)`
    // exports whose body lives at `None`) to the outer `ResourceId`
    // via [`marshal::resolve_resource_id_local`].
    let mut local_to_outer: Vec<Option<TypeIdx>> = Vec::new();
    let mut export_names: Vec<Option<wasmcm_ir::StringId>> = Vec::new();
    // M15.7g: parallel vec marking slots that are `Export(Type(SubResource))`
    // — the concrete shape whose local body lands as `None` and whose
    // outer preimage is missing whenever the outer never aliases the
    // export. Used below to gate the sentinel-preimage layering.
    let mut is_subres_slot: Vec<bool> = Vec::new();
    for decl in &instance_body.decls {
        match decl {
            InstanceTypeDecl::Type(body) => {
                local_types.push(Some((**body).clone()));
                local_to_outer.push(None);
                export_names.push(None);
                is_subres_slot.push(false);
            }
            InstanceTypeDecl::Alias(alias) => {
                // The alias grows the type space by one slot.  When
                // the alias projects a resolvable *type*, materialise
                // the pointed-at [`TypeDef`] into the slot so
                // downstream Refs (in particular Refs *inside*
                // aggregate bodies, walked at call time by
                // [`crate::marshal::flatten_vt_local`]) chase the
                // real body rather than falling through to the
                // outer component's `types_by_idx` at the same numeric
                // index (which produces a spurious "instancetype in
                // value position" diagnostic — CM spec's local /
                // outer type spaces are entirely disjoint).
                //
                // Concretely: wit-bindgen 0.36+ emits `use pkg:iface.{r}`
                // (or the equivalent implicit `use` for a resource
                // referenced in a func-typed export) as an
                // `Alias::Outer { count: 1, sort: Type, index }` inside
                // the enclosing interface's instance-type body — count=1
                // walks one scope out (from the instance-type body to
                // the enclosing component's type space), and `index` is
                // that outer scope's `TypeIdx`. Resolve that here.
                //
                // Other alias shapes (`Alias::InstanceExport` targeting
                // a sibling instance the wit-bindgen emitter has not
                // hoisted to an Outer alias, or `Alias::Outer` at count
                // > 1 reaching through nested-component scope stacks)
                // stay as `None` for now; they only trip the diagnostic
                // when a func type transitively references them, which
                // no wasi-adjacent corpus has hit yet.
                let (resolved, outer_pre) = match alias {
                    Alias::Outer {
                        sort: wasmcm_ir::OuterSortTag::Type,
                        count: 1,
                        index,
                    } => {
                        // Route through the scope-safe helper. Fresh
                        // `visited` set — this is a top-level entry
                        // (not nested inside another projection stack).
                        // See the doc-comment on
                        // [`resolve_outer_type_for_local_scope`] for
                        // the DuckLink cross-scope-Ref surface this
                        // closes.
                        let mut visited: BTreeSet<(u32, wasmcm_ir::StringId)> =
                            BTreeSet::new();
                        (
                            resolve_outer_type_for_local_scope(
                                component,
                                TypeIdx(*index),
                                &mut visited,
                            ),
                            Some(TypeIdx(*index)),
                        )
                    }
                    Alias::Outer {
                        sort: wasmcm_ir::OuterSortTag::Type,
                        count: 0,
                        index,
                    } => (
                        local_types.get(*index as usize).and_then(Clone::clone),
                        local_to_outer.get(*index as usize).and_then(|o| *o),
                    ),
                    _ => (None, None),
                };
                local_types.push(resolved);
                local_to_outer.push(outer_pre);
                export_names.push(None);
                is_subres_slot.push(false);
            }
            InstanceTypeDecl::Export {
                name,
                ty: wasmcm_ir::ComponentTypeExtern::Type(bound),
            } => {
                match bound {
                    wasmcm_ir::TypeBound::Eq(target) => {
                        // Type export via `(type (eq K))` — resolves to the
                        // same TypeDef as local_types[K]. Clone the target
                        // slot's body (or None if the chain leads to an
                        // unresolved alias slot).
                        let inner = local_types.get(target.0 as usize).and_then(Clone::clone);
                        local_types.push(inner);
                        // Inherit the Eq target's outer preimage; the
                        // named-export scan below may layer its own
                        // preimage on top.
                        local_to_outer.push(
                            local_to_outer.get(target.0 as usize).and_then(|o| *o),
                        );
                        is_subres_slot.push(false);
                    }
                    wasmcm_ir::TypeBound::SubResource => {
                        // Abstract resource export — grows the slot count
                        // but has no callable func body.
                        local_types.push(None);
                        local_to_outer.push(None);
                        is_subres_slot.push(true);
                    }
                }
                export_names.push(Some(*name));
            }
            _ => {}
        }
    }
    // Wall 12: layer named-export outer preimages on top. Scan outer
    // `types_by_idx` for `Alias::InstanceExport { sort: Type, name }`
    // slots whose `instance` ordinal projects the same interface body
    // and whose `name` matches one of our type-export slots — the
    // outer TypeIdx of that alias slot IS the outer projection of
    // this interface's named type-export. Mirrors
    // [`project_instance_body_type_export_inlined_inner`]'s
    // named-export layering step.
    //
    // The `instance` ordinal on the alias points at the OUTER's
    // `instances_by_idx`; we need to reach that instance's declared
    // interface-type-idx and compare it against `interface_ty_idx`.
    // Match by exact `TypeIdx` equality — two Alias::InstanceExport
    // slots point at the same interface iff they resolve to the same
    // outer type-idx.
    for (outer_idx, r) in component.types_by_idx.iter().enumerate() {
        let wasmcm_ir::Origin::Alias(k) = r.origin else {
            continue;
        };
        let Some(alias) = component.aliases.get(k as usize) else {
            continue;
        };
        let (a_name, a_instance) = match alias {
            Alias::InstanceExport {
                sort: wasmcm_ir::SortTag::Type,
                instance,
                name,
            } => (*name, *instance),
            _ => continue,
        };
        // Resolve `a_instance` to its declared interface type-idx.
        let Some(inst_entry) = component.instances_by_idx.get(a_instance as usize) else {
            continue;
        };
        let import_ord = match inst_entry.origin {
            wasmcm_ir::Origin::Import(k) => k,
            _ => continue,
        };
        let Some(imp) = component.imports.get(import_ord as usize) else {
            continue;
        };
        let ExternType::Instance(ity) = imp.ty else {
            continue;
        };
        if ity != interface_ty_idx {
            continue;
        }
        for (slot, maybe_name) in export_names.iter().enumerate() {
            if maybe_name == &Some(a_name) && local_to_outer[slot].is_none() {
                #[allow(clippy::cast_possible_truncation)]
                let outer_ty = TypeIdx(outer_idx as u32);
                local_to_outer[slot] = Some(outer_ty);
            }
        }
    }
    // M15.7g: layer a synthetic imported-scope preimage on top for
    // every `Export(Type(SubResource))` slot the outer-alias scan
    // above did NOT resolve. The wac-plug shim shape from M15.7f is
    // the concrete driver: `browser:webgpu/gpu@0.8.0` declares ~24
    // resource exports; the shim's Rust body only aliases the ones it
    // directly touches. Unaliased slots (e.g. `command-buffer`) would
    // otherwise fall all the way to [`crate::marshal::resolve_resource_id_local`]'s
    // last-resort pass-through fallback — this pass moves the write-
    // end scan flush with the read-end shape, so the fallback shrinks
    // to indicating a scan gap we did not anticipate.
    //
    // Encoding: `local_to_outer[s] = Some(TypeIdx(SUBRES_SYNTH_BASE + s))`.
    // The reader ([`crate::marshal::resolve_resource_id_local`]) sees
    // the sentinel range and decodes to `ResourceId::new(u32::MAX, s)`
    // — byte-identical to the pre-M15.7g fallback for the same slot.
    for (slot, is_subres) in is_subres_slot.iter().enumerate() {
        if *is_subres && local_to_outer[slot].is_none() {
            #[allow(clippy::cast_possible_truncation)]
            let sentinel = TypeIdx(SUBRES_SYNTH_BASE.saturating_add(slot as u32));
            local_to_outer[slot] = Some(sentinel);
        }
    }
    for decl in &instance_body.decls {
        if let InstanceTypeDecl::Export { name, ty } = decl {
            let wasmcm_ir::ComponentTypeExtern::Func(fnty_idx) = ty else {
                // Non-func export — does not consume a func slot.
                continue;
            };
            let decl_name = component.strings.get(*name).unwrap_or("");
            if decl_name == func_name {
                let td_opt = local_types.get(fnty_idx.0 as usize).ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "canon-lower target func '{func_name}' in interface \
                         {interface_ty_idx:?}: local type-idx {fnty_idx:?} out of \
                         range (interface has {n} local types)",
                        n = local_types.len(),
                    ))
                })?;
                let td = td_opt.as_ref().ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "canon-lower target func '{func_name}' in interface \
                         {interface_ty_idx:?}: local type-idx {fnty_idx:?} resolves to a \
                         type-space slot whose body is not materialised here (aliased or \
                         abstract-resource); a func type cannot itself be an alias slot"
                    ))
                })?;
                let ty = match td {
                    TypeDef::Func(f) => f.clone(),
                    _ => {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "canon-lower target func '{func_name}' in interface \
                         {interface_ty_idx:?}: local type-idx {fnty_idx:?} is not a \
                         func type"
                        )))
                    }
                };
                // Wall 10b follow-through: the func type's `Ref(TypeIdx(_))`
                // arms point into the interface's *local* type space,
                // not the enclosing component's `types_by_idx`. Chase
                // each Ref through `local_types` to a leaf primitive so
                // the returned FuncType is self-contained and safe to
                // feed into the outer-component scalar-only bridge
                // (which resolves Refs against `types_by_idx`).
                let inlined = inline_local_type_refs(&ty, &local_types)?;
                return Ok((func_slot, inlined, local_types, local_to_outer));
            }
            func_slot = func_slot.saturating_add(1);
        }
    }
    Err(RuntimeError::Unsupported(alloc::format!(
        "canon-lower target interface {interface_ty_idx:?} does not export a func \
         named '{func_name}'"
    )))
}

/// Wall 11 (provider-side ordering translation): extract the list of
/// func-typed export names from an interface-type body, in wire order.
///
/// Used by [`Runtime::instantiate_with_ref_imports`] at the top-level
/// entry to snapshot the FULL provider's declared function ordering
/// for each [`RefImportSource::HostCallback`]-satisfied import. That
/// snapshot flows through [`clone_ref_import_source`] into every
/// nested-component sub-imports map so a nested canon-lower can
/// translate its subset-local `func_idx_in_interface` to the FULL
/// provider's dispatch index by looking up the canon-lower's
/// `projected_name` in the returned list.
///
/// The wac composition pattern is: the top-level component imports
/// `wasip2:host/primitives` with the full 19-func interface type; a
/// nested sub-component imports the SAME interface with a subset type
/// carrying only the funcs that sub-component actually uses (e.g.
/// `wasi:random/random`'s shim declares a
/// `wasip2:host/primitives` import with just `random-get-bytes`). The
/// nested's `resolve_interface_func_slot` returns `func_slot=0` for
/// `random-get-bytes` (subset-local), but the JS-side host provider
/// (registered against the FULL 19-func interface) expects `func_idx=11`
/// for that name. Without translation, the dispatch lands on the
/// wrong JS-side switch arm — surfacing as a canonical type mismatch
/// at store time (e.g. `expected list, got result` when
/// `random-get-bytes` mistakenly routes to `stream-stdin-read`).
///
/// The returned vec is ordered exactly as the FULL provider expects —
/// the host-side registration MUST use the interface's declared wire
/// order (as `wasip2:host/primitives` does in
/// `web/src/adopt/hosts.js`).
///
/// Returns an empty vec if the interface type is not an
/// [`TypeDef::Instance`] body or the ordinal is out of range — the
/// caller treats an empty vec as "translation disabled" and passes the
/// local `func_slot` through unchanged (preserving the pre-Wall-11
/// dispatch wire for non-Instance-typed HostCallback imports).
pub(crate) fn extract_iface_func_names(
    component: &Component,
    iface_ty_idx: TypeIdx,
) -> Vec<String> {
    let Some(td) = resolve_type_def(component, iface_ty_idx) else {
        return Vec::new();
    };
    let TypeDef::Instance(instance_body) = td else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for decl in &instance_body.decls {
        if let InstanceTypeDecl::Export { name, ty } = decl {
            let wasmcm_ir::ComponentTypeExtern::Func(_) = ty else {
                continue;
            };
            let decl_name = component.strings.get(*name).unwrap_or("");
            out.push(decl_name.into());
        }
    }
    out
}

/// Wall 10b helper: rewrite every `ValType::Ref(TypeIdx(N))` in a
/// FuncType so it points at the underlying primitive (or, when the
/// chain resolves to another Ref, at the ultimate leaf), using the
/// interface's own local type-space instead of the outer component's.
///
/// `resolve_interface_func_slot` returns a `FuncType` whose Refs are
/// local — indices into the interface's type space. The downstream
/// scalar-only bridge in `mint_host_callback_handle` resolves Refs
/// against the enclosing component's `types_by_idx`, which is a
/// different space and would either miss the entry or land on a wholly
/// unrelated body. Inlining the local body up front avoids that
/// mismatch — the returned FuncType carries only `Prim(_)` leaves for
/// the arms we support.
pub(crate) fn inline_local_type_refs(
    ty: &wasmcm_ir::FuncType,
    local_types: &[Option<TypeDef>],
) -> Result<wasmcm_ir::FuncType, RuntimeError> {
    let mut params: alloc::vec::Vec<(wasmcm_ir::StringId, ValType)> =
        alloc::vec::Vec::with_capacity(ty.params.len());
    for (name, vt) in &ty.params {
        params.push((*name, inline_local_val_ref(vt, local_types)?));
    }
    let result = match &ty.result {
        None => None,
        Some(vt) => Some(inline_local_val_ref(vt, local_types)?),
    };
    Ok(wasmcm_ir::FuncType {
        params: params.into_boxed_slice(),
        result,
        is_async: ty.is_async,
    })
}

/// Inline one `ValType`. Chases Refs through the interface's local
/// type space up to a `Defined(Prim(_))` leaf; leaves aggregate Refs
/// as-is (holdout-3: those get resolved against the LOCAL type space
/// at trampoline call time via the `local_types` capture on
/// [`Runtime::mint_host_callback_handle`]).
///
/// - Prim: pass through.
/// - Ref to `Prim(_)`: inline to the Prim (scalar fast path).
/// - Ref to any other `Defined(_)`: preserve the Ref unchanged. The
///   downstream trampoline captures the interface's local type space
///   and consults it first when resolving these Refs at call time.
/// - Ref to an unresolved / aliased / abstract slot: refuse with the
///   same diagnostic as before.
pub(crate) fn inline_local_val_ref(
    vt: &ValType,
    local_types: &[Option<TypeDef>],
) -> Result<ValType, RuntimeError> {
    match vt {
        ValType::Prim(p) => Ok(ValType::Prim(*p)),
        ValType::Ref(idx) => {
            let td_opt = local_types.get(idx.0 as usize).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "canon-lower interface func's Ref({idx:?}) is outside the \
                     interface's local type space (has {n} local types)",
                    n = local_types.len(),
                ))
            })?;
            let td = td_opt.as_ref().ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "canon-lower interface func's Ref({idx:?}) points at a local \
                     type-space slot with no materialised body (aliased or \
                     abstract-resource)"
                ))
            })?;
            match td {
                TypeDef::Defined(DefValType::Prim(p)) => Ok(ValType::Prim(*p)),
                // Holdout-3: aggregate / handle Refs stay as Refs;
                // the trampoline resolves them at call time against
                // the captured local type space.
                TypeDef::Defined(_) => Ok(ValType::Ref(*idx)),
                other => Err(RuntimeError::Unsupported(alloc::format!(
                    "canon-lower interface func's Ref({idx:?}) inlines to {other:?} \
                     — only Prim leaves and defined aggregate bodies flow through"
                ))),
            }
        }
    }
}
