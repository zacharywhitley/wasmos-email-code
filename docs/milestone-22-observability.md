---
milestone: M22-observability
date: 2026-07-31
topic: observability
status: shipped
patches:
scripts:
  - scripts/m22-observability-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/put-stats-rate-example.mjs
prerequisite_milestones:
  - M21-wrapper-polish
  - M21-verify
followup_milestones:
  - M23-epoch-reset
  - M23-prometheus
summary: |
  Observability polish — new `PutStatsRateReporter` helper on top of
  `Session.putStats()` plus a WIT doc-comment refresh spelling out reset
  semantics for `reset-put-stats`.
---
# Milestone 22 — Observability polish (rate reporter + reset semantics)

**Status:** Shipped. Wrapper + WIT-doc-only; no new upstream patches or
generated bindings.

## Background

Two loose ends surfaced from M21's landing:

* **M21-wrapper-polish retro** flagged "PutStatsRateReporter helper" as
  a follow-up: the M21 wrapper exposes the enriched drop counters
  (`dropsBySubscriber`, `dropsByReason`) plus `resetPutStats()`, but
  every ops user then writes the same six lines of diff-and-divide over
  a poll loop. A canonical helper removes the boilerplate.
* **M21-verify** ([`docs/milestone-21-verify.md`](milestone-21-verify.md)
  §C.3) observed that `wit/session.wit`'s `reset-put-stats` doc-comment
  does not spell out which fields are covered. Empirically the reset
  clears the drop counters (`dropped`, `subscriberDrops`,
  `dropsBySubscriber`, `dropsByReason.*`) but preserves `totalPuts`,
  `putErrors`, and `lastPutTimestampNs`. Either behaviour is
  defensible; the WIT contract just needs to be written down.

M22 closes both gaps in a single wrapper+doc pass.

## Item 1 — `PutStatsRateReporter`

New helper on top of `Session.putStats()` (see
`crates/zenoh-wasm-npm-package/src/put-stats-rate-reporter.ts`):

```ts
import { PutStatsRateReporter } from '@tegmentum/zenoh-wasm';

const reporter = new PutStatsRateReporter(sess, {
    windowMs: 500,   // first-call bootstrap window
    history: 1,      // no smoothing (default)
});

// One-shot poll:
const r = await reporter.snapshot();
// r.putsPerSec, r.dropsPerSec, r.subscriberDropsPerSec,
// r.dropsBySubscriberDelta, r.dropsByReasonDelta,
// r.absolutePutStats, r.windowMs / startMs / endMs

// Continuous polling:
for await (const rate of reporter.rates(500)) {
    exporter.gauge('puts_per_sec', rate.putsPerSec);
    exporter.gauge('drops_per_sec', rate.dropsPerSec);
    for (const [zid, delta] of rate.dropsBySubscriberDelta) {
        exporter.counter('drops', Number(delta), { zid });
    }
    if (shuttingDown) break;
}

// Reset both the reporter's baseline AND the guest counters:
await reporter.reset();
```

### API shape

```ts
class PutStatsRateReporter {
    constructor(session: Session, options?: {
        windowMs?: number;                 // default 1000 (first-call bootstrap)
        history?: number;                  // default 1 (smoothing window depth)
        now?: () => number;                // default Date.now (test hook)
    });
    snapshot(): Promise<PutStatsRate>;
    rates(intervalMs: number): AsyncGenerator<PutStatsRate>;
    reset(): Promise<void>;
    readonly historyLength: number;
}

interface PutStatsRate {
    windowMs: number;
    startMs: number;
    endMs: number;
    putsPerSec: number;
    dropsPerSec: number;
    subscriberDropsPerSec: number;
    dropsBySubscriberDelta: Map<string, bigint>;
    dropsByReasonDelta: {
        queueFull: bigint;
        faceClosed: bigint;
        unknownSubscriber: bigint;
        timeout: bigint;
        other: bigint;
    };
    absolutePutStats: PutStats;
}
```

### Design decisions

* **Own file, not a Session method.** The helper is stateful (retains a
  ring of prior snapshots for the smoothing window) — living on
  Session would bloat every Session instance with reporter fields even
  when unused. As a standalone class, consumers instantiate one per
  reporter interval, and reporters that get GC'd don't hold the
  Session alive.
* **First-call bootstrap: sleep-then-diff.** The very first
  `snapshot()` (or first yield of `rates()`) has nothing to diff
  against, so the reporter captures a baseline snapshot, sleeps
  `windowMs`, captures another, and returns the delta. Subsequent
  calls diff against the immediate prior snapshot without sleeping —
  the caller controls the poll interval via their own loop.
* **`rates(intervalMs)` as `AsyncGenerator`.** Standard JS iteration:
  `for await`, `break`, `return` all work. Yields the first value
  after `intervalMs` ms (same bootstrap as standalone
  `snapshot()`). Backpressure is intrinsic — a slow consumer stretches
  the effective interval.
* **`history: 1` default, straight diff.** Smoothing is opt-in and
  only affects the scalar rate fields (`putsPerSec`, `dropsPerSec`,
  `subscriberDropsPerSec`). The per-subscriber / per-reason maps
  always diff against the immediate predecessor because "average
  per-subscriber delta across the last N windows" is not the shape
  dashboards want.
* **Clamp negative deltas to zero.** If a consumer calls
  `session.resetPutStats()` (or the reporter's own `reset()`) mid-
  window, the "after" counter is smaller than the "before" counter and
  a naive subtraction yields a negative rate. The reporter clamps all
  such cases to `0n` / `0` so dashboards don't show spurious downward
  spikes.
* **Bigint deltas for `dropsBySubscriberDelta` / `dropsByReasonDelta`.**
  The underlying counters are u64; a long-lived Session could exceed
  `Number.MAX_SAFE_INTEGER`. Consumers converting for plotting do so
  per data point (`Number(delta)`) and accept the precision floor.
* **No explicit `stop()` on `rates()`.** Use `break` inside the
  `for await` loop; the generator's `return` handler closes the
  iterator. Adding a `stop()` method invited a stale-iterator race
  where a caller `stop`ped while another tick was in flight.

### Bundle cost

The new file compiles to 11,378 bytes of JS. Total dist grows from
190,375 bytes (post-M21 measured on this build machine) to 205,181
bytes (+14.5 KB); over the M21 landing-doc baseline of 194,354 bytes,
the delta is +10.8 KB — well under the +30 KB total budget carried
from M21.

## Item 2 — `reset-put-stats` WIT semantics

Extended [`wit/session.wit`](../wit/session.wit)'s `reset-put-stats`
doc-comment with explicit sections for:

* **What CLEARS** — `dropped`, `subscriber-drops`, every slot of
  `drops-by-reason`, every entry of `drops-by-subscriber`.
* **What does NOT clear** — `total-puts`, `put-errors`,
  `last-put-timestamp-ns` (wrapper-owned "since-session-open"
  counters; consumers rely on monotonicity for the `put-backoff`
  advance-detection heuristic).
* **Race semantics** — reset is NOT atomic vs. concurrent `put`; the
  observed non-zero-after-reset window is bounded by the number of
  puts straddling the reset call. A strict snapshot-reset would need
  a lock over the increment site and would perturb the per-put
  latency budget. Trade-off documented as intentional.
* **Recommended usage** — call at known-quiescent epochs;
  use `PutStatsRateReporter` for windowed rates (avoids the reset
  race entirely by diffing snapshots instead of zeroing).

Mirror JSDoc extension on
[`Session.resetPutStats()`](../crates/zenoh-wasm-npm-package/src/session.ts)
covers the same points in TypeScript terms so a consumer reading the
IDE tooltip gets the full contract without cross-referencing the WIT.

### Contract summary

| Counter | On `resetPutStats()` |
| --- | --- |
| `totalPuts` | preserved (monotonic across session lifetime) |
| `putErrors` | preserved (monotonic across session lifetime) |
| `lastPutTimestampNs` | preserved |
| `dropped` | zeroed (best-effort, races bounded to concurrent-put window) |
| `subscriberDrops` | zeroed |
| `dropsBySubscriber` | drained (empty Map until first fresh drop) |
| `dropsByReason.queueFull` | zeroed |
| `dropsByReason.faceClosed` | zeroed |
| `dropsByReason.unknownSubscriber` | zeroed |
| `dropsByReason.timeout` | zeroed |
| `dropsByReason.other` | zeroed |

## Files touched

Wrapper + WIT + docs; no upstream patches or generated-binding
regeneration:

* `crates/zenoh-wasm-npm-package/src/put-stats-rate-reporter.ts`
  (new) — the helper class + `PutStatsRate` /
  `PutStatsRateReporterOptions` types.
* `crates/zenoh-wasm-npm-package/src/index.ts` — export
  `PutStatsRateReporter`, `PutStatsRate`,
  `PutStatsRateReporterOptions`.
* `crates/zenoh-wasm-npm-package/src/session.ts` — extend JSDoc on
  `resetPutStats()` with the covered-fields matrix + race semantics +
  recommended-usage pattern.
* `wit/session.wit` — extend doc-comment on `reset-put-stats` with
  the same content as the JSDoc, in WIT-comment prose.
* `crates/zenoh-wasm-npm-package/examples/put-stats-rate-example.mjs`
  (new) — live-router exercise: opens a session, publishes at 50 Hz
  for 5 s, samples the reporter every 500 ms, asserts non-zero rate
  and reasonable drop rate.
* `scripts/m22-observability-e2e.sh` (new) — dedicated harness for
  future regression protection.
* `docs/milestone-22-observability.md` (this doc, new).

## Verification

* `npm run build` — clean.
* Dist bundle: 190,375 → 205,181 bytes (+14.5 KB). Under the +30 KB
  budget carried from M21's 194,354 bytes baseline.
* `examples/put-stats-rate-example.mjs` against local zenohd
  (`ws://127.0.0.1:7454/`) — OK. Ten 500 ms sample windows, publisher
  at 50 Hz for 5 s. Observed windows read ~50 puts/s per bucket, 0
  drops throughout (clean local run). Success line:
  `put-stats-rate-example OK: samples=11 avgPutsPerSec=44.94 maxDropsPerSec=0.00`.
* `scripts/m22-observability-e2e.sh` — passes end-to-end.
* `scripts/m21-wrapper-polish-e2e.sh` — both phases still pass
  (regression check on the prior wrapper-polish milestone).
* `scripts/m11-cross-session-e2e.sh` — `20/25 samples received`
  (baseline round-trip regression check unchanged).

## Backward compatibility

Every M22 addition is additive:

* New class + types (`PutStatsRateReporter`, `PutStatsRate`,
  `PutStatsRateReporterOptions`) exported from the package root.
* JSDoc / WIT doc-comment extensions on `resetPutStats` — no runtime
  behaviour change; the semantics were already what M21 shipped, just
  now spelled out.
* New example + e2e script — additive on-disk artifacts.

No existing consumer sees a behaviour change; readers of the WIT or
the JSDoc get a clearer contract.

## What M23 would need

* **Publish a Prometheus-format exporter recipe** built on top of
  `PutStatsRateReporter`. The helper produces the raw rates; a small
  wrapper that emits Prometheus text-format lines (one gauge per
  ZID, one counter per drop-reason) would let ops teams grep
  `/metrics` for the wasm publisher's health without hand-writing
  the loop. Same shape as M18's `BoundedReplayQueryable` — canonical
  code path built on top of the observability primitives.
* **`resetPutStats` variants that also clear `totalPuts`.** Requires
  either an upstream WIT extension with a `reset-all` parameter or a
  wrapper-side "shadow baseline" that subtracts the pre-reset
  `totalPuts` value from subsequent reads. The wrapper approach
  breaks `putBackoff`'s advance-detection heuristic (which relies on
  a monotonic counter that never rewinds); either path is a real
  design choice that M22 deliberately deferred.
* **Wall-clock-anchored windows.** Today's reporter uses observed
  scheduler time between snapshots, which drifts slightly under
  contention. A "produce a rate for every wall-clock 1s boundary"
  variant would align nicer with existing time-series stores that
  bucket at second granularity.
