# Session-tree drift investigation — batch 40

**Baseline**: `main` at `89e68ec` (merge(refactor): TODO(C3+) obsolescence
audit — 2 obsolete + 1 unexpected still-open (batch 39)).

**Arc scope**: long-deferred housekeeping. Investigate three anomalies
that batches 19, 20, 23, 34 all flagged and never followed up on:

1. `examples/wasmos-browser/src/*.mjs` recurring "modified" surface
2. detached HEAD at `1a3d87a` (batch 23)
3. still-stashed `stash@{0}: On (no branch): batch-23-precheckout:
   unstaged wasmcm_runtime_guest.wasm`

Companion memory: `session-tree-drift.md` (in the project-scoped memory
directory outside the git repo). This memo is the in-repo audit-trail
commit.

## Findings — one line each

- **Anomaly 1 is user WIP, not a build-tool side effect.** Parent
  worktree carries substantial (multi-tens-of-KB) uncommitted edits to
  `examples/wasmos-browser/src/{index,transport-impl,
  wasmcm-runtime-guest-loader,node-smoke}.mjs` + `.d.mts` timestamped
  `2026-08-25 18:46`. Vite has no write path into `src/`; no
  `writeFile*` in the package touches `src/`. Prior-batch hypothesis
  (Vite watcher / build hook) is falsified.
- **Anomaly 2 is a legitimate branch tip, not a stray ref.** `1a3d87a`
  is the tip of `feat/option-e-phase2l13-list-rep-as-handle` (both
  local and `origin/…`); commit message
  `fix(transpile/v23): borrow-vs-own split in per-resource
  rep-as-handle decision`. No cleanup required.
- **Anomaly 3's stash is stale.** `stash@{0}` (efab627, first parent
  `1a3d87a`) contains ONLY a wasm rebuild
  (1 526 155 → 1 571 369 bytes). The file has since been re-committed
  four times on `main`; current committed size at `89e68ec` is
  1 570 391 B (978 B smaller than stashed = a *different, freshly-rebuilt*
  guest). **Recommend DROP** (user decision).

## Detailed size table — Anomaly 1

Recorded at investigation time so future batches can spot-check whether
the WIP has since been committed or discarded without repeating the
investigation.

| file | HEAD size (89e68ec) | parent worktree size | delta |
|---|---:|---:|---:|
| `src/index.mjs` | 2 102 | 3 438 | +64% |
| `src/index.d.mts` | 1 668 | 1 961 | +18% |
| `src/node-smoke.mjs` | 2 678 | 9 395 | +251% |
| `src/transport-impl.mjs` | 49 957 | 84 025 | +68% |
| `src/wasmcm-runtime-guest-loader.mjs` | 69 936 | 125 048 | +79% |
| `src/wasmcm-runtime-guest-loader.d.mts` | (tracked) | 33 506 | modified |

All parent-worktree mtimes: `Aug 25 18:46` — coincident with the batch-23
stash creation. Link counts on the modified files = 1 in the parent
worktree (they've been touched by writes since the git-worktree
hardlink was broken).

## Falsification steps — Anomaly 1

- Grepped `writeFile|writeFileSync|fs.write` under
  `examples/wasmos-browser/` (excluding `node_modules`): zero hits
  outside the package's own read-only paths.
- Read `examples/wasmos-browser/vite.config.mjs`: dev server headers +
  build config only; no plugins that write to `src/`.
- `node-smoke.mjs` and `node-smoke-hooks.mjs` only READ
  `runtime-guest/wasmcm_runtime_guest.wasm`.
- Recent commits on the package (`65e36e0`, `2048ad2`, `d048513`,
  `2801bf2`, `e1b2a29`, …) are legitimate hand-authored feature commits,
  i.e. the package is under active hand development in the parent
  worktree.

## Stash accounting — Anomaly 3

```
stash@{0}: On (no branch): batch-23-precheckout: unstaged
           wasmcm_runtime_guest.wasm
commit efab627e64d985ca89027ab52fdb3d4613f038ff
Merge: 1a3d87a c169984
Date:   Tue Aug 25 18:46:31 2026 -0400

 .../runtime-guest/wasmcm_runtime_guest.wasm  Bin 1526155 -> 1571369 bytes
 1 file changed, 0 insertions(+), 0 deletions(-)
```

Sizes seen at various points on `main`:

| ref | wasm size (B) | commit |
|---|---:|---|
| pre-stash | 1 526 155 | (implicit in `1a3d87a` era) |
| stashed | 1 571 369 | `efab627` (stash tip) |
| `bf280b4` | (rebuilt) | `chore: refresh committed runtime-guest wasm` |
| `3955c4e` | (rebuilt) | `chore: refresh …to include wasm-cm 7000309` |
| `d048513` | (rebuilt) | `feat: wire Wall 28b end-to-end` |
| `7bb7bac` | 1 570 391 | `chore: refresh runtime-guest.wasm` (current) |

Stashed content is superseded. `git show stash@{0}` reveals no other
paths. **Recommend `git stash drop stash@{0}`** — user executes.

## `.gitignore` decision — none

Both drift surfaces are on tracked, first-party files:

- `src/*.mjs` — package public API sources
- `runtime-guest/wasmcm_runtime_guest.wasm` — deliberately committed
  binary (see `7bb7bac`'s message: "Kept in sync so downstream consumers
  pinning to a specific SHA don't fall behind the source")

Ignoring either would break the package. Batch 40 commits no
`.gitignore` change.

## Handling in future sessions (rule)

Codified in the companion memory file `session-tree-drift.md`:

1. Do NOT re-investigate `git status` surfacing modified files in
   `examples/wasmos-browser/src/*.mjs` — it's user WIP.
2. Do NOT `git checkout`/`git reset --hard` those files "to clean up".
3. Isolated worktrees (`.claude/worktrees/…`) already sidestep the WIP
   because they check out from the object store — this is the standard
   scout arc pattern.
4. `stash@{0}` (batch-23 wasm) may be dropped at user's discretion.
   Do NOT pop — it would clobber the current committed guest.

## Constraints honored

- No files in `examples/wasmos-browser/**` were modified by this arc.
- The batch-23 stash was NOT dropped or popped by this arc.
- `1a3d87a` was NOT deleted.
- No Phase B / Phase C source, fixture, snapshot, or test was touched.
- No batch-27..39 catalog artifacts or close-out memos were touched.

## Acceptance

- `cargo build`: clean.
- `cargo test`: 434 / 0 / 0 (unchanged from `89e68ec`).
- Snapshot delta: 0 / 0 (no test files touched).
