//! WasmCM Component IR.
//!
//! Stable, engine-independent execution IR sitting between the parser
//! (`wasmcm-parser`) and the runtime (`wasmcm-runtime`). The parser
//! produces IR, the runtime executes it. No parser events, no
//! `wasmparser` types, no runtime handles are exposed on the IR
//! surface — this crate has zero wasmparser dependency, transitively.
//!
//! # Design lineage
//!
//! This module tree implements the "own-types" IR bias from
//! [ADR-003](../../docs/decisions/ADR-003-component-ir.md), with the
//! twelve adjustments enumerated in
//! [`M1-parser-validator-ir.md`](../../docs/milestones/M1-parser-validator-ir.md)
//! (per-sort resolution tables, imported abstract resource types,
//! component-level `dtor` index space, Preview-3 room in
//! `FuncType` / `CanonOpts`, scope-tagged `ResourceId`, symbolic outer
//! aliases, explicit `schema_version`, string interning, validator
//! artifacts split into a sibling struct, explicit `Alias` enum, no
//! bare `u32` on the surface, explicit non-derived equality on
//! `TypeDef`).
//!
//! # `no_std`
//!
//! Compiles under `#![no_std]` with only `alloc`. Uses `alloc::sync::Arc`,
//! which requires the target to support atomics — fine on default
//! `wasm32-unknown-unknown`; targets without atomics need the
//! `portable-atomic` shim (not currently feature-gated — file an issue
//! if you hit this).
//!
//! # Cross-references
//!
//! - [ADR-003 — Component IR](../../docs/decisions/ADR-003-component-ir.md)
//! - [Milestone 1 design](../../docs/milestones/M1-parser-validator-ir.md)
//! - [Own-types design (baseline)](../../docs/milestones/m1-artifacts/design-ir-own-types.md)
//! - [Own-types critique (adjustments)](../../docs/milestones/m1-artifacts/critique-ir-own-types.md)
//! - [Wire format reference](../../docs/milestones/m1-artifacts/research-cm-binary.md)

#![no_std]
extern crate alloc;

use alloc::sync::Arc;
use alloc::vec::Vec;

pub mod alias;
pub mod canon;
pub mod deferred;
pub mod eq;
pub mod imports;
pub mod index;
pub mod instances;
pub mod resource;
pub mod string_table;
pub mod types;

pub use crate::alias::{Alias, OuterSortTag, SortTag};
pub use crate::canon::{
    Canon, CanonOpts, ContextValType, DeferredCanon, DeferredCanonKind, StringEncoding,
};
pub use crate::deferred::{Feature, FeatureSet};
pub use crate::eq::{resource_eq, structural_eq, EqUniverse, TypeUniverse};
pub use crate::imports::{Export, ExternAttribute, ExternName, ExternType, Import, SortIdx};
pub use crate::index::{
    ComponentIdx, CoreFuncIdx, CoreGlobalIdx, CoreInstanceIdx, CoreMemIdx, CoreModuleIdx,
    CoreTableIdx, CoreTagIdx, CoreTypeIdx, FuncIdx, InstanceIdx, TypeIdx, ValueIdx,
};
pub use crate::instances::{
    ComponentInlineExport, ComponentInstance, ComponentInstantiateArg, CoreInlineExport,
    CoreInstance, CoreInstantiateArg, CoreModule, Origin, ResolvedRef,
};
pub use crate::resource::{ResourceId, ScopeAllocator};
pub use crate::string_table::{StringId, StringTable};
pub use crate::types::{
    ComponentTypeBody, ComponentTypeDecl, ComponentTypeExtern, CoreType, CoreValType, DefValType,
    DefinedResource, FuncType, InstanceTypeBody, InstanceTypeDecl, PrimValType, RecordField,
    ResourceType, TypeBound, TypeDef, ValType, ValueBound, VariantCase,
};

/// Current on-wire / on-disk schema version for [`Component`].
///
/// Bumped on any layout change. A stored cache with a *lower* version
/// than [`SCHEMA_VERSION`] is a supported migration path; a *higher*
/// version is a hard error at load time.
pub const SCHEMA_VERSION: u32 = 1;

/// The decoded Component IR.
///
/// Produced by `wasmcm-parser`, consumed by `wasmcm-runtime` (and by
/// `wasmcm inspect` / `wasmcm validate`). Every cross-reference is a
/// typed index into a sibling vector — the graph is fully owned, has
/// no `'a` lifetime, and is trivially serializable.
///
/// `PartialEq` is deliberately *not* derived — resources are
/// generative, so byte-identical `Component`s from independent decodes
/// are distinct at the runtime type-identity level. Use
/// [`crate::eq::structural_eq`] on individual [`TypeDef`]s for the
/// type-equality question you actually want.
#[derive(Debug)]
pub struct Component {
    /// Layout version for cache round-tripping.
    pub schema_version: u32,

    /// Scope id minted at decode time (see
    /// [`crate::resource::ScopeAllocator`]). Every
    /// [`ResourceType::Defined`] in this component quotes this scope in
    /// its [`ResourceId`], and any `Arc<Component>` clone inherits it.
    pub resource_scope: u32,

    /// Deferred-feature ledger — populated as gated constructs are
    /// encountered during parse. The runtime consults this to reject
    /// execution up front, and `wasmcm inspect --verbose` prints it.
    pub features_used: FeatureSet,

    // --- Producer-keyed vectors (wire order) ---
    /// Section id 7: `type*` entries.
    pub types: Vec<TypeDef>,
    /// Section id 10: `import*` entries.
    pub imports: Vec<Import>,
    /// Section id 11: `export*` entries.
    pub exports: Vec<Export>,
    /// Section id 1: embedded core modules.
    pub core_modules: Vec<CoreModule>,
    /// Section id 2: core-instance definitions.
    pub core_instances: Vec<CoreInstance>,
    /// Section id 4: nested components.
    ///
    /// `Arc` (not `Box`) so composition graphs can share sub-component
    /// definitions cheaply. Outer aliases inside the nested body stay
    /// symbolic (see [`Alias::Outer`]) — the shared clone remains
    /// meaningful in each parent's scope.
    pub components: Vec<Arc<Component>>,
    /// Section id 5: component-instance definitions.
    pub component_instances: Vec<ComponentInstance>,
    /// Section id 6: alias definitions.
    pub aliases: Vec<Alias>,
    /// Section id 8: canonical operation entries.
    pub canon: Vec<Canon>,
    /// Section id 3: core-type entries (their inline bodies).
    ///
    /// One entry per `Payload::CoreTypeSection` item, in wire order.
    /// [`crate::CoreTypeIdx`] indexes into this vector when the origin
    /// is `Definition` (see [`crate::instances::Origin`]); when the
    /// origin is `Alias`, the coretype body lives in whatever scope
    /// the alias projects from and must be resolved via that scope's
    /// `core_types` vector.
    pub core_types: Vec<CoreType>,

    // --- Per-sort resolution tables (critique #1) ---
    // Filled at parse time in wire order so `FuncIdx(N)` etc. resolve
    // via table lookup rather than by re-scanning producer vectors.
    /// Component-level func space.
    pub funcs: Vec<ResolvedRef>,
    /// Component-level value space (🪙 — deferred).
    pub values: Vec<ResolvedRef>,
    /// Component-level type space — one entry per introduced typeidx
    /// (via `type*`, imports, aliases). Points back at the introducing
    /// section by [`Origin`].
    pub types_by_idx: Vec<ResolvedRef>,
    /// Component-level component space.
    pub components_by_idx: Vec<ResolvedRef>,
    /// Component-level instance space.
    pub instances_by_idx: Vec<ResolvedRef>,
    /// Core `func` space.
    pub core_funcs: Vec<ResolvedRef>,
    /// Core `memory` space.
    pub core_mems: Vec<ResolvedRef>,
    /// Core `table` space.
    pub core_tables: Vec<ResolvedRef>,
    /// Core `global` space.
    pub core_globals: Vec<ResolvedRef>,
    /// Core `tag` space.
    pub core_tags: Vec<ResolvedRef>,
    /// Core `type` space.
    pub core_types_by_idx: Vec<ResolvedRef>,
    /// Core `module` space (mostly one-per-`core_modules[i]`, but an
    /// alias can introduce more entries).
    pub core_modules_by_idx: Vec<ResolvedRef>,
    /// Core `instance` space.
    pub core_instances_by_idx: Vec<ResolvedRef>,

    /// String table for label vocabulary — record field names, variant
    /// case names, flags labels, enum labels, func param names.
    pub strings: StringTable,

    /// wasmos ADR-0026 F.6 marshal-fix arc (2026-08-10) — sidecar
    /// for [`crate::index::TypeIdx::synthetic`] entries produced by
    /// the projection walker.
    ///
    /// # Design
    ///
    /// Always present (no lazy attach) so every Component — freshly
    /// parsed OR shared across many Arc handles — has a consistent
    /// mint/resolve surface. Interior-mutable via `spin::Mutex`
    /// because `&Component` resolvers need to append synthetic
    /// entries mid-walk without `&mut Component` (unreachable
    /// through `Arc<Component>` runtime handles).
    ///
    /// # Send + Sync
    ///
    /// `Arc<spin::Mutex<T>>` is `Send + Sync` when `T: Send`.
    /// `Vec<TypeDef>` satisfies that (`TypeDef` derives Clone and
    /// contains no interior-mutable state). Preserves the ambient
    /// `Component: Send + Sync` posture every runtime crate relies
    /// on.
    ///
    /// # Not wire-serialised
    ///
    /// Rebuilt per Component instance; empty at parse time. Cache
    /// round-tripping is unaffected — the sidecar is only ever
    /// populated by the marshal-side walker.
    ///
    /// Callers reach it through [`Self::mint_synthetic`] +
    /// [`Self::resolve_synthetic`].
    pub synthetic_type_store: Arc<spin::Mutex<Vec<TypeDef>>>,
}

impl Component {
    /// wasmos ADR-0026 F.6 (2026-08-10) — append a fresh entry to the
    /// synthetic sidecar and return a
    /// [`crate::index::TypeIdx::synthetic`]-marked TypeIdx pointing
    /// at it. Append-only: entries are stable for the Component's
    /// lifetime.
    pub fn mint_synthetic(&self, td: TypeDef) -> crate::index::TypeIdx {
        let mut guard = self.synthetic_type_store.lock();
        let slot = guard.len();
        guard.push(td);
        #[allow(clippy::cast_possible_truncation)]
        crate::index::TypeIdx::synthetic(slot as u32)
    }

    /// wasmos ADR-0026 F.6 (2026-08-10) — look up a synthetic entry
    /// by its marked TypeIdx. Returns `None` for non-synthetic
    /// indices (no marker bit) or for slots outside the sidecar's
    /// current range. Clones the entry (the sidecar is Mutex-guarded
    /// so we can't hand back a borrow).
    #[must_use]
    pub fn resolve_synthetic(&self, idx: crate::index::TypeIdx) -> Option<TypeDef> {
        let slot = idx.synthetic_slot()?;
        self.synthetic_type_store.lock().get(slot as usize).cloned()
    }
}

impl Component {
    /// Construct an empty `Component` at [`SCHEMA_VERSION`] with the
    /// given scope id (typically minted from a
    /// [`crate::resource::ScopeAllocator`]).
    #[must_use]
    pub fn empty(resource_scope: u32) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            resource_scope,
            features_used: FeatureSet::new(),
            types: Vec::new(),
            imports: Vec::new(),
            exports: Vec::new(),
            core_modules: Vec::new(),
            core_instances: Vec::new(),
            components: Vec::new(),
            component_instances: Vec::new(),
            aliases: Vec::new(),
            canon: Vec::new(),
            core_types: Vec::new(),
            funcs: Vec::new(),
            values: Vec::new(),
            types_by_idx: Vec::new(),
            components_by_idx: Vec::new(),
            instances_by_idx: Vec::new(),
            core_funcs: Vec::new(),
            core_mems: Vec::new(),
            core_tables: Vec::new(),
            core_globals: Vec::new(),
            core_tags: Vec::new(),
            core_types_by_idx: Vec::new(),
            core_modules_by_idx: Vec::new(),
            core_instances_by_idx: Vec::new(),
            strings: StringTable::new(),
            // ADR-0026 F.6 (2026-08-10): always-present sidecar,
            // starts empty. Interior-mutable via spin::Mutex.
            synthetic_type_store: Arc::new(spin::Mutex::new(Vec::new())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::boxed::Box;

    // -- structural_eq: identical record types = equal ------------------

    #[test]
    fn structural_eq_identical_records() {
        let mut comp = Component::empty(0);
        let name_x = comp.strings.intern("x");
        let name_y = comp.strings.intern("y");

        let left = TypeDef::Defined(DefValType::Record(Box::new([
            RecordField {
                name: name_x,
                ty: ValType::Prim(PrimValType::U32),
            },
            RecordField {
                name: name_y,
                ty: ValType::Prim(PrimValType::U32),
            },
        ])));
        let right = TypeDef::Defined(DefValType::Record(Box::new([
            RecordField {
                name: name_x,
                ty: ValType::Prim(PrimValType::U32),
            },
            RecordField {
                name: name_y,
                ty: ValType::Prim(PrimValType::U32),
            },
        ])));

        let universe = EqUniverse::same(&comp.strings, &comp.types);
        assert!(structural_eq(&left, &right, &universe));
    }

    // -- structural_eq: different field name = not equal ----------------

    #[test]
    fn structural_eq_records_differ_by_label() {
        let mut comp = Component::empty(0);
        let name_x = comp.strings.intern("x");
        let name_z = comp.strings.intern("z");

        let left = TypeDef::Defined(DefValType::Record(Box::new([RecordField {
            name: name_x,
            ty: ValType::Prim(PrimValType::U32),
        }])));
        let right = TypeDef::Defined(DefValType::Record(Box::new([RecordField {
            name: name_z,
            ty: ValType::Prim(PrimValType::U32),
        }])));

        let universe = EqUniverse::same(&comp.strings, &comp.types);
        assert!(!structural_eq(&left, &right, &universe));
    }

    // -- resource_eq: identical resource bodies, different ids ⇒ not eq --

    #[test]
    fn resource_eq_generative_disagree_on_different_ids() {
        let left = TypeDef::Resource(ResourceType::Defined(DefinedResource {
            id: ResourceId::new(0, 0),
            rep: CoreValType::I32,
            dtor: None,
        }));
        let right = TypeDef::Resource(ResourceType::Defined(DefinedResource {
            // Same rep and dtor, different scope — the whole point of
            // generative resource identity is that these must be
            // *distinct* types.
            id: ResourceId::new(1, 0),
            rep: CoreValType::I32,
            dtor: None,
        }));

        assert!(!resource_eq(&left, &right));
    }

    // -- resource_eq: same id ⇒ eq (sanity check the positive case) ----

    #[test]
    fn resource_eq_same_id_matches() {
        let left = TypeDef::Resource(ResourceType::Defined(DefinedResource {
            id: ResourceId::new(7, 3),
            rep: CoreValType::I32,
            dtor: None,
        }));
        let right = TypeDef::Resource(ResourceType::Defined(DefinedResource {
            id: ResourceId::new(7, 3),
            rep: CoreValType::I32,
            dtor: None,
        }));

        assert!(resource_eq(&left, &right));
    }

    // -- scope allocator mints monotonically ---------------------------

    #[test]
    fn scope_allocator_mints_monotonically() {
        let mut allocator = ScopeAllocator::new();
        assert_eq!(allocator.mint(), 0);
        assert_eq!(allocator.mint(), 1);
        assert_eq!(allocator.mint(), 2);
    }

    // -- string table interns and deduplicates -------------------------

    #[test]
    fn string_table_interns() {
        let mut table = StringTable::new();
        let hello = table.intern("hello");
        let world = table.intern("world");
        let hello_again = table.intern("hello");
        assert_eq!(hello, hello_again);
        assert_ne!(hello, world);
        assert_eq!(table.get(hello), Some("hello"));
        assert_eq!(table.get(world), Some("world"));
        assert_eq!(table.len(), 2);
    }

    // -- feature set records marks -------------------------------------

    #[test]
    fn feature_set_marks() {
        let mut ledger = FeatureSet::new();
        assert!(!ledger.has(Feature::Async));
        ledger.mark(Feature::Async);
        assert!(ledger.has(Feature::Async));
        assert!(!ledger.has(Feature::Threads));
    }

    // -- structural_eq: identical componenttype bodies (with real
    //    inline TypeDef bodies) = equal ------------------------------
    //
    // Parser review finding #1 regression: with the sentinel
    // `Type(TypeIdx(0))` this comparison was trivially true against
    // itself but meaningless (all inline decls looked identical).
    // With `Type(Box<TypeDef>)` carrying the real body, equality has
    // to survive walking the nested record — and it does.

    #[test]
    fn structural_eq_identical_component_type_bodies() {
        use crate::types::ComponentTypeDecl;
        let mut comp = Component::empty(0);
        let name_x = comp.strings.intern("x");

        let make = || {
            TypeDef::Component(ComponentTypeBody {
                decls: Box::new([ComponentTypeDecl::Type(Box::new(TypeDef::Defined(
                    DefValType::Record(Box::new([RecordField {
                        name: name_x,
                        ty: ValType::Prim(PrimValType::U32),
                    }])),
                )))]),
            })
        };
        let left = make();
        let right = make();

        let universe = EqUniverse::same(&comp.strings, &comp.types);
        assert!(structural_eq(&left, &right, &universe));
    }

    // -- structural_eq: componenttype bodies that differ only inside
    //    the inline TypeDef must compare unequal --------------------
    //
    // Sanity companion to the identical-bodies test: guards against a
    // reversion that quietly ignores the inline body again.

    #[test]
    fn structural_eq_component_bodies_differ_by_inline_type() {
        use crate::types::ComponentTypeDecl;
        let mut comp = Component::empty(0);
        let name_x = comp.strings.intern("x");

        let left = TypeDef::Component(ComponentTypeBody {
            decls: Box::new([ComponentTypeDecl::Type(Box::new(TypeDef::Defined(
                DefValType::Record(Box::new([RecordField {
                    name: name_x,
                    ty: ValType::Prim(PrimValType::U32),
                }])),
            )))]),
        });
        // Same shape, different primitive on the sole field.
        let right = TypeDef::Component(ComponentTypeBody {
            decls: Box::new([ComponentTypeDecl::Type(Box::new(TypeDef::Defined(
                DefValType::Record(Box::new([RecordField {
                    name: name_x,
                    ty: ValType::Prim(PrimValType::U64),
                }])),
            )))]),
        });

        let universe = EqUniverse::same(&comp.strings, &comp.types);
        assert!(!structural_eq(&left, &right, &universe));
    }
}
