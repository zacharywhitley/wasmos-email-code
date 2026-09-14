//! Canonical requirements analysis. Design §22.
//!
//! Given a component function type, decide which canonical-ABI
//! dimensions actually participate in its representation. The
//! answer drives the options-compatibility check (§21) and the
//! per-milestone domain gates (CBE-3 scalar-only, CBE-4 flat
//! composite, CBE-5 memory-based).
//!
//! The classification is intentionally conservative — a false
//! "requires memory" costs us a rejection, but a false "doesn't
//! require memory" is a soundness bug.

use crate::ir::{
    Component, ComponentExportTarget, ComponentFuncType, ComponentType, ComponentTypeId,
    ComponentValType, DefinedType, PrimitiveValType,
};

/// Follow `ExportSlot` / `ImportSlot` -> source type chains as
/// long as the projected target is a plain typed value
/// (`Defined` / `Instance` / `Component`). Stops at any
/// Resource / Func / other-slot underlying type, or after a
/// small depth cap so a pathological chain can't loop the
/// walker. Type imports peel through `TypeBounds::Eq`;
/// `TypeBounds::SubResource` stays un-peeled (nominal identity).
fn peel_export_slot_to_ref<'a>(
    id: ComponentTypeId,
    ty: &'a ComponentType,
    c: &'a Component,
) -> (ComponentTypeId, &'a ComponentType) {
    let mut cur_id = id;
    let mut cur = ty;
    for _ in 0..8 {
        let next_id = match cur {
            ComponentType::ExportSlot(eid) => {
                let Some(export) = c.exports.get(*eid) else {
                    return (cur_id, cur);
                };
                let ComponentExportTarget::Type(src_id) = export.target else {
                    return (cur_id, cur);
                };
                src_id
            }
            ComponentType::ImportSlot(iid) => {
                let Some(import) = c.imports.get(*iid) else {
                    return (cur_id, cur);
                };
                let crate::ir::ComponentTypeRef::Type(bounds) = &import.type_ref else {
                    return (cur_id, cur);
                };
                let crate::ir::TypeBounds::Eq(target) = bounds else {
                    return (cur_id, cur);
                };
                *target
            }
            _ => return (cur_id, cur),
        };
        let Some(next) = c.component_types.get(next_id) else {
            return (cur_id, cur);
        };
        // Only peel through plain typed values. Resource / Func /
        // other-slot underlying types keep the outer slot's
        // handle-shape treatment.
        if !matches!(
            next,
            ComponentType::Defined(_)
                | ComponentType::Instance(_)
                | ComponentType::Component(_)
                | ComponentType::ExportSlot(_)
                | ComponentType::ImportSlot(_)
        ) {
            return (cur_id, cur);
        }
        cur_id = next_id;
        cur = next;
    }
    (cur_id, cur)
}

/// Which canonical-ABI dimensions a type touches. Every field is a
/// monotone-OR union across params + results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CanonicalRequirements {
    pub requires_memory: bool,
    pub requires_realloc_for_params: bool,
    pub requires_realloc_for_results: bool,
    pub uses_strings: bool,
    pub uses_lists: bool,
    /// True if the signature carries ANY resource-shaped value.
    /// Union of `uses_own_or_borrow` and
    /// `uses_non_transparent_resource` — kept for backward
    /// compatibility with domain predicates and callers.
    pub uses_resources: bool,
    /// True if the ONLY resource use is a plain `own<T>` or
    /// `borrow<T>` handle. Under same-scope elision the sandwich
    /// preserves the resource-table identity (handle stays in the
    /// same table) so CBE-7 accepts this dimension.
    pub uses_own_or_borrow: bool,
    /// True if the signature carries a resource-shaped value we
    /// cannot prove transparent — first-class func handles,
    /// direct `Resource(_)`-typed values, unresolved / opaque
    /// refs, `Stream`/`Future`. Any of these blocks CBE-7 elision
    /// even when own/borrow handles are also present.
    pub uses_non_transparent_resource: bool,
    pub uses_async_values: bool,
    /// Records / variants / tuples / etc. that carry only scalar
    /// leaves — under the canonical ABI these flatten to register
    /// args when the leaf count fits within the ABI flattening
    /// budget. CBE-4's positive domain gates on this.
    ///
    /// Union semantics: a func whose signature contains BOTH a
    /// flat composite AND a scalar is still "flat_composite = true"
    /// as long as no leaf touches strings/lists/resources.
    pub uses_flat_composite: bool,
}

impl CanonicalRequirements {
    /// True when the type is purely scalar — no composites, no
    /// memory, no resources, no async. CBE-3's domain.
    pub fn is_scalar(&self) -> bool {
        !self.requires_memory
            && !self.uses_strings
            && !self.uses_lists
            && !self.uses_resources
            && !self.uses_async_values
            && !self.uses_flat_composite
    }

    /// True when the type sits inside CBE-4's domain: scalar
    /// leaves possibly wrapped in flat composites, but no memory,
    /// strings, lists, resources, or async values.
    pub fn is_flat_composite(&self) -> bool {
        !self.requires_memory
            && !self.uses_strings
            && !self.uses_lists
            && !self.uses_resources
            && !self.uses_async_values
    }

    /// True when the type sits inside CBE-5's domain: strings /
    /// lists / large composites allowed, but no resources or
    /// async values. Options-compatibility still gates the actual
    /// elision.
    pub fn is_memory_based(&self) -> bool {
        !self.uses_resources && !self.uses_async_values
    }

    /// True when the type sits inside CBE-7's domain: everything
    /// CBE-5 accepts PLUS `own<T>` / `borrow<T>` resource handles
    /// (which are transparent under same-scope identity elision
    /// since the sandwich preserves resource-table identity).
    /// First-class-func handles, direct `Resource(_)` values,
    /// streams, futures, and opaque refs remain rejected.
    pub fn is_resource_transparent(&self) -> bool {
        !self.uses_non_transparent_resource && !self.uses_async_values
    }

    /// True when the type sits inside CBE-9's domain: async
    /// signatures where `prove_async` establishes symmetric-ABI
    /// identity. The type-space check itself allows async values;
    /// the pass's own `prove_async` gate then verifies both lift
    /// and lower are async and lift has no callback.
    pub fn is_async_symmetric(&self) -> bool {
        // Async signatures use `task.return` and may reference
        // streams / futures. Under CBE-9 symmetric-async, the
        // sandwich is identity — we still reject non-transparent
        // resources (first-class-func / opaque refs) since those
        // have per-instance identity separate from async ABI.
        !self.uses_non_transparent_resource
    }
}

/// Compute requirements for a component function type. Walks the
/// full parameter + result tree once, monotonically ORing flags.
pub fn compute(ty: &ComponentFuncType, c: &Component) -> CanonicalRequirements {
    let mut r = CanonicalRequirements::default();
    // An async function type uses the async ABI regardless of
    // its param/result shape (§9). CBE keeps its
    // `!uses_async_values` gate; this substrate just surfaces
    // the signal so the elision pass sees it.
    if ty.async_ {
        r.uses_async_values = true;
    }
    for p in &ty.params {
        walk_val(&p.ty, c, &mut r, /*result_slot*/ false);
    }
    if let Some(t) = &ty.result {
        walk_val(t, c, &mut r, /*result_slot*/ true);
    }
    r
}

fn walk_val(v: &ComponentValType, c: &Component, r: &mut CanonicalRequirements, is_result: bool) {
    match v {
        ComponentValType::Primitive(p) => walk_prim(*p, r, is_result),
        ComponentValType::Ref(id) => walk_ref(*id, c, r, is_result),
        // LocalRef only appears inside InnerComponentType payloads
        // (nested Instance/Component type bodies). Outer
        // Component.component_types entries never carry LocalRef,
        // so reaching this arm means an inner val leaked into an
        // outer walk — an IR construction bug.
        ComponentValType::LocalRef(_) => unreachable!(
            "canonical walker traversed a LocalRef in an outer \
             component type entry; LocalRef must stay inside \
             InnerComponentType::{{Func,Defined}} payloads"
        ),
    }
}

fn walk_prim(p: PrimitiveValType, r: &mut CanonicalRequirements, is_result: bool) {
    match p {
        PrimitiveValType::String => {
            r.uses_strings = true;
            r.requires_memory = true;
            if is_result {
                r.requires_realloc_for_results = true;
            } else {
                r.requires_realloc_for_params = true;
            }
        }
        PrimitiveValType::ErrorContext => {
            // Async-adjacent; the async proof catches the
            // rejection independently. Still: it participates in
            // canonical memory.
            r.requires_memory = true;
            r.uses_async_values = true;
        }
        _ => {}
    }
}

fn walk_ref(id: ComponentTypeId, c: &Component, r: &mut CanonicalRequirements, is_result: bool) {
    let Some(ty) = c.component_types.get(id) else {
        // Unresolved refs — opaque, cannot prove transparent.
        r.uses_resources = true;
        r.uses_non_transparent_resource = true;
        return;
    };
    // Peel `ExportSlot` when it projects a plain typed value — an
    // `Export` of a `Defined` (record / variant / enum / …) or a
    // nested `Instance` / `Component` type is a pure aliasing
    // indirection with no resource semantics. Only Resource /
    // Func / other-slot targets are handle-shaped; those fall
    // through to the handle-shaped classifier below.
    let (id, ty) = peel_export_slot_to_ref(id, ty, c);
    match ty {
        ComponentType::Defined(d) => walk_defined(d, c, r, is_result),
        // Instance / Component / PassThrough types aren't
        // handle-shaped values — reject unconditionally.
        ComponentType::Instance(_)
        | ComponentType::Component(_)
        | ComponentType::PassThrough(_) => {
            r.uses_resources = true;
            r.uses_non_transparent_resource = true;
        }
        // CBE-7 Tier 3: handle-shaped values — bare resource
        // handles, first-class func values, and any of the
        // slot variants (Import/Alias/Export) — dispatch to the
        // same-instance classifier. Same-scope origins stay
        // transparent under identity elision; cross-instance
        // and opaque origins block.
        ComponentType::Resource(_)
        | ComponentType::Func(_)
        | ComponentType::AliasSlot(_)
        | ComponentType::ImportSlot(_)
        | ComponentType::ExportSlot(_) => {
            r.uses_resources = true;
            match classify_resource_origin(id, c) {
                ResourceOrigin::LocalDefinition
                | ResourceOrigin::Imported
                | ResourceOrigin::SameScopeAlias => {
                    r.uses_own_or_borrow = true;
                }
                ResourceOrigin::CrossInstance | ResourceOrigin::Opaque => {
                    r.uses_non_transparent_resource = true;
                }
            }
        }
    }
}

fn walk_defined(d: &DefinedType, c: &Component, r: &mut CanonicalRequirements, is_result: bool) {
    match d {
        DefinedType::Primitive(p) => walk_prim(*p, r, is_result),
        DefinedType::Record(fields) => {
            r.uses_flat_composite = true;
            for f in fields {
                walk_val(&f.ty, c, r, is_result);
            }
        }
        DefinedType::Tuple(fields) => {
            r.uses_flat_composite = true;
            for t in fields {
                walk_val(t, c, r, is_result);
            }
        }
        DefinedType::Variant(cases) => {
            r.uses_flat_composite = true;
            for case in cases {
                if let Some(t) = &case.ty {
                    walk_val(t, c, r, is_result);
                }
            }
        }
        DefinedType::Flags(_) | DefinedType::Enum(_) => {
            r.uses_flat_composite = true;
        }
        DefinedType::Option(inner) => {
            r.uses_flat_composite = true;
            walk_val(inner, c, r, is_result);
        }
        DefinedType::Result { ok, err } => {
            r.uses_flat_composite = true;
            if let Some(t) = ok {
                walk_val(t, c, r, is_result);
            }
            if let Some(t) = err {
                walk_val(t, c, r, is_result);
            }
        }
        DefinedType::List(inner) | DefinedType::FixedLengthList(inner, _) => {
            r.uses_lists = true;
            r.requires_memory = true;
            if is_result {
                r.requires_realloc_for_results = true;
            } else {
                r.requires_realloc_for_params = true;
            }
            walk_val(inner, c, r, is_result);
        }
        DefinedType::Map(k, v) => {
            r.uses_lists = true;
            r.requires_memory = true;
            if is_result {
                r.requires_realloc_for_results = true;
            } else {
                r.requires_realloc_for_params = true;
            }
            walk_val(k, c, r, is_result);
            walk_val(v, c, r, is_result);
        }
        DefinedType::Own(id) | DefinedType::Borrow(id) => {
            r.uses_resources = true;
            // CBE-7 Tier 2 same-instance guard: only flag
            // uses_own_or_borrow (transparent for elision) when
            // the handle's target is provably in the current
            // instance's resource table. Cross-instance /
            // opaque chains flip uses_non_transparent_resource
            // and block CBE-7.
            match classify_resource_origin(*id, c) {
                ResourceOrigin::LocalDefinition
                | ResourceOrigin::Imported
                | ResourceOrigin::SameScopeAlias => {
                    r.uses_own_or_borrow = true;
                }
                ResourceOrigin::CrossInstance | ResourceOrigin::Opaque => {
                    r.uses_non_transparent_resource = true;
                }
            }
        }
        DefinedType::Stream(inner) | DefinedType::Future(inner) => {
            // Stream / Future carry per-instance channel identity
            // (analogous to resource handles). Under CBE-9's
            // symmetric-async gate the channel table doesn't
            // change across a lift(lower(F)) sandwich, so
            // transparency turns on the inner payload's
            // classification: same-scope handles stay transparent,
            // cross-instance / opaque handles remain blocking.
            r.uses_async_values = true;
            r.uses_resources = true;
            let mut inner_reqs = CanonicalRequirements::default();
            if let Some(inner_val) = inner {
                walk_val(inner_val, c, &mut inner_reqs, is_result);
            }
            if inner_reqs.uses_non_transparent_resource {
                r.uses_non_transparent_resource = true;
            } else {
                r.uses_own_or_borrow = true;
            }
        }
    }
}

/// CBE-7 Tier 2. Where does the resource-handle target live?
/// The three transparent variants are safe to elide under a
/// same-instance sandwich; `CrossInstance` and `Opaque` are
/// not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceOrigin {
    /// Directly defined `ComponentType::Resource(_)` in this
    /// arena — the current instance holds its table.
    LocalDefinition,
    /// A Type-kind Import with SubResource bound — handles for
    /// the external resource are tracked in this instance's
    /// table via wasmtime's handle-mirroring.
    Imported,
    /// A same-scope alias — `Alias::Outer { count: 0 }` or
    /// `Alias::InstanceExport` into a `FromExports` bundle
    /// whose items come from this component's own arenas.
    SameScopeAlias,
    /// Alias reaches a `ComponentInstance::Instantiate` or
    /// `PassThrough` — the resource lives in a different
    /// component instance's table.
    CrossInstance,
    /// AliasSlot / ExportSlot / PassThrough that we can't
    /// classify from the IR alone.
    Opaque,
}

/// Classify where the resource type at `id` lives relative to
/// the current component instance. See `ResourceOrigin`.
///
/// This is the substrate half of the CBE-7 Tier-2 same-instance
/// guard. `walk_defined`'s `Own` / `Borrow` arms consult it to
/// decide whether the handle is transparent under identity
/// elision.
pub fn classify_resource_origin(id: crate::ir::ComponentTypeId, c: &Component) -> ResourceOrigin {
    classify_resource_origin_inner(id, c, 0)
}

const RESOURCE_ORIGIN_CHAIN_CAP: u32 = 16;

fn classify_resource_origin_inner(
    id: crate::ir::ComponentTypeId,
    c: &Component,
    depth: u32,
) -> ResourceOrigin {
    use crate::ir::{Alias, ComponentInstance, ComponentType, ComponentTypeRef};
    if depth > RESOURCE_ORIGIN_CHAIN_CAP {
        return ResourceOrigin::Opaque;
    }
    let Some(ty) = c.component_types.get(id) else {
        return ResourceOrigin::Opaque;
    };
    match ty {
        // Local `Resource(_)` and `Func(_)` definitions live in
        // this component's arena; their handle identity is
        // rooted in the current instance's tables.
        ComponentType::Resource(_) | ComponentType::Func(_) => ResourceOrigin::LocalDefinition,
        ComponentType::ImportSlot(iid) => match c.imports.get(*iid).map(|imp| &imp.type_ref) {
            Some(ComponentTypeRef::Type(_)) => ResourceOrigin::Imported,
            _ => ResourceOrigin::Opaque,
        },
        ComponentType::AliasSlot(aid) => {
            let Some(alias) = c.aliases.get(*aid) else {
                return ResourceOrigin::Opaque;
            };
            match alias {
                // Same-scope outer alias — count == 0 stays in
                // the current component.
                Alias::Outer { count: 0, .. } => ResourceOrigin::SameScopeAlias,
                // Higher counts leave this component — the
                // target lives in an enclosing scope, so the
                // "same instance" premise breaks.
                Alias::Outer { .. } => ResourceOrigin::CrossInstance,
                Alias::InstanceExport { instance_index, .. } => {
                    let inst = c
                        .instances
                        .iter()
                        .nth(*instance_index as usize)
                        .map(|(_, i)| i);
                    match inst {
                        // Bundle that just re-exports items
                        // from the current arena — stays
                        // same-scope.
                        Some(ComponentInstance::FromExports(_)) => ResourceOrigin::SameScopeAlias,
                        // Instantiation / PassThrough — the
                        // handles live in a different instance's
                        // table.
                        Some(ComponentInstance::Instantiate { .. })
                        | Some(ComponentInstance::PassThrough(_)) => ResourceOrigin::CrossInstance,
                        None => ResourceOrigin::Opaque,
                    }
                }
                Alias::CoreInstanceExport { .. } => ResourceOrigin::Opaque,
            }
        }
        // ExportSlot / PassThrough are opaque from the IR's
        // perspective — they hold binary indices whose target
        // classification we don't track structurally.
        ComponentType::ExportSlot(_) | ComponentType::PassThrough(_) => ResourceOrigin::Opaque,
        // A `Defined` type used as a resource-handle target is
        // a spec oddity — treat as opaque. Instance / Component
        // type bodies aren't handle-shaped either.
        ComponentType::Defined(_) | ComponentType::Instance(_) | ComponentType::Component(_) => {
            ResourceOrigin::Opaque
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{Component, ComponentFuncParam, ComponentFuncType, PrimitiveValType};

    fn func(
        params: Vec<(&str, ComponentValType)>,
        result: Option<ComponentValType>,
    ) -> ComponentFuncType {
        ComponentFuncType {
            params: params
                .into_iter()
                .map(|(n, t)| ComponentFuncParam {
                    name: n.to_string(),
                    ty: t,
                })
                .collect(),
            result,
            async_: false,
        }
    }

    #[test]
    fn scalar_only() {
        let c = Component::new();
        let ty = func(
            vec![("a", ComponentValType::Primitive(PrimitiveValType::U32))],
            Some(ComponentValType::Primitive(PrimitiveValType::U64)),
        );
        let r = compute(&ty, &c);
        assert!(r.is_scalar());
    }

    #[test]
    fn string_requires_memory_and_realloc_for_params() {
        let c = Component::new();
        let ty = func(
            vec![("s", ComponentValType::Primitive(PrimitiveValType::String))],
            None,
        );
        let r = compute(&ty, &c);
        assert!(r.uses_strings);
        assert!(r.requires_memory);
        assert!(r.requires_realloc_for_params);
        assert!(!r.requires_realloc_for_results);
        assert!(!r.is_scalar());
        assert!(!r.is_flat_composite());
        assert!(r.is_memory_based());
    }

    #[test]
    fn string_result_requires_realloc_for_results() {
        let c = Component::new();
        let ty = func(
            vec![],
            Some(ComponentValType::Primitive(PrimitiveValType::String)),
        );
        let r = compute(&ty, &c);
        assert!(r.requires_realloc_for_results);
        assert!(!r.requires_realloc_for_params);
    }

    // ------ Tier 2 same-instance guard ------

    #[test]
    fn origin_local_resource_is_transparent() {
        use crate::ir::{ComponentType, ComponentValType, CoreValType, DefinedType, ResourceType};

        let mut c = Component::new();
        let res_id = c
            .component_types
            .push(ComponentType::Resource(ResourceType {
                rep: CoreValType::I32,
                dtor: None,
            }));
        let bor_id = c
            .component_types
            .push(ComponentType::Defined(Box::new(DefinedType::Borrow(
                res_id,
            ))));
        let ty = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "h".into(),
                ty: ComponentValType::Ref(bor_id),
            }],
            result: None,
            async_: false,
        };
        let r = compute(&ty, &c);
        assert!(r.uses_own_or_borrow, "local Resource must stay transparent");
        assert!(
            !r.uses_non_transparent_resource,
            "local Resource must NOT trip non-transparent flag"
        );
        assert_eq!(
            classify_resource_origin(res_id, &c),
            ResourceOrigin::LocalDefinition
        );
    }

    #[test]
    fn origin_import_slot_is_transparent() {
        use crate::ir::{
            ComponentType, ComponentTypeRef, ComponentValType, DefinedType, Import, TypeBounds,
        };

        let mut c = Component::new();
        // A Type-kind import with SubResource bound.
        let import_id = c.imports.push(Import {
            name: "res".into(),
            type_ref: ComponentTypeRef::Type(TypeBounds::SubResource),
        });
        let res_id = c.component_types.push(ComponentType::ImportSlot(import_id));
        let bor_id = c
            .component_types
            .push(ComponentType::Defined(Box::new(DefinedType::Borrow(
                res_id,
            ))));
        let ty = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "h".into(),
                ty: ComponentValType::Ref(bor_id),
            }],
            result: None,
            async_: false,
        };
        let r = compute(&ty, &c);
        assert!(r.uses_own_or_borrow);
        assert!(!r.uses_non_transparent_resource);
        assert_eq!(
            classify_resource_origin(res_id, &c),
            ResourceOrigin::Imported
        );
    }

    #[test]
    fn origin_alias_into_instantiate_is_cross_instance() {
        use crate::ir::{
            Alias, ComponentExternKind, ComponentInstance, ComponentType, ComponentValType,
            DefinedType, NestedComponent,
        };

        let mut c = Component::new();
        // A nested component + Instantiate instance at slot 0.
        let nested_id = c
            .nested_components
            .push(NestedComponent { bytes: Vec::new() });
        let _ = c.instances.push(ComponentInstance::Instantiate {
            component: nested_id,
            args: Vec::new(),
        });
        // Alias that lands on the Instantiate — cross-instance.
        let alias_id = c.aliases.push(Alias::InstanceExport {
            kind: ComponentExternKind::Type,
            instance_index: 0,
            name: "res".into(),
        });
        let res_slot = c.component_types.push(ComponentType::AliasSlot(alias_id));
        let bor_id = c
            .component_types
            .push(ComponentType::Defined(Box::new(DefinedType::Borrow(
                res_slot,
            ))));
        let ty = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "h".into(),
                ty: ComponentValType::Ref(bor_id),
            }],
            result: None,
            async_: false,
        };
        let r = compute(&ty, &c);
        assert!(
            r.uses_non_transparent_resource,
            "cross-instance borrow<T> must flip uses_non_transparent_resource"
        );
        assert!(
            !r.uses_own_or_borrow,
            "cross-instance borrow<T> must NOT stay in the transparent bucket"
        );
        assert_eq!(
            classify_resource_origin(res_slot, &c),
            ResourceOrigin::CrossInstance
        );
    }

    #[test]
    fn origin_outer_alias_count_positive_is_cross_instance() {
        use crate::ir::{Alias, ComponentType, OuterAliasKind};

        let mut c = Component::new();
        let alias_id = c.aliases.push(Alias::Outer {
            kind: OuterAliasKind::Type,
            count: 2,
            index: 0,
        });
        let res_slot = c.component_types.push(ComponentType::AliasSlot(alias_id));
        assert_eq!(
            classify_resource_origin(res_slot, &c),
            ResourceOrigin::CrossInstance
        );
    }

    #[test]
    fn origin_from_exports_alias_is_same_scope() {
        use crate::ir::{Alias, ComponentExternKind, ComponentInstance, ComponentType};

        let mut c = Component::new();
        // FromExports instance bundling (empty items list is fine
        // for the origin classifier — it only inspects the
        // variant tag).
        let _ = c.instances.push(ComponentInstance::FromExports(Vec::new()));
        let alias_id = c.aliases.push(Alias::InstanceExport {
            kind: ComponentExternKind::Type,
            instance_index: 0,
            name: "res".into(),
        });
        let res_slot = c.component_types.push(ComponentType::AliasSlot(alias_id));
        assert_eq!(
            classify_resource_origin(res_slot, &c),
            ResourceOrigin::SameScopeAlias
        );
    }

    // ------ Tier 5 item 15: stream / future channel transparency ------

    #[test]
    fn stream_of_primitive_is_transparent() {
        use crate::ir::{ComponentType, DefinedType};

        let mut c = Component::new();
        let stream_id =
            c.component_types
                .push(ComponentType::Defined(Box::new(DefinedType::Stream(Some(
                    ComponentValType::Primitive(PrimitiveValType::U32),
                )))));
        let ty = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "s".into(),
                ty: ComponentValType::Ref(stream_id),
            }],
            result: None,
            async_: true,
        };
        let r = compute(&ty, &c);
        assert!(r.uses_async_values);
        assert!(r.uses_resources, "stream carries a channel handle");
        assert!(
            r.uses_own_or_borrow,
            "stream<primitive> must land in the transparent bucket"
        );
        assert!(
            !r.uses_non_transparent_resource,
            "stream<primitive> must NOT trip non-transparent flag"
        );
    }

    #[test]
    fn future_of_primitive_is_transparent() {
        use crate::ir::{ComponentType, DefinedType};

        let mut c = Component::new();
        let fut_id = c
            .component_types
            .push(ComponentType::Defined(Box::new(DefinedType::Future(Some(
                ComponentValType::Primitive(PrimitiveValType::U32),
            )))));
        let ty = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "f".into(),
                ty: ComponentValType::Ref(fut_id),
            }],
            result: None,
            async_: true,
        };
        let r = compute(&ty, &c);
        assert!(r.uses_async_values);
        assert!(r.uses_own_or_borrow);
        assert!(!r.uses_non_transparent_resource);
    }

    #[test]
    fn stream_of_local_resource_is_transparent() {
        use crate::ir::{ComponentType, CoreValType, DefinedType, ResourceType};

        let mut c = Component::new();
        let res_id = c
            .component_types
            .push(ComponentType::Resource(ResourceType {
                rep: CoreValType::I32,
                dtor: None,
            }));
        let own_id = c
            .component_types
            .push(ComponentType::Defined(Box::new(DefinedType::Own(res_id))));
        let stream_id =
            c.component_types
                .push(ComponentType::Defined(Box::new(DefinedType::Stream(Some(
                    ComponentValType::Ref(own_id),
                )))));
        let ty = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "s".into(),
                ty: ComponentValType::Ref(stream_id),
            }],
            result: None,
            async_: true,
        };
        let r = compute(&ty, &c);
        assert!(
            r.uses_own_or_borrow,
            "stream<own<local Resource>> must stay transparent"
        );
        assert!(
            !r.uses_non_transparent_resource,
            "stream inner uses same-scope handle only"
        );
    }

    #[test]
    fn stream_of_cross_instance_resource_is_non_transparent() {
        use crate::ir::{
            Alias, ComponentExternKind, ComponentInstance, ComponentType, DefinedType,
            NestedComponent,
        };

        let mut c = Component::new();
        let nested_id = c
            .nested_components
            .push(NestedComponent { bytes: Vec::new() });
        let _ = c.instances.push(ComponentInstance::Instantiate {
            component: nested_id,
            args: Vec::new(),
        });
        let alias_id = c.aliases.push(Alias::InstanceExport {
            kind: ComponentExternKind::Type,
            instance_index: 0,
            name: "res".into(),
        });
        let res_slot = c.component_types.push(ComponentType::AliasSlot(alias_id));
        let bor_id = c
            .component_types
            .push(ComponentType::Defined(Box::new(DefinedType::Borrow(
                res_slot,
            ))));
        let stream_id =
            c.component_types
                .push(ComponentType::Defined(Box::new(DefinedType::Stream(Some(
                    ComponentValType::Ref(bor_id),
                )))));
        let ty = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "s".into(),
                ty: ComponentValType::Ref(stream_id),
            }],
            result: None,
            async_: true,
        };
        let r = compute(&ty, &c);
        assert!(
            r.uses_non_transparent_resource,
            "cross-instance handle inside stream must propagate to non-transparent"
        );
    }

    #[test]
    fn stream_of_no_payload_is_transparent() {
        use crate::ir::{ComponentType, DefinedType};

        let mut c = Component::new();
        let stream_id = c
            .component_types
            .push(ComponentType::Defined(Box::new(DefinedType::Stream(None))));
        let ty = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "s".into(),
                ty: ComponentValType::Ref(stream_id),
            }],
            result: None,
            async_: true,
        };
        let r = compute(&ty, &c);
        assert!(r.uses_async_values);
        assert!(
            r.uses_own_or_borrow,
            "stream<> (no inner payload) still carries a channel handle in the transparent bucket"
        );
        assert!(!r.uses_non_transparent_resource);
    }
}
