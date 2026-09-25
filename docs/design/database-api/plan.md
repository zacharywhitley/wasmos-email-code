# WasmOS database API — plan for Slice B, Slice C, and Phase 6

**Status:** 2026-09-25 — Slices A + B + C, Phase 6.b, and all six deferred items (see [deferred-items-plan.md](deferred-items-plan.md)) landed. Item 4 (WASI 0.3 `stream<batch>`) landed at the abstraction seam — production streaming waits on a v48 adapter override, an ADR-0029 concern.

This is the entry-point plan. Detailed per-phase notes live in `phase-5-slice-b-plan.md`, `phase-5-slice-c-plan.md`, and `phase-6-gate.md`; read them for line-by-line breakdowns. This document sequences the three, names dependencies + gating conditions, and gives concrete size estimates so a follow-on session (or a fork) can pick up execution without re-deriving scope.

## Where we are

| Landed | Commit | Delivery |
|---|---|---|
| Phase 1 inventory | `b2886663e` | Runtime-leakage inventory — DB surface already wasmtime-free per ADR-0029 Phase 4.3.a |
| Phase 2 | `53480d1bc` | `Service` trait + `ServiceRegistry` + `ExecutionContext::with_services` |
| Phase 3 | `74211ae78` | `wasmos:data@1.0.0` WIT + Rust mirror (19/19 tests) |
| Phase 4 Slice A | `070bf9f42` | `wasmos:sqlite@1.0.0` WIT + `wasmos-sqlite` crate (15/15) |
| Phase 5 Slice A | `2db759c8a` | `wasmos:duckdb@1.0.0` + falsification report (17/17) |
| LHF | `a3cbeb95b` | DuckDB Decimal + Date32 + Time64 + Timestamp reads (22/22) |
| Plans | `bcc539560` | Slice B / C / Phase 6 plan docs |
| Slice B (this arc) | (uncommitted at time of writing) | `SqliteHost` + `DuckdbHost` dispatch, resource lifecycle, buffered result-set (B.3.a), `bind()` installs handlers, DuckDB appender (per-row fallback), + WIT `open` free function, + end-to-end wasm-component fixture (B.7). +13 sqlite host tests, +7 duckdb host tests, +1 wasm-fixture e2e. |
| Slice B follow-ons | (uncommitted) | (1) Streaming sqlite result-set B.3.b — worker-thread + mpsc, 1024-row batches, drop-releases-lock. (2) Streaming duckdb result-set — same shape. (3) `SharedResultSetRouter` primitive in `wasmos-data::result_set_router` — rep-origin dispatch across backends. +6 tests. |
| Slice C | (uncommitted) | (1) [C.1 inventory](phase-5-slice-c-inventory.md) — zero real wasm-side consumers of `wasmos:sql/session` OR `wasmos:sqlite/session` in the tree today; the 462 sqlink/ducklink extensions target their own callback APIs, not SQL-client sessions. (2) [`wasmos-sql-compat`](../../../crates/wasmos-sql-compat/) crate landed with `SchemaRouter` + `Router` primitives + `default_registry()` helper. Full HostCall dispatch for `wasmos:sql/session@1.0.0` deferred until a real consumer surfaces. +8 tests. |
| Phase 6.b | (uncommitted) | `wasmos:data/tabular-source@1.0.0` WIT + Rust mirror (`TabularSource` trait, `ScanRequest`, `apply_scan_request` evaluator) — projection + offset + limit fully supported; predicate deferred to Phase 6.d (WIT expression language design call). +9 tests. |

**Test aggregate today (this arc):** runtime-api (369) + wasmos-data (32) + wasmos-sqlite (30 + 1 e2e) + wasmos-duckdb (29) + wasmos-sql-compat (8) = **469/469 green.**

**wasmos:data v1 unchanged since Phase 3.** No engine required schema edits — the falsification held.
The WIT files got a syntactic escape pass (`s8` → `%s8` etc. inside `variant value` + `enum data-type`) in the guest's vendored copy for wit-bindgen 0.44 compatibility; the ABI shape is identical, and the change is confined to `crates/wasmos-sqlite/tests/e2e/guest/wit/deps/wasmos-data/data.wit` — the shared `wit/deps/wasmos-data/data.wit` stays unchanged.

**Slice B invariant check:**

- §2.1 — `cargo tree -p wasmos-sqlite --edges normal` / `-p wasmos-duckdb` shows zero `wasmtime*` deps (adapter is a dev-dep only, for the e2e harness).
- §7 — `[drop]connection` cascades to child statements / transactions / result-sets; test `drop_connection_cascades_to_children` exercises it.
- §22 — active-transaction drop rolls back; test `transaction_drop_rolls_back_active_txn` exercises it.
- §33 Phase 2 — B.7 e2e test proves a component can be instantiated with the `SqliteService` without the harness touching wasmtime `Store` / `Linker`.
- §35 — no `wasmos-runtime-wasmtime-v48` in `[dependencies]`; still true.

## What ships next, in order

```text
       ┌─────────────────────────┐
       │ Slice B — WIT dispatch  │  ← the ABI everyone else waits on
       │ ~1200-1500 lines        │
       │ 1 focused session       │
       └────────────┬────────────┘
                    │
       ┌────────────▼────────────┐
       │ Slice C — consumer      │  ← mechanical migration + design-call
       │ migration               │     on wasmos:sql@1.0.0 reconciliation
       │ 1-2 weeks               │
       │ ~50-80 extensions       │
       └────────────┬────────────┘
                    │  (blocked separately on evidence, see §Phase 6 gate)
       ┌────────────▼────────────┐
       │ Phase 6 — advanced      │  ← DELIBERATELY GATED
       │ tabular integration     │     per design §37
       │ ~2600 lines, multi-     │     multiple weeks IF gated in
       │ session, evidence-      │
       │ driven                  │
       └─────────────────────────┘
```

Slice B is a hard prerequisite for Slice C — extensions can't migrate onto a WIT contract that has no working host handler. Phase 6 has its own separate gate (real consumer evidence).

## Slice B — WIT resource dispatch

**Charter:** wire the WIT-resource surface end-to-end so a guest component can drive execute + query through the ABI. Land the HostCall handlers that route `wasmos:sqlite/session.connection.execute` etc. into the existing `SqliteBackend` / `DuckdbBackend`.

**Work items (executable in order):**

| # | Item | Files | LoC est. | Notes |
|---|---|---|---|---|
| B.1 | `SqliteHost: HostCall` handler with WIT method dispatch (`[method]database.connect`, `[method]connection.execute`, `[method]connection.query`, `[method]connection.prepare`, `[method]connection.begin`, `[method]statement.*` (4), `[method]transaction.*` (5), `[method]result-set.schema`, `[method]result-set.next-batch`, `[drop]*` (4)) | `crates/wasmos-sqlite/src/host.rs` (new) | ~500 | Reference pattern: `crates/wasmos-compose-dynlink/src/lib.rs` — `[method]instance.invoke` dispatch is the working template |
| B.2 | Host resource lifecycle — `u32`-keyed maps for connection / statement / transaction / result-set inside a `Mutex<SqliteState>`. `[drop]transaction` MUST rollback per design §22 | same crate | ~200 | Reps are `next_rep: u32` counters; use `ctx.new_host_resource(iface, resource_name, rep)` to mint, `ctx.resource_rep(value)` to recover |
| B.3.a | Result-set buffered materialisation — `[method]connection.query` runs to completion and buffers batches; `next-batch()` pops one at a time; final call returns `none` | same crate | ~100 | Bounded-memory tradeoff: caller's query must fit in memory. §5 violation for now |
| B.4 | `SqliteService::bind` replaces the Slice A no-op with real handler install: register `Arc<SqliteHost>` under `wasmos:sqlite/session@1.0.0` | edit `crates/wasmos-sqlite/src/lib.rs` | ~15 | One `ctx.host_imports = existing.register(...)` line + tests |
| B.5.a | Direct HostCall invocation tests — build ExecutionContext, register service, extract handler, call `HostCall::call` with method-name + args. ~15 tests covering every dispatch path | `crates/wasmos-sqlite/src/host.rs::tests` | ~300 | No wasm fixture — tests run in-process |
| B.6 | Mirror B.1-B.5 for wasmos-duckdb (identical shape + the DuckDB-specific `appender` resource + `create-appender` method) | `crates/wasmos-duckdb/src/host.rs` (new) + edits | ~500 | Symmetric with wasmos-sqlite; different backend type + one extra resource |
| B.7 | Wasm-fixture end-to-end (design's §33 Phase 2 success criterion evidence) — build a small `.wasm` guest that imports `wasmos:sqlite/session`, opens DB, INSERTs, SELECTs; run via `WasmtimeV48Runtime::instantiate` | `crates/wasmos-sqlite/tests/e2e/` (new) | ~250 | Guest ~150 LoC + build.rs + cargo-component + harness; the definition-of-done evidence |

**Deferred within Slice B (`phase-5-slice-b-plan.md` §B.3.b):**

- Streaming result-set with lazy `rusqlite::Rows` iterator (self-referential lifetimes; ~200 more lines). Ship B.3.a; open B.3.b when profiling supports it per design §36.

**Slice B invariants:**

- §2.1 (no wasmtime types in public API) — check via `cargo tree`.
- §7 (WIT resources determine guest-visible lifetime) — check via `[drop]*` cascade tests.
- §22 (transaction drop = rollback) — dedicated test.
- §35 (no dep on adapter crate) — `Cargo.toml` unchanged; still wasmos-runtime-api + wasmos-data + rusqlite / duckdb.

**Slice B total: 1200-1500 lines. Single focused engineering session.**

## Slice C — consumer migration

**Charter:** flip every SQL-executing wasm extension component onto `wasmos:sqlite/session` (or `wasmos:duckdb/session`). Reconcile the legacy `wasmos:sql@1.0.0` package. Retire the external-facing surface of `sqlink/wit/sqlite-*-level.wit`.

**Blocked on:** Slice B landing.

**Work items:**

| # | Item | Scope | LoC est. |
|---|---|---|---|
| C.1 | Inventory the SQL-executing subset — grep for `import.*execute` / `import.*query` / `sqlite-high-level` across `sqlink/extensions` + `ducklink/extensions`. Expected: 50-80 components (not all 462 — many are pure computation cells) | 1 day | 0 (inventory) |
| C.2 | **Design call:** wasmos:sql@1.0.0 reconciliation. Two options: (C.2.a, recommended) keep as compatibility layer — new `wasmos-sql-compat` crate routes to `wasmos-sqlite` / `wasmos-duckdb` per the existing schema-routing rule; existing consumers (Chronos, scheduler, cap-authority) unchanged. (C.2.b) deprecate — every consumer migrates explicitly, ~10× the churn | user decision | ~300 (if C.2.a) or ~1000 (if C.2.b) |
| C.3 | Migrate SQLite-executing extensions — mechanical edit per extension: swap bindgen dep, adjust `wit/` deps, replace `sqlink::wasm::*` calls with `wasmos::sqlite::*` | ~50 extensions × ~20 lines | ~1000 |
| C.4 | Migrate DuckDB-executing extensions — same pattern targeting `wasmos:duckdb/session` | ~30 extensions × ~20 lines | ~600 |
| C.5 | Wire compatibility layer at wasmos-runtime's default `ServiceRegistry` so `wasmos:sql/session` imports keep resolving | `wasmos-runtime` edit | ~50 |
| C.6 | Retire external-facing `sqlink/wit/sqlite-high-level.wit` + `sqlink/wit/sqlite-low-level.wit` — keep them for sqlink-internal use, remove from `wit/deps/` published set | doc + `.gitignore`-style flip | ~30 lines |

**Slice C invariants:**

- Every migrated extension still compiles.
- `sqlink/` in-Wasm SQLite embedding path (host runs SQLite compiled to wasm) stays untouched — that's `sqlink:wasm` internal, not the DB service surface.
- `wasmos:sql-procedure@1.0.0` (procedure providers) is orthogonal — no migration needed.

**Slice C total: ~50-80 files edited, 1600-2000 lines of code net (most deletions). 1-2 weeks of focused engineering, sed-scriptable in the bulk.**

## Phase 6 — advanced tabular integration

**Charter:** tabular-source (WIT-native cross-component join), batch streaming, Arrow interchange, DuckDB virtual tables, predicate/projection pushdown.

**Gating state:** deliberately not started.

**Why gated:** design §37 is explicit — "advanced capabilities require equivalent evidence" and "do not allow this project to become another infrastructure expansion campaign." The Class 1/Class 2 gaps in wasmos:data are documented; the falsification held; there's no known WasmOS consumer whose workload demands Phase 6 primitives today.

**Evidence triggers (any one opens the gate):**

1. **A wasmos:data materialised-batch benchmark shows > 5% overhead** on a real workload (design §36 threshold). Requires: a candidate workload, a baseline (native rusqlite/duckdb path), a comparison. Not yet measured.
2. **A concrete cross-service SQL-JOIN use case emerges** — some consumer wants `JOIN wasmos:npi/lookup ON ...` where the JOIN target isn't inside DuckDB. Requires: the consumer, the WIT export, the DuckDB replacement-scan integration.
3. **WASI 0.3's `stream<T>` primitive lands** in wasmos-runtime-api and existing DB consumers ask for it.

**Sub-items ordered by dependency, once gated in:**

| # | Item | Prereq | LoC est. |
|---|---|---|---|
| 6.a | Batch streaming — `wasmos:data.result-set` gains a `stream: func() -> stream<batch>` method alongside `next-batch`. WASI 0.2 consumers stick with `next-batch`; WASI 0.3 consumers get the stream shape | wasmos-runtime-api gains stream primitive; existing consumer asks | ~200 across wasmos-data / wasmos-sqlite / wasmos-duckdb |
| 6.b | `tabular-source` interface (design §15-16) — any component exports a table; any DuckDB service imports registered `tabular-source` instances and exposes them via DuckDB replacement scans. Enables `SELECT p.npi, t.description FROM npi.providers p JOIN terminology.nucc t ...` | Real cross-service JOIN use case (Trigger 2) | ~600 |
| 6.c | `wasmos:arrow@1.0.0` peer package — Arrow-compatible schema encoding + batch representation + explicit `Batch ↔ ArrowBatch` conversions. Not a mandatory representation per design §26 | Profiling evidence (Trigger 1) or perf-critical consumer | ~800 + arrow-rs dep |
| 6.d | Predicate + projection pushdown — `scan-request` (part of 6.b) carries predicate + projection; sources evaluate server-side | 6.b landed; concrete query optimizer use case | ~1000 |
| 6.e | DuckDB full extension management | — | **explicit non-goal per design §37** |
| 6.f | Full SQLite extension API | — | **explicit non-goal per design §37** |

**Phase 6 total (if all four gated in): ~2600 lines, multi-session, evidence-driven per sub-item.**

## Cross-slice invariants (all three)

- **§2.1** — no Wasmtime types in the public database surface. Verified via `cargo tree`; must remain so post-Slice-B (the HostCall handler uses only `wasmos-runtime-api` + `wasmos-data` types).
- **§3** — `wasmos:data` describes tabular data, not SQL databases. Slice C must not accidentally push SQL types into `wasmos:data`.
- **§9** — no engine-specific runtime primitive in `wasmos-runtime-api`. Slice B installs handlers via `Service::bind` — no new APIs.
- **§35** — `wasmos-sqlite` / `wasmos-duckdb` never depend on `wasmos-runtime-wasmtime-v48`. Verified today; must remain so.

## Definition of done — this arc

Design §40:

> The SQLite replatforming is complete when application code can conceptually do:
>
> ```rust
> let wasmos = WasmOS::new();
> let component = wasmos.load(bytes)?;
> let instance = wasmos.instantiate(component).await?;
> ```
>
> and the component can use `wasmos:sqlite` without the embedding application knowing anything about Wasmtime `Store` / `Linker` / `ResourceTable` / `WasiView` / `AsContextMut` / generated Wasmtime host glue.

Concretely: **Slice B item B.7** (the wasm-fixture end-to-end) is the definition-of-done evidence. Once that lands and passes, this arc has met the design's own success criterion.

## Estimation summary

- **Slice B:** 1200-1500 lines. **1 focused session.** Referenced pattern in `wasmos-compose-dynlink` to copy from; scope well-bounded.
- **Slice C:** ~50-80 extensions + wasmos:sql reconciliation. **1-2 weeks** of engineering + design call on C.2.
- **Phase 6:** ~2600 lines if all four sub-items gate in. **Multiple weeks, evidence-driven, multi-session.** May never be built if consumer evidence never surfaces.

Total from today to Phase 6 completion — if every gate opens — is roughly **6-10 weeks** of focused engineering.

## First-move recommendation

Open Slice B. Item B.1 has a working reference implementation to copy (`wasmos-compose-dynlink`), a clear method-dispatch table (this doc), and comprehensive Slice A testing already in place to catch regressions. Ship B.1 + B.2 + B.3.a + B.4 for wasmos-sqlite first; then mirror for wasmos-duckdb (B.6); then B.7 for the definition-of-done evidence. That path takes one focused session and unblocks Slice C.

Do not start Phase 6 without one of the three evidence triggers. The design explicitly forbids it.
