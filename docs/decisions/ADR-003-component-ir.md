# ADR-003 — Component IR

- Status: **Accepted** (Milestone 1 design)
- Date: 2026-07-21
- Depends on: [ADR-001](ADR-001-portable-component-runtime.md),
  [ADR-002](ADR-002-core-engine-boundary.md)
- Related: [`../milestones/M1-parser-validator-ir.md`](../milestones/M1-parser-validator-ir.md),
  [workflow artifacts](../milestones/m1-artifacts/)

## Context

Plan §7 requires a stable IR between the parser and the runtime:

> Do not execute directly from parser events. Introduce a stable WasmCM
> Component IR. The parser produces this IR, and the runtime executes it.

The IR must be engine-independent, preserve nested components, make
canonical lift / lower operations explicit, make resource types
explicit, preserve type identity rules, and distinguish core entities
from component entities. It should compile clean for
`wasm32-unknown-unknown` (the WasmCM runtime itself is portable Wasm).

Two competing designs were produced and adversarially critiqued:

- [`m1-artifacts/design-ir-thin-wrapper.md`](../milestones/m1-artifacts/design-ir-thin-wrapper.md)
  and [its critique](../milestones/m1-artifacts/critique-ir-thin-wrapper.md)
  — thin wrapper over wasmparser types.
- [`m1-artifacts/design-ir-own-types.md`](../milestones/m1-artifacts/design-ir-own-types.md)
  and [its critique](../milestones/m1-artifacts/critique-ir-own-types.md)
  — fully independent owned data types.

## Decision

**The IR is fully owned, engine-independent Rust data structures.**
`wasmparser` is used as a parse-event source under a
`wasmparser-frontend` feature and does not appear in any public
`wasmcm-ir` type.

Concrete shape is documented in
[`M1-parser-validator-ir.md`](../milestones/M1-parser-validator-ir.md).
Key properties:

- No `'a` lifetime parameter on any public type. `Component: 'static`.
- Every cross-reference is a typed sort-specific index newtype
  (`FuncIdx`, `TypeIdx`, `CoreFuncIdx`, `ComponentIdx`, …). Bare `u32`
  never appears on the IR surface.
- Per-sort resolution tables are computed at parse time; downstream
  code dereferences indices in O(1), never by re-scanning producer
  vectors.
- Nested components are `Vec<Arc<Component>>`, keeping outer aliases
  symbolic so shared subtrees don't have to reinterpret each other's
  scopes.
- Resource identity is generative and carries scope
  (`ResourceId = (component-scope-id, slot)`); minted at instantiation,
  never at parse.
- Explicit `schema_version: u32` on `Component` for serialization
  forward compatibility.
- Structural string interning (`StringId` + `StringTable`) for the
  label vocabulary used in equality checks.
- Validator-only artifacts (ascribed export subtypes, index-space
  audit trail) live in a sibling `ValidationReport`, not in `Component`.
- `PartialEq` on `TypeDef` is deliberately not derived; explicit
  `structural_eq(...)` and `resource_eq(...)` helpers make the
  distinction non-silent.
- Deferred features (async, threads, streams, futures, error-context,
  map, fixed-length lists, values, start) are representable in the IR
  under `Deferred*` variants + a `FeatureSet` ledger. The runtime
  returns `Unsupported(feature)` at first touch; promoting a feature
  to executable is filling in one match arm.

## Rationale

Both critiques converge: the thin-wrapper design has two structural
defects that cannot be tuned away.

1. **Public-API leakage.** Re-exporting `wasmparser::PrimitiveValType`,
   `ComponentExternalKind`, `CoreValType`, `AliasableResourceId`, and
   others from `wasmcm-ir` puts wasmparser in the crate's public API.
   Any wasmparser semver bump — frequent, driven by spec churn — is a
   breaking change for every downstream, including the runtime and every
   engine adapter. Violates ADR-006 (engine independence).
2. **Interior mutability required.** The thin-wrapper design shares
   nested components via `Arc<Component>` and stores a per-scope
   allocator (`next_resource: ResourceId`) inside a `TypeUniverse`
   embedded in that shared `Arc`. Per-instantiation freshening of
   resource ids demands mutating the counter inside the shared `Arc`,
   which breaks the "IR is stable data after parse" invariant.

The own-types design has issues too, but all of them are fixable
adjustments (add per-sort resolution tables; add a home for imported
abstract resource types; correct the dtor index space; add schema
versioning; add string interning; split validator artifacts into a
sibling struct; leave Preview-3 room in `FuncType`/`CanonOpts`; keep
outer aliases symbolic; use scope-tagged `ResourceId`; disable derived
`PartialEq` on types containing resources). Those are enumerated in
the milestone doc.

## Consequences

- The IR is trivially serializable (no borrows, no arenas, no engine
  handles). `postcard` derives drop in when caching is added.
- The IR compiles clean for `wasm32-unknown-unknown` with only
  `alloc` (no `std::io`, no `HashMap`). `Arc` requires atomics; targets
  without them need a `portable-atomic` feature gate.
- Every parse produces an eager translation copy. Measured cost is a
  few hundred microseconds per megabyte of component — amortized across
  a runtime's lifetime, negligible.
- Vocabulary is duplicated with wasmparser (`DefValType`, `FuncType`,
  `ExternType`). Spec additions require touching both surfaces. The
  `Deferred*` escape hatch bounds this cost to actually-supported
  features.
- Swapping wasmparser for a hand-rolled decoder becomes a
  `wasmcm-parser`-only change; nothing above the IR moves.

## Alternatives considered

- **Thin wrapper over wasmparser** (rejected — see rationale).
- **Arena-backed IR (`&'arena TypeDef`).** Rejected: threads an arena
  lifetime through every runtime struct, host-call boundary, and
  serialization path. Own-types `Vec` + `Box<[..]>` is enough;
  profiling can later replace hot leaves with a shared `Arc<[TypeDef]>`
  pool without changing the public shape.
- **Fully interned type graph from day one.** Rejected as premature
  optimization; a `Component::intern()` pass can be added post-parse
  without touching the wire format if / when profiling justifies it.
