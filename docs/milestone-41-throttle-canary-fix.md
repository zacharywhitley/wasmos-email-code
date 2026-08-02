---
milestone: M41-throttle-canary-fix
date: 2026-08-02
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M37-throttled-runs
  - M40-nightly-badge-live
followup_milestones:
summary: |
  Tighten the patch-canary loop in `throttled-stress.yml` so a failed
  `git apply --check` is distinguished from an already-applied state:
  4-way check (apply / reverse-check / hard fail) replaces the pre-M41
  silent-skip. Surfaced by the M40 live-validation run that failed
  seven minutes deep in the wrapper's own canary rather than at the
  workflow's own apply step.
---
# Milestone 41 — distinguish already-applied from unclean-apply in the throttled-stress patch canary

**Status:** shipped. CI-only change. Zero source, WIT, generated
binding, wrapper-API, patch-stack, or existing-script changes;
one workflow-YAML edit (`.github/workflows/throttled-stress.yml`),
one new landing doc (this file), and the `docs/MILESTONES.md`
regeneration.

## Origin — the failing log the M40 live-validation surfaced

The M40-nightly-badge-live milestone fired the M38-throttle-nightly
badge integration for the first time end-to-end and recorded the
following table row (`docs/milestone-40-nightly-badge-live.md`
"Findings summary"):

> `throttled-stress.yml` run itself failed at the patch-canary step
> (`patch 0050 (M33-dropnotice) not applied (drop_notice module
> canary missing)`), exit code 3, before any probe iteration ran.
> Pre-existing M37 workflow gap (patch-apply doesn't distinguish
> `already applied` from `does not apply`). No — out of M40 scope.
> Documented as a finding so the FAIL row in the tracking issue is
> expected rather than surprising.

Timeline row from the same doc:

> | `throttled-stress.yml` run completes | 16:51:49Z | ~7 min 1s |
> failure — preflight patch-canary rc=3 before any iteration |

The M40 doc's "Not in scope" section captured the mechanism:

> The `throttled-stress.yml` run's `Apply zenoh patches 0001..`
> step suppresses `git apply --check` stderr into `/dev/null` and
> prints a single "skipping X (already applied or does not apply)"
> line for every patch. When patch 0050 legitimately fails to
> apply (e.g. a preceding patch has moved the target hunks), the
> step emits the same silent-skip message as the "already applied"
> happy path, and the M36 wrapper's own canary catches the
> missing module a step later.

That is the bug M41 fixes.

## Root cause (both dimensions)

Two overlapping defects in the pre-M41 loop:

```yaml
for p in patches/00*.patch; do
    if git -C upstream/zenoh apply --check "$p" 2>/dev/null; then
        echo "applying $p"
        git -C upstream/zenoh apply "$p"
    else
        echo "skipping $p (already applied or does not apply)"
    fi
done
```

1. **`git -C upstream/zenoh` + relative patch path.** `-C <path>`
   is a top-level git option that changes git's CWD before the
   subcommand runs. With CWD flipped to `upstream/zenoh`, the
   patch path `patches/00xx.patch` resolves relative to the
   submodule, i.e. `upstream/zenoh/patches/00xx.patch`, which does
   not exist. `git apply --check` returns rc=128 with
   `error: can't open patch 'patches/...': No such file or
   directory` on stderr — a stderr that `2>/dev/null` swallows.
   Every patch therefore falls into the "else" branch on every
   run. The workflow's apply step was a functional no-op.
2. **"skipping (already applied or does not apply)" conflation.**
   Even if the path had resolved correctly, the string collapses
   two entirely different outcomes into one silent-skip line: a
   patch already applied against the current tree (harmless, keep
   going) vs. a patch that no longer applies (fatal, stop). The
   downstream M36 wrapper's own canary (`grep -q drop_notice
   upstream/zenoh/commons/zenoh-protocol/src/network/mod.rs`)
   catches the missing patch 0050 seven minutes later, deep in
   the wrapper's step 2, with exit code 3 — a diagnostic
   distance that turns a two-line fix into a full CI cycle to
   diagnose.

The M40-observed FAIL was defect (1) presenting through defect
(2)'s log shape: patch 0050 never applied because no patch ever
applied, and the "skipping" message hid the loop's total
inaction.

## The M41 fix — 4-way state check + correct path resolution

Post-M41 shape (`.github/workflows/throttled-stress.yml`, step
"Apply zenoh patches 0001.."):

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

Two independent changes fold into the same edit:

### (a) `--directory=upstream/zenoh/` instead of `-C upstream/zenoh`

`git apply --directory=<prefix>` prepends `<prefix>` to every
path inside the patch when applying, without changing git's CWD.
The patch file path (`patches/00xx.patch`) stays CWD-relative,
so it resolves at the runner's checkout root. This is the same
mechanism `git format-patch` output is designed to consume, and
matches how upstream Rust and Kernel patch pipelines script
`git apply`.

### (b) 4-way per-patch state check

Per patch, exactly one of three outcomes:

| State | `--check` | `--reverse --check` | Action | Log |
| ----- | :-------: | :-----------------: | ------ | --- |
| 1     | clean     | (not tried)         | Apply the patch. | `  applied: <name>` |
| 2     | fails     | clean               | Skip; the patch is already in the tree. | `  already applied: <name>` |
| 3     | fails     | fails               | Hard fail — the patch cannot apply forward AND cannot reverse from the current tree; the tree state is not one this patch was designed for. | `  FAIL: <name> — patch state indeterminate` + git's `--check` stderr + `exit 1` |

There is no fourth state: a patch that both applies AND reverses
cleanly would be a zero-diff patch, which is not something the
patch stack contains and not something `git format-patch`
produces.

The `set -e` guard ensures the loop halts on the `git apply`
in the state-1 branch if application itself fails after the
`--check` succeeded (rare — a race with the file system, or a
crlf mode change between the two invocations — but not
impossible). The `if` / `elif` conditions themselves are
exempt from `set -e` per bash semantics.

`2>/dev/null` is preserved on the two check calls (they are
expected to fail on non-matching states and their stderr is
noise), but the state-3 branch re-runs `--check` without
`2>/dev/null` so the actual `error: patch failed: ... at line
N` diagnostic lands in the workflow log. The `|| true` on
that re-run prevents the diagnostic call itself from tripping
`set -e` before the explicit `exit 1` fires.

## Rejected alternatives

- **Keep `-C upstream/zenoh`; resolve `$p` to an absolute path
  before the loop.** Works, but `--directory=` is idiomatic and
  makes the intent obvious to a reader who has not tracked the
  `-C`-changes-CWD subtlety. Same reason `git format-patch`
  documents `git am --directory=` rather than
  `cd <target> && git am <patch-list>`.
- **Skip the reverse-check; on `--check` failure, always error.**
  Correct for the CI use case (checkout is always fresh, so
  every patch is either state 1 or state 3), but the reverse-
  check branch is nearly free and it makes local re-run of the
  step non-destructive for the maintainer debugging path — apply
  the first N patches by hand, run the loop, and the loop
  correctly picks up at patch N+1 without complaining about
  1..N. The reverse-check does not round-trip against a fully-
  applied cumulative stack (patch N+K can modify lines patch N
  introduced, so `--reverse --check patch-N` fails once patch
  N+K is applied), so the "already applied" branch is per-patch,
  not for the full stack. Manually re-running the step after a
  successful full apply lands in state 3 (correct — the tree is
  fully patched, running the step again is a maintainer error).
- **Check for a patch-applied marker file per patch (e.g.
  `.git/patches-applied/<basename>`).** Would round-trip against
  the fully-applied stack, but adds a new persistent-state
  concept that the CI workflow does not otherwise need (every
  job starts from a fresh `actions/checkout@v4`, so the marker
  would always be absent on scheduled fires anyway). Deferred
  as a future milestone if the cumulative-stack re-run case
  ever becomes a real friction point.
- **`git apply --check` first, then plain `git apply` naively.**
  For sequential single-file patches (which this stack is) the
  race window between the two calls is empirically zero; for a
  concurrent-writer setup it would be racy, but the workflow
  runs the loop in a single job on a checkout no other process
  is touching. Kept the `--check` → `apply` split (rather than
  a single `git apply` and post-hoc classification of the exit
  code) for parity with the pre-M41 shape and because a plain
  `git apply` that fails leaves the tree in a half-patched
  state that is harder to recover from than a `--check` that
  fails cleanly.

## Scope — only `throttled-stress.yml`

The same broken loop shape lives in four other workflows:

| Workflow | Occurrences of the pre-M41 loop |
| -------- | :-----------------------------: |
| `ci.yml` | 3 (main build, wasm build, publish smoke) |
| `publish.yml` | 1 |
| `toolchain-check.yml` | 2 |
| `throttle-probe.yml` | 1 |

M41 does NOT touch those files. The M40 doc's followup section
explicitly named them:

> Same pattern applies to all workflows that use this apply-loop
> shape (`ci.yml`, `cross-browser.yml`, `throttle-probe.yml`,
> `throttled-stress.yml`).

The M40 finding that surfaced the bug was scoped to the
`throttled-stress.yml` FAIL row — tightening `throttled-stress.yml`
alone is sufficient to move the M40 finding from "expected data"
to "regression if it recurs". Widening the fix to the other four
workflows is a mechanical follow-up (`M42-canary-fix-widen` or
similar) that copies the M41 loop shape unchanged; deferred so
the M41 landing has a narrow, auditable diff and so a maintainer
can bisect the loop-shape change independently on each workflow
if any of them has an unexpected side effect (they should not,
but "should not" and "does not" are different guarantees).

## No `scripts/apply-patches.sh` in the tree

The task charter directed a check for an equivalent standalone
patch-apply script. `git ls-files scripts/` and `find . -name
'apply-patches.sh'` both return empty. The apply loop lives
only inside the workflow YAML files; there is no
`scripts/apply-patches.sh` for the M41 fix to migrate to. This
is a deliberate pre-M41 design — each workflow inlines the loop
because the patch-set shape (`patches/00*.patch`, target
`upstream/zenoh/`) is uniform enough that a shared script would
be net-negative on locality. Not disturbed by M41.

## Verification

Ran on the M41 branch tip against a fresh submodule checkout
(`git submodule update --init upstream/zenoh`, HEAD
`81c6c933b`). The submodule was reset to HEAD between each
scenario.

### `actionlint` — clean

```
$ actionlint .github/workflows/throttled-stress.yml
$ echo $?
0
```

Version: `actionlint 1.7.12 (built with go1.26.3)`.

### `bash -n` on each extracted `run:` block — clean

Extracted every step's inline shell body from the M41 workflow
YAML with a small `yaml.safe_load` + write-out helper, then ran
`bash -n` on each of the 10 shell blocks (`Apply zenoh
patches`, `Build zenohd`, `Install npm-package deps`, `Build
npm package`, `Preflight`, `Prep log dir`, `Run throttled
stress`, `Reclaim log dir ownership`, `Extract per-iteration
results into JSON`, `Write step summary`). All pass syntax
check.

### Local 3-state dry-run against the real submodule

Scenario 1 — **state 1 for every patch** (fresh submodule):

```
$ git -C upstream/zenoh reset --hard HEAD && git -C upstream/zenoh clean -fd
$ bash /tmp/step-01.sh
  applied: 0001-zenoh-runtime-wasm-featureset.patch
  applied: 0002-zenoh-util-wasm.patch
  ...
  applied: 0061-dropnotice-gate-stats-cadence.patch
$ echo $?
0
```

All 61 patches applied cleanly, one per line, no "skipping"
message, no FAIL row. Loop rc=0.

Scenario 2 — **mixed state 2 + state 1** (manually pre-apply
patches 0001, 0002, 0003, then run the loop):

```
$ git -C upstream/zenoh reset --hard HEAD && git -C upstream/zenoh clean -fd
$ git apply --directory=upstream/zenoh/ patches/0001-*.patch
$ git apply --directory=upstream/zenoh/ patches/0002-*.patch
$ git apply --directory=upstream/zenoh/ patches/0003-*.patch
$ bash /tmp/step-01.sh
  already applied: 0001-zenoh-runtime-wasm-featureset.patch
  already applied: 0002-zenoh-util-wasm.patch
  already applied: 0003-zenoh-link-commons-wasm-featureset.patch
  applied: 0004-zenoh-task-wasm-featureset.patch
  ...
  applied: 0061-dropnotice-gate-stats-cadence.patch
$ echo $?
0
```

Patches 1..3 correctly classified as state 2 (`already
applied`), patches 4..61 as state 1 (`applied`). Loop rc=0.

Scenario 3 — **state 3 for patch 0001** (corrupt context lines
so the patch neither applies nor reverses):

```
$ git -C upstream/zenoh reset --hard HEAD
$ sed -i.bak \
    's/tracing = { workspace = true }/tracing = { workspace = true, features = ["max_level_debug"] }/' \
    upstream/zenoh/commons/zenoh-runtime/Cargo.toml
$ bash /tmp/step-01.sh
  FAIL: 0001-zenoh-runtime-wasm-featureset.patch — patch state indeterminate (neither applies cleanly nor reverses cleanly against current tree)
  --- git apply --check stderr ---
error: patch failed: upstream/zenoh/commons/zenoh-runtime/Cargo.toml:28
error: upstream/zenoh/commons/zenoh-runtime/Cargo.toml: patch does not apply
$ echo $?
1
```

Loop halts at patch 0001 with a distinctive FAIL banner, the
git diagnostic showing which hunk failed and at what line, and
rc=1 propagates out of the step. This is the exact log shape
the M40 finding would have produced against the pre-M41 shape
had that shape not silently skipped every patch.

### No live CI fire

M41 does not trigger the workflow live in CI. Rationale matches
the M40 doc's "Not in scope — Retrigger `throttled-stress.yml`
to try for a green cell" section: a canonical throttled-stress
fire is ~7 minutes of paid runner time, the patch-apply step
runs in the first 10 s of that, and the local three-scenario
dry-run above exercises every branch of the new logic against
the same submodule state a fresh runner checkout would have.
The next scheduled 05:00 UTC fire (or a maintainer's
`gh workflow run throttled-stress.yml --ref main` following the
M40 doc's recipe) will produce the first CI-observed
`applied: NNNN-*.patch` lines and either advance the M36
canary to the actual probe iterations (canonical happy path,
M37's target) or surface a real patch-conflict FAIL at the
correct workflow step — either way, the M40 diagnostic
distance shrinks from seven minutes to zero.

## Not in scope

- **Widen the M41 fix to `ci.yml`, `publish.yml`,
  `toolchain-check.yml`, `throttle-probe.yml`.** See "Scope"
  above. Same edit, deferred to a mechanical follow-up so this
  landing stays narrow and each workflow's diff is bisectable.
- **Introduce a `scripts/apply-patches.sh` shared helper.** The
  five workflows each inline the loop today; DRYing them up
  into a shared script is a separate design decision (would
  need to also carry the checkout-context assumptions and the
  `--directory` prefix as script args). Not warranted at four
  call sites; revisit if a sixth workflow needs the same loop.
- **Marker-file idempotency for the fully-applied cumulative
  stack.** See rejected alternatives; the CI workflow never
  starts from a partially- or fully-applied tree, so the
  per-patch reverse-check is the correct granularity here.

## Retro

The M40 live-validation was the first end-to-end fire that
touched the pre-M40 patch-canary loop with a real
`grep -q drop_notice` follow-up check. The pre-M40 pattern had
sat unnoticed since M22 (the first workflow to inline the
loop) because every earlier workflow that used it either
built zenohd from patched source but did not exercise the
patched module at test time (so the missing patches produced
a fully-buildable but silently-degraded zenohd) or was
maintenance-only (`toolchain-check.yml`) and did not consume
the patched behaviour. The M36 wrapper's step-2 canary was the
first consumer that both required the patched module AND
asserted its presence with a hard error, so it was the first
call site where the silent-skip loop's failure mode had
audit-visible consequences.

The M41 fix moves the assertion up-stream — from "seven
minutes into the wrapper's step 2, exit 3" to "immediately
after checkout, exit 1 with a git-native `error: patch
failed: <file>:<line>` diagnostic" — which is the correct
CI-hygiene direction (fail as close to the root cause as the
diagnostic surface allows) and which no other consumer needs
to be aware of. The wrapper's own canary is preserved as a
defence-in-depth check for the case where an in-flight
process modifies the tree between checkout and wrapper
launch, but the M40-observed failure mode is no longer
reachable through the workflow's own apply step.
