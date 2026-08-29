# Phase 4.3 — `SqlService` extraction: design + blocker

**Status:** design landed 2026-08-27; execution deferred to Phase 4.3.a with the decision below already made.
**Preceded by:** [Phase 4.2 transitive-consumer coupling inventory](./inventory-phase-4-transitive-consumers.md).

## Why extract at all

Phase 4.2 ranked `SqlService` extraction as the biggest single lever for draining `MIGRATION_EXCEPTIONS`: it drops the dev-dep for `wasmos-chronos-e2e`, `wasmos-scheduler`, and 2 of 3 tests in `wasmos-capability-authority`. Executing it correctly is worth the surgery.

## Discovery: `projections` is already extracted

Before writing new code, verify what's already in place. Result:

- `wasmos-runtime`'s `src/projections.rs` is a **12-line re-export shim** over `wasmos_sql_types::projections::{ProjectionProvider, SchemaDefinition, …, Value}`. Every existing `wasmos_runtime::projections::Value` reference in the workspace transparently resolves through the shim.
- `wasmos-runtime`'s `src/procedures.rs` is the same shape — a re-export shim over `wasmos_sql_types::procedures`.
- `wasmos-sql-types` has zero deps on `wasmos-runtime` and zero on `wasmtime`. It is already the portable-types crate.

So the type-level extraction that Phase 4.2 anticipated has been done. The blocker is `SqlService` itself, and `SqlService` alone.

## `SqlService` shape today

At `src/sql/mod.rs`:

```rust
pub struct SqlService {
    providers: Vec<Arc<dyn ProjectionProvider>>,                  //  portable — from wasmos-sql-types
    procedure_providers: Vec<Arc<dyn ProcedureProvider>>,          //  portable — from wasmos-sql-types
    sqlite: SqliteConn,                                            //  rusqlite; no wasmtime
    duckdb: DuckConn,                                              //  duckdb; no wasmtime
    table_engines: Mutex<HashMap<String, Engine>>,                 //  local enum; no wasmtime
    // …
    extensions: Vec<Arc<ExtensionInstance>>,                       //  <<< the blocker
}
```

Consumer test surface is small: `SqlService::new()`, `register_procedure_provider(Arc<dyn ProcedureProvider>)`, `procedures()`, `execute(&str) -> Result<QueryResult, SqlError>`. None of the three transitive consumers touches `register_extension` or the `extensions()` iterator.

## The `extensions` blocker

`extensions: Vec<Arc<ExtensionInstance>>` couples SqlService to two wasmtime consumers:

1. `src/sql_extensions/instance.rs::ExtensionInstance` **holds `Mutex<wasmtime::Store<SqlHostServices>>`** — per that module's own doc: "Stage 9c-2c grows this to hold a `Mutex<wasmtime::Store<SqlHostServices>>` + the ducklink `ExtensionInstance` returned by `load_component`." Direct wasmtime consumer.

2. `src/sql_extensions/services.rs::SqlHostServices` **implements `ducklink_runtime::extension::ExtensionServices`** — and `ducklink-runtime` is itself a wasmtime consumer (peer repo per Phase 0 inventory).

`sql_extensions/mod.rs` also re-exports `ducklink_runtime::extension::{ConfigError, ExtensionServices, LogField, LogLevel}` for downstream tests, so trimming the `use ducklink_runtime` is not enough — the pub surface is coupled too.

**No workspace consumer imports `wasmos_runtime::sql_extensions::*`.** The coupling is entirely internal to SqlService's own construction; nothing outside `wasmos-runtime` depends on that surface today.

## Design decision: **trait-inject `ExtensionInstance` behind a portable trait**

Land this pattern in Phase 4.3.a:

```rust
// In the new `wasmos-sql` crate:
pub trait SqlExtensionLifecycle: Send + Sync + 'static {
    /// Boot-time DuckDB installation hook. Called once when
    /// SqlService::refresh() sees the extension.
    fn install_into_duckdb(&self, conn: &duckdb::Connection) -> Result<(), SqlExtensionError>;

    /// Human-readable identifier for boot logs + telemetry.
    fn name(&self) -> &str;
}

pub struct SqlService {
    // … same shape as today, but:
    extensions: Vec<Arc<dyn SqlExtensionLifecycle>>,
    //                    ^^^^^^^^^^^^^^^^^^^^^^^^ was Arc<ExtensionInstance>
}

impl SqlService {
    pub fn register_extension(&mut self, ext: Arc<dyn SqlExtensionLifecycle>) { … }
    pub fn extensions(&self) -> impl Iterator<Item = &dyn SqlExtensionLifecycle> + '_ { … }
}
```

`wasmos-runtime` keeps `src/sql_extensions/` where it is today (with wasmtime + ducklink deps) and adds `impl SqlExtensionLifecycle for ExtensionInstance`. Every current `SqlService::new()`+`register_extension(concrete)` path continues working because `Arc<ExtensionInstance>: Arc<dyn SqlExtensionLifecycle>`.

## Files that move to `wasmos-sql`

Estimated. Roughly ~2200 lines net.

| From `src/` | Rough size |
|---|---|
| `sql/mod.rs` | 700 lines |
| `sql/parser.rs` | 430 |
| `sql/duckdb_adapter.rs` | 139 |
| `sql/sqlite_adapter.rs` | ~120 |
| `sql/helpers.rs` | ~150 |
| `sql/types.rs` | ~90 |
| `sql/shape.rs` | 59 |
| `sql/tests.rs` | 57 |

Cross-crate imports required inside `wasmos-sql`:

- `wasmos-sql-types = { workspace = true }` — ProjectionProvider, ProcedureProvider, Value, ColumnType, ProjectionError.
- `rusqlite`, `duckdb` — currently direct wasmos-runtime deps.
- `serde` for the row/column serialisation used in `QueryResult`.

Files that stay in `wasmos-runtime`:

- `src/sql_extensions/` — full — the wasmtime+ducklink-coupled part.
- `src/analytics.rs`, `src/bootstrap/{mod,util}.rs`, `src/providers_projection.rs` — internal SqlService consumers that use `crate::sql::…`; these switch to `wasmos_sql::…` on move.

Plus one new file: `src/sql_extensions/instance.rs` grows `impl wasmos_sql::SqlExtensionLifecycle for ExtensionInstance`.

## Backward-compatibility shim in `wasmos-runtime`

Mirror the pattern that projections + procedures use:

```rust
// src/sql.rs (or src/sql/mod.rs stays but becomes a shim)
pub use wasmos_sql::{SqlService, SqlError, QueryResult, Engine, /* … */};
```

Every existing `wasmos_runtime::sql::SqlService` import in the workspace (10+ sites across tests + `src/*`) continues working with zero change.

## Consumer migration (post-shim)

Each of the three transitive consumers drops `wasmos-runtime` dev-dep and adds `wasmos-sql`:

- `wasmos-chronos-e2e/Cargo.toml`: `wasmos-runtime = …` → `wasmos-sql = { workspace = true }`.
- `wasmos-scheduler/Cargo.toml`: same.
- `wasmos-capability-authority/Cargo.toml`: same for the two `sql.rs`/`projections.rs` tests; `network_connect_grant.rs` still needs `wasmos_runtime::internal::HostState` etc. — Phase 4.4 handles that separately.

Then their imports change: `use wasmos_runtime::sql::SqlService` → `use wasmos_sql::SqlService`. If we keep the wasmos-runtime shim, only the Cargo.toml + import path lines change; test bodies stay untouched.

## Drain effect

Immediately after Phase 4.3.a lands:

- `wasmos-chronos-e2e`: **drained** from `MIGRATION_EXCEPTIONS`.
- `wasmos-scheduler`: **drained**.
- `wasmos-capability-authority`: still on `MIGRATION_EXCEPTIONS` (network_connect_grant test blocks it); Phase 4.4 drains this.
- Cascade tails (`wasmos-chronos`, `wasmos-scheduler-compat`) remain until `wasmos-capability-authority` drains — Phase 4.4 completes their transitive drain simultaneously.

## Scope + risk

- **Scope:** ~2200 lines moved; ~1 new file (the `impl SqlExtensionLifecycle`); ~10 import path updates in the wasmos-runtime shim. New crate skeleton with duckdb + rusqlite direct deps (currently transitive through wasmos-runtime).
- **Test surface:** entire wasmos-runtime test suite + the three consumer test suites must stay green. The shim protects wasmos-runtime tests; consumer tests only change their `use` path.
- **Risk:** the DuckDB and SQLite pins currently sit at workspace level — same pins used by wasmos-sql-types (which has no engine dep today). Verify no version drift when the new crate takes them directly.
- **Non-risk:** the wasmtime abstraction. SqlService has zero wasmtime references itself; the extraction is orthogonal to the runtime-abstraction work.

## What Phase 4.3.a is NOT

- Not the extraction of `sql_extensions/`. That stays in wasmos-runtime.
- Not a migration of `SqlService`'s public API — every existing method carries over verbatim; only the extension-type parameter becomes a trait object.
- Not a fix for `wasmos-daemon`'s production coupling (audit_boot). Phase 4.5.

## Deferred decisions

- Whether wasmos-sql should be named `wasmos-sql` vs `wasmos-sql-service` vs `wasmos-sql-runtime`. Deferred to Phase 4.3.a landing PR.
- Whether the `duckdb` + `rusqlite` deps should be feature-flagged (`sqlite` / `duckdb`) in wasmos-sql so a consumer that only needs one engine can drop the other. Small win; deferred to Phase 4.3.b or later.

## Verification target for Phase 4.3.a

- `cargo test --workspace` green.
- `cargo run --bin scan -p wasmos-runtime-dep-check` shows exactly `wasmos-chronos-e2e` and `wasmos-scheduler` removed from the "Observed wasmtime consumers" list.
- `wasmos-runtime-dep-check::enforce` passes with `MIGRATION_EXCEPTIONS` updated (2 removals).
