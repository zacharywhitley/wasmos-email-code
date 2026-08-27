# Sync-invariant catalog Cluster F′ — scheduler-bridge method absence needles (batch 32)

Baseline: main at `c41ec69` (merge of batch 31 — async-present Cluster F).

## §1 Goal

Batch 27 (merge `3c3d67d`) landed `sync_invariant_catalog` — a 19-needle
canonical catalog covering the sync-only invariant assertions across
five clusters (A: cross-scope bridge + scheduler-map plumbing;
B: `JS_P3_*` prelude gates; C: `Scheduler` class + subtask wrappers;
D: `Scheduler` intrinsic methods (async-only); E: `Scheduler`-owned
error-context helpers).

Batch 31 (merge `c41ec69`) landed the symmetric async-side Cluster F —
scheduler-bridge method call-site prefixes:
`_scheduler.callAsyncExport(...)`,
`_scheduler.futureNewFromPromise(`,
`_scheduler.streamNewFromAsyncIterable(`. Its §4 followup-block
explicitly deferred the mirror sync-side arc:

> "Sync-side absence-of-bridge-methods row.
> `p3_c5b_scheduler_bridge_methods_absent_for_fixture_03_shape`
> (L2091) iterates bare method-name needles (`futureNewFromPromise`,
> `streamNewFromAsyncIterable`, `errorContextFromValue`) and asserts
> their ABSENCE in sync-only shape. This is a sync-invariant witness
> (would slot into `sync_invariant_catalog` as a new Cluster F′); the
> arc constraints explicitly bar touching the sync catalog, so it is
> left for a future sync-side follow-up."

This arc is that follow-up. It is the direct symmetric mirror of
batch 31: async-side Cluster F lifted the *presence* call-site
prefixes; this arc lifts the *absence* bare method-name needles.

## §2 Audit findings

### §2a Target witness

`p3_c5b_scheduler_bridge_methods_absent_for_fixture_03_shape`
(`src/emit/mod.rs` L2126) — the only sync-invariant witness that
inlines the batch-31 §4 candidate triple:

```rust
for needle in [
    "futureNewFromPromise",
    "streamNewFromAsyncIterable",
    "errorContextFromValue",
] {
    assert!(
        !js.contains(needle),
        "sync-only fixture must not emit host-bridge `{needle}`, got:\n{js}"
    );
}
```

The witness is NOT currently listed in `SYNC_INVARIANT_WITNESS_NAMES`
(it slots in as part of this arc).

### §2b Broadened grep

Direct grep against `src/emit/mod.rs`:

```
rg 'futureNewFromPromise|streamNewFromAsyncIterable|errorContextFromValue' src/emit/mod.rs
```

Surfaces:

- L1256–L1260 — inside `mod async_present_catalog` Cluster F string
  literals (batch 31 needle definitions); **not** witness bodies.
- L2141–L2143 — the target witness (this arc's subject).
- L2169–L2178 — `p3_c5b_scheduler_bridge_methods_defined_in_prelude_for_fixture_40`;
  an **async-present** witness asserting the method-*signature* form
  (`futureNewFromPromise(promise, elemDesc)` etc.), not the bare
  identifier. NOT in `SYNC_INVARIANT_WITNESS_NAMES` and not in scope
  for the sync catalog. Batch-31 §4's second deferred followup
  (a hypothetical Cluster-G for prelude-signature literals) still
  applies to this witness; out of scope for this arc.
- L2423, L2427 — assertion-message text inside
  `p3_c6b_scheduler_internals_use_copy_and_serialize_slots`
  (async-side, not in `SYNC_INVARIANT_WITNESS_NAMES`). The literals
  appear as diagnostic message body ("futureNewFromPromise must call
  elemDesc.serialize, got:…"), not as needle strings passed to
  `js.contains`. Rule 4's `format!("\"{needle}\"", …)` check would
  match `"futureNewFromPromise"` there too, but the batch-27 rule
  only iterates `SYNC_INVARIANT_WITNESS_NAMES`; async-side witnesses
  are outside its scope. No conflict.
- L2454 — batch-31 formatted-string interpolation
  (`{SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX}`); catalog-mediated,
  not a raw literal. Async-side witness.

Additional grep against a broader candidate list (`callAsyncExport`)
confirms callAsyncExport already lives in async_present_catalog
(batch 31) and its sync-side dual is already covered by the batch-31
async-side needle's ABSENCE being enforceable via existing sync
catalog constants (`SCHEDULERS_MAP` etc. — a sync fixture with no
`_schedulers` guarantees no `_scheduler.callAsyncExport(...)` either).
No additional bare-method candidates surface.

### §2c Before-table

| # | Needle (as inlined today)       | Inline witness                                                       | Line | Fixture / grounding                                                                                                                                    |
|---|---------------------------------|----------------------------------------------------------------------|------|--------------------------------------------------------------------------------------------------------------------------------------------------------|
| 1 | `"futureNewFromPromise"`        | `p3_c5b_scheduler_bridge_methods_absent_for_fixture_03_shape`        | 2141 | `emit_js(world w { export log: func(msg: string); }, "w")` — the canonical fixture-03 sync-only shape; JS_P3_SCHEDULER absent, therefore method absent. |
| 2 | `"streamNewFromAsyncIterable"`  | `p3_c5b_scheduler_bridge_methods_absent_for_fixture_03_shape`        | 2142 | same fixture                                                                                                                                            |
| 3 | `"errorContextFromValue"`       | `p3_c5b_scheduler_bridge_methods_absent_for_fixture_03_shape`        | 2143 | same fixture                                                                                                                                            |

All three literals are inlined in a single call-site — the witness
iterates them as an array. The catalog lift replaces the array
elements with `sync_invariant_catalog::CLUSTER_F'` constant references.

## §3 Cluster design decision — **new Cluster F′**

**Decision:** add a new Cluster F′ (rather than extending Cluster D
or Cluster E).

Rationale:

- **Symmetric mirror of async-side Cluster F.** Batch 31 chose a fresh
  Cluster F on the async side over extending Cluster D (intrinsics)
  for exactly the same reason: different emit phase (C5b top-level
  async import lower vs. Cluster D's intrinsics), different drift-risk
  profile, and preserving the semantic layering. The sync-side
  symmetric follow-up mirrors that choice: bare bridge-method names
  live in a distinct cluster from bare intrinsic names.
- **≥3 needles threshold.** The batch-32 arc mandate specifies that
  ≥3 surfaced needles warrant a proper cluster; 1–2 would suggest
  extending an existing cluster. The audit surfaces exactly 3 needles,
  matching the async-side triple.
- **Semantic distinctness from Cluster D and E.** Cluster D covers
  bare *P3 canonical-async intrinsic* method names (`taskReturn(...values)`,
  `waitableSetNew`, `subtaskDrop`, `errorContextNewFromMemory`) —
  scheduler-side task-lifecycle machinery. Cluster E covers bare
  *error-context helper* method-signature literals with parens
  (`errorContextNew(msg)`, `errorContextDrop(handle)`, etc.) — the
  dual-table-migration invariant surface (batch 20). Cluster F′
  covers bare *bridge-method* names (Scheduler class-body methods that
  wrap Promise/AsyncIterable/host-error values into their P3 wire
  representations). Different emit path, different drift-risk profile,
  and mixing them into D or E would blur the clean A→E layering the
  batch-27 catalog established.
- **`errorContextFromValue` sits with the bridge-methods, not with
  the E-cluster error-context helpers.** Cluster E's four literals
  are the *canonical-drift-locked helper signatures* (batch 20 test
  6), each of shape `errorContextX(args)` with the parenthesized
  argument list. `errorContextFromValue` is the bare method name of
  the Scheduler class-body's Promise-value-to-error-context bridge
  method — symmetric with `futureNewFromPromise` /
  `streamNewFromAsyncIterable`, not with the E-cluster helper
  signatures. Grouping it with the two `New*` bridge methods keeps
  the emit-phase cohesion.

### §3a Cluster F′ needles (3)

- **`FUTURE_NEW_FROM_PROMISE`** = `"futureNewFromPromise"`
  Bare bridge-method name of Scheduler.futureNewFromPromise. The
  sync-side ABSENCE dual of async Cluster F's
  `SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX` (call-site prefix).
- **`STREAM_NEW_FROM_ASYNC_ITERABLE`** = `"streamNewFromAsyncIterable"`
  Bare bridge-method name of Scheduler.streamNewFromAsyncIterable.
  Sync-side ABSENCE dual of async Cluster F's
  `SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX`.
- **`ERROR_CONTEXT_FROM_VALUE`** = `"errorContextFromValue"`
  Bare bridge-method name of Scheduler.errorContextFromValue. No
  async-side cross-catalog partner in `async_present_catalog` on main
  (the batch-31 lift did not include a Scheduler.errorContextFromValue
  call-site prefix; the closest presence assertion is the *method-
  definition* signature `errorContextFromValue(err)` in
  `p3_c5b_scheduler_bridge_methods_defined_in_prelude_for_fixture_40`,
  which is out of scope per §2b).

## §4 Migration touch points

Source touches (all within `mod tests` in `src/emit/mod.rs`):

- Extend `mod sync_invariant_catalog` with Cluster F′ (3 `pub const`s
  + 3 `ALL` slice entries). No changes to existing clusters A–E.
- Extend `SYNC_INVARIANT_WITNESS_NAMES` with 1 new witness name
  (`p3_c5b_scheduler_bridge_methods_absent_for_fixture_03_shape`);
  the witness is currently not listed.
- Rewrite that witness's inline literal array (3 sites in a single
  array) to `use sync_invariant_catalog::CONST;` and reference the
  constants.
- Extend the batch-27 meta-witness's manual `pub const` enumeration
  (rule 2) with the 3 new constants.
- Bump `EXPECTED_CATALOG_LEN` from 19 to 22.
- Extend the batch-29 meta-witness's `sync_named` reverse-map slice
  with the 3 new (name, value) rows so the rule-3 full-scan stays
  complete against the new `ALL` length.
- Add 2 new `CROSS_CATALOG_PAIRS` rows (SYNC_IN_ASYNC) — see §5.
- Bump `EXPECTED_CROSS_CATALOG_PAIRS` from 24 to 26.

**No changes to:**

- `async_present_catalog` or the batch-28 meta-witness.
- `catalog_common` or the batch-30 dedup module.
- Existing sync-invariant Cluster A–E constants or their inline sites.
- `SYNC_INVARIANT_WITNESS_NAMES` entries already present.
- `ASYNC_PRESENT_WITNESS_NAMES`.
- Batch-26 frozen-string witnesses or `element_descriptor_pair_for_prim`.
- Any runtime code in `src/marshal.rs` or `src/emit/{js,transpile}.rs`.
- Any test fixture snapshot.

**Deferred follow-ups (out of scope):**

- **Cluster-G candidate: bridge-method prelude-signature needles.**
  The Scheduler class-body method signatures asserted in
  `p3_c5b_scheduler_bridge_methods_defined_in_prelude_for_fixture_40`
  (`futureNewFromPromise(promise, elemDesc)`,
  `streamNewFromAsyncIterable(iter, elemDesc)`,
  `errorContextFromValue(err)`) are prelude *signatures*, not
  call-site prefixes and not bare identifiers. Batch 31 memo §4 also
  deferred these under the same "Cluster-G if a symmetry argument
  emerges" framing. Distinct concern from Cluster F′'s ABSENCE
  discipline.
- **`errorContextFromValue` async-side lift.** No
  `async_present_catalog` needle covers the presence of this specific
  bridge method (unlike futureNewFromPromise and streamNewFromAsync-
  Iterable which each got a `SCHEDULER_*_PREFIX` in batch 31). If a
  future arc lifts a Scheduler.errorContextFromValue call-site prefix
  into async_present_catalog, this arc's `ERROR_CONTEXT_FROM_VALUE`
  needle would gain a symmetric SYNC_IN_ASYNC cross-catalog partner.
  Not landing that async-side lift in-arc — this arc is scoped to
  the sync-side symmetric mirror only.

## §5 Cross-catalog implications

Batch-31 async-side needles that contain new sync bare-method needles:

- `SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX` =
  `"_scheduler.futureNewFromPromise("` **contains**
  `FUTURE_NEW_FROM_PROMISE` = `"futureNewFromPromise"` — SYNC_IN_ASYNC.
- `SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX` =
  `"_scheduler.streamNewFromAsyncIterable("` **contains**
  `STREAM_NEW_FROM_ASYNC_ITERABLE` = `"streamNewFromAsyncIterable"` —
  SYNC_IN_ASYNC.
- `SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK` does NOT contain
  `ERROR_CONTEXT_FROM_VALUE`. No other async needle contains any of
  the three. Verified by exhaustive scan against the 23 async needles
  (see §5a).

### §5a Full-scan verification

The batch-29 rule-3 full-scan iterates `sync_invariant_catalog::ALL`
× `async_present_catalog::ALL` and flags any (s, a) pair where
`s == a`, `a.contains(s)`, or `s.contains(a)`.

For each new Cluster F′ needle, the full scan against the 23 async
needles surfaces:

- `"futureNewFromPromise"` — contained by
  `SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX` (SYNC_IN_ASYNC). Not
  contained by any other async needle. Does not contain any async
  needle. Not equal to any async needle.
- `"streamNewFromAsyncIterable"` — contained by
  `SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX` (SYNC_IN_ASYNC).
  Not contained by any other; does not contain any; not equal to any.
- `"errorContextFromValue"` — not contained by any async needle
  (nearest lexical neighbour is Cluster D's `errorContextNewFromMemory`
  which shares only the `errorContext` prefix — no substring in either
  direction). Does not contain any async needle; not equal to any.

Two new documented `CROSS_CATALOG_PAIRS` rows:

| identifier                   | sync const                     | async const                                          | relation      |
|------------------------------|--------------------------------|------------------------------------------------------|---------------|
| `futureNewFromPromise`       | `FUTURE_NEW_FROM_PROMISE`      | `SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX`           | SYNC_IN_ASYNC |
| `streamNewFromAsyncIterable` | `STREAM_NEW_FROM_ASYNC_ITERABLE` | `SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX`  | SYNC_IN_ASYNC |

`EXPECTED_CROSS_CATALOG_PAIRS` bumps from 24 to 26.

### §5b Intra-catalog overlap check

Do the 3 new sync needles overlap with any of the existing 19 sync
needles? Full scan:

- `"futureNewFromPromise"` — not equal / does not contain / is not
  contained by any of the 19 existing sync needles.
- `"streamNewFromAsyncIterable"` — same.
- `"errorContextFromValue"` — nearest neighbour is Cluster D's
  `INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY` = `"errorContextNewFromMemory"`
  and Cluster E's `ERROR_CONTEXT_NEW_MSG` = `"errorContextNew(msg)"`,
  etc. — all share only the `errorContext` prefix. No substring in
  either direction.

No dedup collision. The batch-27 rule-1 dedup check will pass with
`ALL.len() == 22`.

### §5c Meta-witness disposition

- **Batch-27** (`p3_sync_only_invariant_catalog_meta_witness`) —
  accommodated cleanly:
  - Rule 1 (dedup + `EXPECTED_CATALOG_LEN`): bumped 19 → 22.
  - Rule 2 (every pub const in `ALL`): extended manual enumeration
    with 3 new rows.
  - Rule 3 (every listed witness references `sync_invariant_catalog::`):
    the 1 newly-listed witness imports Cluster F′ constants.
  - Rule 4 (no listed witness inlines a catalog needle as a raw
    literal): the refactored witness now sources needles via a `use`
    import; no inline literal survives. Note the batch-27 rule uses
    the plain `format!("\"{needle}\"", …)` form (no raw-string form,
    unlike batch-28's rule) — the new needles are bare identifiers
    without special characters, so both plain and raw forms coincide.
- **Batch-28** (`p3_async_present_catalog_meta_witness`) — untouched;
  async catalog and `ASYNC_PRESENT_WITNESS_NAMES` unchanged. Passes.
- **Batch-29** (`p3_cross_catalog_consistency_meta_witness`) —
  accommodated cleanly:
  - Rule 1 (`EXPECTED_CROSS_CATALOG_PAIRS` == `CROSS_CATALOG_PAIRS.len()`):
    bumped 24 → 26.
  - Rule 2 (documented pair relations hold): 2 new SYNC_IN_ASYNC
    rows; both satisfy `av.contains(sv) && sv != av`.
  - Rule 3 (reverse-map sanity: `sync_named.len()` ==
    `sync_invariant_catalog::ALL.len()`): extend `sync_named` with 3
    new rows so length stays in sync with the enlarged catalog.
    Full-scan surfaces exactly the 2 new relations, both documented.
- **Batch-30** (`catalog_common` dedup tautology) — no EQUAL cross-
  catalog pair introduced by this arc (both new pairs are SYNC_IN_ASYNC);
  `catalog_common` remains a 2-const hoist. No changes.

No meta-witness rule bodies are loosened.

## §6 Zero-snapshot-delta expectation

No emit-side runtime code changes. All edits live under `#[cfg(test)]`.
Snapshot delta MUST be zero files / zero lines. Acceptance:
`cargo test --test snapshots` green WITHOUT `BLESS=1`.

## §7 Acceptance criteria

1. `cargo build` green.
2. `cargo test` green; total pass count ≥ baseline (no test removed,
   1 witness refactored preserving semantics, 0 tests added; the 3
   existing meta-witnesses still cover the enlarged catalog + table).
3. `cargo test --test snapshots` green WITHOUT `BLESS=1`.
4. The refactored `p3_c5b_scheduler_bridge_methods_absent_for_fixture_03_shape`
   witness still passes — its 3 assertions preserved verbatim except
   the literal → constant swap.
5. All three meta-witnesses (batch 27 / 28 / 29) still pass; batch 27
   witnesses the enlarged 22-needle sync catalog and the newly-listed
   witness name; batch 29 witnesses the enlarged 26-pair table
   against the enlarged sync-catalog scan slice and the unchanged
   async-catalog scan slice.
6. Branch `refactor/sync-catalog-cluster-f-prime` not pushed, not
   merged to main.

## §8 Frontier assessment — does completing the sync-side symmetry exhaust the catalog-symmetry frontier?

**Answer: mostly, but two known asymmetries remain.**

After this arc, the sync-side Cluster F′ mirrors the async-side
Cluster F (bare bridge-method absence vs. dispatch-site prefix
presence). The 26-row CROSS_CATALOG_PAIRS table captures:

- 6 `_bridgeEndpoint` pairs (batch 27+28 → batch 29).
- 4 `_lookupScheduler` pairs.
- 1 `_makeScheduler` pair.
- 10 `_schedulers` pairs.
- 1 `JS_P3_WAITABLES` pair (via `catalog_common`).
- 1 `_packSubtaskResult` pair.
- 1 `beginHostImportSubtask` pair.
- **NEW: 2 `futureNewFromPromise` / `streamNewFromAsyncIterable` pairs.**

### §8a Known residual asymmetries

The following async-side needles from `async_present_catalog` do NOT
have a documented cross-catalog partner because their sync-side dual
is not (yet) needle-worthy:

1. **`SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK`** — a fixture-40-specific
   compound literal. The sync-side dual would be a bare
   `"callAsyncExport"` absence needle. Not surfaced by any current
   sync witness (the sync-side `p3_c5b_scheduler_bridge_methods_absent`
   witness intentionally lists only the three bridge methods; batch 31
   §4 rationale: sync fixtures with no `_schedulers` map already
   guarantee no `_scheduler.callAsyncExport(...)` transitively). If a
   sync witness ever asserts bare `"callAsyncExport"` absence, that
   would be a follow-up "extend Cluster F′" arc, not a new cluster.
2. **`ERROR_CONTEXT_FROM_VALUE`** has no async-side call-site prefix
   partner. See §4 deferred followup — a symmetric async-side lift
   would create the SYNC_IN_ASYNC row `(ERROR_CONTEXT_FROM_VALUE,
   SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX)`. This is a mirror-arc
   frontier item on the ASYNC side, not the sync side.
3. **Bridge-method prelude-signature needles.** Cluster-G candidate
   deferred by both batch 31 §4 and this memo's §4 —
   `futureNewFromPromise(promise, elemDesc)`,
   `streamNewFromAsyncIterable(iter, elemDesc)`,
   `errorContextFromValue(err)`. If lifted, they would form a fresh
   cluster on both sides (sync-side ABSENCE of the parenthesized
   signature + async-side PRESENCE), yielding 3 new EQUAL cross-catalog
   pairs (bare signature literals match verbatim across sync-absence
   and async-presence). Distinct cluster shape from F/F′.
4. **Async-side Cluster E `JS_P3_*` gates beyond `WAITABLES`.**
   `JS_P3_SCHEDULER` is in sync catalog (Cluster B) but not in async
   catalog. A future async-side lift would add it, creating an EQUAL
   cross-catalog pair via `catalog_common`. Not this arc.
5. **Cluster C sync-only intrinsics** (`CLASS_SCHEDULER`,
   `PACK_SUBTASK_RESULT`) have partial async-side coverage — the
   `PACK_SUBTASK_RESULT` bare name is already partnered with
   `SYNC_ARROW_PRODUCE_PACK` (SYNC_IN_ASYNC, row 22). `CLASS_SCHEDULER`
   (`"class Scheduler"`) has no async-side compound needle that
   contains it. If a future async needle mentions the class-declaration
   form, a new cross-catalog row would land.

### §8b Frontier verdict

This arc **closes the batch-31 §4 deferral** and completes the sync-
side symmetric mirror of async Cluster F. The catalog-symmetry frontier
is not fully exhausted — items §8a.1, §8a.2, and §8a.3 remain open —
but they are each their own arc-sized deferrals, not "left-over from
this arc" gaps. Post-batch-32 status:

- **F / F′ symmetry** — complete (this arc).
- **G / G′ symmetry** (prelude-signature literals) — deferred (item 3).
- **`callAsyncExport` sync-side ABSENCE** — deferred, low priority
  (item 1; transitive absence coverage already holds).
- **`errorContextFromValue` async-side PRESENCE** — deferred (item 2).
- **`JS_P3_SCHEDULER` async-side lift** — deferred (item 4).

None of these are blocking. Each is a candidate for a future
sync/async-catalog batch on the same fixup-13/batch-N rhythm. The
catalog discipline established by batches 27–32 remains stable and
extensible.
