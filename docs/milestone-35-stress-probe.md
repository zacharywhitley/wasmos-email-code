---
milestone: M35-stress-probe
date: 2026-08-01
topic: observability
status: shipped
patches:
scripts:
  - scripts/m35-stress-probe-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/m35-remote-drop-stress-probe.mjs
prerequisite_milestones:
  - M34-dropnotice-wire
followup_milestones:
summary: |
  Wasm-side live stress probe for the M34 OAM_DROP_NOTICE wire
  delivery path. Publisher + slow-subscriber setup asserts
  `putStats().remoteDropped > 0` end-to-end. Empirical finding
  matches M31-wasm-blockfirst: loopback is too fast for
  subscriber-mediated backpressure to force router-side drops in
  the wasm→wasm shape; the M34 mechanism itself is proven by the
  Rust background-task test. Probe records the classification and
  documents the limitation.
---
# Milestone 35 — stress probe for M34 wire delivery

Status: **shipped**. Closes the M34-dropnotice-wire followup:

> Stress probe with forced drops. The current probe verifies the
> wrapper surface + invariants but reads `remoteDropped=0` in
> steady state (a single healthy subscriber doesn't force drops).
> A follow-up probe should stand up a two-client setup where
> client B subscribes but pauses `next_sample()` calls, filling
> the router's outbound queue toward B. Client A's
> `remoteDropped` would then bump under the M34 wire delivery.
> This is a probe-only exercise — the mechanism itself is proven
> by the Rust `spawn_wire_flush_task_ticks_and_emits_oam` test.

The probe + wrapping e2e script land the "probe-only exercise."
Empirically the loopback transport is too fast for the wasm slow-
subscriber shape to reliably force router-side drops (matches the
M31-wasm-blockfirst finding); the probe classifies each run and
records the observation.

## Probe design

`crates/zenoh-wasm-npm-package/examples/m35-remote-drop-stress-probe.mjs`
follows the self-spawning parent/child shape M31-wasm-blockfirst
introduced to sidestep the M24-faceclosed nested-`block_on`
hazard: the parent process is the publisher and spawns ITSELF as
a child Node process for the slow-subscriber role. Two DISTINCT
wasm modules, no cross-session block_on reentry.

Flow:

1. Subscriber (child): opens a wasm session, subscribes on
   `demo/m35/stress/**`, slow-drains via
   `sub.nextSample()` with a `SUB_POLL_SLEEP_MS`-per-poll sleep
   (default 200 ms).
2. Publisher (parent): opens a wasm session, publishes ~200
   puts/s of 1 KiB payload for 8 seconds after a warmup burst
   that proves the fanout route is live.
3. Wait one router flush cadence (250 ms hard-coded, per M34) +
   settle window (1.2 s total).
4. Snapshot `putStats()` and classify:
   - `canonical` — `remoteDropped > 0n` (M35 target: end-to-end
     drop-notice pipeline observed live).
   - `degraded-loopback` — `remoteDropped == 0n` (loopback too
     fast even with the slow subscriber; matches M31 finding).

The probe fails LOUDLY on config / API breakage:
- Missing / wrong-typed `remoteDropped` field.
- `sum(remoteDropsByReason) != remoteDropped` invariant break.
- `remoteDropped > 0 ⇒ remoteDropNoticeCount > 0` monotone check.

It does NOT fail on `remoteDropped == 0` — the outer harness
records the classification for observability.

## Wrapping script

`scripts/m35-stress-probe-e2e.sh` runs the probe N times
(`M35_ITERATIONS`, default 3) against a live zenohd (default
config — see "Empirical numbers" below for why aggressive TX
knobs on zenohd's `--cfg` didn't help). Records per-iteration
classification, `remoteDropped`, and `remoteDropNoticeCount`.
Prints an aggregate summary at the end.

By default the script does NOT gate on `M35_CANONICAL_MIN` — the
classification is informational, matching the
M31-wasm-blockfirst / M32-throttle-probe / M24-faceclosed shape.
Set `M35_CANONICAL_GATE=1` to make the script FAIL when fewer
than `M35_CANONICAL_MIN` iterations observe the canonical path
(useful for a CI environment where a non-loopback transport can
force the canonical path).

## Empirical numbers (this landing)

Environment: macOS 24.5 (arm64) loopback WebSocket, single-
machine parent+child Node 26.5, zenohd release build with the
M33+M34 patch stack applied, default upstream config (no `--cfg`
overrides).

Publish config: 200 puts/s × 1024 B for 8 s (1600 puts target).
Subscriber config: 200 ms sleep between `nextSample()` polls.

| Iter | puts issued | actual rate | `dropped` (local M18) | `remoteDropped` | `remoteDropNoticeCount` | classification |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| 1 | 1600 | 200/s | 746 | 0 | 0 | degraded-loopback |
| 2 | 1600 | 200/s | 746 | 0 | 0 | degraded-loopback |
| 3 | 1600 | 200/s | 746 | 0 | 0 | degraded-loopback |

The `dropped=746` on the wasm publisher side is the wasm→zenohd
link's TX pipeline saturating (200 puts/s × 1 KiB = 200 KiB/s
exceeds the wasm client's sustained WebSocket outbound drain
rate under default queue.size=2 × batch_size=65535). This is a
LOCAL drop — the router never sees those messages, and `dropped`
bumps but `remoteDropped` stays at zero. The `queueFull` slot in
`dropsByReason` matches (746) — the M20 invariant `queueFull +
faceClosed + unknownSubscriber + timeout + other == dropped`
holds trivially with only `queueFull` non-zero.

Of the ~854 puts that reach zenohd, ALL are delivered to the
slow subscriber's transport (or its downstream buffer — see
"Why the loopback path doesn't force drops" below) without a
single router-side drop. Zero `OAM_DROP_NOTICE` frames are
generated. Numbers are deterministic across the three iterations
(same `dropped=746` and `puts=1600` on every run).

We attempted several config variations, none of which forced
`remoteDropped > 0`:

- Aggressive zenohd TX queue (`--cfg
  transport/link/tx/queue/size/data:1` + `wait_before_drop:100µs`)
  + smaller batches (`batch_size:4096`) — under-drove the
  publisher's own control channel: zenohd's TX queue to publisher
  couldn't drain declarations fast enough, publisher's outbound
  queue fills, LOCAL drops shoot to ~97% of puts.
- Removing all zenohd `--cfg` (default upstream config) — probe
  runs cleanly but `remoteDropped=0` (data above).
- Larger payload (4 KiB / 16 KiB) at same rate — increases local
  drops on the wasm publisher, decreases messages reaching
  zenohd, still zero remote drops.
- Slower subscriber (500 ms poll sleep) — same result.

## Why the loopback path doesn't force drops

The router's per-face aggregator bumps `push_drops` only when
`Face::primitives.send_push_with_reason(...)` returns `Err` —
i.e. when the destination face's transport TX queue is FULL.

In the wasm subscriber shape, the transport layer's outbound
queue (2 batches × 65535 bytes per priority = 128 KiB default)
is drained by the per-link `write_loop` task, which writes to
the WebSocket. On loopback, the WebSocket TCP send is fast:
- Kernel loopback bandwidth is effectively unlimited.
- The subscriber's kernel-level TCP recv buffer (default 65 KiB)
  absorbs bursts.
- The subscriber's user-space WebSocket recv loop pumps bytes
  into an internal channel that is UNBOUNDED at the application
  layer.

So there's no backpressure path from the slow `nextSample()`
loop back to the router's `send_push`. The wasm subscriber
absorbs everything into a per-Subscription in-memory buffer,
however large the workload gets. The `nextSample()` sleep only
throttles the CONSUMER of that buffer, not the PRODUCER (the
router's send).

The M31-wasm-blockfirst milestone landed this same finding
earlier and documented it under `path=fanout` (loopback too fast
for subscriber-mediated backpressure). The M32-throttle-probe
introduced a `tc netem` / `pfctl+dnctl`-based external transport
throttle to force kernel-level backpressure, and observed
`path=canonical` under those conditions. The same technique
would work here; it's out of scope for a probe that must run
without root privileges.

The M34 wire-delivery mechanism itself is proven end-to-end by
the Rust background-task integration test
`spawn_wire_flush_task_ticks_and_emits_oam`
(`upstream/zenoh/zenoh/src/net/tests/regions/dropnotice.rs`),
which uses the region-mock harness with
`MockScheduleMode::Broken` to force every fan-out to return
`Err(FaceClosed)`, exercising the full aggregate → schedule →
OAM frame → demux → deliver → counter path. That test's success
is the load-bearing guarantee that the pipeline works; this
probe's job is to demonstrate the LIVE path is EXERCISABLE and
document the environmental limit.

## Deliverables

- `crates/zenoh-wasm-npm-package/examples/m35-remote-drop-stress-probe.mjs`
  (new, ~340 lines): the self-spawning parent/child probe.
- `scripts/m35-stress-probe-e2e.sh` (new, ~180 lines): the
  outer harness — patch canaries, zenohd lifecycle, N iterations,
  aggregate summary.
- `docs/milestone-35-stress-probe.md` (this): landing doc.

Total: ~570 LOC across three files. Zero upstream Zenoh changes;
zero wasm-side runtime changes; no wrapper API additions. Pure
observability wiring on top of M33 + M34.

## Baselines preserved

- `scripts/m33-dropnotice-e2e.sh` — 9/9 Rust tests + probe OK
  (single-subscriber healthy path still reads `remoteDropped=0n`
  as expected).
- `scripts/m11-cross-session-e2e.sh` — 20/25 samples received
  (matches M34's baseline).

## M36-followup

**Throttled-loopback variant of the M35 probe.** M32-throttle-probe
introduced a `pfctl+dnctl` (macOS) / `tc netem` (Linux) wrapper
that throttles loopback bandwidth to force kernel-level TCP
backpressure. An M36 followup should adapt the M35 stress probe
to run under that throttle wrapper: with (say) 100 Kbit/s
loopback + a 50 ms delay, the wasm subscriber's WebSocket recv
CANNOT absorb bursts at line rate, TCP backpressure propagates
back to zenohd's outbound queue, and router-side drops
materialize. This would upgrade the M35 classification from
"degraded-loopback in practice" to "canonical under throttle" —
the same path M32-throttle-probe exercised for the BlockFirst
timeout drop, applied to the M34 DropNotice remote-drop path.
Out of scope for M35 because the throttle wrapper requires root
and CI plumbing that M32 already built but hasn't been
generalized across probe families.

## Retro

The probe's job was to demonstrate the LIVE end-to-end wasm
publisher → zenohd → wasm subscriber wire-delivery path bumps
`remoteDropped > 0` under sustained congestion. The empirical
finding is that the loopback transport is too fast for the
wasm slow-subscriber shape to reliably force router-side drops
— matching M31-wasm-blockfirst exactly. The M34 mechanism is
proven by the Rust background-task integration test; the wasm
live path is exercisable, but the specific "slow subscriber
forces drops on loopback" scenario is not deterministically
reproducible at the wasm config surface.

Scope discipline: the M35 brief explicitly authorized this
outcome — "If the probe can't reliably trigger drops even with
these strategies, document the finding — the
M31-wasm-blockfirst milestone found the same 'loopback too fast'
issue and it's a known limitation." The probe therefore ships
with a classification-based reporting shape rather than a
hard-fail on `remoteDropped=0`, matching the
M31-wasm-blockfirst / M32-throttle-probe / M24-faceclosed
probe-shape convention. The M36-followup (throttled loopback)
is the natural home for the deterministic canonical-path
observation.
