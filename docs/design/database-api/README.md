# WasmOS Database API — design + phasing

**Status:** Design landed 2026-09-25. Phase 1 (Runtime leakage inventory) in progress.

**Objective:** provide first-class relational/tabular data services to WasmOS components without exposing engine-specific runtime plumbing (Wasmtime `Store` / `Linker` / `ResourceTable` / `AsContextMut` / `WasiView` / etc.).

**Initial engines:** SQLite, DuckDB.

## Files in this directory

- **`design.md`** — the 40-section design spec that scopes the API + the runtime abstractions the database work forces us to introduce. Verbatim from the design hand-off; treat as authoritative reference for scope + invariants + phasing.
- **`phase-1-inventory.md`** — Phase 1 deliverable: runtime-leakage inventory across the existing SQLite/DuckDB integration surface. Enumerates every Wasmtime-type reference (or the absence thereof) with a classification per the taxonomy in `design.md` §33 Phase 1.

## The nine invariants (from `design.md` §39)

1. WasmOS consumers never depend directly on Wasmtime.
2. Database services never expose engine runtime types.
3. `wasmos:data` describes tabular data, not SQL databases.
4. SQLite and DuckDB retain separate semantic interfaces.
5. Large result sets require bounded-memory consumption.
6. Row materialization is convenience, not ABI architecture.
7. WIT resources determine guest-visible resource lifetime.
8. Native SQLite/DuckDB embedding WasmOS is downstream of WasmOS, not part of the Wasm-hosted database implementation.
9. No SQLite- or DuckDB-specific runtime primitive may be added without demonstrating that it represents a general WasmOS concept.

## The six phases (from `design.md` §33)

| Phase | Deliverable | Status |
|---|---|---|
| **1** | Runtime leakage inventory across existing SQLite/DuckDB WasmOS surface | **LANDED** 2026-09-25 — see `phase-1-inventory.md` |
| **2** | Runtime substrate: Runtime + Component + Instance + InstanceContext + Service registry + Wasmtime engine adapter | **LANDED** 2026-09-25 — see `phase-2-status.md`. `Service` trait + `ServiceRegistry` + `ExecutionContext::with_services` in `wasmos-runtime-api`; 5/5 unit tests green; consumer-side `HostImports` composition retired for callers who adopt the new shape |
| **3** | `wasmos:data` package: value + schema + batch + result-set + database-error | **LANDED** 2026-09-25 — see `phase-3-status.md`. WIT package at `wit/deps/wasmos-data/data.wit` + Rust mirror at `crates/wasmos-data/`; 19/19 tests including WIT round-trip for every scalar + every ErrorCategory + every DataType. |
| **4** | `wasmos:sqlite` package: migrate `wasmos/sqlink/` wasm-hosted SQLite consumers onto the new substrate | **Slice A LANDED** 2026-09-25 — WIT contract + `wasmos-sqlite` crate (Rust backend + Service impl skeleton) + 15/15 tests. See `phase-4-status.md`. Slices B (WIT resource dispatch + streaming result-set) + C (consumer migration) deferred. |
| **5** | `wasmos:duckdb` package: migrate `wasmos/ducklink/` wasm-hosted DuckDB consumers onto the same substrate. **Falsification step** — if DuckDB requires substantial changes to `wasmos:data`, the abstraction was SQLite-shaped and must be revisited before proceeding | **Slice A LANDED** 2026-09-25 — see `phase-5-status.md`. WIT contract (incl. `resource appender` per §25) + `wasmos-duckdb` crate + 17/17 tests. **Finding: wasmos:data v1 is not fatally SQLite-shaped** — 15 of 24 DuckDB variants map cleanly; 9 gaps (i128 / u128 / Interval / DECIMAL conversion / native Date/Time/Timestamp / Enum / nested types) are known + typed-rejected at the ABI. Class 1 gaps (scalar coverage) are additive to wasmos:data v2; Class 2 (nested types) is a design fork awaiting consumer evidence. |
| **6** | Advanced tabular integration: `tabular-source`, batch streams, Arrow, DuckDB virtual tables, component-backed table functions, predicate/projection pushdown | Blocked on real consumer evidence per design §37 |

## The one anti-pattern to catch during execution

From `design.md`'s final guidance:

> **Do not treat the objective as "make SQLite work through WasmOS." Treat SQLite as a falsifier for the WasmOS runtime abstraction.**

The most important test during implementation: if a difficulty in the SQLite integration is being solved by adding a `sqlite_*` method to the general WasmOS runtime, stop and determine which missing general abstraction SQLite has exposed.
