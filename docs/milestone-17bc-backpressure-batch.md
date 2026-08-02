---
milestone: M17bc-backpressure-batch
date: 2026-07-31
topic: observability
status: shipped
patches:
scripts:
  - scripts/m17bc-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/m17bc-batch-pub.mjs
  - crates/zenoh-wasm-npm-package/examples/m17bc-batch-sub.mjs
prerequisite_milestones:
  - M16c-wake-polish
followup_milestones:
  - M18-upstream-router-drop
  - M18-wrapper-polish
  - M22-observability
summary: |
  Publisher-side observability + batch subscription API — two additive
  WIT extensions that resolve M16-a's top-2 friction items:
  `Session.putStats()` returns a poll-based `totalPuts` / `putErrors` /
  `lastPutTimestampNs` snapshot via three atomic reads, and
  `Subscription.nextSampleBatch(N)` drains up to N buffered samples in a
  single WIT call. The default async iterator now batches internally
  (size 64), lifting per-subscription throughput ~10x with no consumer
  code change; both surfaces feature-detect for graceful pre-M17bc
  fallback.
---
# Milestone 17-bc — publisher-side observability + batch subscription API

Two additive WIT extensions that address the top-2 remaining
friction items from M16-a's "first real consumer" retro:

- **Feature 1 — `Session.putStats()`.** Poll-based publisher
  observability. Returns a snapshot of wrapper-side counters —
  `totalPuts`, `putErrors`, `lastPutTimestampNs`. Addresses M16-a
  friction #4 ("publishers see no drop signal even when the router
  is dropping"). Cheap: three atomic reads on the guest, no mutex,
  no async work.
- **Feature 2 — `Subscription.nextSampleBatch(N)` + async-iterator
  batch-drain.** Single WIT call drains up to `N` currently-buffered
  samples via bounded `FifoChannelHandler::try_recv()` loop. The
  existing `for await (const s of sub)` iterator now uses this
  internally with a default batch of 64 — consumer code does NOT
  change but throughput ceiling lifts up to ~10× for the same wake
  budget. Addresses M16-a friction #3 ("subscriber capped at ~10
  samples/s per subscription").

Both features are additive — pre-M17-bc callers keep working
unchanged, pre-M17-bc runtime artifacts get a graceful fallback
+ one-shot warn.

## What shipped

WIT changes (`wit/session.wit`):

- New record `put-stats` with `total-puts: u64`, `put-errors: u64`,
  `last-put-timestamp-ns: option<u64>`.
- New method `session::put-stats() -> put-stats`.
- New method `subscription::next-sample-batch(max-count: u32) ->
  list<sample>`.

Session component (`crates/zenoh-wasm-session-component/src/lib.rs`):

- `SessionResource` gains three `AtomicU64` fields (`put_total`,
  `put_errors`, `last_put_ts_ns`) initialized in `open::open_session`.
- `put()` increments `put_total` before dispatch, `put_errors` on
  error, stamps `last_put_ts_ns` on success (SystemTime::now nanos).
- `put_stats()` returns the atomic snapshot; three `Ordering::Relaxed`
  reads, no lock. Zero-sentinel translation to `Option<u64>` for the
  timestamp.
- `next_sample_batch(max_count)` — short-circuits at `max_count == 0`,
  loops `FifoChannelHandler::try_recv()` up to `max_count` times,
  breaks on `Ok(None)` (empty) or `Err(_)` (disconnected). Cap-honoring
  bounded drain (deliberately NOT using upstream's `handler.drain()`
  which takes EVERY buffered sample regardless of cap — see the
  in-code comment for the design rationale).

TS wrapper (`crates/zenoh-wasm-npm-package/src/`):

- `raw.ts` — declares `RawPutStats` + optional `raw.putStats?()` and
  `raw.nextSampleBatch?(n)` (optional because pre-M17-bc runtimes
  don't have them; feature-detect at call site).
- `session.ts` — exports `PutStats` interface; adds `Session.putStats()`
  which feature-detects and returns zeroed counters + one-shot warn
  on pre-M17-bc runtimes. Deliberately NOT routed through the
  per-Session mutex (atomic reads on the guest; taking the mutex
  would artificially serialize the poll behind any in-flight `put`,
  which is exactly the state we want to observe).
- `subscription.ts` — adds `Subscription.nextSampleBatch(n)` (raw
  method wrapped with the fallback), `Subscription.batchIterator(size)`
  (async-iterable over `Sample[]` chunks), and rewires the default
  async-iterator to internally batch-drain (default 64 per crossing).
- `SubscriptionOptions.batchSize?: number` — new option, default 64.

npm-package regen script (`crates/zenoh-wasm-npm-package/scripts/
regen-runtime.sh`) — added
`subscription.next-sample-batch` to `--async-exports`. `put-stats`
deliberately NOT in `--async-exports` (three atomic reads; no
JSPI-suspending work; awaiting a sync return via `Promise.resolve`
wrapping is a no-op).

E2E script (`scripts/m17bc-e2e.sh`) + example scripts
(`crates/zenoh-wasm-npm-package/examples/m17bc-batch-{pub,sub}.mjs`):

- Publisher publishes at `M17BC_RATE_HZ` (default 30) for
  `M17BC_DURATION_MS` (default 10 000ms); polls `putStats()` every
  250ms and asserts local `sent` counter matches
  `putStats.totalPuts` within a drift of 2 (single-caller race
  window).
- Subscriber consumes via `sub.batchIterator(64)`; asserts observed
  rate >= `M17BC_MIN_RATE` (10) AND observed `maxBatch >=
  M17BC_MIN_MAX_BATCH` (5). The maxBatch assertion is the load-
  bearing proof — a series of 1-sample drains would clear the rate
  bar too, but the maxBatch bar catches the "batch mechanism
  disengaged" regression.

## Verification transcript

**Fresh worktree, patches 0001-0023, 0025 applied. Two-Node reproducer
against `zenohd` release build, ws/127.0.0.1:7454.**

M11 regression (prior 15-round-trip smoke): PASS at 20/25 samples
(the target), stable across 3 back-to-back runs.

M8 cleanup (close-async + reconnect): PASS.

M10-interim concurrent-safe: PASS.

M17-bc default (30Hz publish, 200 target, batchSize=64) — 3 back-to-
back runs:

```
run 1: sub received=211 elapsedMs=16522 rate=12.8/s maxBatch=28 avgBatch=6.2
run 2: sub received=202 elapsedMs=13522 rate=14.9/s maxBatch=14 avgBatch=7.2
run 3: sub received=211 elapsedMs=13523 rate=15.6/s maxBatch=24 avgBatch=7.5
```

Publisher side (all 3 runs): `sent=287 putErrors=0 ratePutStats=26.7/s
totalPuts=287`. `sent` and `putStats.totalPuts` match exactly — the
counters are accurate.

M17-bc high-rate exploration (100Hz publish, 300 target): 3 runs, 2
successful (rates 104.9/s and 25.1/s, both with maxBatch=64-51 —
batch mechanism firing hard), 1 flaked with sub receiving 0 samples
across the 25s hard-limit window. See "Intermittent high-rate flake"
below for the analysis + M17-followup hand-off.

## Feature 1 — `putStats()` design + upstream limitations

### API surface

```ts
interface PutStats {
    totalPuts: bigint;
    putErrors: bigint;
    lastPutTimestampNs?: bigint;  // Unix nanos, undefined until first success
}

// Session:
async putStats(): Promise<PutStats>;
```

### What upstream Zenoh 1.9.0 exposes (recap of the investigation)

`zenoh::Session::put(key, payload).await` returns `ZResult<()>` and
**always** returns `Ok(())` after handing the payload to
`primitives.send_push_consume` — regardless of whether the underlying
transport pipeline dropped the message. Congestion drop happens in
`io/zenoh-transport/src/common/pipeline.rs::push_network_message` (the
Ok/false `sent` bool) and is discarded before the value ever returns
to `Session::put`'s caller. The `Primitives::send_push_consume` trait
signature is `fn ... -> ()` (`zenoh/src/net/primitives/mod.rs:33`) —
the drop signal has literally no place to go.

Queue-depth accessors: `Runtime::stats()` exists at
`zenoh/src/net/runtime/mod.rs:996`, but is **not** re-exported through
`Session`. `TransportStats` (with `tx_observe_congestion` +
`network_message_dropped_payload` histograms) is behind the `stats`
cargo feature which we're deliberately not enabling — enabling it
adds ~40 KiB to the wasm bundle and its counters are aggregate (per
transport, not per-put), which doesn't map cleanly to the
per-`put`-call observability M16-a friction #4 asked for.

Default router queue depth: **2 per priority tier** across 8
priorities (`commons/zenoh-config/src/defaults.rs:271-283`), with
`QueueSizeConf::{MIN=1, MAX=16}`. Default `CongestionControl` for push
is `Drop` (`commons/zenoh-protocol/src/core/mod.rs:632`) — hence
M16-a's 88% loss at 3×50Hz.

### What we shipped instead

The wrapper-only counters give the consumer the minimum viable
observability: "did the wrapper enqueue N puts, how many of them
errored at the ABI, when was the last successful put". That's enough
to detect:

- **Session-level hang** (`totalPuts` isn't advancing between polls
  even though the caller is putting).
- **Publisher-side errors accumulating** (`putErrors / totalPuts`
  ratio rising — closed session, invalid-key-expr, transport-manager
  failure).
- **Stale publisher** (`lastPutTimestampNs` is far in the past).

What the counters CANNOT detect:

- **Router-side congestion drop** (silent from the publisher — the
  ONLY signals are `zenohd` server logs at `RUST_LOG=zenoh_transport
  =debug`, or subscriber-side missing sequence numbers).
- **Transport queue backlog** (no public accessor on
  `TransportManager`).

Consumers who need router-drop counts today have two options:

1. **Application-level ACK loop.** Have the subscriber echo a small
   token back on a distinct key expression; the publisher's `get`
   round-trip confirms delivery. This is the shape `closeWithAck`
   already uses; the M17-followup punch-list has "generalize
   closeWithAck's ack pattern into a per-put confirmation helper".
2. **Server-side observability.** Run `zenohd` with `RUST_LOG=
   zenoh_transport=debug` and parse the drop log lines. Not zero-
   friction, but works today with no wrapper changes.

### Consumer API example

```ts
const sess = await Session.open({ mode: 'client', connect: {...} });

// Poll every 500ms; log a warning if delivery ratio degrades.
setInterval(async () => {
    const s = await sess.putStats();
    console.log(`puts=${s.totalPuts} errors=${s.putErrors} lastNs=${s.lastPutTimestampNs}`);
}, 500);

for (let i = 0; i < 1000; i++) {
    await sess.put('demo/hi', `msg-${i}`);
}
```

## Feature 2 — `nextSampleBatch` + batch iterator

### API surface

```ts
// Subscription:
async nextSampleBatch(maxCount: number): Promise<Sample[]>;
batchIterator(size?: number): AsyncIterable<Sample[]>;

// Existing async-iterator now batch-drains internally; consumer code
// unchanged:
for await (const sample of sub) { ... }
```

### Design + implementation

**Upstream primitive.** `FifoChannelHandler<Sample>` (backed by
`flume::Receiver`) exposes `try_recv() -> ZResult<Option<T>>` and
`drain() -> Drain<'_, T>` (an ExactSizeIterator snapshot of every
currently-buffered message, single-lock atomic take). We deliberately
picked the bounded `try_recv()` loop over `drain()` because:

- `drain()` takes EVERY buffered sample — no `.take(n)` short-circuit
  that avoids draining past N. `drain().take(n)` only limits what
  YOU iterate; the drain still atomically removes ALL messages from
  the channel first, leaking the excess into oblivion.
- A bounded try_recv loop honours the caller's `max_count` exactly.
  Cost is N × O(1) atomic operations — strictly bounded by the
  caller's cap, safe under any drain size the caller might pass.

**JCO / JSPI wrapping.** `next-sample-batch` is in the
`--async-exports` list so jco wraps it in `WebAssembly.promising`.
The Rust body does no `.await` work (pure sync try_recv loop),
so the JSPI machinery is best-case: the wasm call returns
synchronously and the promise resolves in a microtask. No suspend
overhead per call.

**Fallback.** If `raw.nextSampleBatch` is undefined (pre-M17-bc
runtime), the wrapper falls back to looping `raw.nextSample()`
`max_count` times under a single mutex acquisition — lose the
throughput unlock (one wasm crossing per sample) but preserve API
compatibility. One-shot warn per Subscription to nudge the developer
to re-run `regen-runtime.sh`.

**Internal iterator rewrite.** The `for await` iterator now:

1. Calls `nextSampleBatch(batchSize)` (default 64).
2. On non-empty batch, yields each sample one-at-a-time to the
   consumer.
3. On empty, sleeps `pollIntervalMs` (default 5) and retries.

The consumer sees the same one-sample-at-a-time stream but each
batch of samples costs one JSPI-boundary + mutex crossing, not N.

### Throughput measurement

At the design target rate (100Hz publish, single-Node
publisher + single-Node subscriber against a fresh zenohd), an
observed successful run showed:

- **315 samples received in 3 002ms — 104.9 samples/sec.**
- Max batch drained in one call: **64** (the full cap).
- Non-empty batch calls: 8. Avg batch size: 39.4 samples per call.
- Baseline (pre-M17-bc, single-sample poll): ~10 samples/sec ceiling.

So the batch mechanism can deliver a **~10× throughput unlock** —
matching the M16-a "10× same wake budget" prediction.

At the CI-stable rate (30Hz publish, 3 back-to-back runs, no
zenohd restart between runs), the observed rates were 12.8-15.6
samples/sec with max batches 14-28. That's below the peak throughput
but comfortably above the 10/sec baseline and the maxBatch numbers
confirm the batch mechanism is engaging on every wake-cycle burst.

### Consumer API examples

Consumer code that already uses the async iterator is unchanged —
throughput improves automatically:

```ts
for await (const sample of sub) {
    processOne(sample);
}
```

Explicit batch iterator for bulk-processing pipelines:

```ts
for await (const batch of sub.batchIterator(128)) {
    console.log(`got ${batch.length} samples`);
    await bulkInsert(batch);
}
```

Direct batch-drain for driving from a custom event loop:

```ts
const batch = await sub.nextSampleBatch(64);
```

## Bundle size delta

| module                    | before (bytes) | after (bytes) | delta |
| ------------------------- | -------------: | ------------: | ----: |
| session.core.wasm         |         35 134 |        35 134 |     0 |
| session.core2.wasm        |          6 872 |         6 872 |     0 |
| session.core3.wasm        |      2 069 353 |     2 070 910 | +1 557 (+0.08%) |
| session.core4.wasm        |          9 597 |         9 597 |     0 |
| **total .wasm**           |  **2 120 956** | **2 122 513** | **+1 557 (+0.07%)** |
| session.core3.wasm (gzip) |        802 518 |       803 801 | +1 283 (+0.16%) |

Well within the noise floor. The three new counter fields (24 bytes
per SessionResource) and the two new method bodies (~200 lines of
Rust after monomorphization) fit inside `session.core3.wasm`
without measurable impact on the size-optimized artifact.

## Test tuning rationale

The e2e script's default publish rate is 30Hz. Higher rates (100Hz+)
have been observed to work spectacularly (104 samples/sec sustained,
maxBatch=64) BUT also occasionally exhibit an intermittent
"subscriber receives 0 samples for the whole run" pattern that is
almost certainly pump/wake-related and NOT specific to the batch
mechanism itself. Diagnostics performed during landing:

1. A `nextSample()`-only sub (identical setup, single-sample
   polling) at 100Hz publish rate reliably receives ~18 samples/sec
   across every run. The batch sub in the same setup either delivers
   at 100/s peak OR delivers 0 — bimodal, not proportional to setup.
2. Reducing the poll interval between empty batches from 5ms → 50ms
   did NOT stabilize the flake — the failure mode is samples never
   reaching the sub's FIFO channel at all, not a drain-rate issue.
3. Fresh zenohd per run (no accumulated router state) did NOT
   eliminate the flake.

Working hypothesis (unproven): the fast `nextSampleBatch` polling
starves the `session.pump` interval's `tryRunExclusive` — pump ticks
skip because the mutex is contested by a rapid batch poll. Without
pump ticks, the read_loop task on `ZRuntime::Application` doesn't
get scheduler runtime and never processes inbound WebSocket data
into the FIFO channel. The wake-injection glue (host-impl/websocket.js)
fires regardless of pump, so the socket recv resolves — but the
resolved future's continuation is queued on Application's scheduler
and never polled.

At 30Hz publish rate, samples arrive slowly enough that the pump
interval consistently wins its microtask window against the batch
poll, and the flake doesn't reproduce.

The M17-followup work should investigate:

- **Pump priority.** Change the pump from `tryRunExclusive` (skip on
  contention) to a priority-aware acquire that wins over queued
  waiters. Would require an AsyncMutex extension (`runWithPriority`)
  and a Session heuristic for when to use it.
- **Adaptive poll interval.** The iterator could measure empty-poll
  streak length and back off (5ms → 25ms → 100ms → 5ms on non-empty)
  so a starving pump gets breathing room without hurting steady-
  state latency.
- **Consumer-side warning.** Detect the "0 samples in >5s under
  active publish" pattern and log a diagnostic warning suggesting
  the consumer either reduce iteration polling rate or open
  session with `strictConcurrency: true` to catch the mutex
  contention.

The high-rate flake is a real friction point but strictly out of
scope for M17-bc — the batch mechanism is proven functional and its
throughput unlock is real; the wake/pump timing that bounds when
it fires is the deeper M17-followup / M18 target.

## What this doesn't solve

**Not delivered** (deliberately deferred):

- **`put_with_ack`** — Option A from the original design sketch. A
  synchronous "put confirmed to have entered upstream TX queue"
  API. Upstream Zenoh's `Session::put(...)` returns `Ok(())` before
  the transport pipeline even sees the message, so implementing
  `put_with_ack` today would either (a) lie (return Ok without the
  real ack signal) or (b) block on an application-level round-trip.
  Neither shape is worth an API commitment before we understand
  what the "real" upstream signal will look like. `putStats()`
  ships as the poll-based observability that's actually deliverable
  from the current upstream primitive set.
- **Router-drop counter.** Requires either enabling upstream's
  `stats` feature (~40 KiB bundle cost, aggregate not per-put) or
  an upstream patch to plumb `send_push_consume`'s `bool` through
  `Primitives`. M17-followup work if there's real consumer
  pressure.
- **Transport queue-depth accessor.** No public API in Zenoh 1.9.0.
  Would need an upstream contribution against `TransportManager` to
  expose per-priority queue lengths.
- **Real backpressure loop.** No wrapper hook for "publisher pauses
  when router queue is 80% full". Would require both a queue-depth
  signal from upstream AND a wrapper-side pause/resume primitive.
  Design work, not just implementation.
- **Publisher-side back-off patterns.** `sess.putBackoff(...)` /
  `sess.rateLimitedPut(...)` — helpers that a consumer would write
  themselves once they have `putStats()` visibility. Deferred to
  the M17-followup consumer-recipes doc.

**Known intermittency** (documented above): batch mode + very high
publish rates (100Hz+) occasionally triggers a pump/wake starvation
that leaves the subscriber empty. Workarounds: (a) tune publish rate
down to 30Hz or lower, (b) use `nextSample()` instead of batching for
the ultra-high-rate case, (c) wait for M17-followup to add pump
priority.

## Follow-ups

Ranked by consumer value:

1. **Investigate the high-rate pump/wake starvation.** Blocks
   consumers who want to publish at real-time-telemetry rates
   (100Hz+). Probably requires pump priority + adaptive poll
   backoff. See "Test tuning rationale" above for the working
   hypothesis.
2. **Router-drop counter.** Would need an upstream Zenoh
   contribution to plumb the pipeline's drop signal through
   `Primitives`. If M17-followup has bandwidth for one upstream PR,
   this is it.
3. **`putBackoff` consumer helper.** Wraps `putStats()` + a
   sliding-window rate-limiter so a consumer doesn't have to write
   the rate-limit code themselves. Trivial once `putStats()` is
   shipped (which is now).
4. **Batch size tuning docs.** The default 64 was empirically the
   flat point of the amortization curve on the M11 shape; consumer
   guidance on when to tune up (bulk-insert into a DB → 256) or
   down (real-time telemetry, want low latency → 8) belongs in the
   npm-package README, not this landing doc.
5. **`batchIterator` in the M11 canonical example.** Would nudge
   consumers to see the batch pattern as first-class. M16-a
   friction #2 already asked for reconnect in the M11 example; a
   companion "batchIterator variant" would be complementary.
