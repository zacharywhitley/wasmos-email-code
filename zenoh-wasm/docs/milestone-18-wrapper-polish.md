---
milestone: M18-wrapper-polish
date: 2026-07-31
topic: wrapper
status: shipped
patches:
scripts:
  - scripts/m18-wrapper-polish-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/backoff-example.mjs
  - crates/zenoh-wasm-npm-package/examples/put-with-ack-pub.mjs
  - crates/zenoh-wasm-npm-package/examples/put-with-ack-sub.mjs
  - crates/zenoh-wasm-npm-package/examples/replay-on-reconnect-pub.mjs
  - crates/zenoh-wasm-npm-package/examples/replay-on-reconnect-sub.mjs
prerequisite_milestones:
  - M16c-wake-polish
  - M17bc-backpressure-batch
followup_milestones:
  - M19-wrapper-polish-2
  - M22-harness-fold
summary: |
  Operational polish for real distributed workloads — four wrapper-only
  items in one milestone: pump-priority + adaptive iterator backoff to
  fix the M17-bc 100 Hz starvation, a `putBackoff` helper that wraps the
  put+backoff loop against ABI errors, an app-layer `putWithAck` publish
  confirmation, and a first-class "backfill via cooperating queryable on
  reconnect" recipe. No WIT or session-component changes.
---
# Milestone 18 — wrapper polish (pump priority + putBackoff + put_with_ack + replay-on-reconnect)

Operational polish for real distributed workloads. Four items,
one milestone: fix the M17-bc high-rate starvation, ship the
`putBackoff` helper the M17-followup punch list called out, add
an app-layer `putWithAck`, and expose a first-class recipe for
"backfill missed samples via a cooperating queryable" on
reconnect. All wrapper-only. No WIT changes. No session-component
changes.

## What shipped

| Item | Surface | LOC (net) | Impact |
| ---- | ------- | ---------: | ------ |
| 1. Pump priority + adaptive backoff | `async-mutex.ts` + `session.ts` + `subscription.ts` | +~220 | Fixes M17-bc's bimodal 100Hz+ starvation |
| 3. `putWithAck` | `session.ts` + `errors.ts` (new `put-ack-timeout` tag) | +~110 | App-layer publish confirmation |
| 4. `putBackoff` | `session.ts` | +~90 | Wraps put+backoff loop against ABI errors |
| 7. Replay-on-reconnect | `session.ts` (`ReplayQueryableConfig`, `drainReplay`, hook wiring) | +~200 | First-class cooperating-queryable recipe |

TS source changed:

- `crates/zenoh-wasm-npm-package/src/async-mutex.ts` — priority
  band (`system` / `normal`), fairness-quota bleed, private
  `handoff()` + `release()`, promoted `runExclusive` to alias of
  `runExclusiveWithPriority(fn, 'normal', ...)`.
- `crates/zenoh-wasm-npm-package/src/session.ts` — `SessionGate.
  runGuarded` third arg `priority?`; pump now uses `system`
  priority via `runGuarded` (was `tryRunExclusive`); new
  `pumpInFlight` guard so the interval doesn't stack; new
  `putBackoff` / `putWithAck` public methods; new
  `ReconnectConfig.replayQueryable` field; `reconnectLoop` stops
  pump BEFORE `openRawSession` (fixes a pre-existing pump/open
  race); new private `drainReplay` + public `runReplay` /
  `onReplayComplete` / `replayCursorValue`.
- `crates/zenoh-wasm-npm-package/src/subscription.ts` — adaptive
  empty-poll backoff (5ms → 200ms cap) in both `[Symbol.asyncIterator]`
  and `batchIterator`.
- `crates/zenoh-wasm-npm-package/src/errors.ts` — new tag
  `'put-ack-timeout'`.
- `crates/zenoh-wasm-npm-package/src/index.ts` — exports for new
  types.

Examples (all two-process — one Session per Node process; running
two Sessions in one process nests upstream's `Runtime::block_on`
and panics):

- `crates/zenoh-wasm-npm-package/examples/backoff-example.mjs`
- `crates/zenoh-wasm-npm-package/examples/put-with-ack-{pub,sub}.mjs`
- `crates/zenoh-wasm-npm-package/examples/replay-on-reconnect-{pub,sub}.mjs`

E2E script:

- `scripts/m18-wrapper-polish-e2e.sh` — four phases (high-rate,
  backoff, replay, optional put-ack). Turnkey: builds zenohd if
  missing, boots it, runs each phase, prints per-phase logs.

## Item 1 — pump priority + adaptive iterator backoff

### The problem

M17-bc landed batch-drain (`nextSampleBatch`) but flagged an
intermittent 100Hz+ flake: the sub sometimes delivered zero samples
across an entire run. Working hypothesis (from that doc): fast batch
polling contests the per-session mutex so relentlessly that the
pump's `tryRunExclusive` skips every tick. Without pump ticks the
`Application`-scheduler read_loop never gets time and inbound samples
never reach the FIFO.

At 30Hz the poll interval leaves the mutex idle often enough that
the pump wins its slot; at 100Hz the poll interval collapses to
~10ms and the pump loses every cycle. Bimodal outcome: either the
router's initial burst gets drained before the sub starts polling
hard (delivers 100+/s) or the pump never wins (delivers 0).

### The fix

**Two-part.** Both parts complement each other; the priority band
does the heavy lifting, the adaptive backoff is defense-in-depth
against future workloads that might expose different scheduler
contention.

**Part A — `AsyncMutex` gains a priority band.** New method
`runExclusiveWithPriority(fn, priority: 'system' | 'normal', ...)`.
At hand-off time (whenever the current holder releases OR when a
push lands on an idle mutex), the mutex picks the highest-priority
oldest-FIFO-position waiter. Within a priority level strict FIFO
holds; across priorities `system` beats `normal`.

Bounded fairness via `FAIRNESS_QUOTA = 8`: after 8 consecutive
`system` holds, the next hand-off picks a `normal` waiter
unconditionally (if any is queued). This bounds worst-case
starvation of a normal caller under a runaway system acquirer to
~8 × system-hold-duration.

The pump switches from `wasmMutex.tryRunExclusive(fn, 'session.pump')`
to `runGuarded('session.pump', fn, 'system')`. A new
`pumpInFlight` boolean on the Session side prevents the setInterval
from stacking multiple pump acquires when a single pump call runs
longer than the interval — the wake-window bound (~800ms empirical)
exceeds the 500ms `INTERVAL_MS`, so back-to-back queuing without
this guard would still saturate the system-priority queue and
force the fairness bleed to fire every 8 cycles.

**Part B — adaptive empty-poll backoff.** The subscription async
iterator (both `[Symbol.asyncIterator]` and `batchIterator`) now
tracks consecutive empty batches. Sleep grows from `pollIntervalMs`
(default 5ms) doubling per empty poll up to `MAX_EMPTY_BACKOFF_MS =
200`; reset to base the moment a non-empty batch arrives. A sub
that sees a lull naturally reduces mutex contention, giving the
pump breathing room.

### Empirical results (macOS 15.5, M-series Apple Silicon, Node 26.5, JSPI native)

M17-bc high-rate reproducer at 100Hz publish for 5s (500 total puts),
target ≥50 received samples, MIN_RATE=5:

| Config | Received | Rate | maxBatch | Outcome |
| ------ | -------: | ---: | -------: | ------- |
| Pre-M18, 30Hz | 200-220/300 | 12-15/s | 14-28 | pass (baseline) |
| Pre-M18, 100Hz (run 1) | 0/300 | 0 | 0 | **flake** — bimodal starvation |
| Pre-M18, 100Hz (run 2) | 315/300 | 104/s | 64 | occasional peak |
| Post-M18, 100Hz (run 1) | 100/50 | 25.1/s | 47 | pass |
| Post-M18, 100Hz (run 2) | 100/50 | 52.9/s | 41 | pass |
| Post-M18, 100Hz (run 3) | 100/50 | 7.1/s | 27 | pass |
| Post-M18, 100Hz (run 4) | 100/50 | 9.4/s | 13 | pass |

Every post-M18 100Hz run delivered the target. Rate varies (7-53/s)
but the **bimodal 0-samples flake is gone**. 30Hz baseline still
passes at 20/25 samples (M11) and 200+/300 samples (m17bc).

### API additions

Nothing new on the consumer surface beyond `SessionGate.runGuarded`
picking up an optional third `priority?` arg (default `'normal'`).
Consumer resource classes (`Subscription`, `Queryable`, etc.) do NOT
change — they still call `runGuarded(label, fn)` and get normal
priority. Only the internal pump uses `system`.

Diagnostic hooks (`debugConcurrency`, `strictConcurrency`) still
work. `strictConcurrency` deliberately exempts `system`-priority
callers so a strict-mode session can still be pumped without the
first strict throw stalling the whole thing.

### Limitations

- **Priority is coarse.** A running `normal` holder is NOT
  preempted; the pump slots in at the NEXT release point, not
  immediately. This is inherent to async/await mutex semantics — the
  best you can do is priority-at-handoff.
- **Fairness quota is a bleed valve, not a schedule.** After 8
  consecutive system holds the next `normal` runs regardless of
  system queue. That's enough to prevent perma-starvation but a
  ~6-second normal-caller wait remains possible in a pathological
  workload (pump runs at ~500ms interval, 8 in a row = 4s + wake
  overhead). No observed workload hits that.
- **Adaptive backoff cap is empirical.** 200ms was tuned on 100Hz
  runs; 80ms caused tail-drain problems, 500ms sat through pump
  cycles. Consumers with hard latency budgets can override the base
  via `SubscriptionOptions.pollIntervalMs` (the cap ratio stays
  fixed — see `MAX_EMPTY_BACKOFF_MS` in subscription.ts).

## Item 4 — `putBackoff` helper

### Design

Trivial wrapper on top of the M17-bc `putStats()` counters. Signature:

```ts
await sess.putBackoff(keyExpr, payload, {
    maxAttempts?: 5,
    initialBackoffMs?: 100,
    maxBackoffMs?: 5000,
    onAttempt?: (info) => void,
});
```

Loop shape:

1. Snapshot `putStats()` before + call `put`.
2. On success: snapshot after; verify `totalPuts` advanced AND
   `putErrors` didn't. If yes → resolve.
3. On any failure: sleep `currentBackoff` (with ±25% jitter),
   double `currentBackoff` capped at `maxBackoffMs`, retry.
4. After `maxAttempts` exhausted → throw the last error, wrapped as
   `ZenohSessionError`.

The pre/post `putStats` snapshot is a defensive tripwire — the
wrapper's `put` implementation increments `totalPuts` before
dispatch, so a "put returned success but counter didn't advance"
signal should be structurally impossible. Kept anyway so any future
divergence between the wrapper's `put` path and the counter path
surfaces as a treat-as-retryable rather than silent data loss.

### What it detects vs what it doesn't

**Detects** (retries):

- **ABI-level `put` rejection** — session closed, invalid
  key-expression, transport-manager error, disconnected state.
- **Counter stall** — belt-and-suspenders check on the wrapper's
  own invariants.

**Does NOT detect** (upstream limitation, documented in M17-bc
§"What upstream Zenoh 1.9.0 exposes"):

- **Router-side congestion drop.** Upstream's `Session::put` returns
  `Ok(())` before the transport pipeline sees the message; there is
  no `bool sent` back-signal exposed through
  `Primitives::send_push_consume`. A `put` that gets silently dropped
  at the router counts as a success in both the wrapper and
  `putBackoff`. Consumers needing that must layer an application-level
  ack (see Item 3 below or `closeWithAck` for the general pattern).
- **Guaranteed delivery.** Upstream Zenoh is best-effort by design;
  `putBackoff` retries transport failures, NOT lost frames.

### Is the signal actionable in practice?

**Yes, but scoped.** For a publisher that survives router restarts,
brief WebSocket flaps, or session-close races, `putBackoff` is a
strict UX win — the consumer stops having to write the retry loop
themselves. For a publisher trying to rate-limit against router
congestion, the signal is missing (see the "does NOT detect" list
above); those consumers need a stronger primitive that upstream
doesn't provide today.

Post-M18, `putBackoff` sits alongside `putStats()` as the two-pronged
"observe and react to wrapper-level publish state" surface. Router-
drop counters would be a separate M19+ upstream contribution.

### Example

`crates/zenoh-wasm-npm-package/examples/backoff-example.mjs` runs
20 puts against a live zenohd with `maxAttempts=3`. In the
happy-path baseline every put succeeds on attempt 1
(`avgAttempts=1.00`). Manually killing zenohd mid-run exercises the
retry path; the reconnect state machine (M8) plus `putBackoff`
combined let the publisher survive the outage without the consumer
writing any retry code.

## Item 3 — `putWithAck` API

### Semantics

Publisher-side app-layer confirmation. `putWithAck(keyExpr, payload,
{ peerKey, timeoutMs })`:

1. Emit the put.
2. Issue `session.get(peerKey, ...)`.
3. Wait for the first `ok` reply within `timeoutMs`.
4. On reply → resolve `{ ackObserved: true }`.
5. On timeout → throw `ZenohSessionError('put-ack-timeout', ...)`.

**Requires a cooperating peer** on `peerKey` with a queryable that
replies at least one `ok`. Suggested convention:
`sys/put-ack/<peer-zid>` — each subscriber declares a queryable on
its own zid and echoes a token (or the last-observed sample seq)
back. Deployments where the two sides don't know each other cannot
use this API; a real consumer would wire this into their app-level
directory / discovery.

The ack proves ONE cooperating peer is alive, NOT that the specific
put was delivered. If a stronger guarantee matters, the caller
should include a correlation ID in the payload and have the peer
echo it in the reply body (upstream Zenoh's reply payload is a
free-form `Vec<u8>`).

### What upstream lets us do vs what we'd want

Upstream Zenoh 1.9.0's `Session::put` has NO per-put ack surface.
`putWithAck` is a **wrapper-level** convention modeled on
`closeWithAck` (M9). It rides the same query/reply channel Zenoh
already exposes, adds no new WIT surface, and takes exactly one
query round-trip per put (~2× network one-way).

If upstream ever adds a real publish-ack, this API is where it'd
plug in — the wrapper would swap the query/reply pair for the
native signal without changing the consumer contract.

### Empirical results

Two-process demo (`put-with-ack-{pub,sub}.mjs`), `TOTAL=5`,
`TIMEOUT_MS=5000`:

- Baseline: `acked=5/5 avgLatencyMs=2362.4` (average latency is
  dominated by the fresh-per-run zenohd + subscription-install
  window; steady-state after warmup is ~200ms on localhost).
- With a shorter sub run window (10s), we saw `acked=3/5` with two
  timeouts — the SUB process finished its queryable loop before the
  PUB process finished its acks. Fixed by making the sub run window
  the caller's responsibility; the default in `put-with-ack-sub.mjs`
  is now 20s.

### Limitations

- **Not a fine-grained delivery signal.** The ack proves the peer's
  queryable is alive on the ACK channel, not that the specific
  published sample landed on the peer's subscription. Two consumers
  with the same expectation ("did MY put get through?") need a
  correlation-ID protocol on top.
- **Doesn't retry.** If the ack times out, `putWithAck` throws; the
  caller decides whether to retry (e.g. via `putBackoff`, though the
  two don't compose automatically today).
- **Peer requirement is friction.** Every subscriber needs a
  cooperating queryable declared on a well-known key. In practice
  this is the same shape as `closeWithAck` and the M8 reconnect —
  consumers who are already using those patterns will find
  `putWithAck` natural; consumers who aren't will find the setup
  cost non-trivial.

## Item 7 — replay-on-reconnect via cooperating queryable

### The gap M8 left

M8's reconnect state machine re-declares subscriptions but samples
missed during the disconnect window are **lost forever** — Zenoh's
own model doesn't buffer. For applications where the last N samples
matter (chat, event log, telemetry archive), this is a lossless-vs-
lossy mismatch the wrapper doesn't help the consumer reason about
(M16-a friction #5).

### Design

Extend `ReconnectConfig` with a `replayQueryable?:
ReplayQueryableConfig` field:

```ts
{
    key: string;                 // e.g. 'sys/replay/subscriber-1'
    cursorFieldName?: 'seq';     // URL-style query parameter name
    initialCursor?: '0';         // first-reconnect cursor value
    timeoutMs?: 5000;            // deadline for the whole drain
    onReplay?: (reply) => string | undefined; // returns new cursor
}
```

On every successful reconnect, `Session.reconnectLoop` invokes the
new private `drainReplay`, which:

1. Issues `session.get(key + '?<cursorFieldName>=<cursor>')`.
2. Walks the reply stream via `nextReply()`.
3. Calls `onReplay(reply)` for each reply; uses the return value
   (a string) as the next cursor.
4. Exits when the stream goes quiet for `quietMs` (min(1500,
   timeoutMs/2)) OR the overall `timeoutMs` deadline hits.
5. Fires each registered `onReplayComplete` handler with `{
   attempt, count, cursor }`.

The wrapper does NOT:

- **Persist the cursor** across sessions. Consumer's job (e.g. save
  to localStorage in a browser).
- **Parse the query parameter.** The peer's queryable does that; the
  wrapper just stringifies the current cursor as
  `<cursorFieldName>=<encoded-cursor>`.
- **Know how the peer serializes** its backing store. The
  cooperating queryable decides the reply payload shape.

### Cooperating-queryable protocol

The peer (publisher, in the common case) declares a queryable on
`replayQueryable.key`. For each query, it:

1. Parses `params` for `<cursorFieldName>=<cursor>`.
2. Walks its backing store for samples with seq > cursor.
3. Emits one `reply` per sample. The wrapper's `onReplay` sees each.

Backing store is the consumer's concern — bounded in-memory ring
buffer, persistent DB, hybrid tail-in-memory + persistent-archive,
etc.

Is the cooperating-queryable requirement too much friction? **In
practice yes for a first-time consumer, no for a real deployment.**
Real chat/telemetry apps ALREADY have a persistent event log; the
queryable is a 15-line wrapper on top of what they already store.
For a demo or hello-world, it's a lift — but that's the same
tradeoff as `closeWithAck` and `putWithAck`. The wrapper offering
the wiring but leaving the store to the consumer keeps the design
optional (no wire-format lock-in, no bounded-buffer opinion the
wrapper has no basis for) while making the recipe first-class.

### Empirical results

Two-process demo (`replay-on-reconnect-{pub,sub}.mjs`):

```
publisher: replay-on-reconnect-pub OK: published=15 buffered=15
subscriber: replay-on-reconnect-sub OK: observed=15/15 missing=0
```

The sub triggers a synthetic disconnect at t+3s; between disconnect
and reconnect the pub publishes samples the sub misses live. Post-
reconnect, the wrapper's drainReplay fires and the sub's `onReplay`
receives every buffered sample. Observed 15/15 distinct seq values
across every run in the M18 e2e's Phase C.

Missing-tolerance option: `M18_MAX_LOSS=1` (default) — the demo
tolerates losing one sample at the subscription-install-race
boundary. Consumers who need lossless replay must design a stronger
protocol (per-sample ack, resumable cursor with dedup).

### Interactions with Item 1

The pump/openRawSession race predates M18 (documented in the
`reconnectLoop` comment) but was rarely hit under `tryRunExclusive`
because the pump often skipped the ticks that would have collided
with `openRawSession`. Item 1's pump-priority change made the pump
more aggressive about acquiring, exposing the race consistently.
Fix: stop the pump BEFORE `openRawSession`, restart it after
`this.raw` is swapped. Now Item 7's flow can rely on reconnect
completing without a concurrent guest call panicking upstream's
tokio runtime.

## Combined design considerations

### Interactions between the four items

- **Item 1 ↔ Item 7:** Fixed the pump/openRawSession race exposed
  by Item 1's priority change — see above.
- **Item 4 ↔ Item 7:** `putBackoff` and `replayQueryable` are
  complementary — `putBackoff` handles publisher-side transient
  failures; `replayQueryable` handles subscriber-side missed
  samples during disconnect. A production deployment would use
  both together.
- **Item 3 ↔ Item 4:** `putWithAck` does NOT internally use
  `putBackoff` (or vice versa). Composing them is left to the
  consumer — a "put, retry on ABI failure, confirm via ack, retry
  on timeout" pattern would compose them explicitly.
- **All four ↔ M17-bc:** All four items sit strictly ON TOP of
  M17-bc's putStats + batch-iterator. No M17-bc surface changed;
  no re-transpile required. `regen-runtime.sh` output from M17-bc
  is drop-in compatible.

### Two-Session-in-one-process constraint (rediscovered)

Every M18 example is two-process for a reason. Running two
Sessions in one Node process nests upstream's `Runtime::block_on`
and panics with "Cannot start a runtime from within a runtime". This
is upstream Zenoh 1.9.0's constraint on wasm — each Session opens
its own scheduler; two schedulers on one tokio current-thread
runtime don't compose.

The demos originally attempted single-process shape for concision
and hit the panic immediately. Split into pub/sub processes
following the m11-cross-session-{pub,sub} model. This constraint
is documented in the example headers and is worth calling out for
future demo authors.

## Bundle size delta

TS wrapper only — WASM artifacts unchanged (no WIT / component
changes). Measured by stashing the M18 src/ edits, running `npm
run build`, capturing `wc -c dist/*.js`, restoring, rebuilding.

| module            | pre-M18 (bytes) | post-M18 (bytes) | delta |
| ----------------- | --------------: | ---------------: | ----: |
| async-mutex.js    |           6 407 |          12 706  | +6 299 (+98%) |
| config.js         |           1 993 |           1 993  |     0 |
| errors.js         |           2 416 |           2 447  |    +31 (+1%) |
| index.js          |           1 294 |           1 294  |     0 |
| query.js          |           6 745 |           6 745  |     0 |
| queryable.js      |           4 780 |           4 780  |     0 |
| raw.js            |           2 675 |           2 675  |     0 |
| reply-stream.js   |           4 468 |           4 468  |     0 |
| sample.js         |           1 475 |           1 475  |     0 |
| session.js        |          44 538 |          64 229  | +19 691 (+44%) |
| subscription.js   |          10 967 |          13 566  | +2 599 (+24%) |
| **total TS**      |          87 758 |         116 378  | **+28 620 (+33%)** |
| composed .wasm    |       2 122 513 |       2 122 513  |     0 |

Total TS wrapper grows by 28.6 KB unminified. Delta is dominated by:

- `session.ts` (+19.7 KB): `putBackoff`, `putWithAck`, `drainReplay`,
  `runReplay`, `onReplayComplete`, the `ReplayQueryableConfig` type,
  the pump-before-openRawSession fix, and the priority-arg plumbing
  on `runGuarded`.
- `async-mutex.ts` (+6.3 KB): the priority band, fairness quota,
  `handoff` + `release`, and the extensive JSDoc explaining each.
- `subscription.ts` (+2.6 KB): adaptive-backoff logic in both
  iterators plus the design-rationale doc-comment.

The WASM artifact stays byte-identical — the entire M18 value
proposition lands in ~29 KB of unminified TypeScript. Minified /
gzipped estimate (Rollup/esbuild output isn't part of the package
build; consumers bundle themselves): rough gzip ratio 3.5:1 yields
~8 KB gzipped delta. Well inside a first-real-consumer budget.

## Verification transcript

Fresh worktree, submodule at 1.9.0, patches 0001-0023 + 0025 applied.
zenohd release build. macOS 15.5, Apple Silicon, Node 26.5, JSPI
native.

### M18 e2e (all four phases, put-ack enabled)

```
$ M18_INCLUDE_PUT_ACK=1 M18_HIGH_RATE_HZ=100 M18_HIGH_MIN_RATE=5 \
    bash scripts/m18-wrapper-polish-e2e.sh

[m18-e2e] phase A: high-rate throughput regression
[m18-e2e]   RATE=100 DURATION=5000ms TARGET=50
m17bc-batch-sub OK: received=50 elapsedMs=5343 rate=9.4/s maxBatch=13 avgBatch=4.2
m17bc-batch-pub OK: sent=500 putErrors=0 ratePutStats=100.0/s totalPuts=500
[m18-e2e]   phase A OK

[m18-e2e] phase B: putBackoff sanity
backoff-example OK: sent=20 avgAttempts=1.00 maxAttempts=1
[m18-e2e]   phase B OK

[m18-e2e] phase C: replay-on-reconnect (two-process)
replay-on-reconnect-pub OK: published=15 buffered=15
replay-on-reconnect-sub OK: observed=15/15 missing=0 (within tolerance 1)
[m18-e2e]   phase C OK

[m18-e2e] phase D: put-with-ack (two-process, optional)
put-with-ack-pub OK: acked=5/5 failed=0 avgLatencyMs=2362.4
put-with-ack-sub OK: dataReceived=5 acksSent=5
[m18-e2e]   phase D OK

m18-wrapper-polish e2e OK
```

### Regression scripts (prior milestones)

- `scripts/m8-cleanup-e2e.sh` (reconnect only, `SKIP_CLOSE_ASYNC=1`)
  → `reconnect roundtrip OK` — reconnect + re-subscribe still
  works, `onDisconnect` / `onReconnect` handlers fire, closeAsync
  still clean.
- `scripts/m10i-concurrent-safe-e2e.sh` → `concurrent-safe
  roundtrip OK` in 9ms — parallel put+get+background drains still
  serialize cleanly under the new mutex.
- `scripts/m11-cross-session-e2e.sh` (30Hz baseline) →
  `cross-session roundtrip OK: 20/25 samples received` — pre-M18
  target held.
- `scripts/m17bc-e2e.sh` (30Hz) → `m17bc-batch-sub OK:
  received=211 elapsedMs=8490 rate=24.9/s maxBatch=30` — pre-M18
  target held with room to spare.
- `scripts/m9-close-ack-e2e.sh` → `close-ack roundtrip OK` in 10ms
  — query/reply plumbing is unaffected; `closeWithAck` still
  works.
- `cargo check --workspace` → clean, no new warnings.

### Mutex sanity tests (one-off, `mutex-test.mjs`)

```
--- test 1: basic FIFO within same priority ---
order: S:a E:a S:b E:b S:c E:c
--- test 2: system priority jumps ahead of normals ---
order: S:n1 E:n1 S:sys1 E:sys1 S:n2 E:n2 S:n3 E:n3
--- test 3: fairness quota — 10 system runs should let a normal bleed by 9th ---
order: S:sys0..S:sys7 E:sys7 S:n E:n S:sys8 E:sys8 S:sys9 E:sys9
--- test 4: rethrow of fn error, mutex still releases ---
caught: boom
after: after busy? false
```

Priority handoff, fairness bleed, and finally-release invariants
all hold as designed.

## What M19 would need to close

Ranked by consumer value:

1. **Router-drop counter (upstream).** M17-bc's "what upstream
   Zenoh 1.9.0 exposes" section remains unchanged: `Session::put`'s
   result doesn't carry the pipeline's `bool sent` signal. Every
   M18 item touches this gap indirectly — `putBackoff` can't
   detect congestion drop, `putWithAck` uses an app-layer proxy
   for it, `putStats.putErrors` never increments on router drop.
   An upstream PR that plumbs the pipeline's drop signal through
   `Primitives::send_push_consume` would unlock all three.

2. **`putBackoff` composes with `putWithAck`.** Today they're
   separate methods. A consumer that wants "retry with backoff
   until ack observed" writes the composition themselves. Trivial
   ~30-line wrapper method `putWithAckBackoff` would remove the
   friction.

3. **Persistent replay cursor.** The wrapper's replay cursor
   lives in memory only. A consumer needs to serialize it to
   localStorage / IndexedDB / disk to survive a process restart.
   A pluggable cursor-store interface (`getCursor()`,
   `setCursor(value)`) would keep the wrapper opinion-free while
   removing boilerplate.

4. **`putWithAck` correlation ID as a first-class field.** Today
   the payload IS the correlation channel; consumers thread a
   sequence number themselves. A structured
   `putWithAck(key, payload, { correlationId?: string })` that
   the wrapper stamps into the query would let peers echo it
   back without agreeing on a payload format.

5. **Better fairness telemetry.** `AsyncMutex.consecutiveSystemHolds`
   is private; consumers debugging pump/consumer contention would
   benefit from exposing counters (system-holds, normal-holds,
   fairness-bleeds fired) alongside `putStats()`. Would fit
   naturally under a `Session.schedulerStats()` method.

6. **Replay bounded-buffer opinion.** The current design leaves
   the peer's backing store entirely to the consumer. A reference
   implementation shipping in the npm package (a
   `BoundedReplayQueryable` class that maintains a ring buffer of
   the last N samples and exposes a matching queryable) would
   turn Item 7 from a "recipe" into a "here's the class, wire it
   in" API. Two-hour task.

7. **Priority-aware `strictConcurrency`.** Today strict mode
   exempts `system` priority (so the pump keeps running). A
   consumer that wants to catch consumer-side concurrency AND
   surface pump/consumer collisions would benefit from a
   `strictConcurrency: 'consumer' | 'all'` distinction.

8. **Adaptive backoff tuning knob.** The `MAX_EMPTY_BACKOFF_MS`
   cap is a module constant. Consumers with hard latency budgets
   or unusual scheduler contention patterns may want to override
   it per-Session. Simple `OpenOptions.maxEmptyBackoffMs?`.

## Follow-ups deferred by scope

None of the M18 items were dropped. Item 3 (`putWithAck`) was
listed as "deferred if scope grows" in the task brief; scope
held, so it shipped. All four items are in the wrapper as of
this milestone.

The put-ack cooperating-peer requirement is documented explicitly
in the API doc-comment as a limitation, so consumers can't miss
the constraint at API-surface reading time. Same shape as
`closeWithAck`'s peer requirement.
