# Phase B PR 6 CI — status review + close-out plan (batch 37)

Baseline: `main` at `fc8dae5` (merge of batch 36 — formal Task #6 closure).
Verified via `git log -1 --oneline` on branch entry.

This memo is meta-only. No source, fixture, snapshot, or CI-config edits.
Its purpose is to produce a comprehensive close-out review of Task #5
(Phase B PR 6 CI parent) so the next session can pick up cleanly and know
exactly what remains before Task #5 can be declared complete. It mirrors
the shape of `docs/design-async-phase-c-status-review-batch-35.md` (the
analogous review of the sibling parent Task #6) so the two close-out
memos read as a matched pair.

## §1 Executive summary

**What Task #5 covers.** Task #5 (Phase B PR 6 CI parent) is the umbrella
arc that stands up a per-browser CI job matrix for the Phase B
suspend/rewind surface (`--async-fallback={jspi,asyncify,dual}`), replacing
the Node-only simulated non-JSPI signal (`delete WebAssembly.Suspending`)
with real Chromium / Firefox / WebKit / Workerd runs. Its output is
`docs/design-async-phase-b-pr6-browser-ci.md` (the design), the
`tests/asyncify-browser.rs` skeleton (four env-gated skip-stub tests),
and — as designed but deferred — a `.github/workflows/browser-ci.yml`
GitHub Actions matrix with a Playwright driver.

**Where it started.** PR 6 was scoped as the last (deferred) PR in the
Phase B track from the earliest revision of `docs/design-async-phase-b.md`
(§Sequencing item 6). The Phase B track landed PRs 1-5 across the tail of
2026-Q2 into 2026-Q3 (`_SUSPENSION_BACKENDS` registry, wiring reverse-
lookup, Asyncify backend + wasm-opt integration, Dual layout, docs +
migration). PR 6's design + skeleton landed together on 2026-08-20 as
commit `de43839` (merge of `039273d` design + `a0df1b9` skeleton).

**Where it stands now (baseline `fc8dae5`).** The design doc is present
(204 LOC), the test skeleton is present (86 LOC, 4 skip-stub tests),
`docs/async-migration.md` §Cross-browser CI matrix — PR 6 documents the
deferred status to callers, and `docs/design-async-phase-b.md` §Sequencing
item 6 carries the 2026-08-20 amendment noting the design + skeleton
landed and the workflow is still deferred. `tests/asyncify-browser.rs`
compiles under `--features asyncify`, produces `skip: ...` output on every
host, and keeps the default CI green. No `.github/workflows/*.yml` exist;
the repo has no `.github/` directory at all. Upstream GitHub API confirms
zero workflows registered (`gh api repos/tegmentum/wit-js-bindgen/actions/
workflows` → `{"total_count":0,"workflows":[]}`).

**One-sentence recommendation.** Task #5 (Phase B PR 6 CI) is
**essentially complete for the scope stated in its title** — "cross-browser
CI matrix (**design + skeleton**)" — because Task #19 (identical title,
marked completed) landed exactly that deliverable in batch anchor
`de43839`; the recommended close-out is **Path C (declare Task #5
completed based on Task #19 landing + current CI state)** with the actual
GitHub Actions workflow + Playwright harness reclassified as a separate
follow-up micro-arc (Task #NN-D — "PR 6 runtime — Playwright harness +
`.github/workflows/browser-ci.yml`") that is genuinely un-executable in a
local doc-only session (requires repo-admin permissions for
`.github/workflows/`, ~1.5 GB Playwright browser blobs per matrix cell,
and real cloud runners to prove the matrix green).

## §2 Task #5 + related-task inventory

The in-repo task-tracker is not a file — task numbers appear only as
scattered `Task #NN` citations in design docs. Enumerating what's
resolvable for Phase B / PR 6 / CI matrix:

| Task # | Title / cited role                                                     | Status inferred from tree                                              |
|--------|------------------------------------------------------------------------|------------------------------------------------------------------------|
| #5     | Phase B PR 6 — cross-browser CI matrix (design + skeleton) [parent]    | in_progress by tracker; **content-complete per title** at `de43839`    |
| #19    | Phase B PR 6 — cross-browser CI matrix (design + skeleton) [same]      | **completed** — landed as `de43839` (batch anchor)                     |
| #16    | Phase B export auto-wrap follow-up (`docs/design-async-phase-b-export-autowrap.md`) | LANDED (design) — separate from PR 6 CI, part of Phase B track |

The identical-title collision between #5 and #19 suggests #5 was the
parent bucket opened when PR 6 was scoped, and #19 was the actual work
ticket that landed the design + skeleton. #19 was closed on landing; #5
was left `in_progress` by inertia (no explicit "close parent when child
lands" hook in the tracker).

**Not visible as tracker numbers, but part of the PR 6 conceptual scope:**

- The un-authored `.github/workflows/browser-ci.yml` (design section
  §CI job structure in `docs/design-async-phase-b-pr6-browser-ci.md`,
  lines 128-161).
- The un-implemented Playwright wrapper HTML page + `npx playwright test`
  shell-out that the four skip-stub test fns in `tests/asyncify-browser.rs`
  would call into.
- The un-implemented Workerd probe (design §Browser matrix + §Risks flag
  the potential "PR 6b — Workerd runtime tests" split if wiring cost is
  high).

These are the natural "PR 6 runtime" scope — see §9 Path C for
reclassification.

**What Task #19 landing actually delivered** (verified via
`git show de43839 --stat` = `--- 2 files, 290 insertions ---`):

1. `docs/design-async-phase-b-pr6-browser-ci.md` (+204 LOC) — full
   design: Playwright-from-Node runner decision, browser matrix table,
   test shape sketch, CI job YAML sketch, risks, sequencing, commit
   split spec.
2. `tests/asyncify-browser.rs` (+86 LOC) — feature-gated skeleton with
   four `#[test]` fns (`browser_asyncify_round_trip_{chromium,firefox,
   webkit,workerd}`) each reading `WIT_JS_BINDGEN_BROWSER` and printing
   `skip: <reason>` when the value doesn't match.

## §3 CI configuration coverage matrix

Enumerating every CI-related config artifact in the tree at baseline:

| Artifact                                | Present? | Runs what                                                                          |
|-----------------------------------------|----------|------------------------------------------------------------------------------------|
| `.github/workflows/*.yml`               | **No**   | Zero workflows. No `.github/` directory exists at all.                              |
| `.gitlab-ci.yml`                        | **No**   | Not applicable — repo is on GitHub (`origin` = `github.com/tegmentum/wit-js-bindgen`). |
| `.circleci/`                            | **No**   | Not applicable.                                                                      |
| `.tool-versions`                        | Yes      | asdf/mise/rtx pins for external CLI tools: `wasm-tools 1.254.0`, `wit-bindgen 0.44.0`, `wasmtime 46.0.1`. Not CI-per-se — informational for local dev. |
| `rust-toolchain.toml`                   | Yes      | Rust toolchain pin. Not CI-per-se — used by every build.                            |
| `Cargo.toml` `[package.metadata]` hooks | No       | No CI-triggering metadata. `asyncify` and `component-model-p3-extended` features are build gates, not CI hooks. |
| `xtask/` CI runner                      | No       | No `xtask` crate; `scripts/` contains only the Option E microbench (`bench-option-e-transpiled.mjs`). |
| Upstream GitHub Actions registration    | **No**   | `gh api repos/tegmentum/wit-js-bindgen/actions/workflows` returns `total_count: 0`. |

**Signal.** CI is effectively "developer-local `cargo test`" today. There
is no upstream automation gating merges. The single test-suite invariant
(434/0/0) is enforced only by convention on each session's landing arc.
PR 6's whole reason-to-exist is to add the *first* real CI signal to the
repo — and it hasn't shipped yet.

## §4 Cross-browser test coverage

Enumerating test suites with browser or engine targets:

| Test file                          | Tests | Backend gate                                                       | Enforced in CI? |
|------------------------------------|-------|--------------------------------------------------------------------|-----------------|
| `tests/jspi.rs`                    | 6     | JSPI globals present (Node 26+); shape tests always run            | No (no CI)      |
| `tests/asyncify.rs`                | 41    | Node on PATH + `--features asyncify` for the round-trip test       | No (no CI)      |
| `tests/asyncify-browser.rs`        | 4     | `WIT_JS_BINDGEN_BROWSER` env var + `--features asyncify`           | No (no CI; skips today) |
| `#[cfg(target_arch = "wasm32")]` gated tests | 0 | Nothing in `src/` or `tests/` uses this gate                     | No              |
| Playwright / puppeteer / wdio      | 0     | None in `tests/` or `examples/wasmos-browser/`                     | No              |

**Skip discipline.** Both `tests/jspi.rs` and `tests/asyncify.rs` use a
`print skip line, then return;` pattern (no `#[ignore]`), so a missing
prerequisite is visible in the log without silently disabling the test.
`tests/asyncify-browser.rs` inherits this pattern exactly — the four
skip-stub fns print `skip: WIT_JS_BINDGEN_BROWSER != <engine>; implement
in Phase B PR 6 — see docs/design-async-phase-b-pr6-browser-ci.md`. This
is intentional per the design doc (§Test shape) and referenced in
`docs/design-async-phase-c-status-review-batch-35.md` §9 as the model
skip pattern.

**Enforced-in-CI vs manual.** All four browser-matrix cells are *manual*
today — a developer wanting to exercise the browser leg would have to
implement the Playwright harness locally before setting the env var. The
skeleton compiles and prints skip lines, which is exactly what Task #19's
design specifies for the "landed but not yet runtime-wired" state.

## §5 `examples/wasmos-browser/` audit

`examples/wasmos-browser/` is an **active** JS package
(`@tegmentum/wasmos-browser`, version 0.1.0, MIT-Apache-2.0) that ships as
a browser-side boot scaffold for wasm-cm's runtime-guest. It has ~30 files
(loader, transport shim, embedder-callbacks, form-recovery example,
smoke-package sub-project), a real `package.json` with `dev`/`build`/
`preview` (Vite) + `test:node-smoke` scripts, and vendored
`wasmcm_runtime_guest.wasm` binaries.

**Recent activity** (`git log --oneline -- examples/wasmos-browser/ | head
-20`) shows ~20 commits in the trailing session window: multi-driver
isolation, per-boot transport isolation, driver introspection wrappers,
JSPI wall clearing, wasm-cm runtime-guest binary refreshes. This is
sustained functional development, not vestigial.

**Relation to Phase B PR 6 CI: none, structurally.** The package is a
runtime consumer that boots the runtime-guest inside a real browser page,
which is a superset of "does JSPI work on real Chrome" that PR 6 would
verify. In practice, if PR 6's Playwright harness landed, it could
piggy-back on the same Vite dev server pattern
`examples/wasmos-browser/vite.config.mjs` already uses — but the design
doc chose a *tempdir + wrapper HTML* strategy (§Test shape) that is
independent of the example package. The batch-35 §8 item 5 flagged
"intermittent `examples/wasmos-browser/*` diffs plus the batch-23 stash"
as session-tree drift housekeeping, which batch 36 (§12) explicitly
deferred as a separate housekeeping arc.

**Verdict.** `examples/wasmos-browser/` is production-shape and evolving,
but it is **not on the critical path for Task #5**. PR 6 landing does not
touch it; PR 6 runtime landing may or may not eventually converge on the
same Playwright + Vite pattern, but the design deliberately chose a
minimal wrapper-page strategy to avoid coupling. There are no PR-6-owned
TODOs in the directory (single TODO in `README.md:132` is a caller-facing
provider-dispatch placeholder, unrelated to CI wiring).

## §6 Design docs related to Phase B

Phase B design-doc constellation at baseline (`ls docs/design-async-
phase-b*.md`):

| Doc                                                     | LOC   | Status vs Phase B track                                                |
|---------------------------------------------------------|-------|------------------------------------------------------------------------|
| `docs/design-async-phase-b.md`                          | 1828  | Parent design; PR 1-5 landed narrative + PR 6/7 deferred amendments    |
| `docs/design-async-phase-b-critique-correctness.md`     | 326   | Adversarial critique; blockers folded back into parent design          |
| `docs/design-async-phase-b-critique-tests.md`           | 223   | Adversarial critique; test-plan gaps folded back into parent design    |
| `docs/design-async-phase-b-export-autowrap.md`          | 478   | Follow-up PR 7 design (task #16); design landed, implementation TBD    |
| `docs/design-async-phase-b-pr6-browser-ci.md`           | 204   | Follow-up PR 6 design; design + skeleton landed at `de43839`           |
| `docs/design-async.md` (parent-of-parents)              | —     | Does not exist. Phase B/C narrative is distributed across the two parent docs. |

**What's covered vs referenced-but-not-executed** for Phase B:

- **Covered end-to-end**: PRs 1-5 (registry, wiring, Asyncify backend +
  wasm-opt, Dual layout, docs + migration). All landed with tests
  (`tests/jspi.rs`, `tests/asyncify.rs`), snapshot invariants, and
  caller-facing guides.
- **Design-only, skeleton landed**: PR 6 (this memo's subject).
- **Design-only, no skeleton**: PR 7 export auto-wrap — design landed
  (`docs/design-async-phase-b-export-autowrap.md`), but the emitter's
  detect-and-wrap pass and the `_driver.invoke` at emit time is not yet
  wired. Separately-tracked under task #16; not in Task #5's scope.

## §7 CI health assessment

**Is CI currently green on main?** N/A — there is no CI. `gh run list
--repo tegmentum/wit-js-bindgen --limit 5` returns empty; `gh api
repos/tegmentum/wit-js-bindgen/actions/workflows` returns `total_count:
0`. The tree has no `.github/` directory.

**Known-flaky browser-matrix tests?** N/A — the four browser-matrix cells
are skip-stubs that always return early with a printed `skip: ...` line.
Zero flake surface because zero real work.

**Any target disabled/broken?** All four (chromium / firefox / webkit /
workerd) are in the same skip-stub state; none is more or less broken
than the others. `tests/asyncify.rs` and `tests/jspi.rs` — the Node-side
Phase B tests — are all green at baseline (contributing to the 434/0/0
suite tally).

**Baseline test-suite state.** 434 passed / 0 ignored / 0 failed, per
`cargo test -q` at merge of batch 36. Verified again post-arc in §10.

## §8 Non-CI-matrix follow-ups tied to Task #5

Sweep of TODO / FIXME / XXX comments in files touched by PR 6:

- `tests/asyncify-browser.rs`: zero TODOs. The four `IMPL_NOTE`
  references (`"implement in Phase B PR 6 — see docs/design-async-
  phase-b-pr6-browser-ci.md"`) are the intentional skip-line references,
  not TODOs to fix.
- `docs/design-async-phase-b-pr6-browser-ci.md`: zero TODOs — the doc is
  a specification, not a scratch pad. The follow-up work is enumerated in
  §Sequencing + §Commit split, not as inline TODOs.
- `examples/wasmos-browser/README.md:132`: one TODO ("wire your
  provider's dispatch here") — caller-facing placeholder, unrelated to
  CI wiring.

**Incomplete browser-target coverage.** All four cells (chromium /
firefox / webkit / workerd) are stubs. No incremental partial coverage
exists.

**Housekeeping items that would prevent close-out of Task #5.** None,
because the task title ends "…(**design + skeleton**)" and both landed.
If the task were retitled "…full runtime landing", the housekeeping list
would balloon to:

1. Add `.github/workflows/browser-ci.yml` matching the design §CI job
   structure sketch.
2. Add a Playwright wrapper HTML page + `npx playwright test` shell-out
   inside the four test fns.
3. Add a root-level `package.json` for `npx playwright install --with-
   deps <browser>`.
4. Decide the WebKit-vs-Safari caveat (design §Risks) and the Workerd-
   split call (potential "PR 6b — Workerd runtime tests").
5. Add `actions/cache` on `~/.cache/ms-playwright` keyed by Playwright
   version.

These are all *runtime* follow-ups; none belong to the "design +
skeleton" scope of #5/#19.

## §9 Recommendation for close-out

Four candidate paths considered:

- **Path A — address any surfaced runtime gap.** Not applicable. The
  audit surfaced no defect in the landed design + skeleton. The four
  skip stubs behave exactly as designed; the design doc is internally
  consistent and cross-links correctly to `docs/async-migration.md`
  §Cross-browser CI matrix — PR 6 and `docs/design-async-phase-b.md`
  §Sequencing item 6.
- **Path B — address `examples/wasmos-browser/` drift as prerequisite.**
  Rejected. §5 established that the package is not on the critical path
  for Task #5. The drift is a real housekeeping concern (batch 36 §12
  item 5 already scoped it as a separate arc), but it is not blocking.
- **Path C — declare Task #5 completed based on Task #19 landing +
  current CI state.** The natural close-out given the identical titles
  of #5 and #19 and #19's completed status.
- **Path D — needs more scope than can be closed in-session; identify
  blockers.** Applies if Task #5 is reinterpreted as "PR 6 full runtime"
  rather than "PR 6 design + skeleton". Under that reading the blockers
  are (i) repo-admin permission to add `.github/workflows/`, (ii)
  ~1.5 GB per-browser Playwright blob downloads pinning CI cache
  eligibility, (iii) real cloud runners to prove the matrix green, none
  of which are executable in a local doc-only arc.

**Recommended: Path C.** Rationale:

1. **Task #5 and Task #19 share an identical title** ending
   "(design + skeleton)". #19 is marked completed; the natural
   interpretation is #5 = parent bucket of #19, closable on child
   landing.
2. **Task #19's landing (`de43839`) delivered both artefacts named in
   the title** — the 204-LOC design doc and the 86-LOC skeleton with
   forward-compat env-gate wiring. No design or skeleton work remains.
3. **The design doc's `Sequencing` + `Commit split` sections
   explicitly separate "design + skeleton" from "workflow file"** (see
   design doc §CI job structure: "designed here, landed as follow-up").
   The "landed as follow-up" clause is the natural handle for a separate
   Task #NN-D.
4. **The eventual PR-6-runtime work cannot be started in-session** — no
   `.github/` write permission is exercised from a local worktree, and
   the Playwright browser-blob download + cache setup + workflow
   validation is a live-CI exercise. Even if we forced the workflow
   file into a branch here, we could not observe it green.
5. **Test suite at 434/0/0** with zero PR-6-owned defects. The four
   skip-stubs are exactly what a "design + skeleton" close-out should
   leave behind.

Concrete close-out actions (for the user, not for this arc):

- Mark Task #5 (Phase B PR 6 CI parent) complete in the task tracker.
- File Task #NN-D "PR 6 runtime — Playwright harness +
  `.github/workflows/browser-ci.yml`" as a follow-up.
- File Task #NN-E "PR 6b — Workerd runtime tests split (if wiring cost
  exceeds ~50 LOC per design §Risks)" as a conditional follow-up under
  #NN-D.
- Optionally file Task #NN-F "`examples/wasmos-browser/` session-tree
  drift housekeeping" if the batch-36 §12 item 5 deferral needs its own
  tracker slot.

If the user prefers Path D — treating Task #5 as full-runtime-landing —
the blockers are enumerated in the Path D bullet above; **no local arc
can close them** without cloud-runner access + repo-admin write to
`.github/workflows/`.

## §10 Cross-links + memory files

**Analogous close-out precedent.**

- `docs/design-async-phase-c-status-review-batch-35.md` — the batch-35
  review that produced the parallel §1-§11 shape for Task #6 (Phase C
  P3 async ABI). Cited throughout this memo as the shape template.
- `docs/design-async-phase-c-status-review-batch-35.md` §12 (added by
  batch 36) — formal Path D acceptance for Task #6, the model for
  "explicit-close acceptance" of a status-review's recommendation. The
  analogous acceptance for Task #5 would append a §11 Closure to this
  memo in a batch-38 follow-on, following the batch-36 pattern
  (`chore/task-5-closure` branch, `merge(docs): close out Task #5
  (Phase B PR 6 CI) — batch 37 Path C accepted (batch 38)`).

**PR 6 doc constellation** (touched by this memo):

- `docs/design-async-phase-b.md` §Sequencing item 6 + §Amendments log
  (2026-08-20 amendment).
- `docs/design-async-phase-b-pr6-browser-ci.md` (the design under review).
- `docs/design-async-phase-b-critique-tests.md` §Gap 9a — the
  originating critique that identified cross-browser as the "whole
  justification for the feature" gap.
- `docs/async-migration.md` §Cross-browser CI matrix — PR 6 — the
  caller-facing deferred-status note.

**Memory files** (`~/.claude/projects/-Users-zacharywhitley-git-wit-js-
bindgen/memory/`):

- `[[snapshot-delta-projection-flaw]]` — not exercised by this arc (no
  fixture / snapshot / runtime code touched).
- `[[batch-9-scope-drift-latent-defect-cascade]]` — not exercised
  (no fallback-path activation surface in-scope).
- `[[batch-7-design-oversights]]` — not exercised.

None of the standing memory rules trigger for a meta-only review arc;
the batch stays clean of the memory-consultation ledger.

**Key merge commits (anchor points, PR 6 track)**:

- Design + skeleton landing: `de43839` (merge; 2026-08-20).
- Design commit: `039273d`.
- Skeleton commit: `a0df1b9`.
- Batch 36 (baseline for this memo): `fc8dae5` (Task #6 formal closure).

## §11 Closure (batch 38 — formal acceptance)

On merge of this memo's follow-on closure arc (batch 38, branch
`chore/task-5-closure`, baseline `main` at `7f5c261`), Task #5 (Phase B
PR 6 CI parent) is formally declared **completed**. Batch 37's §9
recommendation — Path C — is accepted without modification.

- **Path C formally accepted.** Task #5 and Task #19 share an identical
  title ending "(design + skeleton)"; Task #19's landing at anchor
  `de43839` delivered exactly the two artefacts named in the shared
  title — the 204-LOC design (`docs/design-async-phase-b-pr6-browser-
  ci.md`) plus the 86-LOC feature-gated skeleton
  (`tests/asyncify-browser.rs`). Task #5 is the parent bucket, closable
  on the child's landing.

- **PR-6-runtime work reclassified.** The remaining Phase B PR 6 runtime
  scope (`.github/workflows/browser-ci.yml`, Playwright wrapper page,
  root-level `package.json` for `npx playwright install`, browser-blob
  cache setup, matrix-green validation) is reclassified as follow-up
  micro-arc "PR 6 runtime — Playwright harness +
  `.github/workflows/browser-ci.yml`" (future Task #NN-D successor of
  #5). Genuinely un-executable in-session — requires real cloud runners
  for matrix validation and repo-admin write to `.github/workflows/`,
  neither of which is exercisable from a local doc-only worktree.

- **Sibling-parent close-out symmetry.** Batch 36 (merge `fc8dae5`,
  `docs/design-async-phase-c-status-review-batch-35.md` §12) closed
  Task #6 (Phase C P3 async ABI parent) under Path D; this batch-38 arc
  closes the sibling parent Task #5 under Path C. The session reaches a
  clean full-parent close-out state — no `in_progress` parent tasks
  remain.

- **Session-tree drift remains open.** The `examples/wasmos-browser/*`
  drift housekeeping (§5 confirmed scope-orthogonal to Task #5; batch 36
  §12 item 5 already scoped it as its own arc) is **not** gated by this
  closure and belongs to its own future housekeeping micro-arc.

- **Baseline invariant.** `cargo test -q` remains at 434/0/0 across the
  batch-38 acceptance. No source, fixture, snapshot, or CI-config edits;
  memo §11 addition only.
