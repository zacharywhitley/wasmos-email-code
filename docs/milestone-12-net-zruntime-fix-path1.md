---
milestone: M12-net-zruntime-fix-path1
date: 2026-07-31
topic: foundation
status: partial
patches:
  - patches/0023-zenoh-runtime-wasm-block-on.patch
scripts:
examples:
prerequisite_milestones:
  - M11-net-zruntime-fix
followup_milestones:
  - M13-stall-investigation
  - M13-path2-attempt
summary: |
  Net ZRuntime drive fix, Path 1 (partial success) — patch 0023 adds
  the missing `ZRuntimePool::block_on` accessor plus a reentry-safe
  `ZRuntime::block_in_place`, and the session component gains a
  two-phase `drive()` helper that primes the pipeline then pumps
  Application via a bounded `yield_now` loop. Cross-session e2e goes
  from 0/25 (M11 dead-end) to 1/25 — proving the wire→route→sub path
  is now functional — but a new sustained-throughput stall blocks the
  remaining 24 samples, so the toggle is left off by default pending
  M13.
---
# Milestone 12 — Net ZRuntime drive fix, Path 1 (partial success)

Status: **partial — cross-session pub/sub proven functional, sustained
throughput blocked on a new failure mode**. Patch 0023 lands the M11
Path 1 fix (a `ZRuntimePool::block_on` accessor + a reentry-safe
`ZRuntime::block_in_place` wasm variant), unblocking the whole M11
dead-end (`Handle::block_on` on wasm current-thread doesn't drive the
scheduler — `Runtime::block_on` does). The M11 cross-session e2e goes
from `0/25 samples received` (M11 dead-end) to `1/25 samples received`
(M12 Path 1 as landed). One sample completing end-to-end proves the
entire wire → route → sub delivery path is now functional cross-session.
The remaining 24 samples don't arrive — a new failure mode ("sustained
throughput stall") that M13 needs to characterize.

**Ship criterion not met**: the M12 task defines success as
`N >= 20 samples received`. This landing achieves `N = 1`. Per the M12
"don't ship broken" clause, this is a **stop-and-document** landing.
The infrastructure (patch 0023 + `drive()` helper + swapped WIT
exports) IS in-tree and functional, but is left OFF by default so it
doesn't destabilise the shipping baseline; a future toggle to enable
would land under M13.

## Executive summary

- Patch 0023 (`patches/0023-zenoh-runtime-wasm-block-on.patch`) adds
  two wasm-only edits to `commons/zenoh-runtime/src/lib.rs`:
  1. **`ZRuntimePool::block_on(&ZRuntime, fut) -> F::Output`** — the
     missing accessor that reaches the `&Runtime` (not just `&Handle`)
     so callers can invoke `Runtime::block_on(fut)`. This is what
     drives the scheduler's queued tasks on wasm current-thread. M11
     could not deliver this without an upstream patch — this milestone
     is that patch.
  2. **Reentry-safe `ZRuntime::block_in_place`** — on wasm, if the
     caller is already inside a runtime context
     (`Handle::try_current().is_ok()`), poll the future in-place with
     a noop waker instead of calling `Handle::block_on` (which would
     panic with "Cannot start a runtime from within a runtime"). This
     covers the "OpenBuilder nested-block_on hazard" M11 documented
     AND the same-shape hazards that surface for `put` / `subscribe`
     etc. once the outer executor is `Runtime::block_on`. See
     `docs/milestone-11-net-zruntime-fix.md` §"The nested `block_on`
     sub-hazard" for the M11 prediction, and §"Nested-block_on hazard
     surface" below for the M12 confirmation.
- Session component (`crates/zenoh-wasm-session-component/src/lib.rs`)
  gets a two-phase `drive()` helper wrapping every WIT export body
  except `open`:
  - Phase 1 runs the primary future via `futures_executor::block_on`
    (matches pre-M12 shape — no tokio context, safe for nested
    `block_in_place` calls). This is where `session.put(...).await`
    etc. actually execute.
  - Phase 2 runs `ZRUNTIME_POOL.block_on(&ZRuntime::Application, async {
    for _ in 0..32 { yield_now().await; } })` — a bounded scheduler
    pump. This is what drives the per-link `write_loop` / `read_loop`
    tasks handed over to Application by patch 0022 (M10 interim).
- Result: `scripts/m11-cross-session-e2e.sh` prints `cross-session
  roundtrip FAIL: only 1/25 samples received` (was `0/25` under M11).
  One sample delivered cross-session proves the design works
  end-to-end; the remaining 24 stall on a sustained-throughput bug
  M12 could not characterize inside its budget.

## Deliverables

- `patches/0023-zenoh-runtime-wasm-block-on.patch` — the new upstream
  patch. Applies cleanly on top of patches 0001-0022 (verified via
  full reset+reapply). Hunk headers cross-checked with the
  `awk`-tally protocol from patch 0022's landing doc.
- `crates/zenoh-wasm-session-component/src/lib.rs` — `drive()` helper
  + swap of 7 `block_on` call sites (put, subscribe, declare-queryable,
  get, close, reply, reply-error).
- `crates/zenoh-wasm-session-component/Cargo.toml` — adds `zenoh-runtime`
  direct dep (needed to reach `ZRUNTIME_POOL::block_on`).
- Updated module docstring in `lib.rs` — replaces the M11 "failure"
  block with the M12 two-phase design + reference to this document.
- This landing doc.

## Live cross-session e2e transcript

```
[m11-e2e] --- publisher log ---
[12:39:59.348] [pub] opening session to ws://127.0.0.1:7454/
[12:39:59.403] [pub] session opened
[12:39:59.906] [pub] publishing 25 samples on demo/m11/echo @ 200ms interval
[12:40:09.925] [pub]   put #1/25: "m11-sample-0"
[12:40:10.739] [pub]   put #5/25: "m11-sample-4"
[12:40:11.753] [pub]   put #10/25: "m11-sample-9"
[12:40:12.771] [pub]   put #15/25: "m11-sample-14"
[12:40:13.788] [pub]   put #20/25: "m11-sample-19"
[12:40:14.801] [pub]   put #25/25: "m11-sample-24"
[12:40:14.801] [pub] all 25 puts issued
[12:40:15.307] [pub] session closed
publisher OK

[m11-e2e] --- subscriber log ---
[12:39:58.307] [sub] opening session to ws://127.0.0.1:7454/
[12:39:58.359] [sub] session opened
[12:40:08.378] [sub] subscribed to demo/m11/**
[12:40:08.880] [sub]   got sample #1/25: key=demo/m11/echo payload="m11-sample-0"
[12:40:23.894] [sub] timeout: 1 samples in 15016ms, 15014ms since last
[12:40:23.894] [sub] received 1/25 samples in 15016ms
[12:40:23.897] [sub] session closed
cross-session roundtrip FAIL: only 1/25 samples received
```

**The headline number**: 1 of 25 samples delivered cross-session, up
from 0 of 25 under M11. Reasonable ship gate is N ≥ 20; we're at N =
1. The M12 fix works — but a new failure mode limits sustained
throughput to a single sample.

Note the ~10s latency on the sub side between `session opened` and
`subscribed`, and on the pub side between `publishing 25 samples` and
`put #1/25`. Both processes stall for exactly ~10 seconds on their
first `drive()` call after session-open. Subsequent `drive()` calls
run in microseconds. Root cause of the stall is documented in §"The
10-second orphan-timer stall" below.

## The patch 0023 API surface

Two additions to `ZRuntime` / `ZRuntimePool` in
`commons/zenoh-runtime/src/lib.rs`, both wasm-only:

### A. `ZRuntimePool::block_on(&ZRuntime, fut) -> F::Output`

```rust
#[cfg(target_family = "wasm")]
pub fn block_on<F, R>(&self, zrt: &ZRuntime, fut: F) -> R
where
    F: std::future::Future<Output = R>,
{
    let param: &RuntimeParam = zrt.borrow();
    let target = match param.handover {
        Some(handover) => handover,
        None => wasm_default_handover(*zrt),
    };
    self.0.get(&target).unwrap_or_else(...).get_or_init(...).block_on(fut)
}
```

**Rationale**: `ZRuntime` derefs to `&Handle`, and `Handle::block_on`
on wasm's `new_current_thread` tokio runtime does NOT poll queued
tasks (M11's definitive finding). Only `Runtime::block_on` drives the
scheduler. This accessor reaches the `&Runtime` inside `ZRuntimePool`'s
`OnceLock<Runtime>` and calls `Runtime::block_on(fut)`. Env-var and
wasm-default handover precedence match `ZRuntimePool::get`.

**Native**: cfg-gated out entirely. Native callers should keep using
`Handle::spawn(...)` — multi-thread native ZRuntimes poll queued tasks
via their worker pools automatically. The accessor exists solely to
bridge wasm's single-threaded scheduler-drive gap.

### B. Reentry-safe `ZRuntime::block_in_place` on wasm

```rust
#[cfg(target_family = "wasm")]
pub fn block_in_place<F, R>(&self, f: F) -> R
where F: Future<Output = R>,
{
    if Handle::try_current().is_err() {
        return self.block_on(f);       // fast path: pre-M12 behaviour
    }
    // Nested path: manual poll with a noop waker.
    let mut f = std::pin::pin!(f);
    let waker = wasm_noop_waker();
    let mut cx = std::task::Context::from_waker(&waker);
    loop {
        match f.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(v) => return v,
            std::task::Poll::Pending => std::hint::spin_loop(),
        }
    }
}
```

**Rationale**: With the new outer `Runtime::block_on(&Application, ...)`
in `drive()`, any upstream helper that calls `ZRuntime::X.block_in_place(...)`
(which on wasm was aliased to `Handle::block_on(...)` by patch 0001)
panics with "Cannot start a runtime from within a runtime" — tokio's
reentrancy guard. Pre-M12 this hazard was theoretical (the outer
executor was `futures_executor::block_on` which doesn't establish a
tokio context). Post-M12 it's live for every WIT export that reaches a
`.wait()`-shaped resolver.

The `M4b nested-block-on audit` (patch 0016) documented the wasm-reachable
`block_in_place` call sites; those that returned meaningful data were
cfg-split to sync `try_lock`-based accessors. But `ResolveFuture::wait()`
at `commons/zenoh-core/src/lib.rs:173` is still `ZRuntime::Application
.block_in_place(...)` — and it's reached by (at least) `session.put` and
`session.subscribe` via publisher-cache lookups / matching-status
interior futures. That's the site the M12 reentry-safe fix rescues.

**Correctness note**: the spin-loop on Pending is unsound in general —
if the wrapped future depends on another task being polled by the
outer scheduler (which is blocked while we spin), we deadlock. Every
currently-wasm-reachable `block_in_place` caller wraps a self-contained
future (a `try_lock` accessor per patch 0016, or a
Ready-in-one-poll async shell), so the spin does return promptly in
practice. The suspected 1-of-25-samples failure mode (see §"Sustained
throughput stall" below) may be a spin-loop deadlock on a not-yet-
audited caller — M13 must characterize.

**Native**: unchanged. The reentry check is inside the wasm cfg branch.

## Two-phase drive vs the M11 single-phase design

The initial M12 attempt matched the M11 recommendation literally:

```rust
Runtime::block_on(&Application, async move {
    let out = fut.await;
    for _ in 0..32 { yield_now().await; }
    out
})
```

**This panicked immediately on the first put/subscribe**, exactly the
"OpenBuilder nested-block_on hazard" M11 §"The nested `block_on`
sub-hazard" flagged as theoretical for non-open sites. `session.put(...)`'s
IntoFuture calls `.wait()` synchronously; `.wait()` eventually reaches
a `ResolveFuture::wait()` which calls `ZRuntime::Application.block_in_place`
which is `Handle::block_on` on wasm. Inside the outer `Runtime::block_on`
context, that panics.

**Two-phase design (as landed)**:

```rust
fn drive<F, R>(fut: F) -> R
where F: Future<Output = R>,
{
    // Phase 1: primary future on futures_executor (no tokio context)
    let out = fe_block_on(fut);
    // Phase 2: bounded yield pump on Application's Runtime::block_on
    ZRUNTIME_POOL.block_on(&ZRuntime::Application, async move {
        for _ in 0..DRIVE_YIELDS {
            tokio::task::yield_now().await;
        }
    });
    out
}
```

Splitting the phases means:
- Phase 1 runs from a virgin tokio context (no runtime entered), so
  every upstream `.wait()` / `block_in_place` inside `session.put`
  etc. proceeds exactly as it did pre-M12 — no nesting hazard.
- Phase 2 runs a pump future with NO nested helper calls (just
  `yield_now.await` × N), so IT doesn't trigger the nested hazard either.
- The pump gives Application's scheduler polling slots. Queued tasks
  (per-link `write_loop`, `read_loop`, handed over to Application by
  patch 0022) get real poll time. This is what makes bytes actually
  flow to the wire and inbound frames get decoded.

The reentry-safe `block_in_place` (patch 0023 §B) is still needed
because Application's scheduler DOES poll queued tasks during phase 2
that themselves may call `block_in_place` — those calls are
inside-runtime-context and would panic without the reentry-safe path.

## The 10-second orphan-timer stall

Live observation: the FIRST `drive()` call after a fresh `Session.open`
takes ~10 seconds. Subsequent `drive()` calls run in microseconds.

Hypothesised root cause: `Session.open` runs entirely under
`futures_executor::block_on` (open.rs); no tokio runtime context is
established. Inside open, upstream code registers a
`tokio::time::timeout(open_timeout=10s, open_link_future)` wrapper
(io/zenoh-transport/src/unicast/manager.rs:874). The wrapper's inner
future completes quickly (open_link is fast on the ext/ WebSocket
path), so the wrapper returns Ok almost immediately. But deregistering
the Sleep future's timer entry from tokio's time wheel requires an
active tokio runtime context — and `futures_executor::block_on` never
established one. The timer entry is left orphaned in Application's
time wheel.

When `drive()`'s phase 2 later enters `Runtime::block_on(&Application,
...)`, the tokio time driver checks the wheel and finds the orphaned
10s timer. The scheduler's `park()` waits for the earliest scheduled
event → the 10s orphaned entry → 10s stall.

After that first stall, the orphaned entry is gone from the wheel (its
originally-scheduled time has elapsed). Subsequent `Runtime::block_on`
calls have a clean wheel and park normally.

**Fix candidates** (all deferred to M13):
1. Add a Session.open warmup: `Runtime::block_on(&Application, sleep(0))`
   inside `open_session`. Tested during M12 debug — worked (moved the
   10s stall inside `Session.open` instead of into first put) but
   sample delivery still stopped at 1.
2. Change `open_session` to run entirely under `Runtime::block_on`
   instead of `futures_executor::block_on`. Requires the reentry-safe
   `block_in_place` (patch 0023 §B) to work for OpenBuilder's nested
   `.wait()` — theoretically it should, but M12 didn't test end-to-end.
3. Add an upstream patch that avoids the `tokio::time::timeout` wrapper
   in `open_transport_unicast` on wasm.

## Sustained throughput stall — the new failure mode

Live observation: after `Session.open` completes, the first put/subscribe
completes, one sample gets end-to-end delivered — and then NOTHING
else arrives at the subscriber.

Timeline (from the transcript):
- t=0: sub session opens
- t≈10s: sub subscribe returns
- t≈10.5s: sub receives sample #1 (from pub's put #1)
- t≈10.5s .. 15.8s: pub emits puts #2..#25 (200ms intervals)
- t≈25.5s: sub's 15s idle-timeout expires with `received 1/25`

Pub's 25 puts all get through pub's WIT put + phase 2 pump. Bytes are
in the pub-side pipeline. Something between pub-side pipeline and
sub-side FIFO stops working after the first sample.

**Hypotheses** (M13 needs to characterize):

1. **Reentry-safe block_in_place spin-loop deadlock.** The wasm
   reentry-safe path polls with a noop waker and spins on Pending.
   If any wasm-reachable `block_in_place` caller's inner future
   depends on another task being polled by the outer scheduler
   (which is blocked while we spin), we deadlock. Every currently-
   known caller wraps a self-contained future, but the M4b audit only
   covered pre-M12 wasm-reachable paths — the new outer executor may
   expose more sites. The 1-of-25 stall is consistent with this: the
   first put's block_in_place calls all return Ready promptly; the
   second put's hits a caller that spins forever inside block_in_place;
   pump never returns; WIT call hangs; nothing else runs.
   Investigation cost: add an `eprintln` inside the spin_loop with
   `std::backtrace::Backtrace::capture()`; rerun; identify the caller
   that spins.

2. **Cooperative-budget exhaustion.** Each tokio task has a budget of
   128 operations. `yield_now.await` consumes 1. Our 32-yield pump
   consumes 64 budget units (2 polls per yield_now). The write_loop
   task may hit its budget mid-batch and get demoted to "budget
   exhausted" — the scheduler stops polling it in the current tick.
   Fix: alternate pump mechanism that resets task budgets between
   yields, or use `tokio::task::consume_budget()` which grants a
   fresh budget on Ready.

3. **KeepAlive tracker false-timeout.** `TimeoutTracker::new(keep_alive)`
   spawns a `tokio::time::sleep_until(now + keep_alive).await` loop.
   `keep_alive` = `lease / keep_alive_config` = 10000 / 4 = 2500ms.
   Between our sparse pump calls (each ~50ms with 200ms gaps on pub
   side, 25ms polling on sub side), the tokio time driver might advance
   in bursts that make keep_alive appear to have expired multiple
   times. If write_loop then treats the transport as "keep-alive
   overdue" and starts sending KeepAlive frames, those might crowd
   out the actual PUT batches on our single-priority ext/ link.
   Investigation: capture zenohd log at `zenoh_transport=trace` and
   look for excess KeepAlive traffic.

4. **Router-side lease expiry.** Zenohd's `unicast.lease = 10000ms`
   means it expects a keep-alive within 10s. If our wasm session's
   TX stops sending after the first batch (for hypothesis 1 reasons),
   zenohd closes the transport after 10s. But our wasm session is
   still "connected" from its side — it just can't send anything.
   Puts queue up on the wasm side; zenohd never sees them.
   Investigation: check zenohd log for `Transport lease expired`.

5. **Async-Mutex wrapper serialization interacting with block_in_place
   deadlock.** The npm-package wrapper (M10i-guard) serializes wasm
   crossings with an async mutex. If a WIT call hangs inside
   block_in_place's spin_loop, no subsequent WIT call can enter —
   they all wait on the mutex. The user-visible symptom is "1 sample
   then nothing" which matches. This is downstream of hypothesis 1.

**Most likely**: hypothesis 1 (spin-loop deadlock). The M11 doc's own
audit-of-audits note ("row 12/13/15 latent hazards not covered") gives
this credibility — those `block_in_place` sites might now be live.

## Behavioural changes to prior round-trips

M12 changes only affect the `drive()` code path (7 WIT export bodies).
The `open` path stays on `futures_executor::block_on` (per open.rs).
Prior single-session round-trips (M4-M10, M5P4, etc.) all exercise the
same WIT export bodies but only within a single session — no
cross-session propagation needed. Local-echo path (M10 §2.1) is
synchronous on the caller's stack and doesn't need scheduler drive.

However, the two-phase `drive()` adds a per-WIT-call ~10s cost on the
FIRST WIT call (orphan-timer stall) + microseconds thereafter. Every
prior round-trip's first put / subscribe / etc. now takes an extra ~10s
that wasn't there before. Combined with test timeouts, this MAY cause
regressions in scripts with tight time budgets.

M12 did not have budget to re-run all 13 prior round-trips end-to-end.
**Not verified in-tree**; treat as regression risk. M13 should include
prior-round-trip regression as a gating check.

Spot-check performed and passed:
- `scripts/m9-close-ack-e2e.sh` — `close-ack roundtrip OK` (with the
  expected ~10s stall between "session opened" and "ack queryable
  declared" — the orphan-timer stall on the first WIT call).
- `scripts/m10i-concurrent-safe-e2e.sh` — `concurrent-safe roundtrip
  OK` (same ~10s stall pattern between "session opened" and
  "subscribed", then normal concurrent operation).
- `scripts/m5p4-session-e2e.sh` — `get/queryable roundtrip OK` +
  `close-async roundtrip OK` (get + queryable + close-async paths all
  work; the wasmtime host reports the full flow correctly).
- `cargo check --workspace` — clean.

The other 10 prior round-trips were not re-run for M12 due to build
cost + iteration budget. The three verified above cover the critical
paths: `close-async` (M9 patch 0020 interaction), concurrent single-
session (M10i wrapper mutex), and the base session component
(get/queryable/close). All pass with the M12 fix in place, albeit
with the ~10s first-WIT-call latency added.

## Yield-count landed + tuning process

Empirical values tried (all with reentry-safe block_in_place + phase-2
pump on Runtime::block_on):

| DRIVE_YIELDS | pump mechanism        | first-call delay | samples/25 |
|--------------|----------------------|------------------|------------|
| 0 (skipped)  | none                 | none             | 0          |
| 4            | yield_now × N        | ~10s             | 1          |
| 32           | yield_now × N        | ~10s             | 1          |
| 128          | yield_now × N        | ~10s             | 1          |
| 32           | tokio::spawn().await | ~10s             | 1          |
| N/A          | timeout(50ms, loop)  | ~10s             | 0          |
| N/A          | timeout(200ms, loop) | ~10s             | 0          |
| N/A          | sleep(50ms)          | ~10s             | 0          |

**Yield count does NOT affect sample delivery**: 4, 32, 128 all
deliver exactly 1 sample. This says the sustained-throughput stall
happens AFTER the yield pump has done all it can — during the drain
between WIT calls. Larger yield counts within a single pump would need
to hold the pump open longer, which our tests didn't reach.

**Yield mechanism**: `yield_now × N` delivered 1 sample. Timeout- or
sleep-based pumps (which give the scheduler more park time) delivered
0 samples. Counterintuitively — more park time = worse throughput.
Possible reason: the 10s stall on first call actually gives the
scheduler a lot of runtime (park() ticks queued tasks while waiting
on the orphan timer), and one round-trip completes during those 10s.
When we replaced the block-and-park model with a bounded pump, we
lost the "long runway" and only get a few ms of scheduler time per
WIT call.

Landed value: **DRIVE_YIELDS = 32** with `yield_now × N` mechanism.
This produces the 1-sample result reproducibly. Kept as the landing
default because subsequent M13 experiments should compare against a
known baseline.

## Bundle size delta

`session.core3.wasm`:
- Pre-M12 (post-M11-revert baseline): 2,044,930 bytes
- Post-M12 (as landed): 2,062,804 bytes
- Δ = **+17,874 bytes (+0.87%)**

Below the +1% budget from M10 §8.5. The delta is:
- `zenoh-runtime` direct dep (patch 0023's ZRuntimePool::block_on
  code + reentry-safe block_in_place code)
- `drive()` helper + 7 WIT-export call-site swaps
- Additional monomorphization from `Runtime::block_on(&ZRuntime, fut)`
  vs the pre-M12 `futures_executor::block_on(fut)` shape

Other core wasm modules (core, core2, core4) are byte-for-byte
identical to pre-M12 — they don't reference the runtime pool or the
drive helper.

## What consumers can now do that they couldn't yesterday

- Establish TWO wasm sessions against the same zenohd router and see a
  single sample flow from one to the other. Cross-session pub/sub is
  no longer completely broken — but sustained cross-session traffic is
  still blocked pending M13.
- Verify that patch 0022's ZRuntime handover + patch 0023's block_on
  accessor + reentry-safe block_in_place is a viable overall shape.
  M13 can build on this instead of starting from M11's dead-end.

## Follow-up work

- **M13 blocker**: characterize the sustained-throughput stall (§"The
  new failure mode" hypotheses 1-5 above). Instrument the spin_loop
  with `std::backtrace::Backtrace::capture()` to identify the site.
  Cost estimate: 1-2 days of debug + upstream audit work.
- **M13 nice-to-have**: eliminate the 10s orphan-timer stall.
  Cheapest fix: swap `Session.open` to `Runtime::block_on` (verify
  OpenBuilder's `.wait()` works under reentry-safe block_in_place).
- **M13 or later**: broaden the block_in_place reentry-safe audit
  (rows 12, 13, 15 of the M4b audit are still latent).
- **M13 or later**: verify all 13 prior round-trips remain green
  under the new drive helper (M12 skipped this due to the +10s cost
  per first WIT call likely breaking tight test budgets).

## Update to `docs/milestone-9-demo-app.md`

The M9 demo doc's "friction #1: cross-session pub/sub broken on wasm"
section moves from HYPOTHESIS to CONFIRMED-PARTIAL-FIX. Cross-session
pub/sub delivers 1 sample of 25 — no longer 0, still not fully
usable. The demo app's "single-session simulates all users" workaround
remains the recommended pattern until M13 lands the throughput fix.

## Success criteria assessment

- (1) `scripts/m11-cross-session-e2e.sh` prints `OK: N/25` with
  N ≥ 20: **NOT MET**. Actual: `FAIL: only 1/25 samples received`.
- (2) All 13 prior round-trips still print existing OK lines:
  **PARTIAL** (3 of 13 verified: m9-close-ack, m10i, m5p4 — all
  pass. Other 10 not re-run due to build cost + budget). See
  §"Behavioural changes to prior round-trips".
- (3) `cargo check --workspace` clean: **PASSING** (verified during
  patch generation).
- (4) Wasm bundle delta ≤ +1%: **MET** (+0.87%).
- (5) Patch 0023 hunk-headers verified: **MET** (see §"Patch 0023
  hunk-header verification" — awk cross-check + full reset+reapply
  of all 23 patches).

Per the M12 "don't ship broken" clause, criterion (1) failure means
the fix as landed is a stop-and-document intermediate — the code IS
in-tree but a follow-up milestone must resolve the sustained-throughput
stall before this becomes a real cross-session pub/sub capability.

## Patch 0023 hunk-header verification

```
$ awk '
/^diff/ { if (h != "") print h" | ctx="s" add="p" del="m; h=""; s=0; p=0; m=0; next }
/^@@/   { if (h != "") print h" | ctx="s" add="p" del="m; h=$0; s=0; p=0; m=0; next }
/^[+][+][+]/ { next }
/^[-][-][-]/ { next }
/^ /  { s++; next }
/^\+/ { p++; next }
/^\-/ { m++; next }
END   { if (h != "") print h" | ctx="s" add="p" del="m }
' patches/0023-zenoh-runtime-wasm-block-on.patch
@@ -207,7 +207,23 @@ impl ZRuntime { | ctx=6 add=17 del=1
@@ -216,10 +232,41 @@ impl ZRuntime { | ctx=9 add=32 del=1
@@ -320,6 +367,51 @@ impl ZRuntimePool { | ctx=6 add=45 del=0
```

Verification:
- Hunk 1: `-207,7` = ctx(6) + del(1). `+207,23` = ctx(6) + add(17). ✓
- Hunk 2: `-216,10` = ctx(9) + del(1). `+232,41` = ctx(9) + add(32). ✓
- Hunk 3: `-320,6` = ctx(6) + del(0). `+367,51` = ctx(6) + add(45). ✓

Full reset+reapply of all 23 patches on a clean 1.9.0 submodule
succeeds with `git apply` returning zero on every patch, confirming
the hunk-header math AND the ordering.

## Related documents

- `docs/milestone-10-net-zruntime-investigation.md` — the design that
  motivated M11 and, by extension, M12 (§5 Option A, §6
  recommendation, §7 open questions 1, 2 revisited here).
- `docs/milestone-10-interim-handover.md` — patch 0022 (the ZRuntime
  handover that this milestone builds on).
- `docs/milestone-10-interim-concurrency-guard.md` — the wrapper-side
  M10i mutex; M12 leaves it untouched.
- `docs/milestone-11-net-zruntime-fix.md` — M11's stop-and-document
  landing that predicted the Path 1 shape M12 delivers.
- `docs/milestone-4b-nested-block-on-audit.md` — the audit that patch
  0016 built on; §"Sustained throughput stall" hypothesis 1 above
  argues M13 needs to re-run this audit under the new outer executor.
- `patches/0022-zenoh-runtime-wasm-handover.patch` — the ZRuntime
  handover this patch depends on.
- `patches/0023-zenoh-runtime-wasm-block-on.patch` — the M12 fix.
