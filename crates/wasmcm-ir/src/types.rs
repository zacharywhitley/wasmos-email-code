//! Value / func / component / instance / resource type representations.
//!
//! Mirrors the five `deftype` families from
//! `docs/milestones/m1-artifacts/research-cm-binary.md` (Type Section /
//! `deftype`). Every child is fully owned — `Box<[..]>` for
//! variable-length children, `Box<ValType>` for recursive spines,
//! [`crate::StringId`] for interned label vocabulary.
//!
//! Deferred value-type variants (`Stream`, `Future`, `Map`,
//! `FixedLengthList`, `ErrorContext`) live in this module too so the
//! decoder never faults on a wire tag it structurally understands; the
//! feature is flagged in [`crate::FeatureSet`] at the component level
//! and the runtime rejects it at first touch.

use alloc::boxed::Box;

use crate::index::{CoreFuncIdx, CoreTypeIdx, TypeIdx, ValueIdx};
use crate::resource::ResourceId;
use crate::string_table::StringId;

/// A core-level type body.
///
/// The Component Model's core-type space (`core:deftype`) can carry
/// either a `core:type` (rec-group of `core:subtype`s — functype /
/// arraytype / structtype / conttype) or a full `core:moduletype`
/// declaration list. For M1 we model only the func case verbatim
/// (the shape actually used by canon lifts/lowers and by the
/// `absorb_core_type` finding-#6 fix); every other core-type body
/// is captured as [`CoreType::Other`] so a corpus that carries one
/// still parses without loss of index-space accounting.
///
/// Sharing note: both top-level `Payload::CoreTypeSection` entries
/// (see [`crate::Component::core_types`]) and inner
/// `ComponentTypeDeclaration::CoreType` / `InstanceTypeDeclaration::CoreType`
/// bodies (see [`ComponentTypeDecl::CoreType`] /
/// [`InstanceTypeDecl::CoreType`]) use this single shape — the wire
/// grammar is the same and having one representation lets a downstream
/// consumer compare inline coretypes against top-level ones.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum CoreType {
    /// A `functype` — the only executable core-type form the runtime
    /// currently reasons about (used as the type of a core-module
    /// import/export and as the target of a canon lift/lower).
    Func {
        /// Parameter types in declaration order.
        params: Box<[CoreValType]>,
        /// Result types in declaration order.
        results: Box<[CoreValType]>,
    },
    /// A core-type body the M1 IR does not model in detail — module
    /// types (`0x50`), array/struct/cont rec-group entries, and any
    /// future non-func core deftype. The wire is still accepted (the
    /// parser advances past it and the coretype index space grows by
    /// one) so that a component whose *executable* subgraph is
    /// unaffected still parses; downstream code that needs the actual
    /// module-type body can re-walk the raw bytes.
    Other,
}

/// Core value type — the small primitive set core Wasm cares about.
///
/// Used as the `rep` of a resource, and (later) in core func
/// signatures. Kept narrow and internal; if we ever need Wasm-GC
/// reference types we grow this enum.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum CoreValType {
    /// 32-bit integer.
    I32,
    /// 64-bit integer.
    I64,
    /// 32-bit float.
    F32,
    /// 64-bit float.
    F64,
    /// 128-bit SIMD vector.
    V128,
    /// Typed function reference (opaque here — core-module concern).
    FuncRef,
    /// Host reference.
    ExternRef,
}

/// A component-model primitive value type (`primvaltype` on the wire).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum PrimValType {
    /// `bool`
    Bool,
    /// `s8`
    S8,
    /// `u8`
    U8,
    /// `s16`
    S16,
    /// `u16`
    U16,
    /// `s32`
    S32,
    /// `u32`
    U32,
    /// `s64`
    S64,
    /// `u64`
    U64,
    /// `f32`
    F32,
    /// `f64`
    F64,
    /// `char` (Unicode scalar value).
    Char,
    /// `string`.
    String,
    /// `error-context` — deferred; parser accepts, runtime rejects. 📝
    ErrorContext,
}

/// A value type — either a primitive or a `typeidx` reference.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum ValType {
    /// One of the built-in primitives.
    Prim(PrimValType),
    /// A reference to a component-level `type` entry.
    Ref(TypeIdx),
}

/// A single record field.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct RecordField {
    /// Interned field label.
    pub name: StringId,
    /// Field type.
    pub ty: ValType,
}

/// A single variant case.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct VariantCase {
    /// Interned case label.
    pub name: StringId,
    /// Optional payload type.
    pub ty: Option<ValType>,
    /// Refines-index reserved for a future `case (refines i)` immediate;
    /// none is emitted by the current wire format so this stays
    /// `None` for now.
    pub refines: Option<u32>,
}

/// The 15-way choice from `defvaltype` (Binary.md → Type Definitions).
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum DefValType {
    /// A primitive value type.
    Prim(PrimValType),
    /// `record { field* }`. Must be non-empty per validator.
    Record(Box<[RecordField]>),
    /// `variant { case* }`. Must be non-empty per validator.
    Variant(Box<[VariantCase]>),
    /// `list<T>`.
    List(Box<ValType>),
    /// `tuple { T* }`.
    Tuple(Box<[ValType]>),
    /// `flags` — 1..=32 labels.
    Flags(Box<[StringId]>),
    /// `enum { label* }` — despecializes to a variant with no payloads.
    Enum(Box<[StringId]>),
    /// `option<T>` — despecializes to `variant { none, some(T) }`.
    Option(Box<ValType>),
    /// `result<T, E>` — despecializes to `variant`.
    Result {
        /// Type of the `ok` case, if present.
        ok: Option<Box<ValType>>,
        /// Type of the `err` case, if present.
        err: Option<Box<ValType>>,
    },
    /// `own<T>` — `TypeIdx` must resolve to a resource (defined or
    /// abstract-imported).
    Own(TypeIdx),
    /// `borrow<T>` — `TypeIdx` must resolve to a resource.
    Borrow(TypeIdx),

    // --- Deferred variants — structurally accepted, runtime-rejected.
    /// `stream<T?>` 🔀 — deferred.
    Stream(Option<Box<ValType>>),
    /// `future<T?>` 🔀 — deferred.
    Future(Option<Box<ValType>>),
    /// `map<K, V>` 🗺️ — deferred.
    Map {
        /// Key type.
        key: Box<ValType>,
        /// Value type.
        val: Box<ValType>,
    },
    /// `list<T, N>` 🔧 — fixed-length list; deferred (structurally
    /// accepted).
    FixedLengthList {
        /// Element type.
        elem: Box<ValType>,
        /// Length; validator requires `> 0`.
        len: u32,
    },
    /// `error-context` used in `defvaltype` position 📝 — deferred.
    ErrorContext,
}

/// A component-level func type.
///
/// `params` uses [`StringId`] for parameter labels so name-based
/// equality is cheap. `result` covers the single-result form; the async
/// variant reserves shape via [`Self::is_async`] but is
/// validator-rejected in v0.1.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct FuncType {
    /// Parameter list (label + type), in declaration order.
    pub params: Box<[(StringId, ValType)]>,
    /// Optional single result (post-Preview-2 shape).
    pub result: Option<ValType>,
    /// Async funcs (🔀) — deferred; default `false`.
    pub is_async: bool,
}

/// A `type (sub resource)` bound as it appears in
/// `importdecl` / `exportdecl` externdesc, or in the extern-type of a
/// component / instance type body.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum TypeBound {
    /// `type (eq T)` — structural equality against `T`.
    Eq(TypeIdx),
    /// `type (sub resource)` — abstract resource type.
    SubResource,
}

/// A concrete component-level resource type declaration, plus its
/// scoped identity.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct DefinedResource {
    /// Scoped identity minted at decode time. See
    /// [`crate::resource::ResourceId`].
    pub id: ResourceId,
    /// The representation type the guest uses for this resource.
    pub rep: CoreValType,
    /// Optional destructor. Per the CM spec (`resourcetype = valtype
    /// core:funcidx?`) this is a **core** `funcidx` — the destructor
    /// lives in the local core module's function index space and is
    /// invoked with the resource's `rep` when the handle is dropped.
    pub dtor: Option<CoreFuncIdx>,
}

/// A resource type — concrete (declared here) or abstract (imported).
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum ResourceType {
    /// Declared in this component.
    Defined(DefinedResource),
    /// Imported via `(import "..." (type (sub resource)))`; carries the
    /// bound so `own<T>`/`borrow<T>` validation accepts either flavor.
    Imported(TypeBound),
}

/// A declaration line inside a `componenttype` body.
///
/// Content matches the wire `componentdecl` grammar
/// (`0x03 importdecl` OR any `instancedecl`). Concrete import / export
/// / alias / core-type entries live in [`ComponentTypeBody`].
///
/// `PartialEq` / `Eq` / `Hash` are deliberately not derived — the
/// [`Self::Type`] variant carries a [`TypeDef`] body and equality on
/// `TypeDef` is not derived (see the note on that enum). Compare via
/// [`crate::eq::structural_eq`] on the enclosing [`TypeDef::Component`]
/// instead.
#[derive(Clone, Debug)]
pub enum ComponentTypeDecl {
    /// A `coretype` declaration carrying its inline body.
    ///
    /// Boxed so this enum stays small (the [`CoreType::Func`] variant
    /// owns two `Box<[CoreValType]>`s). Prior versions of the IR
    /// stored a sentinel [`CoreTypeIdx`] here — that lost the actual
    /// body and made every inline `coretype` compare equal to every
    /// other. Finding #1 of the M1 parser review.
    CoreType(Box<CoreType>),
    /// A `type` declaration carrying its inline body.
    ///
    /// Boxed to break the recursion (`TypeDef` transitively contains
    /// `ComponentTypeDecl`). Prior versions stored a sentinel
    /// [`TypeIdx`] — same finding as `CoreType` above.
    Type(Box<TypeDef>),
    /// An `import` declaration in the enclosing component type.
    Import {
        /// Interned name.
        name: StringId,
        /// Extern type of the imported item.
        ty: ComponentTypeExtern,
    },
    /// An `export` declaration in the enclosing component type.
    Export {
        /// Interned name.
        name: StringId,
        /// Extern type of the exported item.
        ty: ComponentTypeExtern,
    },
    /// An `alias` declaration inside the enclosing component type.
    /// Kept symbolic — resolution against the parent scope stack
    /// happens at instantiation time, not here.
    Alias(crate::alias::Alias),
}

/// A declaration line inside an `instancetype` body.
///
/// Matches the wire `instancedecl` grammar (`0x00 core:type`,
/// `0x01 type`, `0x02 alias`, `0x04 exportdecl`).
///
/// `PartialEq` / `Eq` / `Hash` are deliberately not derived for the
/// same reason as [`ComponentTypeDecl`].
#[derive(Clone, Debug)]
pub enum InstanceTypeDecl {
    /// A `coretype` declaration carrying its inline body.
    CoreType(Box<CoreType>),
    /// A `type` declaration carrying its inline body.
    Type(Box<TypeDef>),
    /// An `alias` declaration.
    Alias(crate::alias::Alias),
    /// An `export` declaration.
    Export {
        /// Interned name.
        name: StringId,
        /// Extern type of the exported item.
        ty: ComponentTypeExtern,
    },
}

/// Extern types as they appear inside a `componenttype` or
/// `instancetype` body, or in an import/export externdesc.
///
/// Duplicates the top-level [`crate::imports::ExternType`] on purpose —
/// they live in different scopes and the wire format encodes them at
/// separate offsets, so keeping the two representations distinct
/// prevents accidental cross-referencing.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum ComponentTypeExtern {
    /// Core module type.
    CoreModule(CoreTypeIdx),
    /// Component func type.
    Func(TypeIdx),
    /// Value bound (🪙 — deferred).
    Value(ValueBound),
    /// Type bound (`eq` or `sub resource`).
    Type(TypeBound),
    /// Component type.
    Component(TypeIdx),
    /// Instance type.
    Instance(TypeIdx),
}

/// A value bound (🪙) — deferred.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum ValueBound {
    /// `eq V` — same value as an existing value in scope.
    Eq(ValueIdx),
    /// `T` — of the given type.
    Type(ValType),
}

/// Body of a `componenttype` deftype variant.
///
/// `PartialEq` / `Eq` / `Hash` are not derived because the underlying
/// [`ComponentTypeDecl`]s carry [`TypeDef`] bodies whose equality is
/// generative-resource-aware and must go through
/// [`crate::eq::structural_eq`].
#[derive(Clone, Debug)]
pub struct ComponentTypeBody {
    /// Component-type declarations in wire order.
    pub decls: Box<[ComponentTypeDecl]>,
}

/// Body of an `instancetype` deftype variant.
///
/// See [`ComponentTypeBody`] for the equality caveat.
#[derive(Clone, Debug)]
pub struct InstanceTypeBody {
    /// Instance-type declarations in wire order.
    pub decls: Box<[InstanceTypeDecl]>,
}

/// The five `deftype` families that populate `Component::types`.
///
/// `PartialEq` is deliberately *not* derived — resource generativity
/// means byte-identical `Resource { .. }` bodies from different scopes
/// are distinct types, but derived `PartialEq` would silently return
/// `true`. Every equality call site MUST use
/// [`crate::eq::structural_eq`] (structural equality with resource
/// avoidance) or [`crate::eq::resource_eq`] (identity check on
/// `ResourceType::Defined`), which encode the correct rule.
#[derive(Clone, Debug)]
pub enum TypeDef {
    /// A `defvaltype` entry.
    Defined(DefValType),
    /// A `functype` entry.
    Func(FuncType),
    /// A `componenttype` entry.
    Component(ComponentTypeBody),
    /// An `instancetype` entry.
    Instance(InstanceTypeBody),
    /// A `resourcetype` entry (concrete or imported-abstract).
    Resource(ResourceType),
}
