# Phase 1 — Runtime leakage inventory

**Status:** LANDED 2026-09-25.

**Purpose (per `design.md` §33 Phase 1):** identify every use of Wasmtime types (`Store`, `Linker`, `ResourceTable`, `AsContext*`, `WasiView`, engine component, generated linker glue, manual resource destruction, sync/async branching) across the existing SQLite/DuckDB integration surface. Classify each as `runtime` / `instance` / `service` / `resource` / `capability` / `engine-adapter`.

## Method

Ran a systematic grep across every WasmOS-side surface that touches SQLite or DuckDB:

- `wasmos/crates/wasmos-sql/` — the `SqlService` CALL/SELECT engine (extracted from wasmos-runtime per ADR-0029 Phase 4.3.a)
- `wasmos/crates/wasmos-sql-types/` — portable value + column types
- `wasmos/crates/wasmos-chronos/src/store_sqlite/`, `store_sqlite_wit.rs` — chronos's SQLite-backed event store
- `wasmos/sqlink/` — the wasm-hosted SQLite implementation (extracted 2026-09-24; ~230 extension components + CLI)
- `wasmos/ducklink/` — the wasm-hosted DuckDB implementation (extracted 2026-09-24; ~232 extension components)
- `wasmos/wit/deps/wasmos-sql/sql.wit` — the canonical WasmOS SQL WIT surface

Grep terms: `wasmtime::`, `wasmtime_wasi`, `ResourceTable`, `AsContext`, `AsContextMut`, `Caller`, `WasiView`.

## Finding 1 — Wasmtime leakage across the WasmOS-hosted database surface: essentially zero

Every WasmOS-side crate that touches SQLite or DuckDB is already wasmtime-clean:

| Crate | wasmtime refs | Classification |
|---|---|---|
| `wasmos-sql/src/lib.rs` | 2, both in doc-comments describing an external consumer's `ExtensionInstance` (which lives in `wasmos-runtime`, owns `Mutex<wasmtime::Store>` internally, and reaches this crate only via the portable `SqlExtensionLifecycle` trait) | **not a leak** — engine-adapter reference is inside the *description* of the trait boundary, not the trait itself |
| `wasmos-sql/src/{types.rs, service.rs, sqlite_adapter.rs, duckdb_adapter.rs, parser.rs, shape.rs, helpers.rs}` | 0 | clean |
| `wasmos-sql-types/` | 0 | clean |
| `wasmos-chronos/src/store_sqlite*` | 0 | clean |
| `sqlink/cli/`, `sqlink/sqlink-cli-argv/`, all 230 `sqlink/extensions/*` | 0 | clean (wasm implementations — guest-side, no host embedding) |
| `ducklink/crates/ducklink-cli`, `ducklink/crates/ducklink-loader`, all 232 `ducklink/extensions/*`, `ducklink/handlers/echo-handler` | 0 | clean (wasm implementations — guest-side) |

**The forcing-function premise in the design doc (that the SQLite migration would expose Wasmtime plumbing) turns out to have been already-paid work.** ADR-0029 Phase 4.3.a (the wasmos-sql extraction) landed exactly this isolation. Every consumer that wanted `SqlService` used to pull `wasmos-runtime` and transitively wasmtime; that chain is broken.

## Finding 2 — The `wasmos:sql@1.0.0` WIT surface exists but doesn't match the design's streaming shape

At `wit/deps/wasmos-sql/sql.wit`:

```wit
package wasmos:sql@1.0.0;

interface types {
    use wasmos:relational-projection/types@1.0.0.{value};
    record row { values: list<value>; }
    record query-result {
        column-names: list<string>,
        rows: list<row>,           // ← full materialisation
        rows-affected: u64,
    }
    variant sql-error {
        syntax(string), not-found(string), unauthorized(string),
        invalid-argument(string), conflict(string),
        resource-exhausted(string), internal(string),
    }
}

interface session {
    resource connection {
        prepare, execute, cancel, close
    }
    resource statement {
        execute, close
    }
}
```

**Classification:** `service`.

**Gap vs. design:**

- **Design invariant §2.5 (streaming is fundamental):** `query-result.rows: list<row>` forces the whole result set into a single wire-transferred `list`. Design mandates `resource result-set` with `next-batch: func() -> result<option<batch>, database-error>` semantics.
- **Design §11–12 (schema + batch):** no `schema` or `batch` records. Column names are strings on `query-result`; no per-column type / nullability metadata; no columnar transport unit.
- **Design §17 (error model):** existing `sql-error` has 7 variants; design's `database-error` has 17 categories + preserved `engine-code` + `detail`. Fidelity gap: existing error swallows engine diagnostics.
- **Design §22 (transactions):** no `resource transaction`; the existing surface is one-shot execute or connection-scoped prepare.

## Finding 3 — SQLite guest-side WIT under `sqlink:wasm` rather than `wasmos:sqlite`

At `sqlink/wit/sqlite-high-level.wit` + `sqlite-low-level.wit`:

```wit
// sqlite-high-level.wit
interface high-level {
    variant value { null, integer(s64), real(f64), text(string), blob(list<u8>), }
    record database-error { code: s32, extended-code: s32, message: string, }
    record row { columns: list<value>, }
    record query-result { column-names: list<string>, rows: list<row>, }
    // …
}
```

At `sqlink/wit/sqlite-low-level.wit`: C-style handles (`db-handle = u64`, `stmt-handle = u64`), full SQLite result-code enum, direct `sqlite3_*`-style calls.

**Classification:** `service` (WIT contract; not runtime plumbing).

**Gap vs. design:**

- **Package namespace:** `sqlink:wasm@0.1.0`, not `wasmos:sqlite@1.0.0`. The design mandates the `wasmos:sqlite` namespace to signal that SQLite is a WasmOS service, not a sqlink-specific artifact.
- **Value type coverage:** 5 variants (null, integer, real, text, blob) — SQLite's dynamic type system. Design's `wasmos:data` value is the broader 20-variant surface (boolean, sized ints, decimals, dates, UUIDs, etc.) shared across SQLite + DuckDB. `wasmos:sqlite`'s connection/query surfaces should still USE `wasmos:data.value`, not redefine a SQLite-flavoured one.
- **Streaming:** same as Finding 2 — `query-result.rows: list<row>`. Full materialisation. No batch, no result-set resource, no schema record.
- **Transactions, prepared statements:** the low-level surface has C-style prepare/step, but no `resource statement` / `resource transaction` matching design §21–22.

## Finding 4 — DuckDB WIT is fragmented across 232 extension components; no unified `wasmos:duckdb` package

Every `ducklink/extensions/*-component/` carries its own local WIT (`duckdb-extension.wit`, `runtime.wit`, `catalog.wit`, etc.). Example from `autocomplete-component/wit/duckdb-extension.wit`:

```wit
package duckdb:extension@5.0.0;
world duckdb-extension {
    import runtime; import config; import logging; import catalog; import files;
    import query;
    export guest; export callback-dispatch;
}
```

**Classification:** `service` (WIT contract) + `capability` (each extension declares its own capability requirements).

**Gap vs. design:**

- No unified `wasmos:duckdb@1.0.0` package with the `database` / `connection` / `statement` / `transaction` / `result-set` resource hierarchy from design §24.
- No `create-appender` (design §25). The DuckDB Appender API (which is intrinsically more important to DuckDB than SQLite) has no WIT surface anywhere in the tree.
- Extension WITs are point-solutions per capability (`autocomplete`, `postgis`, `sqlitecompat`, etc.), not a WasmOS-level database interface. They're the RIGHT shape for host-imports the extension consumes, but they're the WRONG level for guest components that just want to run a query.

## Finding 5 — No `Runtime::builder().service(sqlite).service(duckdb)` host-facing surface

Grep for that pattern across `wasmos/crates/`, `wasmos/runtime/`: **zero matches.**

Today's shape (`wasmos_runtime_api::Runtime`):

```rust
let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default())?;
let component = runtime.compile_component(source, opts).await?;
let ctx = ExecutionContext::new()
    .with_host_imports(host_imports_composite)      // per-instance!
    .with_consumer_state(state)
    .with_epoch_callback(callback);
let instance = runtime.instantiate(&component, ctx).await?;
```

Services are per-instance `HostImports` composites the caller assembles at spawn time. Girder builds them with `build_actor_host_imports_composite() + install_tvm_imports_per_actor_budget() + extra_host_imports_snapshot()`. This works — but every consumer that wants SQLite gets to reinvent "how do I compose the wasmos:sql host handler onto my execution context".

**Classification:** `service` (missing).

**Gap vs. design:** design §4.1 + §7 + §28 propose a `Service` trait plus `Runtime::register_service` such that:

1. The runtime holds a service registry (independent of any single instance);
2. On instantiate, the runtime inspects the component's imports and binds registered services automatically;
3. Consumers no longer construct `HostImports` composites by hand;
4. The Wasmtime linker manipulation is inside the engine adapter, not the caller.

## Finding 6 — Runtime substrate abstractions (`Runtime`, `Component`, `Instance`, `InstanceContext`) already exist

The design's §4–§6 propose Runtime / Component / Instance types. These exist:

| Design concept | Existing type | Status |
|---|---|---|
| Runtime | `wasmos_runtime_api::Runtime` (trait) + `WasmtimeV48Runtime` (impl) | Match |
| Component | `wasmos_runtime_api::CompiledComponent` (Arc-backed opaque) | Match |
| Instance | `wasmos_runtime_api::Instance` / `ModuleInstance` | Match |
| InstanceContext | `wasmos_runtime_api::ExecutionContext` (partial — carries host_imports, consumer_state, limits, epoch_callback, shared_memory_imports, core_imports; missing: service state, capability set) | **Partial** |
| Service registry | — | **Missing** (per Finding 5) |
| Engine adapter | `wasmos-runtime-wasmtime-v48` | Match; already covers girder / fortunecookie / feature-creature / wasm-machine consumers per ADR-0029 |
| ResourceTable hidden inside adapter | `AdapterHostState` inside v48 adapter | Match |

**Classification:** `runtime` (mostly landed) + `service` (missing).

## Classification summary

Per the design's Phase 1 taxonomy:

| Category | Findings |
|---|---|
| **runtime** | Runtime / Component / Instance / engine adapter — **already landed** through ADR-0029. Wasmtime leakage in the DB-adjacent crates is essentially zero. |
| **instance** | `ExecutionContext` covers most of what design §29's `InstanceContext` proposes. Gaps: no explicit `services: ServiceState` slot, no explicit `capabilities: CapabilitySet` slot (capability handling today happens via `HostImports` composition rather than a dedicated field). |
| **service** | **Biggest gap.** Three things missing: (1) `wasmos:data@1.0.0` WIT package (streaming batch + schema + result-set resource); (2) `wasmos:sqlite@1.0.0` unified WIT namespace to replace `sqlink:wasm.high-level` / `sqlink:wasm.low-level` for the guest surface; (3) `wasmos:duckdb@1.0.0` unified WIT namespace so DuckDB guests aren't consuming 232 per-extension WIT trees. Plus the `Service` trait + `Runtime::register_service` host-facing shape. |
| **resource** | The design's §8 + §30 resource abstraction is partially in place — `wasmos_runtime_api::Instance` hides `ResourceTable` behind opaque handles. What's missing is the guest-visible `resource database` / `resource connection` / `resource statement` / `resource transaction` / `resource result-set` WIT resources for SQLite + DuckDB. |
| **capability** | The `wasmos-capability` framework exists; the design's §19 `sqlite.open(storage-capability)` shape (capability-based construction, no direct filesystem paths) is not yet wired for SQLite — today SQLite either runs in-memory or opens a file path directly. Not in scope for Phase 1. |
| **engine-adapter** | Everything wasmtime-specific already lives in `wasmos-runtime-wasmtime-v48`. Confirmed by grep. |

## What Phase 2 actually has to build

Given Findings 1–6, Phase 2's scope contracts significantly from the design's original conception. The runtime substrate is largely in place. What Phase 2 has to add:

1. **A `Service` trait and `Runtime::register_service` method** on `wasmos_runtime_api::Runtime`. When a component is instantiated, the runtime resolves the component's `wasmos:*` imports against registered services rather than requiring the caller to build a per-instance `HostImports` composite.
2. **A `services: ServiceState` slot on `ExecutionContext`** (or an equivalent side-band) so per-instance service configuration (e.g. which database file this instance's SQLite service opens) can flow in.
3. **A prototype that proves it:** a minimal component that imports one service and runs through `Runtime::instantiate` without the caller touching `HostImports`.

**Not in Phase 2:** anything database-shaped. Phases 3–5 land `wasmos:data`, `wasmos:sqlite`, `wasmos:duckdb`; Phase 2 is a pure runtime substrate delivery.

## What Phase 3 has to build

Once Phase 2 lands:

1. Author `wasmos:data@1.0.0` WIT package: `value` variant (design §10), `column` / `schema` records (§11), `column-data` / `batch` records (§12), `resource result-set` with `schema` / `next-batch` (§13), `database-error` record (§17).
2. Rust mirror types in a `wasmos-data` crate (matching the design's `wasmos/crates/data/` slot in §38).
3. Round-trip conformance tests across the component boundary — every scalar type, empty / one-row / many-batches result sets, drop-releases-underlying-statement, etc.

## What Phase 4 has to build

Once Phase 3 lands:

1. Author `wasmos:sqlite@1.0.0` WIT (`database` / `connection` / `statement` / `transaction` resources — design §18–§22).
2. Reconcile with the existing `wasmos:sql@1.0.0` package: either DEPRECATE it and migrate consumers to `wasmos:sqlite` (if there are no cross-engine consumers), or KEEP it as a compatibility layer over `wasmos:sqlite` + `wasmos:duckdb` for consumers that genuinely don't care which engine they hit.
3. Move `sqlink/wit/sqlite-high-level.wit` + `sqlite-low-level.wit` behind `wasmos:sqlite`. The `sqlink:wasm` namespace should stay only for engine-internal wiring (extension loader, dispatch, etc.) — not the SQL surface a client component consumes.
4. Reconcile with `wasmos-sql/src/{sqlite_adapter,duckdb_adapter}.rs`: these adapters route CALL/SELECT through native `rusqlite` and `duckdb-rs` crates. They can stay as they are (design §35 forbids Wasmtime leakage into `wasmos-sqlite`, but doesn't require the native driver route through Wasmtime — the native driver already runs directly on the host). What flips is the WIT surface consumers speak.
5. Migrate the concrete `wasmos-hosted` SQLite consumers (identified by grepping for `wasmos:sql/session.connection` imports) onto `wasmos:sqlite`.

## What Phase 5 has to falsify

Once Phase 4 lands, port the ducklink DuckDB path onto the same `wasmos:data` result-set / batch shape. **Any place where DuckDB requires substantial changes to `wasmos:data` is a signal that Phase 3's substrate was SQLite-shaped.** Do not paper over — go back and revise `wasmos:data`.

## What Phase 6 covers (out of scope for this campaign)

`tabular-source` + `scan-request`, batch streams (`stream<batch>` under WASI 0.3), Arrow interchange, DuckDB replacement scans, component-backed table functions, predicate/projection pushdown. Only after both engines are stable. **These require independent dependency evidence per design §37; do not build speculatively.**

## Recommendation

Phase 1 evidence supports proceeding to Phase 2 with a tight scope:

- **In:** `Service` trait + `Runtime::register_service` + a prototype-driven component instantiation that touches no `HostImports` composition on the consumer side.
- **Out:** anything SQLite- or DuckDB-shaped; every WIT package rename; every WIT contract migration.

Success criterion for Phase 2 (design §33): a simple component can be instantiated with a WasmOS service without application code touching `Store` or `Linker`. The prototype is a falsifier — build the smallest possible service (`wasmos:hello/greet` or similar), register it, instantiate a component that imports it, assert the call succeeds. Only then move to Phase 3.
