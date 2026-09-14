# Session close-out — batches 20-40

**Baseline**: `main` at `e9e3335` (merge of batch 40 — session-tree drift
investigation, WIP hypothesis confirmed, stash superseded). Verified via
`git log -1 --oneline` on branch entry.

This memo is the retrospective bookend for the 21-batch session spanning
batches 20 through 40. It enumerates every landing, catalogs the
discipline improvements and memory-file additions, records cadence stats,
and lists the remaining follow-ups with their gating triggers. It is
**meta-only** — no source, fixture, snapshot, or test edits — and lands
as a single commit. It is intentionally a single-doc retrospective (no
"review + closure" two-step) because there is nothing left to close
beyond what batches 35+36 and 37+38 already formally accepted.

## §1 Executive summary

**Session scope.** 21 batches (20-40 inclusive), roughly two calendar
weeks. The session opened at commit `7da7231` (batch 19 dual-table-
migration scout merge) with two `in_progress` parent tasks — Task #6
(Phase C P3 async ABI) and Task #5 (Phase B PR 6 CI). It closes at
commit `e9e3335` with **both parent tasks formally accepted as
completed** and every long-deferred housekeeping item either landed or
converted to a memory-file rule.

**Terminal state.**

- Task #6 (Phase C P3 async ABI) — formally accepted under Path D
  (batches 35 + 36). See `docs/design-async-phase-c-status-review-batch-
  35.md` §12.
- Task #5 (Phase B PR 6 CI) — formally accepted under Path C (batches
  37 + 38). See `docs/design-async-phase-b-status-review-batch-37.md`
  §11.
- 6 memory files present in the project-scoped memory directory (4
  authored or extended during this session; 2 pre-existing).
- Test suite: **434 passed / 0 failed / 0 ignored** — held constant
  from batch 31 onward through the session close.
- Zero source regressions across all 21 batches; every merge landed
  clean and green.

**One-sentence recommendation for the next session.** Neither parent
task remains open — pick from the five remaining follow-ups listed in
§8 (residual 2, Cluster H, transpile.rs:3384 canon-option consumer,
PR-6-runtime, wasmos-browser WIP), or open an entirely new parent task
(Phase C/D or another track).

## §2 Batch-by-batch inventory

Every batch's terminal merge on `main`. Snapshot delta is the fixture-
snapshot column (`.mjs` files under `tests/expected/`); "0" means the
batch landed with zero rebless. Key artifact identifies the primary
in-tree deliverable.

| Batch | Theme                                                             | Merge SHA  | Snapshot delta | Key artifact                                                                          |
|-------|-------------------------------------------------------------------|------------|----------------|---------------------------------------------------------------------------------------|
| 20    | dual-table-migration impl (unify `_errCtxTable`, fold refcount)   | `8237adb`  | Wide rebless   | `src/marshal.rs` `JS_P3_WAITABLES` + 7 witnesses in `src/emit/mod.rs`                 |
| 21    | C8-runtime-fixup-11 scout — fixture-49 e2e round-trip infra       | `5d25dbf`  | 0              | `docs/design-async-phase-c8-runtime-fixup-11.md`                                      |
| 22    | C8-runtime-fixup-11 impl — fixture-49 e2e round-trip green        | `198a9c7`  | Wide rebless   | `_hostResources.insertT` dual-populate widening + fixture-49 round-trip driver         |
| 23    | doc-cleanup + dead-code sweep (4 bounded chores)                  | `9f06cda`  | 0              | rename fixup-11 witness snake_case + resolve `activation_id` dead-code warning         |
| 24    | C8-runtime-fixup-12 scout — null-landing triage (ZERO/9 in-scope) | `cea326b`  | 0              | `docs/design-async-phase-c8-runtime-fixup-12.md`                                      |
| 25    | C8-consolidate-deserialize-arm scout                              | `93c0453`  | 0              | `docs/design-async-phase-c8-consolidate-deserialize-arm.md`                           |
| 26    | C8-consolidate-deserialize-arm impl (`build_pointer_arm` / `build_scalar_arm`) | `d5e7019` | 0 | refactor + 5 `_output_frozen` freeze-tests                                       |
| 27    | sync-invariant regex meta-witness — 19-needle catalog             | `3c3d67d`  | 0              | `sync_invariant_catalog` + `p3_sync_only_invariant_catalog_meta_witness`              |
| 28    | async-present catalog + meta-witness — 20-needle catalog          | `e6cacaa`  | 0              | `async_present_catalog` + `p3_async_present_catalog_meta_witness`                     |
| 29    | cross-catalog consistency meta-witness — trilogy complete         | `25725c2`  | 0              | `CROSS_CATALOG_PAIRS` + `p3_cross_catalog_consistency_meta_witness`                   |
| 30    | catalog-common dedup — hoist `_bridgeEndpoint` + `JS_P3_WAITABLES` | `52e807b` | 0              | `catalog_common::{BRIDGE_ENDPOINT, JS_P3_WAITABLES_TOKEN}`                            |
| 31    | `async_present_catalog` Cluster-F scheduler-bridge methods        | `c41ec69`  | 0              | 4 Cluster-F needles in `async_present_catalog`                                        |
| 32    | sync-catalog Cluster F′ — scheduler-bridge method absence needles | `4e6d568`  | 0              | 4 Cluster-F′ needles in `sync_invariant_catalog`                                      |
| 33    | catalog-common + both catalogs Cluster-G bridge-method prelude sigs | `3c39329` | 0            | `catalog_common::{FUTURE_NEW_FROM_PROMISE_SIG, STREAM_NEW_FROM_ASYNC_ITERABLE_SIG, ERROR_CONTEXT_FROM_VALUE_SIG}` (hoist-at-birth) |
| 34    | catalog residuals sweep — batch-32 §8 residuals 1+4+5 CLOSED-BY-DESIGN | `acfa4ca` | 0          | `docs/design-async-phase-c-catalog-residuals-sweep.md`                                |
| 35    | Phase C P3 async ABI status review + close-out plan               | `8fd4cc3`  | 0              | `docs/design-async-phase-c-status-review-batch-35.md` (490 LOC)                       |
| 36    | Task #6 close-out — Path D formally accepted                      | `fc8dae5`  | 0              | §12 Closure section appended to batch-35 review                                       |
| 37    | Phase B PR 6 CI status review + close-out plan                    | `7f5c261`  | 0              | `docs/design-async-phase-b-status-review-batch-37.md` (~420 LOC)                      |
| 38    | Task #5 close-out — Path C formally accepted                      | `252eae5`  | 0              | §11 Closure section appended to batch-37 review                                       |
| 39    | TODO(C3+) obsolescence audit — 2 obsolete + 1 unexpected still-open | `89e68ec` | 0             | `docs/design-async-phase-c-todo-c3-obsolescence.md` + 2-comment surgical delete in `src/emit/transpile.rs` |
| 40    | session-tree drift investigation — WIP + stale-stash disposition  | `e9e3335`  | 0              | `docs/design-session-tree-drift-batch-40.md` + `session-tree-drift.md` memory         |

**No batch is marked UNKNOWN.** Every batch in the 20-40 window has a
resolvable merge commit on `main` with a matching design or refactor
artifact enumerated above.

## §3 Landings by theme

The 21 batches group naturally into eight sub-arcs.

**§3.1 Runtime / fixture cascade (batches 20-22, 3 batches).** The
dual-table-migration (batch 20) unified `_errCtxTable` and folded the
separate refcount table into it — a wide `JS_RUNTIME` + `JS_P3_WAITABLES`
rewrite reblessing 50 fixture snapshots and landing 7 new `p3_dual_
table_migration_*` witnesses. Batch 21 scouted C8-runtime-fixup-11
(the fixture-49 end-to-end round-trip infra), batch 22 implemented it
by widening `_hostResources.insertT` to dual-populate the `_ht_` and
`_rt_` tables and landing the `run-composed-async-list-handle-string-
runtime.mjs` driver. Fixup-11's cascade-shakeout in-arc fixed a
degenerate `return 16` realloc in the fixture-49 consumer WAT with a
bounded bump allocator (defect #27), added to the fifth
`[[snapshot-delta-projection-flaw]]` sub-lesson.

**§3.2 Cascade cleanup (batches 23-24, 2 batches).** Batch 23 landed
four bounded chore tasks in one merge — rename fixup-11 witness to
snake_case, resolve `activation_id` dead-code warning, remove
`(planned)` annotations for now-landed fixtures, remove WAT-49 deferral
note. Zero snapshot delta. Batch 24 was the C8-runtime-fixup-12 scout,
which triaged the 9 remaining `element_descriptor_pair_for_prim` throw-
stub arms and returned a **null-landing verdict**: ZERO of 9 arms
surface at any current fixture, so no fixup-12 implement arc is
required until a fixture is authored that surfaces one of them.

**§3.3 Consolidation (batches 25-26, 2 batches).** Twice-punted before
this session (batch 25 was the third scout attempt). Batch 25 scouted
`C8-consolidate-deserialize-arm` — factor
`element_descriptor_pair_for_prim`'s active arms via `build_pointer_arm`
+ `build_scalar_arm` helpers. Batch 26 implemented, landed the two
helpers, and added five `p3_c8_consolidate_deserialize_arm_*_output_
frozen` freeze-tests that lock the exact per-`WitPrimType` string output
for anti-drift. Batch 26 surfaced the
`[[consolidate-arc-witness-blast-radius]]` memory (scout projected 5
witness rewrites; actual was 8 — the extras were `predecessor_arcs_
hold` chain-extenders forward-carrying source-text sentinels).

**§3.4 Meta-witness trilogy (batches 27-29, 3 batches).** The single
most architecturally distinctive contribution of this session — three
consecutive refactor arcs that lifted needle-based anti-drift discipline
into a self-checking catalog trilogy. See §6 for the full analysis.
Batch 27 extracted `sync_invariant_catalog` + the sync meta-witness (19
needles). Batch 28 extracted `async_present_catalog` + the async meta-
witness (20 needles). Batch 29 added `CROSS_CATALOG_PAIRS` + the cross-
catalog consistency meta-witness (initially 26+ pairs, evolved to 32 at
close). The trilogy landed with combined scout+implement rhythm — one
audit doc + one refactor commit per batch.

**§3.5 Catalog expansion (batches 30-33, 4 batches).** Batch 30 was the
mechanical dedup arc — hoist the two EQUAL-relation needles
(`_bridgeEndpoint` and `JS_P3_WAITABLES` token) into `catalog_common`
and `pub use` from both catalogs. Batches 31 (`async_present_catalog`
Cluster F: 4 scheduler-bridge dispatch prefixes), 32 (`sync_invariant_
catalog` Cluster F′: 4 scheduler-bridge bare-name absence needles),
and 33 (Cluster G: 3 bridge-method prelude signatures) extended both
catalogs. Batch 33 introduced the hoist-at-birth pattern
(`[[catalog-hoist-at-birth]]`) — for EQUAL needles known at audit time,
declare in `catalog_common` on first commit instead of landing parallel-
then-dedup a batch later. This elides the two-arc dedup cycle that
batch 30 had to run for the pre-existing pair.

**§3.6 Residuals sweep (batch 34, 1 batch).** The batch-32 §8 residual
list had 5 items. Batch 34 audited each and closed 4 of the 5 as
**CLOSED-BY-DESIGN**: residual 1 (variant-shape scheduler dispatch —
not surfaced by any current fixture), residual 4 (Q7 boundary sig
duplicate — canonical form differs from bare token), residual 5
(`CLASS_SCHEDULER` — pre-registered for Cluster H hoist). Residual 2
(`errorContextFromValue` async-side call-site lift) was deferred
because no fixture surfaces the dispatch call site and no witness
exists to enroll into `async_present_catalog`. This established the
bounded-scope + fail-loud discipline for residuals — an arc that admits
"this one can't close here" is a valid disposition, not scope violation.

**§3.7 Parent task close-outs (batches 35-38, 4 batches).** The two-
step review-then-closure pattern applied twice. Batch 35 landed a
490-LOC comprehensive status review of Task #6 (Phase C P3 async ABI),
enumerating §1 executive summary through §11 cross-links. Recommended
Path D — declare complete. Batch 36 appended §12 Closure and formally
accepted Path D on the same branch pattern (`chore/task-6-closure`).
Batches 37 + 38 applied the same pattern to Task #5 (Phase B PR 6 CI):
420-LOC review recommending Path C, then Path C formal acceptance in a
§11 Closure appendix. Session reached zero `in_progress` parent tasks.

**§3.8 Housekeeping (batches 39-40, 2 batches).** Batch 35 §8 flagged
follow-up 4 (two `TODO(C3+)` comments in `src/emit/transpile.rs`) and
follow-up 5 (session-tree drift) as separate arcs. Batch 39 audited the
`TODO(C3+)` tags: 2 landed at `:1575` and `:3260` were OBSOLETE and
surgically removed; a **third, unexpected** still-open `TODO(C3+)` was
found at `:3384` (a `CoreType` / `Gc` canon-option consumer that
requires an actual `Gc` variant to be emitted before it can be verified
— still genuinely open work). Batch 40 investigated session-tree drift
and produced two orthogonal findings: (1) `examples/wasmos-browser/src/
*.mjs` drift is the user's uncommitted WIP on the `@tegmentum/
wasmos-browser` package (falsifying earlier Vite-hook hypotheses); (2)
`stash@{0}` is a stale batch-23 pre-checkout snapshot of a superseded
`wasmcm_runtime_guest.wasm` (recommend drop, user decision). Both
findings landed as the `[[session-tree-drift]]` memory + an in-repo
audit-trail memo. No repo-level fix — no `.gitignore` change — because
neither surface is a repo defect.

## §4 Memory files added / extended

Six memory files present in `/Users/zacharywhitley/.claude/projects/
-Users-zacharywhitley-git-wit-js-bindgen/memory/` at session close.
Four authored or extended during this session; two pre-existing and
consulted-only.

| # | File                                           | Origin (batches contributing)                     | One-line summary                                                                                       |
|---|------------------------------------------------|---------------------------------------------------|--------------------------------------------------------------------------------------------------------|
| 1 | `snapshot-delta-projection-flaw.md`            | extended — started with 2 sub-lessons; now 5 (batches 15/17/19/21, dual-table sub-lesson from batch 19-20, fixup-11 sub-lesson from batch 22) | Governs projection of snapshot reach for `JS_RUNTIME`-embedding vs byte-frame-codec fixtures; five documented sub-lessons on the const-boundary trap + comment-banner sizing rule. |
| 2 | `consolidate-arc-witness-blast-radius.md`      | new (batch 26; sub-lessons added batches 27, 28)  | Layer-1 witness rewrite scope in consolidate arcs is amplified by `predecessor_arcs_hold` chain-extenders; scout the full sentinel-forward chain, not just direct witnesses. |
| 3 | `catalog-hoist-at-birth.md`                    | new (batch 33; distilled from batch 30 precedent) | For new cluster additions to the sync/async trilogy, hoist byte-identical needles directly into `catalog_common` on first commit; elides the batch-30-style mechanical dedup arc. |
| 4 | `session-tree-drift.md`                        | new (batch 40)                                    | Recurring "modified `src/*.mjs` + wasmcm_runtime_guest.wasm" surfacings in the wasmos-browser subtree are (1) developer WIP + (2) one stale batch-23 stash — NOT a build-tool artifact. Do not gitignore; do not re-investigate. |
| 5 | `batch-7-design-oversights.md`                 | pre-existing (consulted at batches 26, 27)        | `elemDesc` field enumeration + WL-B prefix-overlap under CONTINGENT-A.                                 |
| 6 | `batch-9-scope-drift-latent-defect-cascade.md` | pre-existing (consulted every fixup-N scout arc)  | When a scout resolves questions on a design introducing a NEW runtime fallback path, probe fallback-path activation before design lock-in. |

**Meta observation.** Every memory file added or extended in this
session was distilled from a specific in-arc surprise (the "did-not-
project-this" pattern). The memories exist because the corresponding
lesson was expensive enough to warrant persistence across sessions.
None was authored speculatively.

## §5 Discipline improvements

Seven distinct discipline patterns crystallized during batches 20-40.
Each is now either enforced by a meta-witness or documented as a
memory-file rule consulted at scout time.

**§5.1 Zero-delta acceptance test.** Introduced batch 25 (consolidate-
arm scout as the first non-fixture-touching arc after fixup-11). Held
through **batch 34** as the batch-35 memo tallied — 11 consecutive arcs
with zero fixture-snapshot rebless. The streak actually extended through
batches 35-40 as well (all six were meta/memo/refactor arcs with no
fixture touch), for a de-facto 17-batch zero-snapshot-delta streak at
session close. This became the ambient expectation: any arc that
proposes to rebless a snapshot must justify why against the streak.

**§5.2 Combined scout+implement rhythm for bounded refactors.**
Introduced batch 27 (sync-invariant meta-witness). A traditional two-
step (scout → implement) is overkill for a bounded refactor whose
audit surface fits in one design doc and whose implementation is a
single commit; the trilogy (batches 27, 28, 29) each landed as **one
audit doc + one refactor commit + one merge**, cutting per-batch
overhead by half. The pattern only applies where the scout's design
questions are all "will this needle be found" queries answerable at
grep-time — not to fixup-N arcs where the runtime cascade genuinely
requires a separate scout pass.

**§5.3 Hoist-at-birth pattern for catalog additions.** Introduced batch
33 (`[[catalog-hoist-at-birth]]`). For new EQUAL-relation needles known
at audit time, declare in `catalog_common` on first commit and `pub use`
from both catalogs — do not land parallel-then-dedup. Concrete cost
saved: batch 30 was a full mechanical arc (single commit + merge)
to dedup 2 pre-existing pairs. Every EQUAL needle since batch 33 lands
in `catalog_common` on first commit.

**§5.4 Sentinel-forward chain audit for consolidate arcs.** Batch 26
memory (`[[consolidate-arc-witness-blast-radius]]`). Any arc that
changes source-text patterns asserted by `include_str!` grep in Layer-1
witnesses must audit ALL `predecessor_arcs_hold` chain-extenders that
forward-carry the same sentinels — not just the direct witnesses.
Concrete recipe (batch 26 execution): `rg 'include_str!\("transpile.
rs"\)\.contains' src/emit/mod.rs` + `rg 'p3_c8_runtime_fixup_\d+_
predecessor_arcs_hold' src/emit/mod.rs` — cross-reference the two
lists; every chain-extender mentioning the sentinel needs the same
rewrite treatment.

**§5.5 Bounded scope with fail-loud discipline for residuals.**
Introduced batch 34 (`CLOSED-BY-DESIGN` verdicts for 4 of 5 residuals).
An arc that admits "this one can't close here" is a valid disposition,
not scope violation. Residuals whose closure requires a fixture that
doesn't yet exist are legitimately deferred — the arc's contribution is
the audit trail explaining the deferral, not a force-fit implementation.
Residual 2 remains deferred at session close for exactly this reason.

**§5.6 Two-step review-then-closure for parent tasks.** Batches 35+36
(Task #6) and 37+38 (Task #5). A comprehensive status review lands
first with an explicit "recommended path" section; a follow-on batch
appends a Closure section to that same doc and formally accepts the
recommendation. This pattern separates the "audit the surface + propose
a close-out" cognitive work from the "commit to the closure and note it
in the tracker" acceptance step — the two are different in kind and
land better as separate commits.

**§5.7 Category-mixed inventory audits over pattern-only sweeps.**
Batch 39 discovered a third `TODO(C3+)` at `src/emit/transpile.rs:3384`
that neither batch 35 §8 nor any prior audit had listed. Root cause: the
prior sweeps grep'd for the specific `:1575` + `:3260` line numbers rather
than enumerating **all** `TODO(C3+)` sites. Rule: obsolescence audits
grep for the pattern class, then classify each hit, rather than working
from a pre-known list of hits.

## §6 Meta-witness discipline trilogy

The session's most distinctive architectural contribution — three
mutually-checking catalog constants that turn needle-based anti-drift
into a self-verifying invariant.

**Catalogs (baseline `e9e3335`).**

| Catalog                         | Location                | Constant count | Purpose                                                                                    |
|---------------------------------|-------------------------|----------------|--------------------------------------------------------------------------------------------|
| `sync_invariant_catalog::ALL`   | `src/emit/mod.rs`       | 25 needles     | Sync-invariant source-text sentinels that MUST NOT appear in sync-only fixtures' emit      |
| `async_present_catalog::ALL`    | `src/emit/mod.rs`       | 26 needles     | Async-present source-text sentinels that MUST appear in every async-surface fixture's emit |
| `catalog_common` (shared)       | `src/emit/mod.rs`       | 5 exports      | EQUAL-relation needles re-exported from both catalogs via `pub use`                        |

**Meta-witnesses (four total).**

1. `p3_sync_only_invariant_catalog_meta_witness` (batch 27) — for every
   needle in `sync_invariant_catalog::ALL`, walk every enrolled sync-
   fixture snapshot and assert absence.
2. `p3_async_present_catalog_meta_witness` (batch 28) — for every needle
   in `async_present_catalog::ALL`, walk every enrolled async-surface
   snapshot and assert presence.
3. `p3_cross_catalog_consistency_meta_witness` (batch 29) — for each
   `CROSS_CATALOG_PAIRS` entry, assert the sync/async relation holds
   (EQUAL / SYNC_IN_ASYNC / etc. per the batch-29 vocabulary).
4. Batch-30 tautology meta-check — `assert_eq!` comparing the `pub use`
   re-exports against the `catalog_common` originals; documents the
   hoist explicitly at test time.

**Cross-catalog pairs.** `EXPECTED_CROSS_CATALOG_PAIRS = 32` at session
close (extended past the initial 26 by Cluster F/F′/G additions in
batches 31/32/33). Relation vocabulary:

- **EQUAL** — sync-absence needle is byte-identical to async-presence
  needle (Cluster A/B pairs + Cluster G's three prelude signatures via
  `catalog_common` hoist).
- **SYNC_IN_ASYNC** — sync-absence bare token is a substring of the
  async-presence compound form (Cluster F/F′ scheduler-bridge dispatch
  prefixes).
- **DIVERGE / SINGLE-SIDED** — enumerated at batch-32 §8; four of five
  residuals CLOSED-BY-DESIGN at batch 34.

**Zero silent drift at baseline.** Batch 29's audit finding: with the
trilogy in place, no source-text sentinel can drift without at least
one of the three meta-witnesses tripping. This is the practical anti-
drift ceiling for source-text sentinels — a drift can still land if
BOTH catalogs are edited in lockstep (a coordinated rename), but no
one-sided drift survives.

**Coverage.** Combined, the trilogy checks ~181 `p3_*` witnesses in
`src/emit/mod.rs` against ~50 fixture snapshots, with the 32 cross-
catalog pairs anchoring the sync/async relation grid.

## §7 Cadence stats

- **21 batches** (20-40 inclusive; roughly 2 calendar weeks).
- **12+ consecutive zero-snapshot-delta batches** — the batch-35 memo
  tallied 11 (batches 24-34); the streak extends through the session
  close for a de-facto 17-batch run at merge of batch 40.
- **Zero source regressions** across all 21 batches; every merge
  landed clean.
- **Zero `#[ignore]` attributes** on any `#[test]` at session close
  (verified via `rg -n '^\s*#\[ignore\]' tests/ src/` = 0 hits).
- **Test count evolution.** Session opened with roughly 419 tests
  pre-batch-20; grew to 434 as new witnesses landed through batch 31
  (dual-table +7, fixup-11 +7 + 1 round-trip driver, consolidate +5
  freeze-tests, three meta-witnesses); **held constant at 434 through
  batches 32-40** (catalog work, memos, refactors, chores all
  test-neutral).
- **Batch cadence types.** ~5 scout-only merges (21, 24, 25, 34, 35, 37),
  ~5 combined scout+implement merges (27, 28, 29, 39, 40), ~7
  refactor/impl merges (20, 22, 23, 26, 30, 31, 32, 33), 2 closure-
  acceptance merges (36, 38).
- **Merges per batch.** 1.5-2 depending on whether scout + implement
  landed separately; ~35 merges across the 21 batches on `main`.

## §8 Remaining follow-ups

Five items open at session close, none blocking any consumer of the
async ABI or Phase B suspend/rewind surface.

**§8.1 Residual 2 — `errorContextFromValue` async-side call-site lift.**
- **Cross-reference**: batch 32 §8 residual 2; batch 34 §9 restatement;
  batch 35 §8 item 1; batch 36 §12 residual-2 reclassification;
  `docs/design-async-phase-c-catalog-residuals-sweep.md:238-247`.
- **Gating trigger**: authoring a composed-async fixture that surfaces
  the `errorContextFromValue` dispatch call site (currently no such
  fixture exists).
- **Delivery shape**: analog of Cluster F's `SCHEDULER_FUTURE_NEW_FROM_
  PROMISE_PREFIX` — one needle in `async_present_catalog`, one EQUAL /
  SYNC_IN_ASYNC pair in `CROSS_CATALOG_PAIRS`, one witness enrollment.
- **Est. arc size**: single scout+implement batch when fixture lands.

**§8.2 Cluster H — scheduler-surface scaffolding.**
- **Cross-reference**: batch 34 §9; batch 35 §8 item 2; batch 36 §12
  Cluster H reclassification; `docs/design-async-phase-c-catalog-
  residuals-sweep.md:257-265`; `[[catalog-hoist-at-birth]]` recipe.
- **Gating trigger**: witness enrollment audit that lifts
  `p3_scheduler_prelude_emitted_for_fixture_40_shape` (or a successor)
  into `ASYNC_PRESENT_WITNESS_NAMES` — pre-registered as an escape
  hatch by batch 34.
- **Delivery shape**: async-catalog cluster carrying `CLASS_SCHEDULER_
  TOKEN`, `CLASS_TASK_TOKEN`, `CLASS_WAITABLE_TOKEN`, `CLASS_WAITABLE_
  SET_TOKEN`, `PHASE_C_P3_SCHEDULER_BANNER` — `CLASS_SCHEDULER` earning
  its EQUAL cross-catalog pair via `catalog_common` hoist-at-birth.
- **Est. arc size**: single audit+lift batch.

**§8.3 `CoreType` / `Gc` canon-option consumer at `src/emit/transpile.
rs:3384`.** **STILL OPEN** — new to this session's follow-up list;
surfaced by batch 39 as the unexpected third `TODO(C3+)` that neither
batch 35 §8 nor any prior audit had enumerated.
- **Cross-reference**: `docs/design-async-phase-c-todo-c3-obsolescence.
  md` (batch 39); merge `89e68ec`.
- **Gating trigger**: a `Gc` variant actually being emitted anywhere in
  the transpile pipeline — no fixture surfaces `Gc` today, so the
  consumer arm is genuinely dead code, but the TODO comment is
  intentionally retained as a parked extension point rather than
  deleted as obsolete.
- **Delivery shape**: either (a) delete the TODO if `Gc` is confirmed
  never-to-be-emitted, or (b) implement the consumer arm when a `Gc`-
  emitting fixture is authored.
- **Est. arc size**: bounded scout to make the delete-vs-retain call.

**§8.4 PR-6-runtime micro-arc — workflow YAML + Playwright + browser
blob.**
- **Cross-reference**: batch 37 §9 Path D blockers; batch 38 §11
  reclassification; `docs/design-async-phase-b-pr6-browser-ci.md`
  §Sequencing + §Commit split; `docs/async-migration.md` §Cross-browser
  CI matrix — PR 6.
- **Gating trigger**: cloud-runner access + repo-admin write to
  `.github/workflows/` (both un-executable from a local doc-only
  worktree per batch 37 §9 Path D).
- **Delivery shape**: `.github/workflows/browser-ci.yml` matching the
  design §CI job structure sketch; Playwright wrapper HTML page + `npx
  playwright test` shell-out inside the four skip-stub test fns; root-
  level `package.json` for `npx playwright install --with-deps`; the
  `actions/cache` line keyed by Playwright version; PR 6b (Workerd
  runtime tests split) as a conditional sub-arc if wiring cost exceeds
  ~50 LOC.
- **Est. arc size**: multi-batch cloud-CI arc; not executable from a
  local worktree.

**§8.5 `wasmos-browser` package WIP — ~5 hand-authored files
uncommitted.** Surfaced by batch 40's session-tree drift investigation
as **user-decision scope**, not a defect.
- **Cross-reference**: `[[session-tree-drift]]` memory (batch 40);
  `docs/design-session-tree-drift-batch-40.md`.
- **Files**: uncommitted edits to `examples/wasmos-browser/src/{index,
  index.d.mts, node-smoke, transport-impl, wasmcm-runtime-guest-loader,
  wasmcm-runtime-guest-loader.d.mts}` in the parent worktree,
  timestamped `2026-08-25 18:46`.
- **Gating trigger**: user commits the WIP when ready. The parent
  worktree carries multi-tens-of-KB additions to these first-party
  package sources; the recent commit stream on the same files is a
  legitimate sequence of feature landings.
- **Companion action (optional)**: drop `stash@{0}` (efab627) — a
  stale batch-23 pre-checkout snapshot of a superseded `wasmcm_runtime_
  guest.wasm`. Recommended DROP per batch 40 memory; strictly a user
  decision.

## §9 Pickup guidance for next session

Both parent tasks (Task #5 + Task #6) are formally closed at session
end. The next session picks up on one of the remaining follow-ups OR
pivots to entirely new scope.

**Recommended first action.** Review the §8 follow-up list. Decide
priority based on user's downstream needs; none is time-critical from
the tree's perspective.

**Path suggestions.**

- **Path A — highest-priority follow-up.** Address whichever §8 item
  the user's downstream track most needs. Residual 2 if the fixture is
  worthwhile to author (single-batch effort). Cluster H if scheduler-
  scaffolding matters for a downstream consumer. Item §8.3 if the
  transpile.rs:3384 `Gc` question can be resolved by inspection alone
  (delete-or-retain scout).
- **Path B — user commits `wasmos-browser` WIP.** If the WIP is the
  priority, the user commits `examples/wasmos-browser/src/*.mjs`
  changes directly (no scout arc required; the tree is clean of
  wit-js-bindgen concerns and the WIP is entirely package-local).
- **Path C — entirely new parent task.** If Phase C/D or a different
  track is next (e.g., a new async ABI extension, a new codegen
  target), open a fresh parent task and iterate. The catalog trilogy +
  memory-file rules established in this session apply to any future
  needle-based anti-drift work.

**What the next session inherits cleanly.** 434/0/0 test suite, six
memory files with distilled rules, the 32-pair cross-catalog registry,
the two formal-closure precedents (batches 36 + 38 as templates), the
two-step review-then-closure pattern, the hoist-at-birth rule for
future catalog additions, and the zero-`#[ignore]` invariant on all
`#[test]` items.

**What the next session should read first.** In order:

1. `docs/design-async-phase-c-status-review-batch-35.md` — the Task #6
   comprehensive review + §12 formal acceptance.
2. `docs/design-async-phase-b-status-review-batch-37.md` — the Task #5
   comprehensive review + §11 formal acceptance.
3. This memo — the session close-out (§8 has the full follow-up list
   with gating triggers).
4. The four session-added or session-extended memory files:
   `snapshot-delta-projection-flaw.md`, `consolidate-arc-witness-blast-
   radius.md`, `catalog-hoist-at-birth.md`, `session-tree-drift.md`.

## §10 Cross-links + design doc index

**Design docs touched or authored batches 20-40** (in `docs/`):

- `design-async-phase-c-dual-table-migration.md` (batch 19-20)
- `design-async-phase-c8-runtime-fixup-11.md` (batch 21-22)
- `design-async-phase-c8-runtime-fixup-12.md` (batch 24 — ZERO/9 triage)
- `design-async-phase-c8-consolidate-deserialize-arm.md` (batch 25-26)
- `design-async-phase-c-sync-invariant-meta-witness.md` (batch 27)
- `design-async-phase-c-async-present-catalog.md` (batch 28)
- `design-async-phase-c-cross-catalog-consistency.md` (batch 29)
- `design-async-phase-c-async-present-cluster-f.md` (batch 31)
- `design-async-phase-c-sync-catalog-cluster-f-prime.md` (batch 32)
- `design-async-phase-c-catalog-cluster-g-signatures.md` (batch 33)
- `design-async-phase-c-catalog-residuals-sweep.md` (batch 34)
- `design-async-phase-c-status-review-batch-35.md` (batches 35 + 36)
- `design-async-phase-b-status-review-batch-37.md` (batches 37 + 38)
- `design-async-phase-c-todo-c3-obsolescence.md` (batch 39)
- `design-session-tree-drift-batch-40.md` (batch 40)

**Memory files** (`/Users/zacharywhitley/.claude/projects/-Users-
zacharywhitley-git-wit-js-bindgen/memory/`):

- `snapshot-delta-projection-flaw.md`
- `consolidate-arc-witness-blast-radius.md`
- `catalog-hoist-at-birth.md`
- `session-tree-drift.md`
- `batch-7-design-oversights.md`
- `batch-9-scope-drift-latent-defect-cascade.md`

**Key merge commits — anchor points across the 21 batches**:

- Batch 20 (`8237adb`) — dual-table-migration impl.
- Batch 22 (`198a9c7`) — fixup-11 (fixture-49 e2e).
- Batch 23 (`9f06cda`) — chore + dead-code sweep.
- Batch 24 (`cea326b`) — fixup-12 null-landing.
- Batch 26 (`d5e7019`) — consolidate-deserialize-arm impl.
- Batch 27 (`3c3d67d`) — sync-invariant meta-witness.
- Batch 28 (`e6cacaa`) — async-present meta-witness.
- Batch 29 (`25725c2`) — cross-catalog trilogy complete.
- Batch 30 (`52e807b`) — catalog-common dedup.
- Batch 31 (`c41ec69`) — Cluster F.
- Batch 32 (`4e6d568`) — Cluster F′.
- Batch 33 (`3c39329`) — Cluster G.
- Batch 34 (`acfa4ca`) — residuals sweep.
- Batch 35 (`8fd4cc3`) — Task #6 status review.
- Batch 36 (`fc8dae5`) — Task #6 Path D accepted.
- Batch 37 (`7f5c261`) — Task #5 status review.
- Batch 38 (`252eae5`) — Task #5 Path C accepted.
- Batch 39 (`89e68ec`) — TODO(C3+) obsolescence audit.
- Batch 40 (`e9e3335`) — session-tree drift investigation (baseline for
  this memo).
