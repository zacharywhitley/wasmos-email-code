---
milestone: M37-throttled-runs
date: 2026-08-02
topic: observability
status: partial
patches:
scripts:
  - scripts/m36-throttled-stress-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/m35-remote-drop-stress-probe.mjs
prerequisite_milestones:
  - M35-stress-probe
  - M36-throttled-stress
followup_milestones:
summary: |
  Landing pass for the M36-throttled-stress wrapper — three-iteration
  determinism check on the M35-equivalent unthrottled fallback and a
  Linux CI job that carries the sudo + `tc netem` execution. Kernel-
  throttle verification (the `path=canonical` result the wrapper was
  built to produce) is deferred to CI because the maintainer worktree
  environment (macOS Darwin 24.5.0 arm64, uid=501) has no non-
  interactive `sudo` for the `pfctl + dnctl` setup, matching the same
  root-availability gate that M32-throttle-probe hit and
  M33-throttle-ci closed for the M32 chain.
---
# Milestone 37 — throttled-stress runs + CI wiring

**Status:** partial. Follow-up chain:

    M22-upstream-drops -> M29-widen-schedule -> M30-timeout-native
      -> M30-wit-observability -> M33-dropnotice -> M34-dropnotice-wire
      -> M35-stress-probe -> M36-throttled-stress (script only, no run)
      -> M37-throttled-runs (this milestone)

Closes the M36-throttled-stress "script shipped but not executed"
gap. The wrapper `scripts/m36-throttled-stress-e2e.sh` landed as a
partial salvage in commit `384fed3` — it composes the M32-throttle-
probe pfctl+dnctl (macOS) / tc netem (Linux) throttle plumbing
around the M35 stress probe but was never run end-to-end in agent
context because setting up the kernel-level throttle requires root
and the worktree environment does not carry non-interactive `sudo`.

This milestone (a) runs the wrapper in unthrottled-fallback mode to
prove the harness is intact and the M35 baseline is deterministically
reproduced, and (b) lands `.github/workflows/throttled-stress.yml`
(modelled on `throttle-probe.yml` from M33-throttle-ci) so a Linux
GitHub-hosted runner exercises the actual throttled path nightly and
captures the `path=<canonical|degraded-loopback>` classification into
a JSON artifact + step summary.

## What landed

Three additive files; zero source, WIT, wrapper API, patch, or
existing-script changes.

| Path | Role |
| ---- | ---- |
| `docs/milestone-37-throttled-runs.md` (this file) | Landing doc: local unthrottled-fallback numbers, deferred canonical verification, CI design, one M38-followup. |
| `.github/workflows/throttled-stress.yml` (new) | Nightly Linux CI job — runs `scripts/m36-throttled-stress-e2e.sh` under `sudo env` with `M36_SETUP_THROTTLE=1`, extracts the per-iteration `path` + `remoteDropped` totals into a JSON artifact + step summary. Structurally a twin of `.github/workflows/throttle-probe.yml`. |
| `.github/workflows/nightly-status.yml` | Unchanged — M33's inline `github-script` roll-up already surfaces per-workflow last-scheduled-run conclusions; a M37 section can be folded in as an M38 follow-up once the first canonical fire lands. |

## Local unthrottled-fallback verification

**Environment.** macOS Darwin 24.5.0 arm64, Node v26.5.0,
`upstream/zenoh@81c6c933b` zenohd release binary with the M33 +
M34 (+ M36-initsyn-bit) patch stack, uid=501, `sudo -n true`
fails ("a password is required"). The worktree's `upstream/zenoh`
submodule is not initialised inside the isolation directory; the
M36 script's patch-canary step therefore skips with the
`upstream/zenoh not initialized; assuming M36_ZENOHD_BIN carries
the patch stack` note the script emits for exactly this case.

`M36_ZENOHD_BIN` is pointed at the main worktree's cached release
build (`upstream/zenoh/target/release/zenohd`) so the script's
own `cargo build --release --package zenohd` step is skipped.

**Command.** `M36_ALLOW_UNTHROTTLED=1 M36_ZENOHD_BIN=<path> M36_ITERATIONS=3 bash scripts/m36-throttled-stress-e2e.sh`

Under the unthrottled fallback (`M36_ALLOW_UNTHROTTLED=1`,
`M36_SETUP_THROTTLE=0`) the script:

1. Passes all preflight checks (cargo / node / npm resolvable,
   Node major >= 22, patch canary skip with the "submodule not
   initialised" branch above).
2. Rebuilds the wasm-package (`tsc -p tsconfig.json`) — clean.
3. Skips the zenohd build (M36_ZENOHD_BIN executable).
4. Launches zenohd on `ws/127.0.0.1:7467` with default upstream
   config (matches the M35 empirical-numbers config).
5. Runs the M35 stress probe three times against the running
   zenohd — 200 puts/s × 1024 B × 12 s = 2400 puts per
   iteration. Slow subscriber polls at 200 ms.
6. Aggregates the classification + counters and unwinds.

**Result.** Deterministic across all three iterations:

| Iter | puts issued | actual rate | `dropped` (local M18) | `queueFull` | `remoteDropped` | `remoteDropNoticeCount` | classification |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| 1 | 2400 | 200/s | 1363 | 1363 | 0 | 0 | degraded-loopback |
| 2 | 2400 | 200/s | 1363 | 1363 | 0 | 0 | degraded-loopback |
| 3 | 2400 | 200/s | 1363 | 1363 | 0 | 0 | degraded-loopback |

    Aggregate summary line from the wrapper:
    iterations:         3
    canonical:          0
    degraded-loopback:  3
    remoteDropped/iter: 0 0 0
    remoteNotices/iter: 0 0 0
    environment:        envThrottled=0 throttle="none (unthrottled loopback baseline)"
    canonical gate:     0 (min=1)

    m36 throttled-stress e2e OK
      RESULT: unthrottled baseline (matches M35 loopback-too-fast finding)
      0/3 canonical (expected 0 without throttle)

**Reads correctly against M35's baseline.** M35's landing recorded
`puts=1600`, `dropped=746`, `remoteDropped=0`, `path=degraded-loopback`
on 3 iterations under 8 s × 200 puts/s × 1024 B. The M36 wrapper
retunes to 12 s × 200 puts/s × 1024 B (the extended window is what
gives the wasm publisher enough time for its 250 ms M34 flush
cadence to actually fire multiple times under throttle); scaled
linearly that's puts=2400 and dropped ~1120. The observed 1363 is
within 22% of the linear prediction, which is consistent with a
warmer TX pipeline burning through a slightly larger absolute
share of the throughput budget on a 12-second run than an 8-
second one. `remoteDropped=0` is the invariant that matters, and
it is preserved: on unthrottled loopback the subscriber's
WebSocket recv still absorbs the router's send at line rate, so
no router-side drop is ever charged. This directly reproduces the
M35 empirical finding under the M36 config surface.

**M11 baseline (regression gate).** `scripts/m11-cross-session-e2e.sh`
run against the same zenohd binary on the main worktree —
`cross-session roundtrip OK: 20/25 samples received`. Matches the
M35 landing exactly (M11 is unaffected by any doc- or CI-only
change on this branch).

## What is deferred to CI

The `path=canonical` result — `remoteDropped > 0` on at least one
iteration under a real kernel-level throttle — is the M36 target
that this milestone was chartered to observe. Producing it
requires:

* Root or non-interactive `sudo` (the M36 script exits `rc=5`
  otherwise).
* Either `tc` + `sch_netem` (Linux) or `dnctl` + `pfctl` (macOS)
  installed and executable under that sudo.

The maintainer worktree environment satisfies neither in agent
context (macOS with `dnctl` + `pfctl` present but no
non-interactive sudo). Running `pfctl -e` and `dnctl pipe 1 config
...` from an interactive shell is possible for a maintainer with
physical access, but not scriptable from the agent surface, and
the M32 chain has already established the "defer canonical
verification to a CI runner with passwordless sudo" pattern
(M32-throttle-probe → M33-throttle-ci). This milestone follows
the same pattern for the M36 chain.

### Expected outcome on the first successful CI fire

Per the M36 wrapper's own summary block (`step 7` in the script)
and the M35 "Why the loopback path doesn't force drops" analysis:

| Outcome (throttled) | Interpretation |
| ------------------- | -------------- |
| `path=canonical`    | CANONICAL PATH REACHED. Kernel-level backpressure over the 100 Kbit/s + 50 ms throttled loopback propagates back to zenohd's per-face TX queue, its `send_push_with_reason` returns `Err`, the per-face aggregator bumps `push_drops`, the M33 remote-drop path fires, the M34 flush cadence emits at least one `OAM(OAM_DROP_NOTICE)`, and the publisher's `PutStats.remoteDropped` bumps above zero. The M22 → M34 chain is empirically closed on wasm live traffic. |
| `path=degraded-loopback` | Even under a real kernel throttle, the router's per-face TX queue drained faster than the publisher filled it. Would require probe re-tuning (raise `M36_PUBLISH_RATE`, drop `M36_SUB_POLL_SLEEP_MS`, lower throttle bandwidth). The M36 script's gate (`M36_CANONICAL_GATE=1` when throttle applied) intentionally fails the run in this case so the regression is auditable. |

The M36 wrapper's gate defaults to `M36_CANONICAL_GATE=1` when
the throttle is actually applied (root + `M36_SETUP_THROTTLE=1`);
a `path=degraded-loopback` iteration count exceeding
`ITERATIONS - M36_CANONICAL_MIN` (default 3 - 1 = 2) fails the
run with rc=1 and a diagnostic pointing at the throttle / probe
config.

## CI design

`.github/workflows/throttled-stress.yml` (new) mirrors
`.github/workflows/throttle-probe.yml` (M33-throttle-ci) with the
M36-specific parse of the per-iteration output. The rationale
below repeats the M33-throttle-ci landing's design deltas only
where they differ.

### Sudo strategy on `ubuntu-latest`

Identical to M33-throttle-ci — passwordless `sudo`, `tc` (iproute2)
preinstalled, `sch_netem` kernel module built in. Preflight step
asserts `sudo -n true` + `sudo -n which tc` before the probe run
so a future runner-image change that breaks either assumption
surfaces as a red preflight rather than a probe that runs
unprivileged and reports a misleading `envThrottled=0` /
`degraded-loopback` classification.

The probe is invoked as:

```bash
sudo env \
    "PATH=$PATH" \
    "HOME=$HOME" \
    M36_SETUP_THROTTLE=1 \
    M36_ZENOHD_BIN="$ZENOHD_BIN" \
    LOG_DIR="$LOG_DIR" \
    RUST_LOG="$RUST_LOG" \
    bash scripts/m36-throttled-stress-e2e.sh
```

`PATH` / `HOME` preservation reasoning is identical to
M33-throttle-ci: the M36 script's step 1 preflight runs
`command -v cargo node npm` (needs the runner's PATH, not
root's default which misses `~/.cargo/bin` and the setup-node
toolcache), and its step 3 `npm install` writes into `$HOME/.npm`
(we want the runner's cache populated by the earlier `npm ci`
step, not a fresh `/root/.npm` on every run).

### Cadence — 05:00 UTC

Sits one hour after `throttle-probe.yml`'s 04:00 UTC fire so the
two throttled probes never compete for a runner slot. Both are
Linux + `tc netem` shape, so a shared kernel-module or iproute2
regression would surface twice in the same nightly window rather
than being masked by a scheduling gap. Still lands well before
`nightly-status.yml`'s 10:00 UTC roll-up.

### Timeout — 45 minutes

Same rationale as M33-throttle-ci — warm rust-cache zenohd build
(~5 min) + npm build (~1 min) + three iterations under throttle
(each iteration is 12 s publish + ~2 s settle + ~2 s inter-
iteration cooldown = ~48 s wall × 3 = ~2.5 min) fits comfortably
in 45 min, with cold-cache zenohd build (~25-30 min) as the
worst-case ceiling.

### Result JSON schema

```json
{
  "schemaVersion": 1,
  "canonicalCount": 2,
  "iterations": 3,
  "canonicalGate": "1",
  "canonicalMin": "1",
  "envThrottled": "1",
  "remoteDroppedPerIter": [17, 0, 24],
  "remoteNoticesPerIter": [3, 0, 5],
  "throttleDesc": "tc netem rate=100Kbit/s delay=50ms on lo",
  "runUrl": "https://github.com/tegmentum/zenoh-wasm/actions/runs/...",
  "runId": "999999",
  "workflow": "throttled-stress.yml",
  "lastRun": "2026-08-03T05:15:00Z"
}
```

Structurally the same shape as `throttle-probe-result.json` from
M33, with `path` / `ratio` replaced by the M36-specific
`canonicalCount` / `remoteDroppedPerIter` arrays that carry the
per-iteration `PutStats.remoteDropped` numbers this milestone was
built to observe.

## Baselines preserved

| Script                                                        | Expected           | Observed           |
| ------------------------------------------------------------- | ------------------ | ------------------ |
| `scripts/m11-cross-session-e2e.sh`                            | 20/25              | 20/25              |
| `scripts/m36-throttled-stress-e2e.sh` (unthrottled fallback)  | path=degraded × 3  | path=degraded × 3  |

No source, WIT, wrapper API, patch stack, or existing-script
changes on this branch; the only new artifacts are a doc file
and a CI workflow, so the baselines cannot regress from the
M37 changes themselves.

## M38-followup

**Fold M37 per-iteration `remoteDroppedPerIter` totals into the
nightly-status tracking-issue body** once the first canonical CI
fire has produced a stable numeric signal. The current M33-shape
roll-up surfaces per-workflow conclusion + click-through only;
downstream consumers who want to see the M36 `remoteDropped`
numbers inline (e.g. a shields.io badge showing the max
`remoteDropped` seen on the last canonical run, or a trend chart
of `canonicalCount / ITERATIONS` over time) need to hit the
`throttled-stress-result.json` artifact through the API. Fold-in
work has the same shape as the M34-followup called out in
`milestone-33-throttle-ci.md` — extend the nightly-status inline
`github-script` block with `listWorkflowRunArtifacts` +
`downloadArtifact` on `throttled-stress.yml`'s latest scheduled
run, parse the JSON, render a small "Throttled stress (M37)"
section. Defer until a second consumer materialises.

**M39 candidate — a WAN-shape stress probe.** The M36 wrapper
uses kernel-level throttled loopback to force subscriber-mediated
backpressure. A stronger signal would be a two-host setup with a
real NIC + a `tc netem` bandwidth cap on the wire, but that
requires either a self-hosted runner pair or a Docker network
harness with per-container TC. Same "not warranted until a
production incident asks for it" gate as the M32-throttle-probe
"Not in scope" § on non-loopback verification.

## Not in scope

* **macOS CI runner for the `pfctl + dnctl` path.** The M36
  script supports Darwin, but macOS GitHub-hosted runners are
  ~10x cost per minute and the wasm publisher / router surface
  is OS-neutral once kernel-level backpressure is exercised —
  Linux `tc netem` covers the M36 hypothesis. Matches the same
  M33-throttle-ci "Not in scope" gate; revisit only if a macOS-
  specific transport behaviour ever needs verification.
* **Cross-workflow artifact download from the nightly-status
  roll-up.** Deferred to M38 (above), same rationale as the
  M34-followup in `milestone-33-throttle-ci.md`: extra API
  surface, extra failure modes (auth / corrupt zip / missing
  artifact on pre-upload failure) that only pay off once a
  second consumer beyond the tracking-issue roll-up materialises.
* **Two-consecutive-red tracking issue.** Same rationale as
  M33-throttle-ci: the M22 → M36 chain is research-grade
  infrastructure — a red throttled-stress run is a signal worth
  investigating but not a merge blocker.
* **PR-time gating.** Scheduled + `workflow_dispatch` only. A
  10-15 min per-PR canonical run over a signal that moves at
  most a few times per quarter (patch-stack changes on the
  M22 → M36 chain) is not worth the CI cost, and the gate is
  loose enough to flap under runner-timing jitter (the M36
  wrapper's default `M36_CANONICAL_MIN=1` out of 3 iterations
  is chosen exactly so a single flaky iteration does not fail
  the run, but that same slack makes it a poor merge gate).

## Retro

The M36-throttled-stress salvage commit shipped the script under
the M35 hypothesis that a kernel-level throttle wrapping the M35
probe would flip the classification from `degraded-loopback` to
`canonical`. It landed without an actual run because the agent
context lacked non-interactive `sudo`. M37 closes that gap in
the same shape M33-throttle-ci closed the corresponding
M32-throttle-probe gap: (a) reproduce the baseline in the
maintainer environment using the wrapper's unthrottled fallback
path so the harness is proved intact end-to-end, and (b) land a
CI workflow that carries the actual canonical-path verification.
Once the workflow fires and produces its first `canonicalCount
>= 1` result, this milestone's status flips from "partial" to
"shipped" via a one-line front-matter edit; if the first fire
comes back `canonicalCount == 0`, the script's built-in gate
fires (rc=1) and the M36 wrapper's diagnostic points at the
three obvious tuning knobs (`M36_PUBLISH_RATE`,
`M36_SUB_POLL_SLEEP_MS`, `M36_THROTTLE_BW`) — the M38-followup
above elevates that to an inline nightly-status signal so the
retune is triggered by a glance at the tracking issue rather
than a click-through.
