# Phase 4.2 — Transitive-Consumer Coupling Inventory

**Status:** landed 2026-08-27 alongside Phase 4.1 native-satisfier reclassification.
**Companion to:** the Phase 0 six-repo inventory, ADR-0029 Phase 4 migration plan.
**Goal:** enumerate the actual `wasmos-runtime` surface each transitive consumer on `MIGRATION_EXCEPTIONS` uses, so Phase 4 execution can drain the list by leverage (extract a subsystem → several exceptions drain) rather than by per-crate migration.

## Situation as of 2026-08-27

Post Phase 4.1, `runtime/dep-check/src/policy.rs::MIGRATION_EXCEPTIONS` holds 12 entries. Five are direct wasmtime consumers (`adapter-endive/js/wamr`, `wasmos-component-manager`, `wasmos-runtime`); seven are transitive. This report covers the seven transitive.

Full graph from `cargo run --bin scan -p wasmos-runtime-dep-check` (worktree at 22 commits above main):

```text
wasmos-capability-authority → wasmos-runtime → wasmtime            [dev-dep]
wasmos-chronos             → wasmos-capability-authority → wasmos-runtime → wasmtime
wasmos-chronos-e2e         → wasmos-runtime → wasmtime             [dev-dep]
wasmos-daemon              → wasmos-runtime → wasmtime             [production]
wasmos-girder-continuity   → girder-runtime → wasmtime             [external]
wasmos-scheduler           → wasmos-runtime → wasmtime             [dev-dep]
wasmos-scheduler-compat    → wasmos-chronos → wasmos-capability-authority → wasmos-runtime → wasmtime
```

Compare against the direct consumers (both `adapter-*` and `wasmos-component-manager` are covered separately by the Phase 4 direct-consumer plan).

## Per-consumer coupling shape

| Consumer | Dep kind | Actual surface used from `wasmos_runtime::*` | Notes |
|---|---|---|---|
| `wasmos-capability-authority` | **dev-dep** | `sql::SqlService`, `projections::Value` (2 tests); `host_invocation::InvocationScope`, `host_network::*`, `internal::HostState` (1 test: `network_connect_grant.rs`) | Zero production coupling — the crate's own `[dependencies]` never touch wasmos-runtime. |
| `wasmos-chronos` | (inherited) | zero — inherits via its `wasmos-capability-authority` dep in `[dependencies]` | The crate itself explicitly does not depend on `wasmos-runtime` (per its own package description). |
| `wasmos-chronos-e2e` | **dev-dep** | `sql::SqlService` **only** | Purpose-built test-fixture crate. Isolated exactly so this dev-dep wouldn't slow `wasmos-chronos` builds. |
| `wasmos-daemon` | **production** | `audit_boot::{DEFAULT_AUDIT_TENANT, stream_id, AUDIT_STORAGE_PATH_ENV_VAR}`, `audit_secure_log::SecureLogAdapter`, `bootstrap::init`, `sql` | Only real production consumer of the seven. Uses audit + bootstrap subsystems, not wasmtime execution. |
| `wasmos-girder-continuity` | (external) | zero from `wasmos-runtime`; production dep on `girder-runtime` | Peer-repo transitive — drains when girder migrates through its own copy of the abstraction (per Phase 4 multi-repo plan). Not addressable in this workspace. |
| `wasmos-scheduler` | **dev-dep** | `sql::SqlService`, `projections::Value` | Same shape as `wasmos-chronos-e2e`. |
| `wasmos-scheduler-compat` | (inherited) | zero — inherits via `wasmos-chronos` in `[dependencies]` | Cascade tail. |

## The recurring extraction lever

**`wasmos_runtime::sql::SqlService`** dominates: 3 of 7 transitive consumers pull `wasmos-runtime` exclusively for it (`wasmos-chronos-e2e`, `wasmos-scheduler`, most of `wasmos-capability-authority`'s tests). `wasmos_runtime::projections::Value` rides along because SqlService returns rows of `Value`.

Size + coupling of the sql module inside wasmos-runtime today:

- `src/sql/` — 6 files, ~700 lines (mod, types, parser, helpers, tests, shape, duckdb_adapter, sqlite_adapter).
- `src/sql_extensions/` — 5 files, ~2000 lines (mod, discover, config, instance, services).
- Cross-module deps within wasmos-runtime: `projections::{Value, ColumnType, ProjectionError}`, `procedures::*`.

Extraction target: a new workspace crate `wasmos-sql` (or `wasmos-sql-service`) holding `sql/` + `sql_extensions/` + the minimal `projections` + `procedures` surface they require. Wasmos-runtime re-exports the same names from the new crate so its own consumers see no change. External consumers switch their `wasmos-runtime` dep to `wasmos-sql`.

## Cascade table

Extractions and their drain effect on `MIGRATION_EXCEPTIONS`:

| Extraction | Drains |
|---|---|
| `SqlService` + `projections::Value` → `wasmos-sql` crate | `wasmos-chronos-e2e`, `wasmos-scheduler` |
| Above + move `network_connect_grant.rs` into the `wasmos-runtime` test tree (or portable-`HostCall` rewrite) | + `wasmos-capability-authority` → + `wasmos-chronos` (transitive tail) → + `wasmos-scheduler-compat` (transitive tail) = **5 total** |
| Above + `audit_boot`/`audit_secure_log`/`bootstrap::init` → `wasmos-boot-audit` crate | + `wasmos-daemon` = **6 total** |
| + `girder-runtime` migration (peer repo, out of scope here) | + `wasmos-girder-continuity` = **7 of 7** |

## Recommended Phase 4 execution order

1. **Phase 4.3 — `wasmos-sql` extraction** (~3000 lines moved, backward-compatible re-exports). Drains 2 exceptions directly. The largest single-lever move.
2. **Phase 4.4 — `network_connect_grant.rs` disposition.** Either (a) relocate to wasmos-runtime's own tests, or (b) rewrite against `HostImports::register` + a portable `HostCall` impl for `wasmos:host/network`. Option (b) is more work but produces a portable network-host stub other consumers can reuse. Drains 3 more (capability-authority + its two transitive tails).
3. **Phase 4.5 — audit-subsystem extraction.** Smaller than SqlService; scope-bounded. Drains `wasmos-daemon`. Would also decouple the daemon's boot path from the runtime crate, which is a standalone architectural win.
4. **Phase 4.6 — peer-repo migration.** `girder-runtime` gets its own runtime-abstraction adapter following ADR §48; `wasmos-girder-continuity` drains transitively. Coordinates with the girder team.

At the end of Phase 4.6, `MIGRATION_EXCEPTIONS` contains only the direct consumers (`adapter-*`, `wasmos-component-manager`, `wasmos-runtime`), which Phase 4 addresses separately by rewriting each against `wasmos-runtime-select`. The exit criterion — empty exceptions list — is then bounded by that direct-consumer work alone.

## What this report is NOT

- Not a migration executed. Zero code changes land alongside it; this is the plan Phase 4.3+ execute.
- Not a rewrite of the Phase 0 inventory. Phase 0 covered "what wasmtime API do the six repos use." This report covers "what wasmos-runtime API do the seven transitive workspace consumers use." Complementary layers.
- Not final on the extraction crate names. `wasmos-sql` vs. `wasmos-sql-service` vs. some other split is a Phase 4.3 decision.

## Verification

```text
$ cargo test -p wasmos-runtime-dep-check
  … 22 pass; enforce.rs matches policy after Phase 4.1 reclassification.

$ cargo run --bin scan -p wasmos-runtime-dep-check
  Observed wasmtime consumers (19):
    …
    wasmos-chronos-e2e: wasmos-chronos-e2e -> wasmos-runtime -> wasmtime
    …
  PASS — architectural invariant holds.
```

Numbers cited match the branch at commit `00fa800` (Phase 4.1).
