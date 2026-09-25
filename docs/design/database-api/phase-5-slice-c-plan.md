# Phase 5 Slice C — consumer migration: concrete work plan

**Status:** planned; not yet executed. Blocked on Slice B.

## The migration surface

Two disjoint consumer bases live in the wasmos tree today, plus one external consumer in `wasmos-sql`:

### `wasmos/sqlink/extensions/*` — 230 wasm extension components

Each extension is a workspace member with:
- `Cargo.toml` importing `sqlink:wasm/*` bindgen crates.
- `wit/` — local WIT deps (mostly `sqlite:extension/*` + `wasi:*`).
- `src/lib.rs` — cargo-component cdylib importing SQLite host functions.

Sample counts (from `sqlink/extensions/*/wit/` grep — see Phase 1 inventory): 230 components. **Not every extension actually calls SQL** — many are pure computation cells that only touch `sqlite:extension/scalar-function` for registration. The migration surface is only the extensions that IMPORT SQL execution — a subset. Phase C.1 below scopes it.

### `wasmos/ducklink/extensions/*` — 232 wasm extension components

Same shape, targeting `duckdb:extension@5.0.0`. Same "not all extensions execute SQL" rider.

### `wit/deps/wasmos-sql/sql.wit` — legacy `wasmos:sql@1.0.0` package

Used by cross-engine SELECT/CALL consumers (Chronos, capability-authority, scheduler). Uses `list<row>` materialisation (design §2.5 violation).

## Concrete work items

### C.1 — Inventory the actual SQL-executing extension subset

Not every sqlink/ducklink extension imports SQL execution — many just register scalar UDFs or virtual-table modules. The Slice C target is only extensions whose components import `wasmos:sql/session` (today) or would import `wasmos:sqlite/session` / `wasmos:duckdb/session` (post-Slice-B).

Grep pattern:

```bash
grep -rln 'import.*execute\|import.*query\|sqlite-high-level' \
    wasmos/sqlink/extensions wasmos/ducklink/extensions
```

Estimated subset: **50-80 extensions** across both trees, not 462. The rest are computation cells that don't need migration.

### C.2 — Reconcile with `wasmos:sql@1.0.0`

Two options; the choice is a design call, not an implementation detail:

**C.2.a — Keep `wasmos:sql@1.0.0` as a compatibility layer.** A new crate `wasmos-sql-compat` exports `wasmos:sql/session` and internally routes to `wasmos:sqlite/session` (or `wasmos:duckdb/session` per the existing schema-routing rule in `wasmos-sql-types::Engine::for_schema`). Existing `wasmos:sql/session` clients (Chronos, scheduler, cap-authority) continue to compile untouched.

**C.2.b — Deprecate `wasmos:sql@1.0.0`.** Every current consumer migrates to `wasmos:sqlite/session` OR `wasmos:duckdb/session` explicitly. Removes the abstraction layer but loses cross-engine SELECT/CALL portability.

**Recommendation:** C.2.a. Cross-engine consumers exist and depend on the routing behaviour. Compatibility shim is ~200 lines + tests; deprecation touches every consumer.

### C.3 — Migrate SQLite-executing extensions

Per extension in the C.1 subset:

- `Cargo.toml`: change bindgen dep (from local `sqlink:wasm/*` bindings to a `wasmos:sqlite`-based binding crate).
- `wit/`: add `wasmos-sqlite`/`wasmos-data` WIT deps (may be symlinks to `wasmos/wit/deps/` after Slice C.3.z consolidates).
- `src/lib.rs`: replace `sqlink::wasm::high_level::query()` calls with `wasmos::sqlite::session::query()` (or whichever binding-crate name the Slice B fixture used).

Mechanical per-file: ~10-30 lines edited per extension. Total: **~50-80 extensions × ~20 lines = ~1000-1600 lines**, mostly deletions + import renames.

**Best done as a sed script + spot-check pass, not by hand.**

### C.4 — Migrate DuckDB-executing extensions

Same pattern, targeting `wasmos:duckdb/session`. Slightly bigger surface because ducklink extensions often import more of the DuckDB extension world.

### C.5 — Wire the compatibility layer at wasmos-runtime edge

If C.2.a chosen: install `wasmos-sql-compat` on the wasmos-runtime's default `ServiceRegistry` so components that import `wasmos:sql/session` keep working alongside components that import `wasmos:sqlite/session` directly.

### C.6 — Retire `sqlink/wit/sqlite-high-level.wit` and `sqlink/wit/sqlite-low-level.wit`

Once C.3 migrates every consumer of these WITs, the sqlink-internal WIT files retire. **NOT** to delete outright — they stay as an internal-to-sqlink implementation detail for the in-Wasm SQLite embedding surface. What retires is the *external* facing surface — the WIT dep in extension components.

## Scope estimate

- C.1 inventory: 1 day.
- C.2 compatibility layer: **~300 lines** + tests.
- C.3 SQLite extension migration: 50-80 files × trivial edit each, **~2 days** including spot-checks.
- C.4 DuckDB extension migration: same, **~2 days**.
- C.5 default-registry wiring: **~50 lines**.
- C.6 documentation update: **~1 day**.

**Total Slice C ballpark: 1-2 weeks** of focused engineering, needs care in the mechanical-migration phase to avoid breaking cross-references.

## Blocking dependencies

- **Slice B must land first.** Extensions can't migrate onto a WIT contract that has no working host handler.
- **C.2 decision must be made.** Design call, not implementation call — user's choice.

## What Slice C doesn't do

- Migrate native-side sqlink / ducklink consumers (those are downstream per design §38 — separate repos, separate campaigns).
- Deprecate the `sqlite:extension@1.0.0` WIT package used inside sqlink's in-Wasm implementation — that's a sqlink-internal concern, not a wasmos concern.
- Touch the `wasmos:sql-procedure@1.0.0` package (procedure providers) — that's a separate abstraction layer above `wasmos:sql/session`.
