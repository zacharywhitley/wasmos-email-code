# Migration friction ledger

**Purpose.** Every time a consumer migrating onto
`wasmos-runtime-api` finds itself reaching for a Wasmtime concept
that WasmOS should have abstracted, log it here. The ledger is
evidence — not opinion — for the engine-independence arc's
follow-on API additions.

**Provenance.** Established 2026-09-26 as Slice 1 of the
engine-independence arc
(`docs/design/runtime-abstraction/engine-independence-arc.md`),
after a fork survey found ~80% of the WasmOS Runtime API
Redesign proposal was already landed and 6 items remained.
The redesign proposal's §24 argues:

> Before changing large portions of the API, instrument the
> SQLite migration manually or mechanically. For every friction
> point record [location, exposed concept, operation, why the
> current API is insufficient, candidate abstraction,
> frequency]. Do not add an abstraction because it occurred
> once. The redesign should attack recurring semantic patterns.

## How to file an entry

Copy the template below and fill it in when a migration turns up
a leak. Land the change to this file in the same commit as your
migration slice, or a follow-on commit that references the slice.

Cluster entries by semantic operation, not by consumer. Six
consumers hitting the same `Store<T>` propagation problem is one
cluster with six occurrences, not six separate reports.

## Semantic categories

Established up front so entries land in a stable place. New
categories added only when an entry genuinely does not fit.

- **Store propagation** — passing `&mut Store<T>` /
  `StoreContextMut<T>` through function chains that the consumer
  wishes were opaque.
- **Linker manipulation** — reaching for
  `wasmtime::component::Linker<T>` to install host functions.
- **ResourceTable access** — insert/get/drop against
  `wasmtime::component::ResourceTable` directly.
- **WasiView/WasiCtx** — constructing / mutating WASI state via
  wasmtime-wasi types.
- **Generated binding plumbing** — reaching for
  `wasmtime::component::bindgen!` output where a WasmOS-typed
  API should have sufficed.
- **Sync/async adaptation** — bridging between sync callers and
  async adapter APIs (or vice versa) with hand-rolled block-on
  / runtime.spawn.
- **Instance lookup / execution state** — needing to find an
  Instance from a Store, or vice versa, at a callback site.
- **Resource lifetime / ownership** — hand-managing resource
  destruction / borrow semantics that WIT should have expressed.
- **Host state carrier** — hand-typing the `T` in `Store<T>` to
  carry consumer state where a WasmOS-provided state slot would
  have done.
- **Filesystem / storage** — reaching for `wasmtime-wasi`
  preopen / filesystem construction where a capability-oriented
  API would have sufficed.
- **Error conversion** — bespoke mapping from wasmtime error
  types where a `RuntimeError` conversion should have covered
  it.
- **Deadline / cancellation** — reaching for tokio /
  wasmtime-specific cancellation machinery from inside a host
  callback.
- **Other** — with a note explaining why no existing category
  fits.

## Entry template

```markdown
### <short semantic label>

- **Category:** <one from the list above>
- **Consumer:** <crate + path e.g. `crates/wasmos-sqlite`>
- **Migration slice:** <commit hash or arc/slice reference>
- **Location:** <file:line where the leak surfaced>
- **Concept exposed:** <the wasmtime type or verb the consumer
  reached for>
- **Operation attempted:** <what the consumer was trying to
  accomplish semantically>
- **Why current WasmOS API insufficient:** <one to two
  sentences>
- **Candidate abstraction:** <what shape a WasmOS-level fix
  might take — link to an arc slice if one exists>
- **Frequency:** <count of distinct call sites hitting this;
  update when new hits accrue>
- **Date filed:** <YYYY-MM-DD>
```

## Reading rules

- **One occurrence is not evidence.** File it anyway so the count
  can grow. Do not open an API arc from a single entry.
- **Recurring patterns are the signal.** Frequency ≥ 3 across
  ≥ 2 consumers is the working threshold for "worth an
  abstraction."
- **Cluster before proposing.** Group entries semantically before
  drafting API changes. The proposal §30 rule holds:
  translate engine mechanism back to application semantics
  first; the WasmOS abstraction lives at the semantic layer, not
  a rename of the wasmtime mechanism.

## Cross-references

- Engine-independence arc plan:
  `docs/design/runtime-abstraction/engine-independence-arc.md`
- Escape-hatch policy: engine-independence arc Slice 2 (adds
  `.engine_extension::<T>()`; every use is a candidate
  friction-ledger entry).
- Selector-migration arc:
  `docs/design/runtime-abstraction/selector-migration-arc.md`
  (crate-boundary; this ledger is finer-grained, API-surface).
- Database-API design: `docs/design/database-api/design.md`
  §2.1 / §35 (the "no wasmtime in public API" invariants this
  ledger tracks leaks against).

## Entries

### wamr-cm surfaces Internal instead of Compilation on malformed bytes

- **Category:** Error conversion
- **Consumer:** `runtime/wamr-cm/`
- **Migration slice:** second-adapter arc Slice 4 differential
  (`runtime/differential/tests/v48_vs_wamr_cm.rs`)
- **Location:** `runtime/wamr-cm/src/sdk.rs` `compile_component`
- **Concept exposed:** `wasmcm_ir::BadPreamble` wrapped in
  `RuntimeInternalError`
- **Operation attempted:** distinguish "compile-time" errors
  (bad bytes) from "runtime failure" errors (adapter crash)
- **Why current WasmOS API insufficient:** wasmtime maps parse
  failures to `RuntimeError::Compilation`; wamr-cm currently
  wraps them as `Internal`. Conformance suite treats them as
  disagreements — legitimately, since consumers pattern-match
  on the variant.
- **Candidate abstraction:** wamr-cm's error-mapping helper
  should route `wasmcm_ir::BadPreamble`, `wasmcm_ir::BadMagic`,
  etc. to `Compilation` explicitly. No new API — just correct
  the mapping.
- **Frequency:** 1 (this occurrence)
- **Date filed:** 2026-09-26

### wamr-cm surfaces Internal instead of Compilation on Precompiled sources

- **Category:** Error conversion
- **Consumer:** `runtime/wamr-cm/`
- **Migration slice:** second-adapter arc Slice 4 differential
- **Location:** `runtime/wamr-cm/src/sdk.rs` `compile_component`
- **Concept exposed:** unsupported-source rejection
- **Operation attempted:** reject `ComponentSource::Precompiled`
  cleanly
- **Why current WasmOS API insufficient:** wamr-cm returns
  `Internal("wamr-cm adapter does not support Precompiled
  sources")`; wasmtime returns `Compilation`. Same variant
  discipline as the malformed-bytes entry above.
- **Candidate abstraction:** wrap in `RuntimeError::Compilation`
  with the same message.
- **Frequency:** 1
- **Date filed:** 2026-09-26

### wamr-cm returns 0 imported_instance_names for a component that imports one interface

- **Category:** Other (component introspection)
- **Consumer:** `runtime/wamr-cm/`
- **Migration slice:** second-adapter arc Slice 4 differential
- **Location:** wamr-cm has no `imported_instance_names`
  implementation — inherits default that returns empty
- **Concept exposed:** WIT-canonical import names extracted from
  a compiled component
- **Operation attempted:** given a `CompiledComponent`, return
  the names of imported interface instances
- **Why current WasmOS API insufficient:** the recon called this
  out as Risk #2 (import walking). wamr-cm needs a wasmparser
  walk over the component's declared imports; not yet
  implemented.
- **Candidate abstraction:** wamr-cm sdk.rs `compile_component`
  parses the component with wasmparser at compile time + caches
  the import list on the `WamrCmCompiled` struct;
  `imported_instance_names` returns from the cache.
- **Frequency:** 1
- **Date filed:** 2026-09-26

### wamr-cm returns Internal("export not found") instead of MissingImport

- **Category:** Error conversion
- **Consumer:** `runtime/wamr-cm/`
- **Migration slice:** second-adapter arc Slice 4 differential
- **Location:** `runtime/wamr-cm/src/sdk.rs` `call_export`
- **Concept exposed:** missing-export error
- **Operation attempted:** distinguish "export doesn't exist"
  from "runtime crashed"
- **Why current WasmOS API insufficient:** wamr-cm wraps
  wasmcm-runtime's "export not found" as `Internal`; consumers
  need `MissingImport` to pattern-match on the specific
  failure.
- **Candidate abstraction:** map wasmcm-runtime's
  export-not-found variant to `RuntimeError::MissingImport`.
- **Frequency:** 1
- **Date filed:** 2026-09-26

### wamr-cm surfaces CapabilityUnavailable(wasi:p2) where suite expects MissingImport

- **Category:** Other (error-taxonomy semantic question)
- **Consumer:** `runtime/wamr-cm/`
- **Migration slice:** second-adapter arc Slice 4 differential
- **Location:** wamr-cm's `call_wasi_command` default path
- **Concept exposed:** WASI capability vs missing-import
- **Operation attempted:** call `wasi:cli/run.run` on a guest
  that doesn't import it
- **Why current WasmOS API insufficient:** wamr-cm has no WASI
  wiring, so declaring `wasi:p2` unavailable at construction
  time is architecturally CORRECT. The conformance suite
  expects `MissingImport` (a per-call error, not a
  capability-negotiation error). Two legitimate ways to
  represent the same situation — the suite is wasmtime-shaped.
- **Candidate abstraction:** either (a) suite gains an
  IntersectionOnly-friendly variant for "adapter honestly
  reports unavailability at call time via
  CapabilityUnavailable", or (b) wamr-cm additionally short-
  circuits `call_wasi_command` with `MissingImport` before the
  capability check fires. Prefer (a) — the CapabilityUnavailable
  path is more honest.
- **Frequency:** 1 (but of a category likely to recur across
  future non-wasmtime adapters)
- **Date filed:** 2026-09-26

### wamr-cm returns unexpected shape from memory.grow

- **Category:** Other (Value marshal shape)
- **Consumer:** `runtime/wamr-cm/`
- **Migration slice:** second-adapter arc Slice 4 differential
- **Location:** `runtime/wamr-cm/src/marshal.rs` /
  `call_export` return marshal
- **Concept exposed:** signed vs unsigned int marshaling from
  wasmcm-runtime's ComponentValue to wasmos Value
- **Operation attempted:** call an export that returns i32/u32
  from a Wasm `memory.grow`
- **Why current WasmOS API insufficient:** wamr-cm returns
  `[S32(2)]`; suite expects a different shape (probably `U32`
  or unwrapped scalar). Marshal-side signedness discipline
  mismatch.
- **Candidate abstraction:** review the marshal helpers for
  the signed/unsigned round-trip; align with wasmtime v48's
  choice.
- **Frequency:** 1
- **Date filed:** 2026-09-26
