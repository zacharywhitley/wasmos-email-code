---
milestone: M15-verify-wake
date: 2026-07-31
topic: foundation
status: diagnostic-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M14-net-zruntime-pump
  - M15-verify-h8
followup_milestones:
  - M15-net-zruntime-distributed-pubsub
summary: |
  Empirical test of the "wake injection" fix candidate — extends the
  H8 reproducer with a JS-side wake sentinel at 800 ms intervals plus
  an optional guest-side `tokio::task::yield_now().await` between
  iterations. Naïve wake alone collapses to baseline (marker still
  fires at 5084 ms); wake + yield_now unsticks the wheel after
  ~2 wake windows (marker fires at 1687 ms, a ~4.4× improvement),
  which is the shape M15 lifts into the real pub/sub path.
---
# Milestone 15-verify-wake — empirical test of the "wake injection" fix candidate

Status: **verification complete; naïve wake injection REFUTED; wake +
yield_now PARTIALLY works**. A JS-side wake sentinel at 800 ms intervals
alone does NOT unstick tokio's timer wheel during JSPI suspensions. It
does unstick the wheel when combined with an explicit
`tokio::task::yield_now().await` in the guest's poll loop, but only
after ~2 wake windows (not 1), suggesting the scheduler ticks the timer
driver on some but not all yield cycles.

## What this milestone verifies

M15-verify-h8 confirmed H8 in isolation: a JSPI-suspended host import
freezes tokio's timer wheel until resumption. That doc's §"Fix
candidates" enumerated four options; **Option 3 — JS-side wake
injection** — was the M15 target. This milestone extends the H8
reproducer to test Option 3 empirically before committing M15
implementation time.

## Reproducer extension

New WIT interface, new binary, new host impl — same crate as
M15-verify-h8. Total additions ~120 LOC (guest + JS impl + WIT +
driver/script wiring):

- `wit/reproducer.wit` — adds `interface waking-io { recv-with-wake:
  func(delay-ms: u32) -> u32; }` and a second world `reproducer-wake`.
  The existing `world reproducer` is untouched so `variant-h8.rs` still
  compiles as-is (control).
- `src/bin/variant-h8-wake.rs` — same shape as `variant-h8.rs` but
  calls `recv-with-wake` in a poll-loop, discarding sentinel returns
  (u32 value 0) and breaking on real payload (value 42). Env-var
  `WAKE_YIELD=1` toggles an inserted `tokio::task::yield_now().await`
  between iterations.
- `host-impl/waking-io.mjs` — JS impl. First call latches the real
  deadline (`Date.now() + delay_ms`). Each call awaits
  `Math.min(WAKE_INTERVAL_MS=800, timeUntilReal)`, returning 0
  (sentinel) if the real deadline is still in the future, or 42
  (real payload) if the deadline has elapsed.
- `driver/main.mjs` — accepts optional argv[3] for the transpile-bundle
  binary name (defaults to `variant-h8`).
- `scripts/m15-verify-h8-e2e.sh` — runs both variants; runs wake
  variant twice, with and without `WAKE_YIELD=1`.

The transpile invocation for the wake variant:

```
jco transpile variant-h8-wake.wasm \
    --async-mode jspi \
    --async-imports 'fake:host/waking-io@0.1.0#recv-with-wake' \
    --async-exports 'wasi:cli/run@0.2.0#run' \
    --map fake:host/waking-io=host-impl/waking-io.mjs
```

Confirmed via grep: transpile output contains `WebAssembly.Suspending`.

## Empirical results

All timestamps are guest-side `Instant::now()`. Marker task target
deadline: 500 ms after its first poll. Real message deadline: 5000 ms
after the first `recv-with-wake` call.

| Config | `marker POLLED-FIRST` | `marker FIRED` | Sentinels | `recv returned` | Marker delay vs 500 ms |
|---|---:|---:|---:|---:|---:|
| (γ) variant-h8 baseline (JSPI, no wake) | 30 ms | **5084 ms** | n/a | 5081 ms | **+4554 ms** |
| (δ1) variant-h8-wake, `WAKE_YIELD=0` (naïve wake only) | 29 ms | **5084 ms** | 6 | 5082 ms | **+4554 ms** |
| (δ2) variant-h8-wake, `WAKE_YIELD=1` (wake + yield_now) | 29 ms | **1687 ms** | 6 | 5083 ms | **+1158 ms** |

Verbose (δ2) transcript, elided for the interesting section:

```
[h8-wake] entering recv-with-wake loop at t=80.6ms
[h8-wake] yield_between = true
[host] waking-io.recvWithWake(5000) call #1: first call, deadline set to +5000ms
[host] waking-io.recvWithWake call #1: wake sentinel after 800ms (4199ms remain to real)
[h8-wake] got wake sentinel #1 at t=883.7ms, re-awaiting
[host] waking-io.recvWithWake call #2: wake sentinel after 800ms (3397ms remain to real)
[h8-wake] got wake sentinel #2 at t=1.686s, re-awaiting
[h8-wake] marker FIRED t=1.688s                              <-- FIRES HERE
[host] waking-io.recvWithWake call #3: wake sentinel after 800ms (2593ms remain to real)
[h8-wake] got wake sentinel #3 at t=2.490s, re-awaiting
... (sentinels 4-6 elided) ...
[host] waking-io.recvWithWake call #7: deadline reached; returning real message 42
[h8-wake] recv returned 42 at t=5.084s after 6 sentinels
```

## Verdict: naïve wake injection REFUTED; wake + yield PARTIALLY works

**δ1** collapses to the (γ) baseline. Six sentinels arrive at 883, 1686,
2488, 3290, 4095, 4899 ms — proof the JS-side wake mechanism works —
but the marker still fires at 5084 ms, indistinguishable from the
JSPI-suspends-once baseline.

**Why**: the guest's loop has no Rust-level `.await` between iterations.
The JSPI suspend/resume happens *invisibly* under the synchronous WIT
call. From tokio's POV, the main task is continuously running (looping
through synchronous `recv_with_wake` calls). Tokio's current-thread
scheduler only ticks the timer driver during a `park` cycle, and
`park` is only entered when the ready queue is empty. Since the main
task never yields, the scheduler never parks, and the wheel never
ticks. Wake injection at the JS level provides scheduling windows the
Rust code cannot see.

**δ2** with `tokio::task::yield_now().await` between sentinels: marker
fires at 1687 ms, right after sentinel #2. That's ~1160 ms past its 530
ms deadline — bounded by 2 wake windows (2 × 800 ms), not 1 as one
might hope. This suggests `yield_now` gives the scheduler a poll cycle
but does NOT reliably drive a timer-driver tick every time; the tick
only happens once the ready queue truly empties, which the interaction
of yield_now + the next JSPI suspend makes probabilistic. The
marker consistently fires after the 2nd sentinel across runs.

## Recommended M15 implementation shape

**Option 3 in its as-documented form is insufficient**. The fix must
include an explicit Rust-side yield in the guest's recv-loop. Concrete
recommendation:

1. **Host side**: implement the wake-sentinel mechanism in
   `host-impl/websocket.js` as designed. Recommended
   `WAKE_INTERVAL_MS = 800` (empirically observed max stall = 2 ×
   800 ms = 1600 ms, well below the router's 10 s KeepAlive lease).
2. **Guest side**: after each discarded sentinel in
   `zenoh-transport-websocket`'s `read_loop`, insert
   `tokio::task::yield_now().await` before re-calling `socket.recv()`.
   Without this, the wake sentinels are consumed but the scheduler
   never regains a poll window and the wheel stays frozen.
3. **Consider a stronger yield**: `tokio::time::sleep(Duration::ZERO).
   await` may force a driver tick more reliably than `yield_now`. Not
   tested in this reproducer; worth a small follow-up variant if the
   1600 ms observed stall is still too high.

If upstream Zenoh's `read_loop` cannot be modified to insert a yield
(patch churn), the wake-injection approach is not viable and M15
should fall back to **Option 1** (non-blocking `recv` returning
`option<list<u8>>` with the guest polling via
`tokio::time::sleep(1ms)` retries) — that shape yields via tokio's own
timer path, which M14-verify-jco already showed drives correctly under
jco+preview2-shim.

## Retrospective answers

**(1) Wake-injection verdict**: **PARTIAL**. As-designed (naïve
JS-side wake, no guest changes): does NOT work. With an added
`tokio::task::yield_now().await` after each sentinel-discard: works
with ~1.2 s observed marker delay vs the 500 ms deadline.

**(2) Marker timing under wake shape vs baseline**:
- Baseline (H8): 5084 ms (+4554 ms delay).
- Wake only: 5084 ms (+4554 ms delay) — indistinguishable.
- Wake + yield_now: 1687 ms (+1158 ms delay) — 4.4× improvement.

**(3) Sentinels received before real message**: 6 sentinels (at 883,
1686, 2488, 3290, 4095, 4899 ms) across both δ1 and δ2. First sentinel
lands at wake-interval + first-call-registration overhead. Subsequent
sentinels arrive at exact 800 ms intervals. Real message arrives at
5081 ms (first-call + 5000 ms delay, minus wake-window rounding).

**(4) Recommended M15 wake interval**: **800 ms**. Bounds observed
stall to ~1600 ms with yield_now, safely below the router's 10 s
KeepAlive lease-expiry. Shorter intervals (e.g. 400 ms) would halve
the stall but double the wake-frame traffic; not tested but expected
to compose linearly.

**(5) If the fix doesn't work**: two fallbacks.
- **Fallback A**: patch upstream Zenoh's `read_loop` to insert
  `tokio::task::yield_now().await` after each `socket.recv` — smallest
  functional change to make Option 3 work.
- **Fallback B**: switch to non-blocking recv semantics (Option 1 in
  the M15-verify-h8 doc). Requires coordinated changes to the WIT
  interface, the JS impl, and upstream's `read_loop` (either an
  upstream patch or a wasm-only fork of `zenoh-transport-websocket`).
  Larger patch surface but eliminates the entire H8 class of stalls
  because the guest's recv path is entirely tokio-native.

## File manifest

- `crates/m15-verify-h8-reproducer/wit/reproducer.wit` — extended with
  `interface waking-io` and `world reproducer-wake`.
- `crates/m15-verify-h8-reproducer/src/bin/variant-h8-wake.rs` — new
  ~110-line guest binary (poll-loop over recv-with-wake, env-toggled
  yield_now).
- `crates/m15-verify-h8-reproducer/host-impl/waking-io.mjs` — new
  ~50-line JS impl (deadline-latching, sentinel-vs-real dispatcher).
- `crates/m15-verify-h8-reproducer/driver/main.mjs` — extended to
  accept optional bin-name arg (default `variant-h8`).
- `crates/m15-verify-h8-reproducer/scripts/m15-verify-h8-e2e.sh` —
  extended to build+transpile+run both variants; runs wake variant
  twice with/without `WAKE_YIELD=1`.
- `crates/m15-verify-h8-reproducer/Cargo.toml` — added `[[bin]]`
  entry for `variant-h8-wake`.

Existing files unchanged: `variant-h8.rs`, `blocking-io.mjs`,
workspace root `Cargo.toml`.

## Related documents

- `docs/milestone-15-verify-h8.md` — H8 confirmation; §"Fix candidates"
  Option 3 is what this milestone tests.
- `docs/milestone-14-net-zruntime-pump.md` — the M14 partial-ship that
  identified H8 as the blocker; JS-side wake injection first proposed
  in §H8 there.
- `docs/milestone-14-verify-jco.md` — Configs C-F confirmed bare tokio
  timers work correctly under jco+preview2-shim. That is why Fallback
  B (non-blocking recv via tokio-native sleeps) is expected to work
  end-to-end.
