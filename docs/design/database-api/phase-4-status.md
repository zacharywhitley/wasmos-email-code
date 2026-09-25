# Phase 4 — `wasmos:sqlite@1.0.0` (Slice A)

**Status:** Slice A LANDED 2026-09-25. Slice B (WIT resource dispatch) + Slice C (consumer migration) deferred; scope decision below.

**Design charter (§33 Phase 4):** "database / connection / statement / transaction / result-set + execute / query / prepare / commit / rollback. Migrate existing Wasm-hosted SQLite consumers."

Given the design's own warning against turning this into an infrastructure expansion campaign (§37) and the fact that Phase 5 (DuckDB) needs to falsify the shape before Phase 4 is fully wired, this delivery is sliced.

## Slicing

### Slice A — WIT contract + Rust backend + tested shape (2026-09-25, this landing)

- Full `wasmos:sqlite@1.0.0` WIT contract at `wit/deps/wasmos-sqlite/sqlite.wit`. Every resource + method the design mandates:
  - `resource database { connect }` — design §19.
  - `resource connection { execute, query, prepare, begin }` — design §20.
  - `resource statement { parameter-count, schema, execute, query }` — design §21.
  - `resource transaction { execute, query, prepare, commit, rollback }` — design §22 (drop-rollback invariant is a host obligation, spelled out in the WIT doc-comment).
  - Records: `execution-result`, `enum transaction-mode { deferred, immediate, exclusive }` — design §20 + §22.
  - Uses `wasmos:data.value` / `schema` / `database-error` for all row + error transport.
  - `world sqlite { import session }` for guest components.

- `crates/wasmos-sqlite/` Rust crate. Zero wasmtime dep (design invariants §2.1 + §35). Deps: `wasmos-data` + `wasmos-runtime-api` + `rusqlite`.
  - `SqliteConfig::in_memory()` / `SqliteConfig::file(path)`.
  - `SqliteBackend` — real `rusqlite::Connection` behind `Mutex<>` inside `Arc<>`. `open` / `execute` / `query`.
  - `SqliteService` — `impl wasmos_runtime_api::Service` returning `INTERFACE_NAME = "wasmos:sqlite/session@1.0.0"`. **Slice A's `bind()` is a documented no-op** — the WIT-resource-dispatch pattern for database / connection / statement / transaction resources needs its own design pass (Slice B).
  - Value conversion: `wasmos_data::Value ↔ rusqlite::types::Value` with lossless S/U8-32 → S64 widening, U64 range check, temporal → ISO-8601 string, Decimal → engine-carried string form.
  - Error classification: `rusqlite::Error → DatabaseError` maps ConstraintViolation → Constraint, DatabaseBusy → Busy, ReadOnly/PermissionDenied → PermissionDenied, CannotOpen/DiskFull/SystemIoFailure → Io, DatabaseCorrupt → Corrupt, Interrupted/Aborted → Cancelled, SqlInputError/InvalidQuery → Syntax, TypeMismatch/InvalidParameter → InvalidParameter, ExecuteReturnedResults → InvalidState, QueryReturnedNoRows → NotFound, other SQLite failures → Engine (with `engine_code` carrying the SQLite label).

- 15 tests, all green:
  - `open_in_memory_ok`, `execute_create_table_ok`, `insert_reports_rows_affected_and_last_id`.
  - Query flow: `query_empty_table_returns_empty_batch`, `query_three_rows_returns_batch`.
  - NULL: `null_bind_and_read_roundtrip`.
  - Types: `integer_range_boundaries` (i64::MIN through i64::MAX), `float_and_string_bind_roundtrip`, `blob_bind_roundtrip`, `u64_overflow_rejected`.
  - Errors: `syntax_error_categorised`, `constraint_violation_categorised` (with engine-code carrying SQLite's "Constraint" label).
  - Service: `service_registers_under_expected_interface`, `service_binds_through_registry`.
  - Schema: `schema_infers_types_from_first_non_null` (SQLite's dynamic typing means declared column types are often missing; the backend infers from first non-null value per column).

### Slice B — WIT resource dispatch (deferred)

The WIT surface has four resources (`database`, `connection`, `statement`, `transaction`). Each resource has a host-side identity + a lifecycle. Wiring them requires:

1. A `HostCall` handler under `INTERFACE_NAME` that dispatches by method name — `session.database.connect`, `session.connection.execute`, etc.
2. A `wasmos_runtime_api::ResourceTable`-backed per-instance registry storing `SqliteBackend`-owned connection / statement / transaction handles keyed by opaque `u32` ids.
3. Ownership plumbing so `resource-drop` notifications free the SQLite side (finalise statement, close connection, roll back active transaction — the design §22 invariant).
4. The `wasmos:data/result-set.next-batch` streaming shape — the host holds an in-progress `rusqlite::Rows` iterator behind a resource, servicing `next-batch()` calls one batch at a time. Slice A materialises the whole result set into one batch; Slice B streams.

Slice B is a self-contained deliverable. Landing it separately keeps this diff reviewable AND lets Phase 5 (DuckDB) start on the Slice A shape — if the DuckDB engine service reveals `wasmos:data` needs revisions, we know before spending Slice B's wiring effort.

### Slice C — consumer migration (deferred)

Existing SQLite consumers today either use `sqlink:wasm/high-level` (in-Wasm SQLite CLI + extensions) or `wasmos:sql/session` (the pre-Phase-3 SQL wire). Migrating them onto `wasmos:sqlite/session` is straightforward but affects ~230 sqlink extension components + every current `wasmos:sql/session` client. Slice C bundles the migration once Slices A + B are stable and Phase 5's DuckDB delivery has confirmed the `wasmos:data` shape.

## Verification

- `wasmos-sqlite` — 15/15 tests green.
- `wasmos-data` — 19/19 unchanged.
- `wasmos-runtime-api` — 369/369 unchanged.
- Cross-crate aggregate: **runtime-api + data + sqlite = 403/403** green.

## Design invariants held

| Invariant | Slice A evidence |
|---|---|
| §2.1 no Wasmtime types in the public database surface | `wasmos-sqlite`'s public API — `SqliteConfig`, `SqliteBackend`, `SqliteService`, `ExecutionResult`, `QueryResult` — carries zero wasmtime types. |
| §2.5 streaming fundamental | WIT contract returns `result-set` from `connection.query` / `statement.query` / `transaction.query`. Slice A's Rust backend materialises to a single batch as a pragmatic implementation choice; Slice B replaces this with streaming behind the same WIT surface. |
| §3 wasmos:data is tabular data, not SQL | `wasmos-sqlite` depends on `wasmos-data`; `wasmos-data` has no reverse dep. `cargo tree` clean. |
| §4 SQLite and DuckDB retain separate semantic interfaces | `wasmos-sqlite` has zero DuckDB code. DuckDB gets its own peer crate in Phase 5. |
| §5 large result sets bounded-memory | **Not yet held**. Slice A's `QueryResult` materialises the whole result set. Slice B addresses this. |
| §7 (WIT resources determine guest-visible resource lifetime) | Held in the WIT contract; Slice B wires the host obligation. |
| §35 database service has no dep on the Wasmtime adapter crate | `Cargo.toml` shows zero `wasmos-runtime-wasmtime-*`. Only workspace deps: `wasmos-data`, `wasmos-runtime-api`, `rusqlite`. |
| §9 no SQLite-specific runtime primitive | `wasmos-runtime-api` is unchanged. |

## What Phase 5 has to build (starts now)

`wasmos:duckdb@1.0.0` peer of `wasmos:sqlite`:

1. WIT at `wit/deps/wasmos-duckdb/duckdb.wit` — same shape (database / connection / statement / transaction) + design §25's `create-appender` on `connection`.
2. `crates/wasmos-duckdb/` — mirror of `wasmos-sqlite`. Backing: `duckdb` crate (native driver).
3. Same test suite (per-scalar-type coverage, null handling, error classification, service registration).
4. **The falsification step.** If DuckDB requires additions to `wasmos-data`, that's evidence the shape was SQLite-biased. Do not paper over — go back and revise `wasmos-data` before proceeding.

Concretely: DuckDB has richer native types (decimals, lists, structs, maps, blobs with schema). Slice A already carries decimal in `wasmos-data.Value` and non-typed collections via `Value::Bytes` for now. If DuckDB's LIST or STRUCT types demand first-class WIT surface, that's the exact scope-expansion trigger the design warned about — revisit `wasmos-data`.

If Phase 5 completes with no `wasmos-data` changes, the abstraction is holding. That's the payoff the design promised: "SQLite and DuckDB become not merely foundational WasmOS services, but acceptance tests demonstrating that WasmOS has actually abstracted the WebAssembly engine."

## Slice A summary

- **In:** WIT contract, backend, service impl skeleton, native-side value/schema/error/batch flow, comprehensive unit tests.
- **Out:** WIT resource dispatch through host handlers (Slice B), streaming result-set (Slice B), consumer migration (Slice C).
- **Blocked-on:** nothing — Phase 5 can proceed against Slice A.
