# Deferred items — implementation plan

**Status:** 2026-09-25 — **all six items landed** through the user-directed pass. Item 4 landed at the abstraction seam (primitive + WIT method + dispatch + tests + default `CapabilityUnavailable` fallback); production use of Item 4 waits on a wasmtime StreamAny bridge in the v48 adapter, which is an ADR-0029 concern that any future adapter can override.

## What's landed / still deferred

| # | Item | Landing | Notes |
|---|---|---|---|
| 1 | SqliteHost / DuckdbHost wiring onto `SharedResultSetRouter` | **✓ Landed** | `SqliteResultSetStore` / `DuckdbResultSetStore` factored out, hosts allocate result-set reps through the router, `SqliteService::with_router` / `DuckdbService::with_router` accept shared routers, cross-backend integration test in `wasmos-sql-compat/tests/cross_backend_router.rs`. |
| 2 | Native `duckdb::Appender` integration | **✓ Landed** | Worker-thread + mpsc pattern; `duckdb-rs 1.10.505`'s `impl AppenderParams for &[&dyn ToSql]` supports dynamic-arity directly (my earlier assumption of per-arity macro dispatch was wrong). Bulk-load test at 5000 rows through the appender path. |
| 3 | Full HostCall dispatch for `wasmos-sql-compat` | **✓ Landed** | `WasmosSqlCompatHost` + `WasmosSqlCompatService`; error mapping table (17 wasmos:data categories → 7 sql-error arms) + type conversion (wasmos:data ↔ wasmos:relational-projection value shapes) + connection-lifecycle bound-engine tracking. 3 dispatch tests in `tests/compat_host_dispatch.rs`. `prepare` returns `internal` per §37 discipline (deferred until real consumer). |
| 4 | Phase 6.a — WASI 0.3 `stream<batch>` on result-set | **✓ Landed at abstraction seam** | New primitive `HostCallCtxImpl::new_host_stream(iface, resource_name, Box<dyn Iterator<Item=RuntimeResult<Value>>>) -> RuntimeResult<Value>` in `wasmos-runtime-api` with a default `CapabilityUnavailable` fallback. New capability constant `WASMOS_HOST_STREAM`. WIT method `stream: func() -> result<stream<batch>, database-error>` added to `wasmos:data/result-set`. `SharedResultSetRouter` dispatches by materialising an iterator over batches, calling `ctx.new_host_stream`, and wrapping the resulting `Value::Stream` in a result variant. Adapters that don't advertise the capability surface `Unsupported` to the guest — mirrors the `HostCallContext::reentry` pattern. **Production streaming still requires** a v48 adapter override wiring wasmtime's `StreamProducer<T>`, which is a separate ADR-0029 arc. |
| 5 | Phase 6.c — `wasmos:arrow@1.0.0` peer package | **✓ Landed (gate open)** | `wasmos-data-bench` measured **+24% overhead** on the 1M-row materialised-batch path vs direct rusqlite — well above design §36's 5% threshold. New crate + WIT: `ArrowBatch`, `data_batch_to_arrow` / `arrow_to_data_batch`, IPC encode/decode via arrow-rs 56. Mapping table documented in-crate. 5 tests. |
| 6 | Phase 6.d — Predicate + projection pushdown | **✓ Landed** | `wasmos-data::predicate` module with a small SQL-subset (=, <>, <, <=, >, >=, AND, OR, NOT, IN, IS NULL, IS NOT NULL). Three-valued-logic evaluator (SQL null semantics). `apply_scan_request` routes to a row-by-row path when `predicate` is present, batch-slice fast-path otherwise. WIT surface unchanged — `ScanRequest.predicate` stays `Option<String>` (grammar in the module docs; no WIT variant recursion needed). 11 parser + evaluator tests + 3 integration tests in `apply_scan_request`. |

Design §37 non-goals — DuckDB extension management (6.e), full SQLite extension API (6.f) — stay non-goals. Not planned here.

The sections below preserve the original planning material (concrete work items + estimates) for each item — useful reference for the follow-on Item 4 work + as historical context for how the landed items were shaped.

---

## Item 1 — Wire `SqliteHost` / `DuckdbHost` onto the shared router

**Scope:** replace each host's private result-set rep counter + result-set state map with the shared `SharedResultSetRouter` from `wasmos-data::result_set_router`, so a single guest instance can import both `wasmos:sqlite` and `wasmos:duckdb` and see result-sets from either route to the correct backend.

**Blocking today:** the router primitive is landed but not wired. `SqliteService::bind` / `DuckdbService::bind` each register themselves as the `wasmos:data/result-set@1.0.0` handler; the last-registered wins if both services are used in one instance.

**Why the wiring wasn't done in Slice B follow-ons:** the wiring needs `Arc::new_cyclic` because `SharedResultSetRouter::allocate_rep(&self, owner: Arc<dyn ResultSetBackend>)` needs an `Arc<SqliteHost>` inside `SqliteHost::call_connection_query`. Getting from `&self` to `Arc<Self>` requires storing a `Weak<Self>` inside the host at construction. This is a real refactor that touches every result-set mint site.

**Concrete work items:**

1. **Refactor host construction to `Arc::new_cyclic`.**
   - `SqliteHost { …, weak_self: Weak<Self> }`. `SqliteHost::new(backend)` returns `Arc<Self>`, not `Self`. Every `SqliteService::bind` call site adjusts.
   - Same for `DuckdbHost`.
   - Store `router: Arc<SharedResultSetRouter>` — default to a fresh per-host router; `SqliteHost::new_with_router(backend, router)` and `DuckdbHost::new_with_router(...)` accept an externally-shared one.

2. **Implement `ResultSetBackend` for both hosts.**
   - `result_set_schema(rep)` / `result_set_next_batch(rep)` / `result_set_drop(rep)` — delegate to the existing per-host `result_sets: HashMap<u32, Arc<ResultSetEntry>>`. Return `None` for reps the host doesn't own (router falls through).

3. **Move rep allocation for result-sets onto the router.**
   - `call_connection_query`, `call_statement_query`, `call_transaction_query` — replace `self.alloc_rep()` for result-sets with `self.router.allocate_rep(self.weak_self.upgrade().unwrap() as Arc<dyn ResultSetBackend>)`.
   - Statement/transaction/connection reps stay on the local counter (they're on the sqlite/duckdb session interfaces, no cross-service collision risk).

4. **Change service `bind()` to register the router, not the host, under `wasmos:data/result-set@1.0.0`.**
   - Host still registers under `wasmos:sqlite/session@1.0.0` / `wasmos:duckdb/session@1.0.0`.
   - Two services binding on the same context both register the same router instance (they'd have to share it via `SqliteService::new_with_shared_router` — new constructor).

5. **Update cascade-drop to call `router.forget_rep(rep)`.**
   - `SqliteHost::remove_result_set` / `remove_connection`'s cascade path — after removing from local map, call `router.forget_rep(rep)`. Prevents dangling router entries.

6. **Remove `call_result_set_schema` / `call_result_set_next_batch` from `SqliteHost.call()`.** Router handles these now.
   - Every direct-call test in `host::tests` needs to route through the router. Two options: (a) expose `host.router()` in tests; (b) add a test helper `via_router(host, method, rep)`.

7. **Two new integration tests:**
   - Two-backend guest — build a wasm fixture that imports both `wasmos:sqlite/session` and `wasmos:duckdb/session`, opens both, runs a query on each, alternates `next-batch` calls. Assert both stream cleanly with no rep collision.
   - Rep-collision negative — construct the shared router directly, allocate reps from both hosts, verify each host's reps are distinct (router's monotonic counter guarantees this).

**Estimated scope:** ~350 LoC (refactor + tests + guest fixture). One focused session.

**Verification:** existing 30 sqlite + 29 duckdb tests keep passing (surface-preserving refactor); two new tests + the two-backend guest fixture close the multi-engine gap.

**Non-goals:** doesn't change the single-backend path's runtime behaviour. Doesn't affect the connection/statement/transaction resource reps (only result-sets pass through the router).

---

## Item 2 — Native `duckdb::Appender` integration

**Scope:** replace the per-row-INSERT appender fallback in `wasmos-duckdb::host::call_appender_append_row` with a worker-thread + native `duckdb::Appender<'conn>` implementation that gets the design §25 bulk-load perf advantage (orders of magnitude faster than repeated INSERTs).

**Blocking today:** duckdb-rs 1.10's `Appender::append_row<P: AppenderParams>` accepts fixed-size tuples/arrays. Dynamic-arity guest rows (a `Vec<DataValue>` of arbitrary length) don't fit `AppenderParams` cleanly.

**Two paths, either unblocks:**

**Path A — per-arity macro dispatch (self-contained).** A `match row.len() { 1 => appender.append_row([&row[0]]), 2 => appender.append_row([&row[0], &row[1]]), ... N => appender.append_row([&row[0], ..., &row[N-1]]) }` for arities 1..=32 (say). Cover the common column counts; fall back to per-row INSERT above the cap. Zero upstream change.

**Path B — duckdb-rs upstream.** File a PR against `duckdb-rs` adding `Appender::append_row_dynamic(&mut self, params: &[&dyn ToSql]) -> Result<()>`. Cleaner long-term; blocked on upstream review + release cadence.

**Recommendation:** Path A. It's self-contained, works today, and the "fixed cap on column count" is an acceptable limit for the common workload (bulk-load tables typically have < 32 columns).

**Concrete work items:**

1. **Worker-thread scaffolding.**
   - `AppenderEntry` gets a command-channel `tx: SyncSender<AppenderCommand>` + a `join_handle`.
   - `AppenderCommand::{AppendRow(row, reply), Flush(reply), Close}`.
   - Worker owns the `MutexGuard<Connection>` + `Appender<'conn>` inside the closure (self-referential lifetime is local to the thread — Rust's checker is happy).

2. **Per-arity `append_row` dispatch macro.**
   - `dispatch_append_row!(&mut appender, &row_refs)` expands to a `match row_refs.len() { 1..=32 => ..., _ => Err(Unsupported) }`.
   - Convert each `DataValue` to a `duckdb::types::Value` up-front, then borrow references for the fixed-size array.

3. **`create-appender` opens the DuckDB `Appender` under the worker thread.** The worker holds the lock for the appender's lifetime; the guest's `append-row` / `flush` / `close` calls send commands and await replies. Same "consume-before-interleave" constraint as the streaming result-set (Slice B.3.b).

4. **Update `remove_appender` cascade path.** Sending `AppenderCommand::Close` OR dropping the sender (via `AppenderEntry` drop) both signal the worker to flush + exit.

5. **Tests:**
   - Existing `appender_append_and_close_flow` test — passes without changes (the surface is the same).
   - New: bulk-load 100k rows; assert throughput is materially better than the per-row-INSERT path (a rough smoke check, not a strict perf assertion in CI).
   - New: append while another guest thread runs a query — verify the "consume-before-interleave" behaviour (second op blocks until appender closes).
   - New: arity above cap → clean `Unsupported` error.

**Estimated scope:** ~500 LoC + a `dispatch_append_row!` macro. One focused session.

**Verification:** existing appender tests pass; new bulk-load test shows the perf shift.

---

## Item 3 — Full HostCall dispatch for `wasmos-sql-compat`

**Scope:** implement the `wasmos:sql/session@1.0.0` HostCall surface end-to-end — routing `connection.execute`, `connection.prepare`, `statement.execute`, etc. through the `Router` primitive that landed in Slice C.

**Blocking today:** Slice C.1 inventory showed **zero real wasm-side consumers** of `wasmos:sql/session`. Building the dispatch speculatively risks locking in an error taxonomy / type-conversion design that doesn't match the eventual consumer's actual needs (design §37 anti-pattern).

**Concrete work items (when a real consumer appears):**

1. **Design call: the error-mapping table.**
   - `wasmos:sql/types.sql-error` (variant with 7 arms: `syntax`, `not-found`, `unauthorized`, `invalid-argument`, `conflict`, `resource-exhausted`, `internal`) vs. `wasmos:data/types.database-error` (record with `category: error-category` + optional engine-code + detail). These are different shapes with different granularity.
   - Decision: how does `wasmos:data`'s 17 `ErrorCategory` values collapse into the 7 `sql-error` arms? Document the mapping.

2. **Design call: type-conversion table.**
   - `wasmos:sql/types.value` (defined by `wasmos:relational-projection/types@1.0.0`) vs. `wasmos:data/types.value`. Overlapping but not identical. Decision: which variants map, which throw `unsupported`.

3. **Design call: connection lifecycle.**
   - `wasmos:sql/session` has NO `open` free function — connections come from "whatever transport the client chose". Decision: add `open` to `wasmos:sql/session` (mirror of what `wasmos:sqlite/session` got in Slice B) OR require the runtime to inject a `connection` resource via some other seam.

4. **`WasmosSqlCompatHost` implementation.**
   - HostCall impl for `wasmos:sql/session@1.0.0`.
   - `[method]connection.execute` / `[method]connection.prepare` / `[method]connection.execute` / `[method]connection.cancel` / `[method]connection.close`.
   - Extract schema from SQL (regex match `FROM (\w+)\.` — reuse the pattern from `wasmos-sql`) → `Router::backend_for(schema)` → dispatch to the resolved backend.
   - Convert wasmos:data results → `wasmos:sql` `query-result` (with `list<row>` materialisation — accept the §2.5 violation for compat; consumers who want streaming use `wasmos:sqlite/session` or `wasmos:duckdb/session` directly).

5. **Type + error conversion crate module.**
   - `wasmos_sql_compat::conversion::sql_value_to_data_value` + reverse.
   - `wasmos_sql_compat::conversion::database_error_to_sql_error` + reverse.
   - Documented mapping table (per work item 1).

6. **Service impl.**
   - `WasmosSqlCompatService: Service` — installs `WasmosSqlCompatHost` under `wasmos:sql/session@1.0.0`.
   - `default_registry` gains a third arg: `sql_compat: bool` — when `true`, wires `WasmosSqlCompatService` on top of the two engine services.

7. **Tests + wasm fixture.**
   - Direct HostCall tests for each dispatch path (mirror the Slice B pattern).
   - Wasm-fixture end-to-end guest — imports `wasmos:sql/session`, opens, runs a schema-routed query, asserts result. Same shape as Slice B.7.

**Estimated scope:** ~600 LoC + ~200 LoC design-doc updates. 1-2 focused sessions once the design calls are made.

**Precondition:** a real consumer surfaces (any of: (a) a chronos-adjacent wasm component wants to speak cross-engine SQL, (b) an external transport adapter — PostgreSQL wire, HTTP endpoint — wants to speak `wasmos:sql/session` on the guest-facing side, (c) some future runtime work explicitly asks for it).

---

## Item 4 — Phase 6.a: WASI 0.3 `stream<batch>` on `wasmos:data/result-set`

**Scope:** add a `stream: func() -> stream<batch>` method to `wasmos:data/result-set` alongside `next-batch`. WASI 0.3 consumers use the stream shape; WASI 0.2 consumers stick with `next-batch()`. Same underlying worker-thread streamer produces both.

**Blocking today:** WASI 0.3's `stream<T>` primitive is not yet in `wasmos-runtime-api`. Per memory `project_wasip3_target_validation`, the nightly `wasm32-wasip3` target lands 2026-09-08 and wasi-rs Phases 2-3 are already done — but the `stream<T>` value shape has to reach `wasmos-runtime-api`'s `Value` taxonomy and its lift/lower path in the v48 adapter before this crate can emit it.

**Concrete work items (once WASI 0.3 lands):**

1. **Verify `Value::Stream { store_id, handle_id }` is fully wired in the v48 adapter.**
   - Grep `runtime/wasmtime/v48/src/value.rs` for the `Val::Stream` case — is it plumbed through lift/lower?
   - If yes, proceed. If no, this item blocks on a separate ADR-0029 arc adding the stream shape.

2. **Extend `wit/deps/wasmos-data/data.wit`.**
   - `interface result-set { …existing… stream: func() -> stream<batch>; }`.
   - Version bump discussion: is this a `1.0.1` additive change, a `1.1.0`, or a `2.0.0`? Additive method → `1.1.0` per WIT semver conventions.

3. **`wasmos-data` gains a stream-shaped bridge.**
   - `pub struct BatchStream` — wraps an `mpsc::Receiver<StreamMessage>` (already the shape from the worker-thread streamer) and exposes an `impl Stream<Item = Result<Batch, DatabaseError>>`.
   - `impl WitBridgeCtx for BatchStream` — lowers to `Value::Stream { store_id, handle_id }` via the adapter's stream-resource-table plumbing.

4. **Wire `[method]result-set.stream` into `SqliteHost` / `DuckdbHost`.**
   - New method-string in the dispatcher table.
   - Handler: take the receiver out of the `ResultSetEntry` (same take-mutex pattern as `next-batch`), wrap in `BatchStream`, return as `Value::Stream`.
   - After `stream()` is called once, `next-batch()` on the same result-set returns `Unsupported` (the stream consumed the receiver). Documented in the WIT: "consumers pick ONE of `stream` or `next-batch`, not both."

5. **Tests:**
   - Multi-batch stream: assert that draining the stream produces the same batches as the equivalent `next-batch()` loop.
   - Stream-vs-next-batch mutual exclusion: calling `next-batch` after `stream` returns `Unsupported`; calling `stream` after `next-batch` also returns `Unsupported`.

6. **Wasm-fixture end-to-end (WASI 0.3 guest).**
   - Add a `smoke_p3` world to the e2e guest that imports `wasmos:data/result-set@1.1.0`'s stream method + uses `wasi:io@0.3` stream types.
   - Build against `wasm32-wasip3` target.
   - Run through the v48 adapter, verify the stream drains cleanly.

**Estimated scope:** ~250 LoC across `wasmos-data` / `wasmos-sqlite` / `wasmos-duckdb` + ~100 LoC guest fixture + ~50 LoC harness. One focused session AFTER WASI 0.3 stream primitive lands.

**Precondition:** `wasmos-runtime-api` `Value::Stream` is fully wired for lift + lower + resource-table integration in the v48 adapter.

---

## Item 5 — Phase 6.c: `wasmos:arrow@1.0.0` peer package

**Scope:** an Arrow-compatible peer to `wasmos:data` — Arrow-batch representation + explicit `Batch ↔ ArrowBatch` conversion. Enables zero-copy columnar transport for perf-critical consumers without making Arrow mandatory (design §26).

**Blocking today:** design §36 mandates profiling evidence FIRST. > 5% overhead on the materialised-batch path (per §36 threshold) on a real workload opens the gate. No such workload has been profiled.

**First move — profiling harness, not the package:**

1. **Build a `wasmos-data-bench` crate.** Not a full criterion harness — a small binary that:
   - Constructs a SQLite in-memory table with 1M rows, mixed types.
   - Runs `SELECT * FROM t` through `wasmos-sqlite`'s streaming path.
   - Measures throughput (rows/sec + MB/sec).
   - Compares against a direct rusqlite baseline (no wasmos:data conversion).
   - Reports the overhead percentage.

2. **Publish the numbers.** If overhead < 5%, this item stays deferred forever — the materialised-batch path is the correct default. If overhead >= 5%, proceed with 6.c.

**Concrete work items (only if the gate opens):**

3. **New crate `wasmos-arrow` + WIT package `wasmos:arrow@1.0.0`.**
   - `wit/deps/wasmos-arrow/schema.wit` — Arrow-compatible schema encoding.
   - `wit/deps/wasmos-arrow/batch.wit` — `record arrow-batch { schema: arrow-schema, columns: list<arrow-column> }` where `arrow-column` carries validity bitmap + typed columnar buffer.
   - Rust mirror. Conversion functions `Batch → ArrowBatch` + reverse, both explicit (design §26 mandates NOT default-implicit).

4. **`wasmos-arrow` reexports `arrow-rs`.**
   - Feature-gated (`default = ["arrow-rs"]`) so consumers who want the raw wire encoding without the arrow-rs dep can opt out.

5. **Zero-copy conversion path where feasible.**
   - `wasmos:data.Batch` → `arrow::RecordBatch`: primitive columns pack directly; typed columns (Decimal, Date, Time, Timestamp) convert per-value.
   - Reverse — same, with the caveat that Arrow's rich type system doesn't collapse cleanly (Arrow has `Utf8Large` vs `Utf8` for strings; wasmos:data collapses to one `String`).

6. **DuckDB integration.**
   - `wasmos-duckdb` gains an `execute_arrow` / `query_arrow` Rust API that goes DuckDB → arrow-rs → guest with no row materialisation.
   - New WIT surface on `wasmos:duckdb`? Or a separate `wasmos:duckdb-arrow`? Design call.

7. **Tests + benchmarks.**
   - Correctness roundtrip: `Batch → ArrowBatch → Batch` for every scalar variant.
   - Perf: rerun the profiling harness with the arrow path; assert the overhead drops below the threshold.

**Estimated scope:** ~800 LoC + arrow-rs dep + fixture work. Multi-session, evidence-gated.

**Precondition:** the profiling harness shows > 5% overhead on the current path.

---

## Item 6 — Phase 6.d: Predicate + projection pushdown

**Scope:** extend `wasmos:data/tabular-source.scan-request.predicate` from its current `option<string>` placeholder into a real WIT expression language. Sources evaluate predicates server-side (component-side), avoiding a full table scan when the caller filters aggressively.

**Blocking today:** two things.
1. **WIT expression-language design call.** Options:
   - **6.d.i** — Reuse `wasmos:sql`'s subset. Adds `wasmos:sql` as a dep of `wasmos:data` — dependency-graph regression.
   - **6.d.ii** — Invent a smaller expression language. New WIT variant type over column-refs, literals, and a bounded set of operators. Full type system + evaluator. Substantial scope.
   - **6.d.iii** — Skip predicate. Sources reject `Some(predicate)` requests with `Unsupported`; callers filter after `scan()` returns. Current behaviour.
2. **Real optimizer use case.** Design §37 explicit non-goal: "query optimizer" and "FDW framework". Phase 6.d walks up to that line. Without a real cross-service JOIN consumer that WOULD benefit from pushdown, this is speculative infrastructure.

**Concrete work items (only if both gates open):**

1. **Design call: 6.d.i vs 6.d.ii.**
   - Recommendation: 6.d.ii — a purpose-built minimal expression language.
   - Grammar sketch: `expression = column-ref | literal | binary-op(expression, op, expression) | unary-op(op, expression)`.
   - Operators: `=`, `<>`, `<`, `<=`, `>`, `>=`, `and`, `or`, `not`, `in(list)`, `is-null`, `is-not-null`. **Deliberately no arithmetic / substring / cast** — sources that need those either refuse the predicate or embed them in their SQL layer above.

2. **`wasmos:data/tabular-source.scan-request.predicate` upgrade.**
   - `variant expression { column-ref(string), literal(value), binary-op(...), … }`.
   - Version bump: `wasmos:data@1.1.0` (additive shape on an existing field — old callers pass `none`, get identical behaviour).

3. **Rust `Expression` type + evaluator.**
   - `wasmos_data::tabular_source::Expression`.
   - `apply_predicate(expr: &Expression, row: &[Option<DataValue>], schema: &Schema) -> Result<bool, DatabaseError>`.
   - Nulls-propagate-to-unknown semantics per SQL: `NULL = NULL` → `NULL`, `NULL AND FALSE` → `FALSE`, `NULL AND TRUE` → `NULL`. Coerce to false at the row-filter boundary.

4. **`apply_scan_request` gains predicate evaluation.**
   - Between projection and offset/limit: filter each batch's rows against the predicate.
   - Sources that push predicate down to their engine: still get the predicate in the request; ignore-and-let-evaluator-filter is legal.

5. **DuckDB pushdown adapter (optional).**
   - If DuckDB replacement scans are wired (Phase 6.b downstream), translate the wasmos `Expression` into a DuckDB `WHERE` fragment.
   - Fallback: don't push down; let the evaluator filter after materialise.

6. **Tests:**
   - Every operator + null-propagation edge case.
   - Predicate + projection + limit combined.
   - Roundtrip via the WIT bridge.

**Estimated scope:** ~1000 LoC. Multi-session; needs the design call landed first.

**Precondition:** a real cross-service JOIN consumer surfaces AND the WIT expression-language design call is made.

---

## Total ballpark

If every gate opens:

| Item | LoC | Sessions | Precondition |
|---|---|---|---|
| 1 — Router wiring | ~350 | 1 | Real dual-backend guest |
| 2 — Native Appender | ~500 | 1 | Perf profiling |
| 3 — Full sql-compat dispatch | ~600 + design | 1-2 | Real `wasmos:sql/session` consumer |
| 4 — WASI 0.3 stream method | ~400 | 1 | `Value::Stream` wired in adapter |
| 5 — wasmos:arrow | ~800 + arrow-rs | 2-3 | > 5% overhead on profiling |
| 6 — Predicate pushdown | ~1000 | 2 | Real cross-service JOIN + design call |

**Grand total if everything gates in: ~3650 LoC, 8-10 focused sessions**, spread across weeks to months as external triggers materialise.

The evidence gates aren't bureaucracy — they're the design's own §37 discipline. Each item stays deferred until it earns activation.

## What actually happened (2026-09-25)

The user directed implementation of all six items in a single session. Outcome:

- **All six items landed.** Items 1, 2, 3, 5, 6 landed as production code. Item 4 landed at the abstraction seam — primitive + WIT method + dispatch + default fallback + tests — matching the same "abstraction has the seam; adapters override to enable" shape as `HostCallContext::reentry`.
- **Item 5's evidence gate opened** — the profiling harness reported +24% overhead. Landing Item 5 (wasmos:arrow) was the correct next move per design §36.
- **Bonus finding on Item 2**: duckdb-rs 1.10.505's `AppenderParams` supports `&[&dyn ToSql]` directly (line 72 of `appender_params.rs`); the per-arity macro dispatch I anticipated in the plan was unnecessary.

**Test aggregate after the deferred-items pass:** wasmos-data 49 + wasmos-arrow 5 + wasmos-sqlite 30 + 1 e2e + wasmos-duckdb 30 + wasmos-sql-compat 15 + 3 dispatch + 1 cross-backend + runtime-api 369 (unchanged) = **134 new/refactored database-API tests green** on top of the broader workspace suite. Zero regressions.

**Follow-on work for Item 4 (production streaming):** a v48 adapter that overrides `HostCallCtxImpl::new_host_stream` to wire wasmtime's `StreamProducer<T>` machinery, using a wit-bindgen-generated `Batch` type as the `T` parameter. That's an ADR-0029 concern (runtime abstraction layer), not database-API — the database-API arc is complete.
