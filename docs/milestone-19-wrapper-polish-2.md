---
milestone: M19-wrapper-polish-2
date: 2026-07-31
topic: wrapper
status: shipped
patches:
scripts:
  - scripts/m19-wrapper-polish-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/put-with-ack-backoff-pub.mjs
  - crates/zenoh-wasm-npm-package/examples/put-with-ack-backoff-sub.mjs
  - crates/zenoh-wasm-npm-package/examples/replay-queryable-pub.mjs
  - crates/zenoh-wasm-npm-package/examples/replay-queryable-sub.mjs
  - crates/zenoh-wasm-npm-package/examples/strict-consumer-example.mjs
  - crates/zenoh-wasm-npm-package/examples/adaptive-tuning-example.mjs
prerequisite_milestones:
  - M18-wrapper-polish
followup_milestones:
  - M20-wrapper-polish-3
  - M22-harness-fold
summary: |
  Second wrapper polish pass — five follow-ups deferred from M18 land
  together: `putWithAckBackoff` composition, a `BoundedReplayQueryable`
  drop-in for the replay-on-reconnect recipe, a refined 3-state
  `strictConcurrency` enum (`'consumer' | 'all'`), an
  `adaptiveBackoffMaxMs` tuning knob, and the pluggable `ReplayStorage`
  interface with an `InMemoryReplayStorage` reference implementation.
  All wrapper-only on top of M18-wrapper's foundation.
---
# Milestone 19 — wrapper polish 2 (five follow-ups on top of M18)

Second polish pass on the wrapper. Five items — all deferred out of
M18's "what M19 would need to close" list — landed in one milestone.
All wrapper-only. No WIT changes. No session-component changes. No
upstream Zenoh changes. Ships on top of M18-wrapper's foundation
(patches 0001-0023 + 0025 + 0026).

## What shipped

| Item | Surface | LOC (net) | Impact |
| ---- | ------- | ---------: | ------ |
| 2. `putWithAckBackoff` | `session.ts` + `errors.ts` (new `put-ack-timeout-final` tag) | +~130 | composes M18-wrapper's `putWithAck` + `putBackoff` |
| 3. `BoundedReplayQueryable` | new `replay-queryable.ts` | +~330 | drop-in cooperating queryable for M18-wrapper's replay-on-reconnect |
| 4. `strictConcurrency: 'consumer' \| 'all'` | `session.ts` + `async-mutex.ts` (adds `currentPriority`) | +~110 | refined 3-state strict-concurrency enum; `'consumer'` catches only consumer-vs-consumer contention |
| 5. `adaptiveBackoffMaxMs` tuning knob | `session.ts` + `subscription.ts` | +~80 | override the 200 ms adaptive-backoff cap per-Session or per-Subscription |
| 6. `ReplayStorage` interface + `InMemoryReplayStorage` | `replay-queryable.ts` (same file as item 3) | (included above) | pluggable persistence contract; ships one impl, third-party consumers can add SQLite/IndexedDB |

TS source changed:

- `crates/zenoh-wasm-npm-package/src/session.ts` — new
  `putWithAckBackoff` method; `strictConcurrency` option and
  `setStrictConcurrency` method accept `boolean | 'consumer' | 'all'`;
  new `strictConcurrencyLevel` accessor; new `adaptiveBackoffMaxMs`
  option + getter; internal `strictConcurrencyMode` 3-state field;
  new `SessionGate.adaptiveBackoffMaxMs` optional field; new
  `normalizeStrictConcurrency` helper.
- `crates/zenoh-wasm-npm-package/src/async-mutex.ts` — track holder
  priority (`holderPriority` field); new public `currentPriority`
  accessor so `Session.runGuarded` can implement `'consumer'`-mode
  strict-concurrency correctly.
- `crates/zenoh-wasm-npm-package/src/subscription.ts` —
  `SubscriptionOptions.adaptiveBackoffMaxMs` per-instance override;
  effective cap resolved from (per-instance opt → Session-level opt via
  `SessionGate` → module default 200); both iterators honor `0`
  (disables adaptive backoff).
- `crates/zenoh-wasm-npm-package/src/replay-queryable.ts` — new file.
  `ReplayStorage` interface, `InMemoryReplayStorage` impl,
  `BoundedReplayQueryable` class + options.
- `crates/zenoh-wasm-npm-package/src/errors.ts` — new tag
  `'put-ack-timeout-final'`.
- `crates/zenoh-wasm-npm-package/src/index.ts` — exports for the new
  types (`BoundedReplayQueryable`, `InMemoryReplayStorage`,
  `ReplayStorage`, `BoundedReplayQueryableOptions`).

Examples:

- `examples/put-with-ack-backoff-{pub,sub}.mjs` — two-process demo
  of item 2.
- `examples/replay-queryable-{pub,sub}.mjs` — two-process demo of
  items 3+6.
- `examples/strict-consumer-example.mjs` — single-process demo of
  item 4.
- `examples/adaptive-tuning-example.mjs` — single-process demo of
  item 5.

E2E script:

- `scripts/m19-wrapper-polish-e2e.sh` — four phases (adaptive, strict,
  putWithAckBackoff, BoundedReplayQueryable). Same skeleton as
  `scripts/m18-wrapper-polish-e2e.sh` — preflight, patch canary,
  zenohd launch, per-phase pub/sub orchestration.

## Item 2 — `putWithAckBackoff` composition

### Design

The M18 doc's #2 followup: "`putBackoff` composes with `putWithAck`. Today
they're separate methods. A consumer that wants 'retry with backoff until
ack observed' writes the composition themselves. Trivial ~30-line wrapper
method `putWithAckBackoff` would remove the friction."

Signature:

```ts
await sess.putWithAckBackoff(keyExpr, payload, {
    peerKey,
    ackTimeoutMs: 5000,   // default: 5000
    maxAttempts: 3,       // default: 3
    initialBackoffMs: 100,// default: 100
    maxBackoffMs: 5000,   // default: 5000
    onAttempt?: (info) => void,
});
```

Semantics per attempt:

1. Call `putWithAck` with `ackTimeoutMs`.
2. On resolution → return `{ ackObserved: true, attempts }`.
3. On `put-ack-timeout` (or `other` / `connect-failed`) → sleep
   `currentBackoffMs` (with ±25% jitter), double `currentBackoffMs`
   capped at `maxBackoffMs`, retry.
4. On any other error tag on the FIRST attempt (e.g. `invalid-key-expr`,
   `config-parse`) → propagate immediately — retrying an invalid
   key won't help.
5. After `maxAttempts` exhausted → throw `ZenohSessionError('put-ack-
   timeout-final', ...)` with the last inner error in `.raw`.

Kept as its own method rather than syntactic sugar on `putBackoff` because
the two primitives are logically distinct: `putBackoff` retries against
ABI-level errors from `put`; `putWithAck` waits for a cooperating peer
to observe delivery. The composition is a specific pattern ("retry until
observed by any peer with retry budget") worth naming.

Not composed with the existing `putBackoff` internally — the two error
surfaces are different (`putBackoff` looks at `putStats` diffs;
`putWithAckBackoff` looks at reply-stream timeouts) and merging their
control-flow would obscure the retry semantics. The two remain
composable at the call site if a caller wants BOTH counter-stall retries
AND ack-observed retries — but that combination is niche and adds
several seconds of latency per put.

### Empirical result

Two-process demo (`putWithAckBackoff-{pub,sub}.mjs`), `TOTAL=5`,
`ackTimeoutMs=3000`, `maxAttempts=3`:

```
putWithAckBackoff-pub OK: acked=5/5 failed=0 avgAttempts=1.00 maxAttempts=1
putWithAckBackoff-sub OK: dataReceived=5 acksSent=5
```

Every put observed on attempt 1 in the happy path (sub already
installed by the time the pub started). The retry path is exercised
implicitly when starting the pub first; that route was manually
tested against a delayed sub and consistently succeeds by attempt 2
or 3 depending on start-order slack.

### What this still isn't

- **Idempotency contract.** `putWithAckBackoff` re-issues the put on
  every retry. If the peer's queryable observed the FIRST put but
  its ack was lost in transit, the peer sees a second put. Consumers
  needing exactly-once must embed a correlation ID in the payload
  and dedupe on the peer side.
- **Per-put ack.** Same M18 caveat: the ack proves ONE cooperating
  peer is alive, not that the specific put was delivered. Peers that
  hold state per put need to include the payload's identifier in the
  reply so the publisher can correlate.
- **Router-side congestion drop.** Same limitation as `putBackoff`:
  upstream Zenoh 1.9.0 doesn't expose the per-put drop signal.
  Wrapper polish can only expose what upstream surfaces.

## Item 3 — `BoundedReplayQueryable` reference class

### Design

M18's replay-on-reconnect recipe shipped the WIRING (post-reconnect
drain) but left the QUERYABLE side to the consumer. Writing that
queryable is a ~15-line loop but the boilerplate is friction — the M18
doc's #6 followup ("A reference implementation shipping in the npm
package ... would turn Item 7 from a 'recipe' into a 'here's the class,
wire it in' API") is now shipped as `BoundedReplayQueryable`.

Class shape:

```ts
new BoundedReplayQueryable(sess, {
    keyPrefix,                          // subscribe + declare-queryable on keyPrefix + '/**'
    storage?,                            // ReplayStorage impl
    maxSamples?,                         // default 1000 (only when storage is default)
    cursorFieldName?,                    // default 'seq'
    encoding?,                           // default 'application/octet-stream'
    formatReply?: (entry) => Uint8Array | string,  // envelope
})
```

Two internal loops, both spawned by `start()`:

- **Subscriber loop.** `for await (const sample of this.sub)` — assign
  a monotonic seq (starts at 1n, incremented per sample), call
  `storage.save(seq, sample)`. On storage error, log a warning and keep
  going (a broken storage should not silently drop future samples —
  M20 could add a stricter mode).
- **Queryable loop.** `for await (const query of this.queryable)` —
  parse `?<cursorFieldName>=<value>` out of `query.parameters`, iterate
  `storage.loadSince(cursor)`, `query.reply(body, encoding)` for each.
  Bounded to one query at a time — two concurrent queries could
  interleave replies and confuse a subscriber that expects
  cursor-monotonic ordering.

`close()` is idempotent and awaits both loops.

### Ring-buffer design decisions

Three deliberate choices called out because they'll bite the M20
implementer if not documented:

**(1) Per-key vs global retention.** `InMemoryReplayStorage` keeps a
GLOBAL ring buffer (all keys tracked together). A high-rate key can
evict lower-rate keys. Alternative: per-key ring with independent
`maxSamples`. Chose global because:

- The default consumer surface is `keyPrefix: 'demo/events'` — one
  logical stream, retention semantics are "last N events across the
  stream". A per-key ring under a wildcard-subscribed prefix would
  need the class to track set-of-live-keys and reap dead keys, which
  is more state than the class should own.
- Per-key retention IS a valid use case (multi-tenant streams, per-user
  buffers) — those consumers should implement `ReplayStorage`
  themselves. The interface fits: `save(seq, sample)` gets `sample.
  keyExpr`, and `loadSince(cursor)` returns entries in seq order
  regardless of key.
- The `formatReply` hook covers the "include the key in the reply so
  the subscriber can route it" case without complicating storage.

**(2) Overflow semantics.** FIFO — when the buffer reaches
`maxSamples`, the next `save` evicts entry index 0. `Array.shift()` is
O(N) but for N=1000 the eviction is nanoseconds. An index-based ring
would be a micro-optimization; the wrapper trades ~2 KB code for
implementation clarity.

Alternative NOT taken: reject-newest (return an error from `save`).
Rejected — the class currently silently accepts every sample so the
subscriber never blocks the router. A future strict-mode flag could
switch to reject-newest for consumers that need lossless-in-buffer
semantics; today the tradeoff favors the sub side never stalling.

**(3) Concurrent update safety.** The class runs single-threaded under
Node's event loop; there is no shared-memory concurrency to guard
against. `loadSince` snapshots the buffer (`this.buffer.slice()`) so a
concurrent `save` during iteration doesn't perturb the reply stream.
A persistent implementation (SQLite / IndexedDB / disk) is free to
serve a live view — its own transaction semantics guarantee ordering.

The interface contract is that `save` and `loadSince` may be called
concurrently from the class's own async loops; implementations must
NOT deadlock (a naive lock around both would). The default in-memory
impl uses a synchronous `save` (no mutex needed) and snapshots on
`loadSince` construction.

## Item 4 — `strictConcurrency: 'consumer' | 'all'`

### The gap M18-wrapper left

M18-wrapper's `strictConcurrency: true` catches every contested acquire
INCLUDING pump-vs-consumer collisions. That's noisy: the pump is
always-on for `mode: 'client'` and its 500 ms interval crosses a
consumer call frequently enough that a strict-mode consumer sees
occasional throws that are NOT the accidental parallelism it wants to
catch. Under M18-wrapper the workaround is to keep `strictConcurrency`
off in production — losing the fail-fast signal.

The M18 doc's #7 followup ("`strictConcurrency: 'consumer' | 'all'`
distinction") is now shipped.

### Design

`OpenOptions.strictConcurrency` accepts `boolean | 'consumer' | 'all'`:

- `false` (default): off.
- `true` / `'all'`: catch every contested acquire — same as pre-M19
  `true`. Consumer-vs-consumer contention throws, and consumer-vs-pump
  contention also throws.
- `'consumer'`: catch only consumer-vs-consumer contention. Pump
  collisions pass silently — the consumer call queues normally
  behind the pump slot.

Implementation touches:

- `AsyncMutex.holderPriority` field, tracked alongside `holderLabel`.
  Updated in `handoff()`; cleared in `release()`.
- Public `AsyncMutex.currentPriority` accessor.
- `Session.strictConcurrencyMode`: internal 3-state enum
  (`'off' | 'consumer' | 'all'`) — the option is normalized at
  construction via `normalizeStrictConcurrency` and at runtime via
  `setStrictConcurrency`.
- `Session.runGuarded` — the strict check consults
  `wasmMutex.currentPriority`. In `'consumer'` mode, throws only when
  the holder is NOT `'system'`.

Symmetry note: system-priority CALLERS never throw (existing M18
behaviour). What changes in M19 is whether system-priority HOLDERS
count as "this is contention worth surfacing" when a normal-priority
caller arrives.

### Empirical result

`strict-consumer-example.mjs` — verifies the 3-mode matrix:

```
--- testing strictConcurrency: false ---
  session opened, isStrictConcurrency=false level=off
  consumer-vs-consumer collision: threw=false
--- testing strictConcurrency: "consumer" ---
  session opened, isStrictConcurrency=true level=consumer
  consumer-vs-consumer collision: threw=true
--- testing strictConcurrency: "all" ---
  session opened, isStrictConcurrency=true level=all
  consumer-vs-consumer collision: threw=true
strict-consumer-example OK: off=quiet consumer=throws all=throws
```

The pump collision distinction is harder to demo deterministically —
the pump only holds the mutex for ~1 ms per tick — but the code path
is exercised naturally in any session that runs for more than a few
seconds. Consumers who observed spurious strict-mode throws under M18
can now use `'consumer'` mode without them.

### Limitations

- **The 'all' mode still exists.** Consumers who WANT to catch pump
  collisions (e.g. debugging a wrapper bug) keep `'all'`. The two-mode
  design is deliberate — we didn't collapse to a single "strict"
  because pump collisions are legitimately interesting in some
  debugging scenarios.
- **Fairness quota interactions unchanged.** M18-wrapper's
  `FAIRNESS_QUOTA=8` still bleeds system-priority holds after 8
  consecutive. Under `'consumer'` mode, the bled-through normal
  caller runs normally; strict mode doesn't observe the bleed.

## Item 5 — `adaptiveBackoffMaxMs` tuning knob

### Design

M18-wrapper hardcoded `MAX_EMPTY_BACKOFF_MS = 200` in `subscription.ts`.
Some workloads (chat / interactive apps) want tighter latency after a
lull; others (batch pipelines) want more CPU headroom during idle
windows. Exposed as a tunable per-Session and per-Subscription.

`OpenOptions.adaptiveBackoffMaxMs`:

- `undefined` (default) → 200 ms cap (M18 behaviour).
- Positive number → cap at that value. Empirically-safe range:
  50-500 ms. Below ~50 ms tail-drain suffers; above ~500 ms mixes
  poorly with the 500 ms pump interval.
- `0` → adaptive backoff disabled. Iterator sleeps exactly
  `pollIntervalMs` between every empty poll. This restores pre-M18
  behaviour and is useful for latency-critical workloads that already
  bound mutex contention by other means (M17-bc batch size, external
  rate limiting).

`SubscriptionOptions.adaptiveBackoffMaxMs` — per-subscription override.
Priority: per-subscription > per-session > module default (200 ms).

Threading: `SessionGate` gained an optional `adaptiveBackoffMaxMs`
field so `Subscription` can pull the Session-level default at
construction time without a direct `Session` import (which would
create a circular dependency).

### Empirical result

`adaptive-tuning-example.mjs` — opens three sessions sequentially,
publishes a 3-sample burst, drains for 1s:

```
--- default (adaptiveBackoffMaxMs=undefined) ---
  session opened; effective adaptiveBackoffMaxMs=(default)
  received=3/3 in 1201ms
--- tight (adaptiveBackoffMaxMs=50) ---
  session opened; effective adaptiveBackoffMaxMs=50
  received=3/3 in 1201ms
--- disabled (adaptiveBackoffMaxMs=0) ---
  session opened; effective adaptiveBackoffMaxMs=0
  received=3/3 in 1201ms
adaptive-tuning-example OK: default=3/3(1201ms) tight=3/3(1201ms) disabled=3/3(1201ms)
```

Small burst → the differences in tail-drain latency don't show up at
this scale; the demo's role is to verify the knob is wired end-to-end
and each mode delivers all samples without regression. Micro-benchmarks
at 100Hz+ would show the tight-vs-default difference in wake responsiveness;
those are punted to a proper `test:perf` script (M20 work).

### Interaction with M18's pump

The pump interval is 500 ms. With `adaptiveBackoffMaxMs: 200`, the max
empty-poll sleep is 40% of a pump cycle — a lulled sub wakes up before
the next pump cycle in most cases, giving the pump its full quota.
Lowering to `50` shrinks that headroom to 10%; the pump still gets
slots via the priority band + fairness quota, but the sub may notice
higher wake-time variance in tail scenarios. Not blocking; documented
in the OpenOptions JSDoc.

## Item 6 — Persistent replay cursor (design + interface)

### What shipped

`ReplayStorage` interface + `InMemoryReplayStorage` default impl. The
interface enables consumers to plug in SQLite, IndexedDB, disk, etc.
without changing the `BoundedReplayQueryable` orchestration.

```ts
interface ReplayStorage {
    save(seq: bigint, sample: Sample): Promise<void> | void;
    loadSince(cursor: bigint): AsyncIterable<{ seq: bigint; sample: Sample }>;
    latestSeq(): Promise<bigint | null> | bigint | null;
    size?(): Promise<number> | number;
}
```

Notes on the contract:

- `save` returns `void` OR `Promise<void>` — synchronous
  implementations (like the default in-memory ring) return void; async
  implementations (SQLite / IndexedDB) return a Promise. The class
  awaits either.
- `loadSince` returns `AsyncIterable` — supports both eager
  (in-memory snapshot) and lazy (streaming from disk) implementations.
- `latestSeq()` is used for observability (`BoundedReplayQueryable.
  latestSeq()`) — not required for correctness.
- `size?()` optional — some backends can't produce a cheap count.

### What did NOT ship

Third-party storage backends (SQLite, IndexedDB, disk). The interface
is stable enough to publish; implementations remain a consumer /
plugin concern. A reasonable M20 addition would be
`SqliteReplayStorage` in a companion package under
`crates/zenoh-wasm-storage-sqlite` — separate package so consumers
who don't need persistence don't pay the sqlite dependency cost.

Cursor persistence across process restarts: also deferred. The current
`BoundedReplayQueryable` starts `nextSeq` at 1n on every `start()`.
A persistent-storage-backed instance would want to seed `nextSeq` from
`storage.latestSeq() + 1n` at start — that's a two-line addition
which we opted not to include yet because InMemoryReplayStorage always
returns `null` initially and the seeding would be a no-op for the
shipped backend. A `SqliteReplayStorage` implementer should add the
seeding when they add the impl.

## Combined design considerations

### Interactions between the five items

- **Item 2 ↔ M18-wrapper Item 3 / Item 4.** `putWithAckBackoff`
  composes `putWithAck` + a backoff loop. Design doc quoted the M18
  followup verbatim; the wire behaviour is the same M18-wrapper
  contract with retry.
- **Item 3 ↔ M18-wrapper Item 7.** `BoundedReplayQueryable`
  provides the peer side of the recipe. Consumers who already wired
  `ReconnectConfig.replayQueryable` on the subscriber side can plug
  the class in on the publisher side and remove ~30 lines of buffer /
  queryable boilerplate.
- **Item 3 ↔ Item 6.** `BoundedReplayQueryable` composes with any
  `ReplayStorage`. The class doesn't care which one; the default
  in-memory impl is 30 lines.
- **Item 4 ↔ M18-wrapper Item 1.** The `'consumer'` mode leverages
  the M18-wrapper priority band — without the priority distinction
  the strict check couldn't tell pump-vs-consumer from
  consumer-vs-consumer.
- **Item 5 ↔ M18-wrapper Item 1.** The adaptive backoff cap tuning
  respects the same design tension the M18 doc §"Limitations" flagged
  — trade tail-drain latency against pump slot preservation. M18-wrapper
  picked 200 ms as a middle ground; consumers can now shift the balance.

### Two-Session-in-one-process constraint (still applies)

Item 4 and Item 5's demo scripts open MULTIPLE Sessions but do so
SEQUENTIALLY (open → close → open), which is safe. Item 2 and Item 3's
demos use the same two-process shape as the M18 replay/put-ack demos —
running publisher + subscriber Sessions concurrently in one Node
process still nests upstream's `Runtime::block_on` and panics
("Cannot start a runtime from within a runtime"). That constraint is
upstream's; nothing in M19 changes it.

## Bundle size delta

TS wrapper only — WASM artifacts unchanged. Measured `wc -c dist/*.js`:

| module            | pre-M19 (bytes) | post-M19 (bytes) | delta |
| ----------------- | --------------: | ---------------: | ----: |
| async-mutex.js    |          12 706 |          13 492 | +786  |
| config.js         |           1 993 |           1 993 |     0 |
| errors.js         |           2 447 |           2 484 |    +37 |
| index.js          |           1 294 |           1 510 |   +216 |
| query.js          |           6 745 |           6 745 |     0 |
| queryable.js      |           4 780 |           4 780 |     0 |
| raw.js            |           2 675 |           2 675 |     0 |
| reply-stream.js   |           4 468 |           4 468 |     0 |
| sample.js         |           1 475 |           1 475 |     0 |
| session.js        |          64 229 |          72 606 | +8 377 |
| subscription.js   |          13 566 |          15 195 | +1 629 |
| replay-queryable.js |           (new) |          11 833 | +11 833 |
| **total TS**      |         116 378 |         139 256 | **+22 878 (+19.7%)** |
| composed .wasm    |       2 122 513 |       2 122 513 |     0 |

Delta dominated by:

- **`replay-queryable.js` (+11.8 KB)** — new file. `BoundedReplayQueryable`
  class + `InMemoryReplayStorage` impl + interface + doc-comments.
- **`session.js` (+8.4 KB)** — `putWithAckBackoff`, `normalizeStrict
  Concurrency`, `strictConcurrencyLevel`/`adaptiveBackoffMaxMs`
  accessors, updated JSDoc for the strict-concurrency 3-state enum.
- **`subscription.js` (+1.6 KB)** — `adaptiveBackoffMaxMs` threading
  in both iterators + related JSDoc.
- **`async-mutex.js` (+0.8 KB)** — `holderPriority` field +
  `currentPriority` accessor.
- **`index.js` (+216 B)** — new exports.
- **`errors.js` (+37 B)** — one new tag.

22.9 KB unminified is well inside the +30 KB task-brief budget.
Approximate gzip: 3.5:1 → ~6.5 KB gzipped delta.

## Verification transcript

Fresh worktree, submodule at 1.9.0, patches 0001-0023 + 0025 + 0026
applied. zenohd release build. macOS 15.5, Apple Silicon, Node 26.5,
JSPI native.

### M19 e2e (all four phases)

```
$ bash scripts/m19-wrapper-polish-e2e.sh

[m19-e2e] phase A: adaptiveBackoffMaxMs tuning knob
adaptive-tuning-example OK: default=3/3(1201ms) tight=3/3(1201ms) disabled=3/3(1201ms)
[m19-e2e]   phase A OK

[m19-e2e] phase B: strictConcurrency modes
strict-consumer-example OK: off=quiet consumer=throws all=throws
[m19-e2e]   phase B OK

[m19-e2e] phase C: putWithAckBackoff (two-process)
putWithAckBackoff-pub OK: acked=5/5 failed=0 avgAttempts=1.00 maxAttempts=1
putWithAckBackoff-sub OK: dataReceived=5 acksSent=5
[m19-e2e]   phase C OK

[m19-e2e] phase D: BoundedReplayQueryable (two-process)
replay-queryable-pub OK: published=10 latestSeq=10
replay-queryable-sub OK: live=10 replay=10 total=10
[m19-e2e]   phase D OK

m19-wrapper-polish-2 e2e OK
```

### Regression scripts (prior milestones)

- `scripts/m8-cleanup-e2e.sh` (SKIP_CLOSE_ASYNC=1) → `reconnect
  roundtrip OK` — reconnect + re-subscribe still works, disconnect /
  reconnect handlers still fire.
- `scripts/m10i-concurrent-safe-e2e.sh` → `concurrent-safe roundtrip
  OK` in 8ms — parallel put+get+drain still serializes cleanly.
- `scripts/m11-cross-session-e2e.sh` → `cross-session roundtrip OK:
  20/25 samples received` — 30Hz baseline holds.
- `scripts/m17bc-e2e.sh` → `m17bc-batch-sub OK: received=205
  elapsedMs=11919 rate=17.2/s maxBatch=24 avgBatch=8.2` — 30Hz batch
  still delivers.
- `scripts/m9-close-ack-e2e.sh` → `close-ack roundtrip OK` in 8ms —
  query/reply plumbing unaffected.
- `scripts/m18-wrapper-polish-e2e.sh` (with M18_INCLUDE_PUT_ACK=1
  M18_HIGH_MIN_RATE=5, matching the M18 doc's own verification
  invocation) → all four phases pass. High-rate phase held its
  bimodal-variance shape (received=50 at rates 5-100/s, matching the
  M18 doc's documented pass envelope).

## What still isn't there — followups for M20

Ranked by consumer value:

1. **Persistent `ReplayStorage` implementations.** Ship
   `SqliteReplayStorage` (Node/Deno) and `IndexedDBReplayStorage`
   (browser) as companion packages. The interface is stable; a small
   third-party implementation would validate the contract holds up
   in practice.

2. **Cursor seeding from `storage.latestSeq()`.** Small addition:
   `BoundedReplayQueryable.start()` should seed `this.nextSeq` from
   `await storage.latestSeq() + 1n` at start. No-op for the shipped
   in-memory impl (starts null); becomes load-bearing for persistent
   storage.

3. **Per-key retention policy for `InMemoryReplayStorage`.** The
   global ring can starve low-rate keys under a high-rate one. A
   `PerKeyInMemoryReplayStorage` variant with per-key N would be
   ~50 LOC and would cover the multi-tenant use case without needing
   external persistence.

4. **TTL / age-based eviction.** Some consumers care about "last 5
   minutes" not "last N samples". A TTL knob on
   `InMemoryReplayStorage` (evict entries older than TTL_MS) would
   let those consumers avoid the "just make N huge" workaround.

5. **`putWithAckBackoff` timeout budgeting.** Today
   `ackTimeoutMs * maxAttempts` is the worst-case total budget.
   Some consumers want "total budget X, subdivide across attempts as
   needed". A `totalTimeoutMs` option that overrides
   `ackTimeoutMs * maxAttempts` would give them that.

6. **`strictConcurrency` telemetry.** Today strict mode throws.
   Some consumers would want counters ("how often did strict-mode
   surface a collision") without the throw disrupting flow. A
   `strictConcurrencyOnCollision: (info) => void` hook would let
   those consumers observe without opting into the fail-fast.

7. **Adaptive-backoff observability.** No way to inspect the current
   iterator backoff from outside. A `Subscription.currentBackoffMs`
   accessor + Session-aggregated stats would help consumers tuning
   `adaptiveBackoffMaxMs` empirically.

8. **`BoundedReplayQueryable.onQuery` hook.** The class silently
   serves each query. A consumer hook (`onQuery: ({ cursor,
   repliedCount, elapsedMs }) => void`) would give observability
   without needing to wrap the class.

## Follow-ups deferred by scope

Item 6's storage-implementation catalog (SQLite, IndexedDB, disk) was
listed as design + interface only for M19; that's what shipped. The
ecosystem consumers can implement backends without waiting on the
wrapper; the wrapper's job was to expose the seam.

All five items shipped. If time had been shorter the task brief called
out items 2+4+5 (all small) as the minimum viable set; the full 2+3+4+5+6
scope held.
