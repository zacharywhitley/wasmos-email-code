# WasmCM Component IR — Owned, Engine-Independent Design

## 1. Top-level shape

The root `Component` is a fully owned tree. No lifetimes, no `&[u8]` into the source, no wasmparser types on the surface. Every cross-reference is a typed index into a sibling vector so the whole graph is trivially serializable and cheap to walk.

```rust
pub struct Component {
    pub types:              Vec<TypeDef>,             // §7 entries
    pub imports:            Vec<Import>,              // §10
    pub exports:            Vec<Export>,              // §11
    pub core_modules:       Vec<CoreModule>,          // §1 (raw bytes, re-parsed on demand)
    pub core_instances:     Vec<CoreInstance>,        // §2
    pub components:         Vec<Arc<Component>>,      // §4 nested — see §5 below
    pub component_instances:Vec<ComponentInstance>,   // §5
    pub aliases:            Vec<Alias>,               // §6
    pub canon:              Vec<Canonical>,           // §8
    pub start:              Option<Start>,            // §9 (deferred)
    pub values:             Vec<ValueDef>,            // §12 (deferred)
    pub names:              Option<NameSection>,      // "component-name" custom
    pub features_used:      FeatureSet,               // deferred-feature ledger, see §6
    pub index_spaces:       IndexSpaces,              // finalised sort→count maps
}

// Typed indices — one per index space. Never a bare u32 on the surface.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct TypeIdx(pub u32);
pub struct FuncIdx(pub u32);        pub struct ValueIdx(pub u32);
pub struct ComponentIdx(pub u32);   pub struct InstanceIdx(pub u32);
pub struct CoreModuleIdx(pub u32);  pub struct CoreInstanceIdx(pub u32);
pub struct CoreTypeIdx(pub u32);    pub struct CoreFuncIdx(pub u32);
pub struct CoreMemIdx(pub u32);     pub struct CoreTableIdx(pub u32);

pub struct Import { pub name: ExternName, pub ty: ExternType }
pub struct Export { pub name: ExternName, pub target: SortIdx, pub ascribed: Option<ExternType> }

pub enum SortIdx {
    CoreFunc(CoreFuncIdx), CoreTable(CoreTableIdx), CoreMem(CoreMemIdx),
    CoreGlobal(u32), CoreTag(u32), CoreType(CoreTypeIdx),
    CoreModule(CoreModuleIdx), CoreInstance(CoreInstanceIdx),
    Func(FuncIdx), Value(ValueIdx), Type(TypeIdx),
    Component(ComponentIdx), Instance(InstanceIdx),
}

pub struct CoreModule { pub bytes: Arc<[u8]> } // opaque; core decode is a separate layer
```

`IndexSpaces` is just the concluding counts for every one of the ten sort spaces the decoder maintained — validated invariants a runtime can rely on without recomputing.

## 2. Type-system representation

`TypeDef` is the sum of the five `deftype` families. `ValType` is either a primitive or a `TypeIdx` reference; `DefValType` mirrors the binary format's 15-way choice with owned children.

```rust
pub enum TypeDef {
    Defined(DefValType),
    Func(FuncType),
    Component(ComponentTypeBody),
    Instance(InstanceTypeBody),
    Resource(ResourceType),
}

pub enum ValType { Prim(PrimValType), Ref(TypeIdx) }

pub enum PrimValType {
    Bool, S8, U8, S16, U16, S32, U32, S64, U64, F32, F64, Char, String,
    ErrorContext, // deferred; parser accepts, runtime rejects
}

pub enum DefValType {
    Prim(PrimValType),
    Record(Box<[RecordField]>),
    Variant(Box<[VariantCase]>),
    List(Box<ValType>),
    FixedLengthList { elem: Box<ValType>, len: u32 },
    Tuple(Box<[ValType]>),
    Flags(Box<[Box<str>]>),
    Enum(Box<[Box<str>]>),
    Option(Box<ValType>),
    Result { ok: Option<Box<ValType>>, err: Option<Box<ValType>> },
    Own(TypeIdx),                       // TypeIdx must resolve to Resource
    Borrow(TypeIdx),                    //   "
    Stream(Option<Box<ValType>>),       // deferred
    Future(Option<Box<ValType>>),       // deferred
    Map { key: Box<ValType>, val: Box<ValType> }, // deferred
}

pub struct RecordField { pub name: Box<str>, pub ty: ValType }
pub struct VariantCase { pub name: Box<str>, pub ty: Option<ValType> }

pub struct FuncType {
    pub params: Box<[(Box<str>, ValType)]>,
    pub result: Option<ValType>,        // single-result post-Preview-2
}

pub struct ResourceType {
    pub rep: CoreValType,               // i32/i64/etc.
    pub dtor: Option<CoreFuncIdx>,
    // NB: no identity field here. See below.
}
```

**Resource identity.** Structural equality applies to every non-resource `DefValType` — two `record { x:u32, y:u32 }` written in different components are the same type. Resources are *generative*: identity is created at instantiation, not definition. The IR therefore stores only the resource's **definition** (rep + dtor). Identity is a runtime concept represented by a `ResourceHandleType`:

```rust
#[derive(Copy, Clone, Eq, PartialEq, Hash)]
pub struct ResourceId(pub u64);   // minted by the runtime, never by the parser

pub struct ResourceHandleType {   // runtime type descriptor, not IR
    pub id: ResourceId,
    pub def: TypeIdx,             // back-reference into originating Component
    pub owning_instance: InstanceIdx,
}
```

The parser's job ends at `TypeDef::Resource(ResourceType {..})`. Every fresh `component.instantiate` mints a new `ResourceId` for each resource type the instantiated component defines. This gives us a clean split: **IR is structural and hashable; runtime type identity lives in the runtime.**

Preserving identity across the validator/runtime boundary is done by keeping `TypeIdx` stable — the parser's index is the same one the runtime dereferences. There is no re-numbering pass and no "type interner" that would break identity.

## 3. Reuse strategy

wasmparser is used **strictly as a parse-event source under `#[cfg(feature = "wasmparser-frontend")]`**. Nothing from wasmparser appears in a public IR type, and no `'a` lifetime propagates past the decoder function boundary. Concretely:

* **Embedded directly:** *none.* Not `ComponentDefinedType<'a>`, not `component_types::ComponentType`. The survey's yellow verdict on IR fit is decisive — those types are shaped for a validator, not a runtime.
* **Converted (one-shot in the decoder):** `wasmparser::Payload<'a>` → our sums; `ComponentDefinedType<'a>` → `DefValType`; `ComponentImport<'a>` → `Import`; `CanonicalFunction` → `Canonical`; `ComponentExternName<'a>` → `ExternName` (owned `Box<str>`). All strings are copied out of the source at translation time.
* **Re-authored from scratch:** `ExternName` (attributed-name form needs semver + interface-name structure the runtime cares about), `NameSection`, `FeatureSet`, all typed indices, `SortIdx`. `CoreModule` intentionally keeps opaque bytes — core-module decoding is a separate crate and doesn't leak into the component IR.

The decoder is a state machine that runs `wasmparser::Parser` in the `Chunk::Parsed` loop and emits `TypeDef`, `Import`, `Canonical`, … as it goes. Validation is delegated to `wasmparser::Validator` running in lockstep so we don't reimplement the type-checking rules; the IR only stores things the validator already accepted.

## 4. Ownership + lifetimes

The IR owns everything. There is no `'a` on any public type. Choices:

* **Strings:** `Box<str>` (not `String`) — no capacity overhead, immutable, `Arc`-safe. Interning is deferred; a future `Component::intern()` pass can dedupe without touching the wire format.
* **Variable-length children:** `Box<[T]>` (not `Vec<T>`) — one word smaller, immutable, hashes/eqs cheaply. Growth is a parse-time concern only.
* **Bytes:** `Arc<[u8]>` for embedded core modules only. Everything else is decoded eagerly.
* **Cross-component sharing:** `Arc<Component>` for nested components (see §5). Not `Rc` — the runtime should be `Send`.
* **No arenas.** Arenas would tie the IR back to a lifetime (`&'arena TypeDef`) and force allocator threading through every host-call boundary. `Box<[..]>` plus `Vec` is enough; profiling can later replace hot leaves with an `Arc<[TypeDef]>` shared pool without changing the public shape.

The whole graph is `Send + Sync + 'static`. It compiles under `#![no_std]` with only `alloc` (`Box`, `Vec`, `Arc`, `str`), matching the wasm32-unknown-unknown constraint.

## 5. Nested components

`Vec<Arc<Component>>`. Chosen because:

* **Recursive `Component` inside `Component` is legal only through an indirection** — Rust needs it. `Arc` beats `Box` because nested components frequently get instantiated more than once (composition graphs, virtualization), and cheap clones matter when the runtime materializes instance snapshots.
* **Indexed, not inline.** `ComponentInstance::instantiate` refers to a `ComponentIdx`, not an inline body. That preserves the on-wire ordering and makes outer-alias resolution a straight index walk against the enclosing scope stack.
* **Trade-off accepted:** `Arc` adds an atomic bump per share; irrelevant next to actual instantiation cost.
* **Trade-off rejected:** interning identical nested components. Two textually-identical sub-components are semantically distinct (fresh resource identities on instantiation); dedup would silently unify them.

Outer aliases (`ct:u32 idx:u32`) resolve during decoding against a `Vec<&mut Component>` scope stack; the resulting `Alias::Outer { target: SortIdx }` records the *resolved* target, not the raw `(ct, idx)` — the runtime never re-walks scopes.

## 6. Deferred features

Every deferred construct is **representable** in the IR so v0.1 can round-trip a component that mentions it while still refusing to execute it. Two mechanisms:

```rust
#[derive(Default, Copy, Clone, Debug)]
pub struct FeatureSet {
    pub async_: bool,           // 🔀 stream/future/task/subtask/waitable/context/backpressure
    pub threads: bool,          // 🧵
    pub shared_threads: bool,   // 🧵②
    pub error_context: bool,    // 📝
    pub map_type: bool,         // 🗺️
    pub fixed_length_list: bool,// 🔧 (structurally accepted; runtime-gated)
    pub values: bool,           // 🪙 value section / start
}

pub enum Canonical {
    Lift  { core_func: CoreFuncIdx, opts: CanonOpts, ty: TypeIdx },
    Lower { func: FuncIdx, opts: CanonOpts },
    ResourceNew(TypeIdx), ResourceDrop(TypeIdx), ResourceRep(TypeIdx),
    Deferred(DeferredCanon),    // 47-variant discriminant preserved verbatim
}

pub struct DeferredCanon {
    pub kind: DeferredCanonKind, // enum of every 🔀/🧵/📝 tag
    pub raw:  Box<[u8]>,         // payload bytes, so we can round-trip
    pub feature: Feature,
}
```

The parser sets the appropriate `FeatureSet` bit and records the construct as `Deferred*`. The runtime's dispatch layer matches only the enabled cases and calls `Err(Unsupported(feature))` on `Deferred*`. This gives us: clean errors, byte-exact round-trip, and zero forward-compat churn when a feature turns on — we replace the `Deferred*` arm with a real one, remove the flag, and existing IR still decodes.

## 7. Trade-offs specific to the own-types bias

**Cost.**
* **Translation pass.** Every parse produces an eager copy. String-heavy imports (WASI has hundreds of interface names) allocate on the order of `imports_count × avg_name_len`. Measured against wasmparser's zero-copy path this is real, on the order of a few hundred µs per MB of component. Amortized across the runtime's lifetime, negligible.
* **Duplication of vocabulary.** `DefValType`, `FuncType`, `ExternType` are our second copies of shapes wasmparser already models. Any spec addition requires touching both surfaces. The `Deferred*` escape hatch keeps this cost bounded to *actually-supported* features.
* **No structural sharing with the validator.** We can't hand a `TypeIdx` back to `wasmparser::Validator` and get its opinion in one call; we track validation results out-of-band during the parse loop.

**Savings.**
* **No lifetime infection.** `Component: 'static` — resource tables, call frames, host closures, RPC serialisers all compose without a `'wasm` parameter. This is the single biggest structural win and it is why wasmtime made the same choice.
* **Serializable by construction.** No borrows, no arenas, no engine handles. `serde` derives drop in when we want them; a bincode snapshot of a compiled component is a byte-copy.
* **Engine-independent.** Swapping wasmparser for another decoder (or hand-rolled) is a decoder-crate change; nothing above the IR moves.
* **`no_std + alloc` clean.** No `std::io`, no `HashMap`; ready for the eventual `wasm32-unknown-unknown` self-host.

**Where this breaks down.**
* **Milestone 3 (canonical ABI).** Lift/lower needs fast structural walks over `DefValType`. `Box<[..]>` chains are cache-cold; a hot ABI will want a flattened `TypeDef` layout table computed *once* per component and stored beside `types`. Design-compatible: add `pub layouts: Vec<AbiLayout>` alongside; the enum shape doesn't change.
* **Milestone 6 (resources).** `ResourceId` generativity crosses the IR/runtime seam cleanly, but *borrow scoping* (borrow handles that must not outlive a call) needs a per-call table the IR can't express. Expect a `RuntimeResourceEnv` sibling struct — not an IR change, but a real chunk of new code the own-types design does not save us from.
* **Milestone 7 (nested composition).** `Arc<Component>` gives cheap sharing of *definitions*, but composition (`wac`-style) produces graphs where sub-components import from each other. Our `Alias::Outer` pre-resolves against the parse-time scope stack; composed graphs will need a second pass that rewrites indices when sub-components are re-parented. Manageable, but the first place the "IR is immutable after parse" property gets uncomfortable — plan for a `ComponentBuilder` shadow type at that milestone rather than mutating `Component` in place.