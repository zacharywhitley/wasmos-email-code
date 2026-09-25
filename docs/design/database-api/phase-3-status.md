# Phase 3 — `wasmos:data@1.0.0`

**Status:** LANDED 2026-09-25.

**Charter (design §33 Phase 3):** implement `value` / `schema` / `batch` / `result-set` / `database-error`. No Arrow. No virtual tables. Exhaustive round-trip tests across the component boundary. Correctness first (design §12, §36).

## What landed

- `wit/deps/wasmos-data/data.wit` — the `wasmos:data@1.0.0` package. Two interfaces:
  - `types` — every scalar shape + the schema + batch + error taxonomy:
    - Time payloads: `date-value`, `time-value`, `timestamp-value`, `timestamp-tz-value` (fixed-offset zoned).
    - `decimal-value` — arbitrary-precision decimal as `{ unscaled-value: string, scale: u8 }`.
    - `variant value` — 20 arms covering SQL's usual scalars + the design's §10 shape.
    - `enum data-type` — one arm per payload-carrying `value` variant; used by `column.data-type`.
    - `record column`, `record schema`.
    - `record column-data` — `values: list<option<value>>`. Columnar in access pattern, boxed in representation (design §12 correctness baseline; typed columnar arms are a Phase 6 follow-on if evidence supports it).
    - `record batch` — `{ columns: list<column-data>, row-count: u64 }`.
    - `record database-error` + `enum error-category` (17 categories).
  - `result-set` — the streaming resource:
    - `resource result-set { schema; next-batch }` per design §13. `next-batch()` returns `result<option<batch>, database-error>` — `some(batch)` while more rows exist, `none` at end-of-stream (idempotent), or an error.

- `crates/wasmos-data/` — Rust mirror crate. Every WIT type has a `#[derive(WitBridge / WitRecord / WitVariant / WitEnum)]` mirror; consumer types are `Debug + Clone + PartialEq` (with `Hash + Eq` on time / decimal / enum shapes). Convenience helpers:
  - `DataType::of(&Value)` — returns the type discriminator (or `None` for `Null`).
  - `Schema::empty()`, `Schema::width()`.
  - `ColumnData::empty()`, `ColumnData::from_values(...)`, `ColumnData::row_count()`, `ColumnData::validate_against(data_type)` — opt-in per-row type check.
  - `Batch::empty()`, `Batch::validate(expected_column_count)` — checks each column has `row_count` values.
  - `BatchInvariant` enum for validation failures.
  - `DatabaseError::new(cat, msg)` + `.with_engine_code(...)` + `.with_detail(...)` builder + `impl Display + Error`.

- 19 conformance tests inside `wasmos-data`, all green:
  - `data_type_of_null_is_none`, `data_type_of_every_scalar` — every payload-carrying arm.
  - `empty_schema_width_zero`, `schema_width_reports_column_count`.
  - `column_data_validate_all_matching`, `column_data_validate_null_only`, `column_data_validate_type_mismatch`.
  - `empty_batch_validates`, `batch_validate_matching`, `batch_column_count_mismatch`, `batch_row_count_mismatch`.
  - `database_error_builder`.
  - Round-trip via `WitBridge`: `value_wit_roundtrip_null`, `value_wit_roundtrip_every_scalar` (12 scalars incl. `Decimal`, `Bytes`, `TimestampTz` with negative offset), `schema_wit_roundtrip`, `batch_wit_roundtrip_many_batches_shape` (3 batches), `database_error_wit_roundtrip`, `every_error_category_roundtrips` (all 17), `every_data_type_roundtrips` (all 19).

## What Phase 3 deliberately doesn't do

- **No `result-set` resource host implementation.** The WIT surface is authored; a Rust host that services `next-batch` is only useful once a `wasmos:sqlite` or `wasmos:duckdb` engine service is wired. That lands in Phase 4.
- **No Arrow / no typed columnar arms** (design §26, §12). Design §36 mandates evidence-driven optimisation: we need `native batch → WIT → consumer` measurements before spending on zero-copy.
- **No `tabular-source`** (design §15-16). Phase 6.
- **No reconciliation with `wasmos:sql@1.0.0`.** That existing package (rows-as-lists) stays live for its current consumers; Phase 4 (`wasmos:sqlite`) will decide whether to migrate consumers off it or keep it as a compatibility layer over the new engine services.

## Verification

- `wasmos-data` — 19 tests, 0 failures, 0 warnings.
- `wasmos-runtime-api` — 369/369 unchanged (additive; new crate depends on runtime-api's WitBridge derives).
- `girder-runtime + girder-wasmtime` — 74/74 unchanged.

## Design invariants held

- **§2.1** (Wasmtime is an implementation detail) — `wasmos-data`'s only workspace dep is `wasmos-runtime-api`, which itself is wasmtime-free.
- **§2.5** (streaming is fundamental) — `result-set.next-batch()` is the primary query surface; `list<row>` never appears.
- **§2.6** (preserve columnar execution) — `column-data` is per-column, not per-row. Row materialisation is an SDK concern.
- **§3** (`wasmos:data` describes tabular data, not SQL databases) — zero SQL types. No connection / statement / transaction. No engine-specific type extensions.
- **§4** (SQLite and DuckDB retain separate semantic interfaces) — enforced by omission. `wasmos:data` alone can't stand up either engine.

## Structural dependency direction (design §35)

Post-Phase-3:

```text
wasmos-data
     ↑
(future) wasmos-sqlite
     ↑
wasmos-runtime-api
     ↑
wasmos-runtime-wasmtime-v48
```

No reverse dependency. `wasmos-data` sits at the bottom of the DB stack; every engine-specific crate depends on it (once Phase 4+ land), not the other way round.

## What Phase 4 has to build

Phase 4 (`wasmos:sqlite`):

1. Author `wit/deps/wasmos-sqlite/sqlite.wit` — the `wasmos:sqlite@1.0.0` package with the `database` / `connection` / `statement` / `transaction` resources per design §18-22, using `wasmos:data`'s `value` / `schema` / `batch` / `database-error` for row + error transport.
2. `crates/wasmos-sqlite/` Rust crate with a `SqliteService: wasmos_runtime_api::Service` impl. Backing: `rusqlite` (native driver, host-side). Register on a `ServiceRegistry`; guest components import `wasmos:sqlite/session`.
3. Migrate `sqlink/wit/sqlite-high-level.wit` guest consumers — either flip them to `wasmos:sqlite` or provide a compatibility adapter, per whichever the specific consumer is.
4. Reconcile with `wasmos:sql@1.0.0`. Options: leave alone (consumers keep using it for cross-engine SELECT/CALL), or migrate to a compatibility service over `wasmos:sqlite` + `wasmos:duckdb`. Decide when Phase 4 code is landing, not now.
5. Round-trip integration test: a component imports `wasmos:sqlite/session` and issues `execute` + `query`; the host `SqliteService` opens an in-memory SQLite and services the calls; the batch flows back through `wasmos:data.result-set`.

Blocked-on-Phase-4: Phase 5 (DuckDB — the falsification step).
