---
milestone: M72-act-local-ci
date: 2026-08-02
topic: ci
status: shipped
patches:
scripts:
  - scripts/act-local.sh
  - scripts/gh-actions-enable.sh
examples:
prerequisite_milestones:
followup_milestones:
summary: |
  Local CI via nektos/act while the repo is private. Moved all 7
  GitHub workflow files from `.github/workflows/` to
  `.github/workflows.disabled/` so GitHub Actions cannot trigger
  them (zero Actions minutes consumed). Shipped `.actrc` +
  `scripts/act-local.sh` wrapper so `act` reads workflows from the
  disabled directory directly. `scripts/gh-actions-enable.sh` flips
  back to `.github/workflows/` when the repo goes public.
---
# Milestone 72 — act for local CI (GitHub Actions off while private)

## Problem

The repo is private and consuming zero Actions minutes is preferable
to running (and potentially failing on) CI-triggered workflows that
also leak private-repo state via badge fetches, unmerged PRs, and
similar surfaces. Meanwhile local pre-push CI is still useful — we
have 7 workflow files worth of coverage.

## Solution

### 1. Disable GitHub Actions by directory rename

`.github/workflows/*` → `.github/workflows.disabled/*` (git mv).
GitHub Actions ONLY scans `.github/workflows/` — not subdirectories,
not sibling directories. Moving the files sideways is a hard-off
switch with zero content changes.

### 2. Ship `.actrc` with sensible defaults

Repo-root `.actrc` pins the runner image to the medium
`catthehacker/ubuntu:act-latest` (~500MB — covers actionlint,
node, cargo, python) and forces `--container-architecture linux/amd64`
so amd64 images run correctly under Rosetta on Apple Silicon.

### 3. Ship `scripts/act-local.sh` wrapper

Resolves `-W <bare-name>` to `.github/workflows.disabled/<name>`
so callers type:

```
scripts/act-local.sh -W ci.yml --list
scripts/act-local.sh -W ci.yml -j e2e-node
```

instead of the long path. Falls back to `.github/workflows/` if
someone has re-enabled Actions (via the flip script below).

Preflight: warns if act isn't installed or no container runtime is
running. Doesn't block — lets act's own error message drive.

### 4. Ship `scripts/gh-actions-enable.sh` — one-shot flip

When ready to go public:

```
scripts/gh-actions-enable.sh --commit
```

Renames `.github/workflows.disabled/` → `.github/workflows/` and
commits. Nothing else needs to change — the workflow files are
byte-identical.

## Prerequisites

- **act** — `brew install act` (macOS) or see
  https://nektosact.com/installation/
- **container runtime** — one of:
  - Docker Desktop
  - OrbStack (macOS, recommended: fastest cold start)
  - colima (`brew install colima && colima start`)

## Usage

```
# List what's runnable
scripts/act-local.sh

# List jobs in a specific workflow
scripts/act-local.sh -W ci.yml --list

# Dry-run (see the plan without executing)
scripts/act-local.sh -W ci.yml --dryrun

# Run one job
scripts/act-local.sh -W ci.yml -j e2e-node

# Run the whole workflow
scripts/act-local.sh -W ci.yml
```

## Verification

- Wrapper `-W ci.yml --list` correctly shows all 5 CI jobs:
  regen-canary, full-round-trips, e2e-node, e2e-browser, package.
- Wrapper warns cleanly when no container runtime is present.
- Zero content changes to any workflow file — just the directory
  move.

## Followup

- Add `.actrc` overrides for slow workflows (throttled-stress
  needs the `full` image ~20GB; `-W throttled-stress.yml
  -P ubuntu-latest=catthehacker/ubuntu:full` per invocation).
- Once the repo goes public, delete the two helper scripts
  (`act-local.sh`, `gh-actions-enable.sh`) or keep them for
  local pre-push CI runs. Nothing else needs to change.
