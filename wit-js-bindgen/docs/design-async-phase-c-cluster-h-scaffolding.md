# Design — Cluster H: scheduler-surface scaffolding (batch 44)

Baseline: main at `c4ab2a8` (merge of batch 43 — async_present_catalog
Cluster F closure with error-context bridge needle + witness).

## §1 Goal

Enumerate the scheduler-surface scaffolding needles asserted by the
two non-enrolled `p3_scheduler_prelude_*` witnesses (async-presence
against fixture-40 shape + sync-absence against fixture-03 shape), and
scope the future Cluster H arc that lifts them into the sync/async
catalog trilogy via `catalog_common` hoist-at-birth per
`[[catalog-hoist-at-birth]]`.

Origin: batch 34 §9 "Residual 5 escape hatch"
(`docs/design-async-phase-c-catalog-residuals-sweep.md` L256-265) +
batch 32 §8a.5 residual which CLOSED-BY-DESIGN in batch 34 §4 on the
"no enrolled witness" gate. Cluster H is the arc that changes that
gate by enrolling the two witnesses in a single cluster expansion.

## §2 Candidate needle audit

Grep on main against `src/marshal.rs` (source-of-truth) and
`tests/expected/**/*.mjs` (grounded emit surface):

| # | Needle spelling         | src/marshal.rs | fixture-40 (async) | fixture-03 (sync) |
|---|-------------------------|----------------|--------------------|--------------------|
| 1 | `class Scheduler`       | :1660          | present            | absent             |
| 2 | `class Task`            | :1451          | present            | absent             |
| 3 | `class Waitable`        | :1539          | present            | absent             |
| 4 | `class WaitableSet`     | :1572          | present            | absent             |
| 5 | `Phase C P3 scheduler`  | :1350 (banner) | present            | absent             |
| 6 | `const CALLBACK_EXIT`   | :1374          | present            | absent             |
| 7 | `_unpackCallback`       | :1431          | present            | (not asserted)     |

All 7 live inside `pub const JS_P3_SCHEDULER` (marshal.rs:1349-…),
emitted verbatim into every async-surface `.mjs` under
`async_surface_seen` gating — same reach as Cluster F/G literals.

### §2a Extras surfaced beyond batch-34 list

Cross-reading the two witnesses (see §3) surfaces three async-side
needles beyond the batch-34 seven:

| needle              | asserted PRESENT (async) | asserted ABSENT (sync) | catalog status                              |
|---------------------|--------------------------|------------------------|---------------------------------------------|
| `const EVENT_NONE`  | yes                      | no                     | async-only candidate                        |
| `const WK_WAITABLE_SET` | yes                  | yes                    | new — both sides                            |
| `_packSubtaskResult`| yes                      | (via PACK_SUBTASK_RESULT L2778 — Cluster C, batch 27) | already sync-cataloged; symmetric async-side add would create EQUAL cross-catalog row |

Per this arc's bounded-scope rule, extras are DOCUMENTED and DEFERRED
to a follow-up (Cluster H′). See Q4.

## §3 Witness enrollment candidates

### §3a `p3_scheduler_prelude_emitted_for_fixture_40_shape` (mod.rs:1847, NOT enrolled)

Body iterates 10-needle presence array (`js.contains(needle)`) against
`emit_js(<fixture-40 WIT>, "w")`:

```
"class Scheduler", "class Task", "class Waitable", "class WaitableSet",
"const EVENT_NONE", "const CALLBACK_EXIT", "const WK_WAITABLE_SET",
"_unpackCallback", "_packSubtaskResult", "Phase C P3 scheduler"
```

Then an ordering-lock via `js.find("_makeReadableFuture")` vs
`js.find("class Scheduler")` — asserts scheduler is emitted AFTER
waitables.

**Enrollment eligibility (batch-28 discipline):** currently violates
rule 3 (no `async_present_catalog::` reference) and rule 4 (inlines
catalog-worthy raw literals). Refactor swaps 10 inline literals for
`use async_present_catalog::{…};` — same pattern as batch-31/33.

### §3b `p3_scheduler_prelude_absent_for_fixture_03_shape` (mod.rs:1895, NOT enrolled)

Body iterates 7-needle absence array (`!js.contains(needle)`) against
sync-only WIT:

```
"class Scheduler", "class Task", "class Waitable", "class WaitableSet",
"Phase C P3 scheduler", "const CALLBACK_EXIT", "const WK_WAITABLE_SET"
```

Does NOT list `EVENT_NONE`, `_unpackCallback`, `_packSubtaskResult` —
the async-only extras (§2a).

**Enrollment eligibility (batch-27 discipline):** same posture — rule
3 + rule 4 violations resolved by the literal → const refactor.

### §3c Snapshot-scoped scheduler-surface witness

Batch-34 §9 speculated a "`p3_scheduler_snapshots_contain_full_scheduler_surface`"
candidate. Grep confirms it does NOT exist on main. Nearest is
`p3_c8_widening_lint_scheduler_snapshot_embeds_full_cascade`
(mod.rs:4172), a cross-fixture cascade-fix marker lint using
`"class Scheduler {"` (brace form) as a FILTER, not a needle. Defer
its enrollment — see Q5.

## §4 Cluster shape decision

**Recommendation: all-in — land 6 shared-needle EQUAL rows +
CLASS_SCHEDULER hoist + UNPACK_CALLBACK async-only in a single
Cluster H commit** (mirrors batch-33 Cluster G rhythm: 3 EQUAL hoists
+ 3 SYNC_IN_ASYNC in one commit). Splitting to top-3 forgoes the
batch-33 hoist-at-birth economy and adds a second enrollment refactor
round.

Naming per batch-31/33 precedent (bare identifier form matching
existing `sync_invariant_catalog::CLASS_SCHEDULER`):

| catalog identifier         | value                                  | side  |
|----------------------------|----------------------------------------|-------|
| `CLASS_SCHEDULER`          | `"class Scheduler"` (EXISTING — hoist) | both  |
| `CLASS_TASK`               | `"class Task"`                         | both  |
| `CLASS_WAITABLE`           | `"class Waitable"`                     | both  |
| `CLASS_WAITABLE_SET`       | `"class WaitableSet"`                  | both  |
| `SCHEDULER_BANNER_TEXT`    | `"Phase C P3 scheduler"`               | both  |
| `CALLBACK_EXIT_DECL`       | `"const CALLBACK_EXIT"`                | both  |
| `UNPACK_CALLBACK`          | `"_unpackCallback"`                    | async-only |

Notes on values:
- `"class Scheduler"` bare matches existing sync catalog (batch 27,
  L1118) — hoist preserves consumer-visible name and value.
- Intra-catalog `"class Waitable" ⊂ "class WaitableSet"` SUBSTRING
  overlap is tolerated (batch-27 rule-1 is set-based dedup; batch-29
  rule-3 full-scan is cross-catalog only).
- `SCHEDULER_BANNER_TEXT` uses drift-tolerant substring `"Phase C P3
  scheduler"` (actual emit: `// Phase C P3 scheduler (gated on
  async_surface_seen).`). See Q3.
- `CALLBACK_EXIT_DECL = "const CALLBACK_EXIT"` matches witness's
  drift-tolerant prefix (actual emit: `const CALLBACK_EXIT  = 0;`).

## §5 Cross-catalog implications

Per `[[catalog-hoist-at-birth]]`, categorize each needle:

| # | needle                | sync side       | async side | placement            | cross-cat row      |
|---|-----------------------|-----------------|------------|----------------------|--------------------|
| 1 | `class Scheduler`     | EXISTING (hoist)| new        | `catalog_common`     | STRUCTURAL EQUAL   |
| 2 | `class Task`          | new             | new        | `catalog_common`     | STRUCTURAL EQUAL   |
| 3 | `class Waitable`      | new             | new        | `catalog_common`     | STRUCTURAL EQUAL   |
| 4 | `class WaitableSet`   | new             | new        | `catalog_common`     | STRUCTURAL EQUAL   |
| 5 | `Phase C P3 scheduler`| new             | new        | `catalog_common`     | STRUCTURAL EQUAL   |
| 6 | `const CALLBACK_EXIT` | new             | new        | `catalog_common`     | STRUCTURAL EQUAL   |
| 7 | `_unpackCallback`     | (none)          | new        | `async_present_catalog` | (none)          |

**EQUAL: 6. SYNC⊂ASYNC: 0. ASYNC-only: 1.**

Batch-29 rule-3 full-scan check: none of the 6 new bare-identifier /
banner needles substring-overlap any existing needle in the *other*
catalog (nearest neighbours are Cluster C `CLASS_SCHEDULER` itself
[hoisted; same value] and `PACK_SUBTASK_RESULT` [distinct identifier];
Cluster D intrinsics distinct; Cluster F/G call-site prefixes distinct).
`"_unpackCallback"` (ASYNC-only) does not substring any sync needle
and is not substring by any sync needle.

**Bumps (post-Cluster-H):**
- `EXPECTED_CATALOG_LEN` 25 → 30 (+5; CLASS_SCHEDULER stays counted).
- `EXPECTED_ASYNC_PRESENT_CATALOG_LEN` 27 → 34 (+7; 6 hoisted + 1
  async-only).
- `EXPECTED_CROSS_CATALOG_PAIRS` 33 → 39 (+6 STRUCTURAL EQUAL).

## §6 Migration touch points

All under `#[cfg(test)]` in `src/emit/mod.rs` (Layer-1 only per
`[[snapshot-delta-projection-flaw]]` const-boundary discipline).

**Group A — catalog additions.** `catalog_common` gains 6 `pub const`s
(CLASS_SCHEDULER moved from sync; CLASS_TASK, CLASS_WAITABLE,
CLASS_WAITABLE_SET, SCHEDULER_BANNER_TEXT, CALLBACK_EXIT_DECL new).
`sync_invariant_catalog` replaces its inline `pub const CLASS_SCHEDULER`
(L1118) with `pub use super::catalog_common::CLASS_SCHEDULER;`, adds
`pub use` for the 5 new hoisted names, extends `ALL` slice with the 5
new. `async_present_catalog` adds a Cluster H block: `pub use
super::catalog_common::{CLASS_SCHEDULER, CLASS_TASK, CLASS_WAITABLE,
CLASS_WAITABLE_SET, SCHEDULER_BANNER_TEXT, CALLBACK_EXIT_DECL};` +
local `pub const UNPACK_CALLBACK: &str = "_unpackCallback";` + 7 `ALL`
entries.

**Group B — witness body refactors.** Rewrite the two prelude
witnesses (§3a, §3b) to import needles via `use
{async,sync}_invariant_catalog::{…};` instead of inlining string
literals. `p3_c6c_sync_only_import_wrap_sites_unchanged` (L2778)
already uses `CLASS_SCHEDULER` — hoist is transparent.

**Group C — witness-name array extensions.** Add
`p3_scheduler_prelude_emitted_for_fixture_40_shape` to
`ASYNC_PRESENT_WITNESS_NAMES` (+1). Add
`p3_scheduler_prelude_absent_for_fixture_03_shape` to
`SYNC_INVARIANT_WITNESS_NAMES` (+1).

**Group D — cross-catalog table + reverse-maps.** Add 6 STRUCTURAL
EQUAL rows to `CROSS_CATALOG_PAIRS` (mod.rs:9164-…). Extend
`sync_named` (mod.rs:9552-…) with 5 (name, value) rows; extend
`async_named` (mod.rs:9596-…) with 7.

**Group E — `EXPECTED_*_LEN` bumps.** 25 → 30, 27 → 34, 33 → 39.

**Group F — meta-witness rule-2 enumerations.** Batch-27 (mod.rs:8872-…)
adds 5 rows; batch-28 (mod.rs:9008-…) adds 7. Batch-29 needs no rule
change (drives off `sync_named`/`async_named` from Group D).
Additive-only — no rule body loosening.

**No changes to:** `src/marshal.rs`, `src/emit/{js,transpile}.rs`, any
test fixture snapshot, any Layer-2/3 witness pattern outside `mod tests`.

## §7 Snapshot-delta projection

Per `[[snapshot-delta-projection-flaw]]` sub-lessons:

1. Const-boundary: all edits live under `#[cfg(test)]` in
   `src/emit/mod.rs`. Zero `JS_RUNTIME`, `JS_P3_WAITABLES`, or
   `JS_P3_SCHEDULER` const-body mutation.
2. Fixture reach per-const: N/A (no runtime const touched).
3. Per-file line delta: N/A (no snapshot files touched).
4. Migration-archaeology banner risk: N/A (no code deletion from a
   runtime const).
5. WAT-regen cascade risk: N/A (no WAT fixture touched).

**Expected snapshot delta: 0 files / 0 lines.** Grep-verified.
Confidence: **HIGH** (identical Layer-1 profile to batches 27-33, all
of which achieved 0/0 snapshot delta).

Acceptance: `cargo test --test snapshots` green WITHOUT `BLESS=1`.

## §8 Acceptance criteria (for the future implement arc)

1. `cargo build` green.
2. `cargo test` green. Both `p3_scheduler_prelude_*` witnesses already
   run as `#[test]` fns on main — enrollment only widens meta-witness
   coverage. **Prediction: 435 → 435** (no fresh `#[test]` fns), with a
   contingency to +2 if the arc adds meta-coverage tests for the
   Cluster H hoist. Conservative range: **435 → 435-437**.
3. `cargo test --test snapshots` green WITHOUT `BLESS=1`.
4. New Cluster H needles in `async_present_catalog` (7 additions: 6
   hoisted + 1 async-only).
5. `CLASS_SCHEDULER` hoisted to `catalog_common` per
   `[[catalog-hoist-at-birth]]`; sync-side `pub use` re-export
   preserves caller name/value.
6. `EXPECTED_CATALOG_LEN` 25 → 30;
   `EXPECTED_ASYNC_PRESENT_CATALOG_LEN` 27 → 34;
   `EXPECTED_CROSS_CATALOG_PAIRS` 33 → 39.
7. All 4 meta-witnesses (batch 27, 28, 29, 30-hoist tautology) pass
   with additive changes only.
8. Refactored prelude witnesses still pass — assertions preserved
   except the literal → constant swap.
9. Branch `refactor/async-catalog-cluster-h-scaffolding` not pushed,
   not merged to main.

## §9 Trigger assessment (batch 34 §8a.5 clarification)

Batch 34 §4c: "batch 32 §8a.5 flagged this as 'if a future async
needle mentions the class-declaration form, a new cross-catalog row
would land' — that trigger has NOT fired". Has it fired since?

Intervening commits from batch 34 merge (`acfa4ca`) → main HEAD
(`c4ab2a8`):

- Batches 35-41 — all docs / merge / TODO-cleanup / session-drift
  work; no async-catalog surface change.
- `c5953a5` runtime-guest name-keyed router: modifies `w.runtime-guest.mjs`
  fixtures which use byte-frame codec (per
  `[[snapshot-delta-projection-flaw]]` sub-lesson 2 — do NOT embed
  `JS_P3_SCHEDULER`). No scheduler-surface content added.
- `ce01a92` runtime-guest wasm rebuild — binary only, no source reach.
- Batch 42 (`7a34a33`/`79373f5`) — docs-only scout for residual 2
  fixture-scoping.
- Batch 43 (`d886091`/`c4ab2a8`) — landed
  `SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX` in Cluster F. Extends
  Cluster F triple; did NOT touch scheduler-surface scaffolding
  literals in Cluster H scope.

**Verdict: the batch 32 §8a.5 trigger for `CLASS_SCHEDULER` async-side
compound/lift has NOT fired since batch 34.** The two
`p3_scheduler_prelude_*` witnesses on main are byte-identical to what
batch 34 audited.

**Consequence.** Cluster H remains an **ELECTIVE** lift (not
fixture-forced). The implement arc is a discipline decision (bring
the two non-enrolled witnesses under meta-witness coverage; formalize
the scheduler-surface scaffolding as canonical catalog surface), not
a bug-fix. Cluster H can be sequenced against other candidate arcs
purely on discipline grounds.

## §10 Open questions

**Q1: All-in (7 needles) or incremental (top-3)?**
Recommended default: **all-in.** Batch-33 landed 3 EQUAL + 3
SYNC_IN_ASYNC in one commit; Cluster H is comparable (6 EQUAL + 1
async-only + 2 witness enrollments).

**Q2: CLASS_SCHEDULER hoist-at-birth mechanics — rename to `catalog_common`
or add async-side + `pub use`?**
Recommended: **rename (proper hoist).** Per `[[catalog-hoist-at-birth]]`:
`catalog_common` gains `pub const CLASS_SCHEDULER`; both catalogs
`pub use` under the same name. Batch-30 pattern for BRIDGE_ENDPOINT
and JS_P3_WAITABLES_TOKEN. Caller name preserved.

**Q3: `class *` needles — trailing brace or bare?**
Recommended: **stay bare.** Existing `CLASS_SCHEDULER` value is
brace-less; a semantic tightening (adding brace) risks masking
hypothetical divergence (a future comment mentioning "class Waitable"
would no longer fire the sync-absence gate). If a future arc needs
declaration-site precision, add a `CLASS_*_DECL` superstring companion
(same pattern as batch-32 F′ bare vs. batch-33 G SIG).

**Q4: `_packSubtaskResult` symmetric hoist in-arc?**
Recommended: **defer to §2a extras arc** (bounded-scope rule).
Same-arc workaround for the async-side witness rule-4 compliance: add
`pub use super::sync_invariant_catalog::PACK_SUBTASK_RESULT;` to
`async_present_catalog` locally, bumping the async catalog +1 more
(34 → 35) and adding 1 STRUCTURAL EQUAL cross-catalog row (39 → 40)
without a full `catalog_common` hoist. Full hoist waits for Cluster H′.

**Q5: Should `p3_c8_widening_lint_scheduler_snapshot_embeds_full_cascade`
be enrolled?**
Recommended: **do NOT enroll.** Its `"class Scheduler {"` is a filter
gate, not the assertion body; assertion checks cascade-fix markers
(different discipline). Enrollment would require a
`CLASS_SCHEDULER_DECL` superstring needle (intra-catalog collision) or
a filter-path rewrite — both mission-creep.

**Q6: Ordering-lock's `"_makeReadableFuture"` — catalog-mediated too?**
Recommended: **keep inline.** Not a scheduler-surface literal (belongs
in a hypothetical waitables-scaffolding cluster, out of scope).
Batch-28 rule 4 forbids inlining *catalog* needles only; this
non-catalog literal is fine. Natural extension point for a future
Cluster I ("waitables-scaffolding").

## §11 Cross-links

- **Batch 34 §9** origin escape hatch
  (`docs/design-async-phase-c-catalog-residuals-sweep.md` L256-265).
- **Batch 32 §8a.5** CLOSED-BY-DESIGN origin
  (`docs/design-async-phase-c-sync-catalog-cluster-f-prime.md` §8a).
- **Batch 33 §3, §5** hoist-at-birth precedent
  (`docs/design-async-phase-c-catalog-cluster-g-signatures.md` — the
  arc pattern this memo mirrors, EQUAL rows via `catalog_common` at
  cluster birth).
- **Batch 31** Cluster F expansion rhythm
  (`docs/design-async-phase-c-async-present-cluster-f.md` — mixed-
  cardinality witness enrollment; Cluster H mirrors at 7-needle scale).
- **Batch 42/43** most recent Cluster F expansion (residual 2 landing);
  verified NOT to have fired the batch 32 §8a.5 trigger (§9).
- Memory: `[[catalog-hoist-at-birth]]` (EQUAL-pair landing discipline);
  `[[consolidate-arc-witness-blast-radius]]` (not triggered — Cluster H
  does NOT extend the `predecessor_arcs_hold` chain);
  `[[snapshot-delta-projection-flaw]]` (§7 — 0/0 HIGH).
