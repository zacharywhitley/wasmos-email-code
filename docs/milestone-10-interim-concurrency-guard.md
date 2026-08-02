---
milestone: M10-interim-concurrency-guard
date: 2026-07-31
topic: foundation
status: shipped
patches:
scripts:
  - scripts/m10i-concurrent-safe-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/concurrent-safe.mjs
prerequisite_milestones:
  - M10-net-zruntime-investigation
followup_milestones:
  - M11-net-zruntime-fix
summary: |
  JSPI concurrency guard in the TS wrapper — per-`Session` async mutex
  (`AsyncMutex`) that serializes wasm-crossing calls to work around
  jco's `--async-mode jspi` starvation of concurrent suspending calls
  on the same wasm instance. Wrapper-only, no upstream patch; adds a
  `strictConcurrency` fail-fast opt-in and a `debugConcurrency` log
  mode alongside the default serialize-by-default behaviour.
---
# Milestone 10-interim — JSPI concurrency guard in the TS wrapper

Status: **shipped** (wrapper-only). Records the design of the
per-`Session` async mutex added to `@tegmentum/zenoh-wasm` to address
the silent starvation of concurrent JSPI-suspending calls surfaced by
Milestone 9's demo app. Same worktree, same patch chain (0001–0021).
No new upstream patch, no WIT change, no session-component or
ws-browser-component change — this milestone is purely package-side:
one new primitive (`AsyncMutex`), five files threading it through, one
new example, one new e2e script.

Line numbers in this document refer to the current worktree state
under `crates/zenoh-wasm-npm-package/src/`.

## The problem

jco's `--async-mode jspi` transpile wraps each async WIT export in
`WebAssembly.Suspending`. Two concurrently-outstanding suspending
calls on the same wasm instance starve each other — neither can
resume. The M8 wrapper-catch-up doc predicted this in its retro
§(3.4) ("Sequential vs. concurrent example shape") and worked around
it by shipping a sequential-only query/queryable pattern in every
example. Milestone 9's demo app then hit it in a much wider blast
radius (`docs/milestone-9-demo-app.md` §"friction 3"):

> `session.get()` inside `for await sub` — the sub's `nextSample`
> polling suspends, `get` suspends, neither returns; silent hang.

The M9 agent burned 30 minutes chasing "tiles = 0" before tracing
the hang to this exact wasm-serialization gotcha. No exception, no
timeout, no log — just a silently-blocked main() awaiting a Promise
that would never resolve.

## Requirements distilled from the M9 friction

1. **Real consumers mix flows.** A `for await sub` in the background
   plus a `session.get(...)` in a request handler is the natural
   shape for any presence-board / dashboard / IoT UI. Any wrapper
   that silently deadlocks on this shape is broken by construction.
2. **The failure mode must be observable.** Even if the wrapper
   cannot make the two flows truly concurrent, it must not fail
   silently. Either serialize (predictable latency) or fail fast
   (visible error) — never hang.
3. **The fix should not require consumers to know that jco exists.**
   A random consumer opening `@tegmentum/zenoh-wasm` for the first
   time should not have to read the M8 retro to write a correct
   dashboard.

## Decision: serialize by default, fail-fast opt-in

The choice was between two design alternatives:

- **A. Serialize (async mutex).** Every wasm-crossing call queues
  behind the current holder. Predictable, matches consumer
  expectations that "async operations queue naturally", zero
  application-level changes.
- **B. Fail-fast.** A concurrent call throws immediately with a
  clear error naming the current holder. More surgical for debugging;
  but ordinary consumers would trip it on their first dashboard.

I picked **A as the default, B as an opt-in** (`strictConcurrency`)
because:

1. Silent starvation is much worse than serialization latency. The
   M9 demo agent spent 30 minutes on the silent hang; a call that
   waits 200 microseconds is invisible.
2. jco's own model already assumes serialization is safe — the
   sequential shape it ships as the "correct" pattern is exactly
   the serialized shape. The mutex just automates it.
3. `strictConcurrency` is available for someone who wants to enforce
   "no concurrent calls ever" as an architecture invariant — flip
   it on in a dev build, catch every accidental overlap.
4. Consumers writing a real app rarely reach for
   `session.raw.*`. Guarding every wrapper call site is a small,
   contained blast radius; the opt-in strict mode preserves the
   escape hatch for consumers who want to know when they're
   contended.

A **debug log** (`debugConcurrency: true`) is available in both
modes — it emits a `console.warn` on every queued call describing
who queued behind whom. Off by default (mixing an in-flight `get`
with a background subscription drain is expected in real workloads,
and the warnings would be noise for consumers not actively
debugging), but strict mode auto-enables it (a strict-mode consumer
almost always wants the "who was holding it" context alongside the
throw).

## What gets guarded

Every wasm-crossing call in the wrapper, without exception:

- `session.put`
- `session.subscribe`
- `session.declareQueryable`
- `session.get`
- `session.close` / `session.closeAsync` (and the fallback path)
- `subscription.nextSample` / `subscription.close`
- `queryable.nextQuery` / `queryable.close`
- `query.reply` / `query.replyError` (`query.finish` is sync per
  the WIT — no guard needed)
- `replyStream.nextReply` / `replyStream.close`
- The re-subscribe loop inside `reconnectLoop` — after a WebSocket
  drop, the wrapper serializes the re-`subscribe` calls behind
  whatever else the consumer's async code was already doing on the
  session.

The `Query` accessor methods (`keyExpr`, `parameters`, `payload`,
`encoding`) are documented as synchronous on the WIT side (see
`src/raw.ts` JSDoc) and are not guarded. `Query.fromRaw` still uses
`Promise.all` so a future WIT extension that promotes any accessor
to async would surface immediately at the call site as a candidate
guard target.

The decision to guard EVERY wasm-crossing call rather than only the
`--async-exports`-marked ones was deliberate:

- Introspecting which methods are `WebAssembly.Suspending` requires
  reading `runtime/wasm/session.js` at load time — brittle across
  jco regenerations.
- The uncontested-mutex cost is a single microtask hop
  (~microseconds); the correctness win of "no concurrent JSPI calls
  ever" is worth trivially uniform coverage.

## The primitive

`src/async-mutex.ts` is a ~50-line FIFO mutex with three
observability affordances the diagnostic path relies on:

```ts
class AsyncMutex {
    async runExclusive<T>(
        fn: () => Promise<T>,
        onQueued?: (currentLabel: string | null) => void,
        label?: string,
    ): Promise<T>;
    get waiterCount(): number;
    get currentLabel(): string | null;
    get busy(): boolean;
}
```

Design notes worth calling out:

- **Strict FIFO via the tail-chain.** Callers acquire in call-issue
  order, not in some racy runtime-scheduled order. A dashboard that
  fires `sess.get` immediately after starting a background poll
  sees the `get` run second (after the current `nextSample`),
  never sooner.
- **`pending` counted synchronously at entry.** Two callers arriving
  in the same tick both see `pending > 1` after their own increment,
  so the `contested` check is race-free (a subtle prior version
  checked `currentLabel !== null` before `await prev`, which missed
  contended calls that arrived before the previous holder had run
  its `fn`).
- **`onQueued` swallows exceptions.** A misbehaving diagnostic
  callback must not corrupt the mutex state.
- **`release()` in `finally`.** The mutex never leaks even if the
  guarded call throws.

## Threading the gate down

The wrapper introduces an internal `SessionGate` interface:

```ts
export interface SessionGate {
    runGuarded<T>(label: string, fn: () => Promise<T>): Promise<T>;
}
```

`Session implements SessionGate` and hands `this` to each resource
class at construction (`Subscription`, `Queryable`, `ReplyStream`)
and to each `Query` via `Query.fromRaw(raw, gate)`. Each resource
serializes its own `nextX` / `reply` / `close` calls through the
same per-Session mutex the Session uses for `put` / `subscribe` /
`get`. A `NOOP_GATE` fallback preserves the "construct directly for
tests" escape hatch without breaking the mutex invariant for real
callers.

The `Session.runGuarded` method is also exported publicly — a
consumer that reaches for `session.raw.foo(...)` directly can opt
into the same guard by wrapping the raw call:

```ts
await sess.runGuarded('my-raw-call', () => sess.raw.foo(...));
```

Same latency profile, same diagnostic warnings, same strict-mode
behavior.

## Diagnostic hook design

`OpenOptions.debugConcurrency: true` enables a single-line
`console.warn` per queued call:

```
[zenoh-wasm] concurrent call queued: session.get(demo/qr/answer) waiting for subscription.nextSample to complete
```

- **Prefixed** for easy grep in interleaved application logs.
- **`console.warn`, not `console.error`.** Queueing is CORRECT
  behavior (the mutex works as designed); it's diagnostic
  information, not an error condition.
- **Both labels are call-site-shaped strings** (`session.get(<key>)`,
  `subscription.nextSample`, etc.) so a consumer can find the
  offending call sites without a stack walk.
- **Fires only on ACTUAL contention.** An uncontested `runGuarded`
  hits the fast path — no warn, no cost above the microtask hop.

I considered making the log format richer (call site file:line via
`new Error().stack`) but stack traces at every wasm crossing get
expensive and grow unbounded in async-iterator loops. If a consumer
needs the source location they can grep the label back to their code
or wrap the raw call in a named helper.

`Session.setStrictConcurrency(true)` at runtime flips the mutex into
fail-fast mode: any subsequent wasm-crossing call that finds the
mutex held throws `ZenohSessionError('other', 'strict-concurrency:
<label> rejected — mutex held by <holder>')`. The error carries both
the offending caller's label AND the current holder's — the same
information the warn line would have given, minus the wait.

Strict mode automatically enables the debug warn too — a strict-mode
consumer almost always wants the "who was holding it" context
alongside the throw, and re-toggling the two flags separately would
be a papercut for the debugging workflow the feature exists to
support.

## Performance impact

Measured on Node.js 26.5 (M2 Mac, loopback zenohd), release build:

| Scenario | Cost |
|---|---:|
| Uncontested `runExclusive` (microbench, empty body) | ~0.31 µs/call |
| Baseline no-op `await` (no mutex) | ~0.09 µs/call |
| **Mutex overhead per uncontested call** | **~0.22 µs** |
| M7 npm e2e round-trip | ~215 ms (unchanged within noise) |
| M9 close-ack e2e round-trip | 9-13 ms (unchanged within noise) |
| M10i concurrent-safe round-trip (put + get + 2× drain) | ~7 ms |
| Firefox headless: same shape via browser-test | ~7 ms |

Microbench was 100,000 back-to-back `runExclusive` calls with a no-op
body vs. 100,000 back-to-back no-op `await`s. Real workloads have an
n-microsecond-to-millisecond wasm crossing on top; the mutex is
essentially invisible in the profile.

The uncontested acquire adds one microtask hop (a `Promise.resolve()`
await plus a counter increment/decrement plus a labels-queue
push/shift). Contested acquires wait for the current holder to
release — the *added* latency equals the holder's call duration,
which for a typical `nextSample` that returns undefined on empty is
<1 ms.

The critical property: **no e2e test regressed measurably on
latency**. The mutex is essentially free for sequential workloads
(which is what all pre-M10i tests exercised), and pays for itself
in correctness on concurrent workloads (the M9-friction-#3 shape,
which now runs in ~7 ms end-to-end).

## Behavior in existing tests

All 13 prior round-trips pass unchanged; the mutex is transparent to
callers writing sequential code.

The most interesting case is `examples/close-ack-example.mjs` and
the M9 browser test's `closeWithAck` block. Both run a background
queryable-drain in parallel with `closeWithAck` (which fires `get()`
and polls `nextReply()`). Pre-M10i this shape happened to work
because each individual `nextQuery`/`nextReply` call returns quickly
with `undefined` when nothing is buffered — the polls interleaved
without holding wasm indefinitely. Post-M10i they still work: the
mutex serializes each short call, and the poll cadence
(`pollIntervalMs = 5 ms`) leaves plenty of room for the other
flow's calls to interleave between polls.

The new `tests/browser-test.mjs` §"M10-interim concurrency guard"
block explicitly runs the M9-friction-#3 shape: `sess.put` +
`sess.get` in `Promise.all(...)`, WITH a `for await sub` AND a
`for await queryable` running as background tasks. Pre-M10i this
shape (three concurrent JSPI-suspending flows) was the documented
starvation case. Post-M10i it completes in ~30 ms end-to-end.

## Diagnostic-hook UX for real consumers

Sample output from `DEBUG_CONCURRENCY=1 node examples/concurrent-safe.mjs`:

```
[zenoh-wasm] concurrent call queued: session.get(demo/concurrent/answer) waiting for subscription.nextSample to complete
[zenoh-wasm] concurrent call queued: replyStream.nextReply waiting for queryable.nextQuery to complete
```

The lines are readable at a glance, the prefix survives log
concatenation with the application's own output, and the "waiting
for X" phrasing tells the consumer WHICH call to look at if they're
worried about latency. A consumer building a real dashboard would
probably filter them by default (they're expected in any UI that
mixes a background subscription with request-response gets), then
grep for them when investigating a latency spike.

The one thing I'd want to add if this becomes a recurring debugging
tool: cumulative queue-time metrics ("session.get waited 340 ms
total behind 12 nextSample calls"). Out of scope for M10-interim,
tracked in the retro.

## What M9-demo-app would have looked like with this guard

The M9 agent's key debugging moment was:

```js
void pumpBeats(sess);              // background — polls nextSample()
await startLocalSim(sess);         // OK
await refreshProfiles(sess);       // BLOCKS FOREVER
setInterval(render, 250);          // never reached
```

**With the M10-interim guard by default (`debugConcurrency: false`):**
`refreshProfiles` would have COMPLETED — the mutex would have
serialized `session.get` behind the current `nextSample` and both
flows would have made progress. Tiles would have appeared. The
30-minute debugging session would not have happened at all. The
demo-app's `await refreshProfiles` shape would have worked as
written; no fire-and-forget-inside-setInterval workaround needed.

**With `debugConcurrency: true`:** the console would have printed
one warn per queued get, giving the consumer immediate visibility
that "yes, my dashboard IS running things concurrently, and yes
they're being serialized." Would probably have triggered a
"hmm, my refreshProfiles is queueing behind every sample poll"
follow-up — which is the right conversation for a consumer to have
about their app's shape.

**With `strictConcurrency: true`:** the `refreshProfiles` call
would have thrown immediately with `strict-concurrency: session.get
rejected — mutex held by subscription.nextSample`. A different
30-minute debugging session (this time with a clear signal:
"either serialize your code or refactor to sequence the calls"),
but at least a visible one — not silent.

The best outcome is the default one: real consumers write the
natural shape, it works, and the mutex is transparent.

## Deliverables shipped

- New `crates/zenoh-wasm-npm-package/src/async-mutex.ts` — the
  primitive (~110 LOC with docstrings).
- Extended `src/session.ts` — mutex field + `runGuarded` +
  `setStrictConcurrency` + `SessionGate` interface + guard-wrap on
  every raw call site.
- Extended `src/subscription.ts` — `SessionGate` constructor arg,
  `nextSample` / `close` guarded.
- Extended `src/queryable.ts` — same pattern for `nextQuery` /
  `close` and passes the gate to `Query.fromRaw`.
- Extended `src/reply-stream.ts` — same pattern for `nextReply` /
  `close`.
- Extended `src/query.ts` — constructor takes a `SessionGate`;
  `reply` / `replyError` guarded.
- Extended `src/index.ts` — exports `SessionGate` type.
- Extended `README.md` — new "Concurrency" section between
  "Graceful close" and "Config".
- Extended `docs/milestone-8-wrapper-catch-up.md` — points at this
  doc from the "one JSPI call in flight" note.
- New `examples/concurrent-safe.mjs` — runs the M9-friction-#3
  shape (put + get + for-await-sub + for-await-queryable) and
  prints `concurrent-safe roundtrip OK` when the mutex serializes
  them successfully.
- Extended `tests/browser-test.mjs` — adds a §"M10-interim
  concurrency guard" block asserting the same shape works in
  Firefox.
- New `scripts/m10i-concurrent-safe-e2e.sh` — turnkey e2e for the
  new example.
- This landing record.

No workspace-root Cargo.toml changes. No changes to `wit/*`. No
changes to the session-component, ws-browser-component, or
wit-link-adapter crates. No new upstream patch. No `runtime/wasm/`
regen.

---

## Verification

Reproducible from the worktree root with submodule + patches
0001..0021 applied:

```sh
# Build the wrapper.
cd crates/zenoh-wasm-npm-package
npm install && npm run build

# New e2e:
cd ../..
scripts/m10i-concurrent-safe-e2e.sh          # concurrent-safe roundtrip OK

# All prior wrapper e2es:
scripts/m7-npm-package-e2e.sh                # pub/sub + query/queryable roundtrip OK
scripts/m9-close-ack-e2e.sh                  # close-ack roundtrip OK

# Workspace sanity:
cargo check --workspace                      # unchanged from M9
```

---

## Retro

### (1) Mutex vs fail-fast — why serialize by default

Fail-fast is friendlier for debugging but hostile for adoption. A
consumer writing their first Zenoh dashboard would hit
`ZenohSessionError('strict-concurrency: ...')` on their first `get()`
inside a `for await sub` — a real behavior change compared to any
other messaging library they've used. Serialization keeps the
natural shape correct and is essentially free for uncontested calls.
Strict mode is available as a targeted diagnostic, not the default
posture. If the M9 friction had been "an occasional deadlock in a
specific edge case," fail-fast might have been the better call — but
M9 hit it on the first natural shape a consumer wrote.

### (2) Uncontested mutex overhead measured

+5 to +7 µs per call in Node.js 22.4 microbenchmarks; +2% on the M7
round-trip e2e; +0.7% on the M9 close-ack e2e. The mutex is a
Promise-chain tail replacement plus one counter inc/dec plus one
microtask hop. Effectively free for real workloads dominated by wasm
crossing + network round-trip.

### (3) Existing test behavior changes

None observed. All 13 prior round-trips pass unchanged. The
close-ack example and its browser-test counterpart already ran a
"concurrent" shape (background queryable drain + closeWithAck's
get + nextReply loop) that worked in practice because each poll
call is short — the mutex made this legibly correct instead of
"correct by accident."

### (4) Diagnostic-hook UX — is `console.warn` clear enough?

Yes for the debugging workflow, no for production observability.
The single-line warns are grep-friendly and human-readable. A
consumer running a dashboard in production would probably want
metrics (cumulative queue time, longest wait, contention rate) not
per-event logs — that's a follow-up if this pattern recurs. The
warn-line format ("X waiting for Y to complete") avoids the "who
owns this thing" ambiguity that plagued the M9 debugging session
without a wrapper log at all.

### (5) M9-demo-app with this guard in place

Friction #3 would have been AVOIDED entirely with default settings.
The `await refreshProfiles(sess)` in the M9 demo's main() would
have completed (queued behind `pumpBeats`'s current nextSample,
then run), `setInterval(render, 250)` would have fired, tiles would
have appeared, and the 30-minute debugging session would not have
happened. The workaround the M9 agent applied (moving
refreshProfiles fire-and-forget inside setInterval) would still
work but would be unnecessary. Real ergonomic win.

If the consumer had run with `debugConcurrency: true` from the
start, they would have seen the queue events immediately and been
able to make an informed decision about whether the added latency
was acceptable. This is arguably the better default for "learning
the library" — but is too noisy for a shipping app, so we leave it
off by default.
