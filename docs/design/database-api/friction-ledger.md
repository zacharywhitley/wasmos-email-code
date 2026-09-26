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

_(Entries land here as migrations discover leaks. Empty at Slice
1 land time; expected to fill through Slices 3-5 + subsequent
consumer migrations.)_
