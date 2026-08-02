---
milestone: M69-cleanup-submodule
date: 2026-08-02
topic: process
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M68-scope-cleanup
followup_milestones:
summary: |
  Reset upstream/zenoh submodule + reapply patches 0001-0049. Cleans
  up the DropNotice residue left in the submodule working tree by
  M44-dropnotice-remove (which deleted the patch files from
  `patches/` but didn't reset the submodule's applied state).
  Eliminates 2 dead-code warnings and drops removed test files
  (regions/dropnotice.rs, regions/pubsub_invariants.rs,
  tests/live_config.rs).
---
# Milestone 69 — Submodule cleanup

## What happened

M44-dropnotice-remove deleted the DropNotice patch files (0050-0062)
from `patches/`, but the submodule's applied state was not reset.
This left:

- `regions/dropnotice.rs` — added by patch 0050, still present
- `regions/pubsub_invariants.rs` — added by patch 0041 but with
  DropNotice-related test additions from later patches
- `tests/live_config.rs` — added by patch 0044
- 4 dead-code warnings on `Face::{install,clear}_drop_notice_*`
  methods (from patch 0054, still applied)

## Fix

Purely local operation:

```
cd upstream/zenoh
git reset --hard HEAD
git clean -fdx

cd ../..
for p in patches/00[0-4]*.patch; do
    git apply --directory=upstream/zenoh/ "$p" || {
        echo "FAIL: $p"; exit 1;
    }
done
```

Applied 48 patches (0001 through 0049) cleanly. Zero warnings after.

## No main-repo changes

M69 is doc-only in the main repo — the submodule's working tree is
not tracked as source. `apply-patches.sh` in CI already does this
correctly (applies whatever's in `patches/` fresh); this milestone
just brought the local worktree into sync.

## Followup

The pre-existing `apply-patches.sh` (or equivalent) in CI already
handles this correctly on every fresh checkout. This milestone is
about ensuring the local dev experience is clean too — no leftover
warnings from deleted patches.

## Verification

- `cargo component check --target wasm32-wasip2` in
  `crates/zenoh-wasm-session-component`: **0 warnings** (was 2 before).
- No changes to committed files in main repo.
