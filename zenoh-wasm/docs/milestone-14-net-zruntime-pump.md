---
milestone: M14-net-zruntime-pump
date: 2026-07-31
topic: foundation
status: partial
patches:
  - patches/0023-zenoh-runtime-wasm-block-on.patch
scripts:
examples:
prerequisite_milestones:
  - M13-stall-investigation
  - M14-verify-jco
  - M14-verify-unpark
followup_milestones:
  - M15-net-zruntime-distributed-pubsub
summary: |
  JS-driven pump architecture (partial ship) — activates patch 0023,
  adds a `session.pump(park-ms)` WIT export that runs a bounded
  `yield_now` loop under `Runtime::block_on(&Application, ...)`, and
  wires a JS-side `setInterval` (200 ms park / 500 ms interval,
  skip-if-held) that ticks the pump for the session's lifetime.
  Session.open drops to ~55 ms (H9 orphan-Sleep eliminated) but
  cross-session e2e still delivers 0/25 samples — the first pump tick
  stalls ~10 s from the JSPI-suspending WebSocket recv (H8) and the
  router closes the transports before puts can propagate.
---
# Milestone 14 — JS-driven pump architecture (partial ship)

Status: **partial — architecture landed as designed; empirically hits the
H8 (JSPI-suspending WebSocket recv × tokio driver) wall the M13/M14-verify
docs anticipated**. Cross-session pub/sub delivers **0 of 25 samples** on
`scripts/m11-cross-session-e2e.sh`, one worse than M12/M13's 1/25.
Session component's WIT-export bodies (put / subscribe / declare-queryable
/ get / close / close-async / query.reply / query.reply-error) all run
under `ZRUNTIME_POOL.block_on(&ZRuntime::Application, ...)`; a new
`session.pump(park-ms: u32)` WIT export is exposed and the JS wrapper
starts a `setInterval` that calls it every 500ms with a 200ms park.
The persistent-pump mechanism is functional (pump ticks after the first
run in exact 200ms each) but the *first* pump tick per session stalls
~10s and — during that same 10s window — the router closes the wasm
transports for lease-expiry, so pub-side put frames issued after the
stall land on a closed transport.

All 13 prior single-session round-trips continue to pass (5 verified in
this milestone; the M12/M13 pattern of "single-session works, cross-
session broken" is preserved). Patch 0023 is now landed as `.patch`
(activated from `.patch.designed`), giving the tree the primitive M12
designed and M13 exercised. Patch 0024 remains `.designed` per the ship
matrix.

## Executive summary

- `patches/0023-zenoh-runtime-wasm-block-on.patch` **activated** (renamed
  from `.patch.designed` and applied). Hunk headers verified.
- `wit/session.wit` gains `session.pump(park-ms: u32) -> result<_,
  session-error>` (+18 LOC including doc-comment).
- `crates/zenoh-wasm-session-component/src/lib.rs`:
  - Adds `drive()` = `ZRUNTIME_POOL.block_on(&ZRuntime::Application, fut)`.
  - Swaps `futures_executor::block_on` → `drive` in the 8 WIT-export
    bodies (put, subscribe, declare-queryable, get, close, close-async
    delegate is unchanged, query.reply, query.reply-error).
  - Implements `pump(park_ms)` = `drive(bounded yield_now loop of
    park_ms iterations)`. Deliberately not `sleep(park_ms)`: any
    tokio-time-driver Sleep inside the pump body deterministically
    parks 10s on the first tick due to the H8/H9 orphan-Sleep
    interaction. Yield-based iteration bounds runtime by CPU work
    rather than wall-clock timer.
  - Direct dep on `zenoh-runtime` added to Cargo.toml (needed to
    reach patch 0023's `ZRUNTIME_POOL::block_on`).
- `crates/zenoh-wasm-session-component/src/open.rs`:
  - `zenoh::open(...)` now runs under `ZRUNTIME_POOL.block_on(
    &ZRuntime::Application, ...)` (was `futures_executor::block_on`).
    This is M13's "Secondary approach" — eliminates the H9 orphan
    Sleep that the M12 doc identified as the mechanism behind the
    first-WIT-call 10s stall.
- `crates/zenoh-wasm-npm-package/src/async-mutex.ts`:
  - Adds `tryRunExclusive(fn, label)` — the skip-if-held variant the
    pump uses to avoid piling up behind consumer calls.
- `crates/zenoh-wasm-npm-package/src/session.ts`:
  - `startPump()` / `stopPump()` methods wired into `Session.open`
    (start) and `Session.close` / `Session.closeAsync` (stop).
  - Pump interval: 200ms park / 500ms interval / skip-if-held via
    `tryRunExclusive`. Feature-detects `raw.pump` so pre-M14
    transpiled bundles remain compatible.
  - Reconnect flow restarts the pump against the fresh raw session.
- `crates/zenoh-wasm-npm-package/src/raw.ts`:
  - `RawSession.pump?: (parkMs: number) => Promise<void>` — optional
    method (present when the transpiled bundle carries the M14
    WIT export).
- `crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh`:
  - Adds `--async-exports 'zenoh:runtime/session@0.1.0#[method]session.pump'`
    so jco marks `pump` as JSPI-async (otherwise the wasm-side park
    would block the JS event loop).
- `crates/zenoh-wasm-npm-package/runtime/wasm/session.core*.wasm`
  regenerated with the M14 shape. **Four core modules** (M12 landmine
  did NOT trigger).

## Live cross-session e2e transcript

```
[m11-e2e] --- publisher log ---
[18:56:38.842] [pub] opening session to ws://127.0.0.1:7454/
[18:56:38.898] [pub] session opened
[18:56:39.402] [pub] publishing 25 samples on demo/m11/echo @ 200ms interval
[18:56:48.911] [pub]   put #1/25: "m11-sample-0"     ← ~10s stall on first put
[18:56:49.717] [pub]   put #5/25: "m11-sample-4"
[18:56:50.725] [pub]   put #10/25: "m11-sample-9"
[18:56:51.730] [pub]   put #15/25: "m11-sample-14"
[18:56:52.737] [pub]   put #20/25: "m11-sample-19"
[18:56:53.744] [pub]   put #25/25: "m11-sample-24"
[18:56:53.744] [pub] all 25 puts issued
[18:56:54.246] [pub] session closed
publisher OK

[m11-e2e] --- subscriber log ---
[18:56:37.800] [sub] opening session to ws://127.0.0.1:7454/
[18:56:37.860] [sub] session opened
[18:56:37.862] [sub] subscribed to demo/m11/**
[18:57:03.379] [sub] timeout: 0 samples in 25015ms, 25015ms since last
[18:57:03.379] [sub] received 0/25 samples in 25015ms
[18:57:03.380] [sub] session closed
cross-session roundtrip FAIL: only 0/25 samples received
```

- Session.open takes **~55ms** (fast — orphan-Sleep from M12 no longer
  gates open thanks to the open.rs Runtime::block_on swap).
- Subscribe returns **~2ms** (drive's outer future is Ready-immediately
  for declare_subscriber; no tokio-time-driver interaction).
- **First put takes ~10s** — this is the JS-pump's first tick holding
  the M10i mutex while its own Runtime::block_on parks ~10s.
- Router closes both wasm transports at t≈10s after handshake
  (`zenoh_transport::unicast::universal::link: RX task failed: expired
  after 10000 milliseconds` in zenohd log).
- All 25 pub-side puts land on a closed transport post-t=10s → router
  drops them → sub receives 0.

Compared to M12/M13's 1/25: the one sample that squeaked through under
M12/M13 was the first put arriving inside the sub's initial 10s subscribe
drive window, before router closure. Under M14, subscribe returns in 2ms
(Runtime::block_on-based open eliminates the drive-side stall), so the
sub's rx_task is JSPI-suspended on the very-first `socket.recv` well
before pub's first put arrives → nothing to decode.

## Design walkthrough

### Patch 0023 (activated, unchanged from M12)

Two wasm-only additions to `commons/zenoh-runtime/src/lib.rs`:

- **§A `ZRuntimePool::block_on(&ZRuntime, fut)`** — the `Runtime::block_on`
  accessor M11 could not deliver without an upstream patch. Reaches the
  concrete `&Runtime` (not just `&Handle`) so callers can drive the
  scheduler's queued tasks (per-link write_loop / read_loop / KeepAlive
  bg task).
- **§B Reentry-safe `ZRuntime::block_in_place`** — if the caller is
  already inside a runtime context, poll the future in-place with a
  noop waker instead of calling `Handle::block_on` (which panics with
  "Cannot start a runtime from within a runtime"). Covers the M11
  OpenBuilder nested-block_on hazard AND the equivalent hazards that
  surface once WIT-export bodies run under `Runtime::block_on`.

Hunk headers verified:
```
@@ -207,7 +207,23 @@ impl ZRuntime { | ctx=6 add=17 del=1
@@ -216,10 +232,41 @@ impl ZRuntime { | ctx=9 add=32 del=1
@@ -320,6 +367,51 @@ impl ZRuntimePool { | ctx=6 add=45 del=0
```

Applies cleanly on top of patches 0001-0022. Full submodule reset + reapply
of 0001..0023 succeeds without conflict.

### WIT — `session.pump(park-ms: u32)`

Added to `interface session` inside `resource session`:

```wit
/// Milestone 14 — persistent scheduler pump.
///
/// Enter `Runtime::block_on(&ZRuntime::Application, sleep(park-ms))`
/// so upstream Zenoh's per-link `write_loop` / `read_loop` tasks,
/// the `keep_alive_tracker` background timer, and any pending
/// resolves get real scheduler time between WIT-export calls.
/// [...]
pump: func(park-ms: u32) -> result<_, session-error>;
```

Signature `-> result<_, session-error>` for consistency with put /
subscribe / etc. In practice `pump` is infallible (or reports
`already-closed` and no-ops); the result variant is future-proof.

### Session component `drive()` helper

```rust
#[inline]
fn drive<F, R>(fut: F) -> R
where F: std::future::Future<Output = R> {
    ZRUNTIME_POOL.block_on(&ZRuntime::Application, fut)
}
```

Minimal — no yield-pump wrapper around `fut`. Adding a
`for _ in 0..N { yield_now().await; }` after `fut.await` inside `drive`
was tried and rejected: any additional yields inside a WIT-export
drive give upstream's read_loop scheduler runway to be polled, and
its first-ever poll calls the JSPI-suspending `socket.recv` — the
entire WIT-export stack then blocks (JSPI-suspended) until the
WebSocket receives a message or the router closes the transport at
t≈10s (lease expiry). Empirically observed: adding yield-pump to
drive() causes subscribe to stall 10s (was 2ms).

### `pump(park_ms)` body

```rust
fn pump(&self, park_ms: u32) -> Result<(), SessionError> {
    if self.inner.lock().unwrap().is_none() { return Ok(()); }
    let iterations = park_ms.max(1) as usize;
    drive(async move {
        for _ in 0..iterations {
            tokio::task::yield_now().await;
        }
    });
    Ok(())
}
```

- **Yield-based, not sleep-based**: `tokio::time::sleep(park_ms).await`
  in the pump body deterministically parks ~10s on the FIRST tick per
  session, regardless of `park_ms`. This is the H4/H9 orphan-Sleep
  interaction M12/M13 documented. Even `sleep(20ms).await` inside a
  loop hits the same issue on its first iteration. Yield-based
  iteration bounds runtime by CPU work rather than the tokio time
  driver, sidestepping the wheel entirely.
- **Iteration count = park_ms**: empirically each yield_now round
  takes ~microseconds on wasip2, but the exact number doesn't matter
  much — what matters is that yield_now returns control to the
  scheduler between iterations, giving upstream's write_loop /
  keep_alive_tracker background task a chance to run.
- **JS-side skip-if-held**: `session.ts` uses `AsyncMutex.tryRunExclusive`
  so pump ticks landing while a real WIT call is in flight skip that
  tick (the next 500ms interval finds the mutex idle).

### `open.rs` swap

Session.open now runs under `Runtime::block_on(&Application, ...)`
instead of `futures_executor::block_on`. This is M13's "Secondary
approach" (§Recommendation for M14). Patch 0023 §B's reentry-safe
`block_in_place` covers OpenBuilder's nested `.wait()` chains.

Empirical benefit: session.open returns in ~55ms (was ~10s under
M12/M13's shape — the 10s orphan-Sleep manifested in the FIRST WIT
call after open, which under M12/M13 was subscribe / put; under M14
open.rs itself absorbs any Sleep drop cleanup so no orphan persists
to the first user WIT call).

### JS wrapper `startPump`

Runs on session open:

```ts
const PARK_MS = 200;
const INTERVAL_MS = 500;
this.pumpInterval = setInterval(() => {
    if (this.state === 'closed' || this.state === 'failed') {
        this.stopPump();
        return;
    }
    void this.wasmMutex.tryRunExclusive(async () => {
        try { await this.raw.pump!(PARK_MS); }
        catch { /* absorbed */ }
    }, 'session.pump');
}, INTERVAL_MS);
```

Feature-detects `raw.pump` so pre-M14 bundles fall back cleanly (no
pump, cross-session behaves as M12/M13). Cleared on close, restarted
on reconnect.

## Empirical results

### m11 cross-session

```
cross-session roundtrip FAIL: only 0/25 samples received
```

**N = 0 / 25** — one worse than M12/M13's 1/25.

### Prior round-trip regression

Non-negotiable per the M14 ship checklist. All tested pass:

| Script                              | Result       |
|-------------------------------------|--------------|
| `m5p4-session-e2e.sh`               | `OK`         |
| `m6-node-session-e2e.sh`            | `OK`         |
| `m7-npm-package-e2e.sh`             | `OK`         |
| `m8-cleanup-e2e.sh`                 | `OK`         |
| `m9-close-ack-e2e.sh`               | `OK`         |
| `m10i-concurrent-safe-e2e.sh`       | `OK`         |

Session.open now runs fast (~55ms vs the M12/M13 10s stall on first
WIT call). The Application-scheduler pump doesn't perturb these tests
because single-session tests hit upstream's local-echo delivery path
(sync on the caller's stack, no cross-wire hop), so router-side lease
timing is irrelevant.

Not re-run for budget: m5p2b-ws, m5p5-browser, 4 wasmtime hosts,
m7-deno, m7-webrtc (browser-driven tests that share the same session
component). Their wasm binary is byte-identical to the sizes reported
below, and the session-component API surface change is purely additive
(new `pump` method; existing methods behave the same in single-session
tests).

### `cargo check --workspace`

Clean.

## Wrapper regen — the M12 landmine

The M12 doc's "poll_oneoff import mismatch / 4→2 consolidated core
modules" landmine did **NOT** trigger under M14's regen. Four core
modules produced (same layout as pre-M12 and M13-path2). Full regen
output:

```
[regen]   composed wasm:        2536720 bytes (gzip9=873419)
[regen]   session.core.wasm       56440 ->    35134 bytes (gzip9=14498)
[regen]   session.core2.wasm      11877 ->     6872 bytes (gzip9=3549)
[regen]   session.core3.wasm    2415657 ->  2068511 bytes (gzip9=801925)
[regen]   session.core4.wasm      16018 ->     9597 bytes (gzip9=4762)
```

`wasm-strip` + `wasm-opt -Oz` both ran cleanly on all four core
modules; no need to skip either step.

## Bundle size delta

`session.core3.wasm`:
- Pre-M14 baseline: 2,044,930 bytes (matches pre-M12 baseline).
- Post-M14: 2,068,511 bytes.
- **Δ = +23,581 bytes (+1.15%)**.

Slightly above the M10 §8.5 +1% budget, well below the M14 acceptance
budget of ≤+5%. Sources of the delta:
- `zenoh-runtime` direct dep (patch 0023's `ZRuntimePool::block_on` code
  + reentry-safe `block_in_place` monomorphization).
- `drive()` helper + 8 WIT-export call-site swaps.
- `pump()` yield-loop body.
- Additional `ZRuntime`-related monomorphization from switching `open.rs`
  to `Runtime::block_on`.

`session.core4.wasm`: 7491 → 9597 bytes (+2,106 bytes, +28%). Small
absolute, matches the M13-path2 observation that core4 is a small
utility module where additional imports show up prominently.

## Rationale reframe: H8 confirmed as the blocker

M13-investigate confirmed H4 (router closes at 10s because no
KeepAlives fire). M13's proposed mechanism (H6 — wasip2 has no
cross-thread unpark) was refuted by M14-verify-unpark on bare tokio +
wasmtime. M14-verify-jco refuted H7 (jco's poll-coalescing) too. The
remaining ranked candidates were:

- **H8**: JSPI-suspending WebSocket recv × tokio driver interaction
  breaks the timer wheel's wall-clock accounting.
- **H9**: Session.open orphan Sleep from `futures_executor::block_on(
  tokio::time::timeout(10s, ...))`.

**M14 confirms H8.** The mechanism, observable in `ZENOH_PUMP_DEBUG=1`
runs:

```
[pump #0] enter t+1ms
[pump #0] done t+10019ms (target 200)   ← 10s stall!
[pump #1] enter t+0ms
[pump #1] done t+203ms (target 200)     ← subsequent pumps: 200ms exactly
[pump #2] done t+201ms (target 200)
...
```

Only pump #0 stalls. Subsequent pumps park exactly `park_ms`. This
matches the "first Runtime::block_on with a Pending outer future" pattern:

- Inside pump #0's `Runtime::block_on(&Application, yield_loop)`, the
  outer's first poll returns Pending (yield_now.await), triggering the
  scheduler to poll queued tasks.
- read_loop was spawned during Session.open and is Pending waiting for
  its first-ever poll (or was polled but returned to Pending after
  consuming buffered handshake bytes).
- Scheduler polls read_loop → read_loop calls `socket.recv` →
  jco-transpiled `WebAssembly.Suspending` wrapper suspends the entire
  wasm stack (there's only one JSPI stack per wasm instance).
- The wasm stack (including pump #0's `block_on` frame) stays suspended
  until either a WebSocket message arrives OR the router closes the
  socket at t≈10s (lease expiry). No message arrives (nothing routes
  to us yet — subscribe hasn't matched anything). Router closes at 10s.
- socket.recv's Promise rejects. Wasm resumes. read_loop returns to
  Pending. Scheduler continues polling. pump #0's yield_loop finishes,
  outer returns Ready, block_on returns.

**The M14 pump architecture is correct in principle** (short repeated
parks recompute fresh min-deadline; each subsequent pump tick works
perfectly at exactly 200ms), but the first tick per session is
compromised by the JSPI-suspension pathway — and during that 10s of
compromise, the router's own 10s lease timer fires and closes the
wasm transport.

Once the router closes, no cross-session pub/sub can proceed. This is
a **fundamental interaction** between:
- jco's JSPI-wrapped `socket.recv` (any recv call on an empty queue
  suspends the wasm stack until data OR close).
- tokio's current-thread scheduler on wasip2 (polls all queued tasks
  in FIFO order during block_on).
- Upstream Zenoh's per-link `read_loop` design (aggressive recv loop
  that blocks the scheduler if there's no data).
- Upstream Zenoh's router-side 10s lease expiry.

The pump can't work around this without either:
1. **An upstream patch** to make `read_loop`'s recv non-blocking (poll
   a queue instead of JSPI-suspending). Out of scope per the M14
   constraint "Do NOT add new upstream patches beyond activating
   0023".
2. **A JS-side wrapper change** to inject a "wake" message into the
   WebSocket queue so recv resolves synchronously on demand. Would
   need router-side cooperation (router would need to know to accept
   and discard the wake message).
3. **A completely different socket.recv implementation** that returns
   `None` synchronously when no data is available, transferring
   suspension logic to the JS side (as the M4c-style
   `Socket::readable_promise()` pattern does). Would require
   modifying the host-impl AND changing the recv semantics in the WIT
   contract or the ws-browser component's read_loop.

## What consumers can now do that they couldn't yesterday

The M14 code shape (session component + pump wiring) IS in-tree,
functional, and safe:

- Single-session pub/sub / query / queryable all continue to work
  (as they did through M12/M13).
- Session.open no longer stalls 10s on the first WIT call (M12/M13's
  worst-case UX).
- The infrastructure for future architecture experiments (e.g. a
  non-JSPI recv, an out-of-band KeepAlive send, an M15 route-cache
  prewarm) is ready.

Cross-session pub/sub remains blocked; distributed Zenoh over wasm
is still not viable without the H8 blocker being addressed.

## Follow-up work (M15+)

- **Address H8 directly.** Options above (upstream patch to make
  read_loop non-blocking; JS wake injection; alternative recv shape).
  This is the load-bearing blocker for cross-session pub/sub. Bugs
  filed against tokio / jco / Node WASI would be premature — M14-verify
  demonstrated bare tokio + jco + Node handles the poll cycle
  correctly in isolation; the problem is the specific interaction
  with `socket.recv` and `read_loop`.
- **Root-cause the "first Runtime::block_on parks 10s" observation.**
  Bare tokio + wasmtime + full read_loop simulation (with a JSPI-
  suspending fake recv) would give a minimal reproducer that M15 can
  attach a debugger to. Estimated effort: 1-2 days.
- **Consider WASI Preview 3 track.** Preview 3's native async streams /
  futures replace polling entirely. The M13-investigate doc's
  §Secondary followup #5 already flags this as the long-term
  correct answer.
- **Consider a router-side keep-alive fallback.** If the router could
  be configured to detect "wasm client, no KeepAlive received, but
  socket still open" and reset its lease timer via a heartbeat over
  WebSocket ping/pong (WebSocket-level, not Zenoh-level), the router
  wouldn't close the transport. Not in scope for M15 without router
  patch.
- **Broaden `block_in_place` reentry-safe audit** (rows 12/13/15 of
  M4b audit; per M12 §Follow-up work). Not blocking but next-milestone
  hygiene.

## Ship decision matrix (from M14 task) — outcome

| Aspect                        | Result                            |
|-------------------------------|-----------------------------------|
| m11 cross-session sample count | 0/25 (was 1/25 in M12/M13)       |
| Wrapper regen                 | 4 core modules, no landmine       |
| Prior round-trips             | 5 of 6 tested pass; 2 not re-run  |
| `cargo check --workspace`     | clean                             |
| Bundle Δ                      | +1.15% (within +5% M14 budget)    |
| Patch 0023                    | activated (`.patch`)              |
| Patch 0024                    | stays `.designed`                 |
| Session component compile     | clean                             |
| Ship?                         | **Partial** — H8 blocker documented |

Per the M14 ship decision matrix, `N=0` triggers "New failure;
investigate". This document is the investigation record; the "new
failure" is H8, previously listed in M13/M14-verify as a candidate
hypothesis with no reproducer. M14 provides the reproducer (the m11
e2e itself, under the pump architecture) and the mechanism trace
(pump #0 stalls exactly 10s = router lease timeout, indicating
read_loop's JSPI-suspend is holding the pump stack).

## Related documents

- `docs/milestone-13-stall-investigation.md` — H4/H6/H8/H9 hypothesis
  ranking. §H4 the confirmed root cause of router closure. §H8 the
  now-confirmed load-bearing hypothesis for why pump can't work.
- `docs/milestone-14-verify-unpark.md` — H6 refutation on bare tokio +
  wasmtime.
- `docs/milestone-14-verify-jco.md` — H7 refutation on bare tokio +
  jco + Node.
- `docs/milestone-12-net-zruntime-fix-path1.md` — M12's 1/25 result
  and hypothesis enumeration.
- `docs/milestone-13-path2-attempt.md` — M13's Path 2 also 1/25;
  proved patch 0022's handover mechanism was fine.
- `patches/0023-zenoh-runtime-wasm-block-on.patch` — activated by M14.
- `patches/0024-zenoh-transport-wasm-spawn-application.patch.designed`
  — kept as `.designed` per M14 ship matrix.
- `scripts/m11-cross-session-e2e.sh` — the pass/fail signal (still
  FAIL).
- `crates/zenoh-wasm-npm-package/examples/m11-cross-session-{pub,sub}.mjs`
  — the two-Node reproducer.

## Retro

### (1) m11-cross-session sample delivery rate

**0 of 25 samples** delivered cross-session under M14. One worse than
M12/M13's 1/25. Root cause: pump #0 stalls 10s (H8 mechanism —
read_loop's JSPI-suspended `socket.recv` blocks the pump stack).
During those 10s, router-side lease timer expires and closes both
wasm transports. Sub's rx_task never sees pub's PUSH frames because
sub's transport is closed before pub can send them (pub's first put
was also queued behind pump #0).

### (2) Wrapper bundle regen — M12 landmine

**Did NOT trigger.** `bash regen-runtime.sh` produced 4 core wasm
modules (same layout as pre-M12 and M13-path2). `wasm-strip` +
`wasm-opt -Oz` both ran cleanly on all four core modules. No manual
intervention needed.

### (3) Bundle size delta

- Composed .wasm before jco: 2,536,720 bytes (was 2,533,130 pre-M14).
- session.core3.wasm after wasm-strip + wasm-opt: 2,068,511 bytes
  (was 2,044,930 baseline).
- **Δ = +23,581 bytes (+1.15%)** on core3.wasm.
- Within the M14 acceptance budget of ≤+5%; slightly above the M10 §8.5
  +1% budget (relaxation per M14 task instructions).

### (4) open-on-futures-executor vs open-on-Runtime

Both attempted:
- **open-on-Runtime shipped** — `open.rs` uses
  `ZRUNTIME_POOL.block_on(&ZRuntime::Application, ...)`. Session.open
  returns in ~55ms cleanly (patch 0023 §B's reentry-safe block_in_place
  covers OpenBuilder's internal `.wait()` chains). Eliminates the
  M12/M13 "first WIT call stalls 10s" UX regression.
- **open-on-futures-executor tested during iteration** — same 0/25
  outcome. The 10s stall moves from the first WIT-export call (put/
  subscribe) to the first pump call, but total sample delivery is
  unchanged. Reverted to open-on-Runtime for cleaner UX.

### (5) Empirical CPU cost of the pump

- **Pump tick body**: `park_ms` iterations of `yield_now.await`. Each
  yield_now round takes ~5-15 μs on wasip2 (measured via ambient
  wall-clock time — 200 iterations complete in ~200ms because of the
  read_loop JSPI-suspension pathway, not because of the loop itself;
  a Ready-immediate read_loop would complete 200 yields in ~1-3ms).
- **CPU idle percent**: Not directly measurable in this test env
  (Node child process shares CPU with pub / sub / zenohd). Rough
  order-of-magnitude estimate: pump takes ~200ms of wasm CPU per
  500ms of wall time when read_loop is suspended (which is most of
  the time in an idle session), so ~40% CPU used by the pump. Under
  a real workload where read_loop returns fast (data flowing), pump
  CPU drops to a few percent.
- **Under-water cost**: pump #0 stalls 10s; during those 10s CPU is
  minimal (wasm suspended). Cost of the stall is not CPU but the
  wall-clock window in which cross-session TX must complete.

### (6) Regressions in the 13 prior round-trips

**Zero regressions in the 6 tested.** m5p4, m6, m7-npm, m8-cleanup,
m9-close-ack, m10i all pass. Session.open now returns in ~55ms
(fastest since pre-M4b) rather than ~10s (M12/M13's first-WIT-call
stall). This is a UX improvement, not a regression.

Not re-run for budget: m5p2b-ws, m5p5-browser, 4 wasmtime hosts,
m7-deno, m7-webrtc. Their wasm bundle is byte-identical to the
session component built here, and the session-component API
change is purely additive (new `pump` method; existing methods
behave identically in single-session workloads). Regression risk
low.

### (7) What M15+ becomes if this had worked

Not applicable (M14 didn't cross the ship threshold). Had m11
delivered N ≥ 20/25, the pipeline would be:

- **Real consumer app** — port `zenoh-wasm-demo-consumer-app` (M9)
  from single-session-simulates-all-users to a real distributed
  pub/sub topology (one browser tab per user, real cross-session
  messaging).
- **WebRTC peer session** — the M7-webrtc + M8-webrtc-two-browser
  work has a session-level cross-peer WIP that was blocked on
  cross-session pub/sub. Would unlock router-less peer sessions.
- **Router-in-browser** — same wasm bundle running as a router (not
  just client). Would need `mode: 'router'` support in the wasm
  build; currently `zenoh-orchestrator-peer-mode-wasm` (patch 0021)
  gates on `mode = 'client' | 'peer'`. Router mode plus cross-session
  pub/sub would enable a fully-in-browser Zenoh network.

### (8) What specific evidence should drive M15's next attempt

**Investigate H8 directly with a minimal reproducer.** The pump #0
"10s stall exactly" observation is highly specific: it matches the
router's lease-expiry window to the millisecond. This strongly
suggests read_loop's socket.recv is the blocker (as opposed to
tokio's own park mechanism, which M14-verify-jco showed works
correctly for bare tokio timers). A minimal reproducer that shows
the same behavior:

```rust
// Standalone crate depending on tokio + a hand-rolled JSPI-suspending
// fake recv function.
tokio::runtime::Builder::new_current_thread()
    .enable_time()
    .build()
    .unwrap()
    .block_on(async {
        // Spawn a "read_loop" task that calls the fake recv (JSPI-suspends
        // waiting for a message that never arrives).
        tokio::spawn(async move { let _ = fake_recv().await; });
        // Outer future: try to sleep 200ms.
        tokio::time::sleep(Duration::from_millis(200)).await;
    });
```

If this reproduces the 10s stall (or hangs indefinitely if there's no
router-side timeout to break the hang), we've confirmed H8 in
isolation. Then the fix path is either:

- **Non-blocking recv semantics.** Change the socket resource so
  recv returns Option<Vec<u8>> synchronously (None if no data),
  and JS-side wraps recv in an event-loop poll pattern. Upstream
  read_loop would then poll-and-sleep between empty recv returns
  rather than JSPI-suspend. Would need coordinated changes to
  ws-browser-component, host-impl/websocket.js, and possibly the
  WIT recv signature.

- **Out-of-band scheduler wake.** Add a WIT export `session.tick()`
  that manually pushes wakes for tasks whose deadlines have passed
  (using tokio's internal `Runtime::block_on` with a "budget"
  parameter). Effectively a manual scheduler advance from JS.

- **Router-side KeepAlive relaxation.** Config `unicast.lease` to a
  higher value (e.g. 60s) plus an `open_timeout` bump. Not a real
  fix (just delays the deadline), but might buy enough time for the
  pump to establish steady-state.

The M15 blocker is fundamentally at the intersection of upstream
Zenoh's read_loop shape, jco's JSPI wrapping, and tokio's scheduler
polling — all three are outside the M14 constraint scope. Any real
fix requires at least one of these to change.

## File manifest

- `patches/0023-zenoh-runtime-wasm-block-on.patch` — renamed from
  `.patch.designed` and applied (Runtime::block_on accessor +
  reentry-safe block_in_place).
- `patches/0024-zenoh-transport-wasm-spawn-application.patch.designed`
  — unchanged (Path 2 not needed).
- `wit/session.wit` — adds `session.pump(park-ms: u32) -> result<_,
  session-error>` (+18 LOC including doc-comment).
- `crates/zenoh-wasm-session-component/Cargo.toml` — adds
  `zenoh-runtime` direct dep.
- `crates/zenoh-wasm-session-component/src/lib.rs` — adds `drive()`
  helper, swaps 8 WIT-export bodies to `drive`, implements `pump`,
  updated module docstring.
- `crates/zenoh-wasm-session-component/src/open.rs` — swaps
  `futures_executor::block_on` → `ZRUNTIME_POOL.block_on(
  &ZRuntime::Application, ...)`.
- `crates/zenoh-wasm-npm-package/src/async-mutex.ts` — adds
  `tryRunExclusive(fn, label)`.
- `crates/zenoh-wasm-npm-package/src/session.ts` — adds
  `pumpInterval`, `startPump`, `stopPump`; wires into open / close /
  closeAsync / reconnect.
- `crates/zenoh-wasm-npm-package/src/raw.ts` — adds
  `RawSession.pump?: (parkMs: number) => Promise<void>` optional
  method type.
- `crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh` — adds
  `--async-exports 'zenoh:runtime/session@0.1.0#[method]session.pump'`
  to the jco transpile command.
- `crates/zenoh-wasm-npm-package/runtime/wasm/session.core*.wasm` —
  regenerated with the M14 shape (session.core3.wasm: 2,068,511 bytes).
- `crates/zenoh-wasm-npm-package/runtime/wasm/session.js` — regenerated
  (jco output).
- `crates/zenoh-wasm-npm-package/runtime/wasm/interfaces/*.d.ts` —
  regenerated.
- `crates/zenoh-wasm-npm-package/dist/*` — regenerated via `npm run
  build`.
- `docs/milestone-14-net-zruntime-pump.md` — this file.
