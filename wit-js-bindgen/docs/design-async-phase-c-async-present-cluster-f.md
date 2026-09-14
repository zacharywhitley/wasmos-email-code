# Async-present catalog Cluster-F — scheduler-bridge method call prefixes (batch 31)

Baseline: main at `52e807b` (merge of batch 30 — `catalog_common` dedup).

## §1 Goal

Batch 28 (merge `e6cacaa`) landed `async_present_catalog` — a 20-needle
catalog covering 27 async-present witnesses across five clusters
(A: `_bridgeEndpoint` def/call; B: scheduler-map plumbing; C:
`_lookupScheduler` + late-bound dispatch; D: sync-arrow subtask wire;
E: `JS_P3_*` prelude gates). Its §5 explicitly deferred a Cluster-F
candidate:

> "Cluster-F candidate: single-site scheduler-bridge method needles
> (`_scheduler.futureNewFromPromise(`,
> `_scheduler.streamNewFromAsyncIterable(`,
> `_scheduler.callAsyncExport(`) — deferred to keep catalog tight."

Batch 29's memo §7 (`design-async-phase-c-cross-catalog-consistency.md`)
retained the deferral:

> "**Cluster-F candidate lift.** Single-site scheduler-bridge method
> needles … are still not in `async_present_catalog`. If they migrate
> in, the cross-catalog scan may surface new SYNC⊂ASYNC relations
> (against sync `_scheduler` — currently absent from sync catalog too).
> Not blocking."

This arc lifts the three candidates. The batch-28 exclusion rationale
("single-site anchors, low drift risk") no longer holds for the
`_scheduler.callAsyncExport(_instance.exports["do-work"]` literal: it
recurs verbatim in three separate witnesses on main, which is exactly
the cross-witness reuse pattern the catalog discipline exists to lock.
`_scheduler.futureNewFromPromise(` recurs in two, and
`_scheduler.streamNewFromAsyncIterable(` in one (grouped for cluster
coherence — same emit path, same drift risk).

## §2 Audit findings

Direct grep against `src/emit/mod.rs`:

```
rg '_scheduler\.futureNewFromPromise\(' src/emit/mod.rs         → 2 sites (L2049, L2409)
rg '_scheduler\.streamNewFromAsyncIterable\(' src/emit/mod.rs   → 1 site  (L2078)
rg '_scheduler\.callAsyncExport\(' src/emit/mod.rs              → 3 sites (L1993, L2248, L2405)
                                                                  + 2 comments (L1923, L2246)
rg '_scheduler\.[a-zA-Z]+\(' src/emit/mod.rs                    → adds L1237 = `_scheduler.beginHostImportSubtask(async () => {`
                                                                  which is already covered by
                                                                  async_present_catalog::BEGIN_HOST_IMPORT_ASYNC_ARROW
                                                                  (Cluster D). No other bare
                                                                  `_scheduler.` method-call needles surface.
```

The broadened grep surfaces no additional out-of-list method needles.
Scope stays exactly on the batch-28 §5 candidate triple.

### §2a Before-table

| # | Needle (as inlined today)                                                      | Inline witness                                                       | Line | Fixture / grounding                                                               |
|---|--------------------------------------------------------------------------------|----------------------------------------------------------------------|------|-----------------------------------------------------------------------------------|
| 1 | `"_scheduler.callAsyncExport(_instance.exports[\"do-work\"]"`                  | `p3_c5a_async_export_wrapper_uses_call_async_export`                 | 1993 | `emit_js` fixture-40 shape → grounds against `tests/expected/40-future-scalar/w.mjs` L2233 (`_scheduler.callAsyncExport(_instance.exports["do-work"], [], (values) => _liftFuture(values[0]));`) |
| 2 | `"_scheduler.callAsyncExport(_instance.exports[\"do-work\"]"`                  | `p3_c6a_consumer_scheduler_map_populated_for_fixture_40_shape`       | 2248 | same fixture-40 emit_js grounding                                                 |
| 3 | `"_scheduler.callAsyncExport(_instance.exports[\"do-work\"]"`                  | `p3_c6b_option_b_invariant_preserved_wrap_site_text_unchanged`       | 2405 | `emit_js(P3_C6B_ASYNC_FIXTURE_WIT, "w")` — same fixture-40 shape                  |
| 4 | `"_scheduler.futureNewFromPromise("`                                           | `p3_c5b_import_wrapper_uses_scheduler_future_bridge_for_fixture_40`  | 2049 | `emit_js` fixture-40 shape → grounds against `40-future-scalar/w.mjs` L2215       |
| 5 | `"_scheduler.futureNewFromPromise("`                                           | `p3_c6b_option_b_invariant_preserved_wrap_site_text_unchanged`       | 2409 | same fixture-40 shape                                                             |
| 6 | `"_scheduler.streamNewFromAsyncIterable("`                                     | `p3_c5b_import_wrapper_uses_scheduler_stream_bridge`                 | 2078 | synthetic WIT (`import listen: async func() -> stream<u8>`) via `emit_js`; grounding via the emit_js round-trip only (no on-disk fixture emits a top-level stream *import*; fixture 41 stream-bytes is a stream *export* and calls `_scheduler.callAsyncExport`, not `_scheduler.streamNewFromAsyncIterable`). The `emit_js` grounding path is identical to the C5b design's canonical dispatch and locks against emit-side drift the same way Cluster D's `SYNC_ARROW_PRODUCE_PACK` does. |

The `_scheduler.callAsyncExport(_instance.exports["do-work"]` string
is verbatim-identical across all three inline sites; one canonical
constant covers all three. The `_scheduler.futureNewFromPromise(`
prefix is verbatim-identical across both inline sites; one constant
covers both. The stream prefix is single-site but grouped for cluster
coherence — same emit path (C5b top-level async import lower), same
drift-risk profile, and the batch-28 §5 candidate list groups the
three together.

## §3 Cluster design decision — **new Cluster F**

**Decision:** add a new Cluster F rather than extending Cluster D.

Rationale:

- **Semantic distinctness.** Cluster D covers the *sync-arrow subtask
  wire* — the C6c async-lower `beginHostImportSubtask` sequence
  (`SYNC_ARROW_PRODUCE_PACK` + `BEGIN_HOST_IMPORT_ASYNC_ARROW`).
  Cluster F covers *scheduler-bridge method call sites* — the C5a/C5b
  top-level async lift/lower dispatch. Different design phase, different
  emit path, different drift-risk profile. Collapsing them would mask
  the clean cluster-A→E semantic layering the catalog established.
- **Cluster-count discipline.** Cluster count (5 → 6) tracks the
  distinct emit phases the async-present witnesses cover; extending
  D would silently inflate a 2-needle cluster into a 5-needle mixed-
  purpose one.
- **Cross-catalog implication.** No sync-catalog identifier substring-
  contains or is contained by any of the three new needles (see §5).
  The batch-29 rule-3 full-scan surfaces no undocumented cross-catalog
  relations; `EXPECTED_CROSS_CATALOG_PAIRS` stays at 24.

### §3a Cluster F needles (3)

- **`SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK`** = `"_scheduler.callAsyncExport(_instance.exports[\"do-work\"]"`
  Analog of `LOOKUP_TASK_RETURN_DISPATCH_IDX0`: a canonical
  fixture-40 wrap-site prefix. The `"do-work"` tail is fixture data,
  but the assertion's drift-risk is exactly what a shared constant
  protects — a rename of `callAsyncExport` in the emit path would
  silently pass a locally-narrowed witness while failing another whose
  subset does not overlap.
- **`SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX`** = `"_scheduler.futureNewFromPromise("`
  Canonical C5b top-level future<T> import-wrapper prefix.
- **`SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX`** = `"_scheduler.streamNewFromAsyncIterable("`
  Canonical C5b top-level stream<T> import-wrapper prefix.

## §4 Migration touch points

Source touches (all within `mod tests` in `src/emit/mod.rs`):

- Extend `mod async_present_catalog` with Cluster F (3 `pub const`s +
  3 `ALL` slice entries). No changes to existing clusters A–E.
- Extend `ASYNC_PRESENT_WITNESS_NAMES` with 4 new witness names
  (`p3_c5a_async_export_wrapper_uses_call_async_export`,
  `p3_c5b_import_wrapper_uses_scheduler_future_bridge_for_fixture_40`,
  `p3_c5b_import_wrapper_uses_scheduler_stream_bridge`,
  `p3_c6b_option_b_invariant_preserved_wrap_site_text_unchanged`);
  the fifth affected witness
  (`p3_c6a_consumer_scheduler_map_populated_for_fixture_40_shape`) is
  already listed.
- Rewrite the 5 witnesses (6 inline-literal sites in total) to `use
  async_present_catalog::CONST` and reference the constants.
- Extend the batch-28 meta-witness's manual `pub const` enumeration
  (rule 2) with the 3 new constants.
- Bump `EXPECTED_ASYNC_PRESENT_CATALOG_LEN` from 20 to 23.
- Extend the batch-29 meta-witness's `async_named` reverse-map slice
  with the 3 new (name, value) rows so the rule-3 full-scan stays
  complete against the new `ALL` length.

**No changes to:**

- `sync_invariant_catalog` or the batch-27 meta-witness.
- `catalog_common` or the batch-30 dedup module.
- Existing async-present Cluster A–E constants or their inline sites.
- `ASYNC_PRESENT_WITNESS_NAMES` entries already present.
- `CROSS_CATALOG_PAIRS` table body or `EXPECTED_CROSS_CATALOG_PAIRS`
  (see §5).
- Batch-26 frozen-string witnesses or `element_descriptor_pair_for_prim`.
- Any runtime code in `src/marshal.rs` or `src/emit/{js,transpile}.rs`.
- Any test fixture snapshot.

**Deferred follow-ups (out of scope):**

- **Cluster-F method-definition rows.** The Scheduler class-body
  method signatures — `futureNewFromPromise(promise, elemDesc)`,
  `streamNewFromAsyncIterable(iter, elemDesc)`,
  `errorContextFromValue(err)` — are asserted in
  `p3_c5b_scheduler_bridge_methods_defined_in_prelude_for_fixture_40`
  (L2118). They are prelude *signatures*, not call-site prefixes;
  distinct concern from Cluster F's dispatch-side. Batch 28 §5 also
  did not list them. Left for a future Cluster-G pass if a symmetry
  argument for lifting prelude-signature literals emerges.
- **Sync-side absence-of-bridge-methods row.**
  `p3_c5b_scheduler_bridge_methods_absent_for_fixture_03_shape`
  (L2091) iterates bare method-name needles (`futureNewFromPromise`,
  `streamNewFromAsyncIterable`, `errorContextFromValue`) and asserts
  their ABSENCE in sync-only shape. This is a sync-invariant witness
  (would slot into `sync_invariant_catalog` as a new Cluster F′); the
  arc constraints explicitly bar touching the sync catalog, so it is
  left for a future sync-side follow-up.
- **`p3_c5a_single_return_unwrap_in_liftreturn_closure`** (L2004)
  and analogous single-site closure-shape witnesses assert on
  `(values) => _liftFuture(values[0])` — closure syntax, not scheduler-
  bridge. Not on batch 28 §5 candidate list; out of scope.

## §5 Zero-snapshot-delta expectation

No emit-side runtime code changes. All edits live under `#[cfg(test)]`.
Snapshot delta MUST be zero files / zero lines. Acceptance:
`cargo test --test snapshots` green WITHOUT `BLESS=1`.

### §5a Cross-catalog implication

The batch-29 rule-3 full-scan iterates `sync_invariant_catalog::ALL`
× `async_present_catalog::ALL` and flags any (s, a) pair where
`s == a`, `a.contains(s)`, or `s.contains(a)`.

For each new Cluster-F needle:

- `"_scheduler.callAsyncExport(_instance.exports[\"do-work\"]"` —
  does not contain and is not contained by any of the 19 sync-catalog
  strings (the closest identifiers are `MAKE_SCHEDULER="_makeScheduler"`
  and `LOOKUP_SCHEDULER="_lookupScheduler"`, both distinct prefixes;
  `SCHEDULERS_MAP="_schedulers"` differs in plural vs singular; the
  bare `_scheduler` identifier does not live in the sync catalog).
- `"_scheduler.futureNewFromPromise("` — same reasoning.
- `"_scheduler.streamNewFromAsyncIterable("` — same reasoning.

No new `CROSS_CATALOG_PAIRS` row is required.
`EXPECTED_CROSS_CATALOG_PAIRS` stays at 24. The rule-3 full-scan will
independently verify this at meta-witness runtime; if the scan surfaces
an undocumented relation, the meta-witness bails with a diagnostic and
this memo section is falsified — but the reasoning above is exhaustive
against the current sync catalog.

### §5b Meta-witness disposition

- **Batch-27** (`p3_sync_only_invariant_catalog_meta_witness`) —
  untouched; sync catalog unchanged. Passes.
- **Batch-28** (`p3_async_present_catalog_meta_witness`) — accommodated
  cleanly:
  - Rule 1 (dedup + `EXPECTED_ASYNC_PRESENT_CATALOG_LEN`): bumped 20 → 23.
  - Rule 2 (every pub const in `ALL`): extended manual enumeration
    with 3 new rows.
  - Rule 3 (every listed witness references `async_present_catalog::`):
    the 4 newly-listed witnesses each import a Cluster-F constant.
  - Rule 4 (no listed witness inlines a catalog needle as a raw
    literal): the 5 refactored witnesses now source needles via `use`
    imports; no inline literal survives.
- **Batch-29** (`p3_cross_catalog_consistency_meta_witness`) —
  accommodated cleanly:
  - Rule 1 (`EXPECTED_CROSS_CATALOG_PAIRS` == `CROSS_CATALOG_PAIRS.len()`):
    stays 24. No table change.
  - Rule 2 (documented pair relations hold): unchanged.
  - Rule 3 (reverse-map sanity: `async_named.len()` ==
    `async_present_catalog::ALL.len()`): extend `async_named` with 3
    new rows so length stays in sync with the catalog. Full-scan
    surfaces no undocumented relations (per §5a).

No meta-witness rule bodies are loosened.

## §6 Acceptance criteria

1. `cargo build` green.
2. `cargo test` green; total pass count ≥ baseline (no test removed,
   5 witnesses refactored preserving semantics, 0 tests added; the 3
   existing meta-witnesses still cover the enlarged catalog).
3. `cargo test --test snapshots` green WITHOUT `BLESS=1`.
4. All 5 pre-existing scheduler-bridge witnesses still pass — each
   assertion preserved verbatim except the literal → constant swap.
5. All three meta-witnesses (batch 27 / 28 / 29) still pass; batch 28
   witnesses the enlarged 23-needle catalog and the 4 newly-listed
   witness names; batch 29 witnesses the unchanged 24-pair table
   against the enlarged async-catalog scan slice.
6. Branch `refactor/async-present-cluster-f` not pushed, not merged
   to main.
