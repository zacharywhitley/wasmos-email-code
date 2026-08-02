---
milestone: M33-throttle-ci
date: 2026-08-01
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M32-throttle-probe
followup_milestones:
summary: |
  Linux CI job for the M32 throttled BlockFirst probe — nightly Linux
  runner applies `tc qdisc add dev lo root netem rate 100kbit delay 50ms`,
  runs `m32-throttle-probe-e2e.sh` under `sudo`, and captures the
  `path=<canonical|fanout|none>` classification into a nightly-status
  entry.
---
# Milestone 33 — Linux CI job for the M32 throttled BlockFirst probe

**Status:** Shipped. CI-only change; no source, WIT, generated
binding, or test-script changes.

**Follow-up chain:** M22-upstream-drops -> ... -> M29-widen-schedule
-> M30-timeout-native -> M30-wit-observability -> M31-wasm-blockfirst
-> M32-throttle-probe -> **M33-throttle-ci** (this milestone).

Closes the M33-followup called out in
`docs/milestone-32-throttle-probe.md`:

> Land a CI job (Linux, `sudo`-in-runner) that:
> 1. Applies `tc qdisc add dev lo root netem rate 100kbit delay 50ms`.
> 2. Runs `bash scripts/m32-throttle-probe-e2e.sh` with `M32_SETUP_THROTTLE=1`.
> 3. Captures the emitted `path=<...>` classification into a nightly-
>    status entry.
> 4. Unwinds the throttle unconditionally...

## What landed

Two files, no wrapper / WIT / upstream / test-script changes:

| Path | Role |
| ---- | ---- |
| `.github/workflows/throttle-probe.yml` (new) | Nightly Linux CI job — runs `scripts/m32-throttle-probe-e2e.sh` under `sudo` with `M32_SETUP_THROTTLE=1`, extracts the `path=<canonical\|fanout\|none>` classification into a JSON artifact + step summary. |
| `.github/workflows/nightly-status.yml` (extended) | Roll-up now includes a "Throttle probe (M33)" section on the tracking issue with the latest scheduled `throttle-probe.yml` run's conclusion + click-through. |
| `docs/milestone-33-throttle-ci.md` (this file) | Landing doc: CI design, sudo strategy, nightly-status integration, one M34-followup. |

## Design

### Sudo strategy on `ubuntu-latest`

GitHub-hosted `ubuntu-latest` runners ship passwordless `sudo` for
the `runner` user. The workflow's preflight step asserts
`sudo -n true` succeeds and `sudo -n which tc` resolves (the runner
image ships `iproute2` at `/usr/sbin/tc`; `sch_netem` is a built-in
kernel module). If either preflight assumption regresses on a
future runner image, the preflight fails loudly rather than the
probe running unprivileged and reporting a misleading
`envThrottled=no`.

The probe itself is invoked as:

```bash
sudo env \
    "PATH=$PATH" \
    "HOME=$HOME" \
    M32_SETUP_THROTTLE=1 \
    M32_ZENOHD_BIN="$ZENOHD_BIN" \
    LOG_DIR="$LOG_DIR" \
    RUST_LOG="$RUST_LOG" \
    bash scripts/m32-throttle-probe-e2e.sh
```

Explicit `PATH` and `HOME` preservation is required because:

- The M32 script's preflight runs `command -v cargo node npm`. Root's
  default PATH would miss `~/.cargo/bin` (dtolnay/rust-toolchain) and
  the setup-node@v4 toolcache entry, so the preflight would exit
  rc=2 without them.
- The script's step 3 runs `npm install` inside the wasm-package
  directory. With `HOME=/root` that would populate a fresh
  `/root/.npm` cache on every run; preserving `HOME=$HOME` reuses
  the runner's `~/.npm` cache which was populated by the earlier
  pre-sudo `npm ci` step.

The inline `env` invocation was chosen over `sudo --preserve-env=PATH,HOME`
plus environment variables set on the outer shell for auditability:
each variable's source is visible on one line, and there is no ambiguity
about which env vars actually make it through to root's process.

### Nightly cadence — 04:00 UTC

Sits between two existing scheduled fires:

- `cross-browser.yml` — 03:00 UTC (M29-ci-polish).
- `nightly-status.yml` — 10:00 UTC (M30-nightly-badge).

04:00 UTC leaves one hour of headroom after the browser matrix even
on a slow shared-runner morning (browser matrix per-cell budget is
10 min, and this workflow's own worst-case cold build is ~30 min so
the two do not compete for a runner slot). Same-day completion is
comfortably before 10:00 UTC, so the nightly-status roll-up query for
the latest scheduled throttle-probe run always sees a fresh result.

Also stays clear of `toolchain-check.yml`'s Monday 06:00 UTC weekly
fire — same "don't stack scheduled jobs on shared runners" rule the
M29-ci-polish cadence calibration documented.

### Timeout — 45 minutes

- Warm rust-cache zenohd build: ~5 min.
- npm install + tsc build of the wrapper package: ~1 min.
- Probe itself (throttled 100 Kbit/s × ~400 KiB burst + settle
  scaled by `M32_ENV_THROTTLED`): ~3-5 min.
- Cold cache zenohd build worst case: ~25-30 min.

45 min covers a cold-cache run plus jitter without letting a
legitimately stuck probe run indefinitely. Warm-cache runs are well
under 15 min.

### Artifact strategy

Two artifacts per run, both `if: always()`:

- `throttle-probe-result` (30 day retention) — small JSON with
  `path` / `ratio` / `envThrottled` / `okLine` / `runUrl` / `runId`
  / `lastRun`. Structured for programmatic consumers. The 30 d
  retention matches the M27 drift-artifact retention so a
  two-consecutive-red pattern (if we later add one for this
  workflow) has both runs available.
- `throttle-probe-logs` (14 day retention) — full log dir with
  `zenohd.log`, `probe.log`, `e2e.log` for debugging a red run.

Result JSON schema:

```json
{
  "schemaVersion": 1,
  "path": "canonical|fanout|none|unknown",
  "ratio": "1.00",
  "envThrottled": "1",
  "okLine": "m32-blockfirst-throttled-probe OK: envThrottled=1 ...",
  "runUrl": "https://github.com/tegmentum/zenoh-wasm/actions/runs/...",
  "runId": "999999",
  "workflow": "throttle-probe.yml",
  "lastRun": "2026-08-02T04:15:00Z"
}
```

`path: "unknown"` is emitted when the probe crashed before its OK
line — the workflow is already red in that case, and the JSON still
uploads so a consumer looking at the last scheduled run's artifact
sees `unknown` rather than a missing file.

### Nightly-status integration

Extended `.github/workflows/nightly-status.yml`'s inline
`github-script` step with a new `throttleSection` block. It queries
`throttle-probe.yml`'s latest scheduled run via
`github.rest.actions.listWorkflowRuns` (same API surface the M30/M31/M32
roll-up already uses for `cross-browser.yml`) and appends a small
section to the tracking-issue body with the run's conclusion +
click-through URL.

Deliberately does NOT download the run's `throttle-probe-result.json`
artifact for the roll-up: cross-workflow artifact download requires
`listWorkflowRunArtifacts` + `downloadArtifact` + zip extract +
JSON parse, all of which failure-modes need graceful handling
(auth, corrupt zip, missing artifact on a red pre-upload failure).
The `path=<...>` classification is already rendered in the run's
step summary at click-through, and the roll-up's "one place to
glance" goal is satisfied by the conclusion + link alone. A
maintainer who cares about the classification clicks through; a
programmatic consumer who wants it can hit the JSON artifact
directly via the same API path.

Rendered addition to the tracking-issue body:

```markdown
## Throttle probe (M33)

Latest scheduled `throttle-probe.yml` run. Click through for the
`path=<canonical|fanout|none>` classification in the run's step summary.

| Date       | Result | Run |
|------------|--------|-----|
| 2026-08-02 | pass   | [log](https://github.com/.../actions/runs/999999) |
```

Section slots between the browser-matrix legend and the "Rationale,
cadence, ..." reference line — visually separated from the browser
matrix, so a viewer distinguishes the two signals (matrix cell
history vs. single-shot canonical-path classification) at a glance.

## Verification

- `actionlint .github/workflows/throttle-probe.yml` — clean.
- `actionlint .github/workflows/nightly-status.yml` — clean.
- `node --check` on the inline `github-script` bodies in both
  workflows — clean.
- Baseline preserved: `scripts/m11-cross-session-e2e.sh` — 20/25
  (CI-only change, cannot regress source behaviour).
- Can't verify actual sudo/tc behaviour without a Linux CI runner
  — first scheduled fire (or a manual `workflow_dispatch` from the
  Actions UI) is the empirical check. Rollback is trivial: delete
  the workflow file and revert the nightly-status extension.

## Expected results

Per the M32 landing doc's result table, on the first successful
scheduled fire the tracking-issue "Throttle probe (M33)" section
will read `pass` (workflow green), and clicking through to the
run's step summary will show one of:

| Classification    | Meaning                                                                                                                                                                                                                                                                                                                    |
| ----------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `path=canonical`  | CANONICAL PATH REACHED. Kernel-level backpressure over the throttled loopback propagates to the transmission pipeline before the local queue-1 saturation kicks in. The M22 -> M32 canonical `DropReason::Timeout` chain is empirically closed on wasm.                                                                    |
| `path=fanout`     | Publisher-local pipeline saturation still dominates even under a 100 Kbit/s + 50 ms delay throttle. Real finding — canonical path unreachable from wasm publisher without native-side transport pipeline reconfiguration. Would need an upstream widening of `SendOutcome` or a change to the BlockFirst permit semantics. |
| `path=none`       | Aggressive queue config insufficient to force ANY transport-side deadline path in the throttled regime. Would require probe re-tuning (larger burst, smaller batch, smaller `wait_before_drop_us`).                                                                                                                        |

The `path=canonical` outcome closes the M22 -> M32 chain. The
`path=fanout` outcome elevates the M32 "canonical path may be
unreachable from wasm publisher" hypothesis to a settled finding,
scoped to the wasm-publisher side without a matching upstream design
change.

## M34-followup

**Fold the throttle-probe classification into the nightly-status
tracking-issue body directly** (rather than requiring a click-through
to the workflow run's step summary), if a maintainer or downstream
consumer starts routinely needing the `path=<X>` value inline. The
implementation shape is small — extend the M33 `throttleSection`
block to call `github.rest.actions.listWorkflowRunArtifacts` for the
latest scheduled `throttle-probe.yml` run, find the
`throttle-probe-result` artifact, download it via
`github.rest.actions.downloadArtifact` (returns a redirect to a
short-lived URL that resolves to a zip), extract the JSON in-memory
(`adm-zip` or the built-in `zlib` + `tar` if the artifact is a
single-file zip), parse, and inline the `path` / `ratio` fields
into the section. Deferred here because the current click-through
already exposes the classification and the extra API surface has
enough failure modes (auth, corrupt zip, missing artifact on
pre-upload failure) that the cost only pays off with an actual
consumer needing the inline field.

If a second consumer beyond the tracking-issue roll-up materialises
before then (e.g. a shields.io badge showing canonical vs. fanout as
its own colour), it's worth extending the M32 `<!-- M32-footer: -->`
JSON schema to include a `throttle` block carrying `path` / `ratio`
/ `envThrottled` / `runUrl` so both consumers read the same
committed source of truth without either doing artifact download
independently.

## Not in scope

- **macOS runner for the `pfctl + dnctl` path.** The M32 script
  supports Darwin, but macOS GitHub-hosted runners are ~10x cost per
  minute and the wasm publisher / router surface is OS-neutral once
  kernel-level backpressure is exercised — Linux `tc netem` covers
  the M32 hypothesis. Revisit only if a macOS-specific transport
  behaviour ever needs verification.
- **Self-hosted runner for pinned kernel version.** Runner-image
  kernel drift could in principle change `sch_netem`'s throttling
  characteristics, but the probe's ratio threshold (1.25) is loose
  enough to tolerate ±10% timing variance and any drift large enough
  to flip `path=canonical` to `path=fanout` would represent a
  substantive `netem` behaviour change worth investigating on its
  own. Not worth the ops overhead of a self-hosted runner today.
- **PR-time gating.** The workflow is scheduled + `workflow_dispatch`
  only. Running per-PR would burn ~5-15 min of CI for a signal that
  moves at most a few times per quarter (patch stack changes on the
  M22 -> M32 chain), and the M32 probe's ratio-based classification
  is not tight enough to serve as a merge gate — a legitimate
  patch-neutral change could flip `path=fanout` to `path=none`
  under runner-timing jitter and block an unrelated merge.
- **Two-consecutive-red tracking issue.** Unlike
  `toolchain-check.yml`'s M27-issue-dedupe pattern, this workflow
  does not open a tracking issue on repeated red. The M32 chain is
  research-grade infrastructure — a red throttle-probe is a signal
  worth investigating but not a merge blocker, and the
  nightly-status roll-up already surfaces the result in an
  always-current location. Add the tracking-issue pattern later if
  a red run becomes routinely actionable.

## Deliverables

- `.github/workflows/throttle-probe.yml` — new nightly CI job.
- `.github/workflows/nightly-status.yml` — extended with the M33
  throttle-probe roll-up section.
- `docs/milestone-33-throttle-ci.md` — this landing.
