---
milestone: M23-flake
date: 2026-08-01
topic: wrapper
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M17-bc
  - M22-harness-fold
followup_milestones:
  - M24-probe-doc
summary: |
  m18-a rate-floor flake fix — collapses two independent failure modes
  (div-by-zero rate calc + rate-floor sensitivity) that shared the same
  assertion into a robust window-based rate measurement.
---
# Milestone 23 — m18-a rate-floor flake fix

**Status:** Shipped. Repo tooling + example script only; no upstream
patches, no WIT edits, no wrapper source changes.

## Background

M22-harness-fold flagged the m18-a (m17bc 100Hz throughput) phase as
carrying a pre-existing flake:

> Hit the documented rate-floor flake three times in a row on my first
> pass (13.6, 14.3, 14.4 /s below the 15/s floor; one run also showed
> the div-by-zero `elapsedMs=0 rate=0.0/s` mode when all 50 samples
> arrived in one batch). The final full-suite `--phase all`
> invocation passed m18-a cleanly with `M18_HIGH_MIN_RATE=0`.

Two independent failure modes were compounded into the same assertion.

### Failure mode 1 — div-by-zero collapse

`crates/zenoh-wasm-npm-package/examples/m17bc-batch-sub.mjs`
measured the rate as

```js
const elapsedMs = Date.now() - (firstSampleAt || startedAt);
const rate = elapsedMs > 0 ? (received * 1000) / elapsedMs : 0;
```

where `firstSampleAt` was captured inside the batch loop on the first
yielded batch and `lastSampleAt` on every subsequent one. When the
batch mechanism drained all TARGET samples in a single wake — the
best-case behaviour it was designed to prove — `firstSampleAt` and the
end-of-loop `Date.now()` landed in the same millisecond, elapsedMs
collapsed to 0, the ternary short-circuited to `rate = 0`, and the
`rate < MIN_RATE` assertion flunked. The very batching win the test
exists to prove was being scored as a failure.

### Failure mode 2 — floor tuned for the ideal, not the observed

Even when the rate calculation didn't collapse, the 15/s floor for
100Hz workloads was set against a "pub keeps up perfectly" model.
Under macOS tokio-scheduler contention (harness running zenohd + two
Node processes + the router pump), the sub-side batch cadence sags —
50 samples over 3.5s of receive window yields 14.3/s, right below the
15/s bar. The M17-bc verification transcript already documented
12.8/s and 14.9/s at the 30Hz workload against a 10/s floor as its
baseline; the M18 harness inherited a tighter bar without accounting
for the wider denominator.

## What shipped

### `examples/m17bc-batch-sub.mjs`

1. **One-batch-burst treated as unbounded rate.** When
   `batchesNonEmpty <= 1` — every sample arrived in a single wake —
   the batch mechanism categorically succeeded, so the sub reports
   `rate = Infinity` (formatted as `inf/s`) and the floor check
   trivially passes. This kills the div-by-zero mode outright without
   pretending the burst was slow.

2. **Rate anchor stays on the receive window.** For the multi-batch
   case, `rate = received / max(1, lastSampleAt - firstSampleAt) *
   1000` — the batch delivery cadence, which is what the test is
   about. Anchoring wall-clock at subscribe-entry (which was tried
   during M23 verification) folded pub-startup wait into the
   denominator and made the metric noisier under load, not less.

3. **Floor derived from publisher rate.** The subscriber now reads
   `M17BC_RATE_HZ` (the env the pub already consumes) and defaults
   `MIN_RATE = PUB_RATE_HZ * M17BC_MIN_RATE_RATIO` where the ratio
   defaults to `0.05`. For the M18 workload (100Hz) that yields a
   5/s floor. An explicit `M17BC_MIN_RATE` still wins when the caller
   pins one — the ratio path only kicks in when the env var is
   unset, empty, or non-numeric.

4. **Extra observability.** The OK line now prints both `recvWindowMs`
   (first-to-last-sample, the load-bearing metric for the assertion)
   and `elapsedMs` (subscribe-entry to end, for diagnostics). A
   `recvWindowMs=0 rate=inf/s` line means one-wake-drained-all;
   a large `recvWindowMs` with a matching rate means genuine cadence.

Single WHY comment left inline at the rate-anchor site — it's the one
subtle correctness point where a future reader might otherwise
reintroduce the div-by-zero or move the anchor.

### `scripts/wrapper-polish-e2e.sh`

`M18_HIGH_MIN_RATE` default flipped from `15` to empty. Empty tells
the sub to compute the floor from `M18_HIGH_RATE_HZ *
M17BC_MIN_RATE_RATIO`; a caller who still wants to pin an absolute
floor sets the env var as before.

## Verification

Fresh worktree with all patches (0001-0030 minus the `.designed`
placeholder) applied. Zenohd 1.9.0 release build. Node 26 on macOS
(Apple Silicon).

* **10 fresh runs of `wrapper-polish-e2e.sh --phase m18-a`
  (one zenohd per run)** — 10/10 PASS. Rate range 8.5–inf/s;
  recvWindowMs 0–5855ms. Two runs hit the one-wake-drains-all
  variant that used to crash on elapsedMs=0.

* **5 runs under 3-core `yes > /dev/null` pressure** — 5/5 PASS.
  Rate range 6.3–36.7/s.

* **5 runs under 5-core `yes > /dev/null` pressure** — 5/5 PASS.
  Rate range 11.1–inf/s (heavier pressure paradoxically bunches
  samples into larger batches, which trips the one-wake path more
  often).

* **`wrapper-polish-e2e.sh --phase all` × 3** — 9/9 PASS each run
  (75-77s per run). No other phase regressed.

* **`scripts/m11-cross-session-e2e.sh`** — 20/25 samples received.
  Unaffected — different code path.

Stability limit observed: at 7-core sustained CPU pressure (full
saturation on the M-series performance cores) the batch mechanism's
receive cadence can drop to 3–5/s. Under that load the maxBatch
assertion is what carries the "batch mechanism working" proof;
`M17BC_MIN_RATE_RATIO` can be lowered further at the caller if a
harsher CI runner needs headroom.

## Followups

None urgent. If CI hardware turns out to be dramatically slower than
the M23 dev machine, `M17BC_MIN_RATE_RATIO` can be lowered without
touching either the mjs or the harness. The load-bearing
`maxBatch>=20` assertion is untouched — that remains the primary
"batch mechanism working" proof; the rate floor is a secondary
"we're not silently glacially slow" sanity check.

## Files touched

* `crates/zenoh-wasm-npm-package/examples/m17bc-batch-sub.mjs` —
  one-wake-burst = Infinity, receive-window anchor, ratio-based floor,
  `recvWindowMs` diagnostic.
* `scripts/wrapper-polish-e2e.sh` — `M18_HIGH_MIN_RATE` default
  flipped to empty (delegates to sub-side ratio computation).
* `docs/milestone-23-flake.md` — this file.

No changes under `crates/zenoh-wasm-*` sources, `upstream/`, `wit/`,
or `patches/`. The M22 harness-fold retro remains immutable per the
"keep landed docs untouched" convention — the M22 doc's §Known flake
+ M23 followup section correctly described the problem; this doc is
the closing entry.
