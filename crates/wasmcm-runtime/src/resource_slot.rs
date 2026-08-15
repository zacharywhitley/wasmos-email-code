//! Resource-slot resolution.
//!
//! Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! Mechanical move only — no logic changes from the pre-split shape.
//!
//! Contains the family the resource-canon trampolines
//! (`resource.new` / `.drop` / `.rep`) reach for when translating a
//! component-level `TypeIdx` to a concrete resource identity:
//!
//!   - `ResourceSlot` — the three shapes a component-level type-idx
//!     can resolve to when the resource machinery cares about "which
//!     resource identity does this name?": `Defined`, `Imported`,
//!     or `None`
//!   - `resolve_resource_slot` — the resolver itself
//!   - `build_resource_id_index` — bind-time construction of the
//!     `TypeIdx` -> `ResourceId` map every instance carries
//!
//! Wall 12 (bug backfill): the resolver now registers aliased
//! projections of imported resources (wit-bindgen's
//! `alias export instance <name>` into an outer `resource.drop T`)
//! that pre-Wall-12 looked "unknown" and tripped
//! `RuntimeError::UnknownResourceType` at instantiate time.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use wasmcm_ir::{
    Alias, Component, DefValType, ExternType, InstanceTypeDecl, Origin, ResourceId,
    ResourceType, SortTag, TypeDef, TypeIdx, ValType,
};
use wasmcm_resources::{InstanceOwner, ResourceTable};

use crate::{resolve_type_def, ParentInstantiationContext, RuntimeError};

/// The three shapes a component-level type-idx can resolve to when the
/// resource machinery cares about "which resource identity does this
/// name?".
///
/// [`resolve_resource_slot`] returns one of these when a `TypeIdx` in
/// `component.types_by_idx` names a resource type — either a locally-
/// declared one (`Defined`) or an abstract host-imported one
/// (`Imported`). Any typeidx that does NOT ultimately name a resource
/// resolves to `None`.
///
/// Wall 12: pre-Wall-12 [`build_resource_id_index`] only registered
/// `Defined` resources through `Origin::Definition` slots — every
/// aliased projection of an imported resource (e.g. wit-bindgen's
/// `alias export instance <name>` into an outer `resource.drop T`)
/// looked "unknown" to the registry and tripped
/// [`RuntimeError::UnknownResourceType`] at instantiate time. The
/// adapter-wasm-cm.component.wasm blob is the concrete surface for
/// that gap — its `Canon::ResourceDrop(TypeIdx(38))` names the
/// `component` resource imported from `wasmcm:host/component-runtime`.
#[derive(Debug)]
pub(crate) enum ResourceSlot<'a> {
    /// A locally-declared resource with a parser-minted [`ResourceId`]
    /// and a known `rep` [`wasmcm_ir::CoreValType`].
    Defined(&'a wasmcm_ir::types::DefinedResource),
    /// A host-imported (abstract) resource. Identity is keyed by the
    /// top-level import that carries it plus the export name inside
    /// that import's instance-type body. Aliases sharing the same key
    /// resolve to the same synthesized [`ResourceId`] so a single
    /// [`ResourceTable`] backs them all.
    ///
    /// The rep is unknowable at the guest side (host chose it); the
    /// runtime uses [`wasmcm_ir::CoreValType::I32`] as a placeholder
    /// because imported resources can only appear in `Canon::Resource
    /// Drop` (never `.New`/`.Rep` per CM spec), and drop only touches
    /// slot bookkeeping — the rep is never read out.
    Imported {
        /// Top-level import ordinal (into `component.imports`) whose
        /// instance-type body declares this resource.
        source_import: u32,
        /// Export name inside that instance-type body.
        source_name: wasmcm_ir::StringId,
    },
}

/// Resolve a component-level `TypeIdx` through the alias chain to the
/// resource-slot it names, if any.
///
/// Handles the three [`Origin`] shapes that can land at a resource:
/// - `Origin::Definition(k)` — direct lookup in `component.types`.
/// - `Origin::Alias(k)` with `Alias::InstanceExport { sort: Type, .. }`
///   projecting from an *imported* instance whose instance-type body
///   declares the export as either `Type(SubResource)` (abstract) or
///   an inline `Type(TypeDef::Resource(_))` body.
/// - `Origin::Import(k)` when the top-level import is itself a
///   `TypeBound::SubResource` (bare type import — rarer than the
///   instance-then-alias pattern).
///
/// Everything else (nested-instance projections, outer aliases, etc.)
/// returns `None` — those shapes can be lifted incrementally as
/// concrete corpora surface them. Unresolved slots keep flowing into
/// the same `UnknownResourceType` diagnostic the pre-Wall-12 path
/// produced, so nothing silently regresses.
pub(crate) fn resolve_resource_slot(
    component: &Component,
    ty: TypeIdx,
) -> Option<ResourceSlot<'_>> {
    let resolved = component.types_by_idx.get(ty.0 as usize)?;
    match resolved.origin {
        Origin::Definition(k) => match component.types.get(k as usize)? {
            TypeDef::Resource(ResourceType::Defined(dr)) => Some(ResourceSlot::Defined(dr)),
            _ => None,
        },
        Origin::Alias(k) => {
            let alias = component.aliases.get(k as usize)?;
            let (instance_ord, wanted_name) = match alias {
                Alias::InstanceExport {
                    sort: SortTag::Type,
                    instance,
                    name,
                } => (*instance, *name),
                _ => return None,
            };
            let inst_entry = component.instances_by_idx.get(instance_ord as usize)?;
            let import_ordinal = match inst_entry.origin {
                Origin::Import(k) => k,
                // Nested-instance / outer projections not yet wired.
                _ => return None,
            };
            let imp = component.imports.get(import_ordinal as usize)?;
            let inst_ty_idx = match imp.ty {
                ExternType::Instance(idx) => idx,
                _ => return None,
            };
            // Instance-type bodies at import sites typically use
            // Origin::Definition; alias-projected instance types are
            // rarer but supported by chaining resolve_type_def only
            // for the Definition shape.
            let inst_body = match resolve_type_def(component, inst_ty_idx)? {
                TypeDef::Instance(b) => b,
                _ => return None,
            };
            // Build the instance-body's local type space so the
            // `Export { ty: Type(Eq(K)) }` arm below can chase to
            // an inline `Type(Resource)` sibling declaration.  The
            // walk counts Type / Alias(sort=Type) / Export{ty:Type(bound)}
            // decls positionally, matching the wire's
            // `resolve_interface_func_slot`-style enumeration.
            let mut local_types: alloc::vec::Vec<Option<TypeDef>> =
                alloc::vec::Vec::new();
            for decl in inst_body.decls.iter() {
                match decl {
                    InstanceTypeDecl::Type(body) => {
                        local_types.push(Some((**body).clone()));
                    }
                    InstanceTypeDecl::Alias(
                        Alias::InstanceExport {
                            sort: SortTag::Type,
                            ..
                        }
                        | Alias::Outer {
                            sort: wasmcm_ir::OuterSortTag::Type,
                            ..
                        },
                    ) => {
                        local_types.push(None);
                    }
                    InstanceTypeDecl::Export {
                        ty: wasmcm_ir::ComponentTypeExtern::Type(bound),
                        ..
                    } => match bound {
                        wasmcm_ir::TypeBound::Eq(target) => {
                            let inner =
                                local_types.get(target.0 as usize).and_then(Clone::clone);
                            local_types.push(inner);
                        }
                        wasmcm_ir::TypeBound::SubResource => {
                            local_types.push(None);
                        }
                    },
                    _ => {}
                }
            }
            for decl in inst_body.decls.iter() {
                match decl {
                    InstanceTypeDecl::Export { name, ty }
                        if *name == wanted_name =>
                    {
                        match ty {
                            wasmcm_ir::ComponentTypeExtern::Type(
                                wasmcm_ir::TypeBound::SubResource,
                            ) => {
                                return Some(ResourceSlot::Imported {
                                    source_import: import_ordinal,
                                    source_name: wanted_name,
                                });
                            }
                            wasmcm_ir::ComponentTypeExtern::Type(
                                wasmcm_ir::TypeBound::Eq(target),
                            ) => {
                                // `type (eq K)` — chase K in the local
                                // type space.  When it resolves to an
                                // inline `Type(Resource)` sibling
                                // (common wasi:io shape: inline
                                // `Type(Resource)` at position K, then
                                // `Export { name: "error", ty: Type(Eq(K)) }`),
                                // return Some so the flatten walker
                                // treats the projection as a handle.
                                if let Some(Some(TypeDef::Resource(_))) =
                                    local_types.get(target.0 as usize)
                                {
                                    return Some(ResourceSlot::Imported {
                                        source_import: import_ordinal,
                                        source_name: wanted_name,
                                    });
                                }
                                return None;
                            }
                            _ => return None,
                        }
                    }
                    _ => {}
                }
            }
            None
        }
        Origin::Import(k) => {
            let imp = component.imports.get(k as usize)?;
            if let ExternType::Type(wasmcm_ir::TypeBound::SubResource) = imp.ty {
                // Bare `(import "..." (type (sub resource)))` at the
                // component level — synthesise a per-import identity
                // (no name, so re-use the empty string id in a way
                // that stays stable within the component: use the
                // import ordinal as the discriminator via
                // source_name = StringId(u32::MAX) sentinel).
                //
                // No concrete corpus we've seen uses this shape yet
                // (imports typically wrap resources in an interface
                // instance), but the arm keeps the resolver
                // symmetric with `Origin::Alias`.
                return Some(ResourceSlot::Imported {
                    source_import: k,
                    source_name: wasmcm_ir::StringId(u32::MAX),
                });
            }
            None
        }
        _ => None,
    }
}

/// Walk `component.types_by_idx` and build the pair of maps that
/// [`CanonResourceRegistry`] initially wants: one empty [`ResourceTable`]
/// per resource identity the component names (keyed by [`ResourceId`]),
/// and a `typeidx-slot -> ResourceId` reverse index.
///
/// Wall 12: covers three flavours of resource-naming slot uniformly —
///
/// - `Origin::Definition -> TypeDef::Resource(Defined)` (M6 baseline)
/// - `Origin::Alias -> InstanceExport(instance=<imported>, name)`
///   projecting a `sub resource` export — the shape wit-bindgen 0.36+
///   emits when the component uses an imported resource type
/// - `Origin::Import -> Type(SubResource)` (bare type-import; rarer)
///
/// For imported resources the identity is synthesised keyed on
/// `(source_import, source_name)` so multiple aliases projecting the
/// same host resource share a single [`ResourceTable`]. Synthetic ids
/// live in the reserved scope `u32::MAX`; the definer-scope space
/// starts at 0 and monotonically increases via [`ScopeAllocator`], so
/// the two never collide in practice.
///
/// Split into a free function so both the initial construction (in
/// `instantiate_with_ref_imports`, ahead of the core-instance loop that
/// synthesises resource-canon trampolines) and any future re-scan can
/// share the same walk. Deliberately does NOT resolve dtor
/// `CoreFuncIdx`s to `FuncHandle`s: dtor bodies live inside core
/// instances that have not been materialised yet at the first call
/// site. See the caller-side note in `instantiate_with_ref_imports` for
/// the resolution timing.
pub(crate) fn build_resource_id_index(
    component: &Component,
    owner: InstanceOwner,
    parent: Option<&ParentInstantiationContext>,
) -> (BTreeMap<ResourceId, ResourceTable>, BTreeMap<u32, ResourceId>) {
    let mut tables: BTreeMap<ResourceId, ResourceTable> = BTreeMap::new();
    let mut type_idx_to_id: BTreeMap<u32, ResourceId> = BTreeMap::new();
    // Deduplicate synthetic ids for aliased/imported resources so N
    // aliases to the same underlying import share a single table.
    let mut imported_to_id: BTreeMap<(u32, u32), ResourceId> = BTreeMap::new();
    let mut next_synth_slot: u32 = 0;
    let type_space_len = component.types_by_idx.len();
    for i in 0..type_space_len {
        #[allow(clippy::cast_possible_truncation)]
        let ty_idx = TypeIdx(i as u32);
        match resolve_resource_slot(component, ty_idx) {
            Some(ResourceSlot::Defined(dr)) => {
                #[allow(clippy::cast_possible_truncation)]
                let key = i as u32;
                type_idx_to_id.insert(key, dr.id);
                tables
                    .entry(dr.id)
                    .or_insert_with(|| ResourceTable::new(dr.rep, owner));
            }
            Some(ResourceSlot::Imported {
                source_import,
                source_name,
            }) => {
                #[allow(clippy::cast_possible_truncation)]
                let key = i as u32;
                // Session-13 fix (path #1): if we're a nested
                // component and this "imported" resource type was
                // satisfied at the parent's instantiate site by a
                // parent-side TypeIdx that resolves to a *defined*
                // resource in the parent's registry, adopt the
                // parent's `ResourceId` verbatim. That way the
                // wit-bindgen 0.60 shim-component pattern — where
                // `import-type-view-session` is satisfied by the
                // outer's `$view-session` (real Defined resource)
                // — routes through the SAME table the outer's guest
                // core writes to via `resource.new`. Without this,
                // the shim would synthesize a fresh imported-scope
                // id (`component_scope == u32::MAX`) and every host-
                // facing method call would find an empty table.
                if let Some(parent_id) = parent
                    .and_then(|p| p.resource_id_for_import(component, source_import))
                {
                    type_idx_to_id.insert(key, parent_id);
                    continue;
                }
                let import_key = (source_import, source_name.0);
                let id = *imported_to_id.entry(import_key).or_insert_with(|| {
                    let slot = next_synth_slot;
                    next_synth_slot = next_synth_slot.saturating_add(1);
                    ResourceId::new(u32::MAX, slot)
                });
                type_idx_to_id.insert(key, id);
                // Placeholder rep — imported resources are host-side
                // representations the guest never reads via `resource.
                // rep`; only `resource.drop` touches the table for
                // slot bookkeeping, and drop is rep-agnostic.
                tables
                    .entry(id)
                    .or_insert_with(|| ResourceTable::new(wasmcm_ir::CoreValType::I32, owner));
            }
            None => {}
        }
    }
    (tables, type_idx_to_id)
}
