---
milestone: M24-rate-reset
date: 2026-08-01
topic: observability
status: shipped
patches:
scripts:
  - scripts/m24-rate-reset-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/rate-reset-epoch-example.mjs
  - crates/zenoh-wasm-npm-package/examples/rate-reset-epoch-smoke.mjs
prerequisite_milestones:
  - M22-observability
  - M23-epoch-reset
followup_milestones:
  - M25-regen-canary
summary: |
  `PutStatsRateReporter.resetAtEpoch(epoch)` companion — wrapper-only
  helper on top of the M23 epoch reset; a metrics pipeline can now anchor
  a rate window on an application epoch.
---
# Milestone 24 — `PutStatsRateReporter.resetAtEpoch(epoch)` companion

**Status:** Shipped. Wrapper-only; no new upstream patches or
generated bindings (the underlying `Session.resetPutStatsAtEpoch`
lands in M23-epoch-reset).

## Background

M23-epoch-reset shipped `Session.resetPutStatsAtEpoch(epoch)` and
`PutStats.resetEpoch`: a caller can stamp an application-defined
cursor on the drop-counter reset, and every subsequent
`putStats()` snapshot carries the stamped epoch back so an ops
consumer can correlate a `dropped == 42` reading with the specific
reset that started counting.

M23-epoch-reset's own retro flagged the follow-up:

> **Wrapper helper: `PutStatsRateReporter` epoch-aware reset.** The
> M22 reporter's `reset()` method calls plain `resetPutStats()`. A
> companion `resetAtEpoch(epoch)` would let a metrics pipeline
> correlate exported deltas with a workload-phase tag.

The gap: an operator building a Prometheus / dashboards pipeline
on top of `PutStatsRateReporter` (see M23-prometheus) had two
partial options and no canonical composition:

1. Call `reporter.reset()`. This clears the reporter ring and the
   drop counters — but goes through plain `resetPutStats()` under
   the hood, so `resetEpoch` on the next snapshot is whatever it
   was before (either `0n` or a stale value from a prior epoch
   reset). Every rate line surfaced by the exporter carries the
   old (or absent) epoch tag.
2. Call `sess.resetPutStatsAtEpoch(epoch)` directly, then hand-clear
   the reporter's snapshot ring — except the ring is private. The
   caller has to construct a fresh reporter (throwing away
   configured `history` depth / clock override / bootstrap window)
   to get the same effect.

M24 closes the gap in a single wrapper method that composes the
two operations correctly.

## Item 1 — `PutStatsRateReporter.resetAtEpoch(epoch)`

```ts
class PutStatsRateReporter {
    // ...existing surface (reset(), snapshot(), rates(), ...)...

    async resetAtEpoch(epoch: bigint | number): Promise<void>;
}
```

Semantics — mirrors the plain `reset()` shape:

- Clears the reporter's internal snapshot ring so the next
  `snapshot()` / `rates()` yield takes a fresh bootstrap.
- Delegates to `Session.resetPutStatsAtEpoch(epoch)` (which routes
  through the M23 raw method, or warns-once and no-ops on a pre-M23
  raw runtime — behaviour inherited from `Session`).
- The `bigint | number` union matches the `Session` method's shape
  so `reporter.resetAtEpoch(Date.now())` works without a manual
  `BigInt(...)` cast.

## Item 2 — `PutStatsRate.resetEpoch` (top-level mirror)

```ts
interface PutStatsRate {
    // ...existing fields (windowMs, putsPerSec, ..., absolutePutStats)...

    /**
     * Convenience mirror of `absolutePutStats.resetEpoch`. Surfaced at
     * the top level so a metrics exporter can label a rate line with
     * the epoch without reaching into `absolutePutStats`.
     */
    resetEpoch: bigint;
}
```

Added to every `PutStatsRate` yielded by `snapshot()` / `rates()`.
Mirrors `absolutePutStats.resetEpoch` exactly — both are populated
from the AFTER snapshot's `PutStats.resetEpoch`. The mirror is
purely for exporter ergonomics: `rate.resetEpoch` reads more
naturally in metric-label code than `rate.absolutePutStats.resetEpoch`.

The mirror is guaranteed to equal `absolutePutStats.resetEpoch` for
any given snapshot — the M24 example enforces this as a per-sample
assertion.

## Item 3 — Prometheus exporter epoch label

`src/prometheus-exporter.ts` was updated to surface the epoch on
the rate families (`puts_per_second`, `drops_per_second`) as an
additional `epoch="<n>"` label:

```
# HELP zenoh_wasm_puts_per_second Puts per second measured over the last snapshot window.
# TYPE zenoh_wasm_puts_per_second gauge
zenoh_wasm_puts_per_second{epoch="1000",session="demo"} 42.00
```

Design notes:

- **Only rate families are epoch-tagged.** The absolute counter
  families (`puts_total`, `put_errors_total`, `drops_total`,
  `drops_by_reason_total`, `drops_by_subscriber_total`) are
  cumulative and are intentionally NOT epoch-tagged; an epoch
  reset does not clear `totalPuts` / `putErrors`, and even the
  drop-counter reset would produce a confusing counter-with-label
  reset that Prometheus's rate() function does not model well.
  Consumers who want to correlate absolute counters with epochs
  can join by the current epoch gauge (a future extension —
  intentionally not shipped in M24; see follow-up).
- **`resetEpoch === 0n` omits the label.** The sentinel value means
  "no epoch-anchored reset has ever landed"; suppressing the label
  in that case keeps pre-M24 (no-reset) output shape unchanged and
  avoids polluting the label set with `epoch="0"` before any
  meaningful epoch has been stamped.
- **Cardinality.** Epochs are a per-workload-phase event by
  convention — a start-of-run tag, a config-swap tag — not a
  per-snapshot event. A caller who stamps a fresh epoch on every
  tick will produce one new time-series per tick; that is a valid
  but unusual pattern and Prometheus will handle it with the
  corresponding storage cost.

## Item 4 — Example + e2e harness

### Wrapper-only smoke test

`examples/rate-reset-epoch-smoke.mjs` — Node-only smoke test that
mocks the `Session` surface and validates the M24 wrapper additions
end-to-end WITHOUT a router / wasm runtime. Two sub-tests:

1. **Reporter.** Constructs a mock session, drives
   `PutStatsRateReporter.snapshot()` across three epoch transitions
   (`0n` → `1000n` → `2000n`), and asserts:
   - `resetAtEpoch(epoch)` delegates to
     `Session.resetPutStatsAtEpoch(epoch)`.
   - `resetAtEpoch` clears the reporter's internal history ring.
   - `PutStatsRate.resetEpoch` mirrors
     `absolutePutStats.resetEpoch` on every snapshot.
   - Plain `reset()` does not touch the epoch cursor.
2. **Exporter.** Drives `PrometheusExporter.forceSnapshot()` across
   the same transitions and asserts:
   - Rate families omit the `epoch` label when `resetEpoch === 0n`.
   - Rate families carry `epoch="<n>"` after `resetPutStatsAtEpoch`.
   - Absolute-counter families never carry the `epoch` label.
   - The label value updates on subsequent
     `resetPutStatsAtEpoch(N)` stamps.

The smoke test is the primary M24 gate — it validates the wrapper
code paths deterministically and does not depend on a fresh
runtime.

### Live-router demo

`examples/rate-reset-epoch-example.mjs` — four-phase demo:

1. **Baseline (no epoch stamped).** Publish for 2 s, sample every
   500 ms. Every sample must carry `resetEpoch === 0n`, and the
   top-level mirror must equal `absolutePutStats.resetEpoch`.
2. **`resetAtEpoch(1000)` then publish.** Every subsequent sample
   must carry `resetEpoch === 1000n`, and `putsPerSec` /
   `dropsPerSec` must remain non-negative (the M22-observability
   clamp-to-zero contract still holds across the reset).
3. **`resetAtEpoch(2000)` then publish.** Every subsequent sample
   must carry `resetEpoch === 2000n` (epoch cursor moved forward).
4. **Plain `reset()` regression guard.** Calling the plain
   `reset()` must NOT clear the epoch cursor slot; a fresh
   `sess.putStats()` after the plain reset must still read
   `resetEpoch === 2000n`.

`scripts/m24-rate-reset-e2e.sh` — canonical harness. Two phases:

- **Phase 0 (smoke).** Runs `rate-reset-epoch-smoke.mjs`
  wrapper-only; no router required. Always runs (unless disabled
  via `M24_RUN_SMOKE=0`).
- **Phase A (live).** Runs `rate-reset-epoch-example.mjs` against a
  fresh zenohd on `ws://127.0.0.1:7456/` (distinct port from
  M22/M23 so the harnesses can run concurrently). Auto-skipped
  when `runtime/wasm/session.js` predates M23-epoch-reset (grep
  canary; see the retro note in the M23 landing) — the wrapper's
  warn-once fallback would render the phase's assertions
  non-deterministic in that case. The phase 0 smoke test already
  validated the wrapper code against a mock session, so a stale
  runtime does not weaken M24's overall coverage; it only defers
  the end-to-end assertion until the runtime is regenerated.

Same shape as `m22-observability-e2e.sh` / `m23-epoch-reset-e2e.sh`
— patch canary (0031), package build, zenohd startup, example run,
log capture.

## Design decisions

- **Add a top-level `resetEpoch` mirror on `PutStatsRate`?** Yes.
  The mirror is a single bigint copy; the ergonomic win for
  exporters (one property access vs. two) outweighs the ~16 bytes
  per snapshot. The mirror is documented as guaranteed to equal
  `absolutePutStats.resetEpoch`, so a strict consumer can pick
  either.
- **Rename `reset()` → `resetAtEpoch(0n)`?** Considered and
  rejected. The plain `reset()` is deliberately epoch-agnostic —
  the WIT contract (M23) documents that plain
  `resetPutStats()` leaves the epoch slot alone, so a caller who
  did NOT stamp an epoch is different from a caller who stamped
  epoch 0 (`0n` is the unset sentinel). Overloading a single method
  would collapse that distinction. Two methods with parallel names
  keep the split visible.
- **Surface the epoch as a Prometheus label rather than a separate
  gauge?** As a label — Prometheus consumers already know how to
  filter / group by labels, whereas a separate `reset_epoch` gauge
  would need a documented convention for joining it against the
  rate families. Labels also keep the epoch tied to the rate
  measurement that generated it in a single time-series entry,
  which is what a dashboard alerting rule wants.

## Verification

- `cd crates/zenoh-wasm-npm-package && npm run build` — clean.
- Bundle delta — `put-stats-rate-reporter.js` +~2 KB, mostly
  doc-comments; `prometheus-exporter.js` +~2 KB, mostly doc-
  comments. Under the M22 wrapper-polish bundle budget.
- `scripts/m24-rate-reset-e2e.sh` phase 0 (smoke) — passes; three
  reporter snapshots + three exporter renders across two epoch
  transitions, all wrapper-side.
- `scripts/m24-rate-reset-e2e.sh` phase A (live) — auto-skipped on
  the current worktree because `runtime/wasm/session.js` predates
  M23-epoch-reset (a pre-existing baseline state — the M23 commit
  shipped the wrapper additions but the transpiled runtime does
  not carry `resetPutStatsAtEpoch`). Re-enables after a
  `regen-runtime.sh` pass with the M23 patches applied. Same
  precondition applies to `scripts/m23-epoch-reset-e2e.sh` in the
  baseline.
- Baseline e2es (wrapper-side) unaffected:
  - `scripts/m22-observability-e2e.sh` — passes.
  - `scripts/m23-prometheus-e2e.sh` — passes (does not exercise
    epoch stamping, so unaffected by the runtime staleness).

## Follow-up for M25

- **Reset-epoch gauge companion for absolute-counter families.**
  M24 tags only the rate families with the epoch. A single
  `zenoh_wasm_put_stats_reset_epoch` gauge (one series per
  session, value = current epoch) would let a dashboard join
  absolute-counter deltas against the epoch cursor without
  polluting every counter family's label set. Trivial addition
  to the exporter; deferred out of M24 to keep the label-vs-gauge
  design decision explicit and reviewable.
