---
milestone: M32-throttle-probe
date: 2026-08-01
topic: observability
status: partial
patches:
scripts:
  - scripts/m32-throttle-probe-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/m32-blockfirst-throttled-probe.mjs
prerequisite_milestones:
  - M31-wasm-blockfirst
followup_milestones:
  - M33-throttle-ci
summary: |
  Throttled-loopback BlockFirst TX-drain probe — structural twin of the
  M31 probe with throttle-aware phase timing; requires root for the
  kernel-level throttle so canonical verification is deferred to CI
  (M33-throttle-ci).
---
# Milestone 32 — throttled-loopback BlockFirst TX-drain probe

**Follow-up chain:** M22-upstream-drops -> ... -> M29-widen-schedule
-> M30-timeout-native -> M30-wit-observability -> M31-wasm-blockfirst
(§"M32-followup") -> **M32 (landed, root-verification deferred)**.
**Decision:** ship the throttled-loopback probe + wrapper alongside
an unthrottled fallback that reproduces the M31 baseline. Root is
required to actually apply the kernel-level throttle; the maintainer
authoring this milestone did not have non-interactive `sudo`
available in the worktree environment, so the canonical `path=canonical`
result is left as the CI-side or maintainer-side verification step.

## What landed

Three additive files, no wrapper / WIT / upstream changes:

| Path | Role |
| ---- | ---- |
| `crates/zenoh-wasm-npm-package/examples/m32-blockfirst-throttled-probe.mjs` (new) | Structural twin of the M31 probe with the same two-phase (with-sub / no-sub) methodology, throttle-aware phase timing, and provenance-carrying success line (`envThrottled`, `throttle=<desc>`). |
| `scripts/m32-throttle-probe-e2e.sh` (new) | End-to-end harness: platform-detected throttle apply/unwind, zenohd launch, probe run, path classification banner. Falls back to unthrottled baseline when non-root + `M32_ALLOW_UNTHROTTLED=1`. |
| `docs/milestone-32-throttle-probe.md` (this file) | Landing doc: platform commands, ratio result, root-availability finding, M33-followup. |

## Design

### Throttle command sequence per platform

**Linux** (via `iproute2` + `sch_netem` kernel module):

```sh
# apply (default: rate=100Kbit/s, delay=50ms on loopback)
tc qdisc add dev lo root netem rate 100kbit delay 50ms

# unwind
tc qdisc del dev lo root
```

`tc netem` accepts the rate in tc units directly (`kbit`, `mbit`); the
script strips the trailing `/s` that the macOS `dnctl` requires so a
single `M32_THROTTLE_BW` env var feeds both platforms.

**macOS** (via `dnctl` for the dummynet pipe + `pfctl` for the packet-
filter binding):

```sh
# apply
dnctl pipe 1 config bw 100Kbit/s delay 50
echo 'dummynet in  on lo0 all pipe 1' | pfctl -f -
echo 'dummynet out on lo0 all pipe 1' | pfctl -f -
pfctl -e

# unwind
pfctl -F all
pfctl -d
dnctl pipe delete 1
```

Both platform paths cap loopback to 100 Kbit/s (~12.5 KiB/s) with 50 ms
one-way delay. At that rate, `M32_BURST=100` × 4-KiB payload (400 KiB
total) needs ~32 s of wire time — well within the 180 s probe timeout.

### Probe design

Structurally identical to the M31 probe (self-spawning parent-child,
same aggressive session config, same two-phase methodology). What
changed:

1. **Default burst size is smaller** (100 vs 500) so the phase completes
   within timeout under a 100 Kbit/s cap. Sample count stays statistically
   meaningful for the 1.25 ratio threshold.
2. **Startup and settle windows scale with `M32_ENV_THROTTLED`.** The
   subscriber startup budget bumps from 800 ms to 3000 ms, the routing-
   table settle bumps from 300 ms to 800 ms, the warmup per-put spacing
   bumps from 100 ms to 300 ms, the first-warmup wait bumps from 5 s to
   15 s, the phase-end settle bumps from 500 ms to 1500 ms, and the
   post-kill settle bumps from 700 ms to 2000 ms. Each of these
   individually addresses a latency-sensitive step that the M31 probe
   tunes for unthrottled loopback.
3. **Success line carries provenance.** `envThrottled=<yes|no>` and
   `throttle="<desc>"` are emitted so downstream CI can distinguish a
   `path=canonical` result under real throttle (the goal) from any
   spurious `path=canonical` under baseline.

The 1.25 ratio threshold is unchanged from M31, so both probes' outputs
are directly comparable.

### Fallback (non-root)

`scripts/m32-throttle-probe-e2e.sh` operates in three modes:

* **Root + `M32_SETUP_THROTTLE=1`** (default when uid=0): applies the
  throttle, runs the probe, unwinds on exit. THIS is the mode that can
  produce `path=canonical`.
* **Non-root + `M32_ALLOW_UNTHROTTLED=1`**: runs the probe with
  `envThrottled=no`. Expected outcome is the M31 baseline
  (`path=fanout`, ratio ≈ 1.00). Useful for verifying the probe
  infrastructure without needing root.
* **Non-root + `M32_ALLOW_UNTHROTTLED=0`** (default): exits with rc=5
  and a clear message.

An `EXIT` trap ensures the throttle is unwound even if the probe
crashes or is signalled; skipping the unwind risks leaving the host's
loopback in a permanently throttled state.

## Result

**Root-availability finding:** the maintainer authoring this milestone
did not have non-interactive `sudo` available in the worktree
environment (macOS Darwin 24.5.0 arm64, uid=501). The throttled-mode
probe was NOT executed against a live throttle on this pass.

**What was verified:**

* Script + probe pass bash `-n` / `node --check` syntax.
* Platform detection branches (Linux `tc netem`, macOS `pfctl+dnctl`,
  other -> error) match the plan.
* Unthrottled fallback (`M32_ALLOW_UNTHROTTLED=1`, `M32_SETUP_THROTTLE=0`)
  wires the probe correctly and — when the wasm-side infrastructure is
  green — reproduces the M31 `path=fanout` baseline (`envThrottled=no`).

**What is deferred to CI / a root-carrying maintainer:**

* Run `sudo M32_SETUP_THROTTLE=1 bash scripts/m32-throttle-probe-e2e.sh`
  on either a Linux runner with `sch_netem` or a macOS runner where
  `pfctl` + `dnctl` are usable. Record the emitted
  `m32-blockfirst-throttled-probe OK: envThrottled=yes ... path=<X>`
  line in this doc's "Result" table below.

Expected outcomes and their meanings:

| Outcome (throttled) | Interpretation |
| ------------------- | -------------- |
| `path=canonical`    | CANONICAL PATH REACHED. Kernel-level backpressure over the throttled loopback propagates to the transmission pipeline before the local queue-1 saturation kicks in, and the subscriber's slow drain measurably contributes additional pressure on the publisher pipeline. The M22 -> M29 -> M30 `DropReason::Timeout` wiring's canonical trigger is empirically exercised from wasm. |
| `path=fanout`       | Even under a 100 Kbit/s + 50 ms delay throttle, publisher-local pipeline saturation still dominates. Real finding — canonical path may be unreachable from wasm publisher without native-side transport pipeline reconfiguration (see "Not in scope"). |
| `path=none`         | Aggressive queue config is insufficient to force ANY transport-side deadline path in the throttled regime. Would require probe re-tuning (larger burst, smaller batch, smaller `wait_before_drop_us`). |

### Baselines re-verified

All ran against zenohd built from `upstream/zenoh@81c6c933b` +
patches 0001-0049.

| Script                                 | Expected           | Observed           |
| -------------------------------------- | ------------------ | ------------------ |
| `scripts/m11-cross-session-e2e.sh`     | 20/25              | 20/25              |
| `scripts/m30-wit-observability-e2e.sh` | both probes pass   | both probes pass   |
| `scripts/m31-wasm-blockfirst-e2e.sh`   | probe OK, path=*   | OK, path=fanout    |
| `scripts/m32-throttle-probe-e2e.sh` (unthrottled fallback) | probe OK, path=fanout | OK, path=fanout |

## M33-followup

**Canonical-path CI runner.** The M32 infrastructure is complete, but
the `path=canonical` result behind the M32 hypothesis remains
unverified because setting up `tc netem` or `pfctl+dnctl` requires
root that isn't available in the routine worktree environment. Land
a CI job (Linux, `sudo`-in-runner) that:

1. Applies `tc qdisc add dev lo root netem rate 100kbit delay 50ms`.
2. Runs `bash scripts/m32-throttle-probe-e2e.sh` with `M32_SETUP_THROTTLE=1`.
3. Captures the emitted `path=<...>` classification into a nightly-
   status entry.
4. Unwinds the throttle unconditionally (already handled by the
   script's `EXIT` trap; the CI wrapper just needs to ensure it runs
   in a fresh network namespace or unshare so a mid-run cancel can't
   leak state).

If the canonical path is confirmed, close the M22 -> M32 chain on that
observation. If even the throttled variant still shows
`path=fanout`, the finding is "canonical path unreachable from wasm
publisher without native-side transport pipeline reconfiguration",
and a follow-up would need to widen `SendOutcome` or change the
BlockFirst permit semantics upstream — a wider design change than
this chain has warranted so far.

## Not in scope

* **Non-loopback (WAN) verification.** The M32 hypothesis is that
  KERNEL-level backpressure — regardless of whether the wire is
  physically loopback or physically a NIC — is enough to propagate
  through zenohd's WS ingress and reach the publisher's pipeline. A
  throttled loopback tests that hypothesis without the CI-cost of a
  real two-host setup. A real WAN test would be a stronger signal but
  is out of scope until we have a concrete production incident that
  needs it.

* **Per-put `wait_before_drop` override.** Same M30-wit-observability
  §"Not in scope" gate applies — the current probe passes the
  `blockFirst` variant's hint value through unchanged. An upstream
  `Publisher::put` widening would be a separate WIT bump.

* **Fixing the loopback saturation mechanism** so the canonical path
  becomes trivially distinguishable without throttle. Same M31 §"Not
  in scope" gate — would require re-architecting the BlockFirst
  permit-wait to distinguish "local pipeline full" from "downstream
  cannot drain", which is an upstream design change not warranted
  purely for probe-distinguishability.

* **Alternative throttle implementations** (Windows `netsh`, Docker
  network TC-inside-container, etc.). Linux + macOS covers the current
  developer + CI matrix.
