# WasmOS Execution Model (2026-09-27)

**Status:** proposal, undergoing implementation. Entry slice
(InstanceSpec + capability graph) begins after this doc lands.

**Predecessor arcs (all COMPLETE):**
`engine-independence-arc.md` (2026-09-26) — landed
`.grant(capability)`, `HostCallContext::{deadline, cancelled,
task_id}`, `#[doc(hidden)] ResourceTable`, `engine_extension`
escape hatch, friction ledger.
`second-adapter-path-b-arc.md` (2026-09-27) — wamr-cm as third
`SelectedRuntime` variant + Path B browser adapter landmine-swept.

## The shift

Today `wasmos-runtime-api` reads as a Wasmtime abstraction. Its
public verbs (`instantiate`, `call_export`, `with_host_imports`)
name what a wasmtime `Store` + `Linker` does, then hide the
type. This arc reframes it as an **execution model**:

> WasmOS defines what it means to run software under WasmOS.
> Wasmtime (and wamr-cm, and the browser adapter) implement
> that contract.

Concretely: the public surface must describe **execution of a
WebAssembly component**, never **how a specific engine executes
one**. The litmus test for every API is:

> Does this describe something meaningful about executing a
> component, or does it describe how an engine happens to
> execute one?

If the latter, it belongs inside an adapter, not on the API.

## The invariant

Alongside ADR-0029's §46 V1 invariants I1..I12, this arc adds:

> **I13.** A component's authority is derivable entirely from
> its `ExecutionSpec` and the transitive authority explicitly
> delegated by its bound services.
>
> No ambient filesystem, no ambient network, no "whatever
> happened to be in `WasiCtx`", no host callback quietly
> reaching into process-global state.

The invariant is testable by inspecting the `ExecutionSpec` +
walking the `AuthorityGraph` (§5 below); any capability a
running instance holds that does not appear on either side is
a violation.

## The lifecycle

Execution decomposes into eight named stages:

```
Component
    ↓ (Inspect)     — what does this component require?
    ↓ (Resolve)     — which services satisfy each import?
    ↓ (Authorize)   — which capabilities are granted?
    ↓ (Instantiate) — bind services + grants to a live instance
    ↓ (Execute)     — invoke exports, receive results
    ↓ (Observe)     — inspect resource usage, in-flight tasks
    ↓ (Destroy)     — release everything transitively
```

Each stage has a distinct type. Stage transitions are total
functions where possible (`Inspect → Resolve` is total on any
parsed component); `Authorize → Instantiate` is fallible (an
unmet grant is a rejection).

## The composed unit: `ExecutionSpec`

The unit of composition is not `Instance` but the specification
that produces it:

```rust
Component + Configuration + Capability grants
          + Service bindings + Resource limits
          + Execution policy
          ↓
    ExecutionSpec
          ↓
    Instance
```

Builder-shaped:

```rust
let spec = runtime.component(component)
    .grant(storage.for_database("patients"))
    .bind(sqlite_service)
    .limits(Limits::default())
    .policy(ExecutionPolicy::default());

// Resolution + authorization + instantiation are separable:
let plan = spec.resolve().await?;      // ResolutionPlan
let authorized = plan.authorize()?;    // AuthorizedPlan
let instance = authorized.instantiate().await?;
```

The spec is inspectable (`plan.imports()`,
`plan.bindings()`, `plan.unsatisfied()`,
`plan.capabilities_required()`) and eventually serializable.

## The two graphs

**ResolutionGraph** — which service satisfies which import:

```
Component
 ├── wasmos:sqlite/database@1 → wasmos-sqlite@1.3
 ├── wasmos:data/tabular@1    → wasmos-duckdb@0.9
 └── wasi:http/outgoing@0.2   → wasmos-http@0.2
```

**AuthorityGraph** — which capability was granted to whom:

```
Component
 ├── database:patients [read, write]
 │       └── (via wasmos-sqlite → storage:blob:patients [rw])
 └── network: api.example.com:443
```

Both graphs are inspectable via `plan.resolution_graph()` and
`instance.authority_graph()`. The invariant I13 is checkable
against both.

## Transitive delegation

Authority flows through explicit delegation, never inheritance:

```
Application
   └─ granted database:patients
              └─ SQLite service internally granted storage:blob:patients
```

The application does not inherit SQLite's ability to touch
`storage:blob:*` at large — only what SQLite required to
service the specific database grant. Delegation is auditable
(the authority graph shows the chain).

## Resource ownership hierarchy

Instances own everything transitively. Destroying an instance
releases every child.

```
Runtime
 └─ Instance
      ├─ Service instance
      │    ├─ Database
      │    │    ├─ Connection
      │    │    │    ├─ Statement
      │    │    │    └─ ResultSet
      │    │    └─ Transaction
      │    └─ …
      └─ Tasks
```

The hierarchy is expressed via a `ResourceHandle<Parent, T>`
shape (or equivalent — Slice 3 finalizes). Adapters map it to
their engine-native primitive (wasmtime's `ResourceTable`,
wamr-cm's handle map, browser's JS-side registry).

## Structured concurrency

An instance owns an execution tree; cancellation propagates
downward.

```
Instance
 └─ invocation
      ├─ HTTP operation
      ├─ SQLite query
      └─ child task
```

`ctx.cancelled()` and `ctx.deadline()` (both landed in
engine-independence arc, §2) now MEAN something: cancelling the
invocation cancels the query, cancels the HTTP call, cancels
child tasks, and releases their resources — before returning.

## Service descriptors

Services are self-describing:

```
ServiceDescriptor {
    identity: "wasmos-sqlite",
    version: "1.3.0",
    provides:  [wasmos:sqlite/database@1, wasmos:data/tabular@1],
    requires:  [wasmos:storage/blob@1],
    capabilities: [storage],
    execution: sync,
    portability: [wasmtime, wamr-cm],
}
```

Resolution walks descriptors recursively.

## Slices

Slice numbering matches the entry-slice question: Slice 1 is
InstanceSpec + capability graph together (grants and resolution
belong conceptually together).

| # | What | Ships |
|---|---|---|
| 1 | `runtime.component(c).grant(...).bind(...).instantiate()` builder — additive, alongside `Runtime::instantiate`. AuthorityGraph inspection. Transitive delegation model. | New spec builder + AuthorityGraph type on `wasmos-runtime-api`; adapter surface unchanged. |
| 2 | `spec.resolve()` → `ResolutionPlan` — separates resolution from instantiation. `plan.imports()`, `plan.unsatisfied()`. ResolutionGraph inspection. | ResolutionPlan type + resolve() on ExecutionSpec. Adapters gain a `resolve` primitive. |
| 3 | Hierarchical resource ownership — `ResourceHandle<Parent, T>` shape; destroying an instance releases children. | Resource hierarchy type + Drop-order guarantee documented + differential test. |
| 4 | Structured cancellation propagation — cancelling an invocation cancels children before returning. | Propagation implemented across adapters; test that a hanging query cancels within a bounded window when the invocation is cancelled. |
| 5 | ServiceDescriptor + recursive resolution — services declare `provides`/`requires`/`capabilities`; the resolver walks them. | ServiceDescriptor type + registry + recursive resolve. |
| 6 | Invariant I13 mechanized — a test that walks the AuthorityGraph and asserts every held capability was declared on the spec or transitively delegated. | Test crate `wasmos-execution-model-invariants`. |
| 7 | Migration cutover — deprecate `Runtime::instantiate` (kept for one release), migrate in-workspace consumers, publish migration guide. | Deprecation warnings + consumer PRs. |

Slices 1-2 unblock the "explicit error" path Path B added
yesterday for `host_imports`: the new API supersedes that
surface entirely — consumers move to `.grant(...).bind(...)`
and the auto-wire question disappears.

## Not in scope

Explicitly out for this arc, per the proposal's own boundary:

- Process abstractions, users, namespaces, sockets, package
  managers, daemons, virtual filesystems, schedulers.
- Distribution / registry / package format — descriptors are
  Rust types, not a distribution artifact.
- Runtime observability beyond `Observe` stage's basic
  resource-count read (metrics, tracing, profiling are
  application-level).

These belong to arcs beyond this one. The boundary this arc
pursues:

```
       component identity & metadata
                 │
           service resolution
                 │
         capability authority
                 │
          resource ownership
                 │
        structured execution
                 │
            observation
                 │
          engine-independent
                 │
       ┌─────────┼─────────┐
    Wasmtime   Browser   Wamr-cm
```

## Migration coordination (from 2026-09-27 client-impact survey)

The 2026-09-27 client-impact survey identified consumers on
the current `wasmos-runtime-api` shape. Slice 7 orchestrates
their move onto the new spec-builder surface:

- `tegmentum-health-wasm-security` (3 crates) — plus
  `WASMTIME_VERSION`/`ADAPTER_IDENTITY` fingerprint that needs
  a selector-level equivalent to survive.
- `ndc-fhir`, `rxnorm` — pinned to wasmos rev `ce39bfe3`,
  pre-landmine-sweep; bump AND migrate in one pass.
- `cornerstone-wasm/lodestone-host` (feature-gated).
- `cql-wasm` (`cee-terminology-wasmos`,
  `cql-runtime-wasmos`) — carries the
  `wasmos-facade-authorized` feature.

The survey found **zero external victims** of Path B's
landmine sweep, so Slice 7 is the first arc to make external
consumers move since the ADR-0029 direct-adapter closeout.

## Open questions (Slice 1 entry)

- **AuthorityGraph representation.** Adjacency list vs. tree
  vs. petgraph. Slice 1 picks — probably adjacency list on the
  spec side, tree on the running-instance side (since
  hierarchical resource ownership makes it a tree there).
- **Grant expressiveness.** Is `.grant(storage.for_database("foo"))`
  a fluent capability constructor or a token type? Slice 1
  picks — probably token type with fluent constructors
  centralized in `wasmos-capabilities`.
- **Bind vs. grant.** `.bind(sqlite_service)` binds a service
  by identity; `.grant(x)` grants a capability. But a service
  binding IS a capability grant (the capability to invoke that
  service). Slice 1 resolves — probably `.bind` is sugar over
  `.grant(ServiceCapability::new(sqlite_service))`.
