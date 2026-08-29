# Session close-out — batches 41-58

**Baseline**: `main` at `b8c14ed` (merge of batch 58 — nektos/act
integration + private-repo-gated GitHub Actions). Verified via
`git log -1 --oneline` on branch entry. A post-scope runtime-guest
loader fix (`4b1d299 fix(runtime-guest-loader): coerce guest pointers
to u32 before TypedArray ops`) landed on `main` above the batch-58
merge but is out of scope for this memo.

## §0 Provenance

This memo is the sibling to `docs/session-close-out-batches-20-40.md`
(merge `89e9834`, batch 41). Batch 41 is the pause bookend of the
first half of the session and, by virtue of its §8 remaining-follow-up
list, is the transition point into the second half — every batch after
41 is an extension or follow-up rooted in that audit's outstanding
work. Extending the batch-41 doc in place would blur its own closure
semantic (its §12-equivalent formal-acceptance narrative for Tasks #5
and #6 already landed at batches 36 + 38 and stands as its own
chapter). This memo therefore lands as a sibling document rather than
an in-place extension, and is meta-only — no source, fixture,
snapshot, or CI-config edits — landing as a single commit.

## §1 Executive summary

**Session scope.** 17 batches (42-58 inclusive), roughly two calendar
weeks continuing directly from batch 41 (`6ef258b docs(session): close-
out doc for batches 20-40`, merge `89e9834`, 2026-08-27). All 17
batches were extensions or follow-ups from the batch-41 §8 remaining-
work list plus one new user directive (CoreType canon-option capture,
batch 57) plus one repo-first CI bootstrap (batch 58).

**Terminal state.**

- Every batch-41 §8 follow-up either landed or was formally documented
  as deferred with a concrete gating trigger:
  - Residual 2 (`errorContextFromValue` async-side lift) — LANDED at
    batch 43.
  - Cluster H scheduler-surface scaffolding — LANDED at batch 45
    (plus Cluster H' extras at batch 46).
  - `CoreType` / `Gc` canon-option consumer (`src/emit/transpile.rs`) —
    scope memo at batch 49, `CoreType` capture LANDED at batch 57
    (user directive override), `Gc` explicitly deferred as multi-batch
    parallel-ABI arc.
  - PR-6 cross-browser Playwright matrix — no landing; still doable-
    now, opt-in, gated on user greenlight.
  - `wasmos-browser` WIP — still user-decision scope; no repo change.
- 4 catalog clusters landed in the second half (H at batch 45, I at
  batch 48, J at batch 52, K at batch 53, N at batch 55) plus 1
  elective extras arc (H' at batch 46) plus 1 optional Cluster K
  witness-enrollment cleanup (batch 56).
- Meta-witness catalog frontier substantially exhausted at close: 22
  `catalog_common` constants, 52 `sync_invariant_catalog::ALL` needles
  (including `catalog_common` re-exports), 61 `async_present_catalog
  ::ALL` needles (including `catalog_common` re-exports), 71
  `CROSS_CATALOG_PAIRS` rows.
- Repo's **first `.github/` directory and first CI workflow ever**
  landed at batch 58 (private-repo-gated so no billed Actions minutes
  are consumed pre-flip).
- CoreType canon-option consumer captured at batch 57 (forward
  preparation, no downstream reader today — `#[allow(dead_code)]` on
  the new field, tension documented in commit body).
- Test suite: **436 passed / 0 failed / 0 ignored**, up from the
  batch-41-baseline 434 by exactly two new witnesses:
  batch 43 (`p3_c5b_import_wrapper_uses_scheduler_error_context_bridge`,
  434→435) and batch 57 (`p3_c_batch57_read_canon_options_captures_
  core_type_arm`, 435→436). No other batch added a `#[test]` function;
  witness enrollments widened meta-witness coverage without introducing
  new test items.
- Zero source regressions across all 17 batches; every merge landed
  clean and green.

**One-sentence recommendation for the next session.** With Cluster N
closing the last known async-catalog frontier and every batch-41 §8
follow-up either landed or gated on external triggers (PR-6 cloud
runner, `Gc`-emitting fixture, `wasmos-browser` user commit), the
next session should pick from §8 of this memo — most cheaply, either
flipping fmt/clippy `continue-on-error: true` to hard-fail after the
first green public-repo CI run (batch 58 follow-up 4), or opening a
fresh parent task (Phase D or a new codegen target).

## §2 Batch-by-batch inventory

Every batch's terminal merge on `main`. Snapshot delta is the fixture-
snapshot column (`.mjs` files under `tests/expected/`); "0" means the
batch landed with zero rebless. Test count is the running full-suite
total at close of the batch.

| Batch | Theme                                                                     | Merge SHA  | Snapshot delta | Test count | Key artifact                                                                                             |
|-------|---------------------------------------------------------------------------|------------|----------------|------------|----------------------------------------------------------------------------------------------------------|
| 42    | residual 2 fixture-scoping scout — `errorContextFromValue` fixture-authorable | `79373f5` | 0              | 434        | `docs/design-async-phase-c-residual-2-fixture-scoping.md`                                                |
| 43    | async_present_catalog Cluster F ext — error-context bridge needle + witness | `c4ab2a8` | 0              | 435        | `SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX` + `p3_c5b_import_wrapper_uses_scheduler_error_context_bridge` |
| 44    | Cluster H scheduler-surface scaffolding scout                             | `6d6153f`  | 0              | 435        | `docs/design-async-phase-c-cluster-h-scaffolding.md`                                                     |
| 45    | Cluster H landing — 6 EQUAL catalog_common hoists + 1 async-only + 2 witness enrollments | `299024b` | 0              | 435        | `catalog_common::{CLASS_SCHEDULER, CLASS_TASK, CLASS_WAITABLE, CLASS_WAITABLE_SET, SCHEDULER_BANNER_TEXT, CALLBACK_EXIT_DECL}` |
| 46    | Cluster H' extras + `PACK_SUBTASK_RESULT` full hoist                      | `5b7afab`  | 0              | 435        | `catalog_common::{WK_WAITABLE_SET_DECL, PACK_SUBTASK_RESULT}` + `EVENT_NONE_DECL` async-only             |
| 47    | Cluster I waitables-scaffolding scout — 5 candidates, all EQUAL           | `c0b3c4a`  | 0              | 435        | `docs/design-async-phase-c-cluster-i-waitables-scaffolding.md`                                           |
| 48    | Cluster I landing — 5 EQUAL catalog_common hoists + witness enrollments   | `49adf0e`  | 0              | 435        | `catalog_common::{MAKE_READABLE_FUTURE, MAKE_WRITABLE_FUTURE, MAKE_READABLE_STREAM, MAKE_WRITABLE_STREAM, WAITABLES_BANNER_TEXT}` |
| 49    | CoreType/Gc canon-option consumer scope scout — STILL OPEN with triggers  | `aec49a6`  | 0              | 435        | `docs/design-async-phase-c-coretype-gc-canon-option-scope.md`                                            |
| 50    | Cluster J waitable-set methods surface scout                              | `ebcb915`  | 0              | 435        | `docs/design-async-phase-c-cluster-j-waitable-set-methods.md`                                            |
| 51    | Cluster K error-context payload helpers scout — 3 accepted, 4 rejected    | `62edda7`  | 0              | 435        | `docs/design-async-phase-c-cluster-k-error-context-payload.md`                                           |
| 52    | Cluster J landing — 4 bare + 5 SIG + 5 SYNC⊂ASYNC (Shape A, unenrolled)   | `8e625e1`  | 0              | 435        | 4 bare in `sync_invariant_catalog` Cluster D + 5 SIG in `async_present_catalog` Cluster J                |
| 53    | Cluster K landing — 3 EQUAL catalog_common hoists + witnesses B+E enrolled | `9b21e41` | 0              | 435        | `catalog_common::{BRIDGE_ERROR_CONTEXT, COPY_LIST_OF_ERROR_CONTEXT, LIFT_LIST_OF_ERROR_CONTEXT}`         |
| 54    | Cluster N C6b sibling intrinsics scout — 11 needles, Shape B' + taskReturn retro-hoist | `e16166f` | 0              | 435        | `docs/design-async-phase-c-cluster-n-c6b-intrinsics.md`                                                  |
| 55    | Cluster N landing — 11 sibling C6b intrinsics + `INTRINSIC_TASK_RETURN_SIG` retro-hoist | `cf69fc7` | 0              | 435        | 11 SIG in `async_present_catalog` Cluster N + retro-hoist to `catalog_common`                            |
| 56    | Cluster K witnesses C+D enrollment (batch 51 §3 optional close)           | `9297e84`  | 0              | 435        | `p3_c6h_bridge_error_context_prelude_bumps_refcount` + `p3_c8_runtime_fixup_10_marshal_has_lift_loec_helper` enrolled |
| 57    | CoreType canon-option capture — `CanonOptions.core_type` forward preparation | `4ee0d20` | 0              | 436        | `src/emit/transpile.rs` `CanonOptions.core_type` + `p3_c_batch57_read_canon_options_captures_core_type_arm` witness |
| 58    | nektos/act + private-repo-gated GitHub Actions — first `.github/` + first CI ever | `b8c14ed` | 0              | 436        | `.github/workflows/ci.yml` (3 jobs) + `.actrc` + `docs/local-ci.md`                                      |

**No batch is marked UNKNOWN.** Every batch in the 42-58 window has a
resolvable merge commit on `main` with a matching design or refactor
artifact enumerated above. All theme lines were reconciled against the
merge-commit bodies (`git log --format=%b`).

## §3 Landings by theme

The 17 batches group into six sub-arcs plus the two out-of-cluster
one-offs (batches 57 + 58).

**§3.1 Residual 2 closure (batches 42-43).** The final batch-32 §8
residual — `errorContextFromValue` async-side call-site lift — was
still deferred at batch 41 pending "does a fixture surface the
dispatch call site?" Batch 42 was a bounded scout memo (382 lines) that
answered YES: the dispatch is live at `src/emit/js.rs:1938` inside
`lower_flat_scalar_return`'s `Type::ErrorContext` arm, gated on
`ctx.async_surface_seen`, byte-for-byte symmetric with the Future /
Stream sibling arms already covered. Verdict: FIXTURE-AUTHORABLE.
Batch 43 implemented via the batch-31 precedent (Path A synthetic-WIT
witness): one new `SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX` needle
in `async_present_catalog` Cluster F + one new witness enrolled + one
`SYNC_IN_ASYNC` cross-catalog row. This closes the final catalog-
frontier item from the batch-32 residuals list.

**§3.2 Cluster H scaffolding (batches 44-45).** The largest single-
cluster addition of the second half — scheduler-surface scaffolding
literals earning byte-identical EQUAL relations across both catalogs.
Batch 44 was the scout memo enumerating six needles (bare `class
Scheduler` / `class Task` / `class Waitable` / `class WaitableSet` +
`Phase C P3 scheduler` banner + `const CALLBACK_EXIT` decl) plus one
async-only extra (`UNPACK_CALLBACK`). Batch 45 landed all-in per Q1
scout default: 6 EQUAL hoists to `catalog_common` (including
`CLASS_SCHEDULER` retro-hoist from batch-27 Cluster C — mechanically
identical to batch-30's `_bridgeEndpoint` and `JS_P3_WAITABLES` retro-
hoists), 1 async-only needle (`UNPACK_CALLBACK`), and 2 witness
enrollments. `catalog_common` grew 5 → 11; `EXPECTED_CROSS_CATALOG_
PAIRS` grew 33 → 42 (+9: 6 STRUCTURAL EQUAL rows via `catalog_common`
re-export identity + 2 rows for the `CLASS_WAITABLE` ⊂
`CLASS_WAITABLE_SET` intra-cluster substring pair discovered by rule-3
full-scan + 1 EQUAL from the Q4-workaround `PACK_SUBTASK_RESULT`
async-side re-export). **This was the arc that surfaced the
`[[catalog-hoist-at-birth]]` scout-undercounting sub-lesson** — see §4.

**§3.3 Cluster H' extras (batch 46).** Combined scout+implement per
batch-31 rhythm. Closed the three extras deferred from batch 44 scout
§2a. `EVENT_NONE_DECL` (async-only) landed directly in
`async_present_catalog`; `WK_WAITABLE_SET_DECL` (EQUAL) hoisted to
`catalog_common`; and `PACK_SUBTASK_RESULT` graduated from the
batch-45 Q4 workaround (`pub use super::sync_invariant_catalog::…`)
to a proper `catalog_common` symbol re-exported from both catalogs.
This retired the last "async-catalog pub-use-workaround" wart from
batch 45.

**§3.4 Cluster I waitables-scaffolding (batches 47-48).** Batch 47
scouted 5 EQUAL candidates (four `_make{Readable,Writable}{Future,
Stream}` accessor stubs + one `WAITABLES_BANNER_TEXT`) plus retired
the batch-44 Q6 keep-inline exception. Batch 48 landed all-in per Q5
scout default: 5 EQUAL hoists to `catalog_common`, both catalogs
extended, 5 STRUCTURAL EQUAL cross-catalog rows via re-export
identity. Followed the batch-45 Cluster H recipe verbatim; the
`[[catalog-hoist-at-birth]]` batch-45 sub-lesson pre-scan validated
here (5-char accessor prefixes distinct — 0 intra-cluster substring
surprises).

**§3.5 Parallel Cluster J + K scouts (batches 50-51).** The
session's first parallel-arc launch — both scouts were read-only,
targeted independent surfaces, and were dispatched simultaneously.
Batch 50 scouted Cluster J (5 waitable-set method surface needles: 4
bare + 5 SIG dual for the pending Cluster N precedent); batch 51
scouted Cluster K (7 error-context payload helper candidates from
which 3 were accepted and 4 rejected as pre-existing JS_RUNTIME
identity or non-cluster-scope). Both scouts merged cleanly with no
conflict, validating parallel-scout dispatch for read-only work.
Batch 49 (CoreType/Gc scope) had preceded these two as a solo scout.

**§3.6 Cluster J waitable-set methods (batch 52).** Landed the 5
scout defaults verbatim: 4 new bare needles (`waitableSetNew` /
`waitableSetDrop` / `waitableSetWait` / `waitableSetPoll`) in sync
Cluster D + 5 new SIG needles in async Cluster J + 5 SYNC⊂ASYNC
cross-catalog rows. Shape A (scoped) — no async-witness enrollment
this arc; the SIG values serve as drift-anchors while their owning
witness (A) stayed unenrolled per Q6 (enrollment blast-radius would
force cataloging the 11 sibling C6b bare intrinsics simultaneously,
i.e. Shape B, which was deferred to Cluster N).

**§3.7 Cluster K error-context payload (batch 53).** Landed the 3
scout-accepted helpers as EQUAL `catalog_common` hoists per §10 Q1-Q6
verbatim: `_bridgeErrorContext` + `_copyListOfErrorContext` +
`_liftListOfErrorContext`. Q4 enrolled minimum witnesses B (factory-
output) + E (LOEC deserialize replacement), deferring C + D to a
follow-up (which then landed at batch 56 per §3.10). Extended
`p3_waitables_prelude_absent_for_fixture_03_shape` (Cluster I sync
witness) rather than splitting into a new dedicated absence witness.

**§3.8 Cluster N C6b sibling intrinsics (batches 54-55).** Shape B'
all-in with `INTRINSIC_TASK_RETURN_SIG` retro-hoist — the largest
single-arc catalog delta of the second half. 11 new SIG needles in
async Cluster N (the sibling C6b intrinsic method inlines from
`src/marshal.rs` `JS_P3_SCHEDULER`) + 8 new bare in sync Cluster D +
1 `catalog_common` retro-hoist normalizing the batch-27
`INTRINSIC_TASK_RETURN` naming anomaly. The retro-hoist re-shaped the
sync-side `INTRINSIC_TASK_RETURN` to bare `"taskReturn"` while
promoting the SIG-shaped value to `catalog_common::INTRINSIC_TASK_
RETURN_SIG`. **First arc requiring the Group A-H ordering discipline**
to avoid re-export + `pub const` collision during the retro-hoist —
see §5 and the batch-55 memory sub-lesson in §4. `EXPECTED_CROSS_
CATALOG_PAIRS` grew 56 → 71 (+15: 11 self-pairs bare⊂SIG + 1 extra
intra-cluster `taskCancel` ⊂ `subtaskCancel(handle,async_)` SIG + 2
cross-cluster `taskReturn` ⊂ `LOOKUP_TASK_RETURN_DISPATCH_{TEMPLATE,
IDX0}` + 1 EQUAL for the `taskReturn` SIG retro-hoist identity).

**§3.9 Cluster K C+D optional enrollments (batch 56).** Closed the
batch-53 §Q4 asymmetric non-enrollment defer. Enrolled witnesses C
(`p3_c6h_bridge_error_context_prelude_bumps_refcount`, snapshot-body
angle for `BRIDGE_ERROR_CONTEXT` on fixture 49) and D (`p3_c8_
runtime_fixup_10_marshal_has_lift_loec_helper`, runtime-const-shape
angle for `LIFT_LIST_OF_ERROR_CONTEXT` on `JS_P3_WAITABLES`) into
`ASYNC_PRESENT_WITNESS_NAMES`. Batch-26 frozen-string witnesses (F +
G in scout §3) remained CARVED-OUT per Q1 (byte-identity discipline
distinct from cross-catalog symmetry).

**§3.10 CoreType canon-option consumer (batch 57).** Forward-
preparation capture — user directive override of batch 49's
recommendation AGAINST implement-without-trigger. Added
`core_type: Option<u32>` to `CanonOptions` with explicit
`#[allow(dead_code)]` field-level marker (redundant with the struct-
level attribute but retained per user directive as a local marker of
forward-preparation intent). Split the fused `CanonicalOption::
CoreType(_) | CanonicalOption::Gc => {}` arm at `src/emit/
transpile.rs:3389`: `CoreType(type_idx)` now writes to `co.core_type`;
`Gc` gets its own arm with an explicit "no consumer today" comment.
The Layer-1 witness `p3_c_batch57_read_canon_options_captures_core_
type_arm` locks the capture arm shape and the `Gc` arm's rationale
comment. `Gc` remains its own multi-batch arc per batch-49 scope memo
§5. C6b tension (adding struct field capacity without a downstream
reader) explicitly acknowledged in the commit body.

**§3.11 CI infrastructure (batch 58).** Repo's first `.github/`
directory and first CI workflow ever. 3 jobs (test, fmt, clippy) on
`ubuntu-latest`, Rust 1.97 pinned per `rust-toolchain.toml`, Node 22
for round-trip drivers. Every job carries `if: ${{ !github.event.
repository.private }}` so no billed Actions minutes are consumed
pre-flip. `.actrc` gives repo-default local runner (catthehacker
image, `linux/amd64` for Apple Silicon Rosetta / QEMU compatibility).
`docs/local-ci.md` covers install, invocation, visibility-gate
rationale, act-vs-real-GitHub behavior gaps, and post-public-flip
checklist. Gate verified via `act -n` dry-run: private-repo event
payload → 0 jobs execute (skipped pre-plan); public-repo event
payload → 3 jobs execute; default (no explicit event, act's mocked
github context) → 3 jobs execute. fmt + clippy jobs use `continue-on-
error: true` on first CI enablement — flip to hard-fail after first
passing public-repo run (see §8 follow-up 4).

## §4 Memory files — 3 new sub-lessons validated this half

No new memory files were authored during batches 42-58. The
`[[catalog-hoist-at-birth]]` memory (originated batch 33, distilled
from the batch-30 precedent) was **extended with three progressively-
tightened sub-lessons** rooted in surprises surfaced by this half's
catalog work.

**§4.1 Batch 45 sub-lesson — undercounting via intra-cluster
substring.** The batch-44 scout §5 undercounted the `EXPECTED_CROSS_
CATALOG_PAIRS` bump for Cluster H by 2. The scout flagged the intra-
cluster `CLASS_WAITABLE` ⊂ `CLASS_WAITABLE_SET` substring relation as
"tolerated" but did not carry the analysis through to the cross-
catalog full-scan implication. When both needles landed as EQUAL
`catalog_common` hoists in batch 45, the batch-29 rule-3 full-scan
mechanically detected the substring relation cross-catalog in BOTH
directions (+2 rows per intra-cluster overlap: one SYNC_IN_ASYNC + one
ASYNC_IN_SYNC). Scout projection was +6 or +7; actual landing was +9.
**Memory rule extension:** "at scout time, for every pair of new
needles being lifted to `catalog_common`, check `A.contains(B)` AND
`B.contains(A)`; each substring hit surfaces as an ADDITIONAL cross-
catalog row." The rule applies specifically when the cluster naming
pattern uses shared prefix or superset/subset words (`class X` +
`class XSet`, `Foo` + `FooToken`, etc.).

**§4.2 Batch 46/47/48/51/52/53 revalidation.** Every subsequent
cluster arc pre-scanned per the batch-45 rule:
- Batch 46 Cluster H' extras: `WK_WAITABLE_SET_DECL` and
  `PACK_SUBTASK_RESULT` — 0 intra-cluster substring pairs; pre-scan
  correctly projected +1 EQUAL row.
- Batch 47 Cluster I scout: 5 accessor needles pre-scanned; 5-char
  `_make{Readable,Writable}{Future,Stream}` prefixes distinct — 0
  intra-cluster substring surprises. Batch 48 landing matched
  projection exactly.
- Batch 51 Cluster K scout: 3 payload helper needles pre-scanned;
  5-char `_bridge` / `_copy` / `_lift` prefixes distinct even with
  shared `ListOfErrorContext` suffix — 0 intra-cluster substring
  surprises. Batch 53 landing matched projection exactly.
- Batch 52 Cluster J: mixed bare + SIG needles, but SYNC⊂ASYNC pairs
  by design; pre-scan correctly projected 5 rows.

**§4.3 Batch 55 sub-lesson — retro-hoist rename gotcha.** The
Cluster N Q4 normalization renamed the sync-side `INTRINSIC_TASK_
RETURN` value from `"taskReturn(...values)"` to bare `"taskReturn"`.
When a Q4 rename shortens a needle to a common English-adjacent
identifier, in-body comments that embed the new bare value inside
double-quotes (even nested inside backticks like `` `"taskReturn"` ``)
will fire rule-4 (the meta-witness that asserts every literal appears
somewhere in `ASYNC_PRESENT_WITNESS_NAMES`). Landed only because the
Group A-H sequencing (see §5) hoisted the SIG variant to
`catalog_common` BEFORE the sync-side rename — reversing the order
would have surfaced a rule-4 failure mid-arc. **Memory rule
extension:** "grep witness-body comments for `\"<new-value>\"` after
any rename shortening a needle to a common identifier." Only the
retro-hoist variant of `[[catalog-hoist-at-birth]]` triggers this;
regular hoist-at-birth of a new needle can never trip it because the
needle didn't exist as a comment payload previously.

## §5 Discipline patterns validated

Five discipline patterns from batches 20-40 carried through batches
42-58; two new patterns crystallized this half.

**§5.1 Zero-delta acceptance carried through 16 arcs.** The de-facto
17-batch zero-snapshot-delta streak at batch 41 close extended to
**33 batches** (batches 24-58 inclusive). Every meta-witness catalog
arc (batches 43, 45, 46, 48, 52, 53, 55, 56) landed with zero fixture
snapshot rebless. Two batches this half touched the tree in ways
adjacent to fixture snapshots but not through them: batch 57 (source
struct change; witness locks arm shape but no snapshot) and batch 58
(`.github/` addition; no fixture change). The streak is now the
ambient contract for any arc that is not itself a fixture-authoring
arc.

**§5.2 Parallel scout arcs.** Batches 50 (Cluster J scout) and 51
(Cluster K scout) launched in parallel — the session's first parallel
dispatch. Both were read-only, targeted independent surfaces, and
produced independent scout memos merged without conflict. Recipe: two
scouts can be dispatched in parallel iff (a) both are read-only, (b)
neither reads the other's in-flight memo, and (c) both memos land as
separate design docs (no shared file). Failure mode to watch: parallel
scouts producing the same recommendation on overlapping surfaces —
mitigate by pre-partitioning the surface at dispatch time.

**§5.3 Sequential implements.** Implements sharing `src/emit/mod.rs`
must sequence to avoid conflicts. Batches 52 (Cluster J landing) and
53 (Cluster K landing) both extended `sync_invariant_catalog::ALL` and
`async_present_catalog::ALL` — landed sequentially. Batches 54
(Cluster N scout) → 55 (Cluster N landing) → 56 (Cluster K
enrollment) followed the same pattern. Rule: implements touching
catalog data structures MUST land sequentially, one merge per arc,
even when the scouts that preceded them were parallel.

**§5.4 Retro-hoist Group A-H ordering.** New pattern this half.
Batch 55 was the first case of a rename-during-hoist requiring
strict inter-group sequencing to avoid `pub use` + explicit `pub
const` collision. The scout §6 laid out eight groups:
- Group A: `catalog_common` addition (`INTRINSIC_TASK_RETURN_SIG`
  added BEFORE any re-export lands elsewhere)
- Group B: sync Cluster D re-export + rename + 8 new bare
- Group C: async Cluster N block
- Group D: witness A body swap + enrollment
- Group E: witness B panel extension (8 → 17 needles)
- Group F: `CROSS_CATALOG_PAIRS` + sync_named / async_named reverse-
  map extensions
- Group G: `EXPECTED_*_LEN` bumps
- Group H: batch-27 / batch-28 rule-2 manual enumerations
The critical A-before-B/C ordering prevented a mid-arc rustc error
from double-declaration of `INTRINSIC_TASK_RETURN_SIG` (once as `pub
const` in sync catalog Cluster D, once as `pub use super::catalog_
common::INTRINSIC_TASK_RETURN_SIG` in async catalog Cluster N). The
sub-lesson generalizes: any retro-hoist that renames a symbol needs
its Group A `catalog_common` update to precede all consumers.

**§5.5 Forward-preparation dead-code discipline.** Batch 49 scope
memo originally recommended AGAINST implement-without-trigger for the
CoreType consumer arm. User directive overrode. Batch 57 landed with
`#[allow(dead_code)]` at the field level (redundant with the struct-
level attribute; retained per user directive as a local marker) and
explicit C6b tension documentation in the commit body. Rule: when a
scout recommends deferral and the user directs implementation, the
implement arc MUST (a) carry the dead-code marker locally, (b)
document the tension in the commit body, and (c) leave a Layer-1
witness locking the shape so a naive refactor cannot silently re-fuse
what was split.

**§5.6 Batch-41 §8 follow-up disposition.** Every one of the five
batch-41 §8 items received an explicit disposition in this half —
either LANDED (residual 2, Cluster H, CoreType capture) or
DOCUMENTED-AS-DEFERRED with a concrete trigger (PR-6, Gc,
wasmos-browser). No item was left implicit. Rule: a session close-out
§8 list is a contract, not a suggestion — the next session should
either land each item or explicitly re-defer with an updated trigger.

**§5.7 Repo-first CI bootstrap under visibility gate.** Batch 58
demonstrated the "add CI before the repo is public" pattern: every
job carries `if: ${{ !github.event.repository.private }}` so the
workflow parses and validates locally via `act` but consumes zero
billed Actions minutes on the private repo. When the repo flips
public, the gate auto-inverts and CI runs on push. No code change
required post-flip. This pattern is generally applicable to any
private-repo pre-public CI bootstrap.

## §6 Catalog frontier at close

**`catalog_common` (22 constants).**

| Batch | Constants added                                                                                                                          | Count |
|-------|------------------------------------------------------------------------------------------------------------------------------------------|-------|
| 30    | `BRIDGE_ENDPOINT`, `JS_P3_WAITABLES_TOKEN`                                                                                              | 2     |
| 33    | `FUTURE_NEW_FROM_PROMISE_SIG`, `STREAM_NEW_FROM_ASYNC_ITERABLE_SIG`, `ERROR_CONTEXT_FROM_VALUE_SIG`                                     | 3     |
| 45    | `CLASS_SCHEDULER` (retro-hoist), `CLASS_TASK`, `CLASS_WAITABLE`, `CLASS_WAITABLE_SET`, `SCHEDULER_BANNER_TEXT`, `CALLBACK_EXIT_DECL`    | 6     |
| 46    | `WK_WAITABLE_SET_DECL`, `PACK_SUBTASK_RESULT` (retro-hoist)                                                                             | 2     |
| 48    | `MAKE_READABLE_FUTURE`, `MAKE_WRITABLE_FUTURE`, `MAKE_READABLE_STREAM`, `MAKE_WRITABLE_STREAM`, `WAITABLES_BANNER_TEXT`                 | 5     |
| 53    | `BRIDGE_ERROR_CONTEXT`, `COPY_LIST_OF_ERROR_CONTEXT`, `LIFT_LIST_OF_ERROR_CONTEXT`                                                      | 3     |
| 55    | `INTRINSIC_TASK_RETURN_SIG` (retro-hoist)                                                                                               | 1     |
| **Total** |                                                                                                                                     | **22** |

**`sync_invariant_catalog::ALL`** — `EXPECTED_CATALOG_LEN = 52`
needles (including `catalog_common` re-exports). Grew 25 → 52 across
the second half via Cluster H (+5), Cluster H' (+1), Cluster I (+5),
Cluster J (+4 bare), and Cluster N (+9: 8 new bare + 1 pub use
re-export; `INTRINSIC_TASK_RETURN` entry preserved with value re-
shaped from SIG to bare).

**`async_present_catalog::ALL`** — `EXPECTED_ASYNC_PRESENT_CATALOG_
LEN = 61` needles (including `catalog_common` re-exports). Grew
26 → 61 across the second half via batch 43 Cluster F ext (+1),
Cluster H (+8: 6 hoisted + 1 async-only `UNPACK_CALLBACK` + 1
Q4-workaround `PACK_SUBTASK_RESULT`), Cluster H' (+2:
`WK_WAITABLE_SET_DECL` + `EVENT_NONE_DECL`; `PACK_SUBTASK_RESULT`
identity preserved), Cluster I (+5), Cluster J (+5 SIG), Cluster K
(+3), and Cluster N (+11: 10 new SIG + 1 `catalog_common` re-export).

**`CROSS_CATALOG_PAIRS`** — `EXPECTED_CROSS_CATALOG_PAIRS = 71`
rows. Grew 32 → 71 across the second half:

| Batch | Cluster / theme                                                                                                          | Δ pairs |
|-------|--------------------------------------------------------------------------------------------------------------------------|---------|
| 43    | Cluster F ext (`ERROR_CONTEXT_FROM_VALUE` ↔ `SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX`, SYNC_IN_ASYNC)                  | +1      |
| 45    | Cluster H (6 STRUCTURAL EQUAL via `catalog_common` re-export + 2 `CLASS_WAITABLE` ⊂ `CLASS_WAITABLE_SET` intra-cluster overlap rows + 1 EQUAL from Q4-workaround `PACK_SUBTASK_RESULT`) | +9      |
| 46    | Cluster H' (`WK_WAITABLE_SET_DECL` EQUAL; `PACK_SUBTASK_RESULT` identity preserved)                                      | +1      |
| 48    | Cluster I (5 STRUCTURAL EQUAL via re-export)                                                                             | +5      |
| 52    | Cluster J (5 SYNC⊂ASYNC bare ⊂ SIG)                                                                                     | +5      |
| 53    | Cluster K (3 STRUCTURAL EQUAL via re-export)                                                                             | +3      |
| 55    | Cluster N (11 bare⊂SIG self-pairs + 1 intra-cluster `taskCancel` ⊂ `subtaskCancel(handle,async_)` SIG + 2 cross-cluster `taskReturn` ⊂ `LOOKUP_TASK_RETURN_DISPATCH_{TEMPLATE, IDX0}` + 1 EQUAL for `taskReturn` SIG retro-hoist identity) | +15     |
| **Total delta** |                                                                                                                | **+39** |

**Meta-witnesses (4 total).** Unchanged in count from batch 41 close.
Coverage widened by every enrollment this half:

1. `p3_sync_only_invariant_catalog_meta_witness` (batch 27)
2. `p3_async_present_catalog_meta_witness` (batch 28)
3. `p3_cross_catalog_consistency_meta_witness` (batch 29)
4. Batch-30 tautology meta-check (`assert_eq!` on `pub use` re-exports
   vs. `catalog_common` originals — structural EQUAL rows this half
   satisfy this by identity)

**Zero silent drift.** No source-text sentinel enrolled in any of the
three catalogs can drift without at least one meta-witness tripping.
The 22 `catalog_common` symbols now anchor the trilogy at compile-
time via `pub use`; the 71 cross-catalog rows anchor the sync/async
relation grid at test-time.

## §7 CI infrastructure landed (batch 58)

**Files added.**

- `.github/workflows/ci.yml` — 3 jobs on `ubuntu-latest`, Rust 1.97
  pinned per `rust-toolchain.toml`, Node 22 for round-trip drivers.
  Every job carries `if: ${{ !github.event.repository.private }}`.
- `.actrc` — repo-default local runner: `catthehacker/ubuntu:act-
  latest` image + `linux/amd64` architecture (Apple Silicon Rosetta /
  QEMU compatibility).
- `docs/local-ci.md` — usage guide covering install, invocation,
  visibility-gate rationale, act-vs-real-GitHub behavior gaps, post-
  public-flip checklist.

**Jobs.**

1. **test** — `cargo build --locked && cargo test --locked` on
   `ubuntu-latest`. Hard-fail on regression.
2. **fmt** — `cargo fmt -- --check`. `continue-on-error: true` on
   first CI enablement — flip to hard-fail after first passing
   public-repo run.
3. **clippy** — `cargo clippy --all-targets --all-features -- -D
   warnings`. Same `continue-on-error: true` first-enablement
   softening; same flip trigger.

**Gate mechanics.** `if: ${{ !github.event.repository.private }}`
evaluates `true` when the repository is public and `false` when
private. On the private repo pre-flip:
- Real GitHub Actions: 0 jobs execute (skipped pre-plan; no billed
  minutes).
- `act -n push` with private-repo event payload: 0 jobs execute.
- `act -n push` with public-repo event payload: 3 jobs execute.
- `act -n push` with default (no event, act's mocked `github`
  context): 3 jobs execute — act sets `.private` as unset, so
  `!unset == true`.

**Prerequisites verified.** act 0.2.89, docker 29.6.2 (ubuntu
24.04.4 LTS server). Workflow parses cleanly via `act -l` (3 jobs
enumerated) and `act -n push` (all 3 succeed in dry-run against
public-repo event payload).

**Post-public-flip checklist.**

1. Confirm first CI run on `main` push after Settings → General →
   Change repository visibility → Make public.
2. If fmt / clippy pass, flip `continue-on-error: true` to `false`
   (or remove the line) in `.github/workflows/ci.yml`.
3. If fmt / clippy fail, address the drift (probably minimal — the
   tree is `cargo fmt`-clean today, and clippy has been kept in
   check).

## §8 Remaining follow-ups

Five items open at session close.

| # | Item                                                              | Status                     | Trigger                                                                                     |
|---|-------------------------------------------------------------------|----------------------------|---------------------------------------------------------------------------------------------|
| 1 | CoreType downstream consumer (read `CanonOptions.core_type`)      | Trigger-gated              | Fixture using `canon lift ... (core-type N)` that surfaces the field at a consumer site     |
| 2 | Gc canon-option consumer                                          | Multi-batch deferred        | Own multi-batch parallel-GC-aware ABI scout+arc; batch 49 scope memo §5 sets the shape      |
| 3 | PR-6 cross-browser Playwright matrix                              | Doable-now, opt-in         | User greenlight; `.github/workflows/ci.yml` extension (matrix job + Playwright wrapper)     |
| 4 | Flip fmt / clippy `continue-on-error: true` to hard-fail          | Post-flip housekeeping     | First green public-repo run of the batch-58 workflow after visibility flip                  |
| 5 | wasmos-browser `.wasm` blob drift / package WIP                   | Discretionary              | User dev workflow (parent-worktree WIP; not a repo defect per `[[session-tree-drift]]`)     |

**§8.1 CoreType downstream consumer.** Batch 57 captured the field
value into `CanonOptions.core_type: Option<u32>` and locked the shape
with `p3_c_batch57_read_canon_options_captures_core_type_arm`. The
field is `#[allow(dead_code)]`. The downstream consumer is the
`transpile.rs` codegen path that would read the type index and
project it into emitted lift / lower shapes. No current fixture
surfaces `(core-type N)`, so the consumer has nothing to code
against. Est. arc size: single scout+implement batch when a fixture
lands.

**§8.2 Gc canon-option consumer.** Batch 49 scope memo §5 sets the
shape: `Gc` requires a parallel GC-aware ABI lane. This is not a
single-batch arc; the memo enumerates the scaffolding surfaces
(runtime GC root registration, retain/release traps, mark walk),
each of which is a scout+implement in its own right. Left explicitly
unwired at `src/emit/transpile.rs:3389` with a rationale comment so
a naive refactor cannot silently re-fuse the arms and lose the batch-
57 CoreType capture. Est. arc size: multi-batch parent task.

**§8.3 PR-6 cross-browser Playwright matrix.** Doable-now under the
batch-58 workflow. Extension shape: add a `browser-matrix` job with
`strategy.matrix.browser: [chromium, firefox, webkit]`, install
Playwright via `npx playwright install --with-deps`, add a
Playwright wrapper HTML page hosting the browser-runtime test
harness, shell out from the four skip-stub test fns to `npx
playwright test`. Root-level `package.json` for the install command.
`actions/cache` line keyed by Playwright version. Est. arc size: 1
CI arc + 1 test-wiring arc (or combined) — ~50-100 LOC total.

**§8.4 Flip fmt / clippy hard-fail.** Trivial post-flip
housekeeping. First green public-repo run of the batch-58 workflow →
remove `continue-on-error: true` from the fmt and clippy jobs. Est.
arc size: single 2-line edit + commit.

**§8.5 wasmos-browser WIP.** Unchanged from batch 41 §8.5. Still
user-decision scope; the parent worktree carries uncommitted edits
to `examples/wasmos-browser/src/*.mjs` (per `[[session-tree-drift]]`
memory). No repo change required.

## §9 Session-scope observations

**Two-half session, 38 batches total.** Batches 20-58 inclusive spanned
one continuous session with a mid-point pause at batch 41 (`89e9834`,
2026-08-27). The first-half doc (batches 20-40) closed both parent
tasks (#5 + #6); the second half (batches 42-58) drained the batch-41
§8 follow-up list plus added CI infrastructure. Total: 38 batches
with **zero source regressions** across the entire span.

**Test count discipline.** Session opened at ~419 tests, batch-41
close held at 434, batch-58 close at 436 — a delta of just +2 across
17 second-half batches. This is by design: the meta-witness catalog
architecture (batch 27/28/29 trilogy) means each cluster addition
widens catalog coverage without introducing new test items. Witness
enrollments (batches 43, 45, 46, 48, 53, 56, 57) fire more assertions
per test run without a `#[test]` count bump. Only truly new witness
functions (batch 43 for the residual-2 asymmetric SYNC⊂ASYNC pair
and batch 57 for the CoreType arm capture) added test count.

**Catalog work is self-contained onboarding.** Three memory files
suffice to onboard a future arc to catalog work:
- `[[snapshot-delta-projection-flaw]]` — governs projection of
  snapshot reach for `JS_RUNTIME`-embedding vs byte-frame-codec
  fixtures.
- `[[consolidate-arc-witness-blast-radius]]` — governs the sentinel-
  forward chain audit for consolidate arcs.
- `[[catalog-hoist-at-birth]]` (extended twice this half) —
  governs cluster addition scope in the trilogy catalogs; sub-
  lessons for intra-cluster substring undercounting (batch 45) and
  retro-hoist rename gotcha (batch 55).

**Parallel dispatch discipline emerged.** The batch 50 + 51 parallel-
scout launch was the session's first parallel dispatch. It succeeded
because both scouts were pure reads. Future parallel dispatches
should honor the recipe in §5.2. Implements — even ones targeting
the same file surface — must sequence.

**CI-first-time observation.** Batch 58 was the first `.github/`
directory ever added to this repo (verified: no prior workflow files
existed on `main` at any point in the session). The private-repo-
gated bootstrap pattern proved value: zero billed Actions minutes
consumed pre-flip, full local validation via `act -n`.

**Meta-witness architecture reaches a plateau.** With Cluster N
closing the C6b sibling intrinsic frontier (11 new SIG needles) and
Cluster K/K-enrollment closing the error-context payload frontier,
the async-catalog surface has no known open clusters at session
close. Future needle additions will most likely be single-needle
extensions (analog of the batch-43 residual-2 closure) rather than
whole-cluster arcs.

## §10 Cross-links + design doc index

**Sibling / precedent memo.**

- `docs/session-close-out-batches-20-40.md` (batch 41, merge
  `89e9834`) — the first-half close-out; batch 41 §8 remaining-work
  list drove batches 42-58.

**Design docs authored batches 42-58** (in `docs/`):

- `design-async-phase-c-residual-2-fixture-scoping.md` (batch 42;
  landed at batch 43)
- `design-async-phase-c-cluster-h-scaffolding.md` (batch 44;
  landed at batch 45)
- `design-async-phase-c-cluster-h-prime-extras.md` (batch 46)
- `design-async-phase-c-cluster-i-waitables-scaffolding.md` (batch
  47; landed at batch 48)
- `design-async-phase-c-coretype-gc-canon-option-scope.md` (batch
  49; batch 57 partial implement — CoreType only)
- `design-async-phase-c-cluster-j-waitable-set-methods.md` (batch
  50; landed at batch 52)
- `design-async-phase-c-cluster-k-error-context-payload.md` (batch
  51; landed at batch 53, extended at batch 56)
- `design-async-phase-c-cluster-n-c6b-intrinsics.md` (batch 54;
  landed at batch 55)
- `docs/local-ci.md` (batch 58; not a design doc — usage guide)

**Memory files consulted or extended.**

- `[[catalog-hoist-at-birth]]` — extended with 2 new sub-lessons
  (batch 45 undercounting, batch 55 retro-hoist rename gotcha).
- `[[snapshot-delta-projection-flaw]]` — consulted at every landing
  arc; no extension.
- `[[consolidate-arc-witness-blast-radius]]` — consulted at every
  enrollment arc (batches 45, 46, 48, 53, 55, 56); no extension.
- `[[batch-9-scope-drift-latent-defect-cascade]]` — consulted at
  batch 42 (residual-2 scout, fallback-path activation probe).
- `[[batch-7-design-oversights]]` — consulted at batch 55 (Cluster N
  intra-cluster substring pre-scan).
- `[[session-tree-drift]]` — consulted at every session-open to
  identify what surface drift is developer WIP vs. repo defect.

**Key merge commits — anchor points across the 17 batches.**

- Batch 42 (`79373f5`) — residual-2 fixture-scoping scout.
- Batch 43 (`c4ab2a8`) — Cluster F ext + witness.
- Batch 44 (`6d6153f`) — Cluster H scaffolding scout.
- Batch 45 (`299024b`) — Cluster H landing (6 EQUAL + 1 async-only +
  2 witness enrollments).
- Batch 46 (`5b7afab`) — Cluster H' extras.
- Batch 47 (`c0b3c4a`) — Cluster I scout.
- Batch 48 (`49adf0e`) — Cluster I landing (5 EQUAL).
- Batch 49 (`aec49a6`) — CoreType/Gc canon-option scope scout.
- Batch 50 (`ebcb915`) — Cluster J scout (parallel with 51).
- Batch 51 (`62edda7`) — Cluster K scout (parallel with 50).
- Batch 52 (`8e625e1`) — Cluster J landing (Shape A).
- Batch 53 (`9b21e41`) — Cluster K landing (3 EQUAL + B+E
  enrollment).
- Batch 54 (`e16166f`) — Cluster N scout.
- Batch 55 (`cf69fc7`) — Cluster N landing (Shape B' + taskReturn
  retro-hoist).
- Batch 56 (`9297e84`) — Cluster K witnesses C+D enrollment.
- Batch 57 (`4ee0d20`) — CoreType canon-option capture.
- Batch 58 (`b8c14ed`) — nektos/act + private-repo-gated CI
  (baseline for this memo).
