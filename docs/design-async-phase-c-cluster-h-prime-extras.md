# Design — Cluster H′ extras (batch 46)

Baseline: main at `299024b` (merge of batch 45 — Cluster H
scheduler-surface scaffolding: 6 EQUAL hoists + 1 async-only +
2 witness enrollments + Q4 workaround for `_packSubtaskResult`).

## §1 Goal

Close the three deferred extras surfaced during the batch-44 Cluster H
audit (`docs/design-async-phase-c-cluster-h-scaffolding.md` §2a) and
elevate the batch-45 Q4 workaround for `_packSubtaskResult` to a
proper `catalog_common` hoist. Combined scout+implement per the
batch-31 rhythm — the scope is small enough that a separate scout
memo would be busywork; §§2-7 below constitute the audit and the arc
lands them.

Cross-refs:
- Batch 44 scout §2a: extras list (memo above).
- Batch 45 landing: Q4 workaround via same-arc `pub use` from sync to
  async (batch 44 scout §10 Q4; commit `8ab08e1`), leaving the two
  `const *` extras still inlined in the enrolled prelude witnesses
  (see `p3_scheduler_prelude_{emitted_for_fixture_40,absent_for_fixture_03}_shape`
  bodies, `src/emit/mod.rs:1955-2056`).

## §2 Per-extra audit

### Extra 1: `const EVENT_NONE`

| aspect                | finding                                           |
|-----------------------|---------------------------------------------------|
| exact spelling used   | `"const EVENT_NONE"` (16 chars, decl prefix form) |
| `src/marshal.rs`      | `:1363` — `const EVENT_NONE           = 0;`       |
| async-side witness    | PRESENT (asserted in fixture-40-shape body L1989) |
| sync-side witness     | NOT ASSERTED (absent from the fixture-03-shape absence array L2042-2050) |
| verdict               | **ASYNC-only** — land in `async_present_catalog` directly, no `catalog_common` hoist. |

Rationale: the sync witness deliberately omits `EVENT_NONE` from its
absence array (batch-44 scout §3b enumerated only 7 of the 10 async
needles as sync-forbidden; `EVENT_NONE`, `_unpackCallback`, and
`_packSubtaskResult` were the 3 excluded). The scout §2a table
already captured this ("asserted PRESENT (async): yes; asserted ABSENT
(sync): no"). No sync-side signal exists to justify placing this in
either the sync catalog or `catalog_common`.

Naming: `EVENT_NONE_DECL` (parallel to `CALLBACK_EXIT_DECL` — same
"const " prefix + `_DECL` suffix pattern, batch-44 scout §4 naming
table).

### Extra 2: `const WK_WAITABLE_SET`

| aspect                | finding                                           |
|-----------------------|---------------------------------------------------|
| exact spelling used   | `"const WK_WAITABLE_SET"` (21 chars, decl prefix form) |
| `src/marshal.rs`      | `:1388` — `const WK_WAITABLE_SET = 6;`            |
| async-side witness    | PRESENT (L1991)                                   |
| sync-side witness     | ABSENT (L2049)                                    |
| verdict               | **EQUAL both sides** — `catalog_common` hoist-at-birth. |

Rationale: byte-identical assertion on both lanes exactly matches the
`[[catalog-hoist-at-birth]]` EQUAL discipline (batches 30 dedup, 33
Cluster G, 45 Cluster H). Landing in `catalog_common` costs one new
`pub const` + two `pub use` re-exports and yields one STRUCTURAL EQUAL
cross-catalog row by re-export identity.

Naming: `WK_WAITABLE_SET_DECL` (same "const _DECL" pattern).

### Extra 3: `_packSubtaskResult` full hoist

| aspect                | finding                                           |
|-----------------------|---------------------------------------------------|
| current placement     | `pub const PACK_SUBTASK_RESULT` in `sync_invariant_catalog` (batch-27 Cluster C, `src/emit/mod.rs:1155`); async side `pub use super::sync_invariant_catalog::PACK_SUBTASK_RESULT` (batch-45 Q4 workaround, L1426) |
| async-side witness    | PRESENT (L1993 — sourced via `async_present_catalog::PACK_SUBTASK_RESULT`) |
| sync-side witness     | not asserted absent (Cluster C witness `p3_c6c_sync_only_import_wrap_sites_unchanged` uses it in a different discipline) |
| verdict               | **`catalog_common` full hoist** — mechanical dedup identical to batch-45's `CLASS_SCHEDULER` move (batch-27 origin → hoisted at batch-45 into `catalog_common`, both catalogs `pub use`). |

Elevation mechanics: move the `pub const PACK_SUBTASK_RESULT` line
from `sync_invariant_catalog` (currently L1155) into `catalog_common`;
replace it in the sync catalog with a `pub use super::catalog_common::PACK_SUBTASK_RESULT;`;
replace the async catalog's `pub use super::sync_invariant_catalog::PACK_SUBTASK_RESULT;`
(L1426) with `pub use super::catalog_common::PACK_SUBTASK_RESULT;`.
Caller-visible name and value unchanged in both catalogs; the meta-
witness enumerations already list `PACK_SUBTASK_RESULT` on both sides
(rule 2 lists, reverse-map slice, `ALL` slice).

## §3 Cluster H′ placement decision

| extra                        | catalog                | rationale                    |
|------------------------------|------------------------|------------------------------|
| `EVENT_NONE_DECL`            | `async_present_catalog` (async-only) | no sync-side signal (scout §2a) |
| `WK_WAITABLE_SET_DECL`       | `catalog_common` (EQUAL, both re-export) | byte-identical assertion    |
| `PACK_SUBTASK_RESULT` (hoist)| `catalog_common` (elevation) | identical mechanics to batch-45 `CLASS_SCHEDULER` move |

## §4 Cross-catalog implications

Applying the batch-45 sub-lesson (intra-cluster substring pre-scan
BEFORE landing — memory `[[catalog-hoist-at-birth]]` sub-lesson): run
`sync_named × async_named` overlap detection with the post-arc catalog
membership, restricted to new-needle-involving pairs. Result:

| # | sync const              | async const             | relation | notes                              |
|---|-------------------------|-------------------------|----------|------------------------------------|
| 1 | `WK_WAITABLE_SET_DECL`  | `WK_WAITABLE_SET_DECL`  | EQUAL    | catalog_common re-export identity — NEW ROW |

**Exactly one new cross-cat row.** The pre-scan (see memo
scratchpad — deleted after use per hygiene) exhaustively iterated
30 sync × 35 async + the 3 additions and found no other new-needle-
involving overlap:

- `EVENT_NONE_DECL` (async-only, 16 chars): scanned against every sync
  needle. Nearest cousins share only the 6-char `"const "` prefix
  (`CALLBACK_EXIT_DECL`, `WK_WAITABLE_SET_DECL`); no side contains
  the other. **0 cross-cat rows.**
- `WK_WAITABLE_SET_DECL` (both catalogs, 21 chars): shared prefix
  `"const "` again. Comparison against every neighbour (including the
  new `EVENT_NONE_DECL` on the async side) yields no substring
  relation beyond the direct EQUAL sync↔async identity row above.
- `PACK_SUBTASK_RESULT` hoist: caller names and values unchanged,
  therefore no cross-cat scan output changes. The two pre-existing
  rows survive as-is (PACK_SUBTASK_RESULT ↔ PACK_SUBTASK_RESULT EQUAL
  from the batch-45 Q4 workaround; PACK_SUBTASK_RESULT ⊂
  SYNC_ARROW_PRODUCE_PACK SYNC_IN_ASYNC from batch-29). The EQUAL
  row's `identifier` diagnostic string is refreshed from
  "_packSubtaskResult (Q4 workaround)" → "_packSubtaskResult"
  (Q4 workaround retired).

**Net cross-cat delta: +1.** `EXPECTED_CROSS_CATALOG_PAIRS` 42 → 43.

## §5 Migration touch points

All under `#[cfg(test)]` in `src/emit/mod.rs` (Layer-1 only per
`[[snapshot-delta-projection-flaw]]` const-boundary discipline).

**Group A — `catalog_common` additions.** Add two `pub const`:
- `PACK_SUBTASK_RESULT: &str = "_packSubtaskResult"` (moved from sync).
- `WK_WAITABLE_SET_DECL: &str = "const WK_WAITABLE_SET"` (new).

**Group B — `sync_invariant_catalog`.** Replace inline `pub const PACK_SUBTASK_RESULT`
(L1155) with `pub use super::catalog_common::PACK_SUBTASK_RESULT;`.
Extend the batch-45 Cluster H `pub use` block to include
`WK_WAITABLE_SET_DECL`; extend `ALL` with `WK_WAITABLE_SET_DECL`
(insertion under the H group).

**Group C — `async_present_catalog`.** Replace the Q4 workaround
`pub use super::sync_invariant_catalog::PACK_SUBTASK_RESULT;` (L1426)
with `pub use super::catalog_common::PACK_SUBTASK_RESULT;` and
retire the workaround comment. Extend the batch-45 Cluster H `pub use`
block to include `WK_WAITABLE_SET_DECL`. Add a local
`pub const EVENT_NONE_DECL: &str = "const EVENT_NONE";` (async-only).
Extend `ALL` with `WK_WAITABLE_SET_DECL` and `EVENT_NONE_DECL`.

**Group D — meta-witness rule-2 enumerations.** Batch-27 list
(sync) picks up `WK_WAITABLE_SET_DECL`. Batch-28 list (async) picks
up `EVENT_NONE_DECL` and `WK_WAITABLE_SET_DECL`. `PACK_SUBTASK_RESULT`
already enumerated on both sides — no change.

**Group E — `EXPECTED_*_LEN` bumps.**
- `EXPECTED_CATALOG_LEN` 30 → 31 (+1: WK_WAITABLE_SET_DECL).
- `EXPECTED_ASYNC_PRESENT_CATALOG_LEN` 35 → 37 (+2: EVENT_NONE_DECL,
  WK_WAITABLE_SET_DECL).
- `EXPECTED_CROSS_CATALOG_PAIRS` 42 → 43 (+1: WK_WAITABLE_SET_DECL
  EQUAL row).

**Group F — cross-catalog table + reverse-maps.** Add one EQUAL row
for `WK_WAITABLE_SET_DECL` to `CROSS_CATALOG_PAIRS`. Extend the
`sync_named` slice with `WK_WAITABLE_SET_DECL` (+1). Extend the
`async_named` slice with `EVENT_NONE_DECL` and `WK_WAITABLE_SET_DECL`
(+2). Update the pre-existing PACK_SUBTASK_RESULT EQUAL row's
`identifier` string to remove the "(Q4 workaround)" annotation now
that the workaround is retired.

**Group G — witness body cleanup.** In the two prelude witnesses,
swap the remaining inline `"const EVENT_NONE"` and `"const WK_WAITABLE_SET"`
literals for `EVENT_NONE_DECL` / `WK_WAITABLE_SET_DECL` constant
references (async witness picks up both; sync witness picks up only
`WK_WAITABLE_SET_DECL`). Update the guard comments that previously
called out "these two stay inline pending Cluster H′".

**No changes to:** `src/marshal.rs`, `src/emit/{js,transpile}.rs`,
any test fixture snapshot, any Layer-2/3 witness pattern outside
`mod tests`, batch-26 frozen-string witnesses, `_makeReadableFuture`
ordering-lock (Q6 — Cluster I), widening-lint witnesses (Q5).

## §6 Snapshot-delta projection

Per `[[snapshot-delta-projection-flaw]]` sub-lessons:

1. Const-boundary: all edits under `#[cfg(test)]` in `src/emit/mod.rs`.
   Zero `JS_RUNTIME`, `JS_P3_WAITABLES`, or `JS_P3_SCHEDULER`
   const-body mutation.
2. Fixture reach per-const: N/A (no runtime const touched).
3. Per-file line delta: N/A (no snapshot files touched).
4. Migration-archaeology banner risk: N/A (no code deletion from a
   runtime const).
5. WAT-regen cascade risk: N/A (no WAT fixture touched).

**Expected snapshot delta: 0 files / 0 lines.** Identical Layer-1
profile to batches 27-33-45. Confidence: **HIGH**.

Acceptance: `cargo test --test snapshots` green WITHOUT `BLESS=1`.

## §7 Acceptance criteria

1. `cargo build` clean.
2. `cargo test` green. No new `#[test]` fns (arc is pure catalog
   surface + witness-body swap-for-constant refactor). **Prediction:
   435 → 435** (unchanged; conservative range 435-435).
3. `cargo test --test snapshots` green WITHOUT `BLESS=1`.
4. `catalog_common` grows 11 → 13 (+2: PACK_SUBTASK_RESULT hoisted,
   WK_WAITABLE_SET_DECL new).
5. `EXPECTED_CATALOG_LEN` 30 → 31; `EXPECTED_ASYNC_PRESENT_CATALOG_LEN`
   35 → 37; `EXPECTED_CROSS_CATALOG_PAIRS` 42 → 43.
6. All 4 meta-witnesses (batches 27, 28, 29, 30-hoist tautology) pass
   with additive changes only. Batch-27 rule 4 now enforces the two
   `const *` extras flow through catalog constants in the enrolled
   prelude witnesses (previously exempted because they were not
   catalog needles).
7. Q4 workaround retired: the `pub use super::sync_invariant_catalog::PACK_SUBTASK_RESULT`
   line in `async_present_catalog` is gone; both catalogs re-export
   from `catalog_common`.
8. Branch `refactor/cluster-h-prime-extras` not pushed, not merged
   to main.

## §8 Cross-links

- **Batch 44 scout §2a** deferred extras list — origin of this arc
  (`docs/design-async-phase-c-cluster-h-scaffolding.md` L40-52).
- **Batch 44 scout §10 Q4** — the Q4 workaround decision this arc
  elevates (same memo L309-315).
- **Batch 45 merge commit `299024b`** — Cluster H landing (the base
  this arc extends).
- **Memory** `[[catalog-hoist-at-birth]]` — the discipline this arc
  applies for all three extras; particularly the batch-45 sub-lesson
  on intra-cluster substring pre-scan (§4 above applies it).
- **Memory** `[[snapshot-delta-projection-flaw]]` (§6 — 0/0 HIGH).
