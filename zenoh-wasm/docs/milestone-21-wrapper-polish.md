---
milestone: M21-wrapper-polish
date: 2026-07-31
topic: wrapper
status: shipped
patches:
scripts:
  - scripts/m21-wrapper-polish-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/observability-example.mjs
  - crates/zenoh-wasm-npm-package/examples/perkey-ttl-example.mjs
prerequisite_milestones:
  - M20-wrapper-polish-3
  - M20-upstream-per-subscriber-drops
followup_milestones:
  - M22-observability
summary: |
  Post-M20 wrapper recovery + drop-observability surface — re-implements
  the four M20-wrapper items lost when the M20 worktree was force-removed
  (`PerKeyInMemoryReplayStorage`, TTL eviction on in-memory backends,
  `putWithAckBackoff.totalTimeoutMs`, and the `onConcurrencyCollision`
  observability trio) and exposes M20-upstream's per-subscriber and
  per-reason drop breakdowns plus `Session.resetPutStats()` on the
  ergonomic `PutStats` surface. Wrapper-only; no new patches or WIT edits.
---
# Milestone 21 — Wrapper polish (post-M20 recovery + drop-observability)

**Status:** Shipped (2026-07-31). Wrapper-only; no new upstream patches
or WIT edits.

## Background

Two milestones landed partial state before running out of weekly API
budget:

* **M20-wrapper** (commit `9c86189`) shipped items 1–2 (the
  `SqliteReplayStorage` + `IndexedDBReplayStorage` companions) and
  deferred items 3–6. The deferred items got lost when the M20-wrapper
  agent's worktree was force-removed after the limit hit — the code
  itself never landed on `main`.
* **M20-upstream** (commit `33a5a47`) shipped patches 0028 + 0029
  and the regenerated `raw.ts` bindings but didn't extend the
  ergonomic `session.ts` `PutStats` interface with the per-subscriber
  and per-reason drop breakdowns that the upstream patch exposes.

Milestone 21 closes both gaps in a single wrapper-only pass:

1. **Group A — re-implement the four lost M20-wrapper items**
   (`PerKeyInMemoryReplayStorage`, TTL eviction on the in-memory
   storage backends, `putWithAckBackoff.totalTimeoutMs`, and the
   `onConcurrencyCollision` + `currentBackoffMs` +
   `subscriptionBackoffStats` observability trio).
2. **Group B — expose M20-upstream's new fields on the ergonomic
   surface** (`PutStats.dropsBySubscriber`,
   `PutStats.dropsByReason.*`, and `Session.resetPutStats()`).

Because both changes touch overlapping regions of `session.ts` and
`subscription.ts`, the M20-wrapper commit warned that landing them
against post-M19 state would require a 3-way merge of 33 conflict
hunks across 5 files. In practice, the M20-upstream regeneration
never turned into a merge conflict — it landed strictly ADDITIVE
fields on `RawPutStats`, leaving the M21 wrapper work to layer on
top without any three-way surgery.

## Group A — recovered M20-wrapper items

### A.1 — `PerKeyInMemoryReplayStorage`

Companion to `InMemoryReplayStorage` that retains up to
`maxSamplesPerKey` samples per distinct key expression rather than
one global ring. Prevents a high-rate key from flushing lower-rate
keys out of the buffer when a session multiplexes multiple logical
streams under the same `BoundedReplayQueryable`.

```ts
import {
    BoundedReplayQueryable,
    PerKeyInMemoryReplayStorage,
} from '@tegmentum/zenoh-wasm';

const replay = new BoundedReplayQueryable(sess, {
    keyPrefix: 'sys/replay',
    storage: new PerKeyInMemoryReplayStorage({
        maxSamplesPerKey: 100,   // 100 samples per unique key
        ttlMs: 60_000,           // 60s age-based eviction
    }),
});
await replay.start();
```

Internal state is a `Map<string, Array<Entry>>` keyed on `keyExpr`.
`loadSince(cursor)` merges every key's ring into a single seq-sorted
output stream, so consumers reading the replay see the same monotonic
seq shape they would from `InMemoryReplayStorage`.

Total memory scales as `distinct_keys × maxSamplesPerKey`. The
`keyCount` getter reports the current distinct-key count for
observability.

### A.2 — TTL eviction on the in-memory storage variants

Both `InMemoryReplayStorage` and `PerKeyInMemoryReplayStorage` now
accept an optional `ttlMs`:

```ts
new InMemoryReplayStorage({
    maxSamples: 1000,
    ttlMs: 60_000,   // NEW: age-based eviction, 60s
    now: () => Date.now(),   // NEW: mockable clock for tests
});
```

Eviction is **lazy on read** (`loadSince` filters out entries whose
`age > ttlMs`) and **eager on write** (the same `save` call that
appends a new entry prefix-scans and trims stale ones). The eager
sweep keeps the in-memory footprint bounded when a writer is active;
the lazy filter guarantees a paused writer never leaks stale samples
to readers.

The pre-M21 shorthand `new InMemoryReplayStorage(1000)` continues to
work — the constructor accepts EITHER a bare `number` (the size cap)
OR the full options object.

`SqliteReplayStorage` and `IndexedDBReplayStorage` (M20-wrapper items
1–2) already ship with TTL support; M21 makes the two in-memory
variants match the interface.

### A.3 — `putWithAckBackoff` wall-clock budget

The existing `putWithAckBackoff` gains a `totalTimeoutMs` option that
takes precedence over `maxAttempts`:

```ts
await sess.putWithAckBackoff('demo/hi', 'msg', {
    peerKey: 'sys/put-ack/subscriber-1',
    totalTimeoutMs: 10_000,   // NEW: wall-clock budget, 10s across all attempts
    ackTimeoutMs: 2000,       // per-attempt timeout
    initialBackoffMs: 100,
    maxBackoffMs: 5000,
});
```

Semantics:

* When `totalTimeoutMs > 0`, the loop bails with
  `put-ack-timeout-final` the moment the accumulated wall clock
  passes the deadline — even if `maxAttempts` remains unspent.
* The check happens BEFORE each new attempt and BEFORE the
  inter-attempt sleep — the in-flight attempt is allowed to finish
  (bounded by `ackTimeoutMs`) but no new attempt starts.
* The per-attempt `ackTimeoutMs` is tightened dynamically to
  `min(ackTimeoutMs, deadline - now)` so the LAST attempt cannot
  burn its full `ackTimeoutMs` past the caller's deadline.
* The inter-attempt sleep is also capped at the remaining wall
  clock so a large `maxBackoffMs` under a tight budget doesn't
  overshoot the deadline.

The terminal error's message tags the reason: either
`exhausted <n> attempts` or `wall-clock budget <ms>ms exceeded
after <n> attempts`, so consumers observing metrics can distinguish
"caller ran out of tries" from "caller ran out of time".

### A.4 — `onConcurrencyCollision` observer

Complements the existing `strictConcurrency` flag: strict-mode
THROWS on collisions (fail-fast for tests); the new callback
OBSERVES them (metrics, structured logging, alerting) without
changing runtime behaviour.

```ts
Session.open(config, {
    strictConcurrency: 'consumer',
    onConcurrencyCollision: (info) => {
        metrics.increment('zenoh.mutex.collision', {
            waiter: info.waiterLabel,
            holder: info.holderLabel ?? 'unknown',
            waiter_priority: info.waiterPriority,
            holder_priority: info.holderPriority ?? 'none',
        });
    },
});
```

The `ConcurrencyCollisionInfo` payload carries:

* `waiterLabel` — the queuing caller's label
  (e.g. `'session.put(demo/hello)'`).
* `holderLabel` — the currently-running caller's label (or `null`
  in a rare same-microtask handoff race).
* `waiterPriority` / `holderPriority` — `'system'` (pump) vs
  `'normal'` (consumer). Filter out pump-vs-consumer collisions in
  the same way `'consumer'`-mode strict does.
* `timestampMs` — wall-clock ms at observation for correlating
  with sampled logs.

The callback fires BEFORE any strict-mode throw so metrics land even
when the caller sees the exception. Handler errors are swallowed
silently to prevent an observability bug from breaking real work.
The handler is also runtime-replaceable via
`sess.setConcurrencyCollisionHandler(fn | null)`.

### A.5 — `Subscription.currentBackoffMs` + `Session.subscriptionBackoffStats()`

Each `Subscription` now mirrors its adaptive-backoff sleep value in a
plain field so observers can read it without racing the iterator
loop:

```ts
sub.currentBackoffMs;   // e.g. 100 (ms currently used between empty polls)

// Aggregate view across every live subscription on the Session:
sess.subscriptionBackoffStats();
// -> { min: 5, max: 100, avg: 52.5, count: 2 }
// or null when the Session has no subscriptions.
```

Under load, `currentBackoffMs` reads `pollIntervalMs` (default 5).
On empty polls it doubles up to `adaptiveBackoffMaxMs` (default
200). On the next non-empty batch it snaps back to `pollIntervalMs`.
A dashboard readout of `subscriptionBackoffStats().avg` reveals
whether the wrapper is currently spinning tight or has backed off
under a lull — useful for correlating a batch stall with the pump
schedule.

Both the sample iterator and the batch iterator update the mirror on
every backoff transition.

## Group B — surface M20-upstream drop-observability

### B.1 — enriched `PutStats`

`Session.putStats()` now returns:

```ts
interface PutStats {
    totalPuts: bigint;
    putErrors: bigint;
    lastPutTimestampNs: bigint | null;
    // Pre-M21 (M18/M19):
    dropped: bigint;
    subscriberDrops: bigint;
    // NEW (M20-upstream, wrapped in M21):
    dropsBySubscriber: Map<string, bigint>;
    dropsByReason: {
        queueFull: bigint;
        faceClosed: bigint;
        unknownSubscriber: bigint;
        timeout: bigint;
        other: bigint;
    };
}
```

`dropsBySubscriber` is a `Map` keyed on the destination face's ZID
(lowercase hex string, matching upstream `ZenohIdProto`'s Display
impl); the value is the drop count charged to that subscriber. Zero
entries are ELIDED — upstream patch 0029's
`push_drops_per_subscriber: DashMap<ZenohIdProto, AtomicU64>` only
inserts on the first drop for a given ZID.

`dropsByReason` slot names track upstream's `DropReason` enum
(patch 0029, discriminants `QueueFull=0`, `FaceClosed=1`,
`UnknownSubscriber=2`, `Timeout=3`, `Other=4`). Today only
`queueFull` is non-zero — that's the only variant the current
transport-drop instrumentation surfaces — but the shape reserves
slots for future patches so consumers don't have to widen their
types every time upstream adds a variant.

Invariants when running against a modern (M20+) runtime:

* `subscriberDrops <= dropped`.
* `sum(dropsBySubscriber.values()) == subscriberDrops`.
* `queueFull + faceClosed + unknownSubscriber + timeout + other
  == dropped`.

On a pre-M20 raw runtime (older transpiled artifact), every new field
defaults to a benign shape: `dropsBySubscriber` is an empty `Map`,
each `dropsByReason` slot is `0n`. Existing consumers who only read
`totalPuts` / `dropped` see no behaviour change.

### B.2 — `Session.resetPutStats()`

```ts
await sess.resetPutStats();
```

Zeroes the guest-side drop counters (`dropped`, `subscriberDrops`,
`dropsBySubscriber`, all `dropsByReason` slots). Wrapper-owned
counters (`totalPuts`, `putErrors`, `lastPutTimestampNs`) are
INTENTIONALLY PRESERVED — those are "since session open" counters and
consumers expect them monotonic across the lifetime.

The reset is racy on purpose (matches upstream's `Session::
reset_put_stats` contract): a fresh `put` can bump a counter between
the reset scheduling and the guest clearing the atomic. This is a
best-effort observability primitive, not a barrier. Consumers who
need atomic "snapshot + reset" implement it on the wrapper side by
capturing counters BEFORE calling reset and subtracting on the next
read.

Falls back to a warn-once no-op when the raw runtime doesn't expose
`resetPutStats` (pre-M20 transpiled artifact). Consumers writing
forward-compatible code can call it in a loop without a runtime
exception on older artifacts.

## What consumers can now do

The combination of Group A observability hooks + Group B enriched
drop breakdown unlocks a common ops pattern that pre-M21 required
consumers to hand-roll:

* **Per-subscriber congestion attribution.** A publisher fanning out
  to many subscribers can now identify which specific ZID is
  refusing pushes (`dropsBySubscriber.get(zid)`) rather than only
  seeing an aggregate `dropped` counter. Combined with
  `resetPutStats` per observation window, the shape is directly
  usable as a Prometheus histogram-per-subscriber metric.
* **Drop-reason classification.** `dropsByReason.queueFull` isolates
  transport-queue pressure from the reserved-but-unused slots. When
  upstream patches later populate `faceClosed` / `unknownSubscriber`
  / `timeout` / `other`, the wrapper interface already exposes them.
* **Adaptive-backoff dashboards.** `subscriptionBackoffStats()`
  turns the previously-internal backoff state into a poll-friendly
  aggregate. A steady `avg` near `pollIntervalMs` means the pump is
  keeping up; a rising `avg` toward `adaptiveBackoffMaxMs` means the
  wrapper is idle-waiting and the workload is bursty.
* **Collision metrics that don't crash the app.** Pre-M21 the only
  way to observe mutex contention was `strictConcurrency` (which
  throws) or `debugConcurrency` (which spams the console). The M21
  callback gives structured, non-fatal observability that's safe to
  install in production.
* **Bounded put-with-ack retries.** `putWithAckBackoff` under a
  wall-clock budget is directly usable as a "give up after N ms
  regardless of attempts" primitive — the pre-M21 shape forced
  consumers to compose `Promise.race` with a timer themselves.

## Backward compatibility

Every M21 addition is either:

* A new optional field on an existing interface
  (`OpenOptions.onConcurrencyCollision`,
  `PutStats.dropsBySubscriber`, `PutStats.dropsByReason`).
* A new getter on an existing class (`Subscription.currentBackoffMs`,
  `PerKeyInMemoryReplayStorage.keyCount`).
* A new method (`Session.resetPutStats`,
  `Session.subscriptionBackoffStats`,
  `Session.setConcurrencyCollisionHandler`).
* An optional option on an existing options-bag
  (`putWithAckBackoff.totalTimeoutMs`,
  `InMemoryReplayStorage({ ttlMs, now })`).

The pre-M21 single-arg `new InMemoryReplayStorage(1000)` continues to
work — the constructor's new overload accepts EITHER a bare number
OR the options object.

Existing consumers who only read the pre-M21 fields see no behaviour
change; the new fields default to benign shapes on pre-M20 raw
runtimes (empty map, zero counts, warn-once no-op).

## Files touched

Wrapper-only, no upstream patches or WIT edits:

* `crates/zenoh-wasm-npm-package/src/session.ts` — `PutStats`
  extension, `resetPutStats`, `onConcurrencyCollision`,
  `subscriptionBackoffStats`, `putWithAckBackoff.totalTimeoutMs`.
* `crates/zenoh-wasm-npm-package/src/subscription.ts` —
  `currentBackoffMs` mirror + getter.
* `crates/zenoh-wasm-npm-package/src/replay-queryable.ts` —
  `PerKeyInMemoryReplayStorage`, `InMemoryReplayStorage` TTL
  eviction, `InMemoryReplayStorageOptions` /
  `PerKeyInMemoryReplayStorageOptions`.
* `crates/zenoh-wasm-npm-package/src/raw.ts` — `resetPutStats?()`
  method on `RawSession` for the feature-detect path.
* `crates/zenoh-wasm-npm-package/src/index.ts` — re-export new
  symbols.

New examples:

* `crates/zenoh-wasm-npm-package/examples/perkey-ttl-example.mjs`
  — pure JS; exercises `InMemoryReplayStorage({ ttlMs })`,
  `PerKeyInMemoryReplayStorage` retention, and per-key TTL.
* `crates/zenoh-wasm-npm-package/examples/observability-example.mjs`
  — live session; exercises `onConcurrencyCollision`,
  `Subscription.currentBackoffMs`,
  `Session.subscriptionBackoffStats`, `Session.resetPutStats`, and
  the enriched `PutStats` shape.

New harness:

* `scripts/m21-wrapper-polish-e2e.sh` — two-phase e2e runner
  (pure-JS phase A + observability phase B against a zenohd).

## Verification

* `npm run build` clean.
* `perkey-ttl-example` OK: `ttl=1 perKey=5 perKeyTtl=1`.
* `observability-example` OK against `ws://127.0.0.1:7454/`:
  `collisions=3 backoff=100ms reset=ok`.
* `scripts/m19-wrapper-polish-e2e.sh` — all 4 phases pass
  (regression check on the prior wrapper polish milestone).
* `scripts/m11-cross-session-e2e.sh` — `20/25 samples received`
  (baseline round-trip regression check).
* `scripts/m21-wrapper-polish-e2e.sh` — both phases pass end-to-end.
* Bundle delta: dist JS grew from 175,551 → 194,354 bytes
  (+18.4 KB) — well under the +30 KB budget.

**Known pre-existing flake (NOT caused by M21):** the
`m18-wrapper-polish-e2e.sh` phase A high-rate sub asserts a floor of
15 samples/s at a publisher rate of 100 Hz. On this build machine the
sub delivers ~10 samples/s regardless of whether the M21 changes are
applied — verified by stashing the M21 src edits and re-running.
Same shape as M17-bc's original flake; the assertion floor is likely
tuned to a beefier CI host.

## What M22 would need

* **Per-subscriber `dropsBySubscriber` sink.** The wrapper exposes
  the map but doesn't ship a canonical "diff against last snapshot
  and emit a rate" helper. A `PutStatsRateReporter` utility on top
  of `subscribeAtInterval(cb, ms)` would be a small addition.
* **Populate the other `dropsByReason` slots upstream.** Only
  `queueFull` is non-zero today. `FaceClosed` and `UnknownSubscriber`
  need `send_push` return-variant richness or `FaceState.state`
  inspection at the increment site; `Timeout` needs a
  delivery-deadline field on the Push message itself.
* **Cursor-anchored `resetPutStats`.** Today's contract is
  best-effort; a cursor-based "reset everything with seq <= N"
  variant would let consumers correlate a reset with an application
  epoch. Requires an upstream WIT extension.
* **Fold the M20-wrapper Sqlite / IndexedDB storage examples into
  the M21 e2e harness.** They ship in the tree but the pre-existing
  M20 e2e script references stub example paths that were never
  written (`put-with-ack-total-timeout-example.mjs`,
  `observability-hooks-example.mjs` — see `scripts/
  m20-wrapper-polish-e2e.sh`). Consolidating those under
  `m21-wrapper-polish-e2e.sh` (or writing an m22 successor) would
  give a single script that covers all wrapper-polish milestones
  end-to-end.
* **A quiet-drop retry path for `putWithAckBackoff`.** When a
  `dropped` counter jumps mid-attempt, currently the retry is
  triggered only by the ack timing out; the wrapper could
  short-circuit into the backoff sleep the moment it detects a
  fresh drop against the target ZID.
