# WasmOS Database API Design

**Status:** Implementation design
**Target:** WasmOS
**Initial engines:** SQLite, DuckDB
**Primary objective:** Provide first-class relational/tabular data services to WasmOS components without exposing engine-specific runtime plumbing or Wasmtime embedding concepts.

## 1. Context

WasmOS currently has two database integrations with two fundamentally different deployment shapes.

The first is a database running **inside WebAssembly**:

```text
WasmOS
  └── Wasm component
        └── SQLite / DuckDB compiled to Wasm
```

The second is a native database embedding WasmOS:

```text
Native SQLite / DuckDB
  └── WasmOS
        └── Wasm components
```

These have historically lived together because they share database-specific code, but they have opposite architectural relationships to WasmOS.

The new repository boundary should therefore be:

```text
WasmOS
  ├── data substrate
  ├── SQLite Wasm service
  └── DuckDB Wasm service

SQLiteLink
  └── native SQLite embedding WasmOS

DuckLink
  └── native DuckDB embedding WasmOS
```

The database-in-Wasm implementations become WasmOS facilities. Native-database-embedding-WasmOS implementations remain independent consumers of WasmOS.

This migration has also exposed a larger problem: implementing either shape currently requires too much knowledge of Wasmtime's embedding model.

Wasmtime deliberately exposes `Store`, `Linker`, store contexts, Component Model resources, resource tables, engine-specific components, etc. A `Store` owns WebAssembly runtime state, and store-connected objects require the corresponding store context for operations. Its Component Model `Linker` resolves component imports to host functionality and requires definitions to match imported types. These are appropriate primitives for an engine API, but they should not define the WasmOS application programming model.

The SQLite migration should therefore serve as a forcing function for completing the WasmOS runtime abstraction rather than merely wrapping more Wasmtime calls.

---

## 2. Design principles

### 2.1 Wasmtime is an implementation detail

No public WasmOS database API may expose:

```text
wasmtime::Store
wasmtime::component::Linker
wasmtime::component::Resource
wasmtime::component::ResourceTable
AsContext
AsContextMut
Caller
WasiView
engine-specific component handles
```

Acceptance test:

> Could the SQLite and DuckDB integrations compile against a hypothetical non-Wasmtime WasmOS backend without architectural changes?

### 2.2 Do not create a universal Database abstraction

SQLite and DuckDB have overlapping SQL APIs but different semantics and intended workloads. The common abstraction is **tabular data**, not "database".

```text
wasmos:data        — shared data representation
wasmos:sqlite      — SQLite semantics
wasmos:duckdb      — DuckDB semantics
```

### 2.3 WIT defines the guest contract

Guest-facing interfaces remain WIT-defined. SDKs may sit above them; WIT remains the canonical interoperability contract.

### 2.4 Host and guest APIs should express WasmOS concepts

Users think in terms of: Runtime / Component / Instance / Service / Capability / Resource.
Not: Engine / Store / Linker / ResourceTable.

### 2.5 Streaming is fundamental

Never make `query() -> list<row>` the primary query API. Database result sets can be arbitrarily large. Results must therefore be streamable and bounded-memory. WASI 0.3 is moving toward Component Model-native `future` and `stream` types; the design anticipates native asynchronous streams even if the initial implementation must bridge through current WasmOS facilities.

### 2.6 Preserve columnar execution

DuckDB must not be forced through a row-at-a-time abstraction. The common substrate must permit batch/columnar transport and eventual zero/low-copy optimization.

---

## 3. Architecture

```text
                    Application
                         │
                         ▼
                  WasmOS Runtime API
                         │
              ┌──────────┴──────────┐
              │                     │
        Host-facing API       Guest-facing WIT
              │                     │
              └──────────┬──────────┘
                         │
                 WasmOS Services
                         │
           ┌─────────────┼─────────────┐
           │             │             │
        SQLite         DuckDB       future
           │             │          engines
           └─────────────┼─────────────┘
                         │
                   wasmos:data
                         │
                 runtime substrate
                         │
                  engine adapter
                         │
             ┌───────────┴───────────┐
             │                       │
          Wasmtime                future
                                  engines
```

Two related API projects: (1) WasmOS runtime/service abstractions, (2) WasmOS database/data abstractions. The database migration should exercise both.

---

## 4. Required WasmOS runtime abstractions

### 4.1 Runtime

`Runtime` represents the configured WasmOS execution environment.

```rust
let runtime = Runtime::builder()
    .service(sqlite)
    .service(duckdb)
    .build()?;
```

Responsibilities: engine selection, component compilation/loading, service registry, capability resolution, instance creation, resource infrastructure, WASI integration, async execution, runtime policy.

Must not require consumers to construct a Wasmtime `Engine`, `Linker`, or `Store`.

---

## 5. Component

A WasmOS `Component` is an engine-independent logical component artifact.

```rust
let component = runtime.load_component(bytes)?;
```

Possible representation:

```rust
pub struct Component {
    inner: Arc<dyn EngineComponent>,
    metadata: ComponentMetadata,
}
```

Do not expose the backend representation.

---

## 6. Instance

`Instance` is the primary execution/lifetime boundary.

```rust
let instance = runtime.instantiate(component).await?;
```

Owns or logically contains: component execution state, resource lifetime, WASI context, capability bindings, service bindings, engine-specific store state, instance-local configuration.

The application should never manually retrieve the store simply to invoke WasmOS functionality.

---

## 7. Services

A service provides a named Component Model interface (e.g. `wasmos:sqlite`, `wasmos:duckdb`, `wasi:http`, `wasmos:terminology`, `wasmos:npi`).

```rust
runtime.register_service(SqliteService::new(...))?;
```

Replaces application-level linker manipulation. The runtime resolves component imports against registered services and translates them through the engine adapter.

```text
Component imports → WasmOS service resolver → resolved service bindings → Wasmtime Linker
```

not:

```text
application → Wasmtime Linker
```

---

## 8. Resources

WIT resources remain part of the public Component Model contract. **Wasmtime resource-management machinery does not.** WasmOS provides its own internal resource-management abstraction and translates through the engine adapter.

Database resources include: `database`, `connection`, `statement`, `transaction`, `result-set`, `appender`. Their lifetime semantics derive from Component Model ownership.

---

## 9. `wasmos:data`

Common foundation:

```wit
package wasmos:data@1.0.0;
```

Contains types and interfaces for typed tabular data. **Does not contain SQL.**

---

## 10. Scalar types

```wit
variant value {
    null,
    boolean(bool),
    s8(s8), s16(s16), s32(s32), s64(s64),
    u8(u8), u16(u16), u32(u32), u64(u64),
    f32(float32), f64(float64),
    decimal(decimal-value),
    string(string), bytes(list<u8>),
    date(date-value), time(time-value),
    timestamp(timestamp-value),
    timestamp-tz(timestamp-tz-value),
    uuid(string),
}
```

Do not prematurely encode SQLite's dynamic type system or DuckDB's complete type system. Engine-specific types may extend the model later.

---

## 11. Schema

```wit
record column {
    name: string,
    data-type: data-type,
    nullable: bool,
}

record schema {
    columns: list<column>,
}
```

The schema belongs to the result set, not individual rows.

---

## 12. Batch

The fundamental transfer unit:

```wit
record batch {
    columns: list<column-data>,
    row-count: u64,
}
```

Correctness first. The abstraction must allow future implementations such as WIT batch / Arrow batch / shared-memory batch / BBRF-style / DuckDB vector-backed without changing query semantics.

---

## 13. Result set

```wit
resource result-set {
    schema: func() -> schema;
    next-batch: func() -> result<option<batch>, database-error>;
}
```

Eventually, where supported: `result-set -> stream<batch>`.

Dropping the resource must release the underlying statement/query resources.

---

## 14. Optional row convenience API

SDKs may provide:

```rust
for row in result.rows() { ... }
```

This is an SDK operation implemented over batches. The WIT ABI does not make row-by-row transport fundamental.

---

## 15. Tabular source

```wit
resource tabular-source {
    schema: func() -> schema;
    scan: func(request: scan-request) -> result<result-set, data-error>;
}
```

`scan-request` should eventually permit projection, predicate/filter, limit, offset, ordering where meaningful. Initial implementation may support only projection + limit, or even a full scan.

---

## 16. Why tabular-source matters

Enables a Wasm component to export `tabular-source` and be queried by DuckDB as a table or table function:

```sql
SELECT p.npi, p.name, t.description
FROM npi.providers p
JOIN terminology.nucc t ON p.taxonomy = t.code;
```

Analogous in spirit to FDWs/table functions but defined at the WasmOS capability layer. Not required for the first SQLite migration.

---

## 17. Database error model

```wit
record database-error {
    category: error-category,
    message: string,
    engine-code: option<string>,
    detail: option<string>,
}
```

Categories: `syntax`, `constraint`, `conflict`, `busy`, `locked`, `not-found`, `invalid-parameter`, `invalid-state`, `unsupported`, `permission-denied`, `io`, `corrupt`, `unavailable`, `cancelled`, `timeout`, `internal`, `engine`.

Preserve engine diagnostics through `engine-code` and `detail`. Common category exists for portable handling; diagnostics retain fidelity.

---

## 18. `wasmos:sqlite`

```wit
package wasmos:sqlite@1.0.0;
```

Primary resources: `database`, `connection`, `statement`, `transaction`, `result-set`.

---

## 19. SQLite database

```wit
resource database {
    connect: func() -> result<connection, database-error>;
}
```

Prefer capability-based construction:

```text
sqlite.open(storage-capability)
```

or WasmOS-resolved configuration:

```text
sqlite.open(database-config)
```

This allows identical components to operate against memory / WASI filesystem / browser OPFS / host-provided storage / test storage / future distributed storage.

---

## 20. SQLite connection

```wit
resource connection {
    execute: func(sql: string, parameters: list<value>) -> result<execution-result, database-error>;
    query: func(sql: string, parameters: list<value>) -> result<result-set, database-error>;
    prepare: func(sql: string) -> result<statement, database-error>;
    begin: func(mode: transaction-mode) -> result<transaction, database-error>;
}
```

```wit
record execution-result {
    rows-affected: u64,
    last-insert-id: option<s64>,
}
```

The SQLite-specific `last-insert-id` may belong on the SQLite result rather than the common execution result.

---

## 21. Prepared statements

```wit
resource statement {
    parameter-count: func() -> u32;
    schema: func() -> option<schema>;
    execute: func(parameters: list<value>) -> result<execution-result, database-error>;
    query: func(parameters: list<value>) -> result<result-set, database-error>;
}
```

Dropping the WIT resource finalizes the underlying SQLite statement.

---

## 22. Transactions

```wit
resource transaction {
    execute: func(...);
    query: func(...);
    prepare: func(...);
    commit: func() -> result<_, database-error>;
    rollback: func() -> result<_, database-error>;
}
```

Dropping an active transaction without committing must roll it back. Make that invariant explicit and test it.

SQLite modes `deferred` / `immediate` / `exclusive` belong in `wasmos:sqlite`, not `wasmos:data`.

---

## 23. SQLite-specific extensions

Do not contaminate the common interface with: `PRAGMA`, WAL checkpointing, backup, serialize/deserialize, SQLite update hooks, SQLite authorizer, SQLite extension APIs. Expose them later under SQLite-specific interfaces as demanded by real consumers.

Phase one implements only functionality required by existing WasmOS consumers.

---

## 24. `wasmos:duckdb`

```wit
package wasmos:duckdb@1.0.0;
```

Same conceptual resource hierarchy: `database`, `connection`, `statement`, `transaction`, `result-set`.

Where semantics genuinely coincide, implementation code can share internal Rust traits/helpers. **Do not make shared implementation traits part of the public WIT contract.**

---

## 25. DuckDB-specific capabilities

Reserve room for: appender, Arrow interchange, table functions, registered tabular sources, replacement scans, filesystem integration, extensions, object stores.

```wit
resource connection {
    execute: func(...);
    query: func(...);
    prepare: func(...);
    begin: func(...);
    create-appender: func(schema: string, table: string) -> result<appender, database-error>;
}
```

Appender support is intrinsically more important to DuckDB than SQLite and should not be forced into a generic database interface.

---

## 26. Arrow

Do not make Arrow a dependency of `wasmos:data@1`. Design batches so future APIs can provide `result-set → Arrow stream` or `Arrow stream → DuckDB` without row materialization.

Eventual package might be `wasmos:arrow` with explicit conversions.

---

## 27. Host-facing Rust API

Target usage:

```rust
let runtime = WasmOS::builder()
    .sqlite(SqliteConfig::default())
    .duckdb(DuckDbConfig::default())
    .build()?;

let component = runtime.load(component_bytes)?;
let instance = runtime.instantiate(&component).await?;
```

Not the direct-Wasmtime pattern (Engine → Linker → add-to-linker → Store → linker.instantiate_async). The latter is engine integration code and belongs in `wasmos-runtime-wasmtime` only.

---

## 28. Service registration

```rust
pub trait Service: Send + Sync {
    fn interfaces(&self) -> &[InterfaceId];
    fn bind(&self, context: &mut InstanceContext) -> Result<()>;
}
```

Do not commit to this exact Rust trait before implementing a prototype. Semantic model:

```text
register service → inspect component imports → resolve services → engine adapter binds them → instantiate
```

A database implementation should never directly manipulate the application's Wasmtime linker.

---

## 29. Instance context

```rust
struct InstanceContext {
    resources: Resources,
    wasi: WasiContext,
    services: ServiceState,
    capabilities: CapabilitySet,
    // engine-independent state
}
```

Wasmtime adapter state wraps this:

```rust
struct WasmtimeStoreState {
    wasmos: InstanceContext,
    wasmtime_resources: ResourceTable,
    // ...
}
```

`ResourceTable` must never escape the adapter boundary.

---

## 30. Resource abstraction

Do not simply rename `ResourceTable`. The WasmOS abstraction describes: resource identity, ownership, borrowing, destruction, instance lifetime. The backend maps those semantics to the engine. WasmOS preserves Component Model semantics while hiding implementation machinery.

---

## 31. Async

Prefer async as the general execution model where operations may block. Host SDKs may provide synchronous adapters where appropriate. Database APIs particularly need this because future implementations may involve remote databases, object storage, network-backed virtual tables, browser storage, distributed WasmOS services — even when SQLite itself currently executes synchronously.

---

## 32. Relationship to WASI SQL

WASI SQL exists as an active proposal for a generic SQL interface. Do **not** blindly implement it as the WasmOS API — its portability goal is different (application → generic SQL → arbitrary database), where WasmOS wants `wasmos:data` at the top with `wasmos:sqlite` + `wasmos:duckdb` preserving engine capabilities.

Maintain a compatibility mapping: if WASI SQL matures, WasmOS should be able to implement `wasi:sql → WasmOS SQL compatibility service → SQLite/DuckDB/PGLink/...`.

---

## 33. Implementation phases

### Phase 1 — Runtime leakage inventory

Identify every use of `Store`, `Linker`, `ResourceTable`, `AsContext*`, `WasiView`, engine component, generated linker glue, manual resource destruction, sync/async branching.

Classify each as: runtime / instance / service / resource / capability / engine-adapter.

**Do not add SQLite-specific WasmOS runtime APIs to make migration easier.**

### Phase 2 — Runtime substrate

Runtime + Component + Instance + InstanceContext + Service registry + Wasmtime engine adapter.

Success criterion: a simple component can be instantiated with a WasmOS service without application code touching `Store` or `Linker`.

### Phase 3 — `wasmos:data`

Implement value / schema / batch / result-set / database-error. No Arrow, no virtual tables yet. Exhaustive round-trip tests across the component boundary.

### Phase 4 — SQLite

database / connection / statement / transaction / result-set + execute / query / prepare / commit / rollback. Migrate existing Wasm-hosted SQLite consumers.

### Phase 5 — DuckDB

Move the Wasm-hosted DuckDB implementation onto the same substrate. **Critical falsification step.** If DuckDB requires substantial changes to `wasmos:data`, determine whether the abstraction was SQLite-shaped. Do not simply add exceptions until DuckDB passes.

### Phase 6 — Advanced tabular integration

After both engines stable: tabular-source, batch streams, Arrow, DuckDB virtual tables, component-backed table functions, predicate/projection pushdown.

---

## 34. Conformance tests

Engine-independent data conformance suite covering: null / integer boundaries / floating point / strings / binary / Unicode / decimal / dates+timestamps; zero rows / one row / large result sets / multiple batches; parameter binding; prepared statement reuse; transaction commit / rollback / implicit rollback on drop; statement destruction / result destruction / connection destruction; constraint errors / syntax errors / busy+locked errors; multiple connections; resource ownership / drop / instance destruction; component trap during query / host error during query.

---

## 35. Runtime abstraction tests

Explicitly to prevent Wasmtime leakage:

```text
database crate public API contains no wasmtime types
consumer can instantiate without Linker
consumer can instantiate without Store
consumer can use database without ResourceTable
database service has no dependency on Wasmtime adapter crate
```

Structural dependency direction:

```text
wasmos-data
     ↑
wasmos-sqlite
     ↑
wasmos-runtime

wasmos-runtime-wasmtime
     ↓
wasmos-runtime
```

No reverse dependency.

---

## 36. Performance benchmarks

Establish baselines before optimizing. Measure: query startup latency, rows/sec, batches/sec, bytes/sec; 1 / 100 / 10K / 1M rows; narrow / wide schema; small strings / large strings / BLOBs; prepared / unprepared execution; transaction throughput; component-boundary overhead vs. native engine baseline.

Especially: DuckDB native batch → WIT representation → consumer. Do not prematurely build zero-copy machinery without this evidence.

---

## 37. Explicit non-goals for v1

Do not implement: universal SQL dialect, ORM, query builder, distributed transactions, connection pooling, replication, sharding, Arrow as mandatory representation, generic database trait, Postgres integration, database migration framework, full DuckDB extension management, full SQLite extension API, cross-engine transactions, query optimizer, FDW framework.

**Do not allow this project to become another infrastructure expansion campaign.**

SQLite and DuckDB are being moved because existing dependency evidence has demonstrated that they are foundational WasmOS services. Advanced capabilities require equivalent evidence.

---

## 38. Repository structure

```text
wasmos/
  crates/
    data/
    runtime/
    runtime-wasmtime/
    sqlite/
    duckdb/
  wit/
    data/
    sqlite/
    duckdb/
  tests/
    data-conformance/
    sqlite-conformance/
    duckdb-conformance/
    runtime-embedding/

ducklink/     # native DuckDB embedding WasmOS
sqlitelink/   # native SQLite embedding WasmOS
```

Exact naming follows current WasmOS conventions.

---

## 39. Architectural invariants

1. WasmOS consumers never depend directly on Wasmtime.
2. Database services never expose engine runtime types.
3. `wasmos:data` describes tabular data, not SQL databases.
4. SQLite and DuckDB retain separate semantic interfaces.
5. Large result sets require bounded-memory consumption.
6. Row materialization is convenience, not ABI architecture.
7. WIT resources determine guest-visible resource lifetime.
8. Native SQLite/DuckDB embedding WasmOS is downstream of WasmOS, not part of the Wasm-hosted database implementation.
9. No SQLite- or DuckDB-specific runtime primitive may be added without demonstrating that it represents a general WasmOS concept.

---

## 40. Definition of done

Application code can conceptually do:

```rust
let wasmos = WasmOS::new();
let component = wasmos.load(bytes)?;
let instance = wasmos.instantiate(component).await?;
```

and the component can use `wasmos:sqlite` without the embedding application knowing anything about Wasmtime `Store` / `Linker` / `ResourceTable` / `WasiView` / `AsContextMut` / generated Wasmtime host glue.

DuckDB must subsequently work through the same runtime substrate without requiring the substrate to become DuckDB-specific.

At that point the pathological-but-valid case works architecturally:

```text
Native SQLite
    │
    └── embeds WasmOS
            │
            └── component
                    │
                    └── wasmos:sqlite
                            │
                            └── SQLite.wasm
```

The outer SQLite is a native host; the inner SQLite is a WasmOS service. Different architectural roles.

## Final implementation guidance

> **Do not treat the objective as "make SQLite work through WasmOS." Treat SQLite as a falsifier for the WasmOS runtime abstraction.**

Whenever implementation becomes difficult, classify the difficulty. If SQLite-specific → `wasmos:sqlite`. Typed tabular data → `wasmos:data`. Service discovery / instance state / resource ownership / capabilities / execution / lifecycle → fix the WasmOS runtime abstraction. `Store` / `Linker` / `ResourceTable` / `AsContextMut` → behind the Wasmtime engine adapter.

If the proposed solution is a `sqlite_*` method on the general WasmOS runtime, stop and determine which missing general abstraction SQLite has exposed.

That is the real payoff: SQLite and DuckDB become not merely foundational WasmOS services, but acceptance tests demonstrating that WasmOS has actually abstracted the WebAssembly engine.
