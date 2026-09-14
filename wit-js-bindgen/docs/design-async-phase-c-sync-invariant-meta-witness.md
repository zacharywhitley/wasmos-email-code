# Sync-invariant meta-witness — audit + canonical catalog (batch 27)

Baseline: main at `d5e7019` (merge of batch 26 — `element_descriptor_pair_for_prim`
helper refactor).

## §1 Goal

Prevent silent drift across the accumulated set of `p3_*_sync_only_*`
witnesses in `src/emit/mod.rs`. Each witness asserts that some P3
async-only symbol does NOT leak into a sync-only fixture emit. There is
no meta-check today that the needles they assert are drawn from a
shared canonical catalog — a witness could quietly assert against a
misspelled or narrowed needle and continue to pass while a real
regression slips by another witness whose needle set does not overlap.

Batch 25's `AskUserQuestion` follow-up flagged this ("candidate B" in
fixup-12 §15); batch 26 landed the deserialize-arm consolidation (the
"more recommended" candidate A). This arc lands the candidate-B
mitigation.

## §2 Audit findings (before-table)

Search: `rg 'sync_only_invariant|sync_invariant|sync_only|fn p3_.*sync' src/emit/mod.rs`.

Legitimate string-inspection witnesses that assert "this P3 needle is
ABSENT in the sync-only emit":

| # | Witness (`fn` name)                                             | Line  | Needles asserted absent                                                                                                                                                    |
|---|-----------------------------------------------------------------|-------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| 1 | `p3_c6a_lookup_scheduler_absent_for_sync_fixture_03_shape`      | 1903  | `_lookupScheduler`, `_schedulers`                                                                                                                                          |
| 2 | `p3_c6b_scheduler_intrinsic_methods_absent_for_sync_fixture_shape` | 2024 | `taskReturn(...values)`, `waitableSetNew`, `subtaskDrop`, `errorContextNewFromMemory`                                                                                       |
| 3 | `p3_c6c_sync_only_import_wrap_sites_unchanged`                  | 2296  | `_packSubtaskResult`, `beginHostImportSubtask`, `class Scheduler`                                                                                                          |
| 4 | `p3_c6d_bridge_endpoint_absent_for_sync_fixture_03_shape`       | 2364  | `_bridgeEndpoint`                                                                                                                                                          |
| 5 | `p3_dual_table_migration_sync_only_invariant_holds`             | 5710  | `errorContextNew(msg)`, `errorContextDebugMessage(handle)`, `errorContextDrop(handle)`, `errorContextIncRef(handle)`, `_errCtxRefcountTable = _makeHandleTable`, `_errCtxRefcountTable.get` |
| 6 | `p3_c7_async_abi_off_default_matches_pre_c6d_behavior`          | 6469  | `_bridgeEndpoint`, `_makeScheduler`, `_lookupScheduler`, `JS_P3_WAITABLES`, `JS_P3_SCHEDULER`                                                                              |

Tangential witnesses that name "sync-only" but do NOT match the
absent-needle shape (excluded from the catalog; documented for the
record):

| # | Witness                                             | Line | Why excluded                                                                    |
|---|-----------------------------------------------------|------|---------------------------------------------------------------------------------|
| A | `async_surface_off_on_sync_only_world`              | 1343 | Asserts `!ctx.async_surface_seen` (flag, not emit string)                       |
| B | `p3_c7_async_abi_on_fails_loud_on_sync_only_world`  | 6514 | Asserts a diagnostic message from `expect_err`, not sync-fixture emit content   |

**Verdict — DIVERGE.** The six catalog witnesses each assert a
narrower, batch-specific subset of "P3 needles forbidden in sync-only
emit." The needle sets are legitimately different because each was
landed with a specific deliverable (C6a scheduler lookup, C6b
intrinsics, C6c wrap sites, C6d bridge endpoint, dual-table migration,
C7 async-abi flag) and pinning the check to that deliverable's
freshly-introduced symbols is the intended semantic.

Forcing every witness to iterate the full canonical set would DILUTE
each witness — a C6a test would then trip on C6d bridge symbols,
telling us less about which regression fired. The right refactor is
to keep each witness scoped but require its needles to be drawn from a
shared, deduplicated catalog.

## §3 Canonical pattern chosen + rationale

Introduce a private `mod sync_invariant_catalog` inside `mod tests`
that owns:

- One `pub const` per canonical forbidden needle, grouped by cluster
  (bridge/scheduler plumbing, JS_P3_* prelude gates, Scheduler class +
  subtask wrappers, scheduler intrinsic methods, error-context helpers).
- A `pub const ALL: &[&str]` slice — the complete catalog.

Each of the six witnesses in §2 is rewritten to reference constants
from the catalog rather than inline the needle string. Existing
witnesses that already loop over a needle slice (#2, #5, #6) become
loops over constant references; witnesses with a fixed short list
(#1, #3, #4) also switch to constants.

The rewrite keeps every witness's needle SUBSET unchanged — no test
gains or loses semantic reach. Zero snapshot delta expected.

## §4 Meta-witness design

`p3_sync_only_invariant_catalog_meta_witness` (Layer-1 test in
`mod tests`) asserts four things in one arc:

1. **Catalog non-empty and deduplicated.** `ALL.len()` matches the
   expected count (currently 19) and every entry is unique. Guards
   against a rebase-conflict duplicate paste or an accidental delete.
2. **Every catalog constant appears in `ALL`.** Verified by iterating
   over each named `pub const` symbol via a listing test (implemented
   as a direct membership check for each named constant — this is what
   the compiler + `#[allow(dead_code)]` discipline cannot enforce).
3. **No re-inlining outside the catalog.** Scans `include_str!("mod.rs")`
   for every canonical needle string. For each catalog entry, the file
   MUST contain the constant name reference somewhere and MUST NOT
   contain the raw string literal inside a `js.contains(...)` or
   `snap.contains(...)` context outside the catalog module itself.
   (Implemented conservatively: verify each needle's raw literal
   appears in the source only inside the catalog block or in
   surrounding prose/comments — no fresh `contains("<needle>")`
   inlinings.)
4. **Every witness references at least one catalog constant.** For
   the six named witness function names in §2, the source of each
   function body contains at least one `sync_invariant_catalog::`
   reference. This is the anti-drift lock: a new future witness that
   inlines a bare needle string trips assertion #3; a rename of a
   witness that drops its catalog reference trips assertion #4.

The witness runs against `include_str!("mod.rs")` (own source), which
is idiomatic in this file (see `p3_c8_runtime_fixup_8_defect_12_witness_sibling_alias_emit`
which does the same trick for `transpile.rs`).

## §5 Migration touch points

Source touches (all within `mod tests` in `src/emit/mod.rs`):

- New: `mod sync_invariant_catalog { ... }` block (~50 lines).
- New: `fn p3_sync_only_invariant_catalog_meta_witness()` (~50 lines).
- Rewrite: 6 witnesses listed in §2 (each switches inline `"..."`
  literals to `sync_invariant_catalog::CONST_NAME` references).

No snapshot touches. No `src/marshal.rs` touches. No changes to any
function outside `mod tests` in `src/emit/mod.rs`. No changes to
`docs/` beyond this memo.

## §6 Zero-snapshot-delta expectation

No emit-side runtime code changes. All edits live under `#[cfg(test)]`.
Snapshot delta MUST be zero files / zero lines.
Acceptance: `cargo test --test snapshots` green WITHOUT `BLESS=1`.

## §7 Acceptance criteria

1. `cargo build` green.
2. `cargo test` green — pass count `>=` baseline + 1 (the new
   meta-witness).
3. `cargo test --test snapshots` green WITHOUT `BLESS=1`.
4. All six pre-existing witnesses in §2 still pass with unchanged
   semantics.
5. Meta-witness fires and passes.
6. Branch `refactor/sync-invariant-meta-witness` not pushed, not
   merged to main.
