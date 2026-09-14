# Cross-catalog consistency meta-witness (batch 29)

Baseline: main at `e6cacaa` (merge of batch 28 — async-present catalog +
meta-witness). Third arc in the meta-witness discipline trilogy started
in batch 27 (sync catalog, merge `3c3d67d`) and continued in batch 28
(async catalog, merge `e6cacaa`). Cross-refs:

- `docs/design-async-phase-c-sync-invariant-meta-witness.md` (batch 27)
- `docs/design-async-phase-c-async-present-catalog.md` (batch 28)

## §1 Goal

Batches 27 and 28 landed two symmetric canonical-needle catalogs living
inside `mod tests` of `src/emit/mod.rs`:

- `sync_invariant_catalog::ALL` — 19 needles that MUST BE ABSENT from
  sync-only fixture emits (6 witnesses reference it).
- `async_present_catalog::ALL` — 20 needles that MUST BE PRESENT when
  the P3 async lane is on (27 witnesses reference it).

The two catalogs describe (from opposite angles) largely the same set
of canonical async-only identifiers. Batch 28's memo §3 (Cross-catalog
note) and §5 (deferred follow-up) explicitly called out the exposure:
where the async-present catalog re-encodes a bare identifier already
living in the sync catalog (e.g. `_bridgeEndpoint`, `JS_P3_WAITABLES`,
`_lookupScheduler`, `_schedulers`, `_makeScheduler`,
`_packSubtaskResult`, `beginHostImportSubtask`), the constants are
deliberately DUPLICATED rather than re-exported. The batch-27 catalog
is a frozen artifact and batch 28's mandate excluded touching it.

The concern this arc closes: **silent cross-catalog drift**. If someone
renames `sync_invariant_catalog::BRIDGE_ENDPOINT` from `"_bridgeEndpoint"`
to `"_bridge_endpoint"` but forgets to update
`async_present_catalog::BRIDGE_ENDPOINT_TOKEN`, both catalogs' local
meta-witnesses still pass — each is internally consistent — but the
cross-catalog invariant that BOTH describe the same canonical JS symbol
is silently broken. A real regression could then slip past both
catalogs individually.

This arc is **strictly additive** — no changes to either catalog,
no renames, no dedup moves. A single new meta-witness enforces the
cross-catalog invariant against both catalogs AS-IS.

## §2 Cross-catalog audit findings

Method: exhaustive scan of the Cartesian product
`sync_invariant_catalog::ALL × async_present_catalog::ALL`. For each
pair, classify:

- **EQUAL** — sync value exactly matches async value.
- **SYNC ⊂ ASYNC** — sync value is a proper substring of async value
  (compound async form wraps bare sync token). Legitimate and expected
  — the async catalog encodes canonical signatures and call-site
  prefixes that contain the bare identifier.
- **ASYNC ⊂ SYNC** — async value is a proper substring of sync value
  (currently no rows; would appear only if the sync catalog encodes a
  compound form that the async catalog fragments).
- **DIVERGE** — the two catalogs claim to cover the same identifier
  but the string values differ AND no substring relation holds.

**Audit result — 24 cross-catalog pairs, ZERO DIVERGE:**

| Underlying identifier         | sync const                | async const                             | Relation      |
|-------------------------------|---------------------------|-----------------------------------------|---------------|
| `_bridgeEndpoint`             | `BRIDGE_ENDPOINT`         | `BRIDGE_ENDPOINT_TOKEN`                 | EQUAL         |
| `_bridgeEndpoint`             | `BRIDGE_ENDPOINT`         | `BRIDGE_ENDPOINT_FN_SIG_MINIMAL`        | SYNC⊂ASYNC    |
| `_bridgeEndpoint`             | `BRIDGE_ENDPOINT`         | `BRIDGE_ENDPOINT_FN_SIG_PREFIX`         | SYNC⊂ASYNC    |
| `_bridgeEndpoint`             | `BRIDGE_ENDPOINT`         | `BRIDGE_ENDPOINT_FN_SIG_FULL`           | SYNC⊂ASYNC    |
| `_bridgeEndpoint`             | `BRIDGE_ENDPOINT`         | `BRIDGE_ENDPOINT_CALL_PREFIX`           | SYNC⊂ASYNC    |
| `_bridgeEndpoint`             | `BRIDGE_ENDPOINT`         | `BRIDGED_CONST_LET`                     | SYNC⊂ASYNC    |
| `_lookupScheduler`            | `LOOKUP_SCHEDULER`        | `LOOKUP_SCHEDULER_FN_DECL`              | SYNC⊂ASYNC    |
| `_lookupScheduler`            | `LOOKUP_SCHEDULER`        | `LOOKUP_SCHEDULER_CALL_PREFIX`          | SYNC⊂ASYNC    |
| `_lookupScheduler`            | `LOOKUP_SCHEDULER`        | `LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE`  | SYNC⊂ASYNC    |
| `_lookupScheduler`            | `LOOKUP_SCHEDULER`        | `LOOKUP_TASK_RETURN_DISPATCH_IDX0`      | SYNC⊂ASYNC    |
| `_makeScheduler`              | `MAKE_SCHEDULER`          | `MAKE_SCHEDULER_INSTANCE_DECL`          | SYNC⊂ASYNC    |
| `_schedulers`                 | `SCHEDULERS_MAP`          | `SCHEDULERS_MAP_NEW`                    | SYNC⊂ASYNC    |
| `_schedulers`                 | `SCHEDULERS_MAP`          | `SCHEDULERS_SET_INSTANCES_PREFIX`       | SYNC⊂ASYNC    |
| `_schedulers`                 | `SCHEDULERS_MAP`          | `SCHEDULERS_GET_INSTANCES_PREFIX`       | SYNC⊂ASYNC    |
| `_schedulers`                 | `SCHEDULERS_MAP`          | `SCHEDULERS_SET_UNDERSCORE_INSTANCE`    | SYNC⊂ASYNC    |
| `_schedulers`                 | `SCHEDULERS_MAP`          | `SCHEDULERS_SET_UNDERSCORE_MP`          | SYNC⊂ASYNC    |
| `_schedulers`                 | `SCHEDULERS_MAP`          | `REGISTER_SCHEDULERS_CALL_INDENT4`      | SYNC⊂ASYNC    |
| `_schedulers`                 | `SCHEDULERS_MAP`          | `BRIDGE_ENDPOINT_CALL_PREFIX`           | SYNC⊂ASYNC    |
| `_schedulers`                 | `SCHEDULERS_MAP`          | `LOOKUP_SCHEDULER_CALL_PREFIX`          | SYNC⊂ASYNC    |
| `_schedulers`                 | `SCHEDULERS_MAP`          | `LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE`  | SYNC⊂ASYNC    |
| `_schedulers`                 | `SCHEDULERS_MAP`          | `LOOKUP_TASK_RETURN_DISPATCH_IDX0`      | SYNC⊂ASYNC    |
| `JS_P3_WAITABLES`             | `JS_P3_WAITABLES_TOKEN`   | `JS_P3_WAITABLES_TOKEN`                 | EQUAL         |
| `_packSubtaskResult`          | `PACK_SUBTASK_RESULT`     | `SYNC_ARROW_PRODUCE_PACK`               | SYNC⊂ASYNC    |
| `beginHostImportSubtask`      | `BEGIN_HOST_IMPORT_SUBTASK` | `BEGIN_HOST_IMPORT_ASYNC_ARROW`       | SYNC⊂ASYNC    |

Counts: **2 EQUAL**, **22 SYNC⊂ASYNC**, **0 ASYNC⊂SYNC**, **0 DIVERGE**.

Sync needles with NO cross-catalog exposure (12 — sync-only concerns
that never surface positively on the async side, so they carry no
cross-catalog invariant): `JS_P3_SCHEDULER_TOKEN`, `CLASS_SCHEDULER`,
`INTRINSIC_TASK_RETURN`, `INTRINSIC_WAITABLE_SET_NEW`,
`INTRINSIC_SUBTASK_DROP`, `INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY`,
`ERROR_CONTEXT_NEW_MSG`, `ERROR_CONTEXT_DEBUG_MESSAGE`,
`ERROR_CONTEXT_DROP`, `ERROR_CONTEXT_INC_REF`,
`ERR_CTX_REFCOUNT_TABLE_DECL`, `ERR_CTX_REFCOUNT_TABLE_GET`. These are
deliberately not in scope of this arc — they may become in-scope in a
future cluster-F pass if the async catalog ever grows to positively
require, e.g., `class Scheduler` or `errorContextNew(msg)` as canonical
members of the async prelude. Today the async lane does emit those
symbols but the async catalog does not currently canonicalize them.

**Verdict — EQUAL + SYNC⊂ASYNC, no drift.** Every bare-identifier sync
needle that appears anywhere in the async catalog uses the identical
spelling. The audit surfaces the exact silent-drift exposure the arc
was designed for and finds it absent today — the meta-witness locks
that invariant going forward.

## §3 Meta-witness design

`p3_cross_catalog_consistency_meta_witness` (Layer-1 test in `mod tests`,
placed adjacent to the batch-27 and batch-28 meta-witnesses) enforces
four things in one arc:

1. **Documented pair count is correct.** `CROSS_CATALOG_PAIRS.len()`
   equals `EXPECTED_CROSS_CATALOG_PAIRS` (currently 24). Guards against
   an accidental table-row drop.
2. **Every documented pair's declared relation holds.** For each row
   in `CROSS_CATALOG_PAIRS`:
   - `EQUAL` → assert `sync_value == async_value`.
   - `SYNC_IN_ASYNC` → assert `async_value.contains(sync_value)` and
     `sync_value != async_value` (proper substring).
   - `ASYNC_IN_SYNC` → assert `sync_value.contains(async_value)` and
     `sync_value != async_value` (proper substring — reserved for
     future rows).
3. **No undocumented cross-catalog relation.** For every pair
   `(s, a) ∈ sync_invariant_catalog::ALL × async_present_catalog::ALL`,
   if `s == a` or `a.contains(s)` or `s.contains(a)`, that pair MUST
   appear in `CROSS_CATALOG_PAIRS` with the correct relation. New
   needles added to either catalog that create fresh cross-catalog
   overlap trip this check with a diagnostic listing the offending
   `(sync_const, async_const, relation)` triple and instructing the
   author to document the pair.
4. **Table integrity.** Each row's `sync_value` field must equal the
   value of the referenced sync const AT test time (the field IS the
   const reference, so this is checked implicitly by rule 2). Same
   for `async_value`.

**DIVERGE detection.** Genuine drift (e.g. sync catalog renamed to
`"_bridge_endpoint"` while async catalog keeps `"_bridgeEndpoint"`)
manifests in two ways:

- Rule 2 fires on the EQUAL row for `_bridgeEndpoint` because the two
  const values no longer match, with a diagnostic naming both consts
  and both values.
- Rule 3 fires because the previously-existing SYNC⊂ASYNC substring
  relation no longer holds, and the (now-stranded) documented pair is
  invalidated.

Both diagnostics point to the exact const pair whose invariant broke.

The meta-witness runs entirely against in-process const values (plus a
small O(sync × async) = 19 × 20 = 380-iteration scan for rule 3). No
`include_str!("mod.rs")` scan is needed — the enum-backed table gives
strong-typed access to both catalogs' const values directly.

## §4 Migration touch points

Source touches (all within `mod tests` in `src/emit/mod.rs`):

- New: `enum CrossCatalogRelation` (3 variants: `Equal`, `SyncInAsync`,
  `AsyncInSync`).
- New: `struct CrossCatalogPair` (5 fields — identifier documentation,
  two const-name strings for diagnostics, two value string references,
  relation).
- New: `const CROSS_CATALOG_PAIRS: &[CrossCatalogPair]` (24 entries).
- New: `const EXPECTED_CROSS_CATALOG_PAIRS: usize = 24`.
- New: `fn p3_cross_catalog_consistency_meta_witness()` (~80 lines,
  including rule-3 full scan and diagnostic formatting).

**Zero touches** to:

- `sync_invariant_catalog` (batch 27's artifact — frozen).
- `async_present_catalog` (batch 28's artifact — frozen).
- The batch-27 or batch-28 meta-witnesses.
- The 6 sync-invariant witnesses or the 27 async-present witnesses.
- `SYNC_INVARIANT_WITNESS_NAMES` / `ASYNC_PRESENT_WITNESS_NAMES`.
- Any runtime code (`src/marshal.rs`, `src/transpile.rs`, …).
- Any snapshot under `tests/expected/`.
- Any fixture under `tests/fixtures/`.

## §5 Zero-snapshot-delta expectation

No emit-side runtime code changes. All edits live under `#[cfg(test)]`.
Snapshot delta MUST be zero files / zero lines.
Acceptance: `cargo test --test snapshots` green WITHOUT `BLESS=1`.

## §6 Acceptance criteria

1. `cargo build` green.
2. `cargo test` green — pass count `>=` baseline + 1 (the new
   meta-witness).
3. `cargo test --test snapshots` green WITHOUT `BLESS=1`.
4. All 6 batch-27 sync-invariant witnesses still pass unchanged.
5. All 27 batch-28 async-present witnesses still pass unchanged.
6. Both existing meta-witnesses
   (`p3_sync_only_invariant_catalog_meta_witness`,
   `p3_async_present_catalog_meta_witness`) still pass unchanged.
7. The new `p3_cross_catalog_consistency_meta_witness` fires and
   passes.
8. Branch `refactor/cross-catalog-consistency` not pushed, not merged
   to main.

## §7 Future deferrals (retained from batch 28 §5, refined)

- **Cluster-F candidate lift.** Single-site scheduler-bridge method
  needles (`_scheduler.futureNewFromPromise(`,
  `_scheduler.streamNewFromAsyncIterable(`,
  `_scheduler.callAsyncExport(`) are still not in `async_present_catalog`.
  If they migrate in, the cross-catalog scan may surface new
  SYNC⊂ASYNC relations (against sync `_scheduler` — currently absent
  from sync catalog too). Not blocking.
- **Dedup pass.** For the 2 EQUAL pairs (`_bridgeEndpoint`,
  `JS_P3_WAITABLES`), a mechanical follow-up arc could hoist the
  string literal into a single shared `pub const` in a new
  `catalog_common` module and have both catalogs re-export it. Batch
  29's meta-witness makes that refactor a purely mechanical safety-
  net-covered rename — the invariant is already locked. Deferred so
  this arc stays purely additive.
- **Sync-lane positive catalog for `class Scheduler` / error-context
  helpers.** If a future witness needs to positively assert the
  presence of `errorContextNew(msg)` in an async-lane emit (currently
  only the sync catalog asserts its absence in sync fixtures), an
  async-catalog cluster-F row would appear and this meta-witness's
  rule-3 scan would surface the new cross-catalog SYNC⊂ASYNC pair,
  forcing a documented entry.
- **Bare-identifier canonical registry.** A long-term refinement:
  build a canonical `identifier → definition-location` registry that
  both catalogs consult, replacing the per-catalog `pub const` style.
  Non-trivial refactor; the current three-catalog+meta-witness
  discipline is sufficient defense in depth for the P3 async-lane
  work through phases C4-C8.

**Trilogy status.** With this arc landing, the meta-witness discipline
covers:

- sync-only absence (batch 27 — 19 needles × 6 witnesses).
- async-only presence (batch 28 — 20 needles × 27 witnesses).
- cross-catalog consistency (batch 29 — 24 pair rows, meta of the
  above two).

No fourth catalog is presently indicated. A cluster-F fan-out becomes
warranted only when a fresh needle-family lands that cannot express
itself under one of these three shapes.
