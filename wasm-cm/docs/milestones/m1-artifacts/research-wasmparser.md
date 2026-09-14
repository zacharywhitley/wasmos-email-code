# wasmparser Evaluation for WasmCM Milestone 1

Evaluated against **wasmparser v0.254.0** (published 2026-07-20), sourced from [docs.rs/wasmparser/0.254.0](https://docs.rs/wasmparser/0.254.0/wasmparser/) and [bytecodealliance/wasm-tools @ main, `crates/wasmparser`](https://github.com/bytecodealliance/wasm-tools/tree/main/crates/wasmparser). Workspace pins `edition = "2024"`, `rust-version = "1.85.0"`, `license = "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"`.

## 1. Component-Model coverage

The 11 component-related `Payload` variants are all present under the `component-model` feature: `Payload::{ModuleSection, InstanceSection, CoreTypeSection, ComponentSection, ComponentInstanceSection, ComponentAliasSection, ComponentTypeSection, ComponentCanonicalSection, ComponentStartSection, ComponentImportSection, ComponentExportSection}` (see `wasmparser::Payload`). Each has a matching reader alias — `wasmparser::ComponentTypeSectionReader`, `ComponentCanonicalSectionReader`, `ComponentAliasSectionReader`, `ComponentInstanceSectionReader`, `CoreTypeSectionReader`, `InstanceSectionReader`, `ComponentImportSectionReader`, `ComponentExportSectionReader`, plus `ComponentNameSectionReader` for the custom name section.

- **Nested components / core-module extraction**: `Payload::ModuleSection` (core-module) and `Payload::ComponentSection` (nested component). Both emit a nested parser range.
- **Core-instance vs component-instance**: `wasmparser::Instance` (with `InstantiationArgKind`) and `wasmparser::ComponentInstance` (with `ComponentInstantiationArg`) — distinct enums, both covered.
- **Aliases (all three flavors)**: `wasmparser::ComponentAlias::{InstanceExport, CoreInstanceExport, Outer}`, with kinds `ComponentExternalKind`, `ComponentOuterAliasKind`, and `OuterAliasKind` for core-outer.
- **Canon**: `wasmparser::CanonicalFunction` has 47 variants covering `Lift`, `Lower`, `ResourceNew`, `ResourceDrop`, `ResourceRep`, and the entire Component Model async suite — `BackpressureInc/Dec`, `TaskReturn`, `TaskCancel`, `ContextGet/Set`, `WaitableSetNew/Wait/Poll/Drop`, `WaitableJoin`, `SubtaskDrop/Cancel`, `StreamNew/Read/Write/CancelRead/CancelWrite/DropReadable/DropWritable`, `FutureNew/Read/Write/CancelRead/CancelWrite/DropReadable/DropWritable`, `ErrorContextNew/DebugMessage/Drop`, plus the threading built-ins (`ThreadSpawnRef`, `ThreadSpawnIndirect`, `ThreadIndex`, `ThreadAvailableParallelism`, suspend/yield/resume family). Options are `wasmparser::CanonicalOption`.
- **Start**: `wasmparser::ComponentStartFunction`.
- **Imports / exports / externname**: `wasmparser::ComponentImport`, `ComponentExport`, `ComponentExternName`, `TypeBounds`.
- **Custom sections**: `Payload::CustomSection` + `ComponentNameSectionReader`.
- **Resource types**: `ComponentType::Resource { rep: ValType, dtor: Option<u32> }`, `ComponentDefinedType::Own(u32)`, `ComponentDefinedType::Borrow(u32)`.
- **Every defvaltype**: `ComponentDefinedType` has all 15 variants — `Primitive, Record, Variant, List, Map, FixedLengthList, Tuple, Flags, Enum, Option, Result{ok,err}, Own, Borrow, Future, Stream`.

**Missing**: nothing material for the sync MVP; the async surface is already there ahead of most runtimes. `Map` and `FixedLengthList` are present even though not yet stable in the spec.

## 2. Parsing API shape

**Push-style event stream, pull-driven, zero-copy.** `wasmparser::Parser::parse(&self, data, eof) -> Result<Chunk<'_>>` returns `Chunk::NeedMoreData(u64)` or `Chunk::Parsed { consumed, payload: Payload<'_> }`. It is fully streaming — you drive it with whatever bytes you have and re-enter when more arrive. `Parser::parse_all(bytes)` is the in-memory convenience that yields an `Iterator<Item = Result<Payload<'_>>>`.

Every parsed `Payload<'a>` and every reader (`BinaryReader<'a>`, `ComponentTypeSectionReader<'a>`, …) borrows directly from the input buffer via the `'a` lifetime — strings, byte ranges, and type slices are views, not copies. Allocation happens only where the format forces it: `Box<[..]>` inside `ComponentDefinedType::{Record, Variant, Tuple, Flags, Enum}` and `ComponentType::{Component, Instance}` (variable-length children). Section headers and instruction bodies are pure borrows.

## 3. Validation

Yes — `wasmparser::Validator` is a first-class validator that covers the full Component Model when both `validate` and `component-model` features are on (both default). Typical usage:

```rust
let mut v = wasmparser::Validator::new();
let types: wasmparser::types::Types = v.validate_all(&bytes)?;   // one-shot
```

or incrementally alongside a `Parser`, calling `Validator::payload(&payload)` per event. Per-section entry points exist: `Validator::component_section`, `component_import_section`, `component_export_section`, `component_alias_section`, `component_canonical_section`, `component_instance_section`, `component_type_section`, `component_start_section`, plus core equivalents. `WasmFeatures` gates proposals (`component-model`, `component-model-async`, `component-model-nested-names`, …). Post-validation, `wasmparser::types::Types` gives owned, id-keyed access to every type the validator resolved.

Feature-completeness: the sync MVP is fully covered and has been for many releases; async built-ins are validated behind `component-model-async` and evolve with the proposal.

## 4. `no_std` viability

`std` is a default feature but is **not required**: `default = ['std', 'validate', 'serde', 'features', 'component-model', 'hash-collections', 'simd']`. Setting `default-features = false` and re-enabling `["validate", "component-model", "hash-collections"]` gives a pure `core + alloc` build. The `std` feature only forwards to `indexmap?/std`; the crate itself uses `alloc` (`Box`, `Vec`, `String`) rather than `std::collections` or `std::io`. `prefer-btree-collections` swaps `hashbrown`/`indexmap` for BTree if you want to drop the hash deps entirely. Verified locally.

## 5. Dependency footprint and `wasm32-unknown-unknown`

`cargo tree` for default features (14 crates):

```
wasmparser 0.254.0
├── bitflags 2.13.1
├── hashbrown 0.17.1 → foldhash 0.2.0, serde_core 1.0.229
├── indexmap 2.14.0 → equivalent 1.0.2, hashbrown 0.17.1, serde_core 1.0.229
├── semver 1.0.28
└── serde 1.0.229 → serde_core 1.0.229 (+ serde_derive → syn → unicode-ident at build)
```

With `default-features = false, features = ["validate","component-model","hash-collections"]` this collapses to **6 crates**: `bitflags`, `hashbrown`, `foldhash`, `indexmap`, `equivalent`, `semver`. All pure Rust with no C, no `libc`, no `std::io`, no filesystem or thread syscalls. Both configurations build clean for `wasm32-unknown-unknown` under stable Rust — I confirmed this locally with the current toolchain. Nothing in the transitive graph blocks compilation to the guest target.

## 6. License

`Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` — triple-licensed. Compatible with WasmCM regardless of which license you pick downstream.

## 7. Type shape suitability for IR embedding

Two families of types exist and they behave very differently:

- **Parser-side (borrowed):** `Payload<'a>`, `ComponentType<'a>`, `ComponentDefinedType<'a>` (Record fields are `Box<[(&'a str, ComponentValType)]>`, Flags/Enum are `Box<[&'a str]>`), `ComponentFuncType<'a>`, `ComponentImport<'a>`, `ComponentExport<'a>`, `InstanceTypeDeclaration<'a>`, `ComponentTypeDeclaration<'a>`. Every string is a borrow into the original bytes. Embedding these in a WasmCM IR would force a `'wasm` lifetime through every runtime struct — call frames, resource tables, instance handles, host-call plumbing — and would bar the IR from outliving its source buffer or being reconstructed independently. This is essentially the same trade-off wasmtime chose to avoid: they translate away from these types.

- **Validator-side (owned):** `wasmparser::component_types::{ComponentType, ComponentInstanceType, ComponentFuncType, RecordType, VariantType, TupleType, ComponentDefinedType, ComponentEntityType, ComponentItem}` plus id newtypes `ComponentTypeId, ComponentInstanceTypeId, ComponentFuncTypeId, ComponentDefinedTypeId, ComponentValueTypeId, AliasableResourceId, ResourceId`. These carry no lifetime and are keyed into `wasmparser::types::Types`, an arena-like owned collection. Embeddable, but designed for validator internals — the shape (id-indirected, canonicalised for subtype checks) is not obviously what a runtime IR wants, and the module is `#[cfg(feature = "validate")]`.

Net: **direct embedding of the parser enums is a bad idea**; the owned validator types are usable but arena-scoped and validator-flavoured. Either path realistically wants a WasmCM-owned mirror.

## Verdicts

| Criterion | Verdict |
|---|---|
| 1. Component-Model coverage | **Green** — every section, alias flavor, defvaltype, and async built-in present |
| 2. Parsing API shape | **Green** — event-driven, streaming, zero-copy |
| 3. Validation | **Green** — full component validator, one-line `validate_all` |
| 4. `no_std` viability | **Green** — `alloc + core` build works with `default-features = false` |
| 5. Deps / `wasm32-unknown-unknown` | **Green** — 6 pure-Rust deps minimal, 14 default, all compile to `wasm32-unknown-unknown` |
| 6. License | **Green** — Apache-2.0-WITH-LLVM-exception OR Apache-2.0 OR MIT |
| 7. IR embedding fit | **Yellow** — parser types leak `'a` through the runtime; owned `component_types` are viable but validator-shaped |

## Top-line recommendation

**Use with feature gating.** Depend on `wasmparser = { version = "0.254", default-features = false, features = ["validate", "component-model", "hash-collections"] }` (drop `serde`, `std`, `simd`, and `features` unless a specific need appears; consider `prefer-btree-collections` if you want to shed `hashbrown`/`foldhash` too). Treat wasmparser as the parse + validate front-end only, and plan for a thin translation into a WasmCM-owned IR so no `'a` lifetime propagates past the decoder boundary — the borrowed-string design that makes parsing fast is the same thing that makes the raw types a poor long-term IR.