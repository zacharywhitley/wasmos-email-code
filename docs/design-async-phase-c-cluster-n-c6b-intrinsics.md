# Design — Cluster N (remaining C6b sibling intrinsics) scout (batch 54)

Baseline: main at `9b21e41` (merge of batch 53 — Cluster K
error-context payload helpers, 3 EQUAL catalog_common hoists).
Verified via `git log -1 --oneline`.

## §1 Goal

Close the last known catalog frontier for the eleven remaining C6b
Scheduler intrinsic method inlines in witness A
(`p3_c6b_scheduler_intrinsic_methods_defined_in_prelude_for_async_shape`,
`src/emit/mod.rs:2935-2977`). These are the sibling intrinsics that
batch-50 (Cluster J scout) and batch-52 (Cluster J impl) explicitly
deferred to a hypothetical Cluster N. Under batch-33 bare-vs-SIG
discipline and batch-45 substring pre-scan discipline, scope the
eventual all-in landing — 11 new SIG needles + 8-9 new bare needles
+ optional witness-A enrollment.

Origin — Cluster J scout §2 sibling-intrinsic aside
(`docs/design-async-phase-c-cluster-j-waitable-set-methods.md` L71-76):

> Adjacent Scheduler dispatcher methods (`taskReturn`, `taskCancel`,
> `contextGet`, `contextSet`, `threadYield`, `subtaskDrop`,
> `subtaskCancel`, `futureCancelRead`, `futureCancelWrite`,
> `errorContextNewFromMemory`, `errorContextDebugMessageToMemory`) —
> sibling C6b intrinsics also inlined in witness A. OUT-OF-SCOPE for
> Cluster J; belong to a hypothetical future closure Cluster N.

Reinforced by Cluster J scout §4 Shape B disposition (L124-127) and
batch-52 commit body:

> Q6 no witness A enrollment: enrollment blast-radius would force
> cataloging the 11 sibling C6b bare intrinsics simultaneously
> (Shape B); deferred to hypothetical Cluster N.

This scout memo audits those 11 candidates, applies the
`[[catalog-hoist-at-birth]]` intra- and cross-cluster substring
pre-scan, recommends the landing shape, and enumerates the migration
touch-points + expected metadata bumps.

## §2 Candidate needle audit

### §2.1 The eleven sibling intrinsic inlines

`JS_P3_SCHEDULER` is the source-of-truth const (`src/marshal.rs:1349-2577`).
Witness A body inlines the following 11 SIG-form literals for
sibling intrinsic methods (`src/emit/mod.rs:2955-2970` — the five
Cluster-J waitable-set SIGs already flow through
`async_present_catalog::INTRINSIC_WAITABLE_*_SIG` at L2960-2964 and
are OUT-OF-SCOPE for this arc):

| #  | bare identifier                    | src/marshal.rs | SIG form (async witness inline)                           |
|----|------------------------------------|----------------|-----------------------------------------------------------|
| 1  | `taskReturn`                       | `:2399`        | `taskReturn(...values)`                                   |
| 2  | `taskCancel`                       | `:2408`        | `taskCancel()`                                            |
| 3  | `contextGet`                       | `:2419`        | `contextGet(slot)`                                        |
| 4  | `contextSet`                       | `:2420`        | `contextSet(slot, val)`                                   |
| 5  | `threadYield`                      | `:2424`        | `async threadYield(cancellable)`                          |
| 6  | `subtaskDrop`                      | `:2471`        | `subtaskDrop(handle)`                                     |
| 7  | `subtaskCancel`                    | `:2487`        | `subtaskCancel(handle, async_)`                           |
| 8  | `futureCancelRead`                 | `:2511`        | `futureCancelRead(readHandle, async_)`                    |
| 9  | `futureCancelWrite`                | `:2519`        | `futureCancelWrite(writeHandle, async_)`                  |
| 10 | `errorContextNewFromMemory`        | `:2565`        | `errorContextNewFromMemory(msgPtr, msgLen)`               |
| 11 | `errorContextDebugMessageToMemory` | `:2571`        | `errorContextDebugMessageToMemory(handle, dstPtr)`        |

Count verification: 11 needles — **exact match** to the batch-52
landing-note enumeration. No candidates surfaced outside the named
list (§2a extras below is empty).

Presence in async-surface fixtures: every fixture 40..52 contains all
eleven methods under the `JS_P3_SCHEDULER` gate. Sample-verified
against `tests/expected/44-error-context/w.mjs`,
`tests/expected/46-composed-async-record-pod-runtime/root.mjs`
(19-fixture sweep count for `taskCancel()` matches Cluster J's
19-fixture sweep for `waitableSetNew()`). Absence in fixture-03
sync-only shape verified empty (`grep -c` = 0 across all 11 bare
identifiers on `tests/expected/03-string-in/w.mjs`).

### §2.2 Existing sync-catalog coverage for these 11

`sync_invariant_catalog` Cluster D (`src/emit/mod.rs:1249-1268`) already
contains three of the eleven bare identifiers, with an important
naming anomaly worth calling out:

| sync const                                     | value                          | shape         |
|------------------------------------------------|--------------------------------|---------------|
| `INTRINSIC_TASK_RETURN`                        | `"taskReturn(...values)"`      | **SIG** (!)   |
| `INTRINSIC_SUBTASK_DROP`                       | `"subtaskDrop"`                | bare          |
| `INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY`      | `"errorContextNewFromMemory"`  | bare          |

`INTRINSIC_TASK_RETURN` is named as a bare identifier but stores a
SIG-form value — a batch-27 legacy quirk documented in the Cluster J
scout `§3B` note as "`INTRINSIC_TASK_RETURN` (paren)". Witness B
(`p3_c6b_scheduler_intrinsic_methods_absent_for_sync_fixture_shape`,
mod.rs:2980-3013) asserts absence of this SIG-shaped value on
fixture-03. The SIG-form absence is strictly stronger than bare-form
absence would be (bare ⊂ SIG), so coverage is not regressed — only
the naming clarity suffers. **Cluster N is the natural moment to
normalize this** — see Q4.

Remaining 8 bare identifiers (`taskCancel`, `contextGet`,
`contextSet`, `threadYield`, `subtaskCancel`, `futureCancelRead`,
`futureCancelWrite`, `errorContextDebugMessageToMemory`) have **no
sync-catalog counterpart** today.

### §2a Extras (deferred / out of Cluster N)

Empty. Every witness-A sibling inline maps to one of the eleven
above, and no adjacent-scope literal surfaced during the
`p3_c6b_*` audit. In particular:

- The `futureAbort(handle, errorCode)` method at `src/marshal.rs:2546`
  is emitted into the async-surface prelude but is NOT asserted by
  witness A. If a future witness enrolls it, it belongs to a follow-up
  cluster (Cluster N′). OUT-OF-SCOPE.
- Non-witness rustdoc / doc-comment mentions of the 11 method names
  (e.g., in the `_dropWaitable` runtime notes) do not fire rule 4 —
  rule 4 scans for `"literal"` and `r#"literal"#` quoted forms only,
  not doc-comment prose.
- Runtime dispatch call-sites (`taskReturn(_bridged)`,
  `taskReturn(values) {`) are DIFFERENT literal values and NOT
  members of this cluster; they already have separate coverage under
  the fixup-6/7/8 witnesses (`src/emit/mod.rs:4503, 4890, 4912,
  5336, 5430, 5668, 5888, 6136`). Un-related to Cluster N.

## §3 Existing sync-catalog inventory (cross-check against §2.2)

Full enumeration of `INTRINSIC_*` constants
(`rg 'pub const INTRINSIC_' src/emit/mod.rs`):

**sync_invariant_catalog Cluster D (mod.rs:1261-1268)** — 8 entries:
`INTRINSIC_TASK_RETURN` (SIG-valued),
`INTRINSIC_WAITABLE_SET_{NEW,DROP,WAIT,POLL}`,
`INTRINSIC_WAITABLE_JOIN` (batch 52),
`INTRINSIC_SUBTASK_DROP` (batch 27),
`INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY` (batch 27).

**async_present_catalog Cluster J (mod.rs:1645-1652)** — 5 entries:
`INTRINSIC_WAITABLE_SET_NEW_SIG`,
`INTRINSIC_WAITABLE_SET_DROP_SIG`,
`INTRINSIC_WAITABLE_JOIN_SIG`,
`INTRINSIC_WAITABLE_SET_WAIT_SIG`,
`INTRINSIC_WAITABLE_SET_POLL_SIG`.

Cross-tab of the 11 Cluster-N candidates against existing coverage:

| # | bare identifier                    | existing sync bare?           | existing async SIG? |
|---|------------------------------------|-------------------------------|---------------------|
| 1 | `taskReturn`                       | anomaly — SIG-valued only     | no                  |
| 2 | `taskCancel`                       | no                            | no                  |
| 3 | `contextGet`                       | no                            | no                  |
| 4 | `contextSet`                       | no                            | no                  |
| 5 | `threadYield`                      | no                            | no                  |
| 6 | `subtaskDrop`                      | **yes** (batch 27, bare)      | no                  |
| 7 | `subtaskCancel`                    | no                            | no                  |
| 8 | `futureCancelRead`                 | no                            | no                  |
| 9 | `futureCancelWrite`                | no                            | no                  |
| 10 | `errorContextNewFromMemory`       | **yes** (batch 27, bare)      | no                  |
| 11 | `errorContextDebugMessageToMemory`| no                            | no                  |

**Net new sync-catalog bare needles**: 8 (all except #6, #10) — or 9
if Q4 accepts the taskReturn normalization (adds proper bare
`INTRINSIC_TASK_RETURN = "taskReturn"` alongside a renamed
`_SIG` variant of the existing anomaly).

**Net new async-catalog SIG needles**: 11.

## §4 Cluster shape decision

Four landing shapes considered:

- **Shape A (scoped, catalog-only, no enrollment)**: 8 new bare +
  11 new SIG needles. Voluntary swap of witness A's 11 sibling
  inlines to catalog references (mirrors batch-52 Cluster J Q3
  voluntary swap). Do NOT enroll witness A. Leave the
  `INTRINSIC_TASK_RETURN` naming anomaly untouched.
- **Shape B (all-in with enrollment)**: 8 new bare + 11 new SIG +
  witness A enrollment in `ASYNC_PRESENT_WITNESS_NAMES` (batch-52
  Q6 deferred plan). Rule 4 fires on all 16 witness-A needles — the
  five Cluster-J SIGs already flow through catalog refs (batch 52),
  so only the 11 sibling inlines must be swapped. This is the
  scope Cluster J deferred by name.
- **Shape B′ (Shape B + taskReturn normalization)**: Shape B plus
  Q4 landing — retro-hoist existing `INTRINSIC_TASK_RETURN`'s
  SIG-value to `catalog_common::INTRINSIC_TASK_RETURN_SIG` (both
  catalogs re-export by identity, EQUAL cross-cat row), add a new
  bare `INTRINSIC_TASK_RETURN = "taskReturn"`, and update witness B
  panel to reference both. Mirrors batch-45 `CLASS_SCHEDULER` and
  batch-46 `PACK_SUBTASK_RESULT` retro-hoist precedent.
- **Shape C (bare-only, defer SIG + enrollment)**: 8 new bare
  needles only. Skip SIG landing. Forgoes the SIG drift-lock on the
  11 sibling anchors — regresses the batch-33 Cluster G / batch-52
  Cluster J SIG-birth discipline.

**Recommendation: Shape B′** (Shape B + Q4 taskReturn normalization).
Rationale:

1. **Closes the deferred plan by name.** Batches 50 and 52 both
   named "Cluster N" for exactly this scope. Landing anything less
   than Shape B leaves the "sibling C6b intrinsics" frontier
   partially open with no natural next arc.
2. **Batch-45/batch-46 retro-hoist precedent** applies cleanly to
   the `INTRINSIC_TASK_RETURN` anomaly. Both prior retro-hoists
   (`CLASS_SCHEDULER` at batch-45, `PACK_SUBTASK_RESULT` at
   batch-46) elevated batch-27 originals to `catalog_common` when a
   new cluster surfaced their EQUAL relationship with an
   async-catalog re-export. Cluster N surfaces the same relationship
   for `INTRINSIC_TASK_RETURN`'s SIG value.
3. **Enrollment closes the batch-33 SIG-drift discipline** for the
   full C6b intrinsic surface. Shape A leaves witness A unenrolled
   — a permanent rule-4 exemption — and per batch-52 Q3 that was
   accepted as a "drift-anchor pre-stage" precisely so a later arc
   could close enrollment. Cluster N IS that later arc.
4. **Blast radius is bounded**: 11 sibling inlines to swap + 8 new
   bare + 11 new SIG + 1 retro-hoist + 15 cross-cat rows. Comparable
   to batch-45 (Cluster H — 6 hoists + 2 witness enrollments) and
   batch-48 (Cluster I — 5 hoists + 1 witness enrollment).
5. Shape A leaves witness A unenrolled and preserves the anomaly —
   an incomplete closure. Shape C forgoes SIG drift-lock. Shape B
   (without Q4) leaves the anomaly indefinitely as a compromise.

If arc sizing pushes back (Shape B′ estimated 40-45 additive lines
of catalog + ~15 cross-cat rows + witness-body swap + witness-A
enrollment), fall back to **Shape B** and defer the Q4 taskReturn
normalization to a hypothetical Cluster N′ follow-up (mechanical
1-const retro-hoist arc).

### §4.1 Naming table (Shape B′ preferred, Shape B fallback)

Extending sync `sync_invariant_catalog` Cluster D:

| catalog identifier                                           | value                                                    | side  | disposition                    |
|--------------------------------------------------------------|----------------------------------------------------------|-------|--------------------------------|
| `INTRINSIC_TASK_RETURN`                                      | `"taskReturn"` (NEW, bare)                               | sync  | replaces anomaly under Shape B′|
| `INTRINSIC_TASK_RETURN_SIG` (via `catalog_common` hoist)     | `"taskReturn(...values)"` (retro-hoist of old value)     | both  | EQUAL row (Shape B′ only)      |
| `INTRINSIC_TASK_CANCEL`                                      | `"taskCancel"`                                           | sync  | NEW                            |
| `INTRINSIC_CONTEXT_GET`                                      | `"contextGet"`                                           | sync  | NEW                            |
| `INTRINSIC_CONTEXT_SET`                                      | `"contextSet"`                                           | sync  | NEW                            |
| `INTRINSIC_THREAD_YIELD`                                     | `"threadYield"`                                          | sync  | NEW                            |
| `INTRINSIC_SUBTASK_DROP`                                     | `"subtaskDrop"` (EXISTING batch 27)                      | sync  | reused                         |
| `INTRINSIC_SUBTASK_CANCEL`                                   | `"subtaskCancel"`                                        | sync  | NEW                            |
| `INTRINSIC_FUTURE_CANCEL_READ`                               | `"futureCancelRead"`                                     | sync  | NEW                            |
| `INTRINSIC_FUTURE_CANCEL_WRITE`                              | `"futureCancelWrite"`                                    | sync  | NEW                            |
| `INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY`                    | `"errorContextNewFromMemory"` (EXISTING batch 27)        | sync  | reused                         |
| `INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY`            | `"errorContextDebugMessageToMemory"`                     | sync  | NEW                            |

New `async_present_catalog` Cluster N block (SIG forms):

| async catalog identifier                            | value                                                | notes                         |
|-----------------------------------------------------|------------------------------------------------------|-------------------------------|
| `INTRINSIC_TASK_RETURN_SIG` (via `catalog_common`)  | `"taskReturn(...values)"`                            | Shape B′ EQUAL re-export      |
| `INTRINSIC_TASK_CANCEL_SIG`                         | `"taskCancel()"`                                     |                               |
| `INTRINSIC_CONTEXT_GET_SIG`                         | `"contextGet(slot)"`                                 |                               |
| `INTRINSIC_CONTEXT_SET_SIG`                         | `"contextSet(slot, val)"`                            |                               |
| `INTRINSIC_THREAD_YIELD_SIG`                        | `"async threadYield(cancellable)"`                   | NB `async ` keyword prefix    |
| `INTRINSIC_SUBTASK_DROP_SIG`                        | `"subtaskDrop(handle)"`                              |                               |
| `INTRINSIC_SUBTASK_CANCEL_SIG`                      | `"subtaskCancel(handle, async_)"`                    |                               |
| `INTRINSIC_FUTURE_CANCEL_READ_SIG`                  | `"futureCancelRead(readHandle, async_)"`             |                               |
| `INTRINSIC_FUTURE_CANCEL_WRITE_SIG`                 | `"futureCancelWrite(writeHandle, async_)"`           |                               |
| `INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY_SIG`       | `"errorContextNewFromMemory(msgPtr, msgLen)"`        |                               |
| `INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY_SIG` | `"errorContextDebugMessageToMemory(handle, dstPtr)"` |                             |

## §5 Cross-catalog implications

### §5.1 Batch-45 intra-cluster substring pre-scan

Apply `A.contains(B) && A != B` (proper substring, both directions)
across every pair within the cluster.

**Bare × bare (11 identifiers → 55 unordered pairs)**:
- `taskReturn`, `taskCancel` share the 4-char `task` prefix; distinct
  tails — no substring relation.
- `contextGet`, `contextSet` share `context`; distinct tails.
- `subtaskDrop`, `subtaskCancel` share `subtask`; distinct tails.
- `futureCancelRead`, `futureCancelWrite` share `futureCancel`;
  distinct tails.
- `errorContextNewFromMemory`, `errorContextDebugMessageToMemory`
  share `errorContext`; distinct tails (and share the `ToMemory` /
  `FromMemory` disparate suffixes — neither is a substring of the
  other).
- **`taskCancel` ⊂ `subtaskCancel`** — YES, `subtaskCancel` =
  `sub` + `taskCancel`. **1 intra-catalog substring hit**.
  Impact: SYNC×SYNC intra-catalog; does NOT surface a
  `CROSS_CATALOG_PAIRS` row (cross-cat table tracks sync × async
  only). Documented in the sync-catalog cluster comment for future
  archaeology.

**SIG × SIG (11 identifiers → 55 unordered pairs)**: all method
names are distinct, so all SIG values differ at position 0 or shortly
thereafter. In particular `"taskCancel()"` vs `"subtaskCancel(handle,
async_)"` differ because the SIG suffix `()` vs `(handle,` diverges.
Shared argument tails (`"async_)"` between #7/#8/#9) live inside
different prefixes and do not create substring hits.
**0 rows.**

**Bare × SIG cross (11 × 11 = 121 pairs)**: each bare X IS a proper
substring of its own SIG X(…) — **11 self-rows** (BARE ⊂ SIG). Cross
substring hits between different intrinsics' bare-vs-SIG:
- `"taskCancel"` (bare #2) ⊂ `"subtaskCancel(handle, async_)"` (SIG
  #7) — YES (same `sub` + `taskCancel` prefix logic). **1 extra
  cross-cluster row**.
- All other cross bare-vs-SIG pairs: distinct method names, no
  substring relation.

**Intra-cluster substring row total**: **12 SYNC_IN_ASYNC**
(11 self + 1 `taskCancel` ⊂ `subtaskCancel(...)` SIG).

### §5.2 Cross-cluster (Cluster N × existing catalogs)

Scanned the 8 new sync bare needles (+ optional 1 for taskReturn
under Shape B′) and 11 new async SIG needles against the current
43-entry sync catalog + 50-entry async catalog (batch-53-post state).

**New sync bare × existing async catalog**:
- `"taskReturn"` (new under Shape B′) ⊂
  `async_present_catalog::LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE`
  (`"_lookupScheduler(...).taskReturn(_bridged)"`) — YES.
  **NEW SYNC_IN_ASYNC row**.
- `"taskReturn"` ⊂
  `async_present_catalog::LOOKUP_TASK_RETURN_DISPATCH_IDX0`
  (`"_lookupScheduler(...).taskReturn(_bridged);"`) — YES.
  **NEW SYNC_IN_ASYNC row**.
- All other 8 new sync bares: no existing async needle contains
  them (verified by manual scan; the `subtask`, `futureCancel`,
  `contextGet/Set`, `threadYield`, `errorContextDebugMessage`
  prefixes appear nowhere in existing async catalog values).

**New async SIG × existing sync catalog**:
- `"subtaskDrop(handle)"` (new SIG #6) ⊃
  `sync_invariant_catalog::INTRINSIC_SUBTASK_DROP` (`"subtaskDrop"`)
  — YES, but this is the self-pair intra-cluster (already counted).
- `"errorContextNewFromMemory(msgPtr, msgLen)"` (new SIG #10) ⊃
  `sync_invariant_catalog::INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY`
  (`"errorContextNewFromMemory"`) — self-pair, counted.
- `"errorContextDebugMessageToMemory(handle, dstPtr)"` (new SIG
  #11) vs `sync_invariant_catalog::ERROR_CONTEXT_DEBUG_MESSAGE`
  (`"errorContextDebugMessage(handle)"`) — **NOT** a substring
  relation. The `errorContextDebugMessage` prefix matches, but the
  bare-side follows with `(handle)` while the SIG-side follows with
  `ToMemory(handle, dstPtr)`. Neither is a substring of the other.
  Verified char-by-char: divergence at position 24.
- `"errorContextNewFromMemory(msgPtr, msgLen)"` vs
  `sync_invariant_catalog::ERROR_CONTEXT_NEW_MSG`
  (`"errorContextNew(msg)"`) — same story. Prefix `errorContextNew`
  matches, but `FromMemory(msgPtr, msgLen)` diverges from `(msg)`.
  **0 rows**.

**Existing sync `INTRINSIC_TASK_RETURN` (SIG-valued
`"taskReturn(...values)"`) × new async `INTRINSIC_TASK_RETURN_SIG`
(byte-identical value)**:
- Under Shape B′: retro-hoisted via `catalog_common` — 1 EQUAL row
  by re-export identity (mirrors batch-45 `CLASS_SCHEDULER` and
  batch-46 `PACK_SUBTASK_RESULT` retro-hoist pattern).
- Under Shape B (without Q4): 1 EQUAL row with different const
  names (`INTRINSIC_TASK_RETURN` sync ↔ `INTRINSIC_TASK_RETURN_SIG`
  async) — technically legal but violates the batch-30 hoist-at-birth
  convention (batch-30 discipline says byte-identical needles SHOULD
  live in `catalog_common`). Meta-witness does NOT strictly enforce
  the hoist — the anomaly persists as documentation debt.

### §5.3 Per-needle cross-catalog row summary

| # | identifier                          | sync const                                  | async const                                     | relation      |
|---|-------------------------------------|---------------------------------------------|-------------------------------------------------|---------------|
| 1 | `taskReturn` (bare)                 | `INTRINSIC_TASK_RETURN` (B′ new bare)       | `INTRINSIC_TASK_RETURN_SIG`                     | SYNC_IN_ASYNC |
| 2 | `taskCancel` (bare)                 | `INTRINSIC_TASK_CANCEL`                     | `INTRINSIC_TASK_CANCEL_SIG`                     | SYNC_IN_ASYNC |
| 3 | `contextGet` (bare)                 | `INTRINSIC_CONTEXT_GET`                     | `INTRINSIC_CONTEXT_GET_SIG`                     | SYNC_IN_ASYNC |
| 4 | `contextSet` (bare)                 | `INTRINSIC_CONTEXT_SET`                     | `INTRINSIC_CONTEXT_SET_SIG`                     | SYNC_IN_ASYNC |
| 5 | `threadYield` (bare)                | `INTRINSIC_THREAD_YIELD`                    | `INTRINSIC_THREAD_YIELD_SIG`                    | SYNC_IN_ASYNC |
| 6 | `subtaskDrop` (bare)                | `INTRINSIC_SUBTASK_DROP` (EXISTING)         | `INTRINSIC_SUBTASK_DROP_SIG`                    | SYNC_IN_ASYNC |
| 7 | `subtaskCancel` (bare)              | `INTRINSIC_SUBTASK_CANCEL`                  | `INTRINSIC_SUBTASK_CANCEL_SIG`                  | SYNC_IN_ASYNC |
| 8 | `futureCancelRead` (bare)           | `INTRINSIC_FUTURE_CANCEL_READ`              | `INTRINSIC_FUTURE_CANCEL_READ_SIG`              | SYNC_IN_ASYNC |
| 9 | `futureCancelWrite` (bare)          | `INTRINSIC_FUTURE_CANCEL_WRITE`             | `INTRINSIC_FUTURE_CANCEL_WRITE_SIG`             | SYNC_IN_ASYNC |
| 10| `errorContextNewFromMemory` (bare)  | `INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY` (EXISTING) | `INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY_SIG`     | SYNC_IN_ASYNC |
| 11| `errorContextDebugMessageToMemory`  | `INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY` | `INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY_SIG` | SYNC_IN_ASYNC |
| 12| `taskCancel` extra                  | `INTRINSIC_TASK_CANCEL`                     | `INTRINSIC_SUBTASK_CANCEL_SIG`                  | SYNC_IN_ASYNC |
| 13| `taskReturn` cross-cluster          | `INTRINSIC_TASK_RETURN` (B′ new bare)       | `LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE`          | SYNC_IN_ASYNC |
| 14| `taskReturn` cross-cluster          | `INTRINSIC_TASK_RETURN` (B′ new bare)       | `LOOKUP_TASK_RETURN_DISPATCH_IDX0`              | SYNC_IN_ASYNC |
| 15| `taskReturn` SIG hoist              | `INTRINSIC_TASK_RETURN_SIG` (B′ via hoist)  | `INTRINSIC_TASK_RETURN_SIG` (B′ via hoist)      | EQUAL         |

**Row totals** under Shape B′:
- EQUAL: 1 (row 15, taskReturn SIG re-export identity).
- SYNC_IN_ASYNC: 14 (rows 1-14).
- ASYNC_IN_SYNC: 0.
- **TOTAL: 15 new rows.**

Under Shape B (no retro-hoist): 14 SYNC_IN_ASYNC + 1 EQUAL
(different const names) = still 15 rows total, but row 15 has
mismatched const names and doesn't satisfy re-export identity.

Under Shape A (no witness-A enrollment): identical row count to
Shape B (the enrollment doesn't add cross-cat rows; only forces
rule-4 body swaps).

### §5.4 Metadata bumps (Shape B′)

- `EXPECTED_CATALOG_LEN` **43 → 53** (+10: 9 new bare — 8 sibling
  + 1 taskReturn bare — plus 1 `pub use` re-export of
  `INTRINSIC_TASK_RETURN_SIG` from `catalog_common`; note the OLD
  `INTRINSIC_TASK_RETURN` entry moves to the new bare position, so
  net is +10 not +11).
- `EXPECTED_ASYNC_PRESENT_CATALOG_LEN` **50 → 61** (+11 new SIG
  needles; the taskReturn SIG counts as an async entry too under
  Shape B′ via re-export).
- `EXPECTED_CROSS_CATALOG_PAIRS` **56 → 71** (+15 per §5.3).

Under **Shape B** (no Q4 retro-hoist):
- `EXPECTED_CATALOG_LEN` **43 → 52** (+9: 8 new bare + 1
  `INTRINSIC_TASK_RETURN_BARE` addition alongside the existing
  SIG-valued anomaly).
- `EXPECTED_ASYNC_PRESENT_CATALOG_LEN` **50 → 61** (unchanged from
  B′).
- `EXPECTED_CROSS_CATALOG_PAIRS` **56 → 71** (unchanged from B′).

## §6 Migration touch points

All under `#[cfg(test)]` in `src/emit/mod.rs` (Layer-1 only per
`[[snapshot-delta-projection-flaw]]` const-boundary discipline).

**Group A — `catalog_common` retro-hoist (Shape B′ only).** Add
`pub const INTRINSIC_TASK_RETURN_SIG: &str = "taskReturn(...values)";`
in the `catalog_common` module (mod.rs:1078-1216, after Cluster K
at :1216). Add cluster-comment banner explaining the retro-hoist
(mirror the batch-45 CLASS_SCHEDULER comment style).

**Group B — `sync_invariant_catalog` Cluster D extensions.** Update
the Cluster D banner (mod.rs:1249-1260) to name batch-54. Change
existing `INTRINSIC_TASK_RETURN` const from SIG-valued to bare-valued
(`"taskReturn"`); add `pub use super::catalog_common::INTRINSIC_TASK_RETURN_SIG;`.
Add 8 new bare needles for the remaining sibling intrinsics.
Update `ALL` slice ordering + inline "N — batch 54" comment.

**Group C — `async_present_catalog` new Cluster N block.** Add 11
new SIG needle constants (10 async-only + 1 catalog_common re-export
for taskReturn under B′). Update `ALL` slice + inline "N — batch 54"
comment.

**Group D — witness A body swap + enrollment.** In
`p3_c6b_scheduler_intrinsic_methods_defined_in_prelude_for_async_shape`
(mod.rs:2935-2977), extend the existing `use async_present_catalog::{…}`
import (currently 5 SIGs from Cluster J) to include 11 additional
SIG constants. Swap all 11 inlined literals for catalog references.
Add witness name `"p3_c6b_scheduler_intrinsic_methods_defined_in_prelude_for_async_shape"`
to `ASYNC_PRESENT_WITNESS_NAMES` (mod.rs:1760-1808) — enrollment
per batch-52 Q6 deferred plan.

**Group E — witness B panel extension.** In
`p3_c6b_scheduler_intrinsic_methods_absent_for_sync_fixture_shape`
(mod.rs:2980-3013), extend the `use sync_invariant_catalog::{…}`
import + assertion loop with the 8-9 new bare constants (per Shape B
vs B′ discipline). Under Shape B′, swap the `INTRINSIC_TASK_RETURN`
reference to reference the newly-hoisted `INTRINSIC_TASK_RETURN_SIG`
in addition to the new bare `INTRINSIC_TASK_RETURN`. Net: witness B
grows from 8-needle absence panel to 16-17-needle absence panel.

**Group F — `CROSS_CATALOG_PAIRS` + reverse-map extensions.** Add
15 new rows (14 SYNC_IN_ASYNC + 1 EQUAL under B′; 15 SYNC_IN_ASYNC
under B without hoist). Extend `sync_named` reverse-map by +9-10
entries and `async_named` by +11 entries.

**Group G — `EXPECTED_*_LEN` constant bumps.** Per §5.4:
- Shape B′: 43→53 / 50→61 / 56→71.
- Shape B: 43→52 / 50→61 / 56→71.

**Group H — meta-witness rule-2 enumerations.** Batch-27 sync
enumeration (mod.rs:9375-9530) picks up 9-10 new bare constants;
batch-28 async enumeration (mod.rs:9539-9640) picks up 11 new SIG
constants; batch-29 cross-cat scan (mod.rs:10325-10695) drives off
`sync_named`/`async_named` (no rule-body change; just enumeration
extension).

**No changes to**: `src/marshal.rs`, `src/emit/{js,transpile}.rs`,
any test fixture snapshot, any Layer-2/3 witness pattern outside
`mod tests`, batch-26 frozen-string witnesses, non-witness rustdoc
citations of the 11 method names.

## §7 Snapshot-delta projection

Per `[[snapshot-delta-projection-flaw]]` sub-lessons:

1. **Const-boundary**: all edits under `#[cfg(test)]` in
   `src/emit/mod.rs`. Zero `JS_RUNTIME`, `JS_P3_WAITABLES`, or
   `JS_P3_SCHEDULER` const-body mutation.
2. **Fixture reach per-const**: N/A (no runtime const touched).
3. **Per-file line delta**: N/A (no snapshot files touched).
4. **Migration-archaeology banner risk**: N/A (no code deletion —
   the taskReturn anomaly is normalized in-place under B′ via
   rename, not deletion).
5. **WAT-regen cascade risk**: N/A (no WAT fixture touched).

**Expected snapshot delta: 0 files / 0 lines.** Identical Layer-1
profile to batches 27-33, 45, 46, 48, 52, 53. Confidence: **HIGH**.

Acceptance: `cargo test --test snapshots` green WITHOUT `BLESS=1`.

## §8 Acceptance criteria (for the future implement arc)

1. `cargo build` clean.
2. `cargo test` green. **Test count prediction: 435 → 435** (arc
   adds catalog constants + witness-body swaps + witness enrollment
   + cross-cat table rows + sync-witness panel extension; no new
   `#[test]` fns). Conservative range: **435 → 435-436**.
3. `cargo test --test snapshots` green WITHOUT `BLESS=1` (0 files,
   per §7).
4. `sync_invariant_catalog` grows 43 → 53 (Shape B′; +9 new bare +
   1 SIG re-export from catalog_common — net +10 counting the
   `pub use`). Shape B fallback: 43 → 52 (+9 bare, keeping the
   existing SIG-valued INTRINSIC_TASK_RETURN anomaly alongside).
5. `async_present_catalog` grows 50 → 61 (+11 new SIG).
6. `catalog_common` grows by +1 under Shape B′
   (`INTRINSIC_TASK_RETURN_SIG` retro-hoist); unchanged under
   Shape B.
7. `EXPECTED_CATALOG_LEN` 43 → 52-53; `EXPECTED_ASYNC_PRESENT_CATALOG_LEN`
   50 → 61; `EXPECTED_CROSS_CATALOG_PAIRS` 56 → 71.
8. Witness A (`p3_c6b_scheduler_intrinsic_methods_defined_in_prelude_for_async_shape`)
   enrolled in `ASYNC_PRESENT_WITNESS_NAMES`. Rule 4 enforces that
   NO catalog needle from `async_present_catalog::ALL` appears as
   an inlined string literal in witness A body. All 16 SIG inlines
   (5 Cluster-J + 11 Cluster-N) flow through catalog references.
9. Witness B (`p3_c6b_scheduler_intrinsic_methods_absent_for_sync_fixture_shape`)
   panel grows from 8 to 16-17 assertions covering the full C6b
   intrinsic bare-form absence surface.
10. All 4 meta-witnesses (batches 27, 28, 29, 30-hoist tautology)
    pass with additive changes only. Batch-27 rule 4 enforces the
    new bare-form assertion sourcing; batch-28 rule 4 enforces the
    new SIG-form witness-A sourcing (newly gated by enrollment).
11. Branch `refactor/cluster-n-c6b-intrinsics` not pushed, not
    merged to main.

## §9 Trigger assessment

Cluster N is **ELECTIVE** — no fixture, witness, or catalog change
between batches 50 (Cluster J scout) and 53 (Cluster K impl merge)
has forced its landing:

- Batch 52 (Cluster J impl merge `8e625e1`) explicitly deferred the
  11 sibling intrinsics via Shape A voluntary swap. Grep-verified:
  no new inline sibling-intrinsic literal introduced.
- Batch 53 (Cluster K impl merge `9b21e41`) touched only the three
  error-context payload helpers (`_bridgeErrorContext`,
  `_copyListOfErrorContext`, `_liftListOfErrorContext`) — non-C6b
  intrinsic surface. No overlap.
- Witness A body (mod.rs:2935-2977) is byte-identical to the
  post-batch-52 audit surface (11 SIG inlines + 5 catalog-mediated
  Cluster-J SIGs + 3 sibling bare needles asserted absent in
  witness B).

Precedent (Clusters G / H / H′ / I / J / K) all landed elective from
documented scout memos. Cluster N is the natural closure of the
batch-50/52 §4 Shape B / Q6 defer.

Motivation for elective landing:
- Closes the last known catalog frontier for the C6b prelude
  intrinsic surface (11 sibling inlines + witness-A enrollment).
- Normalizes the batch-27 `INTRINSIC_TASK_RETURN` naming anomaly
  under `[[catalog-hoist-at-birth]]` retro-hoist discipline (Shape
  B′ Q4).
- Post-Cluster-N, the C6b intrinsic dispatcher surface is fully
  catalog-mediated end-to-end — subsequent scouts can focus on the
  next witness cluster without carrying the "witness-A blast radius"
  caveat.

**Verdict: elective.** Implement arc sequences purely on discipline
grounds.

## §10 Open questions

**Q1: Shape B′ vs Shape B vs Shape A vs Shape C?**
Recommended: **Shape B′** (all-in with enrollment + taskReturn
normalization). Rationale in §4. Fall back to Shape B if arc
sizing pushes back. Shape A regresses closure. Shape C forgoes
SIG drift-lock.

**Q2: Witness A enrollment now?**
Recommended: **yes.** This is exactly the batch-52 Q6 deferred
plan. Post-Shape-B all 16 witness-A inlines are catalog-mediated;
enrollment is the natural rule-4 gate closure. Blast radius
bounded (11 sibling SIGs already need catalog refs under Shape B
regardless of enrollment).

**Q3: All 11 SIG-form values verified against `src/marshal.rs`?**
Recommended: **yes, per §2.1 table.** Each SIG value matches its
declared line in `JS_P3_SCHEDULER` at `src/marshal.rs:2399/2408/2419/2420/2424/2471/2487/2511/2519/2565/2571`.
The `async ` keyword prefix on `INTRINSIC_THREAD_YIELD_SIG` matches
the sole `async` method in the sibling set — not a typo. The `async_`
suffix on `subtaskCancel`/`futureCancelRead`/`futureCancelWrite`
signatures is the JS-language convention for the underscored param
name (avoiding the `async` reserved-word clash) and is likewise
verbatim from marshal.rs.

**Q4: Normalize the batch-27 `INTRINSIC_TASK_RETURN` naming anomaly?**
Recommended: **yes** (Shape B′). Retro-hoist the existing
SIG-value to `catalog_common::INTRINSIC_TASK_RETURN_SIG`, add new
bare `INTRINSIC_TASK_RETURN = "taskReturn"`. Mirrors batch-45
`CLASS_SCHEDULER` and batch-46 `PACK_SUBTASK_RESULT` retro-hoist
precedent. If Shape B (no normalization) is chosen instead, add
`INTRINSIC_TASK_RETURN_BARE` alongside the existing anomaly and
document the debt for a future Cluster N′ arc.

**Q5: `errorContext*` collision with existing Cluster D/E/F/F′/G/K
error-context needles?**
Recommended: **verified clean.** Detailed pre-scan in §5.2 shows:
- `ERROR_CONTEXT_NEW_MSG = "errorContextNew(msg)"` (Cluster E)
  does NOT collide with new `INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY_SIG`
  (different `(msg)` vs `FromMemory(msgPtr, msgLen)` tails).
- `ERROR_CONTEXT_DEBUG_MESSAGE = "errorContextDebugMessage(handle)"`
  (Cluster E) does NOT collide with new
  `INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY_SIG` (different
  `(handle)` vs `ToMemory(handle, dstPtr)` tails).
- `ERROR_CONTEXT_FROM_VALUE` (Cluster F′) and its `_SIG` (Cluster G)
  are unrelated method (`errorContextFromValue`) — no substring
  relation with any Cluster-N needle.
- Cluster K payload helpers (`_bridgeErrorContext`, etc.) use `_`
  prefix — camelCase-distinct from Cluster-N bare methods.
- Existing `INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY` (batch 27,
  bare) IS the sync counterpart for row #10 (reused, not new).

**Q6: `future*Cancel*` naming — how many variants?**
Recommended: **exactly 2** (`futureCancelRead`, `futureCancelWrite`).
Grep-verified in `src/marshal.rs:2511, 2519`. NB there is a
sibling `futureAbort` method at `:2546` but it is NOT asserted by
witness A and lies outside Cluster N scope (see §2a extras — belongs
to a hypothetical follow-up cluster if a witness ever enrolls it).

**Q7: `catalog_common` hoist candidates beyond Q4?**
Recommended: **no additional hoists.** The 10 other new SIG values
appear only in async catalog (sync side references bare form only).
No byte-identity EQUAL relationship exists between any other new
bare and any new SIG. Only `taskReturn`'s SIG-valued anomaly creates
the byte-identity — Q4 handles it.

**Q8: Post-Cluster N, any remaining C6b prelude inlines in witness
A that would still fire rule 4?**
Recommended: **no**, per §2 audit. Witness A body iterates exactly
16 needles (5 Cluster-J SIGs + 11 Cluster-N SIGs); Cluster-N Shape B
enrollment + swap covers all 16. Witness-A becomes fully
catalog-mediated. Rule 4 sweep post-Cluster-N will find 0 inlined
literals in the enrolled witness body.

**Q9: Extras (§2a) — any candidates surfaced during audit outside
the 11 core intrinsics?**
Recommended: **none in scope.** `futureAbort(handle, errorCode)` at
`marshal.rs:2546` is the only adjacent sibling method not in the 11,
and it is not asserted by witness A. Non-witness rustdoc references
are outside rule-4 scope. Runtime dispatch call-sites (`taskReturn(_bridged)`,
`taskReturn(values) {`) are DIFFERENT literal values and covered
by fixup-6/7/8 witnesses independently.

**Q10: Impact of the `taskCancel ⊂ subtaskCancel` intra-catalog
sync×sync substring hit (§5.1)?**
Recommended: **document, no code impact.** The sync×sync intra-catalog
substring is NOT tracked by `CROSS_CATALOG_PAIRS` (which is
sync × async only). Batch-27 sync catalog meta-witness does not
enforce intra-catalog substring-uniqueness either. Documentation
belongs in the Cluster D banner comment under Cluster N (mirror the
batch-53 Cluster K prose that documented the `_bridge`/`_copy`/`_lift`
5-char prefix distinctness). But the corresponding SYNC_IN_ASYNC
row (`taskCancel` bare ⊂ `subtaskCancel(handle, async_)` SIG) MUST
appear in `CROSS_CATALOG_PAIRS` per the batch-29 full-scan meta-witness
rule 3 — this is the "row 12" in §5.3.

## §11 Cross-links

- **Batch 50 (Cluster J scout)** §2 sibling-intrinsic aside (L71-76)
  and §4 Shape B disposition (L124-127) that named Cluster N
  (`docs/design-async-phase-c-cluster-j-waitable-set-methods.md`).
- **Batch 52 (Cluster J impl commit `f585dae`)** — Q6 witness-A
  enrollment defer to Cluster N recorded in the commit body.
  Voluntary swap of 5 SIG inlines (Q3) is the pre-stage this arc
  extends to the 11 siblings.
- **Batch 44/45 (Cluster H)** — witness enrollment precedent (2
  witnesses enrolled). `CLASS_SCHEDULER` retro-hoist precedent for
  Q4 Shape B′.
- **Batch 46 (Cluster H′)** — `PACK_SUBTASK_RESULT` retro-hoist
  precedent for Q4 Shape B′.
- **Batch 47/48 (Cluster I)** — witness enrollment precedent (1
  witness enrolled) + 5 EQUAL catalog_common hoists.
- **Batch 51/53 (Cluster K)** — 3 EQUAL catalog_common hoists;
  cluster comment prose style for intra-cluster substring documentation.
- **Batch 33 (Cluster G)** — SIG-form landing precedent when the
  underlying witness stays unenrolled; Cluster N inverts this pattern
  by finally enrolling.
- **Batch 27** — `sync_invariant_catalog` Cluster D origin, seat of
  the `INTRINSIC_TASK_RETURN` anomaly Q4 addresses.
- **Batch 31 (Cluster F)** — SYNC_IN_ASYNC pattern precedent
  (bare in sync ⊂ compound in async; curated cross-cat rows).
- Memory: `[[catalog-hoist-at-birth]]` (§5 pre-scan applied; Q4
  retro-hoist per batch-45/46 sub-lesson); `[[consolidate-arc-witness
  -blast-radius]]` (witness-A enrollment closes the blast-radius
  originally cited in batch-50 Q6); `[[snapshot-delta-projection-flaw]]`
  (§7 — 0/0 HIGH via const-boundary discipline).
