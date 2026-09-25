# Phase 5 Slice C.1 — consumer inventory

**Status:** 2026-09-25 — inventory complete.

## Method

The plan's grep pattern:

```bash
grep -rln 'import.*execute\|import.*query\|sqlite-high-level\|wasmos:sql/session' \
    sqlink/extensions ducklink/extensions
```

## Raw hits

Eight files matched. Every hit is a false positive against the actual migration criterion (a wasm-guest that imports `wasmos:sql/session@1.0.0` or `wasmos:sqlite/session@1.0.0`):

| File | Real import | Not a migration target because |
|---|---|---|
| `sqlink/extensions/postgis-bridge/wit/world.wit` | `postgis:wasm/*` | Bridges postgis functions onto `sqlite:extension/minimal`. Doesn't execute SQL — it exports scalar functions the SQLite host calls back into. |
| `sqlink/extensions/eval/src/embed.rs` | `sqlite:extension/minimal` | Registers a `SELECT`-callable scalar function; the `execute` / `query` grep hits are in comments. |
| `ducklink/extensions/{autocomplete,mosaic,numstream,fieldbook,cron-driver-tool}-component/wit/duckdb-extension.wit` | `duckdb:extension@5.0.0` | Same shape on the DuckDB side — extension components that register callback-style scalar functions / virtual tables. Not SQL clients. |

## Real migration surface

**Empty.** Zero wasm-guest components in `sqlink/extensions/` or `ducklink/extensions/` import `wasmos:sql/session` or `wasmos:sqlite/session` today.

The 462 extensions target `sqlite:extension/*` (sqlink-internal) and `duckdb:extension@5.0.0` (ducklink-internal). Those are **callback registration** APIs — the extension exposes scalar functions / virtual-table modules that the SQL engine calls INTO during query execution. They are not SQL clients. They will not be migrated onto `wasmos:sqlite/session` because it's a different abstraction (SQL client, not SQL callback provider).

## Native-side Rust consumers of `wasmos-sql`

Separately from the wasm consumer question, the native Rust crate `crates/wasmos-sql` (`SqlService` — CALL/SELECT dispatch engine) has real consumers:

- `wasmos-capability-authority`
- `wasmos-chronos*` (admin-client, continuity, e2e, guest, girder-dispatcher, zenoh-workers, root)
- `wasmos-workflow`
- `wasmos-daemon`
- `wasmos-component-manager`
- `wasmos-data`

These depend on `wasmos-sql-types` (portable types crate — `ProjectionProvider`, `ProcedureProvider`, `Value`, ...) — a **completely different abstraction** from the WIT-facing `wasmos:sql/session`. `wasmos-sql-types` provides typed Rust registration surfaces for procedure providers; `wasmos:sql/session` is a WIT client interface. They do not conflict.

## Implications for Slice C

- **C.3 (SQLite extension migration) and C.4 (DuckDB extension migration) are dry.** There is no consumer surface to migrate. The 50-80 extensions the plan anticipated do not exist — the plan's estimate confused SQL-callback extensions (462, don't migrate) with SQL-client consumers (0).
- **C.2 (wasmos:sql reconciliation) is preemptive.** The compatibility layer (C.2.a) has no consumers to serve today. Building it now is speculative work — reasonable if the intent is to future-proof the runtime for guest components that WOULD want a cross-engine session shape.
- **C.5 (default-registry wiring) is a small hook** that lands `wasmos-sql-compat` under `wasmos:sql/session@1.0.0` in the wasmos-runtime's default `ServiceRegistry`. Independent of consumer surface — good hygiene for when consumers appear.
- **C.6 (retire sqlink-external WIT surface) is documentation only** — the WITs referenced there are sqlink-internal callback APIs the migration argument doesn't touch.

## Recommendation

- Land C.2.a's compat layer + C.5 registry hook speculatively — cheap, correct, unblocks future consumers.
- Skip C.3 + C.4 outright — the migration surface is empty. Reopen when a real consumer materialises.
- Skip C.6 — the external-facing WITs there are sqlink-internal and don't have wasmos-visible consumers to migrate.
