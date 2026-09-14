//! Semantic intermediate representation for WebAssembly components.
//!
//! Every semantically addressable entity gets a stable, typed ID here.
//! Binary indices are reconstructed only in the writer; passes never
//! see them. See §2.2, §6.1, and §60 of the project spec.
//!
//! The IR is intentionally minimal in this milestone. It covers the
//! constructs needed to roundtrip the Phase 1 synthetic component:
//! embedded core modules (as opaque bytes), core-module instantiation,
//! core-instance-export aliases, component function types, canonical
//! lifts, and component function exports. Unsupported constructs are
//! rejected at read time with precise diagnostics per §2.4.
//!
//! Everything here is kept in one module for readability during
//! bootstrap. It will split into submodules (types, funcs, instances,
//! …) once the surface expands.

use std::hash::Hash;
use std::marker::PhantomData;
use std::ops::Index;

use serde::{Deserialize, Serialize};

pub mod pretty;

// ============================================================================
// Typed IDs and Arena
// ============================================================================

pub trait ArenaId: Copy + Eq + Hash + std::fmt::Debug + Ord {
    fn from_index(i: u32) -> Self;
    fn index(self) -> u32;
}

macro_rules! define_id {
    ($(#[$attr:meta])* $name:ident) => {
        $(#[$attr])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord,
            Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub u32);

        impl ArenaId for $name {
            #[inline]
            fn from_index(i: u32) -> Self { Self(i) }
            #[inline]
            fn index(self) -> u32 { self.0 }
        }
    };
}

define_id!(ComponentTypeId);
define_id!(CoreTypeId);
define_id!(ImportId);
define_id!(ExportId);
define_id!(InstanceId);
define_id!(CoreInstanceId);
define_id!(ComponentFuncId);
define_id!(CoreFuncId);
define_id!(CoreModuleId);
define_id!(NestedComponentId);
define_id!(AliasId);
define_id!(ResourceId);
define_id!(ValueId);
define_id!(ComponentStartId);

/// Stable-ID arena backed by a `Vec`. Insertion order is preserved so
/// deterministic emission (§14) is trivial.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Arena<I: ArenaId, T> {
    #[serde(bound(
        serialize = "T: Serialize",
        deserialize = "T: Deserialize<'de>",
    ))]
    items: Vec<T>,
    #[serde(skip)]
    _marker: PhantomData<fn() -> I>,
}

impl<I: ArenaId, T> Default for Arena<I, T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            _marker: PhantomData,
        }
    }
}

impl<I: ArenaId, T> Arena<I, T> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, item: T) -> I {
        let id = I::from_index(self.items.len() as u32);
        self.items.push(item);
        id
    }

    pub fn get(&self, id: I) -> Option<&T> {
        self.items.get(id.index() as usize)
    }

    pub fn get_mut(&mut self, id: I) -> Option<&mut T> {
        self.items.get_mut(id.index() as usize)
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (I, &T)> + '_ {
        self.items
            .iter()
            .enumerate()
            .map(|(i, t)| (I::from_index(i as u32), t))
    }

    pub fn iter_mut(&mut self) -> impl DoubleEndedIterator<Item = (I, &mut T)> + '_ {
        self.items
            .iter_mut()
            .enumerate()
            .map(|(i, t)| (I::from_index(i as u32), t))
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn ids(&self) -> impl DoubleEndedIterator<Item = I> {
        (0..self.items.len() as u32).map(I::from_index)
    }

    /// Rebuild the arena keeping only entries where `keep(id, &item)`
    /// returns true. Returns a remap: `remap[old_index] == Some(new_id)`
    /// for surviving entries, `None` for removed ones.
    ///
    /// Passes use this to compact live entities; every reference to
    /// this arena from other arenas must be walked with the returned
    /// remap immediately after this call, otherwise the IR is broken.
    pub fn retain_remap<F>(&mut self, mut keep: F) -> Vec<Option<I>>
    where
        F: FnMut(I, &T) -> bool,
    {
        let old = std::mem::take(&mut self.items);
        let mut remap = Vec::with_capacity(old.len());
        for (i, item) in old.into_iter().enumerate() {
            let old_id = I::from_index(i as u32);
            if keep(old_id, &item) {
                let new_id = I::from_index(self.items.len() as u32);
                self.items.push(item);
                remap.push(Some(new_id));
            } else {
                remap.push(None);
            }
        }
        remap
    }

    /// Replace every item in place with `f(id, item)`. Preserves IDs.
    pub fn transform<F>(&mut self, mut f: F)
    where
        F: FnMut(I, T) -> T,
    {
        let old = std::mem::take(&mut self.items);
        self.items = old
            .into_iter()
            .enumerate()
            .map(|(i, item)| f(I::from_index(i as u32), item))
            .collect();
    }
}

impl<I: ArenaId, T> Index<I> for Arena<I, T> {
    type Output = T;
    fn index(&self, id: I) -> &T {
        &self.items[id.index() as usize]
    }
}

// ============================================================================
// Root component
// ============================================================================

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Component {
    pub component_types: Arena<ComponentTypeId, ComponentType>,
    pub core_types: Arena<CoreTypeId, CoreType>,
    pub imports: Arena<ImportId, Import>,
    pub exports: Arena<ExportId, Export>,
    pub instances: Arena<InstanceId, ComponentInstance>,
    pub core_instances: Arena<CoreInstanceId, CoreInstance>,
    pub component_funcs: Arena<ComponentFuncId, ComponentFunc>,
    pub core_funcs: Arena<CoreFuncId, CoreFunc>,
    pub core_modules: Arena<CoreModuleId, CoreModule>,
    pub nested_components: Arena<NestedComponentId, NestedComponent>,
    pub aliases: Arena<AliasId, Alias>,
    pub resources: Arena<ResourceId, Resource>,
    /// Component-value index-space entries (§60). Every Value-kind
    /// import or Value-kind instance-export alias produces one entry
    /// here; the writer consumes it to resolve a `ComponentInstance
    /// ItemRef::Value(vid)` back to a binary value index during
    /// emission.
    #[serde(default)]
    pub component_values: Arena<ValueId, ComponentValue>,

    /// Component-start-section entries (§60 extension). A start
    /// section invokes a component func at instantiation time and
    /// produces `results` new values in the component-value index
    /// space, each backed by a `ComponentValue::Start` entry.
    ///
    /// Starts have observable side effects (they run at
    /// instantiation time), so DCE seeds every start as a root
    /// rather than tracing reachability from consumers.
    #[serde(default)]
    pub component_starts: Arena<ComponentStartId, ComponentStart>,

    /// Custom sections at component scope, preserved in insertion
    /// order per §41. Emitted after every other section by the writer.
    #[serde(default)]
    pub custom_sections: Vec<CustomSection>,

    /// Section-emission order recorded by the reader — one entry per
    /// item in the source binary, in section-payload order. The
    /// writer walks this list to reproduce the source's section
    /// interleaving so index-space bookkeeping stays coherent when
    /// items in different index spaces refer to each other by binary
    /// index (aliases populating type slots, imports referencing
    /// alias-produced types, etc). When empty (e.g. Component::new()),
    /// the writer falls back to emitting per-arena in insertion
    /// order — the pre-section-order behavior — for backwards
    /// compatibility with hand-built IRs.
    #[serde(default)]
    pub section_order: Vec<SectionItem>,

    /// Aliases that MUST NOT be dropped by DCE even when the walker
    /// finds them unreachable from exports. Populated by rewrite
    /// passes (`TypeDedupByAlias`) that create outer-alias-count-0
    /// slots specifically to PRESERVE a binary type-space position
    /// after deduping a duplicate type. Dropping such an alias
    /// would shift every downstream type-space slot and invalidate
    /// export ascribed-type refs.
    ///
    /// DCE seeds `Ref::Alias(aid)` for each id in this set at
    /// reachability-computation start; the walker then also marks
    /// any `AliasSlot(aid)` pointing at these as live via the
    /// standard type-walker path. Compaction of the aliases arena
    /// updates the set with the post-compaction ids.
    ///
    /// Empty for freshly-parsed components — populated only when a
    /// rewrite pass introduces position-preserving aliases.
    #[serde(default)]
    pub sticky_aliases: std::collections::BTreeSet<AliasId>,
}

/// One item in the reader's recorded section-emission order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SectionItem {
    /// A component-type-section entry (Func / PassThrough / AliasSlot).
    ComponentType(ComponentTypeId),
    /// A component-scope core-type-section entry (Func / PassThrough).
    /// See §10 — populates the component's binary core-type index
    /// space; `CanonicalOption::CoreType` resolves through it.
    CoreType(CoreTypeId),
    /// A component-import-section entry.
    Import(ImportId),
    /// A component-alias-section entry.
    Alias(AliasId),
    /// A canonical-function entry (Lift → ComponentFunc, Lower → CoreFunc).
    /// The IR-level target is inferable from arena order.
    CanonicalLift(ComponentFuncId),
    CanonicalLower(CoreFuncId),
    /// A core-instance-section entry.
    CoreInstance(CoreInstanceId),
    /// A core-module or nested-component embedding.
    CoreModule(CoreModuleId),
    NestedComponent(NestedComponentId),
    /// A component-instance-section entry.
    ComponentInstance(InstanceId),
    /// A component-export-section entry.
    Export(ExportId),
    /// A component-start-section entry (§60 extension). Runs a
    /// component func at instantiation, producing `results` new
    /// values in the component-value index space.
    ComponentStart(ComponentStartId),
    /// A custom-section entry (index into `custom_sections`).
    CustomSection(u32),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomSection {
    pub name: String,
    /// Raw section payload (contents only; the name is not encoded here).
    pub data: Vec<u8>,
}

impl Component {
    pub fn new() -> Self {
        Self::default()
    }
}

// ============================================================================
// Core modules (opaque bytes for now — §11)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoreModule {
    /// Raw core-wasm bytes. Includes the module preamble.
    pub bytes: Vec<u8>,
}

/// Nested component payload. Also opaque bytes for now; recursive IR
/// import lands with the composition work in §21.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NestedComponent {
    pub bytes: Vec<u8>,
}

// ============================================================================
// Core-side kinds
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoreExternKind {
    Func,
    Table,
    Memory,
    Global,
    Tag,
}

// ============================================================================
// Component-side kinds
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ComponentExternKind {
    Module,
    Func,
    Value,
    Type,
    Instance,
    Component,
}

// ============================================================================
// Core types
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CoreType {
    /// Function type: (params) -> (results). Fast-path collapse for
    /// a single-entry implicit rec group carrying a final / non-
    /// shared / no-supertype Func-composite sub-type — the most
    /// common shape emitted by non-GC producers.
    Func {
        params: Vec<CoreValType>,
        results: Vec<CoreValType>,
    },
    /// General rec group. Each entry is a `CoreSubType`, which
    /// carries finality / supertype / shared-composite / composite-
    /// kind info. Covers explicit and multi-entry rec groups, GC
    /// composite kinds (Struct / Array / Cont), supertype chains,
    /// and shared-composite types.
    ///
    /// Non-Func composites and shared / non-final / supertyped
    /// entries still bail cleanly to `PassThrough` when their
    /// storage / value types contain GC refs the current
    /// `CoreValType` can't represent — the reader translates leaf
    /// value types through `translate_core_val_type`, which
    /// accepts only funcref / externref among ref shapes today.
    Rec {
        types: Vec<CoreSubType>,
    },
    /// Core module type declaration. The reader captures the raw
    /// module-type body bytes verbatim (starting after the 0x50
    /// tag) and the writer feeds them back through wasm-encoder's
    /// reencoder. Structural widening over `PassThrough` in that
    /// the shape is CLASSIFIED — passes that only need to know
    /// "this is a module type, skip me" no longer have to peek at
    /// the raw bytes.
    Module { encoded: Vec<u8> },
    /// Any core-type entry shape we don't yet classify (GC ref-typed
    /// fields whose element type isn't in the modeled `CoreValType`
    /// subset, exotic sub-type shapes). The reader captures the raw
    /// entry bytes starting at the variant tag and the writer feeds
    /// them back through wasm-encoder's reencoder utility so
    /// round-trips are byte-preserving pending a full structural
    /// close.
    PassThrough { encoded: Vec<u8> },
}

/// One sub-type inside a rec group. Mirrors `wasmparser::SubType`
/// and `wasm_encoder::SubType`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreSubType {
    /// True iff the sub-type is final (has no subtypes).
    pub is_final: bool,
    /// Reference to the supertype, or `None` for no supertype.
    /// Stored as a `CoreTypeIndex` because GC supertypes can be
    /// either module-scope or rec-group-relative (the latter when
    /// the supertype lives in the same `(rec ...)` block as this
    /// sub-type).
    pub supertype_idx: Option<CoreTypeIndex>,
    /// Whether the composite is shared (shared-everything-threads
    /// proposal).
    pub shared: bool,
    /// The composite type body.
    pub composite: CoreCompositeType,
}

/// Composite body of a `CoreSubType`. One of the four kinds
/// wasmparser exposes (Func / Struct / Array / Cont).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoreCompositeType {
    /// A function signature.
    Func(CoreFuncSig),
    /// A GC struct type.
    Struct(CoreStructType),
    /// A GC array type.
    Array(CoreFieldType),
    /// A continuation type referencing a function-type by index.
    /// Either module-scope or rec-group-relative (the latter for
    /// continuations that refer to funcs in the same `(rec ...)`
    /// block).
    Cont(CoreTypeIndex),
}

/// Core function signature — params + results, no rec-group / GC
/// / subtype context. Used inside `CoreCompositeType::Func` and
/// (via that) inside `CoreType::Rec`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreFuncSig {
    pub params: Vec<CoreValType>,
    pub results: Vec<CoreValType>,
}

/// GC struct type — a sequence of field types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreStructType {
    pub fields: Vec<CoreFieldType>,
}

/// GC field type — one struct field or the sole element type of
/// an array.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreFieldType {
    pub element_type: CoreStorageType,
    pub mutable: bool,
}

/// GC storage type — either a packed integer or a full core value
/// type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoreStorageType {
    I8,
    I16,
    Val(CoreValType),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoreValType {
    I32,
    I64,
    F32,
    F64,
    V128,
    /// The non-GC `funcref` type — kept as a flat variant because
    /// it's the most common ref shape (Wasm 1.0 tables, canonical
    /// resource `rep`). Semantically equivalent to
    /// `Ref(CoreRefType { nullable: true, heap_type: Abstract
    /// { shared: false, ty: Func } })`.
    FuncRef,
    /// The non-GC `externref` type — same kept-flat rationale
    /// as `FuncRef`.
    ExternRef,
    /// Any other GC ref shape: nullable / non-nullable, abstract
    /// (any / eq / struct / array / i31 / exn / cont / their
    /// bottom / typed variants) or concrete (type-indexed) or
    /// exact. Introduced by the GC / stack-switching / shared-
    /// everything-threads / exception-handling proposals.
    Ref(CoreRefType),
}

/// GC / function-references ref-type shape. Mirrors
/// `wasmparser::RefType` and `wasm_encoder::RefType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreRefType {
    pub nullable: bool,
    pub heap_type: CoreHeapType,
}

/// Heap type — the referent side of a ref-type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoreHeapType {
    /// An abstract heap type — one of the built-in top / bottom
    /// / abstract kinds. `shared` gates the shared-everything-
    /// threads proposal.
    Abstract {
        shared: bool,
        ty: CoreAbstractHeapType,
    },
    /// A concrete user-defined type at the given index in the
    /// core-type index space. Introduced by the function-
    /// references proposal.
    Concrete(CoreTypeIndex),
    /// An exact type — matches only the exact type, not subtypes.
    /// Introduced by the GC-exact-types extension.
    Exact(CoreTypeIndex),
}

/// Abstract heap kinds. Fieldless mirror of wasmparser's
/// `AbstractHeapType`. Every variant is Copy so `CoreHeapType`
/// stays Copy and `CoreValType::Ref(_)` can stay Copy too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoreAbstractHeapType {
    Func,
    Extern,
    Any,
    None,
    NoExtern,
    NoFunc,
    Eq,
    Struct,
    Array,
    I31,
    Exn,
    NoExn,
    Cont,
    NoCont,
}

/// A core-type index reference. `Module` references entries in
/// the surrounding module / component's core-type index space;
/// `RecGroup` references entries in the same rec group (a GC
/// feature — types in a `(rec ...)` block can reference each
/// other by rec-relative index). Kept distinct in the IR because
/// the two spaces have different lifetimes: module indices survive
/// arbitrary reordering of unrelated types, rec-group indices
/// break if the containing rec group is split or reordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoreTypeIndex {
    Module(u32),
    RecGroup(u32),
}

// ============================================================================
// Component types
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ComponentType {
    Func(ComponentFuncType),
    /// A component-type entry the IR does not yet structurally model
    /// (Defined / Instance / Component / Resource). Round-tripped
    /// verbatim as pre-encoded body bytes so non-structural passes
    /// (DCE, alias-cleanup, strip-custom, module-dedup) can still run
    /// over the containing component. Structural passes that need to
    /// inspect these types skip them.
    PassThrough(PassThroughType),
    /// Structural instance type. Populated by the reader for every
    /// `WpComponentType::Instance` entry; the writer emits via
    /// `ComponentBuilder::type_instance`. Type-dedup fingerprints
    /// through its `decls`, so structurally-equal instance types
    /// merge across the whole component.
    Instance(InstanceType),
    /// Structural defined type (record / variant / list / tuple /
    /// flags / enum / option / result / own / borrow). Populated
    /// by the reader; the writer routes through
    /// `RoundtripReencoder::parse_component_defined_type`. Full
    /// per-variant IR modeling of the inner refs is a follow-on;
    /// today body bytes keep those refs opaque.
    Defined(Box<DefinedType>),
    /// Structural resource type — carries the rep val-type + dtor
    /// index. Nominal identity: type-dedup never merges distinct
    /// resource types.
    Resource(ResourceType),
    /// A component-type declaration (i.e. a `type` entry whose
    /// contents describe a component's own imports/exports).
    /// Carries structural per-decl information for fingerprinting
    /// plus raw body bytes for verbatim round-trip via
    /// `RoundtripReencoder`.
    Component(NestedComponentType),
    /// A component-type-index-space slot occupied by an alias whose
    /// target kind is Type. Aliases go through the aliases arena for
    /// emission; this variant only exists so `ctx.component_types`
    /// (the reader's binary-index → IR-id map) stays consistent when
    /// aliases interleave with type sections.
    AliasSlot(AliasId),
    /// A component-type-index-space slot occupied by an import whose
    /// kind is Type. Imports emit themselves via the imports arena;
    /// this variant exists purely so the reader's ctx.component_types
    /// tracks the binary-index slot that a Type-kind import
    /// produces. Never emitted directly by the writer.
    ImportSlot(ImportId),
    /// A component-type-index-space slot occupied by an export
    /// whose kind is Type. Exports of typed items project a new
    /// binary type-space slot with a distinct nominal identity
    /// (later types may reference the exported slot, not the
    /// underlying type). Analogous to ImportSlot — the export
    /// itself is emitted via the exports arena; this variant only
    /// tracks the index-space slot.
    ExportSlot(ExportId),
}

/// Structural instance type. Carries the raw encoded body bytes
/// for verbatim round-trip AND a structural declaration list —
/// the latter enables cross-scope fingerprinting that ignores
/// specific outer-alias index values (which differ across
/// scopes even for structurally-equivalent WIT interfaces).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstanceType {
    /// Decomposed declaration list, in source order. Used by
    /// `type-dedup` and `cross-component-dedup` to fingerprint
    /// the body while ignoring outer-alias index values that
    /// differ across scopes.
    pub decls: Vec<InstanceDecl>,
    /// Backwards-compat convenience: the export-name+kind list
    /// derived from `decls`, kept as a materialized field so
    /// callers that only need the shape check can grab it
    /// cheaply.
    pub exports: Vec<InstanceExportDecl>,
    /// True iff any `alias outer` decl exists inside this
    /// instance-type body (including deep inside nested Type /
    /// CoreType decls, walked recursively at reader time).
    /// Set to `true` when the reader can't fully walk the body
    /// (defensive fallback). Passes that compact the outer's
    /// type arena must skip components whose Instance/Component
    /// types report `true` — inner bytes carry outer-scope
    /// indices that would shift under compaction.
    #[serde(default = "default_true")]
    pub has_outer_alias_refs: bool,
    /// True iff any `alias outer` decl exists DEEP inside this
    /// body — specifically inside nested Type/CoreType sub-decls'
    /// raw bytes. Top-level OuterAlias decls in `decls` set
    /// `has_outer_alias_refs` but leave this false. Compacting
    /// passes can safely renumber the outer arena when the
    /// top-level OuterAlias decls all carry `resolved_type_id`
    /// AND this flag is false (no deep refs to become stale).
    #[serde(default = "default_true")]
    pub has_deep_outer_alias_refs: bool,
}

impl InstanceType {
    /// True iff compacting passes must skip this Instance type.
    /// Blocked when:
    /// 1. Any top-level `OuterAlias` decl is non-Type-kind or a
    ///    Type-kind ref whose `resolved_type_id` is `None`.
    /// 2. Any top-level Type sub-decl has an opaque or
    ///    unmaterialized inner AND `has_deep_outer_alias_refs`
    ///    is set — the writer would fall back to raw bytes that
    ///    carry deep outer aliases stale under compaction.
    /// 3. Any materialized nested `Instance` / `Component` inner
    ///    itself reports `blocks_compaction()`.
    pub fn blocks_compaction(&self) -> bool {
        for d in &self.decls {
            match d {
                InstanceDecl::OuterAlias {
                    kind,
                    resolved_type_id,
                    ..
                } => match kind {
                    OuterAliasKind::Type => {
                        if resolved_type_id.is_none() {
                            return true;
                        }
                    }
                    // Non-Type-kind outer aliases target core-type
                    // / core-module / component arenas —
                    // resolution for those isn't tracked yet.
                    _ => return true,
                },
                InstanceDecl::Type { inner, .. } => match inner.as_deref() {
                    Some(InnerComponentType::Instance(nested)) => {
                        if nested.blocks_compaction() {
                            return true;
                        }
                    }
                    Some(InnerComponentType::Component(nested)) => {
                        if nested.blocks_compaction() {
                            return true;
                        }
                    }
                    // Func/Defined/Resource have no outer aliases
                    // inside — always safe.
                    Some(InnerComponentType::Func(_))
                    | Some(InnerComponentType::Defined(_))
                    | Some(InnerComponentType::Resource(_)) => {}
                    // RecursiveOpaque / None: raw is the emit
                    // source, and it carries deep outer aliases
                    // iff `has_deep_outer_alias_refs` is set.
                    Some(InnerComponentType::RecursiveOpaque) | None => {
                        if self.has_deep_outer_alias_refs {
                            return true;
                        }
                    }
                },
                _ => {}
            }
        }
        false
    }
}

impl NestedComponentType {
    /// Symmetric to `InstanceType::blocks_compaction`.
    pub fn blocks_compaction(&self) -> bool {
        for d in &self.decls {
            match d {
                ComponentTypeDecl::OuterAlias {
                    kind,
                    resolved_type_id,
                    ..
                } => match kind {
                    OuterAliasKind::Type => {
                        if resolved_type_id.is_none() {
                            return true;
                        }
                    }
                    _ => return true,
                },
                ComponentTypeDecl::Type { inner, .. } => match inner.as_deref() {
                    Some(InnerComponentType::Instance(nested)) => {
                        if nested.blocks_compaction() {
                            return true;
                        }
                    }
                    Some(InnerComponentType::Component(nested)) => {
                        if nested.blocks_compaction() {
                            return true;
                        }
                    }
                    Some(InnerComponentType::Func(_))
                    | Some(InnerComponentType::Defined(_))
                    | Some(InnerComponentType::Resource(_)) => {}
                    Some(InnerComponentType::RecursiveOpaque) | None => {
                        if self.has_deep_outer_alias_refs {
                            return true;
                        }
                    }
                },
                _ => {}
            }
        }
        false
    }
}

fn default_true() -> bool {
    true
}

/// One `export` declaration inside an instance-type body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstanceExportDecl {
    pub name: String,
    pub kind: ComponentExternKind,
}

/// One structural declaration inside an instance-type body.
/// Every wasmparser `InstanceTypeDeclaration` variant lands here
/// as a structural shape — enough information for a fingerprint
/// to compute cross-scope equivalence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum InstanceDecl {
    /// A nested core-type decl. `body_hash` is a stable digest of
    /// the encoded bytes so structurally-identical inner core
    /// types match even without full IR decomposition. `raw` is
    /// the exact byte range of this decl inside the containing
    /// instance-type body (starting at the 0x00 CoreType tag)
    /// captured by the reader; empty when the reader couldn't
    /// pin it down. Populated so a future writer slice can drive
    /// `wasm_encoder::InstanceType::core_type` decl-by-decl —
    /// see deferred item "Full structural InstanceType body
    /// decomposition".
    CoreType { body_hash: u64, raw: Vec<u8> },
    /// A nested component-type decl. `is_resource` flags Resource
    /// declarations specifically — they cannot cross a component
    /// boundary per Component Model §17.4, so cross-component-
    /// dedup uses this to gate safety. `raw` is the exact byte
    /// range of this decl inside the containing instance-type
    /// body (starting at the 0x01 Type tag) captured by the
    /// reader; empty when the reader couldn't pin it down.
    ///
    /// `inner` is the structural decomposition of the inner
    /// component-type when the reader could classify it — one
    /// of Func / Defined / Resource today. `None` for
    /// recursive shapes (Instance / Component nested inside
    /// Instance) and when the reader couldn't classify. When
    /// present, the writer can emit structurally without
    /// consulting `raw`, and future passes can mutate `inner`
    /// directly.
    Type {
        body_hash: u64,
        is_resource: bool,
        raw: Vec<u8>,
        #[serde(default)]
        inner: Option<Box<InnerComponentType>>,
    },
    /// An outer alias into an enclosing scope. Fingerprint keys
    /// on `(kind, count)` only — `index` is round-tripped
    /// verbatim via the body bytes but excluded from
    /// fingerprints (it differs across scopes).
    OuterAlias {
        kind: OuterAliasKind,
        count: u32,
        index: u32,
        /// For Type-kind aliases: the outer arena IR ID this
        /// slot resolves to (when the reader could route it
        /// through the scope stack). Preserved by compacting
        /// passes so the writer can look up the current binary
        /// index in `outer_type_idx`. `None` for other kinds
        /// or unresolvable multi-scope Type refs; the writer
        /// then falls back to the raw `index`.
        #[serde(default)]
        resolved_type_id: Option<ComponentTypeId>,
    },
    /// An instance-export alias.
    InstanceExportAlias {
        kind: ComponentExternKind,
        instance_index: u32,
        name: String,
    },
    /// An `export` declaration. `local_target` is the binary
    /// index into the instance body's own local index space
    /// (populated by the preceding decls) — stable across scopes
    /// as long as decl sequence matches.
    ///
    /// `type_bounds_sub_resource` distinguishes `TypeBounds::
    /// SubResource` from the default `TypeBounds::Eq(local_target)`
    /// on Type-kind exports; ignored for non-Type kinds. Set
    /// only when the reader observed a SubResource bound.
    Export {
        name: String,
        kind: ComponentExternKind,
        local_target: u32,
        #[serde(default)]
        type_bounds_sub_resource: bool,
    },
}

/// Structural decomposition of a nested component-type
/// declaration inside an instance-type or component-type body.
/// Mirrors the wasmparser::ComponentType variants for the
/// non-recursive cases; Instance / Component nested variants
/// stay opaque (round-tripped via `raw` bytes on the enclosing
/// decl) until we're ready to model the recursive case
/// explicitly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum InnerComponentType {
    /// Nested function type. Refs (params/result val-types)
    /// point into the enclosing type body's LOCAL index space,
    /// same convention as top-level `ComponentType::Func`.
    Func(ComponentFuncType),
    /// Nested defined type (record/variant/list/tuple/…).
    Defined(Box<DefinedType>),
    /// Nested resource declaration.
    Resource(ResourceType),
    /// Nested instance type — its own body decls, exports, and
    /// outer-alias flag. Inspection substrate: nested decls'
    /// `body` bytes and per-decl `raw` are left empty; the
    /// enclosing decl's `raw` remains the emission source.
    Instance(Box<InstanceType>),
    /// Nested component type — mirrors `Instance` above. Same
    /// inspection-only semantics.
    Component(Box<NestedComponentType>),
    /// The reader couldn't fully materialize this inner type —
    /// callers should route emission through the enclosing
    /// decl's `raw` bytes.
    RecursiveOpaque,
}

/// Structural defined type — every variant of
/// `wasmparser::ComponentDefinedType` decomposed into IR-level
/// refs so type-dedup / cross-component-dedup can walk and
/// remap through them without inspecting raw bytes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DefinedType {
    Primitive(PrimitiveValType),
    Record(Vec<RecordField>),
    Variant(Vec<VariantCase>),
    List(ComponentValType),
    Map(ComponentValType, ComponentValType),
    FixedLengthList(ComponentValType, u32),
    Tuple(Vec<ComponentValType>),
    Flags(Vec<String>),
    Enum(Vec<String>),
    Option(ComponentValType),
    Result {
        ok: Option<ComponentValType>,
        err: Option<ComponentValType>,
    },
    /// Owned handle to a resource type.
    Own(ComponentTypeId),
    /// Borrowed handle to a resource type.
    Borrow(ComponentTypeId),
    Stream(Option<ComponentValType>),
    Future(Option<ComponentValType>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordField {
    pub name: String,
    pub ty: ComponentValType,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VariantCase {
    pub name: String,
    pub ty: Option<ComponentValType>,
}

/// Structural component-type declaration. Similar shape to
/// `InstanceType` but with an additional `imports` list — a
/// component-type body can carry `import` declarations that
/// don't appear inside instance-type bodies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NestedComponentType {
    /// Import declarations (name + kind) captured for
    /// fingerprinting.
    pub imports: Vec<NestedComponentImportDecl>,
    /// Export declarations (name + kind).
    pub exports: Vec<InstanceExportDecl>,
    /// The full per-decl sequence in source order (CoreType /
    /// Type / OuterAlias / InstanceExportAlias / Import /
    /// Export). Fingerprints use this to compute scope-agnostic
    /// digests.
    pub decls: Vec<ComponentTypeDecl>,
    /// See `InstanceType::has_outer_alias_refs`. Same guarantee:
    /// `true` iff any `alias outer` decl exists anywhere inside
    /// this component-type body (walked recursively); `true` on
    /// defensive fallback when the reader can't fully classify.
    #[serde(default = "default_true")]
    pub has_outer_alias_refs: bool,
    /// See `InstanceType::has_deep_outer_alias_refs`.
    #[serde(default = "default_true")]
    pub has_deep_outer_alias_refs: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NestedComponentImportDecl {
    pub name: String,
    pub kind: ComponentExternKind,
}

/// One declaration inside a component-type body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ComponentTypeDecl {
    CoreType {
        body_hash: u64,
        /// See `InstanceDecl::CoreType::raw`.
        raw: Vec<u8>,
    },
    Type {
        body_hash: u64,
        is_resource: bool,
        /// See `InstanceDecl::Type::raw`.
        raw: Vec<u8>,
        /// See `InstanceDecl::Type::inner`.
        #[serde(default)]
        inner: Option<Box<InnerComponentType>>,
    },
    OuterAlias {
        kind: OuterAliasKind,
        count: u32,
        index: u32,
        /// See `InstanceDecl::OuterAlias::resolved_type_id`.
        #[serde(default)]
        resolved_type_id: Option<ComponentTypeId>,
    },
    InstanceExportAlias {
        kind: ComponentExternKind,
        instance_index: u32,
        name: String,
    },
    Import {
        name: String,
        kind: ComponentExternKind,
        local_target: u32,
        /// See `InstanceDecl::Export::type_bounds_sub_resource`.
        #[serde(default)]
        type_bounds_sub_resource: bool,
    },
    Export {
        name: String,
        kind: ComponentExternKind,
        local_target: u32,
        /// See `InstanceDecl::Export::type_bounds_sub_resource`.
        #[serde(default)]
        type_bounds_sub_resource: bool,
    },
}

/// Structural resource type — nominal identity (§17.4/§9).
/// Two resources are equivalent iff they refer to the same
/// nominal identity; type-dedup MUST NOT merge distinct resources
/// even if their rep + dtor match. Round-tripped via
/// `ComponentBuilder::type_resource(rep, dtor)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceType {
    /// Which core value type represents this resource (i32/i64/…).
    /// Stored as a stable enum rather than raw bytes so the writer
    /// need not reparse.
    pub rep: CoreValType,
    /// Optional destructor core-func index. Kept as a raw binary
    /// index because the destructor lives in a nested component's
    /// core-func index space, which the outer IR does not track.
    pub dtor: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PassThroughType {
    /// The variant tag, so pass-authors can gate on kind cheaply.
    pub kind: PassThroughKind,
    /// Encoded bytes for this ONE component-type-section entry —
    /// starting with the wasmparser variant tag byte (e.g. `0x42` for
    /// Instance, `0x41` for Component, `0x3f` for Resource, or one of
    /// the ComponentDefinedType tags for Defined) and running to the
    /// end of the entry. Does NOT include the section's count prefix.
    pub encoded: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PassThroughKind {
    Defined,
    Instance,
    Component,
    Resource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentFuncType {
    pub params: Vec<ComponentFuncParam>,
    pub result: Option<ComponentValType>,
    /// True iff the function type was declared `async`. Under
    /// the component-model async ABI, an async function returns
    /// via `task.return` rather than a synchronous result, and
    /// its params/result may reference `stream`, `future`, or
    /// `error-context` types. Callers should treat `async_`
    /// funcs as opaque to the canonical-boundary-elision (CBE)
    /// pass until §9 lands.
    #[serde(default)]
    pub async_: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentFuncParam {
    pub name: String,
    pub ty: ComponentValType,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ComponentValType {
    Primitive(PrimitiveValType),
    Ref(ComponentTypeId),
    /// Inner-body sibling reference — resolves to the Nth entry
    /// in the enclosing `InstanceType` / `NestedComponentType`
    /// body's local component-type space. Only appears inside
    /// `InnerComponentType::{Func,Defined}` payloads.
    LocalRef(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrimitiveValType {
    Bool,
    S8,
    U8,
    S16,
    U16,
    S32,
    U32,
    S64,
    U64,
    F32,
    F64,
    Char,
    String,
    ErrorContext,
}

// ============================================================================
// Imports and exports
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Import {
    pub name: String,
    pub type_ref: ComponentTypeRef,
}

/// Type ascription used in imports/exports. Modeled to match the six
/// Component Model type-reference shapes; the reader may still bail on
/// variants whose *target* isn't yet handled elsewhere.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ComponentTypeRef {
    Module(CoreTypeId),
    Func(ComponentTypeId),
    Value(ComponentValType),
    Type(TypeBounds),
    Instance(ComponentTypeId),
    Component(ComponentTypeId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypeBounds {
    Eq(ComponentTypeId),
    SubResource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Export {
    pub name: String,
    pub kind: ComponentExternKind,
    pub target: ComponentExportTarget,
    pub ascribed_type: Option<ComponentTypeRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ComponentExportTarget {
    Func(ComponentFuncId),
    /// Component-type-space export. `Type` exports project a fresh
    /// nominal-identity slot into the current component-type space;
    /// the reader stores that projected slot as
    /// `ComponentType::ExportSlot(ExportId)` and this variant points
    /// at the SOURCE type being exported.
    Type(ComponentTypeId),
    /// Core-module-space export.
    Module(CoreModuleId),
    /// Component-instance-space export.
    Instance(InstanceId),
    /// Nested-component-space export.
    Component(NestedComponentId),
    /// Fallback for exports whose target index space is not yet
    /// modeled (Value kind today) or whose resolution failed. The
    /// writer emits directly through `b.export()`. Passes that need
    /// structural reach-through skip these; DCE-family passes bail
    /// on Raw specifically. Every other kind is now structural above.
    Raw {
        kind: ComponentExternKind,
        index: u32,
    },
}

// ============================================================================
// Instances
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CoreInstance {
    /// Instantiate a core module with the given args.
    Instantiate {
        module: CoreModuleId,
        args: Vec<CoreInstantiateArg>,
    },
    /// Bundle a set of core-space items as a fresh core instance.
    /// Emitted via `ComponentBuilder::core_instantiate_exports`.
    /// Items reference the appropriate core index spaces by
    /// binary index at emit time; the outer writer is responsible
    /// for preserving those index spaces (which it does when
    /// `section_order` is populated — the same regime this pass
    /// runs under).
    FromExports { items: Vec<CoreExportItem> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoreExportItem {
    pub name: String,
    pub kind: CoreExternKind,
    /// Binary index into the corresponding core index space
    /// (funcs / tables / memories / globals / tags).
    pub index: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoreInstantiateArg {
    pub name: String,
    pub instance: CoreInstanceId,
}

/// Component-level instance. Populated when a component instantiates
/// one of its nested components or bundles items as an instance via
/// FromExports.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ComponentInstance {
    /// Instantiate a nested component with the given typed args.
    /// Args carry names + typed IR IDs (Func/Type/Module/etc).
    Instantiate {
        component: NestedComponentId,
        args: Vec<ComponentInstanceItem>,
    },
    /// Bundle a set of existing items into a new component instance.
    FromExports(Vec<ComponentInstanceItem>),
    /// Round-trip a component-instance entry whose args reference
    /// index spaces the IR does not yet track. Carries the raw
    /// wasmparser section-entry bytes (starting with the variant
    /// tag byte, `0x00` for Instantiate or `0x01` for FromExports)
    /// so the writer can re-emit via wasm-encoder's roundtrip
    /// reencoder verbatim.
    PassThrough(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentInstanceItem {
    pub name: String,
    pub target: ComponentInstanceItemRef,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ComponentInstanceItemRef {
    Func(ComponentFuncId),
    Module(CoreModuleId),
    Type(ComponentTypeId),
    Component(NestedComponentId),
    Instance(InstanceId),
    Value(ValueId),
}

/// Component-value index-space entry (§60). Component Model values
/// are linearly consumed — every value has a single producer that
/// populates the value index space, and every consumer (component-
/// instance item ref, export) reads it exactly once. Three producer
/// shapes are modeled:
///
/// * `Import(iid)`      — a `ComponentTypeRef::Value` import section
///                        entry, backed by the corresponding
///                        `imports` arena entry.
/// * `Alias(aid)`       — an `Alias::InstanceExport` alias with
///                        `ComponentExternKind::Value`, backed by
///                        the corresponding `aliases` arena entry.
/// * `Start { .. }`     — one result slot produced by a component
///                        start section. `start` names the backing
///                        `component_starts` arena entry;
///                        `result_index` is which of that start's
///                        `results` slots this value occupies (0-
///                        based).
///
/// This covers every producer the Component Model spec defines for
/// the value index space today: Value-kind imports, Value-kind
/// instance-export aliases, and component-start section results.
/// (Outer aliases only bind CoreType / CoreModule / Type / Component —
/// see `wasmparser::ComponentOuterAliasKind` — so there's no Value
/// producer path through the outer-alias arm. Canonical intrinsics
/// like `resource.new` return CORE i32 handles, not component
/// values, so they populate the core-func index space rather than
/// this arena.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ComponentValue {
    Import(ImportId),
    Alias(AliasId),
    Start {
        start: ComponentStartId,
        result_index: u32,
    },
}

/// Component start section entry (§60 extension). Invokes a component
/// func at instantiation time. `arguments` are `ValueId`s referring to
/// values already in the value index space at the point the start
/// section appeared in the source binary. `results` is the count of
/// new values the start pushes into the value index space; each of
/// those is backed by a `ComponentValue::Start { start: this, result_index: i }`
/// entry.
///
/// Value-producer bookkeeping is one-way (values → start via
/// `ComponentValue::Start`), matching the pattern already used for
/// `ComponentValue::Import` / `ComponentValue::Alias`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentStart {
    /// The component func invoked at start time.
    pub func: ComponentFuncId,
    /// Values passed as arguments, in order.
    pub arguments: Vec<ValueId>,
    /// Number of values produced (must match the func's result arity).
    pub results: u32,
}

// ============================================================================
// Aliases
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Alias {
    /// Alias an export out of a core instance. The result populates
    /// the appropriate core index space (funcs, memories, …) — the IR
    /// tracks that via the corresponding `CoreFunc`/etc. entry that
    /// points back at this alias.
    CoreInstanceExport {
        instance: CoreInstanceId,
        kind: CoreExternKind,
        name: String,
    },
    /// Alias an export out of a component-scope instance. Round-tripped
    /// at the section level; the IR does not (yet) model the target
    /// component-instance index space structurally, so the referenced
    /// `instance_index` is stored as its binary index and re-emitted
    /// verbatim.
    InstanceExport {
        kind: ComponentExternKind,
        /// Binary index into the component-instance index space at
        /// the point this alias was defined. NOT an IR ID.
        instance_index: u32,
        name: String,
    },
    /// Outer alias — reference into an enclosing component's index
    /// space. `count` is the number of scopes to climb; `kind` +
    /// `index` name the target within that outer scope.
    Outer {
        kind: OuterAliasKind,
        count: u32,
        index: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OuterAliasKind {
    CoreModule,
    CoreType,
    Type,
    Component,
}

// ============================================================================
// Core funcs
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CoreFunc {
    /// Core function produced by aliasing an export from a core instance.
    Alias(AliasId),
    /// Core function produced by lowering a component function.
    Lower(CanonicalLower),
    /// Core function that constructs a new owned handle to a resource.
    ResourceNew(ComponentTypeId),
    /// Core function that drops a resource handle.
    ResourceDrop(ComponentTypeId),
    /// Core function that returns the underlying i32 rep of a
    /// resource handle.
    ResourceRep(ComponentTypeId),
    /// One of the many "intrinsic" canonical operations —
    /// stream/future/task/thread/waitable/subtask/context/
    /// error-context/backpressure. Each variant maps one-to-one
    /// with a wasmparser `CanonicalFunction` case and a
    /// wasm-encoder `ComponentBuilder` method.
    Canonical(CanonicalOp),
}

/// The full menu of canonical intrinsic operations, mirroring
/// wasmparser's `CanonicalFunction` and wasm-encoder's
/// `ComponentBuilder` methods 1:1. Type indices are captured as
/// `ComponentTypeId` so DCE can walk reachability; canonical
/// options carry the same `CanonicalOption` sum used by Lift/
/// Lower. Core val-types on `ContextGet`/`ContextSet` are
/// `CoreValType` (currently I32 or I64 per the CM spec).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CanonicalOp {
    ThreadSpawnRef(ComponentTypeId),
    ThreadSpawnIndirect {
        func_ty: ComponentTypeId,
        table_index: u32,
    },
    ThreadAvailableParallelism,
    BackpressureInc,
    BackpressureDec,
    TaskReturn {
        result: Option<ComponentValType>,
        options: Vec<CanonicalOption>,
    },
    TaskCancel,
    ContextGet {
        ty: CoreValType,
        slot: u32,
    },
    ContextSet {
        ty: CoreValType,
        slot: u32,
    },
    ThreadYield {
        cancellable: bool,
    },
    SubtaskDrop,
    SubtaskCancel {
        async_: bool,
    },
    StreamNew(ComponentTypeId),
    StreamRead {
        ty: ComponentTypeId,
        options: Vec<CanonicalOption>,
    },
    StreamWrite {
        ty: ComponentTypeId,
        options: Vec<CanonicalOption>,
    },
    StreamCancelRead {
        ty: ComponentTypeId,
        async_: bool,
    },
    StreamCancelWrite {
        ty: ComponentTypeId,
        async_: bool,
    },
    StreamDropReadable(ComponentTypeId),
    StreamDropWritable(ComponentTypeId),
    FutureNew(ComponentTypeId),
    FutureRead {
        ty: ComponentTypeId,
        options: Vec<CanonicalOption>,
    },
    FutureWrite {
        ty: ComponentTypeId,
        options: Vec<CanonicalOption>,
    },
    FutureCancelRead {
        ty: ComponentTypeId,
        async_: bool,
    },
    FutureCancelWrite {
        ty: ComponentTypeId,
        async_: bool,
    },
    FutureDropReadable(ComponentTypeId),
    FutureDropWritable(ComponentTypeId),
    ErrorContextNew {
        options: Vec<CanonicalOption>,
    },
    ErrorContextDebugMessage {
        options: Vec<CanonicalOption>,
    },
    ErrorContextDrop,
    WaitableSetNew,
    WaitableSetWait {
        cancellable: bool,
        memory: u32,
    },
    WaitableSetPoll {
        cancellable: bool,
        memory: u32,
    },
    WaitableSetDrop,
    WaitableJoin,
    ThreadIndex,
    ThreadNewIndirect {
        func_ty: ComponentTypeId,
        table_index: u32,
    },
    ThreadResumeLater,
    ThreadSuspend {
        cancellable: bool,
    },
    ThreadSuspendThenResume {
        cancellable: bool,
    },
    ThreadYieldThenResume {
        cancellable: bool,
    },
    ThreadSuspendThenPromote {
        cancellable: bool,
    },
    ThreadYieldThenPromote {
        cancellable: bool,
    },
}

// ============================================================================
// Component funcs and canonical operations
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ComponentFunc {
    Lift(CanonicalLift),
    Import(ImportId),
    /// Component function produced by an instance-export or outer
    /// alias whose kind is Func. The alias emits itself (via the
    /// aliases arena + section_order); this entry exists so the
    /// reader can track the component-func binary index space
    /// coherently when subsequent canonicals reference the alias-
    /// produced func by index.
    Alias(AliasId),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalLift {
    pub core_func: CoreFuncId,
    pub ty: ComponentTypeId,
    pub options: Vec<CanonicalOption>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalLower {
    pub func: ComponentFuncId,
    pub options: Vec<CanonicalOption>,
}

/// Canonical ABI options. Every option now carries a typed reference
/// into the IR's arenas:
///   * `Memory(AliasId)` — the core-instance-export alias that
///     lifted a memory into the component's core-memory index space.
///   * `Realloc` / `PostReturn` / `Callback` — typed `CoreFuncId`s.
///   * `CoreType(CoreTypeId)` — the entry in `c.core_types`
///     produced by a component-scope core-type section. The reader
///     currently bails on `Payload::CoreTypeSection`, so the arena
///     is empty in practice and no `CanonicalOption::CoreType`
///     survives translation today — closing the reader path lands
///     a fixture that exercises this arm end-to-end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CanonicalOption {
    Utf8,
    Utf16,
    CompactUtf16,
    Memory(AliasId),
    Realloc(CoreFuncId),
    PostReturn(CoreFuncId),
    Async,
    Callback(CoreFuncId),
    CoreType(CoreTypeId),
    Gc,
}

// ============================================================================
// Resources
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Resource {}

// ============================================================================
// Binary type-space walk
// ============================================================================

/// One slot in a component's binary component-type-space, as
/// produced by the reader's section_order.
#[derive(Debug, Clone, Copy)]
pub struct TypeSpaceSlot {
    /// Binary index within the component-type index space.
    pub binary_index: u32,
    /// The IR entity that produced this slot, if any (some
    /// slots may correspond to entries we don't materialize).
    pub source: TypeSpaceSource,
}

#[derive(Debug, Clone, Copy)]
pub enum TypeSpaceSource {
    /// A `SectionItem::ComponentType(id)` — a directly-emitted
    /// type. `id` is the IR arena id in `component_types`.
    ComponentType(ComponentTypeId),
    /// A `SectionItem::Alias(id)` whose kind is `Type` — this
    /// produces a type-space slot via
    /// `ComponentType::AliasSlot(id)` at some other arena
    /// position.
    Alias(AliasId),
    /// A `SectionItem::Import(id)` whose kind is `Type` —
    /// produces `ComponentType::ImportSlot(id)`.
    Import(ImportId),
    /// A `SectionItem::Export(id)` whose kind is `Type` —
    /// produces `ComponentType::ExportSlot(id)`.
    Export(ExportId),
}

/// Walk the component's `section_order` and emit one
/// `TypeSpaceSlot` for every entry that produces a
/// component-type-space binary index — ComponentType,
/// Type-kind Alias, Type-kind Import, or Type-kind Export.
///
/// This is the single source of truth for "which section items
/// produce a type-space slot, and in what order" — passes that
/// need to correlate IR entities with their binary indices
/// should consume this instead of open-coding the walk. Two
/// passes miscounted Type-kind Import/Export previously
/// (fixes in TypeDedupByAlias + CrossComponentDedup); this
/// helper prevents that class of bug.
///
/// Falls back to a bare arena walk when `section_order` is
/// empty — matching the writer's per-arena mode for hand-built
/// IRs.
pub fn walk_type_space_slots(c: &Component) -> Vec<TypeSpaceSlot> {
    let mut out: Vec<TypeSpaceSlot> = Vec::new();
    if c.section_order.is_empty() {
        for (id, _) in c.component_types.iter() {
            out.push(TypeSpaceSlot {
                binary_index: id.index(),
                source: TypeSpaceSource::ComponentType(id),
            });
        }
        return out;
    }
    let mut idx: u32 = 0;
    for item in &c.section_order {
        match *item {
            SectionItem::ComponentType(id) => {
                if c.component_types.get(id).is_some() {
                    out.push(TypeSpaceSlot {
                        binary_index: idx,
                        source: TypeSpaceSource::ComponentType(id),
                    });
                    idx += 1;
                }
            }
            SectionItem::Alias(id) => {
                if let Some(a) = c.aliases.get(id) {
                    if alias_produces_type_slot(a) {
                        out.push(TypeSpaceSlot {
                            binary_index: idx,
                            source: TypeSpaceSource::Alias(id),
                        });
                        idx += 1;
                    }
                }
            }
            SectionItem::Import(id) => {
                if let Some(imp) = c.imports.get(id) {
                    if matches!(imp.type_ref, ComponentTypeRef::Type(_)) {
                        out.push(TypeSpaceSlot {
                            binary_index: idx,
                            source: TypeSpaceSource::Import(id),
                        });
                        idx += 1;
                    }
                }
            }
            SectionItem::Export(id) => {
                if let Some(e) = c.exports.get(id) {
                    if e.kind == ComponentExternKind::Type {
                        out.push(TypeSpaceSlot {
                            binary_index: idx,
                            source: TypeSpaceSource::Export(id),
                        });
                        idx += 1;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn alias_produces_type_slot(a: &Alias) -> bool {
    match a {
        Alias::CoreInstanceExport { .. } => false,
        Alias::InstanceExport { kind, .. } => matches!(kind, ComponentExternKind::Type),
        Alias::Outer { kind, .. } => matches!(kind, OuterAliasKind::Type),
    }
}
