---
milestone: M77-act-probe-workflow
date: 2026-08-02
topic: ci
status: shipped
patches:
scripts:
  - scripts/act-local.sh
examples:
prerequisite_milestones:
  - M70-integration-probe
  - M72-act-local-ci
followup_milestones:
summary: |
  Ships `.github/workflows.disabled/m70-probe.yml` — a GitHub Actions
  workflow that drives the M70 full-surface Node.js integration probe
  (`scripts/m70-full-surface-e2e.sh`) on every push / PR / manual
  dispatch. Runnable both against real GitHub Actions (once the repo
  goes public and workflows move back out of `.disabled/`) and
  locally through `nektos/act` via the M72 wrapper — the wrapper
  gains a `--probe` shortcut that expands to
  `-W m70-probe.yml -j m70-probe`.
---
# Milestone 77 — CI workflow driving the M70 full-surface probe

## Problem

M70 (`docs/milestone-70-integration-probe.md`) shipped a full-surface
Node.js integration probe exercising the 14 public-API phases across
M44-M68. It runs in ~5s against a real `zenohd` and closes the "no
automated test exercises the shipped Zenoh 1.9.0 wasm-target surface"
gap.

M72 (`docs/milestone-72-act-local-ci.md`) moved every GitHub workflow
to `.github/workflows.disabled/` so GitHub Actions consumes zero
minutes while the repo is private, and shipped `scripts/act-local.sh`
to drive those workflows locally via `nektos/act`.

The missing piece: no workflow file drove the M70 probe. When the
repo goes public — or when a maintainer runs `act` locally — nothing
automated the probe invocation. M70's own "Followup" bullet flagged
this as pending CI wiring.

## Solution

### 1. `.github/workflows.disabled/m70-probe.yml`

New workflow. Shape mirrors the existing `throttled-stress.yml`
"build zenohd + run probe" pattern:

- **Trigger** — `push` on main, `pull_request` on main,
  `workflow_dispatch`. The probe is the widest wasm-runtime surface
  guard we have; running it on every event pays for itself the first
  time it catches a M44-M68 regression.
- **Runner** — `ubuntu-latest` (same as the rest of the CI matrix;
  passwordless not required — this workflow has no sudo needs).
- **Timeout** — 30 min. Covers a cold-cache zenohd release build
  (~10-15 min worst case) + npm install + probe (~5s) + jitter.
  Warm rust-cache runs land in ~6-8 min end-to-end.
- **Concurrency** — `cancel-in-progress: true` keyed on
  `${{ github.workflow }}-${{ github.ref }}` so pushing a fixup
  supersedes the in-flight run.
- **Steps** —
  1. `actions/checkout@v4` with `submodules: recursive` (needs
     `upstream/zenoh`).
  2. Apply patches `patches/00*.patch` via the M41 4-way state
     check — distinguishes "applies clean", "already applied", and
     "indeterminate" (which fails loudly rather than silently
     skipping, per the pre-M41 silent-skip bug documented in
     `docs/milestone-41-throttle-canary-fix.md`).
  3. `actions/setup-node@v4` at Node 22 with npm cache keyed on
     `crates/zenoh-wasm-npm-package/package-lock.json`.
  4. `dtolnay/rust-toolchain@stable` + `Swatinem/rust-cache@v2` with
     workspace list `[".", "upstream/zenoh"]` and a cache key that
     includes `hashFiles('patches/00*.patch')` — so a patch change
     busts the zenohd cache and cannot silently mask a patch
     regression.
  5. `cargo build --release --package zenohd --manifest-path
     upstream/zenoh/Cargo.toml`.
  6. `npm install --no-audit --no-fund` in `crates/zenoh-wasm-npm-package/`
     (picks up the `ws` devDep M70 added).
  7. `bash scripts/m70-full-surface-e2e.sh` with `M70_ZENOHD_BIN`
     pointing at the release build so the script skips its own
     would-be `cargo build`.
  8. `actions/upload-artifact@v4` of `/tmp/m70-full-surface-e2e-*/`
     on failure only (14 day retention) — successful runs don't
     upload anything.

### 2. `scripts/act-local.sh --probe` shortcut

Extended the M72 wrapper with a `--probe` flag that expands to
`-W m70-probe.yml -j m70-probe` before the wrapper's existing
`-W <bare-name>` -> `.github/workflows.disabled/<name>` resolution
runs. The bare form (`scripts/act-local.sh -W m70-probe.yml`)
continues to work — the shortcut is convenience for the primary use
case (pre-push local run).

## Usage

```
# Locally via act (from M72 wrapper)
scripts/act-local.sh --probe                            # M77 shortcut
scripts/act-local.sh -W m70-probe.yml -j m70-probe      # equivalent
scripts/act-local.sh -W m70-probe.yml --list            # enumerate jobs

# Once the repo goes public + M72 wrapper's gh-actions-enable.sh flips
# workflows back to .github/workflows/, GitHub Actions fires the
# workflow on every push/PR automatically — no config change needed
# to the workflow file itself (byte-identical move).
```

## Verification

Testable in the agent worktree:

- `actionlint .github/workflows.disabled/m70-probe.yml` — clean.
- `python3 -c 'import yaml; yaml.safe_load(open(...))' ` — clean YAML.
- `act -W .github/workflows.disabled/m70-probe.yml --list` — lists
  the `m70-probe` job with `push,pull_request,workflow_dispatch`.
- `scripts/act-local.sh --probe --list` — verified via `bash -x`
  trace that `--probe` expands to
  `-W .github/workflows.disabled/m70-probe.yml -j m70-probe --list`
  and hands off to `act`.
- `bash -n scripts/act-local.sh` — shell syntax clean; no new
  shellcheck issues from the M77 diff (the pre-existing SC2012 on
  the listing branch is untouched).

Not testable in the agent worktree (documented for followup):

- **Actual `act` container run** — requires Docker / OrbStack /
  colima not installed in the agent env. A maintainer with a
  container runtime running should invoke
  `scripts/act-local.sh --probe` once before this ships to verify
  the workflow completes green under act's container image
  (`catthehacker/ubuntu:act-latest` per M72's `.actrc`) — expected
  runtime ~15-25 min the first time as the container downloads the
  Rust toolchain fresh.
- **Actual live GitHub Actions run** — the repo is private with
  workflows moved to `.disabled/`. When the M72
  `gh-actions-enable.sh` flip is run, the m70-probe workflow will
  fire on every push / PR automatically.

## Coordination

- Parallel M75 + M76 touch upstream WIT / JS. This milestone is
  CI-only (single new workflow file + wrapper flag + docs) with no
  runtime overlap.

## Followup

- First-run under `act` on a maintainer machine to confirm cold-
  cache runtime matches the 30 min timeout with headroom; adjust
  the timeout if the ubuntu-latest cold cargo pull is slower than
  the estimate above.
- Once GitHub Actions is re-enabled, add this workflow's status
  badge to README alongside the M31 nightly badge — the M70 probe
  passing on `main` is the most compressive "is the wasm public
  surface healthy today?" signal we have.
