# ADR-0008 — Parallel-agent git hygiene: explicit-path staging

- **Status:** Accepted
- **Date:** 2026-07-26
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `CONTRIBUTING.md` §"Working with parallel background agents"
  (the operational rules this ADR ratifies),
  `scripts/verify-staged.sh` (helper the rules call out)
- **Related commits:**
  `02644b3` (adapter-js recommit after unbundling),
  `aef2b2f` (adapter-wasmtime recovery, paired with 02644b3),
  `084c938` (13 guest examples in a single atomic commit — the
  successful shape)

## Context

`wasmos` is developed by multiple AI coding agents that frequently
run **in parallel against the same working tree**. Two failure
patterns have surfaced with enough frequency to be worth
codifying rather than rediscovering.

**Pattern 1 — concurrent-staging race.** The index
(`.git/index`) is a single process-wide file, not per-agent. When
agent A and agent B both use broad-scope staging commands
(`git add -A`, `git add .`, `git add ':(top)'`) and their
staging + commit sequences interleave, A's commit can sweep in
files B staged for its own commit. Downstream cleanup with
`git reset --soft HEAD~1` is possible but the outcome depends on
exact interleaving — commits `02644b3` and `aef2b2f` are the
recovery pair from one such event, and the commit messages
reference the unbundling. Commit `084c938`, by contrast, landed
thirteen guest example crates in a single atomic commit with an
explicit path list — no race, no recovery, no re-commit needed.

**Pattern 2 — self-inflicted "environmental interference."** An
agent using `Edit` interleaved with an in-place text-rewriting
shell command (`sed -i`, `perl -pi`) against the same file
observed its prior Edit "revert" and misattributed the change to
a linter / formatter / LSP / sibling agent. The change was in
fact produced by the agent's own intervening shell command. This
ADR does not attempt to prove no other tool ever touches a file
— it merely records the finding that the incident that motivated
the rule had a fully self-contained cause, and orients the
default hypothesis accordingly.

## Decision

Adopt the operational rules documented in
`CONTRIBUTING.md` §"Working with parallel background agents"
as the project's git-hygiene contract for agent contributions.

The load-bearing rules are:

1. **Explicit-path staging only.** No `git add -A`, no
   `git add .`, no `git add ':(top)'` when other agents may be
   running in the same tree. Stage by concrete path, ideally
   rooted at the crate or doc directory the agent owns
   (`git add crates/adapter-wasm-cm/…`).
2. **Verify the staged set before committing.** Run
   `git diff --cached --stat` (or the wrapper at
   `scripts/verify-staged.sh`) and confirm every listed path is
   intentional. Any unexpected path is a foreign file caught
   before it becomes a bad commit.
3. **Isolate rather than paper over.** When explicit paths are
   genuinely infeasible (unpredictable codegen outputs, for
   instance), use `git worktree add` or a private branch — do
   not add retry logic around the shared index.
4. **Do not mix `Edit` with in-place text-rewriting shell
   commands against the same file within one task.** Pick a
   single write channel per file per task. When a change appears
   to have reverted, `git diff` first and audit the agent's own
   recent tool calls before blaming the environment.

## Consequences

Positive:

- **Concurrent agents are safe by default.** Explicit-path
  staging removes the write-side race entirely; the
  before-commit `--cached --stat` check is a cheap belt for the
  cases explicit paths still didn't cover (e.g. a `crates/` prefix
  that was too broad).
- **Recovery events shrink.** No more `git reset --soft HEAD~1`
  → unstage foreign paths → re-commit sequences per incident.
  Estimated saving from history: two to three per multi-agent
  push.
- **Debugging faster.** Rule 4 collapses a class of "the tools
  reverted my code" investigations to a `git diff` and a scroll
  through the tool-call log.

Negative / accepted trade-offs:

- **Slightly more typing per commit.** `git add crates/foo/src`
  is longer than `git add -A`. Cost is trivial next to a single
  recovery event.
- **Rules are convention, not enforcement.** No pre-commit hook
  blocks `git add -A` — such a hook would false-positive on
  legitimate solo-agent flows and on human contributors working
  in isolation. `scripts/verify-staged.sh` is opt-in.
- **Diagnostic humility.** Rule 4 tells agents to default to
  "self-inflicted" when a change appears reverted. This is
  correct for the incident that produced it and correct as a
  first hypothesis; a future incident may find a real
  environmental cause. The rule orients the search, it does not
  prohibit the finding.

## Non-goals

- **Enforcement in CI.** A CI check that a commit's diff matches
  a claimed path set is possible but adds signal only after the
  bad commit exists. The value is at author time.
- **Per-agent index locking.** Git's index is a shared file by
  design; introducing external locking to serialize concurrent
  agents undoes the reason agents are running in parallel in the
  first place. Isolation via worktree is the supported form.
- **Prescribing worktree layout.** When to escalate to a
  worktree is an agent-level judgement call; this ADR names the
  escalation, not a policy for triggering it.

## Rollout

- `CONTRIBUTING.md` at repo root — operational rules, agent-facing.
- `docs/adr/ADR-0008-parallel-agent-git-hygiene.md` (this file) — the
  decision record.
- `scripts/verify-staged.sh` — the helper the rules refer to. Opt-in.

No source-tree or WIT changes; the tooling here is documentation
+ one shell helper. Nothing to gate a release on.
