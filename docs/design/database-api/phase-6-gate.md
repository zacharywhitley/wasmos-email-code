# Phase 6 — advanced tabular integration: gate + concrete work plan

**Status:** deliberately not started 2026-09-25. See "the gate" below.

## The design's own guidance

Design §33 Phase 6:

> Only after both engines are stable, investigate: tabular-source / batch streams / Arrow / DuckDB virtual tables / component-backed table functions / predicate pushdown / projection pushdown.

Design §37 (non-goals):

> Do not implement in the initial campaign: universal SQL dialect, ORM, query builder, distributed transactions, connection pooling, replication, sharding, Arrow as mandatory representation, generic database trait, Postgres integration, database migration framework, full DuckDB extension management, full SQLite extension API, cross-engine transactions, query optimizer, **FDW framework**.
>
> **Do not allow this project to become another infrastructure expansion campaign.**

Design final guidance:

> **Do not treat the objective as "make SQLite work through WasmOS." Treat SQLite as a falsifier for the WasmOS runtime abstraction.**

## The gate

Phase 6 starts when a real WasmOS consumer surfaces a workload that Slices A/B/C can't serve. That evidence has three shapes:

1. **`tabular-source`** — a component that exports a table for DuckDB to JOIN against. Blocker: a real use case (e.g. "join Chronos telemetry against NPI provider terminology, but the terminology isn't in DuckDB — it lives behind a `wasmos:npi/lookup` service").
2. **Arrow-native transport** — a component that needs zero-copy columnar transport, evidenced by profiling the current wasmos:data materialised-batch path against a real workload and observing an unacceptable overhead. Design §36 mandates the profiling comes first.
3. **DuckDB virtual tables / table functions** — a component that wants to expose itself AS a DuckDB table, backed by wasmos capability data. Related to (1) but engine-specific.

**Absent one of these evidence signals, Phase 6 is inappropriate to start.** The design explicitly says "advanced capabilities require equivalent evidence" (§37).

## What Phase 6 would build, once gated in

Ordered by dependency:

### 6.a — Batch streaming (WASI 0.3 `stream<batch>`)

WASI 0.3 (nightly `wasm32-wasip3`, per memory `project_wasip3_target_validation`) introduces native `stream<T>` types. When wasmos-runtime-api adds the streaming primitive:

- `wasmos:data.result-set` gains a `stream: func() -> stream<batch>` method alongside `next-batch`.
- Consumers on WASI 0.3 use the stream shape; consumers on WASI 0.2 stick with `next-batch()`.
- Same host handler produces both — the streaming variant is a thin adapter over the same rusqlite/duckdb `Rows` iterator.

Estimated scope: **~200 lines** in each of wasmos-data / wasmos-sqlite / wasmos-duckdb once wasmos-runtime-api's stream primitive is in place.

### 6.b — `tabular-source` (design §15-16)

A new interface in wasmos:data:

```wit
interface tabular-source {
    use types.{schema};
    use result-set.{result-set};

    resource tabular-source {
        schema: func() -> schema;
        scan: func(request: scan-request) -> result<result-set, database-error>;
    }

    record scan-request {
        projection: option<list<string>>,   // column names
        predicate: option<expression>,      // deferred to 6.d
        limit: option<u64>,
        offset: option<u64>,
        // order-by deferred
    }
}
```

- Any WasmOS component can EXPORT this to expose itself as a table.
- Any WasmOS DuckDB service can IMPORT registered `tabular-source` instances and expose them via DuckDB replacement scans.
- Enables the design §16 use case:

  ```sql
  SELECT p.npi, p.name, t.description
  FROM npi.providers p JOIN terminology.nucc t
  ON p.taxonomy = t.code;
  ```

Estimated scope: **~600 lines** for the WIT + Rust mirror + a scan-request evaluator + a DuckDB replacement-scan adapter.

### 6.c — `wasmos:arrow` peer package

Only if profiling evidence (per §36) supports it. wasmos:arrow provides:

- `wasmos:arrow/schema@1.0.0` — Arrow-compatible schema encoding.
- `wasmos:arrow/batch@1.0.0` — Arrow-batch representation.
- Conversion methods `wasmos-data.Batch ↔ wasmos-arrow.Batch` — explicit, not implicit.
- Rust crate wrapping the `arrow` crate on the host side.

Enables:

- DuckDB native-batch → wasmos-arrow → wasm-guest with no row materialisation.
- Component exports arrow-batch → wasmos-arrow tabular-source → DuckDB scan.

Estimated scope: **~800 lines** + the arrow-rs dep + fixture work.

### 6.d — Predicate + projection pushdown

Depends on 6.b's `scan-request`. Pushes SELECT-list projection + WHERE predicate into a `tabular-source`'s scan call so the source can filter server-side (component-side).

Requires a WIT expression language — either reuse `wasmos:sql`'s subset or invent a smaller one. Design call.

Estimated scope: **~1000 lines**.

### 6.e — DuckDB extension management (design §37 non-goal)

Explicit non-goal per design §37 ("full DuckDB extension management"). Skip.

### 6.f — SQLite extension API (design §37 non-goal)

Explicit non-goal per design §37 ("full SQLite extension API"). Skip.

## Total Phase 6 ballpark

If gated in fully: **6.a + 6.b + 6.c + 6.d = ~2600 lines**, evidence-driven, **multiple weeks** of engineering across ~3-4 sessions per sub-item.

## When to open the gate

Any of:

1. A wasmos:data.result-set materialisation benchmark shows > 5% overhead on a real workload (design §36 threshold).
2. A concrete "cross-service SQL join" use case emerges — someone actually wants to JOIN a wasm-served table against a DuckDB analytical query.
3. WASI 0.3's stream primitive lands in `wasmos-runtime-api` and existing consumers ask for the streaming shape.

None of these have surfaced yet. **The correct action today is to leave Phase 6 gated, land Slice B properly, and revisit when evidence exists.**

## What Phase 6 doesn't do

- Replace `wasmos:sqlite` or `wasmos:duckdb`. Phase 6 layers on top.
- Turn wasmos into a query optimizer / FDW framework. Design §37 explicit non-goal.
- Force Arrow to be the universal WasmOS data model. Design §26 mandates Arrow be explicit-conversion, not the default.
