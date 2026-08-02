---
milestone: M16a-distributed-demo
date: 2026-07-31
topic: wrapper
status: shipped
patches:
scripts:
  - scripts/m16a-distributed-demo-e2e.sh
examples:
prerequisite_milestones:
  - M15-net-zruntime-distributed-pubsub
followup_milestones:
  - M16c-auto-pump
summary: |
  Distributed consumer app friction record — second-round "first real
  consumer" retro exercising the flows M15 unblocked: N Node publisher
  processes, a browser subscriber, sustained 5-25 Hz throughput, mid-run
  zenohd churn, and JSPI concurrency observability. Extends the demo
  consumer app with a distributed page + orchestrator + probe subscriber
  and a turnkey e2e reproducer; value of the milestone is the ranked
  friction list that seeded M16c (auto-pump default) and M17bc
  (publisher stats + batch drain).
---
# Milestone 16-a — distributed consumer app friction record

Second-round "first real consumer" feedback loop, this time exercising
the flows M15 unblocked: N publisher processes (each in its own Node
process), one browser subscriber, sustained throughput at 5-25 Hz for
tens of seconds, mid-run zenohd churn, and observability into JSPI
concurrency. Continues the M9 pattern: the value of this milestone is
the friction record, not the polish.

## What shipped

- **Extended `crates/zenoh-wasm-demo-consumer-app/`** with three new
  files that coexist with the M9 classic mode (nothing removed):
  - `public/distributed.html` + `public/distributed.js` — cross-
    session subscriber-only browser page with a rolling 60 s
    samples/sec chart, per-tile rate, reconnect counter, and a live
    debugConcurrency warning tail panel.
  - `server/publisher-distributed.mjs` — one publisher per Node
    process, publishes at `RATE_HZ` for `DURATION_MS` (defaults:
    8 Hz, 65 000 ms). Every heartbeat carries `displayName` inline so
    no query/reply round-trip is needed for the tile to render.
  - `server/orchestrator-distributed.mjs` — turnkey. Boots zenohd,
    spawns N `publisher-distributed.mjs` processes, serves the static
    page, and (optionally) executes a mid-run "churn plan": kill
    zenohd at `CHURN_AT_MS` for `CHURN_KILL_MS`, then restart it.
  - `server/probe-distributed-sub.mjs` — headless subscriber used by
    the e2e script's `SKIP_BROWSER=1` path. Mirrors the browser's
    config (`pump: true`, reconnect enabled) so the CI signal matches
    the interactive one.
- **`scripts/m16a-distributed-demo-e2e.sh`** — turnkey reproducer.
  Boots the full stack, drives Firefox headless, and asserts
  `#sample-count >= MIN_SAMPLES` (default 100). Also snapshots
  `tileCount`, `reconnectCount`, `rateAvg`, and the browser log +
  debugConcurrency tail into the console for the friction retro.
- **Historical M9 doc updated** — `docs/milestone-9-demo-app.md`
  friction #1 (cross-session broken) flipped from BLOCKER to
  RESOLVED, citing M15 and this M16-a validation.

## Verification transcript summary

Three e2e runs against a fresh worktree with patches 0001-0023,
0025 applied and `zenohd` built at release:

| Scenario | Rate | Duration | Churn | Result |
|----------|-----:|---------:|:-----:|--------|
| Baseline (Node probe sub) | 3×8 Hz | 45 s | none | `distributed-sub OK: 100/100 samples received (reconnects=0)` |
| Churn (Node probe sub)    | 3×8 Hz | 50 s | 15 s → +2.5 s | `distributed-sub OK: 200/200 samples received (reconnects=1)` |
| Churn (browser sub)       | 3×8 Hz | 45 s | 15 s → +2.5 s | `distributed-demo roundtrip OK samples=152 tiles=3 reconnects=1 rateAvg=5.2/s` |
| Backpressure (Node probe) | 3×50 Hz | 30 s | none | probe received 500/4296 sent (11.6%); publishers reported no putErr, no disconnect |

Baseline / churn cases: the browser AND the Node probe both survive
the 2.5 s zenohd outage via the wrapper's reconnect state machine
(M8) plus M15's pump — post-reconnect samples flow within ~4 s of
zenohd coming back up (three reconnect attempts at 500 ms/1000 ms/
2000 ms backoff, first success at attempt 3).

## Friction encountered (ranked)

Severity scale reused from M9: **S0** = "wrapper's core value
proposition breaks a real consumer", **S1** = "demo doesn't work
until the consumer fixes something", **S2** = "works but odd",
**S3** = "papercut / cosmetic".

### 1. `pump: true` is opt-in and undocumented as the cross-session gate. `[S1]`

The M15 milestone doc states: "the pump is the single point on
which cross-session pub/sub depends", but `Session.open` still
takes `pump` as an OpenOption with default `false` and the wrapper
README has no note explaining that omitting it means cross-session
subscribers will silently receive zero samples. My first attempt at
`probe-distributed-sub.mjs` used `Session.open({ config })` with no
options block at all — the sub opened, subscribed, and hung on
`nextSample()` indefinitely (looks identical to the pre-M15
failure mode). Only when I copied the `{ pump: true }` block from
the M11 example did it start receiving samples.

**Consumer expectation:** a wrapper that ships with a "distributed
pub/sub works" milestone should not have "you must opt into an
option for that to be true" as a caveat. Either:
- Default `pump: true` for `client` mode.
- Auto-enable pump when the wrapper detects a JSPI-suspending
  transport (WebSocket / WebRTC / any `ext/` link).
- At minimum, log a `console.warn` on first `subscribe()` when
  `pump: false` warning that samples may never arrive.

The M15 doc's "Follow-ups → M16+ candidates → Auto-enable pump"
bullet already flags this. It is the single most likely first-hour
consumer trap post-M15.

### 2. M11 example subscriber does not enable reconnect — silently dies under churn. `[S1]`

`crates/zenoh-wasm-npm-package/examples/m11-cross-session-sub.mjs`
is the canonical "distributed pub/sub works" reference for the
project and is cited in the M15 doc. It uses `pump: true` (good)
but has NO `reconnect` block. If a consumer copies it and their
router blips, the subscription iterator ends silently (no throw, no
handler) and the process's timeout-based loop just exits reporting
partial delivery.

My first churn test with the M11 sub reproduced this exactly:
108/200 samples received, then 60 s of silence before wall-clock
timeout. I traced it to the missing reconnect config and had to
write `probe-distributed-sub.mjs` to get a subscriber that
tolerates zenohd churn.

**Consumer expectation:** the M15 canonical example should show the
reconnect pattern. A one-line comment "// no reconnect in this
example — see distributed-sub for real deployments" is not enough,
because M11 IS what people will grep for and copy first.

**Fix:** copy the `reconnect: { enabled: true, maxRetries: 60 }`
block from the demo consumer app into the M11 example. Add a
`sess.onDisconnect` + `sess.onReconnect` handler so the example's
log narrates the state transitions.

### 3. Under real load, subscriber throughput is capped at ~5-10 samples/s. `[S1]`

3 publishers at 25 Hz combined = 75 samples/s intake; the browser
subscriber saw ~7 samples/s in the rolling 5 s window. At 3×50 Hz
combined = 150 samples/s, the Node probe saw ~10/s. Publishers
report NO `putErr`, NO backpressure signal — they cheerfully push
at the requested rate. But under the hood, the router is dropping
overflow samples per its `congestion_control: drop / wait_before_
drop = 1000` default with a queue size of 2 per priority tier
(visible in the `Initial conf` line of `zenohd.log`).

The cap on the subscriber side is architectural: `sub.nextSample()`
is a single WIT call that acquires the per-Session mutex, JSPI-
suspends on `recv`, and returns one sample. Between calls, the JS
event loop runs, `session.pump` may fire, and the WebSocket recv
loop resolves. At `WAKE_INTERVAL_MS = 800` and `PARK_MS = 1`, the
per-call round-trip is bounded by the wake window — hence the
~5-10 samples/s ceiling.

**Consumer expectation:** at least one of the following:
- **Batch receive.** `sub.nextBatch(maxN, timeoutMs)` returning an
  array in a single WIT call. Would 10× throughput trivially — one
  mutex acquire + one JSPI recv + drain the ingress queue.
- **Backpressure signal.** If the router is dropping, the
  publisher's `put` should surface some indication (return value,
  optional callback). Today it's silently lossy.
- **Documented rate ceiling.** The wrapper README should carry a
  "steady-state consumer throughput ceiling: ~10 samples/sec/sub in
  the current design; use `nextBatch` (planned) or subscribe on
  narrower key expressions to shard" note. Consumers WILL fill
  that ceiling in their first performance test.

### 4. Publishers see no drop signal even when the router is dropping. `[S2]`

Publisher log at 50 Hz across 30 s: `sent=1432 putErr=0 disc=0`.
Subscriber at same run: 500 samples across the same window. The
gap (932 dropped per publisher) is invisible to the publisher.

Zenoh's default `congestion_control = drop` is by design (real-time
telemetry semantics), but a wrapper aiming at "first real consumer"
should surface at least an optional counter: `sess.putStats() → {
sent, droppedByRouterCongestion, droppedByLinkDown }` computed
from the router's push-back frames or from queue-full events.

Today the wrapper's `put` is fire-and-forget: it returns after
enqueuing into the write pipeline. There is no post-hoc mechanism
to observe whether the router accepted or dropped.

### 5. `session.subscribe` re-declare on reconnect: samples resume — but with a visible gap. `[S2]`

Reconnect works (M8 + M15 combined delivery). But the transition
looks like this in the browser log:

```
samples received: 100 (last=presence/bob/beat seq=67)
onDisconnect: {"attempt":0,"reason":"..."}
onReconnect: attempt=3 keyExprs=1
samples received: 150 (last=presence/carol/beat seq=470)
```

Note the jump from bob-seq-67 to carol-seq-470. During the ~3 s
reconnect window, 400+ publisher samples were emitted; none were
buffered, all were dropped (there is no subscriber to route to).
Post-reconnect the subscription re-declares against the fresh
router and starts seeing new samples.

For applications like presence boards this is fine (a heartbeat
loss is invisible). For applications where "the last N samples"
matter (chat, event log), this is a lossless-vs-lossy mismatch the
wrapper doesn't help the consumer reason about.

**M17+ candidate:** wrapper opt-in "queryable-backed replay" —
subscription can be paired with a `sess.get()` on the same key
expression on reconnect to backfill from a stateful publisher (if
the publisher offers a queryable of recent samples). Not free, but
this is a real recipe consumers will want.

### 6. `debugConcurrency` noise level is surprisingly low under real load. `[S3, actually a positive finding]`

I turned on `debugConcurrency: true` expecting a firehose. Over
a 45 s run at 3×8 Hz = 24 samples/s inbound with `pump: true`, the
warning tail contained **3-4 messages total**, all of them
`subscription.nextSample waiting for session.pump to complete` and
all fired within the first ~500 ms of session start OR immediately
around the reconnect boundary.

The wrapper's per-session mutex serializes with a `Promise` chain
per acquirer; under steady-state, `pump` acquires-releases in a few
milliseconds, so `nextSample`'s racing acquire almost always finds
the mutex idle. The warning only fires when two acquires are truly
concurrent, and that's a rare event once the pump/recv rhythm
stabilizes.

**This is a design win, not friction.** It means consumers who
enable `debugConcurrency` in production won't drown in noise. Worth
documenting affirmatively in the M10-interim doc: "expect near-zero
warnings under steady-state; a spike at session-open or
reconnect is normal".

The only ranked concern here: on a Node process I did observe one
`pump` call running for ~14.5 s between the disconnect and
reconnect events (mutex held by pump, nextSample waiting). If a
consumer's put/get calls hit that window they'll queue behind a
long-running pump — the `strictConcurrency` mode would surface
this immediately, and consumers should probably enable it for the
first hour of development.

### 7. Publishers survive zenohd churn but there is a ~3 s "dead air" window. `[S2]`

The wrapper's reconnect backoff schedule is `500 ms, 1000 ms,
2000 ms, …`. With `CHURN_KILL_MS = 2500`, the publisher usually
notices the disconnect via WebSocket-close within ~50 ms, then:
- attempt 1 at t+500 ms: zenohd still down → fail
- attempt 2 at t+1500 ms: zenohd still down → fail
- attempt 3 at t+3500 ms: zenohd back up → succeeds

So the observed "attempt=3" reconnects in the logs. That's fine
architecturally, but on the client side there is no signal about
what backoff we're on, and the exponential doubling means that a
5 s outage would cost 15 s of dead air (`500 + 1000 + 2000 + 4000
+ 8000`).

Publishers count `disconnected=28` in the SUMMARY line during that
window — 28 `put` calls that returned early with `ZenohSessionError
('other', 'disconnected')`, all silently dropped. A queue-on-
disconnect mode (buffer up to N puts and flush on reconnect) would
be worth a wrapper option.

**Consumer expectation:** on-disconnect handlers should be able to
request `retryLastN` samples on reconnect via
`sess.onReconnect((info) => sess.replayLastPuts(...))`. Not
planned, but a natural M17-M18 target.

### 8. debugConcurrency warning wording is slightly opaque. `[S3]`

The message: `[zenoh-wasm] concurrent call queued: subscription.
nextSample waiting for session.pump to complete`. Under a
subscription pump this is expected — the pump and nextSample take
turns on the mutex. But a first-time consumer reading this thinks
"is my code wrong?".

Consider adding a follow-up line the first time the message fires
per Session, explaining "this is normal steady-state behavior;
suppress by clearing debugConcurrency once you've confirmed no
unexpected callers show up".

### 9. Static-server importmap growth. `[S3]`

The distributed page's importmap is identical to M9's — 6 entries.
When the wrapper adds another WASI shim (e.g. a Preview 3 async
import), consumers have to hand-edit their importmap. M9 friction
#7 already flagged this; still true.

The suggested fix (a `pkg/importmap.snippet.html` inside the
wrapper package that consumers can `<script>` include) would fully
resolve it. One-hour task. Should be M17.

### 10. Chart bucket-slide edge case: after long idle, first sample renders in a stale bucket. `[S3, self-inflicted]`

The `recordSample` function slides the chart window forward by
setting `bucketBaseMs`. If the tab is backgrounded (or the churn
lasts longer than the window), the first post-idle sample renders
in the wrong visual bucket. Not a wrapper issue — my chart code.
Documented so the next demo author knows to fix.

## Confirmations / contradictions

M9 predictions revisited:

- **"Cross-session broken"** → **CONFIRMED as historical, RESOLVED
  as of M15.** M16-a exists to validate the resolution.
- **"Consumer will hit JSPI serialization the moment they mix
  concurrent calls"** → CONFIRMED and mitigated: the wrapper's
  mutex serializes correctly; strict mode + debugConcurrency give
  visibility. The starvation scenario M9 friction #3 hit is now
  a design-known behaviour, not a silent bug.
- **"file: dep hoisting weirdness"** → CONFIRMED, unchanged. Not
  a regression in M16-a; the two-path resolver in the orchestrator
  still works.

M15 follow-ups revisited:

- **"Auto-enable pump"** → M16-a friction #1 is the concrete
  consumer complaint. Fix is now scoped and clearly worth doing.
- **"Wake-interval tuning per link"** → Not yet needed; the fixed
  800 ms window worked across every rate I tested.
- **"Router-in-browser"** → Untouched. Still a future milestone.
- **"npm publish"** → M16-a's demo depends on the file: link. A
  published `0.1.0-alpha.2` would be a strictly-additive win.

## What M17+ should target

Based on the deeper consumer experience:

1. **Auto-enable pump for `client` mode.** M16-a friction #1 is
   the single biggest first-hour trap. Either flip the default or
   add a runtime warning.
2. **Batch subscription API.** `sub.nextBatch(maxN, timeoutMs) →
   Sample[]`. 10× throughput ceiling for the same wake budget.
   Directly addresses friction #3.
3. **Fix M11 canonical example to enable reconnect.**
   Trivial-cost, high-value. Friction #2.
4. **Publisher-side congestion / drop counters.** Even
   `putDroppedByRouter` estimated from received PUB_ACK / router
   feedback would be an unlock for observability. Friction #4.
5. **`pkg/importmap.snippet.html`** in the npm package. Friction #9
   / M9 friction #7. One-hour task.
6. **Wrapper-level "replay on reconnect" recipe.** Query the
   publisher on reconnect to bridge the ~3 s dead-air window.
   Friction #5 / #7.
7. **Deno-side distributed publisher.** M9 predicted this as a
   natural "what about Deno" follow-up; still natural.
8. **Two-browser distributed presence via WebRTC transport.** The
   M7/M8 WebRTC pieces exist; a M16b that puts session-level
   distributed pub/sub over WebRTC (no zenohd needed for two
   browsers) is a clean extension.
9. **npm-publish `@tegmentum/zenoh-wasm@0.1.0-alpha.2`.** M15 was
   the shipping milestone; M16-a is the validation. Ready for a
   public pre-release.

## Retrospective

**What worked without issue** (cross-session flows):
- Two independent Node processes both publishing the same key
  namespace, browser subscribing to a wildcard: samples arrive
  in strict per-publisher order (verified via sequence numbers).
- Browser session's `for await (const s of sub)` iterator delivers
  samples continuously across a mid-run reconnect — the wrapper's
  `Subscription.__replaceRaw` machinery works exactly as advertised
  in `docs/milestone-8-cleanup-close-reconnect.md`.
- `Session.open({ pump: true, reconnect: { enabled: true }})`
  behavior is what a distributed consumer wants: put/subscribe
  route via the router, transport drops kick off reconnect, samples
  flow again once the router is back. The composition of M8 and M15
  is complete for the common case.
- `debugConcurrency` is quiet enough to be safe to leave on during
  development.

**What surprised me**:
- The pump-is-opt-in gate. I expected it to be automatic after M15
  shipped, and initially reproduced the M9-era "sub returns zero
  samples" symptom because of the omission.
- How aggressive the router's default congestion-drop is. At 3×50
  Hz the delivery ratio was 12%. Publishers had no way to know.
- The M11 canonical example not enabling reconnect. First real
  consumer surprise: "the canonical example is not
  production-shaped."
- The subscription throughput ceiling. ~10 samples/s per sub is
  a hard number consumers will bump into on their second demo.

**What went sideways**:
- ~10 minutes spent chasing "why does my probe subscriber hang at
  108 samples then die silently?" before recognizing it as the
  missing-reconnect-in-M11-example issue. A wrapper doc / example
  update would have saved that time.
- ~15 minutes on the backpressure diagnosis. Publishers reporting
  clean `putErr=0` while the subscriber falls hopelessly behind is
  a specific bad-vibe that took a `RUST_LOG=info` inspection of
  `zenohd`'s Initial conf line to root-cause. Wrapper docs should
  say something.

**Lessons for M17**:
- The auto-pump default is nearly free and eliminates the biggest
  first-hour trap. Do it.
- Batch subscribe is the single largest throughput unlock available
  without rethinking the WIT contract. Do it.
- Fix the M11 canonical example. Do it in the same PR as auto-pump.
- Everything else is polish. Ship it eventually, but not until
  those three are done.
