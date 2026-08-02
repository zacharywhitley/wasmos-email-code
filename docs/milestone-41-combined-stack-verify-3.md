---
milestone: M41-combined-stack-verify-3
date: 2026-08-02
topic: dropnotice
status: shipped
patches:
  - patches/0061-dropnotice-gate-stats-cadence.patch
scripts:
  - scripts/m33-dropnotice-e2e.sh
examples:
prerequisite_milestones:
  - M40-cadence-stats-surface
  - M40-combined-stack-verify-2
followup_milestones:
summary: |
  Live combined-stack verification of patch 0061 (M40-cadence-stats-
  surface) against the full 61-patch chain. Path A — everything works
  clean, no rebase needed. Patch 0061 was cherry-pick landed on main
  tip 35fefd4 without a fresh full-stack apply on this repo tip; this
  milestone is the first witness that the entire 0001-0061 chain
  applies cleanly against a pristine `81c6c93` upstream/zenoh
  submodule and produces the promised counts: 35/35 dropnotice,
  144/144 full lib, phase-A PASS, clean wasm32-wasip2, clean npm
  build, and a matching `.baseline-hash` fingerprint of
  f73b6e26d43292e6c25afe5bc4b784d02e41c60b5d5f90a8b916f983945cbe04.
---
# Milestone 41 — Combined-stack verification of patch 0061 (M40-cadence-stats-surface)

Status: **shipped** (Path A — no defects observed; verification only).
Closes the coordination gap left by M40-cadence-stats-surface:

> patch 0061 has never been verified live in a full-stack apply.
> It was landed via cherry-pick without re-running
> `scripts/m33-dropnotice-e2e.sh` end-to-end against a clean submodule.

This milestone continues the established `combined-stack-verify-N`
pattern from M38-combined-stack-verify and M40-combined-stack-verify-2:
after each milestone that adds patches to the composed chain, spawn a
verifier that re-applies the FULL patch chain onto a pristine
submodule and re-runs every gate. In the two prior iterations the
verifier repaired defects (M38 rebased 0055 onto 0054; M40 fixed
0059's hunk-header undercount and retargeted 0060's tail-append).
This iteration finds no defects — the direct output of the
M40-cadence-stats-surface agent's post-mortem discipline (patch
generated via `git format-patch`, no hand-authored hunk headers).

Environment: macOS 15 (Darwin 24.5.0), Apple Silicon, fresh worktree
of `tegmentum/zenoh-wasm` at main tip `35fefd4`, upstream Zenoh
1.9.0 submodule pinned at
`81c6c933b6e41d72a05f04c4442ef57717ddc72b`. Rust stable. Full
61-patch chain applied to the submodule.

## TL;DR (Path A — clean composition)

- **Patches 0001-0061 apply cleanly** in numeric order against a
  pristine `81c6c93` `upstream/zenoh` submodule. No fuzz, no
  rejection, no `--reject` files, exit 0 for every `git apply
  --check` and every `git apply`.
- **Patch 0061 hunk-header arithmetic checks out** for all 7 hunks
  (4 in `zenoh/src/api/session.rs`, 3 in
  `zenoh/src/net/tests/regions/dropnotice.rs`). No repeat of the
  M40-combined-stack-verify-2 defect (patch 0059's `+2523,393`
  undercount) — every header's declared new-line count equals
  `context + added` exactly.
- **Composed dropnotice suite passes 35/35**: 5 M33 + 4 M34 + 5 M35
  + 3 M36 + 3+4 M37 + 4 M38 + 3+2 M39 + 2 M40. Both new M40 tests
  observed:
  - `m40_cadence_stats_shows_default_cadence_for_on_capable`
  - `m40_cadence_stats_shows_zero_for_off_variants`
- **Full `zenoh --lib --features "test unstable"` passes 144/144**:
  137 baseline + 5 M39 + 2 M40. Matches the arithmetic in the
  M40-cadence-stats-surface landing note.
- **`scripts/m33-dropnotice-e2e.sh` phase A** — 35/35 with the
  bumped count. The script's `grep -qE "test result: ok\. 35
  passed"` assertion at line 199 was manually merged to expect 35
  in the M40-cadence-stats-surface commit; this is the first live
  witness of that assertion on this repo tip.
- **`cargo check -p zenoh --target wasm32-wasip2 --no-default-
  features --features link-memory` is clean.**
- **`crates/zenoh-wasm-npm-package && npm run build` is clean.**
- **`runtime/wasm/.baseline-hash` matches the trigger fingerprint**
  — recomputing the sha256-of-patch-file-hashes+wit/session.wit
  yields
  `f73b6e26d43292e6c25afe5bc4b784d02e41c60b5d5f90a8b916f983945cbe04`,
  bit-identical to the stored value. No trigger-set drift.

## Patch 0061 hunk-header audit

The M40-combined-stack-verify-2 milestone recorded a specific
composition failure mode: patch 0059 declared `@@ -2523,5 +2523,393
@@` while its body contained 5 context + 390 added = 395 new lines,
and `git apply` silently truncated the last two lines
(`+    );` + `+}`) yielding a syntactically invalid Rust file.
This verifier applies the same arithmetic check to patch 0061
before running any downstream gate.

Recomputed hunk math (context + added = declared new-count; context
+ removed = declared old-count):

| # | Header                          | ctx | add | rm | body_old | body_new | verdict |
|---|---------------------------------|----:|----:|---:|---------:|---------:|---------|
| 1 | `-1404,30 +1404,46 @@`          |  12 |  34 | 18 |       30 |       46 | OK      |
| 2 | `-1449,8 +1465,11 @@`           |   6 |   5 |  2 |        8 |       11 | OK      |
| 3 | `-1483,7 +1502,7 @@`            |   6 |   1 |  1 |        7 |        7 | OK      |
| 4 | `-1491,13 +1510,20 @@`          |  12 |   8 |  1 |       13 |       20 | OK      |
| 5 | `-2709,16 +2709,21 @@`          |  12 |   9 |  4 |       16 |       21 | OK      |
| 6 | `-2813,7 +2818,9 @@`            |   6 |   3 |  1 |        7 |        9 | OK      |
| 7 | `-3119,3 +3126,257 @@`          |   3 | 254 |  0 |        3 |      257 | OK      |

Every hunk header's arithmetic is internally consistent. This is
the direct consequence of the M40-cadence-stats-surface landing
discipline documented in its re-spawn note: patch generated with
`git format-patch` rather than hand-authored, eliminating the
class of undercount that killed M40-combined-stack-verify-2.

## Patch 0061 / patch 0060 interaction

Patches 0060 (M40-nat-impl-phase4 preceding this — no, wait:
patch 0060 is M39-gate-outcome-widen per the file naming; patch
0061 is M40-cadence-stats-surface) and 0061 both touch
`zenoh/src/net/tests/regions/dropnotice.rs`. The interaction to
audit is whether 0061's hunks are pinned to line offsets that
0060's tail-append could invalidate.

- Patch 0060's tail-appending hunk lands at line 2915 (per the
  M40-combined-stack-verify-2 rebase) and adds 207 new lines,
  extending the file's tail to line 3122 (2915 + 207 - context).
- Patch 0061's hunks in dropnotice.rs are:
  - `@@ -2709,16 +2709,21 @@` — 4-line-removed, 9-line-added
    edit INSIDE `m39_gate_stats_correlates_router_truth` (destructures
    the 2-tuple to a 3-tuple in the wasm-side snapshot walk). This
    is a pre-existing function from patch 0059, sitting at the
    same offsets both before and after patch 0060 lands. No
    conflict.
  - `@@ -2813,7 +2818,9 @@` — 1-line-removed, 3-line-added edit
    INSIDE `m39_gate_stats_sorted_by_face_id` (same destructure
    update). Same pre-0060 function; same stable offsets.
  - `@@ -3119,3 +3126,257 @@` — tail-append AFTER
    `m39_non_capable_still_wins_over_per_face_override_zero`
    (the last function patch 0060 introduced). Header targets
    line 3119, which is where 0060's tail-append terminates.
    Perfect stack ordering.

Composition is stable under this order because patch 0061 was
authored on a base where patches 0058-0060 (post-M40-combined-
stack-verify-2 fixes) were already applied. The author regenerated
the patch after landing 0060; the offsets baked in are
correct-by-construction.

## Verification transcript

Fresh worktree, submodule reset to pristine Zenoh 1.9.0
(`81c6c93`), then apply patches 0001-0061 in numeric order.

### Apply

```
$ bash apply-all.sh 2>&1 | tail
OK: patches/0055-dropnotice-per-task-retune.patch
OK: patches/0056-session-drop-notice-gate-stats.patch
OK: patches/0057-dropnotice-per-face-cadence-override.patch
OK: patches/0058-face-dead-code-allow.patch
OK: patches/0059-gate-audit-integration-test.patch
OK: patches/0060-gate-outcome-widen-per-face-override.patch
OK: patches/0061-dropnotice-gate-stats-cadence.patch
----- FAIL=0 LAST=patches/0061-dropnotice-gate-stats-cadence.patch
```

All 61 patches apply cleanly. No `--check` refusals, no `--reject`
files.

### Build

```
$ cargo build -p zenoh --features "test unstable" --lib \
    --manifest-path upstream/zenoh/Cargo.toml
   ...
warning: method `new_transport_unicast_wrapped` is never used
   --> zenoh/src/net/routing/gateway.rs:597:19
   ...
warning: `zenoh` (lib) generated 1 warning
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 51.84s
```

One remaining warning: `Gateway::new_transport_unicast_wrapped`.
Pre-existing and OUT of scope for M39-dead-code-audit (both the
M38-combined-stack-verify and M40-combined-stack-verify-2 landing
docs note this — the ledger row "M39-dead-code-audit's 4 warnings
silenced" is still confirmed; this warning is a separate site not
covered by patch 0058).

### Dropnotice targeted run

```
$ cargo test -p zenoh --features "test unstable" --lib \
    --manifest-path upstream/zenoh/Cargo.toml \
    -- net::tests::regions::dropnotice --test-threads=1

running 35 tests
...
test net::tests::regions::dropnotice::m40_cadence_stats_shows_default_cadence_for_on_capable ... ok
test net::tests::regions::dropnotice::m40_cadence_stats_shows_zero_for_off_variants ... ok
...
test result: ok. 35 passed; 0 failed; 0 ignored; 0 measured; 109 filtered out; finished in 9.13s
```

Composition: 5 M33 + 4 M34 + 5 M35 + 3 M36 + 3+4 M37 + 4 M38 +
3+2 M39 + 2 M40 = **35**. Both new M40 tests present and passing.

### Full lib run

```
$ cargo test -p zenoh --features "test unstable" --lib \
    --manifest-path upstream/zenoh/Cargo.toml
   ...
test result: ok. 144 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.01s
```

Matches the arithmetic: 137 baseline + 3 M39-gate-audit-integration
+ 2 M39-gate-outcome-widen + 2 M40-cadence-stats-surface = **144**.

### E2E phase A

```
$ M33_RUN_PROBE=0 bash scripts/m33-dropnotice-e2e.sh
[m33-e2e] step 1: preflight
  ok: cargo, node, npm, node v22.15.0
  ok: patch 0050 canary present
  ...
  ok: patch 0060 canary present
  ok: patch 0061 canary present
[m33-e2e] step 3: build the npm package
  ok: package built + M33 artifacts present
[m33-e2e] phase A: Rust dropnotice integration tests
[m33-e2e]   --- rust-tests tail ---
test result: ok. 35 passed; 0 failed; 0 ignored; 0 measured; 109 filtered out; finished in 9.03s
[m33-e2e]   phase A OK (35/35 dropnotice tests passed — 5 M33 + 4 M34 + 5 M35 + 3 M36 + 3+4 M37 + 4 M38 + 3+2 M39 + 2 M40)

m33-dropnotice e2e OK
```

The script's phase-A assertion (`grep -qE "test result: ok\. 35
passed"`) at line 199 of `scripts/m33-dropnotice-e2e.sh` was
manually merged with the M40-cadence-stats-surface landing commit
`35fefd4` to expect 35 tests. This is the first live pass of that
assertion.

### wasm32-wasip2 check

```
$ cargo check -p zenoh --target wasm32-wasip2 \
    --no-default-features --features link-memory \
    --manifest-path upstream/zenoh/Cargo.toml
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 46.15s
```

Clean.

### npm build

```
$ (cd crates/zenoh-wasm-npm-package && npm run build)
> @tegmentum/zenoh-wasm@0.1.0-alpha.2 build
> tsc -p tsconfig.json
```

Clean. Patch 0061's TS-wrapper widening (`DropNoticeGateStat.cadenceMs:
bigint` required field) type-checks.

### Wasm baseline fingerprint

The `.baseline-hash` file at `crates/zenoh-wasm-npm-package/
runtime/wasm/.baseline-hash` is NOT a sha256 of the wasm binary
bytes — it is a fingerprint computed over the patch chain and the
WIT surface (see `crates/zenoh-wasm-npm-package/scripts/regen-
runtime.sh` function `_m26_compute_trigger_fingerprint`):

```sh
{
    for _p in $REPO_ROOT/patches/*.patch; do
        (cd $REPO_ROOT && shasum -a 256 "patches/$(basename $_p)")
    done
    (cd $REPO_ROOT && shasum -a 256 wit/session.wit)
} | LC_ALL=C sort | shasum -a 256 | awk '{print $1}'
```

Recomputed locally on this worktree:

```
$ bash compute-fp.sh
f73b6e26d43292e6c25afe5bc4b784d02e41c60b5d5f90a8b916f983945cbe04
```

Stored `.baseline-hash`:
`f73b6e26d43292e6c25afe5bc4b784d02e41c60b5d5f90a8b916f983945cbe04`.

Byte-identical. Zero drift on the trigger-set fingerprint — the
patch files + `wit/session.wit` this verifier composed match the
set the M40-cadence-stats-surface landing agent stamped into the
baseline.

Note on the raw wasm-binary sha256: `session.core3.wasm` bytes
hash to `c8148a51cc93fb895acd7fcb6d176d22b03c1c7d78f874bc0f27197bd
79f18f7` (from the committed blob at 35fefd4). That is a separate
value from the `.baseline-hash` trigger fingerprint and is not
tracked in the repo — the "wasm baseline" in the M40 retro's
prose refers to the trigger-set fingerprint that gates the regen
wipe, not the binary sha256.

## Ledger

| Item                                              | Result                                     |
| ------------------------------------------------- | ------------------------------------------ |
| Patches 0001-0061 apply clean                     | OK (no fuzz, no rejection)                 |
| Patch 0061 hunk-header arithmetic (7 hunks)       | All OK                                     |
| `cargo build -p zenoh --lib`                      | OK (1 pre-existing dead-code warning only) |
| Dropnotice suite (35 tests)                       | 35/35                                      |
| Both new M40 tests present + passing              | Confirmed                                  |
| Full `zenoh --lib` suite                          | 144/144                                    |
| `scripts/m33-dropnotice-e2e.sh` phase A           | PASS                                       |
| `cargo check --target wasm32-wasip2`              | clean                                      |
| `npm run build` in zenoh-wasm-npm-package         | clean                                      |
| `.baseline-hash` trigger fingerprint match        | `f73b6e26...` (bit-identical to stored)    |
| Wire-protocol delta from patch 0061               | zero (router-internal + WIT-shape-only)    |

## Followup pointers

None. Patch 0061 composes cleanly against the full 0001-0060 stack
with zero rebase needed. The M40-cadence-stats-surface author's
discipline (patch generated with `git format-patch`, not hand-
authored hunk headers) prevented recurrence of the class of defect
that killed patch 0059 in M40-combined-stack-verify-2.

If a future patch adds hunks to `zenoh/src/net/tests/regions/
dropnotice.rs` after patch 0061's tail-appended M40 tests, the
next tail-append target is line ~3383 (line 3122 from 0060's tail
+ 207 from 0061's = 3126 + 257 - 0 = 3383). A future
`M42-combined-stack-verify-4` would repeat this drill and update
that offset.
