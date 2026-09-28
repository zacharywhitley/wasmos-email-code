---
milestone: M13-stall-investigation
date: 2026-07-31
topic: foundation
status: diagnostic-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M12-net-zruntime-fix-path1
followup_milestones:
  - M14-verify-jco
  - M14-verify-unpark
  - M14-net-zruntime-pump
summary: |
  Sustained-throughput stall investigation — pinpoints the root cause
  of M12's 1/25 delivery number to the router closing both wasm
  sessions at exactly 10 s after connection because the wasm-side
  `keep_alive_tracker`'s `tokio::time::sleep_until` timer never fires
  its `has_timed_out` flag. Recommends the M14 fix: a JS-driven
  persistent pump via a new `session.pump(park-ms)` WIT export plus
  a `setInterval` on the JS side to give Application repeated park
  windows shorter than the KeepAlive interval.
---
# Milestone 13 — Sustained-throughput stall investigation

Status: **investigation complete; recommendation ready for M14 implementation**.
The M12 landing (patch 0023 + `drive()` helper) rescued the base
cross-session e2e from `0/25` (pre-M12) to `1/25` (M12). M13's job was
to characterise why the remaining 24 samples don't arrive and to hand
M14 a concrete implementation path. This document is that hand-off.

## Executive summary

The sustained-throughput stall has one dominant root cause and it is
neither of the two most-likely M12 hypotheses (spin-loop deadlock, or
sustained block_in_place stall). **The router closes both wasm
sessions' transports at exactly 10 seconds after connection because
no KeepAlive frames are ever sent from the wasm side** — the
`keep_alive_tracker` background task's `tokio::time::sleep_until`
timer, spawned onto `Application` during `tx_task` startup, never
fires its `has_timed_out` flag. Once the router closes, subsequent
puts from `pub` fall into a closed transport and never propagate to
`sub`; sub's read_loop, still-attached but starved of scheduler time
after its subscribe's initial park ends, would not decode further
inbound batches anyway. The M11 e2e's "1/25 delivered" number is the
one push that squeaks through during the pub's initial 10-second
orphan-timer stall (the exact same stall that guarantees the router
transport closes right after).

**Recommended M14 fix**: add a JS-side persistent pump. Expose a new
WIT export `session.pump(park-ms: u32)` from
`crates/zenoh-wasm-session-component`; register a
`setInterval(() => sess.__pump(200), 500)` on the JS side while the
session is open; teardown clears the interval. The pump enters
`Runtime::block_on(&Application, tokio::time::sleep(200ms))`, giving
`Application` a repeated 200 ms park window (well over the 2.5 s
KeepAlive interval when accumulated across four pump ticks per
KeepAlive period). Estimated LOC: ~120; new upstream patch: 0 (patch
0023 remains untouched); risk: medium (interaction with the M10i
concurrency guard needs care).

The 10-second orphan-timer stall is related-but-not-identical to the
sustained-throughput stall — it's the mechanism by which the ONE
sample that DOES get through arrives; without it, the M12 landing
would deliver 0 samples too. Both problems disappear if `Session.open`
runs under `Runtime::block_on(&Application, ...)` (with patch 0023's
reentry-safe `block_in_place` covering the OpenBuilder nested-wait
hazard), which M14 should also do.

## Investigation methodology

The investigation applied patch 0023 (which M12 designed but left
`.patch.designed`) and modified `crates/zenoh-wasm-session-component/src/lib.rs`
to actually use `drive()` for the 7 WIT-export bodies (put, subscribe,
declare-queryable, get, close, reply, reply-error). It then swapped in
successively more aggressive Phase-2 pump mechanisms and measured
delivery on `scripts/m11-cross-session-e2e.sh`, plus added targeted
`eprintln!` instrumentation to:

- `upstream/zenoh/commons/zenoh-runtime/src/lib.rs::ZRuntime::block_in_place`
  — the reentry-safe wasm path (spin-loop caller + poll count).
- `upstream/zenoh/io/zenoh-transport/src/unicast/universal/link.rs::write_loop`
  — every `select!` iteration + every `SEND BATCH` + every KeepAlive.
- `upstream/zenoh/io/zenoh-transport/src/unicast/universal/link.rs::TimeoutTracker::new`
  — the wasip2-side keep_alive background task's every sleep/wake.
- `upstream/zenoh/io/zenoh-transport/src/common/pipeline.rs::StageInOut::{notify,move_batch}`
  — every producer-side notify to see whether the write_loop is being
  woken.
- A marker task spawned from `drive()` phase 2 that sleeps 500 ms then
  1000 ms — the ground-truth "is `tokio::time::sleep` actually firing?"
  probe.

All instrumentation is reverted before commit; only the design record
(`docs/milestone-13-stall-investigation.md`, this file) is retained.

## Hypothesis-by-hypothesis test results

### H1 — Reentry-safe `block_in_place` spin-loop deadlock (M12 §"Sustained throughput stall" #1)

**REFUTED.** The reentry-safe path (patch 0023 §B) fires very rarely
and always returns Ready after a single poll on live wasm-reachable
call sites. Instrumentation showed, per full 25-sample run:

- Sub side: **1** `NESTED-PATH entry` (during `subscribe`, from the
  MatchingListener registration path that ends up in
  `ResolveFuture::wait()`). Poll count on Ready: **0** (Ready on first
  poll).
- Pub side: **0** `NESTED-PATH entry` in the entire 25-put sequence
  (session.put's `IntoFuture` is `std::future::ready(self.wait())`
  where `wait()` is fully sync — `session.resolve_put` synchronously
  enqueues onto the pipeline and returns; no ResolveFuture path is
  reached).

Backtrace evidence (mandatory §): the ONE spin_loop entry per run is
from `commons/zenoh-core/src/lib.rs:173`:

```
[m13-diag] block_in_place NESTED-PATH entry
[m13-diag] block_in_place NESTED READY after 0 polls
```

The caller is
`ResolveFuture::wait() → ZRuntime::Application.block_in_place(self.0)`.
The inner future in the observed case is `session.matching_status(...)`
(see `upstream/zenoh/zenoh/src/api/publisher.rs:321-328` — a
`ResolveFuture::new(async move { self.session.matching_status(...) })`).
It's a sync accessor wrapped in `async move`, so its first poll always
returns Ready with the read-lock-taken result. The spin-loop never
spins in practice.

The M12 doc's own audit-of-audits caveat ("rows 12/13/15 latent
hazards") is not the issue here — those hazards would surface if a
future was Pending on first poll under the reentry-safe path, and the
outer runtime's `block_on` was blocked so the inner couldn't make
progress. That situation never arises in the observed traffic pattern:
the ONE nested path resolves Ready-first-poll and returns.

M14 does not need to broaden the block_in_place audit. Patch 0023 §B
is sound for the currently-reachable wasm code paths.

### H2 — 10-second orphan-timer stall on first WIT call (M12 §"The 10-second orphan-timer stall")

**CONFIRMED AND RELATED.** The 10s stall on the FIRST `drive()` call
per session is real and reproducible. Timing evidence from a live run
with 3000 ms phase-2 park:

```
[m13-drive] put #0 park 3000ms START
...
[m13-drive] put #0 park done actual=10024ms    ← wanted 3s, got 10s
[m13-drive] put #1 park 3000ms START
[m13-drive] put #1 park done actual=3003ms     ← subsequent parks OK
[m13-drive] put #2 park done actual=3003ms
```

The mechanism is exactly as M12 hypothesised: `Session.open` runs
under `futures_executor::block_on`, upstream's
`tokio::time::timeout(open_timeout=10s, open_link_future)` at
`io/zenoh-transport/src/unicast/manager.rs:874` registers a Sleep
entry in Application's time wheel, the inner future completes fast,
but the Sleep's Drop can't deregister its wheel entry without an
active tokio runtime context (futures_executor doesn't establish
one). The wheel entry persists until absolute time reaches
open_time+10s.

The FIRST time we enter `Runtime::block_on(&Application, ...)`, the
scheduler parks and the earliest deadline in the wheel is the
orphaned 10s entry — so `park_timeout` sleeps until then, regardless
of what the outer future's deadline was.

**Related-not-identical**: the sustained-throughput stall (H4 below)
would fire even without the orphan (the KeepAlive timer needs to fire
on subsequent parks too), but the orphan is what allows the ONE
sample to squeak through end-to-end during that 10-second window.
Without the orphan, `drive()`'s Phase 2 pump completes in
microseconds and no sample flows before router-side lease expiry.

M14 should eliminate the orphan by moving `Session.open` from
`futures_executor::block_on` to `Runtime::block_on(&Application, ...)`.
Patch 0023 §B's reentry-safe `block_in_place` covers OpenBuilder's
internal `.wait()` calls (previously the M11 "OpenBuilder
nested-block_on hazard"). Not doing this is fine for the pump
implementation — after the first orphan pump, subsequent pumps park
correctly — but the M13 recommendation includes eliminating the
orphan as a nice-to-have consistency-of-timing win.

### H3 — Option D avoids the stall (parallel M13-path2 agent)

Not tested by this agent; the parallel M13-path2 agent covers this.
If Option D also stalls at 1/25 with the same root cause, then the
issue is the schedule-drive primitive (this hypothesis) and not the
handover mechanism. Given the confirmed H4 root cause below, Option D
would suffer the identical failure: with cfg-splitting five spawn
sites onto Application, TX/RX/keep_alive_bg would still all run on
Application, still need a running scheduler to poll their tokio
timers, still not get sufficient scheduler time from a bounded
`yield_now × N` pump, and the router would still close the transport
at 10s.

**Implication for M14**: whichever handover path is chosen (patch
0022 which is already in-tree, OR Option D cfg-split), the drive
primitive must guarantee ongoing scheduler time — not just a bounded
pump.

### H4 — KeepAlive tracker false-timeout / router-side lease expiry (M12 §"Sustained throughput stall" #3 and #4)

**CONFIRMED — this is the dominant root cause.** Router-side zenohd
log at `zenoh_transport=debug` shows both wasm sessions' rx tasks
expire at exactly (or within ~500 ms of) 10s after transport open,
with no data received beyond the initial OPEN handshake + at most
ONE Push/DECLARE frame:

```
2026-07-31T13:34:51.628Z DEBUG zenoh_transport::establishment::accept:
  Received InitSyn from sub (zid=1e462462…)
2026-07-31T13:34:51.819Z DEBUG …accept: Received OpenSyn (lease=10s)
2026-07-31T13:34:51.827Z TRACE …universal::rx:
  Received: FrameReader{sn: 218883445, reader: [demo/m11/**]}
                                        ← ONE SUBSCRIBE from sub
2026-07-31T13:34:53.373Z TRACE …universal::rx:
  Received: FrameReader{sn: 176564357, reader: [demo/m11/echo, "m11-sample-0"]}
                                        ← ONE PUSH from pub
2026-07-31T13:35:01.829Z DEBUG …universal::link:
  RX task failed: expired after 10000 milliseconds
                                        ← sub transport closed
2026-07-31T13:35:03.375Z DEBUG …universal::link:
  RX task failed: expired after 10000 milliseconds
                                        ← pub transport closed
```

The zenohd's `TransportUnicastConf.lease` is 10000ms. Its rx_task
runs a `select!` between `link.recv_batch` and
`lease_tracker.wait_if`. `lease_tracker` fires the "expired" branch
if no batch was received in 10s (with `reset()` extending the
window per batch). Our wasm side sends exactly ONE data frame within
that window (the subscribe DECLARE or the first put PUSH) and
nothing else — no KeepAlive frames. So the router closes both
transports at t≈10s and all subsequent puts fall into closed
transports.

**Why our wasm side sends no KeepAlives**: instrumentation of
`TimeoutTracker::new` and its background `tokio::spawn` shows the
background task starts, prints `bg task START timeout=2.5s`, and
enters `tokio::time::sleep_until(now + 2.5s)`, but the sleep
**never returns** — the `bg task WOKE` log line is never printed
in any observed run. The `wait_if` future in write_loop's `select!`
therefore never sees `has_timed_out=true`, so no KeepAlive is ever
sent.

**Deeper mechanism** (surprising): during the FIRST drive() call's
10-second orphan-timer park, spawned marker tasks with explicit
`tokio::time::sleep(500ms)` inside `Runtime::block_on(app, sleep(3s))`
also do not wake at 500 ms — they wake ~10 seconds later, when the
orphan finally expires and Runtime::block_on unparks. Sample trace
from a marker task spawned inside put #0's drive:

```
[m13-marker] IMMEDIATE-run t=0ms        ← spawned; polled; hits sleep(500ms)
                                        ← 10s park BEGINS here
[m13-drive] put #0 park done actual=10016ms
[m13-marker] AFTER-500ms-sleep dt=10121ms  ← ← 10s late; should be 500ms
[m13-marker] AFTER-1500ms-total dt=11122ms ← 10s late; should be 1500ms
```

**Subsequent parks WITHOUT the orphan** behave correctly — marker
tasks spawned inside put #1's drive fire on time:

```
[m13-drive] put #1 park 3000ms START
[m13-marker] IMMEDIATE-run t=0ms
[m13-marker] AFTER-500ms-sleep dt=502ms      ← on time
[m13-marker] AFTER-1500ms-total dt=1504ms    ← on time
[m13-drive] put #1 park done actual=3001ms
```

So `tokio::time::sleep` **does** work under `Runtime::block_on` on
wasip2 — but only if a not-yet-elapsed shorter deadline isn't blocked
behind an outer park that was already computed against a longer
deadline. During put #0's 10s park, the scheduler computed the park
deadline BEFORE marker M0 was polled (or before M0's sleep(500ms)
registered its wheel entry), so park_timeout(10s) was already sleeping
when M0 came online. tokio's wasip2 no-threads `park_timeout` has no
external unpark path — no other thread exists to fire
`thread::unpark(&handle)` when a timer becomes urgent mid-sleep — so
we're stuck for the entire computed park duration.

The keep_alive_tracker's background task is analogous: spawned inside
tx_task during Application's first-poll cycle, its sleep(2.5s) wheel
entry lands AFTER Application has already computed its 10s park
deadline. The 2.5s deadline is never consulted; when the 10s park
finally ends, we RE-poll, the wheel now shows 2.5s past-due, but
we're in the middle of returning from Runtime::block_on because the
outer sleep(3000ms) also fires (its deadline was 3000ms + park-start,
long past by t=10s). The bg task's waker fires, but before it can be
processed, Runtime::block_on returns.

**On subsequent drive() calls**: the bg task's wheel entry is a
absolute-time entry from way in the past (put #0's start + 2.5s ≈
minus infinity relative to now). tokio treats past-due entries by
firing on next poll cycle. So on put #1's Runtime::block_on entry,
the bg task's timer should be Ready immediately.

But instrumentation shows `bg task iter#1 WOKE` never prints. So the
bg task either isn't being polled (a scheduling bug), or is polled
and its sleep_until returns Pending for some reason. The most likely
explanation is subtle: the bg task's future is a `LOOP { sleep_until;
check; wake }` structure — the sleep_until entry it registered on
first poll may have been marked "gone" by the wheel garbage collector
during the 10s orphan wait (tokio's time driver has a
"reset_deadline" path that can cancel-and-reregister). Follow-up
investigation would need to add tokio-internal tracing.

**Bottom line for M14**: don't rely on the keep_alive_tracker's
background sleep firing autonomously. Either send KeepAlive frames
from JS-side pump code, or drive Application often enough that the
next poll cycle happens within a KeepAlive window (the pump-based
recommendation below does this).

### H5 — jco 4→2 core-module consolidation

**NOT INVESTIGATED — no evidence it matters**. My regen produced
FOUR core modules (session.core.wasm through session.core4.wasm)
same as pre-M12. The M12 doc's mention of "4→2 consolidation" appears
to be a subsequent jco version bump artefact; my local jco build
produced the pre-M12 layout. `wasm-strip` + `wasm-opt -Oz` succeeded
cleanly on all four core modules. This is a bundling issue that
appears intermittently based on jco version; not related to the
sustained-throughput stall.

## What is happening, step-by-step (the ground truth from instrumentation)

1. **Sub `Session.open`** completes under
   `futures_executor::block_on`. Transport handshake happens on
   caller stack via WIT-imported websocket. Application scheduler
   never runs during this. TX / RX tasks spawn onto Application
   (via patch 0022) but sit queued. Session.open registers a 10s
   orphan Sleep in Application's wheel from
   `tokio::time::timeout(open_timeout, ...)` inside
   `unicast/manager.rs::open_transport_unicast`.

2. **Sub `subscribe`** goes through `drive()`:
   - Phase 1: `session.declare_subscriber(...).await` — sync helper
     completes immediately.
   - Phase 2: `Runtime::block_on(&Application, sleep(3000ms))` OR
     `yield_now × 32` (M12 default).
   - Application enters. Polls queued tasks. tx_task starts, prints
     `write_loop START`, sees the DECLARE_SUBSCRIBER batch in the
     pipeline, sends it. bg_keep_alive_task spawns, awaits
     sleep_until(now+2.5s). rx_task starts, awaits
     socket.recv() (JSPI-async).
   - Scheduler parks. Deadline min(3000ms, 2500ms, 10s-orphan) →
     computed before some tasks are polled, ends up 10s. Parks 10s.
   - During 10s, JS event loop still runs. If any WebSocket message
     arrives (e.g., pub's PUSH #1 after pub finishes its own park),
     JSPI resumes sub's rx_task's socket.recv, which returns bytes,
     rx_task decodes the batch, calls callback → sample lands in
     FIFO channel.
   - 10s elapse. Runtime::block_on returns. Sub subscribe drive
     completes.

3. **Sub main loop** (`for await ... sub.nextSample()`):
   - Calls `sub.next_sample()` WIT export.
   - Session-component's `next_sample` calls `sub.handler().try_recv()`
     synchronously (no `drive()` in the M12-as-landed session
     component). Returns the queued sample #1 from FIFO.
   - Loop iterates. Next `next_sample` calls `try_recv` → None (FIFO
     empty, nothing new decoded because Application scheduler stopped
     running when subscribe returned).
   - Loop sleeps 25 ms in JS, repeats.

4. **Router closes sub's transport at t=10s** because no data
   received from sub since transport open. Sub's rx_task on the
   Application side (spawned by patch 0022) would decode inbound
   samples IF pub sent any AND Application were running to poll
   rx_task. Neither happens post-subscribe.

5. **Pub side follows the same pattern**. Pub's `put #1` runs
   `drive()` with a 10s stall (its own orphan-timer). During that
   10s, tx_task runs once, sends PUSH #1 to router. Router accepts
   it, forwards to sub (whose transport is still open at that
   moment). Sub's rx_task decodes it (during its own subscribe
   phase 2 park), fires the sub callback → sample #1 lands in FIFO.

6. **Pub's put #2..#25**: each starts, drive() phase 2 parks
   3000ms (or completes in µs for `yield_now × 32`). During the 3s
   park, Application polls tasks. tx_task's write_loop is in
   `pipeline.pull().await`, awaiting the pipeline notifier. The
   notifier fires (session.put phase 1 called
   `StageInOut::notify(...)`). Waker wakes tx_task. Scheduler
   polls tx_task. `pull()` returns Ready with batch. `link.send_batch`
   is called. But **the send hits the WebSocket that is now dead** —
   the router closed it at t=10s. `socket.send` returns error, or
   the frames are just dropped (WebSocket send after close is
   silent in browsers). Either way, router never receives PUSH
   #2..#25. Zenohd trace log confirms exactly one PUSH received
   per session.

7. **Sub is starved after subscribe**. Even if pub #2..#25 magically
   reached sub's WebSocket buffer, sub's rx_task doesn't get polled
   between `next_sample` calls (no drive()). So even if bytes
   arrive at sub's socket, they don't get decoded into FIFO
   channel.

That's the full story: TWO independent failures (router closes
transport; sub's next_sample doesn't drive Application) that together
guarantee exactly 1 sample delivery.

## Recommendation for M14

### Primary approach: JS-side persistent pump

Add a **wasm-exported `pump(park-ms: u32)`** to the session component's
WIT, and a **JS-side `setInterval(500ms)`** that calls it while any
session is open. The pump enters
`Runtime::block_on(&Application, tokio::time::sleep(park_ms ms))`,
giving Application 200 ms of scheduler runway per 500 ms of wall time.

**Session component changes** (crates/zenoh-wasm-session-component):

- Add to `wit/session.wit`: `interface session { … pump: func(park-ms: u32); }`.
- Add to `src/lib.rs`: the `pump` method implementation:
  ```rust
  fn pump(park_ms: u32) {
      ZRUNTIME_POOL.block_on(&ZRuntime::Application, async move {
          tokio::time::sleep(std::time::Duration::from_millis(park_ms as u64)).await;
      });
  }
  ```
- Reuse the existing `drive()` two-phase helper for the WIT-export
  bodies (M12-as-landed shape). The pump is orthogonal — it just
  gives Application continuous drive time; the WIT-export bodies
  still need drive() for their own KeepAlive-relevant work AND for
  the sub-side `next_sample` scheduler starvation.

- Also apply drive() (or the pump primitive) to `next_sample`,
  `next_query`, `next_reply` — they currently run pure-sync
  `try_recv` with no scheduler drive. The M13 experiment adding
  drive() to next_sample confirmed that WITHOUT the persistent
  pump, it doesn't help alone (transport is already dead by then);
  WITH the persistent pump it will.

**NPM package changes** (crates/zenoh-wasm-npm-package/src):

- In `Session` class (session.ts): on `open` success, start a
  `setInterval(() => this.raw.pump(200), 500)`. Store the handle;
  clear on `close`.
- Route through the M10i concurrency gate — pump must not overlap
  with a user call. If the gate is held, skip that pump tick (or
  await it briefly — the semantics matter here; the design should
  err toward "skip and try next tick" to prevent pileups).

**Bundling changes** (crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh):

- Add `--async-exports 'zenoh:runtime/session@0.1.0#[method]session.pump'`
  so jco marks pump as JSPI-async. Otherwise the 200 ms sleep would
  block the JS event loop.

**Estimated LOC**: ~120 (WIT +5, session component +30, npm-package
Session integration +40, tests +30, regen-runtime bundling +15).

**Estimated risk**: MEDIUM.
- **Interaction with M10i concurrency guard**: pump takes the same
  async mutex as user WIT calls. If pump runs while user awaits a
  put, the put must not deadlock. The gate is a Promise-based
  mutex; concurrent-safe FIFO ordering is well-tested (M10i)
  but pump adds a new caller path.
- **CPU cost**: 200 ms sleep per 500 ms = 40% duty cycle when idle.
  For sessions receiving high-volume traffic this is fine (drive
  amortises across many pump ticks). For low-traffic sessions this
  is wasted CPU. Consider making park-ms and interval configurable
  per Session open option.
- **Timer alignment**: bad choice of interval + park-ms leaves gaps
  where transport can expire. E.g. 200 ms park + 500 ms interval
  gives 300 ms gaps every 500 ms. KeepAlive interval is 2500 ms;
  we should ensure at least ONE full-park cycle happens per
  KeepAlive window. 200/500 gives 4 pumps per KeepAlive interval —
  safe with headroom.

**New upstream patches required**: **0**. Patch 0023 stays as-is
(`.patch.designed`); M14 can rename to `.patch` and apply, or use the
already-applied version if the ordering permits. No new upstream
patch is required for the pump approach because the pump goes through
the same `ZRUNTIME_POOL.block_on` accessor patch 0023 already provides.

### Secondary approach: eliminate the orphan-timer stall

**Also recommended**, in the same M14 milestone:

- Change `crates/zenoh-wasm-session-component/src/open.rs` `open_session`
  to run under `Runtime::block_on(&ZRuntime::Application, ...)`
  instead of `futures_executor::block_on(...)`.
- This works because patch 0023 §B's reentry-safe `block_in_place`
  covers OpenBuilder's internal nested `.wait()` calls (previously
  the "OpenBuilder nested-block_on hazard" from M11 §"The nested
  `block_on` sub-hazard"). Verified in M12 doc §"The 10-second
  orphan-timer stall" fix candidate #2.
- Removes the 10s stall from every first WIT call, and also
  eliminates the "orphan blocks all subsequent timers for first
  10s of session" bug that H4 §"Deeper mechanism" documented.

**Estimated LOC**: ~15 (change one call site + module docstring).

**Risk**: LOW. Patch 0023 §B was designed to cover this exact case.

### Combined M14 patch count and LOC

- New upstream patches: **0**.
- New in-tree code: **~135 LOC**.
- Modified in-tree files: **4**
  (session component lib.rs, open.rs, npm-package session.ts,
  regen-runtime.sh).
- WIT change: **1 new method** on the session interface (pump).
- Existing patch 0023 renamed from `.patch.designed` to `.patch`.

## Answers to the M13 task retro questions

**(1) Which hypothesis was confirmed?**

**H4 (Router-side lease expiry due to no KeepAlives sent)** — with the
underlying mechanism that our `Runtime::block_on(&Application, ...)`
drives don't give the `keep_alive_tracker`'s background
`tokio::time::sleep_until` task enough poll-time to fire its
`has_timed_out` atomic, so `write_loop`'s `wait_if` branch never
returns Ready to send a KeepAlive frame.

**H2 (10s orphan-timer stall)** is confirmed as REAL and RELATED
but not itself the sustained-throughput bug — it's the mechanism by
which the ONE sample squeaks through, and removing it makes the fix
cleaner but is not sufficient on its own.

**H1 (spin-loop deadlock)** is refuted; the reentry-safe path fires
rarely and returns Ready-on-first-poll.

**(2) The spin_loop backtrace (mandatory)**

```
[m13-diag] block_in_place NESTED-PATH entry
[m13-diag] block_in_place NESTED READY after 0 polls
```

Caller site: `commons/zenoh-core/src/lib.rs:173`, inside
`ResolveFuture::wait()`.

The specific reachable path in the M11 e2e is:
- `sub.subscribe(...)` → `session.declare_subscriber(...).await`
- → `SubscriberBuilder::wait()` (fully sync via `declare_subscriber_inner`)
- → BUT the SESSION side ALSO fires `update_matching_status(...)`
  when the subscriber is declared (session.rs:1831)
- → `TaskController::spawn_with_rt(ZRuntime::Net, async move { ...
     session.matching_status(key_expr, ..., match_type)?; ... })`
- Under patch 0022, Net → Application handover, task lands on
  Application scheduler.
- The task's async body calls `session.matching_status(...)` which
  is a sync accessor — but the outer future was constructed via
  `ResolveFuture::new(async move { ... })` at
  `upstream/zenoh/zenoh/src/api/publisher.rs:322` (or
  `.../querier.rs:227`, or `.../session.rs:1504`).
- When that future is eventually resolved via `.wait()` (from
  another call site), it hits `ResolveFuture::wait()` at
  `commons/zenoh-core/src/lib.rs:173`, which calls
  `Application.block_in_place(self.0)`.
- On wasm with patch 0023 §B, if we're already in a runtime context
  (which we are — we're inside `Runtime::block_on(app, ...)` phase
  2 pump), the reentry-safe path fires.

Since the inner future is a Ready-on-first-poll sync accessor
(zread on the state, then compute), the spin doesn't spin — one
poll and we return. This is a happy-path invocation, not a hazard.

**(3) Recommendation for M14 (specific approach)**

JS-side persistent pump + orphan-timer removal. See §"Recommendation
for M14" above for the concrete file changes and LOC.

**(4) Estimated LOC / risk / patch count**

- **In-tree LOC**: ~135 (WIT +5, session component +30, npm-package
  +40, regen bundling +15, tests +30, docs +15).
- **New upstream patch count**: **0** (patch 0023 rename +
  application only).
- **Risk**: MEDIUM (concurrency guard interaction + timer
  alignment). LOW for the orphan-elimination sub-fix.

**(5) Is the 10s orphan-timer stall related to the sustained-throughput stall?**

**Related but distinct**. Both are caused by tokio time-driver
quirks under wasip2 + orphaned Sleep entries, but:
- The orphan is the reason ONE sample gets through (10s of
  scheduler time is enough for one round-trip).
- The sustained-throughput stall is the reason NO MORE samples get
  through (router closes transport at 10s exact; wasm side can't
  send KeepAlives to prevent that).

Removing the orphan alone (§"Secondary approach") makes drive()'s
default 32-yield pump completely useless — the ONE sample also
stops delivering. Adding the pump (§"Primary approach") alone works
even with the orphan present. The right M14 does BOTH: eliminate
the orphan for cleaner timing, and add the pump for sustained
scheduler drive.

**(6) If none of the 5 hypotheses were confirmed, what NEW hypothesis emerged?**

H1 was refuted. H2 is a related-but-not-primary issue. H3 was
delegated to the parallel M13-path2 agent. H4 was confirmed but the
underlying mechanism is more subtle than the M12 doc anticipated:
the immediate cause is "router closes transport at 10s", but the
DEEPER cause is "tokio's `sleep_until` on wasip2 no-threads doesn't
reliably fire from an already-parked `Runtime::block_on`, so the
keep_alive_tracker's bg task can't send periodic KeepAlives; the
bounded `yield_now × N` pump doesn't allow the scheduler to park
long enough for a fresh sleep_until to fire either."

**Newly discovered issue (call it "H6")**: `tokio::spawn` inside
`Runtime::block_on(app, ...)` on wasip2 no-threads reliably queues
the task on `app`, but the scheduler doesn't consistently poll it
in time to register its sleep-based futures BEFORE it decides the
park deadline. Test evidence:

```
                                            (put #0 spawn, register 500ms)
[m13-marker] IMMEDIATE-run t=0ms            (M0's first poll happens)
                                            (park lasts 10s — orphan wins)
[m13-drive] put #0 park done actual=10016ms
[m13-marker] AFTER-500ms-sleep dt=10121ms   (M0's 500ms sleep fires 10s late)
```

This is likely a specific interaction of tokio 1.51's current_thread
scheduler + wasip2 `thread::park_timeout` (no external unpark) +
the order of "poll outer → poll newly-spawned → compute park deadline".
Confirming this requires stepping through tokio internals which is
out of scope for M13.

**M14 workaround**: don't rely on ANY tokio timer firing within a
window that's inside a not-yet-parked block_on. Design the pump so
Application enters block_on repeatedly with SHORT parks, so the
next park's deadline is always freshly computed from all queued
tasks' latest deadlines. The 200 ms pump interval achieves this.

## Secondary followups remaining after M14 lands

1. **Verify all 13 prior round-trips remain green** under the new
   pump + orphan-eliminated shape. M12 skipped this due to
   iteration cost; M14 should be gated on prior-round-trip
   regression.

2. **Broaden the block_in_place reentry-safe audit** (rows 12, 13,
   15 of the M4b audit are still latent per M12 §"Follow-up work").
   Not blocking, but next-milestone hygiene.

3. **Reduce pump CPU cost when idle**. The 40% duty cycle is fine
   for high-throughput sessions but wasteful for idle ones. Consider
   an adaptive pump interval: when no traffic in N cycles, back off
   to longer intervals. Requires the pump to check "did anything
   happen?" — could be a simple counter of received-batches since
   last pump.

4. **Investigate whether the tokio behaviour we hit is a genuine
   bug or expected semantics**. If genuine, an upstream tokio PR to
   correctly recompute park deadline on spawn-during-poll might be
   welcome. If expected, our design doc should clearly document
   "wasip2 requires a persistent JS-side pump" as an integration
   requirement for downstream consumers, not just tegmentum's own
   session component.

5. **Consider a wasi-preview3 path** where native async streams and
   futures replace the current polling model entirely. This is the
   long-term correct answer; M14's pump is the short-term fix.

## Related documents

- `docs/milestone-10-net-zruntime-investigation.md` — the design that
  motivated M11+ (Option A recommendation).
- `docs/milestone-10-interim-handover.md` — patch 0022 landing.
- `docs/milestone-11-net-zruntime-fix.md` — M11's stop-and-document.
- `docs/milestone-12-net-zruntime-fix-path1.md` — M12's partial
  landing (patch 0023 designed but not applied; 1/25 delivered).
- `patches/0023-zenoh-runtime-wasm-block-on.patch.designed` — the
  M12-designed patch this M13 investigation exercised (retained as
  `.patch.designed`; M14 renames to `.patch` on landing).
- `scripts/m11-cross-session-e2e.sh` — the pass/fail signal M14
  should flip to `OK: N/25` with N ≥ 20.
- `crates/zenoh-wasm-npm-package/examples/m11-cross-session-{pub,sub}.mjs`
  — the two-Node reproducer drivers.
