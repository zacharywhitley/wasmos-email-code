# Contributing to wasmos

## Working with parallel background agents

`wasmos` is often worked on by several AI coding agents running
concurrently in the **same working tree**. The default git-staging
habits humans use in a single-editor workflow do not survive that,
and the failure modes are subtle. This section documents the two
patterns that have bitten us and the rules that avoid them.

### Pattern 1 — Concurrent-staging race

**What fails.** Two agents are editing disjoint parts of the tree.
Both use `git add -A`, `git add .`, or `git add ':(top)'` to stage
their work. The index is process-wide, not per-agent. If agent B
runs `git add -A` between agent A's `git add` and A's `git commit`,
A's commit sweeps B's files in too. B either sees its work
mysteriously already committed on someone else's branch, or its
follow-up commit becomes an empty diff, or the two agents end up
in a `reset --soft` / re-stage recovery dance whose outcome depends
on interleaving.

Cleanup (`git reset --soft HEAD~1`, unstage the foreign files,
re-commit) is possible but fragile — one wrong path spec and the
sibling agent's work is orphaned in the working tree with no commit
containing it.

**Concrete history in this repo.**

- `02644b3` — `feat(adapter-js): real wasmos:runtime/http …` had
  to be recommitted after being unbundled from a concurrent adapter
  batch. The recommit message notes it re-lands work that got swept
  into a sibling agent's commit.
- `aef2b2f` — `feat(adapter-wasmtime): …` is the sibling recovery
  landing paired with `02644b3` — same event, opposite side.
- `084c938` — `fix(examples): un-exclude 13 cargo-component guests
  from workspace`. This is the *successful* shape: a single agent,
  a single commit, thirteen files added atomically with an explicit
  path list. No race, no recovery.

**The rules.** In priority order:

1. **Never use `git add -A`, `git add .`, or `git add ':(top)'`
   when other agents may be running.** These stage the entire
   working tree, including files you did not create.
2. **Stage by explicit path**, ideally rooted at your crate or doc
   directory: `git add crates/adapter-wasm-cm/src/lib.rs
   crates/adapter-wasm-cm/wit/world.wit …`. `git add
   crates/adapter-wasm-cm/` is acceptable when the entire crate is
   yours; `git add crates/` is not.
3. **After `git add`, verify what is actually staged before you
   commit.** Run `git diff --cached --stat` (or
   `scripts/verify-staged.sh`) and confirm every file listed is
   one you intended to include. This is the last line of defense
   against a sibling's file that snuck in via a too-broad path.
4. **Escalate to isolation when the fine-grained approach is not
   enough.** If your task genuinely needs `git add -A` (e.g. a
   codegen step that emits into an unpredictable set of paths), do
   the work in a `git worktree add` or on a branch nobody else is
   touching. Do not paper over the race with retry logic.

### Pattern 2 — Self-inflicted "environmental interference"

**What fails.** An agent Edits a file, then runs a shell command
(often `sed -i`, `perl -pi`, or a formatter it invokes itself)
against the same file, then Edits the file again. The second Edit
sees content that no longer matches what the agent believes it
wrote. The agent misreads this as "something in the environment
reverted my change" — LSP, formatter-on-save, a linter, a sibling
agent — and starts hunting the wrong bug.

The diagnostic from the incident that surfaced this pattern:
**the "revert" was self-inflicted**, produced by the agent's own
intervening shell command between Edit calls. No linter, no
formatter-on-save, no LSP process, and no sibling agent touched
the file. (What other tools were or were not running was not
independently audited; the specific finding is that the observed
edit-loss episode had a fully self-contained cause.)

**The rules.**

1. **Do not mix `Edit` and text-rewriting shell commands (`sed`,
   `perl -pi`, `awk -i inplace`, formatter CLIs) against the same
   file within a single task** unless you are deliberately handing
   the file off from one to the other and re-reading between
   steps. Pick one and stay in it.
2. **When an Edit "reverts", `git diff` the file first.** If the
   diff shows your prior change is missing, the file was changed
   by *some* prior write in this session — including your own.
   Check your own recent tool calls before blaming the environment.
3. **Blame the environment last, not first.** In this tree, the
   default assumption should be that unexpected file state is
   self-inflicted or sibling-inflicted (Pattern 1), not
   tool-inflicted.

### Helpers

- `scripts/verify-staged.sh` — one-line wrapper around
  `git diff --cached --stat` plus a foreign-path warning. Run
  before every commit when siblings may be active. Delegates to
  `scripts/wit-lint.sh` when any `.wit` file is staged.
- `scripts/wit-lint.sh <file.wit> ...` — WIT reserved-keyword
  identifier lint. Catches bare-identifier bugs (`from: id`,
  `stream: stream-id`, `resource: option<string>`, etc.) that
  would break `bindgen!`. Covers line-start fields, mid-line
  fields, and function params. Shared by verify-staged.sh, the
  pre-commit hook, and CI.
- `make check-wit` — fast local WIT-parse guard. Runs
  `cargo check -p wasmos-runtime` (no Docker) forcing every
  `bindgen!` to parse the full `wit/deps/**` tree. Complements
  the identifier lint: syntactic vs semantic guard.
- `make install-hooks` — opt-in per clone. Points git at
  `.githooks/` so the `pre-commit` hook fires on any commit that
  touches a `.wit` file, running both the identifier lint and
  the parse guard. Bypass with `SKIP_WIT=1` (both),
  `SKIP_WIT_LINT=1` / `SKIP_WIT_PARSE=1` (individual), or the
  standard `git commit --no-verify`.
- The `wit-hygiene` CI job runs the same lint against every
  `.wit` file in the tree (not just staged) and the same parse
  guard on every PR — belt-and-suspenders for anything that slips
  past the pre-commit path.

## Commit style

[Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/).
No mentions of the tooling that produced the commit (agent name,
model, "generated by …") and no emoji in commit messages.

## ADRs

New architectural decisions land as
`docs/adr/NNNN-slug.md`, incrementing the four-digit prefix. See
`docs/adr/ADR-0007-websocket-capability.md` for current template shape.
Workflow-scoped ADRs (like the one covering the rules above) live
in the same sequence — the sequence is the project's decision log,
not a code-only log.
