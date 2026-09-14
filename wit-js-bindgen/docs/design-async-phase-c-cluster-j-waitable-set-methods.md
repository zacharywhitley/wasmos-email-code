# Design — Cluster J (waitable-set methods surface) scout (batch 50)

Baseline: main at `aec49a6` (merge of batch 49 — CoreType/Gc canon-
option consumer scope scout, doc-only STILL OPEN). Verified via
`git log -1 --oneline`.

## §1 Goal

Scope the eventual "waitable-set methods surface" catalog cluster in
the `JS_P3_SCHEDULER` const boundary: audit the five `waitableSet*` /
`waitableJoin` intrinsic method identifiers/signatures that the
`p3_c6b_scheduler_intrinsic_methods_*` witness pair covers, decide
the hoist-at-birth placement per candidate under the batch-33 bare-
vs-SIG discipline, and pre-scan for intra- and cross-catalog
substring pairs per the batch-45 sub-lesson of
`[[catalog-hoist-at-birth]]`.

Origin: batch 47 Cluster I scout §2a "Extras (deferred / out of
Cluster I)"
(`docs/design-async-phase-c-cluster-i-waitables-scaffolding.md` L69-75):

> **Waitable-set surface** — `waitableSetNew`, `waitableSetDrop`,
> `waitableJoin` (NB not `waitableSetJoin` — verify from source),
> `waitableSetWait`, `waitableSetPoll`. All are class-Scheduler
> methods in `JS_P3_SCHEDULER` (`:2434+`), NOT in `JS_P3_WAITABLES`.
> Belong to a hypothetical future Cluster J … Note:
> `sync_invariant_catalog::INTRINSIC_WAITABLE_SET_NEW = "waitableSetNew"`
> already covers ONE of these.

Batches 45 / 46 / 48 have all landed cleanly under the batch-45
substring pre-scan discipline; this scout applies the same rhythm to
the intrinsic waitable-set method surface.

## §2 Candidate needle audit

`JS_P3_SCHEDULER` is the source-of-truth const (`src/marshal.rs:1349-…`).
Five waitable-set-related Scheduler class methods
(`rg 'waitableSet[A-Z]|waitableJoin' src/marshal.rs --line-number`):

| # | bare identifier   | src/marshal.rs | SIG form (async witness inline)                              | fixture 40 (async) | fixture 03 (sync) |
|---|-------------------|----------------|--------------------------------------------------------------|--------------------|-------------------|
| 1 | `waitableSetNew`  | `:2434`        | `waitableSetNew()`                                           | present L1993      | absent            |
| 2 | `waitableSetDrop` | `:2438`        | `waitableSetDrop(setHandle)`                                 | present L1997      | absent            |
| 3 | `waitableJoin`    | `:2439`        | `waitableJoin(setHandle, waitableHandle)`                    | present L1998      | absent            |
| 4 | `waitableSetWait` | `:2451`        | `async waitableSetWait(setHandle, dstPtr, cancellable)`      | present L2010      | absent            |
| 5 | `waitableSetPoll` | `:2460`        | `waitableSetPoll(setHandle, dstPtr, cancellable)`            | present L2019      | absent            |

Presence verified in every async-surface fixture under
`tests/expected/{40..52}*/` (19 fixtures — all contain all five
methods under the `JS_P3_SCHEDULER` gate). Absence in fixture 03
verified empty.

**NB batch-47 §2a verification**: identifier #3 is `waitableJoin`,
NOT `waitableSetJoin`. Grep-verified — no `waitableSetJoin` symbol
exists in `src/marshal.rs`. The reference interpreter's
`waitable-set.join` maps to `waitableJoin` here.

Broad-grep sweeps:
- `rg 'waitableSet[A-Z]' src/marshal.rs`: exactly the four
  `waitableSet{New,Drop,Wait,Poll}` methods + `WaitableSetIdx` in a
  doc comment (L1429; not an identifier). No `waitableSetRemove` /
  `waitableSetJoin` — single-set membership managed inside
  `WaitableSet.add()` at `:1579-1585`.
- `rg '_wk[A-Z]' src/marshal.rs`: empty.
- `rg 'WK_' src/marshal.rs`: six `WK_*` const-decl constants at
  L1383-1388. Only `WK_WAITABLE_SET` is already cataloged (Cluster
  H′ as `WK_WAITABLE_SET_DECL`). The other five WK constants belong
  to a hypothetical future waitables-kind-tag cluster if a witness
  ever asserts them — OUT-OF-SCOPE.

Adjacent Scheduler dispatcher methods (`taskReturn`, `taskCancel`,
`contextGet`, `contextSet`, `threadYield`, `subtaskDrop`,
`subtaskCancel`, `futureCancelRead`, `futureCancelWrite`,
`errorContextNewFromMemory`, `errorContextDebugMessageToMemory`) —
sibling C6b intrinsics also inlined in witness A. OUT-OF-SCOPE for
Cluster J; belong to a hypothetical future closure Cluster N per §9.

## §3 Witness enrollment candidates

Witnesses that reference the §2 needles
(`rg 'waitableSet|waitableJoin' src/emit/mod.rs`):

**A. `p3_c6b_scheduler_intrinsic_methods_defined_in_prelude_for_async_shape`**
(`src/emit/mod.rs:2784-2810`) — **NOT enrolled** in
`ASYNC_PRESENT_WITNESS_NAMES` (verified L1633-1672; last entry is
Cluster H's `p3_scheduler_prelude_emitted_for_fixture_40_shape`).
Body iterates a 16-needle presence array over
`emit_js(P3_C6B_ASYNC_FIXTURE_WIT, "w")`, of which 5 are Cluster-J
scope (§2 SIG-form column) and 11 are sibling C6b intrinsics
(OUT-OF-SCOPE). Enrollment eligibility (batch-28): violates rule 3
(no async-catalog reference) and rule 4 (all 16 inlined literals
are would-be-catalog needles). Enrolling would fire rule 4 on ALL
16 — blast radius forces Shape B (§4).

**B. `p3_c6b_scheduler_intrinsic_methods_absent_for_sync_fixture_shape`**
(`src/emit/mod.rs:2812-2832`) — **ALREADY enrolled** in
`SYNC_INVARIANT_WITNESS_NAMES` (L1368, batch-27 origin). Currently
asserts a 4-needle absence panel sourced from `sync_invariant_catalog`:
`INTRINSIC_TASK_RETURN` (paren), `INTRINSIC_WAITABLE_SET_NEW` (bare),
`INTRINSIC_SUBTASK_DROP` (bare), `INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY`
(bare). **Only ONE of the five Cluster-J bare identifiers is asserted
today** — extending the panel by +4 sibling bare-form assertions is
an in-arc option (§6 Group B).

**C. Non-witness rustdoc reference at `src/emit/mod.rs:3513-3519`**
— the `p3_c8_consolidate_dispatchers_use_helper` rustdoc lists
`waitableSetWait` / `waitableSetPoll` as prose. Rule 4 does not fire
on doc-comment literals; OUT-OF-SCOPE (Q4 defer).

**D. Non-mod.rs references at `src/emit/transpile.rs:7184-7191`** —
`K::WaitableSet{New,Drop,Join,Wait,Poll}` intrinsic-dispatch bindings
emit the JS via `format!(…)`. Runtime code path, not a `#[cfg(test)]`
witness. OUT-OF-SCOPE.

## §4 Cluster shape decision

Three landing shapes:

- **Shape A (scoped, catalog-only, no enrollment)**: 4 new bare
  needles (sync) + 5 new SIG needles (async), extend witness B panel
  by +4, do NOT enroll witness A. Leaves 11 non-waitable-set
  inlines in witness A untouched.
- **Shape B (all-in, full C6b intrinsic surface consolidation)**:
  4 bare + 5 SIG plus catalog needles for the 11 sibling intrinsics,
  and enroll witness A. Effectively Cluster J + hypothetical
  L/M/N in one commit (~20 needles).
- **Shape C (bare-only, defer SIG + enrollment)**: 4 new bare needles
  only. Skip SIG landing — forgoes drift-lock on the SIG anchors.

**Recommendation: Shape A.** Rationale:

1. Batch-33 Cluster G precedent lands SIG forms at cluster birth
   even when the async witness is unenrolled (SIG constants become
   canonical-drift markers awaiting future enrollment closure).
2. Shape A keeps the arc bounded (~9 needles, mirrors batch-45
   sizing); Shape B is out-of-scope-cluster-consolidation dressed
   as a landing.
3. Shape C forgoes the SIG drift-lock — if a future refactor
   changes the SIG arity or `async` keyword placement in the emit,
   Shape A would fire; Shape C would not.
4. Witness A enrollment is a separate discipline decision, deferred
   to a hypothetical Cluster N ("consolidate C6b intrinsic surface
   + enroll witness A"), sequenced after the sibling-11 catalog
   needles land.

Naming per batch-33 bare-vs-SIG precedent, extending Cluster D of
`sync_invariant_catalog` (the existing "Scheduler intrinsic methods
(async-only)" grouping where `INTRINSIC_WAITABLE_SET_NEW` lives):

| catalog identifier                  | value                                                     | side  |
|-------------------------------------|-----------------------------------------------------------|-------|
| `INTRINSIC_WAITABLE_SET_NEW`        | `"waitableSetNew"` (EXISTING)                             | sync  |
| `INTRINSIC_WAITABLE_SET_DROP`       | `"waitableSetDrop"`                                       | sync  |
| `INTRINSIC_WAITABLE_JOIN`           | `"waitableJoin"`                                          | sync  |
| `INTRINSIC_WAITABLE_SET_WAIT`       | `"waitableSetWait"`                                       | sync  |
| `INTRINSIC_WAITABLE_SET_POLL`       | `"waitableSetPoll"`                                       | sync  |
| `INTRINSIC_WAITABLE_SET_NEW_SIG`    | `"waitableSetNew()"`                                      | async |
| `INTRINSIC_WAITABLE_SET_DROP_SIG`   | `"waitableSetDrop(setHandle)"`                            | async |
| `INTRINSIC_WAITABLE_JOIN_SIG`       | `"waitableJoin(setHandle, waitableHandle)"`               | async |
| `INTRINSIC_WAITABLE_SET_WAIT_SIG`   | `"async waitableSetWait(setHandle, dstPtr, cancellable)"` | async |
| `INTRINSIC_WAITABLE_SET_POLL_SIG`   | `"waitableSetPoll(setHandle, dstPtr, cancellable)"`       | async |

**Ordering note**: `INTRINSIC_WAITABLE_JOIN` is NOT
`INTRINSIC_WAITABLE_SET_JOIN` — the emitted method is `waitableJoin`
(no `Set` infix). Matches source `:2439`.

**No `catalog_common` hoist**: SIG value ≠ bare value, so no
byte-identity between the two lanes' constants. NOT an EQUAL/hoist
landing — Cluster F (batch 31) SYNC_IN_ASYNC pattern where the async
needle transitively contains the sync needle. Rows land as
SYNC_IN_ASYNC per §5.

## §5 Cross-catalog implications

### Batch-45 intra-cluster substring pre-scan

Apply `A.contains(B)` AND `B.contains(A)` to every pair.

**Bare-vs-bare (10 pairs)**: all five identifiers share the 8-char
prefix `waitable`; four share `waitableSet` (11 chars). No bare is a
proper substring of another — each has a distinct tail (`SetNew`,
`SetDrop`, `Join`, `SetWait`, `SetPoll`). **0 rows.**

**SIG-vs-SIG (10 pairs)**: distinct method names + distinct argument
lists. `waitableSetWait(…)` and `waitableSetPoll(…)` share the
identical `(setHandle, dstPtr, cancellable)` tail, but the method
names differ. **0 rows.**

**Bare-vs-SIG cross (25 pairs)**: each bare `X` IS a proper substring
of its own SIG `X(…)` — 5 substring hits. The remaining 20 pairs
have no substring relation (different method names). **5 intra-
cluster SYNC_IN_ASYNC rows** (one per method).

### New-needle × EXISTING-catalog scan (cross-cluster)

Scanned all 9 new needles (4 new bare + 5 SIG; `INTRINSIC_WAITABLE_SET_NEW`
exists) against the current 36-entry sync catalog and 42-entry async
catalog (batch-48-post state, per L9162 / L9316).

- Bare `waitableSetDrop` / `waitableJoin` / `waitableSetWait` /
  `waitableSetPoll`: no existing catalog constant contains any of
  these, and none substrings any existing constant. The 8-char
  `waitable` prefix appears inside `WK_WAITABLE_SET_DECL =
  "const WK_WAITABLE_SET"` and `CLASS_WAITABLE_SET = "class
  WaitableSet"` but at wrong case (uppercase `W` after
  `const`/`class`). `INTRINSIC_WAITABLE_SET_NEW = "waitableSetNew"`
  shares the 11-char prefix `waitableSet` with the four new — no
  substring relation (distinct tails).
  **0 cross-cluster rows.**
- SIG forms: no substring of any other cataloged SIG (existing SIGs
  `FUTURE_NEW_FROM_PROMISE_SIG` / `STREAM_NEW_FROM_ASYNC_ITERABLE_SIG`
  / `ERROR_CONTEXT_FROM_VALUE_SIG` share `(` but distinct names).
  The bare ⊂ SIG-of-self substring is already counted intra-cluster.
  **0 additional cross-cluster rows.**

### Per-needle placement + relation table

| # | bare (sync)                       | SIG (async)                          | relation      |
|---|-----------------------------------|--------------------------------------|---------------|
| 1 | `INTRINSIC_WAITABLE_SET_NEW`      | `INTRINSIC_WAITABLE_SET_NEW_SIG`     | SYNC_IN_ASYNC |
| 2 | `INTRINSIC_WAITABLE_SET_DROP`     | `INTRINSIC_WAITABLE_SET_DROP_SIG`    | SYNC_IN_ASYNC |
| 3 | `INTRINSIC_WAITABLE_JOIN`         | `INTRINSIC_WAITABLE_JOIN_SIG`        | SYNC_IN_ASYNC |
| 4 | `INTRINSIC_WAITABLE_SET_WAIT`     | `INTRINSIC_WAITABLE_SET_WAIT_SIG`    | SYNC_IN_ASYNC |
| 5 | `INTRINSIC_WAITABLE_SET_POLL`     | `INTRINSIC_WAITABLE_SET_POLL_SIG`    | SYNC_IN_ASYNC |

**EQUAL: 0. SYNC⊂ASYNC (SYNC_IN_ASYNC): 5. ASYNC-only: 0.**

**Post-Cluster-J bumps:**
- `EXPECTED_CATALOG_LEN` 36 → 40 (+4 new bare).
- `EXPECTED_ASYNC_PRESENT_CATALOG_LEN` 42 → 47 (+5 new SIG).
- `EXPECTED_CROSS_CATALOG_PAIRS` 48 → 53 (+5 SYNC_IN_ASYNC rows).

## §6 Migration touch points

All under `#[cfg(test)]` in `src/emit/mod.rs` (Layer-1 only per
`[[snapshot-delta-projection-flaw]]` const-boundary discipline).

**Group A — `sync_invariant_catalog` Cluster D extensions.** Add
four `pub const` for the new bare forms; extend `ALL` slice.

**Group B — witness B panel extension.** Extend the 4-needle absence
panel in
`p3_c6b_scheduler_intrinsic_methods_absent_for_sync_fixture_shape`
(mod.rs:2820-2831) with the four new bare constants (5 total
Cluster-J needles asserted, mirroring witness A's 5 SIG inlines).
Extend the `use sync_invariant_catalog::{…}` import (L2816-2819).

**Group C — `async_present_catalog` new Cluster J block.** Add five
`pub const` for the SIG forms + a Cluster-J comment block; extend
`ALL` slice.

**Group D — witness A voluntary swap (optional; no enrollment).**
In `p3_c6b_scheduler_intrinsic_methods_defined_in_prelude_for_async_shape`
(mod.rs:2787-2803), swap the five waitable-set SIG inlines for
`async_present_catalog::INTRINSIC_WAITABLE_SET_*_SIG` constants.
Voluntary because witness A stays unenrolled (rule 4 not firing).
See Q3.

**Group E — `CROSS_CATALOG_PAIRS` + reverse-map extensions.** Add 5
SYNC_IN_ASYNC rows (§5 table). Extend `sync_named` (+4), `async_named`
(+5).

**Group F — `EXPECTED_*_LEN` constant bumps.** 36 → 40 / 42 → 47 /
48 → 53.

**Group G — meta-witness rule-2 enumerations.** Batch-27 sync
enumeration picks up 4 new bare; batch-28 async enumeration picks up
5 new SIG; batch-29 cross-cat scan drives off `sync_named` /
`async_named` (no rule-body change); batch-30 hoist-tautology
unchanged (no `catalog_common` addition).

**No changes to:** `src/marshal.rs`, `src/emit/{js,transpile}.rs`,
any test fixture snapshot, any Layer-2/3 witness pattern outside
`mod tests`, batch-26 frozen-string witnesses, C6b sibling intrinsic
inlines in witness A (Q3 defer), rustdoc reference at L3513-3519
(Q4 defer).

## §7 Snapshot-delta projection

Per `[[snapshot-delta-projection-flaw]]` sub-lessons:

1. Const-boundary: all edits under `#[cfg(test)]` in
   `src/emit/mod.rs`. Zero `JS_RUNTIME`, `JS_P3_WAITABLES`, or
   `JS_P3_SCHEDULER` const-body mutation.
2. Fixture reach per-const: N/A (no runtime const touched).
3. Per-file line delta: N/A (no snapshot files touched).
4. Migration-archaeology banner risk: N/A (no code deletion).
5. WAT-regen cascade risk: N/A (no WAT fixture touched).

**Expected snapshot delta: 0 files / 0 lines.** Identical Layer-1
profile to batches 27-33, 45, 46, 48. Confidence: **HIGH**.

Acceptance: `cargo test --test snapshots` green WITHOUT `BLESS=1`.

## §8 Acceptance criteria (for the future implement arc)

1. `cargo build` clean.
2. `cargo test` green. **Test count prediction: 435 → 435** (arc
   adds catalog constants + optional witness-body swap + cross-cat
   table rows + sync-witness panel extension; no new `#[test]` fns).
   Conservative range: **435 → 435-436**.
3. `cargo test --test snapshots` green WITHOUT `BLESS=1` (0 files,
   per §7).
4. `sync_invariant_catalog` grows 36 → 40 (+4 new bare).
5. `async_present_catalog` grows 42 → 47 (+5 new SIG).
6. `catalog_common` unchanged (no hoist per §4).
7. `EXPECTED_CATALOG_LEN` 36 → 40; `EXPECTED_ASYNC_PRESENT_CATALOG_LEN`
   42 → 47; `EXPECTED_CROSS_CATALOG_PAIRS` 48 → 53.
8. All 4 meta-witnesses (batches 27, 28, 29, 30-hoist tautology)
   pass with additive changes only. Batch-27 rule 4 now enforces
   the 4 new bare-form absence assertions in witness B flow through
   catalog constants.
9. Witness A stays UNENROLLED post-arc — no rule-4 blast radius on
   the 11 sibling C6b intrinsic inlines. Deferred to Cluster N.
10. Branch `refactor/cluster-j-waitable-set-methods` not pushed,
    not merged to main.

## §9 Trigger assessment

Cluster J is **ELECTIVE** — no fixture, witness, or catalog change
between batches 47 (Cluster I scout) and 49 (baseline main) has
forced its landing:

- Batch 48 (Cluster I impl merge `49adf0e`) landed waitables-
  scaffolding; explicitly deferred waitable-set methods per its scout
  §2a. Grep-verified: no new inline waitable-set literal introduced.
- Batch 49 (`5ae04e6` + `aec49a6`) — doc-only scout, STILL OPEN, no
  source mutation.
- The `p3_c6b_scheduler_intrinsic_methods_*` witness pair (L2784-
  2832) is byte-identical to the batch-47 audit surface (5 SIG
  inlines + 4-needle sync absence panel with 1 of the 5 cluster
  identifiers cataloged as `INTRINSIC_WAITABLE_SET_NEW`).

Precedent (Clusters G / H / H′ / I) all landed elective from
documented scout memos. Cluster J is the natural closure of the
batch-47 §2a defer.

**Verdict: elective.** Implement arc sequences purely on discipline
grounds.

## §10 Open questions

**Q1: Shape A vs Shape B vs Shape C?**
Recommended: **Shape A** (scoped, catalog-only, no async-witness
enrollment). Rationale in §4. Shape B pulls in ~20 needles + 11
sibling intrinsic surfaces; Shape C forgoes SIG drift-lock.

**Q2: SIG-form hoist to `catalog_common`?**
Recommended: **no.** SIG values differ from bare values; no EQUAL
identity to hoist. Bare stays in sync catalog per Cluster D; SIG
lands in async catalog per new Cluster J block. SYNC_IN_ASYNC rows
are curated in the cross-cat table regardless of module placement.

**Q3: In-arc voluntary swap of witness A's 5 SIG-form inlines?**
Recommended: **yes** (Group D). Voluntary (witness A stays
unenrolled), but locks the SIG drift-anchor and pre-stages Cluster N
enrollment. 5 mechanical `js.contains(…)` edits + 1 `use` clause.

**Q4: Should the rustdoc at `src/emit/mod.rs:3513-3519` cite the new
constants?**
Recommended: **no.** Rule 4 does not fire on doc-comment literals;
prose readability trumps indirection with zero enforcement gain.

**Q5: Extend witness B's absence panel with sibling C6b intrinsic
bare forms too (mirror Q1 Shape B on the sync side)?**
Recommended: **no.** Would require simultaneously cataloging the 11
sibling bare forms — sync-side mirror of Shape B blast radius. Defer
to Cluster N.

**Q6: Land witness A enrollment BEHIND a Q3 voluntary swap (swap +
enroll in one commit)?**
Recommended: **no.** Enrollment blast-radius covers ALL 16 inlined
literals, forcing the sibling 11 to be cataloged simultaneously
(Shape B). Voluntary swap without enrollment keeps witness A
rule-4-exempt while the 5 Cluster-J SIG constants lock the drift
anchor. Enrollment sequences to Cluster N.

## §11 Cross-links

- **Batch 47 §2a origin**
  (`docs/design-async-phase-c-cluster-i-waitables-scaffolding.md`
  L69-75).
- **Batch 45 sub-lesson** — intra-cluster substring pre-scan applied
  in §5 (10 bare-vs-bare + 10 SIG-vs-SIG + 25 cross-bare-vs-SIG
  pairs; 5 rows surface, all intra-cluster bare ⊂ SIG).
- **Batch 46 pre-scan discipline** validated by this scout's §5.
- **Batch 48 landing** (merge `49adf0e`) — Cluster I closure, the
  immediate predecessor in the arc rhythm.
- **Batch 27 origin** of `sync_invariant_catalog` Cluster D
  (`INTRINSIC_*` naming) and witness B enrollment in
  `SYNC_INVARIANT_WITNESS_NAMES`.
- **Batch 33 Cluster G** — SIG-form landing precedent when the
  underlying witness is unenrolled.
- **Batch 31 Cluster F** — SYNC_IN_ASYNC pattern precedent (bare in
  sync ⊂ compound in async; curated cross-cat rows).
- Memory: `[[catalog-hoist-at-birth]]` (§5 pre-scan applied; no
  common hoist because bare/SIG values differ);
  `[[consolidate-arc-witness-blast-radius]]` (Q6 — witness A
  enrollment defers to avoid the sibling-11 blast radius);
  `[[snapshot-delta-projection-flaw]]` (§7 — 0/0 HIGH via const-
  boundary discipline).
