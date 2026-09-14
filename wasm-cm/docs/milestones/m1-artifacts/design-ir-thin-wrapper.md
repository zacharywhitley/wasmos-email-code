# WasmCM Component IR — Thin-Wrapper Design

## 1. Top-level shape

The root IR type is a plain owned struct. It mirrors the section layout of the binary format one-to-one, so the parser is a section-per-field fold and the runtime iterates fields in declaration order.

```rust
// crate: wasmcm-ir  (no_std + alloc)
use alloc::{boxed::Box, collections::BTreeMap, string::String, sync::Arc, vec::Vec};
use wasmparser::{
    ComponentExternalKind, ComponentOuterAliasKind, OuterAliasKind,
    PrimitiveValType, ValType as CoreValType,
};

pub struct Component {
    /// The raw component bytes, retained so BytesRange spans stay valid
    /// for anything that keeps a &[u8] into them (core-module bodies,
    /// custom sections, deferred value payloads).
    pub bytes: Arc<[u8]>,

    pub types:               Vec<TypeDef>,           // section 7
    pub imports:             Vec<Import>,            // section 10
    pub exports:             Vec<Export>,            // section 11
    pub core_modules:        Vec<CoreModule>,        // section 1
    pub core_types:          Vec<CoreTypeDef>,       // section 3
    pub core_instances:      Vec<CoreInstance>,      // section 2
    pub component_instances: Vec<ComponentInstance>, // section 5
    pub components:          Vec<Arc<Component>>,    // section 4 (see §5)
    pub aliases:             Vec<Alias>,             // section 6
    pub canon:               Vec<Canon>,             // section 8
    pub start:               Option<Start>,          // section 9  (deferred)
    pub values:              Vec<ValueDef>,          // section 12 (deferred)
    pub custom:              Vec<CustomSection>,     // section 0
    pub name:                Option<ComponentNames>, // "component-name" custom

    /// Declarations in source order. The runtime replays this to rebuild
    /// the 10 index spaces incrementally; nothing else encodes ordering.
    pub decls: Vec<Decl>,

    /// Owned copy of the validator's resolved type universe for this
    /// component's scope. Inner components carry their own.
    pub type_universe: TypeUniverse,
}

pub enum Decl {
    Type(u32), Import(u32), Export(u32),
    CoreModule(u32), CoreType(u32), CoreInstance(u32),
    Component(u32), ComponentInstance(u32),
    Alias(u32), Canon(u32), Start, Value(u32), Custom(u32),
}
```

`decls` supplies wire order without a per-section ordinal on every element; index-space bookkeeping is a single fold over it.

## 2. Type-system representation

The IR carries two views of every type: a **shape** view (what the wire format said) and an **identity** view (what the validator resolved). Both are cheap because the shape view re-exports wasmparser primitives and the identity view is a `u32` newtype.

```rust
pub enum DefValType {
    Primitive(PrimitiveValType),                    // wasmparser enum
    Record(Box<[RecordField]>),
    Variant(Box<[VariantCase]>),
    List(ValType),
    FixedLengthList(ValType, u32),                  // 🔧 gated
    Tuple(Box<[ValType]>),
    Flags(Box<[String]>),
    Enum(Box<[String]>),
    Option(ValType),
    Result { ok: Option<ValType>, err: Option<ValType> },
    Own(TypeIdx),
    Borrow(TypeIdx),
    Stream(Option<ValType>),                        // 🔀 deferred
    Future(Option<ValType>),                        // 🔀 deferred
    Map(ValType, ValType),                          // 🗺️ deferred
    ErrorContext,                                   // 📝 deferred
}

pub enum ValType { Prim(PrimitiveValType), Ref(TypeIdx) }

pub struct RecordField { pub name: String, pub ty: ValType }
pub struct VariantCase { pub name: String, pub ty: Option<ValType> }

pub enum TypeDef {
    DefVal(DefValType),
    Func(FuncType),
    Component(ComponentType),
    Instance(InstanceType),
    Resource(ResourceType),
}

pub struct ResourceType {
    pub rep: CoreValType,          // reused from wasmparser
    pub dtor: Option<u32>,         // core:funcidx
    /// Generative identity. Two syntactically identical
    /// `(resource (rep i32))` declarations get different ids;
    /// instantiation freshens them.
    pub id: ResourceId,
}

#[derive(Copy, Clone, Eq, PartialEq, Hash)] pub struct TypeIdx(pub u32);
#[derive(Copy, Clone, Eq, PartialEq, Hash)] pub struct ResourceId(pub u64);
```

**Identity across the validator/runtime boundary.** `wasmparser::Validator` hands us `wasmparser::types::Types` keyed by `ComponentTypeId` / `AliasableResourceId`. We copy those ids verbatim into `TypeUniverse` and let the runtime consult it for equivalence:

```rust
pub struct TypeUniverse {
    /// Validator-resolved types, ids preserved as-is.
    pub resolved: BTreeMap<TypeIdx, ResolvedType>,
    /// Structural hash → canonical TypeIdx; used for non-resource equality.
    pub interner: BTreeMap<StructuralHash, TypeIdx>,
    /// Fresh-id allocator for resources introduced by instantiation.
    pub next_resource: ResourceId,
}
```

Non-resource types get intern-based structural equality; resources get generative equality via `ResourceId`; the runtime bumps `next_resource` at every instantiation to satisfy the "fresh id per instantiation" rule.

## 3. Reuse strategy

Reuse anything from wasmparser that (a) carries no lifetime and (b) matches the shape we want at runtime. Everything else is re-authored as an owned mirror.

| wasmparser item | Treatment | Why |
|---|---|---|
| `PrimitiveValType` | **Re-export** | Plain enum, no lifetime, spec-shaped |
| `ComponentExternalKind`, `ComponentOuterAliasKind`, `OuterAliasKind` | **Re-export** | Same |
| `ValType` (core), `RefType`, `HeapType` | **Re-export** as `CoreValType` etc. | Used inside `ResourceType.rep` and `CoreTypeDef` |
| `wasmparser::types::Types` | **Own a copy** in `TypeUniverse` | Keeps validator-side ids as identity primitives |
| `ComponentTypeId`, `AliasableResourceId` | **Re-export** as `TypeIdx` / `ResourceId` | Zero-cost id passthrough |
| `CanonicalOption` | **Convert** to `CanonOpt` | Own the memidx/funcidx aggregates cleanly |
| `ComponentImport<'a>`, `ComponentExport<'a>`, `ComponentDefinedType<'a>` | **Re-author** as owned | Field types like `Box<[(&'a str, _)]>` are the exact anti-pattern the ADR bans |
| `Parser`, `Validator` | **Use, don't wrap** | Front-end only; never appears in IR |

The parser is roughly:

```rust
let mut validator = wasmparser::Validator::new_with_features(FEATURES);
for payload in wasmparser::Parser::new(0).parse_all(&bytes) {
    let payload = payload?;
    validator.payload(&payload)?;
    match payload {
        Payload::ComponentTypeSection(r) => translate_types(r, &mut ir)?,
        // ...
    }
}
ir.type_universe.absorb(validator.types(0).unwrap());
```

`translate_types` does one shape-preserving copy per entry; canon/aliases/imports/exports are re-authored as owned structs whose leaf field types are re-exports where legal. Total translation code is small precisely because the shape enums align with wasmparser's.

## 4. Ownership + lifetimes

**The IR owns everything. No `'a` parameter appears anywhere in `wasmcm_ir`** — a hard constraint from the ADR set.

The `bytes: Arc<[u8]>` field in `Component` is the anchor. It exists so that:

- nested `CoreModule` holds a `BytesRange` (a `(start, len)` into `bytes`) rather than duplicating megabytes of core-module payload;
- the runtime hands a `&[u8]` slice of a core module to whatever core engine adapter it uses without a second allocation.

```rust
pub struct CoreModule { pub body: BytesRange }
pub struct BytesRange { pub start: u32, pub len: u32 }

impl Component {
    pub fn core_module_bytes(&self, m: &CoreModule) -> &[u8] {
        &self.bytes[m.body.start as usize..][..m.body.len as usize]
    }
}
```

Everything else — names, labels, enum tags — is `String` / `Box<[T]>`. Total allocation cost is one `Arc<[u8]>` clone plus O(sections) small boxes; the wire bytes themselves are never copied. Ownership is tree-shaped except for the single non-tree edge introduced by nested components (§5). The crate is `no_std + alloc`; nothing here needs `std`, satisfying the wasm32-unknown-unknown target.

## 5. Nested components

`Vec<Arc<Component>>`, indexed by the component index space.

- **Owned, not borrowed.** Preserves "IR is stable data": an inner `Component` outlives its parent's parse.
- **Arc, not Box.** Outer aliases (`0x02` with `sort = component`) can surface the same inner component at multiple sites; `Arc` shares without deep-cloning the tree. Cost is one atomic on alias resolution.
- **Type universes nest.** Each inner `Component` has its own `TypeUniverse`; outer aliases carry `(scope_depth, TypeIdx)` and resolve by walking up the parent chain during instantiation.

```rust
pub enum Alias {
    InstanceExport     { kind: ComponentExternalKind, instance: u32, name: String },
    CoreInstanceExport { kind: wasmparser::ExternalKind, instance: u32, name: String },
    Outer              { kind: ComponentOuterAliasKind, count: u32, index: u32 },
    CoreOuterType      { count: u32, index: u32 },  // OuterAliasKind::Type
}
```

Trade-off accepted: `Arc` costs one word of overhead per nested component and makes `Component: Send + Sync` intrusive. For Milestone 7's composition graphs this is a feature — identical sub-components appearing under multiple instantiations share memory automatically.

## 6. Deferred features

Every 🪙/🔀/🧵/🧵②/📝/🗺️/🔧 tag from the coverage checklist is parsed *structurally* (byte counts are known, validation proceeds) and stored under an `Unsupported` variant tagged with a `Feature` enum:

```rust
pub enum Canon {
    Lift  { core_func: u32, opts: Vec<CanonOpt>, ty: TypeIdx },
    Lower { func: u32, opts: Vec<CanonOpt> },
    ResourceNew(TypeIdx),
    ResourceDrop(TypeIdx),
    ResourceRep(TypeIdx),
    /// Structurally parsed but not executable in v0.1.
    Unsupported { feature: Feature, raw: DeferredCanon },
}

pub enum Feature {
    Async, Threads, SharedThreads, ErrorContext, Value, Start,
    Map, FixedLengthList,
}

pub enum DeferredCanon {
    TaskReturn { results: ResultList, opts: Vec<CanonOpt> },
    StreamNew(TypeIdx), StreamRead { ty: TypeIdx, opts: Vec<CanonOpt> },
    FutureRead { ty: TypeIdx, opts: Vec<CanonOpt> },
    ThreadSpawnRef { shared: bool, ty: TypeIdx },
    /* ...one per gated canon opcode... */
}
```

Same pattern for `DefValType::{Stream,Future,Map,ErrorContext,FixedLengthList}`, `Start`, and `ValueDef`. The IR is forward-compatible because promoting a deferred construct to executable is filling in a `match` arm, not extending the enum.

Two layers of gating: `wasmparser::WasmFeatures` decides what *parses*; `wasmcm-ir`'s executability check decides what the *runtime* will run. v0.1 sets the runtime strictly tighter than the parser, so we accept (and round-trip) more than we execute. The runtime maps `Feature` → clean `Err(Unsupported { feature })` at first touch.

## 7. Trade-offs of the thin-wrapper bias

**What it saves.** Roughly 60% of the translation code disappears. Every enum re-exported (`PrimitiveValType`, `ComponentExternalKind`, `CoreValType`, `CanonicalOption` leaves) is code we don't write, test, or keep in sync with the spec. `wasmparser::types::Types` gives us canonicalised type ids for free — a full type interner would be a milestone in itself. When the Component Model adds a defvaltype next year, adding it here is one enum variant plus one translate arm.

**What it costs.** wasmparser becomes a compile-time dependency of both the parser and the runtime crate. Strictly read, that crosses the "no engine dependencies in IR" line. We accept it because wasmparser is spec-following, license-clean (Apache-2.0-WITH-LLVM-exception OR Apache-2.0 OR MIT), builds cleanly for `wasm32-unknown-unknown` with `default-features = false, features = ["validate", "component-model", "hash-collections"]`, and the alternative — forking `PrimitiveValType` and friends into WasmCM's namespace — buys zero semantic gain. Serializability is preserved: every reused type is a plain enum/newtype with `#[derive]`-friendly shape.

**Where it breaks down.**

- **Milestone 3 (canonical ABI).** Lift/lower needs a memory layout calculator walking `DefValType`. The shape enum is fine, but resource-typed leaves force resolving `TypeIdx → ResourceType` via the parent `Component`; a `&Component` (or `&TypeUniverse`) has to thread through the ABI walker. Manageable, not free.
- **Milestone 6 (resources).** Generative identity via `ResourceId` is correct, but every op that materialises a resource type across an *instantiation boundary* runs `TypeUniverse::instantiate()` to freshen ids. A fully interned type graph from day one would be cheaper. Bet: instantiation is rare relative to type reads, so lazy freshening wins.
- **Milestone 7 (nested composition).** `Arc<Component>` sharing is correct for identical sub-components but forces the outer-alias resolver to carry a parent-chain reference (`&[&Component]` or an explicit stack). A flatter design (single flat type table with scope-scoped ids) would sidestep this at the cost of more up-front work; the thin-wrapper design deliberately defers that work to the composition milestone, where the shape will be better understood.

Net position: this IR is deliberately close to wasmparser's shape at the boundary and diverges only where the ADRs force it (lifetimes eliminated, engine independence preserved via the re-export/re-author split, generative resources given explicit ids). It is the smallest IR that satisfies the constraints, and it will need surgical additions — not rewrites — at Milestones 3, 6, and 7.