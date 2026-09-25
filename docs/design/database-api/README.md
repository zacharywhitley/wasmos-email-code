# WasmOS Database API — design + phasing

**Status:** Design landed 2026-09-25. Phase 1 (Runtime leakage inventory) in progress.

**Objective:** provide first-class relational/tabular data services to WasmOS components without exposing engine-specific runtime plumbing (Wasmtime `Store` / `Linker` / `ResourceTable` / `AsContextMut` / `WasiView` / etc.).

**Initial engines:** SQLite, DuckDB.

## Files in this directory

**Read first:**

- **`plan.md`** — the entry-point plan that sequences Slice B + Slice C + Phase 6 in one document, with per-item scope estimates + dependencies + gating conditions. Start here if you're picking up execution.

**Design + phase status (reference material):**

- **`design.md`** — the 40-section design spec that scopes the API + the runtime abstractions the database work forces us to introduce. Verbatim from the design hand-off; treat as authoritative reference for scope + invariants + phasing.
- **`phase-1-inventory.md`** — Phase 1 deliverable: runtime-leakage inventory across the existing SQLite/DuckDB integration surface.
- **`phase-2-status.md`** — Phase 2 landing report: Service trait + ServiceRegistry.
- **`phase-3-status.md`** — Phase 3 landing report: wasmos:data@1.0.0 WIT + Rust mirror.
- **`phase-4-status.md`** — Phase 4 Slice A landing report: wasmos:sqlite@1.0.0.
- **`phase-5-status.md`** — Phase 5 Slice A landing report + falsification finding.

**Per-phase detail (referenced by `plan.md`):**

- **`phase-5-slice-b-plan.md`** — concrete work plan for WIT resource dispatch (both engines).
- **`phase-5-slice-c-plan.md`** — concrete work plan for consumer migration (sqlink/ducklink extensions + wasmos:sql compatibility).
- **`phase-6-gate.md`** — Phase 6 gating doc: what evidence opens the gate, sub-item scope estimates, deliberate non-start rationale.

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
| **5** | `wasmos:duckdb` package: migrate `wasmos/ducklink/` wasm-hosted DuckDB consumers onto the same substrate. **Falsification step** — if DuckDB requires substantial changes to `wasmos:data`, the abstraction was SQLite-shaped and must be revisited before proceeding | **Slice A LANDED** 2026-09-25 — see `phase-5-status.md`. WIT contract (incl. `resource appender` per §25) + `wasmos-duckdb` crate + 22/22 tests (17 Slice A + 5 Class 1 LHF: Decimal + Date32 + Time64 + Timestamp reads). **Finding: wasmos:data v1 is not fatally SQLite-shaped** — 19 of 24 DuckDB variants now map cleanly; 5 residual gaps (i128 / u128 / Interval / Enum / nested types). Class 1 remaining gaps (i128/u128/Interval) are additive to wasmos:data v2; Class 2 (nested types) is a design fork awaiting consumer evidence. **Slice B (WIT resource dispatch, ~1200-1500 lines) planned at `phase-5-slice-b-plan.md`; Slice C (consumer migration, ~50-80 extensions) planned at `phase-5-slice-c-plan.md`.** |
| **6** | Advanced tabular integration: `tabular-source`, batch streams, Arrow, DuckDB virtual tables, component-backed table functions, predicate/projection pushdown | **GATED** per design §37 — see `phase-6-gate.md`. Evidence triggers named; scope estimated at ~2600 lines across 4 sub-items (6.a stream / 6.b tabular-source / 6.c Arrow / 6.d pushdown), evidence-driven, multi-session. |

## The one anti-pattern to catch during execution

From `design.md`'s final guidance:

> **Do not treat the objective as "make SQLite work through WasmOS." Treat SQLite as a falsifier for the WasmOS runtime abstraction.**

The most important test during implementation: if a difficulty in the SQLite integration is being solved by adding a `sqlite_*` method to the general WasmOS runtime, stop and determine which missing general abstraction SQLite has exposed.
