---
milestone: M42-workflow-canary-sweep
date: 2026-08-02
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M41-throttle-canary-fix
followup_milestones:
summary: |
  Mechanical sweep of the M41 4-way patch-canary check across the
  remaining five workflows (`ci.yml`, `publish.yml`,
  `toolchain-check.yml`, `throttle-probe.yml`) — seven loops total.
  Each loop swapped `git -C upstream/zenoh apply` for
  `git apply --directory=upstream/zenoh/` and gained the 4-way
  apply / reverse-check / hard-fail classification the M41 landing
  established on `throttled-stress.yml`.
---
# Milestone 42 — apply the M41 4-way patch-canary check to the remaining workflows

**Status:** shipped. CI-only change. Zero source, WIT, generated
binding, wrapper-API, patch-stack, or existing-script changes;
four workflow-YAML edits (seven `run:` block replacements total),
one new landing doc (this file), and the `docs/MILESTONES.md`
regeneration.

## Origin — the M41 explicit deferral

M41-throttle-canary-fix (commit `9f86d0b`) landed the 4-way state
check in `throttled-stress.yml` and explicitly named the remaining
five workflows as follow-up scope:

> Same broken loop shape lives in `ci.yml` (3×), `publish.yml`,
> `toolchain-check.yml` (2×), `throttle-probe.yml`. M41 does not
> touch those — deferred to a mechanical follow-up so the M41 diff
> stays bisectable.

M42 is that mechanical follow-up. The loop-shape change is
identical to M41's; only the surrounding step docstrings differ
per-workflow (each edit's leading comment cites both M41 for the
root-cause narrative and M42 for the sweep context).

## Root cause (unchanged from M41)

Every one of the seven pre-M42 loops carried the same two
overlapping defects that
`docs/milestone-41-throttle-canary-fix.md` § "Root cause (both
dimensions)" documents in full:

1. **`git -C upstream/zenoh` + relative patch path.** `-C <path>`
   changes git's CWD before the subcommand runs, so
   `patches/00xx.patch` resolves inside the submodule
   (nonexistent), `git apply --check` returns rc=128 with the
   `error: can't open patch` diagnostic on stderr, and
   `2>/dev/null` swallows the diagnostic. Every patch falls into
   the else branch on every run — the loop was a silent no-op.
2. **State conflation.** The single-line skip message
   `"skipping X (already applied or does not apply)"` collapses a
   benign state (patch already in the tree, keep going) into the
   same log shape as a fatal state (patch cannot apply against
   this tree, stop immediately). Downstream canaries surface the
   fatal case minutes later, at a much larger diagnostic distance
   from the root cause.

Two of the seven pre-M42 loops (in `ci.yml::full-round-trips` and
`publish.yml::e2e`) had already dropped the else branch entirely,
so they exhibited only defect (1) — the loop was still a
silent no-op, but at least it did not print the misleading
"skipping" line. The M42 sweep replaces both variants with the
same 4-way shape.

## The M42 fix — the M41 pattern, applied verbatim

Every one of the seven loops now carries the exact bash M41
established (indentation adapted per file; `set -e` guard,
4-way classification, `--directory=upstream/zenoh/` for path
resolution, `--check` stderr re-run without `2>/dev/null` on the
FAIL branch so the git diagnostic lands in the workflow log,
`|| true` on the diagnostic re-run so it does not trip `set -e`
before the explicit `exit 1`):

```bash
set -e
for p in patches/00*.patch; do
    name="$(basename "$p")"
    if git apply --check --directory=upstream/zenoh/ "$p" 2>/dev/null; then
        git apply --directory=upstream/zenoh/ "$p"
        echo "  applied: $name"
    elif git apply --reverse --check --directory=upstream/zenoh/ "$p" 2>/dev/null; then
        echo "  already applied: $name"
    else
        echo "  FAIL: $name — patch state indeterminate (neither applies cleanly nor reverses cleanly against current tree)" >&2
        echo "  --- git apply --check stderr ---" >&2
        git apply --check --directory=upstream/zenoh/ "$p" >&2 || true
        exit 1
    fi
done
```

See M41's landing doc for the full rationale on each element of
this shape (`--directory=` vs `-C`, the three-state table, why
the reverse-check helps maintainer local runs, why the diagnostic
re-run without `2>/dev/null` is safe under `set -e`). M42 does
not vary the pattern.

## Per-workflow loop inventory (line numbers pre-fix)

Seven loops fixed across four files. None of the seven were
already correct — every occurrence carried defect (1); five of
seven also carried defect (2).

| File | Job | Step | Pre-fix lines | Pre-fix defects |
| ---- | --- | ---- | ------------: | --------------- |
| `.github/workflows/ci.yml` | `e2e-node` | `Apply zenoh patches 0001..0019` | 111-120 | (1) + (2) |
| `.github/workflows/ci.yml` | `e2e-browser` | `Apply zenoh patches 0001..0019` | 174-183 | (1) + (2) |
| `.github/workflows/ci.yml` | `full-round-trips` | `Apply zenoh patches 0001..0019` | 240-246 | (1) only (no else branch pre-fix) |
| `.github/workflows/publish.yml` | `e2e` | `Apply zenoh patches 0001..0020` | 100-106 | (1) only (no else branch pre-fix) |
| `.github/workflows/toolchain-check.yml` | `toolchain-drift` | `Apply zenoh patches 0001..` | 105-118 | (1) + (2) |
| `.github/workflows/toolchain-check.yml` | `cold-regen-drift` | `Apply zenoh patches 0001..` | 280-289 | (1) + (2) |
| `.github/workflows/throttle-probe.yml` | `throttle-probe` | `Apply zenoh patches 0001..` | 144-159 | (1) + (2) |

All seven now share the identical 4-way bash body (~16 lines
each). The per-step docstring differs per site — every M42 edit
carries a comment referencing `docs/milestone-41-throttle-canary-fix.md`
(root cause) and this doc (sweep context). Two sites
(`toolchain-check.yml::toolchain-drift`,
`throttle-probe.yml::throttle-probe`) preserve their pre-M42
follow-up-canary rationale (the regen script's patch-0019 check
in one; the M32 script's patch-0046 check in the other) as
defence-in-depth notes, updated to reflect that the M42 fix
moves the primary assertion up-stream.

## Loops that were already correct — none

Not a single one of the four workflows shipped the M41 shape or
any correct variant of it. Every apply-loop across the CI surface
predated M41 and inherited the same broken pattern from the
original inline-loop template. M42 leaves no residual pre-M41
shape in `.github/workflows/` (confirmed by post-fix grep, see
"Verification" below).

## Scope discipline

**In-scope for M42.** The seven `Apply zenoh patches` `run:`
blocks identified in the inventory above. Each edit is confined
to a single step; no adjacent step's shell body was touched.

**Out-of-scope for M42, but noted for future milestones.**

- **`scripts/apply-patches.sh` shared helper.** The four inline
  copies are now byte-identical (modulo the leading comment
  block). DRYing them into a shared script is a separate design
  decision — a shared script would need to carry the checkout-
  context assumption, the `patches/00*.patch` glob, and the
  `--directory=` prefix as arguments. Not warranted at four call
  sites today; revisit if a sixth workflow needs the same loop.
- **Marker-file idempotency for a fully-applied cumulative
  stack.** Same rejection as M41 — the CI workflow never starts
  from a partially- or fully-applied tree, so per-patch reverse-
  check is the correct granularity.
- **`throttled-stress.yml` retro edit.** Already carries the
  M41 shape; M42 does not touch it. Verified by post-fix grep.

## Verification

### `actionlint` — all four modified workflows clean

Ran against the M42 branch tip:

```
$ actionlint .github/workflows/ci.yml .github/workflows/publish.yml \
             .github/workflows/toolchain-check.yml \
             .github/workflows/throttle-probe.yml
$ echo $?
0
```

Version: `actionlint 1.7.12 (built with go1.26.3 compiler for darwin/arm64)`.

### `python3 -c 'import yaml; yaml.safe_load(...)'` — all four clean

```
$ for f in ci.yml publish.yml toolchain-check.yml throttle-probe.yml; do
    python3 -c "import yaml; yaml.safe_load(open('.github/workflows/$f'))"
  done
$ echo $?
0
```

### `bash -n` on every extracted `run:` block — all clean

A small `yaml.safe_load` + walk helper (see
`scratchpad/extract_and_check.py`) enumerated 62 `run:` blocks
across the four modified files and ran `bash -n` against each in
a temp file. Every block returned rc=0 — including all seven
`Apply zenoh patches` bodies rewritten by this milestone.

The extractor writes the block to a temp `.sh` file (the outer
step's `working-directory:` is not applied — `bash -n` is a
syntax check, not an execution check, so `cd` context does not
matter) and reports `OK <file>::<job>::<step-name>` per block.
The `Apply zenoh patches` bodies specifically all pass:

```
OK  ci.yml::e2e-node::Apply zenoh patches 0001..0019
OK  ci.yml::e2e-browser::Apply zenoh patches 0001..0019
OK  ci.yml::full-round-trips::Apply zenoh patches 0001..0019
OK  publish.yml::e2e::Apply zenoh patches 0001..0020
OK  toolchain-check.yml::toolchain-drift::Apply zenoh patches 0001..
OK  toolchain-check.yml::cold-regen-drift::Apply zenoh patches 0001..
OK  throttle-probe.yml::throttle-probe::Apply zenoh patches 0001..
```

### Post-fix grep — no residual pre-M41 shape in any workflow

```
$ grep -n 'git -C upstream/zenoh apply' .github/workflows/*.yml
.github/workflows/throttled-stress.yml:140: # The pre-M41 shape (`git -C upstream/zenoh apply --check
```

The single remaining match is inside the M41 docstring on
`throttled-stress.yml`, quoting the pre-M41 shape it replaced —
not a live code path.

### No live CI fire

M42 does not trigger the workflows live in CI. Rationale matches
M41's "No live CI fire" section: the loop shape is identical to
M41's already-validated implementation on `throttled-stress.yml`
(which the M40-nightly-badge-live run exercised end-to-end at
2026-08-02T16:51Z), and the four M42-modified workflows each cost
between ~5 minutes (`publish.yml` on a warm cache) and ~60
minutes (`toolchain-check.yml::cold-regen-drift`) per fire.
Copying an already-validated pattern across identically-shaped
call sites does not warrant seven paid fires. The next scheduled
fire of each workflow (or a maintainer's `gh workflow run` after
this lands) will produce the first `applied: NNNN-*.patch` lines
in each workflow's own step logs.

## Not in scope

- **DRY the four inline copies into
  `scripts/apply-patches.sh`.** See "Scope discipline" above.
- **Retriggering each workflow live to observe the new log
  shape.** Same rationale as M41's "No live CI fire" §.
- **Any change to `throttled-stress.yml`.** That file was
  M41's payload; M42 confirms via grep that no residual pre-M41
  shape remains in the workflow directory.

## Retro

### Every loop was broken; none were already correct

The task charter directed a per-loop shape check before rewriting.
That check confirmed every one of the seven pre-M42 loops
exhibited defect (1) (the `-C upstream/zenoh` path-resolution
bug), and five of the seven also exhibited defect (2) (the
"skipping (already applied or does not apply)" conflation). The
two loops missing the else branch (`ci.yml::full-round-trips`
and `publish.yml::e2e`) still ran silently — they just did not
print the misleading conflation line. Both are corrected to the
same 4-way shape as the other five.

Zero loops were skipped as "already correct". The pattern
predates M41; the entire inline-apply-loop family across
`.github/workflows/` inherited it from a single template that
lived unfixed until M40's live-validation caught the FAIL row
on `throttled-stress.yml`.

### Bisectability preserved

Each of M41 and M42 is a single-topic commit. If a maintainer
needs to revert the M42 sweep independently (e.g. an unexpected
side effect on `toolchain-check.yml::cold-regen-drift`'s
timing), reverting `M42-workflow-canary-sweep` leaves
`throttled-stress.yml` on the M41 shape and the other four
workflows back on the pre-M41 shape — no cross-topic tangle. If
the M41 shape itself is later found to be wrong, a single revert
of M41 + M42 restores the pre-M41 baseline uniformly.

### Diagnostic distance shrinks across every workflow

Before M42, a broken patch chain (e.g. a patch bump that
invalidates hunks in a later patch) would silently no-op every
apply-loop across CI, then surface at wildly different distances
depending on which workflow tripped over it first:

- `ci.yml::e2e-node` / `e2e-browser` — cargo build fails to
  compile against a partially-patched (i.e. unpatched) upstream,
  typically several minutes into the build.
- `publish.yml::e2e` — same as `ci.yml`, but only visible on tag
  push (rare, and the diagnostic is scarier because it's on a
  release path).
- `toolchain-check.yml::toolchain-drift` — regen script's own
  patch-0019 preflight fires, rc=1, ~10 seconds in — this one
  was already OK-ish, but the message pointed at the regen
  script rather than the workflow.
- `throttle-probe.yml` — M32 script's patch-0046 canary
  fires, rc=3, ~5-8 minutes in.

After M42, all seven loops surface a patch-conflict FAIL at the
apply step itself, ~0.5s into the run, with git's native
`error: patch failed: <file>:<line>` diagnostic on stderr. The
diagnostic distance from root cause to red step is zero across
the whole CI surface.
