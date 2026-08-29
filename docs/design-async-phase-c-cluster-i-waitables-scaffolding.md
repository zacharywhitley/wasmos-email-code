# Design — Cluster I (waitables-scaffolding) scout (batch 47)

Baseline: main at `5b7afab` (merge of batch 46 — Cluster H′ extras
elevating `PACK_SUBTASK_RESULT` to `catalog_common`, landing
`WK_WAITABLE_SET_DECL` and `EVENT_NONE_DECL`).

## §1 Goal

Scope the eventual "waitables-scaffolding" catalog cluster and its
enrollment surface: identify the endpoint-accessor helper literals
that inline in the `JS_P3_WAITABLES` prelude and its enrolled
witnesses, decide the batch-30 hoist-at-birth placement per candidate,
and pre-scan for cross-catalog substring pairs BEFORE landing (batch-45
sub-lesson from `[[catalog-hoist-at-birth]]`).

Origin: batch-44 Cluster H scout §10 Q6
(`docs/design-async-phase-c-cluster-h-scaffolding.md` L325-330):

> **Q6: Ordering-lock's `"_makeReadableFuture"` — catalog-mediated too?**
> Recommended: **keep inline.** Not a scheduler-surface literal
> (belongs in a hypothetical waitables-scaffolding cluster, out of
> scope). Batch-28 rule 4 forbids inlining *catalog* needles only;
> this non-catalog literal is fine. Natural extension point for a
> future Cluster I ("waitables-scaffolding").

The Cluster H batch-46 extras arc already exercised the pre-scan
discipline cleanly (batch 46 §4); Cluster I applies the same rhythm to
the `JS_P3_WAITABLES` prelude gate literals.

## §2 Candidate needle audit

`JS_P3_WAITABLES` is defined at `src/marshal.rs:1060-1301`
(`rg 'pub const JS_P3_' src/marshal.rs`). Candidate needles for
Cluster I (waitables-scaffolding scope — endpoint stubs + banner
only):

| # | needle                             | src/marshal.rs        | fixture 40    | fixture 03 |
|---|------------------------------------|-----------------------|---------------|------------|
| 1 | `_makeReadableFuture`              | `:1076` (JS_P3_WAITABLES) | present L656 | absent |
| 2 | `_makeWritableFuture`              | `:1079` (JS_P3_WAITABLES) | present L659 | absent |
| 3 | `_makeReadableStream`              | `:1082` (JS_P3_WAITABLES) | present L662 | absent |
| 4 | `_makeWritableStream`              | `:1085` (JS_P3_WAITABLES) | present L665 | absent |
| 5 | `Phase C P3 waitables` (banner)    | `:1061` (JS_P3_WAITABLES) | present L641 | absent |

All five appear together (single prelude gate) in every
async-surface fixture and are absent from every sync-only fixture
(`rg '_makeReadable…|_makeWritable…' tests/expected/03-string-in/w.mjs`
returns empty).

Broad-grep sweeps to bound the scope:
- `rg '_make[A-Z]' src/marshal.rs` surfaces the four §2 accessors
  plus `_makeHandleTable`, `_makeResourceTable`, `_makeSubtask`,
  `_makeScheduler`. The other four live in `JS_RUNTIME` or
  `JS_P3_SCHEDULER` (not the waitables prelude), so they belong to
  different clusters — `_makeScheduler` is already in
  `sync_invariant_catalog::MAKE_SCHEDULER`.
- `rg '_wait[A-Z]' src/marshal.rs` returns EMPTY.
- `rg '_stream[A-Z]|_future[A-Z]' src/marshal.rs` surfaces only
  `_futureTable` / `_streamTable` (JS_RUNTIME :116-117),
  OUT-OF-SCOPE — batch 17 established these unconditional
  handle-tables stay in the runtime const.

### §2a Extras (deferred / out of Cluster I)

- **`_bridgeEndpoint`** — already catalogued as
  `catalog_common::BRIDGE_ENDPOINT` (batch 30 dedup, extended by
  Cluster A of `async_present_catalog` with five compound-form
  signatures). NOT re-catalogued here.
- **Waitable-set surface** — `waitableSetNew`, `waitableSetDrop`,
  `waitableJoin` (NB not `waitableSetJoin` — verify from source),
  `waitableSetWait`, `waitableSetPoll`. All are class-Scheduler methods
  in `JS_P3_SCHEDULER` (`:2434+`), NOT in `JS_P3_WAITABLES`. Belong
  to a hypothetical future Cluster J
  ("scheduler-waitable-set-methods") if the arc rhythm continues.
  Note: `sync_invariant_catalog::INTRINSIC_WAITABLE_SET_NEW = "waitableSetNew"` already covers ONE of these.
- **Error-context payload marshaling** — `_bridgeErrorContext`,
  `_copyListOfErrorContext`, `_liftListOfErrorContext`, etc. Live in
  `JS_P3_WAITABLES` per marshal.rs L1200-1301 but scope is
  error-context-payload marshaling, not waitables scaffolding. Would
  form a Cluster K ("error-context-payload-helpers") if promoted.
- **`_p3` shape sentinels** — `"readable-future"`, `"writable-future"`,
  `"readable-stream"`, `"writable-stream"` (inside the accessor
  bodies, marshal.rs L1077-1086). Function-body strings, not
  identifiers; enrollment-motivation would require a witness asserting
  the discriminant field. None exists on baseline. Elective — do not
  add speculatively.

## §3 Witness enrollment candidates

Witnesses that currently inline any §2 needle
(`rg '_make[RW][a-z]*(?:Future|Stream)' src/emit/mod.rs`):

**A. `p3_waitables_prelude_emitted_for_fixture_40_shape`**
(`src/emit/mod.rs:1948-1976`) — ALREADY enrolled in
`ASYNC_PRESENT_WITNESS_NAMES` (L1550). Inlines
`"_makeReadableFuture"`, `"_makeWritableFuture"` (L1965) plus the
banner superstring `"Phase C P3 waitables (Option A split"` (L1973).
Rule-4-legal today (none is a catalog needle); landing Cluster I
forces the swap-for-constant refactor.

**B. `p3_waitables_prelude_absent_for_fixture_03_shape`**
(`src/emit/mod.rs:1978-2006`) — NOT enrolled in
`SYNC_INVARIANT_WITNESS_NAMES` (verified L1314-1325). Inlines six
needles as an absence array: the four §2 `_make*` accessors, the
banner `"Phase C P3 waitables"`, and the pre-existing catalog
needle `"_bridgeEndpoint"`. Enrolling makes rule 4 fire on ALL six;
Cluster I lands the five new + lifts `_bridgeEndpoint` to
`sync_invariant_catalog::BRIDGE_ENDPOINT`.

**C. `p3_scheduler_prelude_emitted_for_fixture_40_shape`**
(`src/emit/mod.rs:2017-2082`) — ALREADY enrolled in
`ASYNC_PRESENT_WITNESS_NAMES` (L1587). Inlines
`"_makeReadableFuture"` as the ordering-lock anchor
(`js.find("_makeReadableFuture")`, L2075) — the batch-44 §10 Q6
"keep inline" exception. Cluster I retires that exception by
sourcing the anchor from `async_present_catalog::MAKE_READABLE_FUTURE`.
The Q6 comment banner (L2073-2074) retires at the same site.

**D. Snapshot-contains snippets** (`src/emit/mod.rs:7852`, `:8002` —
`p3_c8_stacking_{a,b}_record_*_prelude_shape`). Inline the
declaration superstring `"function _makeReadableFuture(handle, elemLift)"`
(38 chars). Rule 4 matches exact strings only, so the superstring
does NOT trigger; both witnesses are unenrolled anyway. Q3 defers a
`_DECL` companion.

## §4 Cluster shape decision

- **All-in vs incremental**: **all-in.** Batch-44 seed
  (`_makeReadableFuture` alone) is a false economy — witnesses B
  and D also assert the sibling `_makeWritableFuture` /
  `_makeReadableStream` / `_makeWritableStream`; landing just one
  leaves rule-4 half-compliant and dooms a follow-up mechanical arc.
- **Naming pattern**: bare identifier form per batch-33 Cluster G /
  batch-45 Cluster H precedent. Proposed constants (all destined
  for `catalog_common` per §5):
  - `MAKE_READABLE_FUTURE = "_makeReadableFuture"`
  - `MAKE_WRITABLE_FUTURE = "_makeWritableFuture"`
  - `MAKE_READABLE_STREAM = "_makeReadableStream"`
  - `MAKE_WRITABLE_STREAM = "_makeWritableStream"`
  - `WAITABLES_BANNER_TEXT = "Phase C P3 waitables"` (short form,
    parallel to `SCHEDULER_BANNER_TEXT = "Phase C P3 scheduler"`
    from batch 45 — see Q1 for banner-form disposition)

## §5 Cross-catalog implications

### EQUAL / SYNC⊂ASYNC / ASYNC-only per candidate

Every §2 needle has SYMMETRIC absence/presence coverage after the
§3 witness enrollment fold-in:

| needle                  | sync-absent asserted?     | async-present asserted? | relation |
|-------------------------|---------------------------|-------------------------|----------|
| `MAKE_READABLE_FUTURE`  | yes (witness B, once enrolled) | yes (witness A + snapshot D) | **EQUAL** |
| `MAKE_WRITABLE_FUTURE`  | yes (witness B, once enrolled) | yes (witness A)         | **EQUAL** |
| `MAKE_READABLE_STREAM`  | yes (witness B, once enrolled) | needs adding to witness A (see Q4) | **EQUAL** (post-Q4) |
| `MAKE_WRITABLE_STREAM`  | yes (witness B, once enrolled) | needs adding to witness A (see Q4) | **EQUAL** (post-Q4) |
| `WAITABLES_BANNER_TEXT` | yes (witness B, once enrolled) | yes (witness A superstring) | **EQUAL** |

All five candidates land in `catalog_common` per the hoist-at-birth
rule; both `sync_invariant_catalog` and `async_present_catalog`
`pub use` from there. Each yields one STRUCTURAL EQUAL row by
re-export identity.

### Batch-45 sub-lesson pre-scan

Apply the `A.contains(B)` / `B.contains(A)` intra-cluster substring
check per `[[catalog-hoist-at-birth]]` sub-lesson (batch 45
undercounted; batch 46 applied cleanly).

**Intra-cluster (5 new × 5 new = 10 unordered pairs):** the four
`_make*` accessors share the 5-char `_make` prefix and either the
`Future` or `Stream` 6-char suffix, but no side is a proper
substring of another (each spells `_makeReadable*` / `_makeWritable*`
+ a distinct 6-char tail). `WAITABLES_BANNER_TEXT` shares no
substring with any `_make*` accessor. **All 10 pairs: 0 rows.**

New-needle × EXISTING-catalog scan (cross-cluster): scanned each of
the 5 new needles against every constant in the current 31-entry
sync catalog and 37-entry async catalog (batch-46-post state).

- `_makeReadableFuture` / `_makeWritableFuture` /
  `_makeReadableStream` / `_makeWritableStream`: no existing needle
  contains any of these, and none is a substring of any existing
  needle. The `_make` prefix appears in the sync-side
  `MAKE_SCHEDULER = "_makeScheduler"`; `_makeScheduler` ⊄
  `_makeReadableFuture` (different 6-char suffix) and vice versa —
  no substring relation.
- `Phase C P3 waitables`: distinct from
  `SCHEDULER_BANNER_TEXT = "Phase C P3 scheduler"` — same 11-char
  prefix `"Phase C P3 "` but neither is a substring of the other.

**Net cross-cat delta: +5.** `EXPECTED_CROSS_CATALOG_PAIRS` 43 → 48
(all EQUAL by re-export identity, mechanically identical to the six
Cluster H rows and the one Cluster H′ row for `WK_WAITABLE_SET_DECL`).

## §6 Migration touch points

All edits under `#[cfg(test)]` in `src/emit/mod.rs` (Layer-1 only per
`[[snapshot-delta-projection-flaw]]` const-boundary discipline).

**Group A — `catalog_common` additions (five `pub const`)**:
- `MAKE_READABLE_FUTURE`, `MAKE_WRITABLE_FUTURE`,
  `MAKE_READABLE_STREAM`, `MAKE_WRITABLE_STREAM`,
  `WAITABLES_BANNER_TEXT`.

**Group B — witness body refactors**:
- Witness A (`p3_waitables_prelude_emitted_for_fixture_40_shape`):
  swap inline `_makeReadableFuture` / `_makeWritableFuture` /
  banner for the three constants; extend the assertion list to
  include `MAKE_READABLE_STREAM` / `MAKE_WRITABLE_STREAM` (per Q4).
- Witness B (`p3_waitables_prelude_absent_for_fixture_03_shape`):
  swap the four `_make*` inlines plus banner for the five
  constants; also swap the pre-existing `_bridgeEndpoint` inline
  for `sync_invariant_catalog::BRIDGE_ENDPOINT`.
- Witness C (`p3_scheduler_prelude_emitted_for_fixture_40_shape`):
  swap `js.find("_makeReadableFuture")` ordering-lock anchor for
  `js.find(MAKE_READABLE_FUTURE)`; retire the batch-44 Q6 comment
  banner (L2073-2074) as "Cluster I landed".

**Group C — `SYNC_INVARIANT_WITNESS_NAMES` extension**:
- Append `"p3_waitables_prelude_absent_for_fixture_03_shape"`
  (previously unenrolled). No async-side additions —
  `p3_waitables_prelude_emitted_for_fixture_40_shape` is already
  enrolled.

**Group D — `CROSS_CATALOG_PAIRS` + reverse-map extensions**:
- Add 5 EQUAL rows to `CROSS_CATALOG_PAIRS` (§5 table).
- Extend `sync_named` slice (+5).
- Extend `async_named` slice (+5).

**Group E — `EXPECTED_*_LEN` constant bumps**:
- `EXPECTED_CATALOG_LEN` 31 → 36 (+5).
- `EXPECTED_ASYNC_PRESENT_CATALOG_LEN` 37 → 42 (+5).
- `EXPECTED_CROSS_CATALOG_PAIRS` 43 → 48 (+5).

## §7 Snapshot-delta projection

Per `[[snapshot-delta-projection-flaw]]` sub-lessons:

1. Const-boundary: all edits under `#[cfg(test)]` in
   `src/emit/mod.rs`. Zero `JS_RUNTIME`, `JS_P3_WAITABLES`, or
   `JS_P3_SCHEDULER` const-body mutation.
2. Fixture reach per-const: N/A (no runtime const touched).
3. Per-file line delta: N/A (no snapshot files touched).
4. Migration-archaeology banner risk: N/A (no code deletion from a
   runtime const).
5. WAT-regen cascade risk: N/A (no WAT fixture touched).

**Expected snapshot delta: 0 files / 0 lines.** Identical Layer-1
profile to batches 27, 33, 45, 46. Confidence: **HIGH**.

Acceptance: `cargo test --test snapshots` green WITHOUT `BLESS=1`.

## §8 Acceptance criteria (for the future implement arc)

1. `cargo build` clean.
2. `cargo test` green. **Test count prediction: 435 → 435**
   (unchanged; the arc adds five `pub const` + one witness
   enrollment + witness-body swaps + cross-cat table rows — no new
   `#[test]` fns). Enrollment of witness B does NOT add a test; it
   only extends the meta-witness scan array.
3. `cargo test --test snapshots` green WITHOUT `BLESS=1` (0 files
   changed, per §7).
4. `catalog_common` grows 13 → 18 (+5).
5. `EXPECTED_CATALOG_LEN` 31 → 36, `EXPECTED_ASYNC_PRESENT_CATALOG_LEN`
   37 → 42, `EXPECTED_CROSS_CATALOG_PAIRS` 43 → 48.
6. All 4 meta-witnesses (batches 27, 28, 29, 30-hoist tautology)
   pass with additive-only changes. Rule 4 now enforces that all
   `_make*` accessor references in the three enrolled prelude
   witnesses flow through catalog constants (previously exempted
   because they were not catalog needles or because witness B was
   unenrolled).
7. Batch-44 Q6 exception retired: no comment in
   `p3_scheduler_prelude_emitted_for_fixture_40_shape` mentions
   "keep inline per batch-44 scout Q6".
8. Branch `refactor/cluster-i-waitables-scaffolding` not pushed,
   not merged to main.

## §9 Trigger assessment

Cluster I is **ELECTIVE** — no fixture or witness added since batch
46 forces its landing. Witness B has stayed unenrolled for many
arcs without triggering a canonical-drift failure, and witnesses A
and C tolerated inline literals under the batch-44 Q6 exemption.
Grep-verified: the three inline-`_makeReadableFuture` call sites
match the batch-44 audit exactly (no drift; no new baseline pressure).
Precedent (Clusters G / H / H′) all landed elective from documented
scout memos. Cluster I is the natural closure of the batch-44 Q6
defer and the batch-46 §5 "no changes to `_makeReadableFuture`
ordering-lock (Q6 — Cluster I)" carve-out.

## §10 Open questions

**Q1: Banner form — short vs full-length superstring?**
Witness A currently asserts `"Phase C P3 waitables (Option A split"`
(39 chars); witness B asserts the shorter `"Phase C P3 waitables"`
(20 chars). Recommended: **short form only** (parallel to batch 45's
`SCHEDULER_BANNER_TEXT = "Phase C P3 scheduler"`); witness A drops
the tail suffix. Alternative (reject): two constants — costs one
intra-cluster SYNC⊂ASYNC + AsyncInSync pair (+2 cross-cat rows) for
drift-detection precision no witness has ever needed.

**Q2: In-arc `_bridgeEndpoint` inline cleanup in witness B?**
Recommended: **yes.** Witness B's pre-existing `"_bridgeEndpoint"`
inline (L1998) becomes rule-4-forbidden the moment witness B enters
`SYNC_INVARIANT_WITNESS_NAMES`. The swap to
`sync_invariant_catalog::BRIDGE_ENDPOINT` is mechanical; skipping it
forces a same-arc emergency follow-up.

**Q3: `MAKE_READABLE_FUTURE_DECL` companion for stacking witnesses D
(L7852/L8002)?** Recommended: **defer.** Both are unenrolled — rule
4 does not fire. Adds a needle outside the enforcement perimeter for
questionable payoff. Revisit only if a future arc enrolls the
stacking witnesses.

**Q4: Extend witness A's assertion list to cover the two
`_make*Stream` accessors?** Recommended: **yes.** Witness A today
asserts only the two `Future` accessors; the sync witness B asserts
all four; marshal.rs defines all four. Two extra `js.contains` lines
lock the symmetry.

**Q5: All-in landing or incremental?** Recommended: **all-in.** Same
reasoning as batch-45 Cluster H Q1: an incremental
`_makeReadableFuture`-only split leaves rule-4 half-compliant in
witness B (four `_make*` inlines) and forces the siblings in a
mandatory follow-up.

**Q6: Enrol witness B in the same commit as needle additions?**
Recommended: **yes.** Landing needles without enrolling B leaves the
sync-side rule-4 discipline unclaimed; enrollment closes the loop —
same shape as batch 45's simultaneous
`p3_scheduler_prelude_absent_for_fixture_03_shape` enrollment.

## §11 Cross-links

- **Batch 44 §10 Q6** origin
  (`docs/design-async-phase-c-cluster-h-scaffolding.md` L325-330).
- **Batch 45 landing** (merge `299024b`) — Cluster H precedent:
  6 EQUAL hoists + 1 async-only + 2 witness enrollments.
- **Batch 46 landing**
  (`docs/design-async-phase-c-cluster-h-prime-extras.md`) — Cluster
  H′ extras arc with successful pre-scan discipline; this scout
  mirrors §§2-7 of that memo at the waitables-prelude scope.
- **Batch 27 / 28 / 30** — origins of `sync_invariant_catalog`,
  `async_present_catalog`, and the `catalog_common` dedup pattern.
- Memory: `[[catalog-hoist-at-birth]]` (EQUAL landing + batch-45
  intra-cluster substring pre-scan applied in §5);
  `[[consolidate-arc-witness-blast-radius]]` (NOT triggered — no
  `predecessor_arcs_hold` chain extension);
  `[[snapshot-delta-projection-flaw]]` (§7 — 0/0 HIGH via
  const-boundary discipline; no runtime const mutation).
