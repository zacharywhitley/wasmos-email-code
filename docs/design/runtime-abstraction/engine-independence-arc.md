# Engine-independence arc (2026-09-26)

**Scope:** the 6 genuinely-novel items from the 2026-09-26
"WasmOS Runtime API Redesign" proposal that the current wasmos
codebase does not already contemplate. Every other item in the
proposal is either landed (`docs/design/database-api/design.md`
Phases 1-5, 2026-09-25) or documented as deferred to Phase 6.

**Rationale:** ADR-0029 + the selector-migration arc closed the
"no wasmtime types in public API" line at the CRATE-boundary
level (compile_error + §6.5 dual-dep gate + all wasmos-owned
consumers now on `wasmos-runtime-select`). What remains is
finer-grained: the API SURFACE inside `wasmos-runtime-api` still
exposes concepts (`ResourceTable`, ad-hoc host_imports install
verbs, no cancellation/deadline surface) that either leak a
Wasmtime-shaped mental model or force consumers to hand-roll
capability-oriented instantiation. This arc closes those.

**Not in scope:** anything the proposal calls out but the
codebase already ships. See the fork survey's per-§ verdicts
for the full landed / partial / gap grid (recorded in the
memory `project_engine_independence_arc`).

## Items (6)

Reference numbering matches the survey's "Genuinely new scope"
section, not the proposal's own numbering.

| # | Proposal § | What | Complexity |
|---|---|---|---|
| 1 | §11 | `.grant(capability)` builder verb on `ExecutionContext` — replace / complement the current `.with_wasi(env)` + `.with_host_imports(imports)` pair with a capability-oriented `.grant(storage)` / `.grant(network)` shape | Small |
| 2 | §13 | `ServiceContext<'a>` (or extend `HostCallContext<'a>`) with `.deadline()` / `.cancelled()` / `.task()` — the surface a host callback actually needs, without exposing wasmtime `Caller` / `StoreContextMut` | Medium |
| 3 | §12 | Hide `ResourceTable` from the public wasmos-runtime-api surface — currently exposed at `runtime/api/src/resource.rs:217`. Consumers should operate on `Resource<T>` handles + the WIT-generated typed accessors, never touching the table directly | Medium (breaking API change) |
| 4 | §23 | Formal `.engine_extension::<T>()` escape hatch API — instrumented for grep-ability so escape-hatch usage is a searchable signal for missing WasmOS abstractions | Small |
| 5 | §25 Test E | Second engine adapter — falsifies the "SPI is actually engine-independent" claim. Requires either a WAMR adapter or a browser adapter. Historically deferred as too-large for a follow-on; this arc DOES NOT close it | Large (deferred to own arc) |
| 6 | §24 | Migration friction ledger — a `docs/design/database-api/friction-ledger.md` template that consumer migrations fill in as they discover leaks. Feeds evidence for future gaps | Small (doc + template) |

## Slice order

Each slice lands independently — no cross-cutting refactor.
Complexity increases through the sequence; the cheapest ones
land first + inform the later ones.

- **Slice 0 (this doc)** — plan + inventory.
- **Slice 1 (#6, friction ledger)** — cheapest; establishes the
  measurement surface that the later slices' rationale points
  at. Just a doc + template.
- **Slice 2 (#4, escape hatch)** — small; defines the "measured
  escape" tool that the friction ledger references. The
  ledger's "engine mechanism exposed" column becomes populated
  by every use of the escape hatch.
- **Slice 3 (#1, `.grant()` verb)** — small API addition to
  `ExecutionContext`. Backwards-compatible (the existing
  `.with_wasi(env)` / `.with_host_imports(imports)` stay);
  `.grant()` is a higher-level builder that internally composes
  those.
- **Slice 4 (#2, `ServiceContext`)** — medium; extend
  `HostCallContext<'a>` or add a sibling type with `.deadline()`
  / `.cancelled()` / `.task()`. Task/deadline plumbing needs a
  concrete `CancellationToken` shape (tokio's? our own?) — open
  question.
- **Slice 5 (#3, hide `ResourceTable`)** — medium, breaking.
  Do last because it forces every consumer of the current
  `ResourceTable` (grep the workspace + memory-arc consumers) to
  migrate to whatever replaces it — likely a `Resource<T>`
  handle API + generated accessors. Compile-error gate can drive
  the migration.
- **Slice 6 (verification)** — workspace check + tpm/pkcs11
  smoke re-run + friction-ledger fill-in for the migration
  observations.

**Deferred to own arc** (not part of this arc's slices):

- **#5 second engine adapter** — either browser (canvas / JS
  glue for wasmtime-in-browser-via-wasmtime.js is unlikely to
  count; genuine JS-native engine e.g. `@bytecodealliance/jco`
  runtime would) or WAMR (adapter skeleton exists behind a
  feature per `runtime/selector/Cargo.toml` comment but no
  implementation). This is a multi-week arc of its own; opening
  it prematurely inside this arc would stall the small wins.

## Open questions per slice

- **Slice 3 (`.grant()`)** — is the API `.grant(cap)` where
  `cap` implements a `Capability` trait, or `.grant(cap_id,
  provider)` where provider is a `dyn CapabilityProvider`? Look
  at the daemon's `wasmos-capability` shape for the right
  precedent.
- **Slice 4 (`ServiceContext`)** — cancellation model. Options:
  wrap `tokio_util::sync::CancellationToken`; roll our own;
  reuse `wasmos-runtime-api::error::RuntimeError` as the
  cancellation-observed signal. First option has the ecosystem
  fit but pulls a dep; the third one is minimal but conflates
  cancellation with error.
- **Slice 5 (hide `ResourceTable`)** — inventory. Current
  consumers: girder's actor-host layer, fortunecookie's
  security-model-predicate-wasmos, and the tpm+pkcs11 harnesses
  (via `Value::Resource` in typed_export calls). All these need
  a migration surface before the type disappears from public
  API. The alternative to hiding is to `#[doc(hidden)]` it +
  document the sanctioned path — cheaper but less firm.

## Sequencing rationale

**Why doc-first (Slice 1 friction ledger) instead of code-first
(#1 grant())?** The proposal's own §30 says "translate engine
mechanism back into application semantics before creating the
WasmOS abstraction" — the ledger is that translation step's
artifact. Landing it before the API changes means the API
changes get evidence-driven acceptance criteria.

**Why hide-ResourceTable LAST?** It's the largest blast radius
in the workspace, and the other slices' rationale ("consumers
should reach for capabilities / ServiceContext / typed
resources not raw plumbing") is what makes the ResourceTable
hide non-controversial. Landing it first would leave consumers
without a clean replacement path.

## Post-arc invariant

Every host-side integration in the workspace (SQLite, DuckDB,
girder, fortunecookie, tpm+pkcs11) reaches only for:

- `wasmos-runtime-select` (adapter injection — 2026-09-26 arc)
- `wasmos-runtime-api::Runtime` / `Instance` / `Component`
- `wasmos-runtime-api::Service` + `ServiceRegistry.register()`
  (Phase 2 landing, 2026-09-25)
- `.grant(capability)` for per-instance capability injection
  (Slice 3, this arc)
- `ServiceContext<'a>` with deadline/cancellation (Slice 4)
- Typed WIT-generated resource accessors (Slice 5)

The `no_direct_adapter_dep.rs` test proves crate-level; a new
`no_resource_table_import.rs` test would prove Slice 5.

## Cross-references

- Redesign proposal: user message, 2026-09-26 afternoon
- Fork survey: memory `project_engine_independence_arc`
- Prior wasmos-runtime-api design: `docs/design/database-api/design.md`
- Selector-migration precedent (arc structure template):
  `docs/design/runtime-abstraction/selector-migration-arc.md`
- ADR-0029: state-of-the-abstraction.md
