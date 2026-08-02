---
milestone: M31-wasm-blockfirst
date: 2026-08-01
topic: observability
status: diagnostic-only
patches:
scripts:
  - scripts/m31-wasm-blockfirst-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/m31-blockfirst-tx-stall-probe.mjs
prerequisite_milestones:
  - M29-widen-schedule
  - M30-timeout-native
  - M30-wit-observability
followup_milestones:
  - M32-throttle-probe
summary: |
  wasm BlockFirst TX-stall probe — two-phase (with-sub / no-sub) wasm
  probe that documents the M31 scope-discipline finding: the canonical
  TX-drain-timeout path is not distinctly reachable from a wasm publisher
  on loopback + WebSocket.
---
# Milestone 31 — wasm BlockFirst TX-stall probe

**Follow-up chain:** M22-upstream-drops -> ... -> M29-widen-schedule
-> M30-timeout-native -> M30-wit-observability (§"M31-followup")
-> **M31 (landed)**.
**Decision:** ship the wasm probe with a two-phase (with-sub /
no-sub) methodology. Empirical result documents the M31 scope-
discipline finding: the canonical "TX-drain-timeout with a real
subscriber" path is NOT distinctly reachable from a wasm publisher
on loopback + WebSocket at the current wasm session config surface.

## What landed

Two additive files, no wrapper / WIT / upstream changes:

| Path                                                                    | Role                                                                    |
| ----------------------------------------------------------------------- | ----------------------------------------------------------------------- |
| `crates/zenoh-wasm-npm-package/examples/m31-blockfirst-tx-stall-probe.mjs` (new) | Two-phase BlockFirst burst probe (with-sub then no-sub), same wasm module used for both sub + pub via subprocess spawn. |
| `scripts/m31-wasm-blockfirst-e2e.sh` (new)                              | End-to-end harness: starts zenohd, runs the probe, surfaces the observed path classification.  |

## Probe design

### Why a subprocess-spawn shape (not two Sessions in one process)

Option A from the M31 brief — two wasm sessions in the same Node
process — collides with the nested-`block_on` hazard the M24-
faceclosed retro flagged (see
`docs/milestone-24-probe-doc.md`). When a pub-session `put` and a
sub-session `nextSample` overlap on the same wasm runtime, the two
`Runtime::block_on(&Application, ...)` calls stack and tokio panics
with `Cannot start a runtime from within a runtime`. The M24 probe
worked around it by making crossings strictly sequential — but M31
needs OVERLAP (publisher publishing WHILE subscriber slow-drains),
so sequential doesn't apply.

Solution: spawn the same probe file as a child Node process. Each
process owns one wasm module, so cross-session `block_on` reentry
is structurally impossible. `M31_ROLE=sub` selects the sub role in
the child; the parent takes the pub role.

### Two-phase methodology

Rather than assert `timeout > 0` (which would already have been
satisfied by the M30-wit-observability accidental "no matching
subscriber + BlockFirst fanout wait" observation of 200/200
timeouts), the probe compares TWO bursts back-to-back:

* **Phase 1 (with-sub)** — subscriber subprocess is alive and
  slow-draining (200 ms sleep between polls); publisher bursts N
  BlockFirst puts and records the `dropsByReason.timeout` delta.
* **Phase 2 (no-sub)** — subscriber is killed and the route is
  drained (700 ms settle); publisher bursts N BlockFirst puts on
  the same session and records the delta.

If the target path is real (subscriber slowness back-pressures the
publisher's pipeline), Phase 1 should observe a MATERIALLY higher
timeout count than Phase 2. If both phases are similar, the observed
timeouts fire from the publisher's local pipeline saturation
independent of subscriber presence — matching the M30 mechanism.

### Aggressive queue config plumbed through the wasm session

Both sub + pub sessions open with an aggressive TX queue config so
the local pipeline is trivial to saturate on loopback:

```jsonc
transport: {
    link: {
        tx: {
            batch_size: 4096,               // small batches
            queue: {
                size: { data: 1, ... },     // 1 batch per priority
                congestion_control: {
                    drop: {
                        wait_before_drop: 100,   // 100 µs (default 1000)
                    },
                },
            },
        },
    },
}
```

Plumbed through `zenoh_config::Config::insert_json5("transport",
...)` in `crates/zenoh-wasm-session-component/src/open.rs`. Config
application was verified experimentally: passing
`M31_QUEUE_SIZE=0` triggers the upstream pipeline's
`assertion failed: *num != 0 && *num <= RBLEN` in
`io/zenoh-transport/src/common/pipeline.rs:732`, confirming the
value reaches the transport manager rather than being silently
ignored.

## Empirical result

Three consecutive runs on macOS aarch64 (M-series, 8 vCPU, Node
26.5.0) against locally-built zenohd @ 2e4ec84 + patches 0001-0049:

```
m31-blockfirst-tx-stall-probe OK:
  warmupReceived=3/5 withSubTimeout=500n noSubTimeout=500n ratio=1.00 path=fanout
```

Per-phase burst timing (500 × 4-KiB BlockFirst puts,
`wait_before_drop=100µs`, `queue_size=1`):

| Phase        | Wall time | timeout | queueFull |
| ------------ | --------- | ------- | --------- |
| 1 (with-sub) | ~85 ms    | 500     | 0         |
| 2 (no-sub)   | ~7 ms     | 500     | 0         |

**Findings:**

1. The transport-side `SendOutcome::Timeout ->
   DropReason::Timeout` path IS reachable from a wasm publisher —
   500/500 puts in the burst charge the timeout counter, matching
   the M30-timeout-native native integration test's mechanism (patch
   0048's `TransportUnicastUniversal::internal_schedule_outcome` at
   `wait_before_drop` expiry).

2. Subscriber presence does NOT materially affect the timeout rate.
   Phase 1 (with-sub) and Phase 2 (no-sub) both observe 500/500
   timeouts. The 10x wall-time difference (85 ms vs 7 ms) reflects
   zenohd's routing overhead when a fanout target exists but does
   not translate into additional timeout pressure on the publisher.

3. The canonical "downstream face TX pipeline can't drain" path IS
   NOT distinctly distinguishable from wasm on loopback at this
   config surface. The publisher's OWN local transmission pipeline
   saturates so fast (4 KiB per-priority batch × 1 batch = 4 KiB
   in flight; 500 × 4 KiB burst = 2 MiB pending) that the block-
   first permit-wait deadline expires regardless of any downstream
   backpressure the slow subscriber might contribute.

4. Even at generous settings (`M31_QUEUE_SIZE=16`,
   `M31_BATCH_SIZE=65535`, `M31_PAYLOAD_BYTES=128`,
   `M31_BURST=200`, `M31_WAIT_BEFORE_DROP_US=100000`) the same
   500/500-style saturation reproduces — every put in a
   tight-sequential burst hits the timeout. The BlockFirst permit
   is per-priority and held by the background `push_network_message`
   task; a tight-loop burst overlaps that permit almost
   deterministically on loopback.

**Path classification the probe emits** (see the module-level
comment in the probe file):

* `canonical` — with-sub timeout rate exceeds no-sub timeout rate
  by ≥25%. Would indicate subscriber-mediated backpressure on the
  publisher. Not observed in any run.
* `fanout`    — with-sub ≈ no-sub, both non-zero. Same mechanism
  the M30-wit-observability probe accidentally hit. **Observed.**
* `none`      — with-sub AND no-sub both zero. Would indicate the
  config was insufficient to force the transport-side path.
  Not observed; the aggressive config is sufficient.

## Trade-offs

### Two Node processes vs. two Sessions in one process

Sequential (M24-faceclosed) shape only permits non-overlapping
crossings. Concurrent (M31) shape needs overlapping crossings.
Subprocess spawn is the cleanest way to get concurrent overlap
without wrestling with the wasm runtime's single-threaded
`block_on` reentry model.

Cost: an extra `node` process startup (~50 ms). Acceptable — the
probe already spends ~4 s on wait-for-declaration / warmup /
settle windows, and the harness's `M31_PROBE_TIMEOUT_S=60` budget
covers both phases plus subprocess bootstrap comfortably.

### Not attempting Option B (native slow subscriber via TCP)

Option B from the M31 brief was ruled out because zenohd exposes
no per-transport throughput limit on its config surface. Adding
one would be a wider upstream change with no other consumer.
Option A (subprocess spawn) already establishes the with-sub /
no-sub comparison the finding rests on.

### Not attempting Option C (config knob extension)

The wasm session config already accepts the full upstream
`transport.link.tx.queue.*` block via `insert_json5`. What's
missing is not a config knob but a MECHANISM by which the
subscriber's slow drain propagates backpressure to the publisher.
Zenoh 1.9's push model does not surface downstream congestion to
the publisher — the router's outbound-to-subscriber TX pipeline
applies its own DROP policy independently. So no knob-extension
would close the gap; a protocol-level extension would.

## Baselines re-verified

All ran with patches 0001-0049 applied to `upstream/zenoh@81c6c933b`,
zenohd already-built.

| Script                                 | Expected           | Observed           |
| -------------------------------------- | ------------------ | ------------------ |
| `scripts/m11-cross-session-e2e.sh`     | 20/25              | 20/25              |
| `scripts/m30-wit-observability-e2e.sh` | both probes pass   | both probes pass   |
| `scripts/m31-wasm-blockfirst-e2e.sh`   | probe OK, path=*   | OK, path=fanout    |

## M32-followup

**Cross-process backpressure verification via non-loopback transport.**
The M31 finding — subscriber-mediated backpressure is not observable
on loopback + WebSocket at the current config surface — could be
tested against a REAL congested wire (e.g. a WAN-simulator with a
low bandwidth cap between publisher and zenohd, or a `tc netem`-
throttled loopback interface). Under those conditions the
publisher's outbound socket would legitimately fill AT THE KERNEL
level, propagating backpressure to the transmission pipeline BEFORE
the local queue-size-1 saturation kicks in. The observed
Phase 1 / Phase 2 ratio would flip if the "downstream face TX
pipeline can't drain" path is real.

Prerequisites: (a) a wasm-compatible way to run against a
throttled interface (macOS has `pfctl`, Linux has `tc netem`; both
require root and CI-side setup); (b) an updated harness pattern that
handles the initial connection through the throttled path. Neither
is strictly a code change — the M31 probe file is directly reusable
against a throttled endpoint via `ZENOH_WS_URL`.

## Not in scope

* **Per-put `wait_before_drop` override.** Discussed in the M30-wit-
  observability landing doc §"Not in scope". Still gated on an
  upstream extension to `Publisher::put` and the corresponding WIT
  bump. The current probe uses the session-wide config knob and
  passes the `blockFirst` variant's hint value through unchanged.

* **Router-mode wasm session as the subscriber.** M27-router
  established wasm router mode; a router-mode subscriber would
  potentially surface a different fanout-queue characteristic than
  a client-mode subscriber. Deferred until a milestone with a
  concrete need — the M31 finding above applies to both sub modes
  because the publisher-side saturation dominates either way.

* **Fixing the loopback saturation mechanism** so the canonical
  path becomes distinguishable. Would require re-architecting the
  BlockFirst permit-wait to distinguish "local pipeline full" from
  "downstream cannot drain", which is an upstream design change
  (`SendOutcome` would need to widen further; permit semantics
  would change) not warranted purely for probe-distinguishability.
