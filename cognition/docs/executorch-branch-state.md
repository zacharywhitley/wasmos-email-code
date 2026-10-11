# feat/add-executorch-family — branch state + perf-commits placement

Snapshot taken 2026-08-11. Investigation only; no branch state was
changed by writing this doc.

## TL;DR

- The branch is the cognition-side mirror of a **separate ExecuTorch
  initiative** driven out of `~/git/executorch-wasm/` (peer session
  `executorch-wasm-57`). It exists to receive three new crates and a
  new WIT package that make ExecuTorch the third Layer-1 primitive
  (siblings: `host:onnx-runtime`, `host:tvm-runtime`).
- **No ExecuTorch content has been committed yet.** All ExecuTorch
  files are staged but uncommitted in the working tree (concurrent
  peer's mid-flight upstreaming).
- The **6 commits** the branch carries ahead of main are ALL perf /
  bench work from this session (Zachary), unrelated to ExecuTorch.
- The branch is **not on origin** and **no PR is open**.
- **Recommendation: (C) move the perf commits off this branch and
  onto main directly**, and leave `feat/add-executorch-family` for
  only-ExecuTorch changes. Rationale in §5.

## 1. What the branch is for

`feat/add-executorch-family` adds ExecuTorch as the third ML Layer-1
primitive in cognition's ADR-0004 shape, alongside the shipped
`host:onnx-runtime@0.1.0` and `host:tvm-runtime@0.1.0` families.

The authoritative source is a separate repository:
**`/Users/zacharywhitley/git/executorch-wasm/`** (README.md, 350+
lines). That repo is the source of truth for the initiative; the
cognition branch is the downstream landing zone for the same three
crates + WIT package, upstreamed so the cognition workspace can build
them.

Scope in the working tree (all `A` / staged, none committed):

- `wit-packages/host-executorch-runtime/` — new WIT package
  (`host:executorch-runtime@0.1.0` primitive interface, README).
- `wit/deps/host-executorch-runtime/executorch-runtime.wit` — symlink /
  copy of the above into cognition's wit-deps walk.
- `crates/executorch-runtime-native/` — native Rust embedder wrapping
  the `executorch` crate v0.12.0 (which wraps ExecuTorch C++ 1.4.0
  through `cxx`). Verified compiles with `EXECUTORCH_RS_LINK=0`; 7
  unit tests pass. Requires ExecuTorch C++ install for real execute.
- `crates/wasi-nn-executorch-component/` — Layer-2 wasm satisfier for
  `wasi:nn@0.2.0-rc-2024-10-28`.
- `crates/inference-provider-executorch/` — Layer-2 wasm satisfier for
  `tegmentum:ai/inference`.
- `docs/host-executorch-runtime-plan.md` — 314-line design doc.
- Working-tree edits to `wit/world.wit`, `scripts/compose.sh`,
  `Cargo.lock`, `README.md` (workspace wiring).

Cross-repo positioning is the same shape as cognition's ORT / TVM
families: one native embedder + two portable Layer-2 satisfiers.

## 2. Who is driving

- **Concurrent peer session:** `executorch-wasm-57` — working out of
  `~/git/executorch-wasm/` and staging the mirrored files into
  cognition. All ExecuTorch content in the working tree is that
  peer's uncommitted work; do NOT touch it.
- **This session (perf):** was on `main` doing perf / bench work,
  landed on `feat/add-executorch-family` mid-session (reflog HEAD@{6}
  shows `checkout: moving from main to feat/add-executorch-family` at
  the branch cut) and made 6 perf commits on top.
- **Committer identity** for both streams: `Zachary Whitley
  <zachary.whitley@tegmentum.ai>` (the Tegmentum email is what git
  uses; user's `mail@zacharywhitley.com` is the CLAUDE.md preferred
  address for authored artifacts).

## 3. Commit graph

Branch base (merge-base with main):

    3231632 perf(tvm): plumb GUEST-CONSTANTS-BULK-UPLOAD Option 1, gated OFF by default

Branch tip: `7b30df4`. Main tip: `3231632` (identical to base — main
has not moved).

All 6 commits ahead of main are perf / bench, oldest first:

| Hash | Subject | Files |
|------|---------|-------|
| `0e25c40` | docs(perf): sync max_abs_delta tolerance 5e-3 -> 1e-2 per shipped gate | `docs/perf-mitigation-plan.md`, `docs/tvm-webgpu-tail-nondeterminism-investigation.md` |
| `023d4db` | docs(perf): capture 4-false-prediction meta-pattern + investigation guardrails | `docs/perf-mitigation-plan.md`, `docs/perf-prediction-patterns.md` (new) |
| `6549484` | feat(bench): add INFLECT_BENCH_COLD_OF_DAY pre-flight for reproducible cold measurements | `scripts/bench-wasi-nn-ort-webgpu.sh` |
| `636bafc` | docs(perf): reject WGSL-COMPILE-CACHE after cold-of-day measurement | `docs/ort-104s-bench-investigation.md`, `docs/perf-mitigation-plan.md` |
| `8aa0312` | feat(adopt/speech): allowlisted env-var passthrough for bench-time gate flips | `web/src/runtime/speech.js` |
| `7b30df4` | docs(perf): verify GUEST-CONSTANTS-BULK-UPLOAD ceiling at load-avg 42-95 | `docs/perf-mitigation-plan.md`, `docs/tvm-vmcreate-parse-investigation.md` |

None of the six touches any ExecuTorch file. All six are pure perf /
bench work that logically belongs to the perf mitigation stream on
main.

## 4. Remote / PR state

- Branch is **not on origin**: `git ls-remote origin
  refs/heads/feat/add-executorch-family` → empty.
- **No PR** is open with `feat/add-executorch-family` as head, and no
  cognition PR (open or closed) matches the search `executorch`.
- No executorch-tagged issues on the repo either.
- `gh` is authenticated as `zacharywhitley` with full scopes.

## 5. Recommendation for the perf commits: **(C) rebase off**

Three options were on the table (per brief):

- **(A) Stay on `feat/add-executorch-family`** — perf ships to main
  only when ExecuTorch merges.
- **(B) Cherry-pick perf commits to main directly** — leaves duplicate
  perf commits on both branches until the branch is rebased.
- **(C) Move the perf commits off this branch onto main; leave
  `feat/add-executorch-family` for only-ExecuTorch changes.**

**Pick (C).** Reasoning:

1. **Zero coupling.** None of the 6 perf commits touches any
   ExecuTorch file — trivially portable, will fast-forward or cherry
   onto main without conflict.
2. **Scope mismatch.** ExecuTorch is a multi-week, multi-repo
   initiative: separate `executorch-wasm/` repo, 314-line design doc,
   three new crates, new WIT package, a native embedder that needs a
   from-source ExecuTorch C++ install (+ clang, per-backend CMake
   toggles) before end-to-end can even be smoke-tested. Nothing about
   ExecuTorch is committed on the branch yet. Coupling perf to that
   initiative delays perf to main indefinitely.
3. **Branch identity is already wrong.** Right now every committed
   change on `feat/add-executorch-family` is perf work — the branch
   name lies about its contents. Moving perf off restores truth in
   naming for when the peer's staged ExecuTorch files land as
   commits.
4. **(A) rejected:** hostage-taking; (B) rejected: the branch has no
   independent value with perf removed via cherry-pick — the same
   commits would need to be dropped from the branch later anyway,
   which is the same work as (C) done now.

### How (C) would be executed (do not run this from investigation)

Because the branch's committed content IS the perf work and NOTHING
ELSE is committed, the mechanical shape is a straight fast-forward:

    # from any workdir with clean git; requires stashing the peer's
    # uncommitted ExecuTorch files first, or coordinating with the
    # peer to have them re-stage after the move
    git checkout main
    git merge --ff-only feat/add-executorch-family   # main -> 7b30df4
    git checkout -B feat/add-executorch-family main  # branch back to main tip
    # peer re-applies staged ExecuTorch files here, commits them as
    # the real first commit of the branch

Or, if the peer's uncommitted state must be preserved verbatim:

    git checkout main
    git cherry-pick 0e25c40..7b30df4   # 6 commits, no conflicts expected
    git branch -f feat/add-executorch-family main  # discards perf commits;
                                                    # peer's index survives

The second form must be run by someone who owns the coordination with
`executorch-wasm-57`. This investigation deliberately did not touch
git state.

## 6. Notable observations

- The 4-commit count in the original brief undercounts by 2 — commits
  `6549484` (INFLECT_BENCH_COLD_OF_DAY pre-flight) and `636bafc`
  (WGSL-COMPILE-CACHE rejection) landed after the brief was written.
- The branch was NOT rebased under us; base is stable at `3231632`
  and main tip matches that base.
- Pre-existing conflicts on `Cargo.lock` / `web/test/runtime.test.mjs`
  mentioned in the brief are not visible in `git status` (both files
  show plain `M`, not `UU`). Nothing to resolve; `git commit --only`
  used below to keep the doc commit surgical.
- The `feat/add-executorch-family` branch exists only locally in
  cognition; if anyone force-pushes over the top, `git reflog` should
  preserve the perf commits — but pushing to origin before the
  perf-off move would broadcast the mislabelled state.
