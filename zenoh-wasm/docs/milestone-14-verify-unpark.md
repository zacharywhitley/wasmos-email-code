---
milestone: M14-verify-unpark
date: 2026-07-31
topic: foundation
status: diagnostic-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M13-stall-investigation
followup_milestones:
  - M14-net-zruntime-pump
summary: |
  Targeted reproducer for the wasip2 "no cross-thread unpark"
  hypothesis (H6) — six single-file tokio binaries covering plain
  `Runtime::block_on`, nested block_on, sequential cycles, stranded
  tasks across cycles, and cross-runtime spawn. On wasip2 under
  wasmtime the marker's 500 ms sleep fires during an outer 3 s park
  in every variant, refuting H6 and forcing the M14 investigation
  onto H7/H8 (jco / JSPI-suspending recv interaction).
---
# Milestone 14-verify — targeted reproducer for the wasip2 "no cross-thread unpark" hypothesis

Status: **verification complete; H6 REFUTED on bare tokio under wasmtime**;
follow-up needed to explain the M13 observation.

## The claim being tested

M13's design record (`docs/milestone-13-stall-investigation.md` §H6)
proposed a new load-bearing hypothesis for the sustained-throughput
stall:

> **H6**: `tokio::spawn` inside `Runtime::block_on(app, ...)` on wasip2
> no-threads reliably queues the task on `app`, but the scheduler doesn't
> consistently poll it in time to register its sleep-based futures BEFORE
> it decides the park deadline. The wasip2 no-threads `park_timeout` has
> no external unpark path — no other thread exists to fire
> `thread::unpark(&handle)` when a timer becomes urgent mid-sleep — so
> we're stuck for the entire computed park duration.

Restated compactly: **wasip2 has no cross-thread `unpark` mechanism to
wake the scheduler early, so any newly-spawned task whose sleep is
shorter than the outer park deadline gets missed.**

The M14 recommendation (JS-side persistent pump with `setInterval` +
`Runtime::block_on(&Application, sleep(200ms))`) is directly motivated
by H6: if you can't wake a parked scheduler early, keep the parks short
enough that the next one always re-computes the min-deadline afresh.

This document verifies H6 in isolation with a minimal reproducer,
independent of the rest of the M13 setup (upstream zenoh, session
component, WIT bindings, jco, WebSockets), so M14's implementation
committing decision can be made against direct empirical evidence.

## The reproducer shape

`crates/m14-verify-reproducer/` — a standalone-workspace Rust crate
depending only on bare `tokio` with the session component's exact
featureset (`rt`, `time`, `macros`, `sync`; `default-features = false`).
Six single-file binaries, each around 30-60 LOC:

| Bin | Question tested |
|---|---|
| `variant1` | Does a newly-spawned marker's 500 ms sleep fire during an outer 3 s `block_on` sleep on wasip2? (**The core H6 test.**) |
| `variant3` | Same as variant1 but with a nested `Runtime::block_on` inside the outer async body (patch 0023 §B scenario). |
| `variant4` | Three consecutive `Runtime::block_on` cycles on the same runtime — does the first cycle differ from subsequent ones? |
| `variant5` | Cycle #0 spawns a task with a `sleep(60s)` that never fires (stays stranded when block_on returns). Cycle #1 spawns a 500 ms marker. Does the stranded 60 s wheel entry block cycle #1's marker? |
| `variant6` | Marker task spawned onto Runtime B while Runtime A is the current context. Does B's `block_on` correctly poll the cross-spawned marker and register its sleep against B's time driver? |
| `variant2` | (Not built.) `zenoh-runtime` + patch 0023's `ZRUNTIME_POOL.block_on(&Application, ...)`. Ruled redundant after inspection: patch 0023's shim is `Runtime::block_on(fut)` on a `new_current_thread().enable_time()` runtime — functionally identical to variant1. |

Build: `cargo build --release --target wasm32-wasip2 --bin variantN`.
Run (wasm): `wasmtime target/wasm32-wasip2/release/variantN.wasm`.
Run (native control): `cargo run --release --bin variantN`.

Tokio version tested: **1.53.1** (cargo-selected latest 1.x) and
**1.51.0** (pinned via `=1.51.0` to match the version the M13 doc
attributes the behaviour to). Both give identical results.

## Empirical results

All times measured against `Instant::now()` at process start.
Marker's target sleep is 500 ms after its first poll; outer's is 3000 ms
after block_on entry (or per-variant equivalent).

### Variant 1 — bare tokio, plain Runtime::block_on

| Environment | `marker POLLED-FIRST` | `marker FIRED` | `outer DONE` | Interpretation |
|---|---:|---:|---:|---|
| native (aarch64-apple-darwin), tokio 1.53.1 | 56 µs | **503 ms** | 3005 ms | Correct: marker fires on time; outer fires on time. |
| **wasip2 (wasmtime 47.0.2)**, tokio 1.53.1 | 589 µs | **502 ms** | 3003 ms | **Correct** — matches native. |
| native, tokio 1.51.0 | 48 µs | **507 ms** | 3002 ms | Correct. |
| **wasip2, tokio 1.51.0** | 74 µs | **503 ms** | 3003 ms | **Correct** — matches native. |

**This is the critical result.** On wasip2 under wasmtime with bare tokio
(both 1.51 and 1.53.1), the marker fires at ~500 ms as expected, WHILE
the outer `block_on` sleep is parked. If H6 were literally true — that
wasip2 has NO way to wake the scheduler early once parked — the marker
would fire only when the outer 3 s park elapsed. It does not.

### Variant 4 — sequential Runtime::block_on cycles

| Cycle | Cycle START | `marker POLLED-FIRST` | `marker FIRED` | `outer DONE` | Δ marker | Δ outer |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 166 ns | 543 µs | 504 ms | 1503 ms | ~504 ms | ~1503 ms |
| 1 | 1503 ms | 1503 ms | 2006 ms | 3007 ms | ~503 ms | ~1503 ms |
| 2 | 3007 ms | 3007 ms | 3510 ms | 4510 ms | ~503 ms | ~1503 ms |

Under **wasip2/wasmtime**. Every cycle's marker fires at cycle-start
+ 500 ms; every cycle's outer at cycle-start + 1500 ms. The first cycle
is not degenerate. Sequential entries into the same Runtime work
identically.

### Variant 5 — stranded task across cycles

Cycle #0 spawns a task with `sleep(60s)` that is guaranteed to still be
Pending when cycle #0's block_on returns. Cycle #1 then runs the standard
marker+outer.

| Environment | Cycle #1 marker Δ | Cycle #1 outer Δ | Interpretation |
|---|---:|---:|---|
| wasip2 (wasmtime) | 502 ms (start+500 ms) | 1503 ms (start+1500 ms) | Correct — stranded 60 s wheel entry does not block the new cycle's shorter deadline. |
| native | 504 ms | 1502 ms | Correct. |

Bare tokio's per-cycle min-deadline computation correctly ignores far-future
stranded entries in favour of newer, shorter ones.

### Variant 6 — cross-runtime spawn

Task spawned onto Runtime B while inside Runtime A's context; then
`B.block_on(outer_sleep(3s))` drives it.

| Environment | `cross-spawned marker FIRED` | `B outer DONE` | Interpretation |
|---|---:|---:|---|
| wasip2 (wasmtime) | 528 ms | 3003 ms | Correct — the marker's `sleep(500ms)` registers against B (the polling runtime) at first-poll, fires on time. |

Rules out "spawned-on-one-runtime, polled-by-another → sleep registered in
wrong wheel" as an explanation for M13.

### Variant 3 — nested block_on

On wasip2, `Runtime::block_on(inner_rt, ...)` from inside an outer
`Runtime::block_on(...)` panics with `"Cannot start a runtime from within
a runtime. This happens because a function (like `block_on`) attempted to
block the current thread while the thread is being used to drive
asynchronous tasks."` — the same behaviour as native. Tokio detects the
nested entry and refuses to double-drive the current thread. This means
the "nested block_on" case that patch 0023 §B exists to make safe is not
reachable via bare `Runtime::block_on` at all; it needs the reentry-safe
`block_in_place` shim, which is a different code path than what H6
describes.

## Verdict: **H6 REFUTED** (as stated; a more specific formulation may still apply)

The load-bearing claim — that wasip2 has no cross-thread `unpark` and
therefore a newly-spawned task's short sleep can't be discovered inside
an already-parked `Runtime::block_on` — **is false in isolation.** Bare
tokio's current-thread scheduler on wasip2 correctly polls newly-spawned
tasks synchronously before parking, registers their timer deadlines in
its wheel, and picks `min(all deadlines)` for `park_timeout(...)`. No
cross-thread unpark is **needed** for the shape M13 describes, because
the sequence is entirely single-threaded and deterministic:

1. Outer future is polled; hits `sleep(3000ms).await`; registers 3 s wheel
   entry; returns Pending.
2. Scheduler polls other queued tasks. The just-spawned marker task is
   polled; hits `sleep(500ms).await`; registers 500 ms wheel entry;
   returns Pending.
3. Scheduler queries wheel for `next_expiration()`; result is 500 ms
   (min of 3000 ms and 500 ms).
4. `park_timeout(500ms)` is called. wasip2's driver sleeps 500 ms.
5. Park returns; marker's timer fires; marker is polled; prints "FIRED".
6. Scheduler re-queries wheel; next is 2500 ms remaining on outer.
7. `park_timeout(2500ms)`; outer fires; outer body prints "DONE".

Steps 1-2 both happen **before** step 3's park_timeout is computed. The
"scheduler doesn't consistently poll [the spawned task] in time to
register its sleep-based futures BEFORE it decides the park deadline"
phrasing is therefore incorrect for the current-thread scheduler shape.
Tokio's current-thread scheduler main loop is: **poll all runnable tasks
→ query timer wheel → park until next deadline → repeat.** The "poll all
runnable" step includes any tasks queued by earlier polls in the same
iteration, so a `tokio::spawn(...)` inside a poll body has its poll drained
before the park.

## Why does M13's marker fire 10 s late, then?

The M13 doc reports:

```
                                            (put #0 spawn, register 500ms)
[m13-marker] IMMEDIATE-run t=0ms            (M0's first poll happens)
                                            (park lasts 10s — orphan wins)
[m13-drive] put #0 park done actual=10016ms
[m13-marker] AFTER-500ms-sleep dt=10121ms   (M0's 500ms sleep fires 10s late)
```

The marker DID get its first poll ("IMMEDIATE-run t=0ms") — proof that
tokio::spawn queued it AND the scheduler polled it before parking.
Yet the sleep took 10 s to fire, not 500 ms. This CANNOT happen under
bare tokio + wasmtime + wasip2 as demonstrated. Candidate NEW hypotheses
that COULD explain it, ordered by how well they fit the evidence:

### H7 (leading candidate): jco / Node's WASI runtime differs from wasmtime's

The reproducer here runs under **wasmtime 47.0.2** with plain wasip2.
M13's marker-fires-late trace comes from `jco`-transpiled wasm running
in **Node 22** with **JSPI-suspending WebSockets**. These are
fundamentally different wasip2 hosts. jco implements
`wasi:clocks/monotonic-clock` via `performance.now()`; wasmtime uses
the OS monotonic clock. The wasip2 thread-park primitive is
implemented in libstd via `wasi:io/poll/poll` on preview2, and
`poll(subscriptions)` semantics under jco (which back it with JS
`setTimeout` and event-loop turns) may not honour early wakes the same
way wasmtime does. Specifically: if jco's implementation of the
wasip2 poll loop coalesces subscriptions such that a 500 ms
sleep-subscription added AFTER the current poll started can't
interrupt it, we would see exactly M13's symptom.

**Concrete test to differentiate**: transpile variant1 via jco and run
it under Node with JSPI. If variant1 shows marker firing at 10 s under
jco, H7 is confirmed. That test is scope-appropriate for M14
implementation phase and outside this milestone.

### H8: JSPI WebSocket recv interacts with tokio's driver in a way bare `sleep` doesn't

The M13 scenario has an active `read_loop`/`write_loop` awaiting real
JSPI-suspended host imports. A JSPI-suspended host call yields to the JS
event loop and returns to wasm asynchronously when the JS Promise
resolves. If tokio's park is deferring to that JSPI suspension chain in
a way that breaks its own wheel accounting (e.g. the whole wasm instance
suspends for the full 10 s of orphan+websocket-wait combined, with the
tokio driver blind to the "wall time advanced" that occurred during
JSPI suspension), the wheel's expiry check would miss short-deadline
entries. This is more speculative but non-trivial and worth an
instrumentation pass.

### H9: The orphan Sleep from Session.open under futures_executor::block_on

M12/M13's Session.open uses `futures_executor::block_on` (not tokio's),
which polls a future that internally calls `tokio::time::timeout(10s,
open_link_future)`. The 10 s timeout's Sleep is registered in
Application's wheel WHILE futures_executor is driving — no tokio runtime
context is active for the outer `.await`. When Session.open completes
and the Timeout is dropped, its Sleep is dropped, but with no tokio
runtime context around, `Sleep::drop`'s wheel-deregister path may not
find its wheel to deregister from — leaving a phantom 10 s wheel entry.

The reproducer doesn't test this because planting a real "runtime-less
Sleep" requires the same futures_executor + upstream-Zenoh + WIT-import
setup M13 already has. But it's testable in isolation by adapting the
reproducer to import zenoh-runtime's `block_in_place` and construct a
Sleep via a futures_executor-wrapped path. Deferred to M14 investigation
phase.

## Implications for M14 implementation plan

**The JS-side persistent pump architecture is not disqualified — but its
justification changes.** H6 as the load-bearing rationale is refuted, so
M14 should not commit to the pump architecture on H6's grounds alone.

The M13 doc's actual root cause finding — "wasm side sends no KeepAlives
because the keep_alive_tracker's bg task's sleep_until never wakes" — is
still true; only the mechanism explanation ("H6") is wrong. The pump
solves the symptom regardless of the mechanism because it forces
Application into `block_on` at regular short intervals. Under H7 (jco
poll-coalescing), short repeated parks are more likely to include a
fresh subscription set each time, so the pump would still work. Under
H8 (JSPI suspension mismatch), the pump gives Application deterministic
wall-time slices whose start is aligned with the JS event loop, again
avoiding the pathological state. Under H9 (Session.open orphan), the
pump makes the first few pumps degenerate (parked behind the orphan)
but subsequent pumps recover as M13 §H4 already documents.

**Concrete recommendations for M14**:

1. **Keep the pump architecture** as the M14 primary approach. The
   empirical M11 e2e result (1/25 → target ≥20/25 with pump) is the
   real load-bearing evidence; H6 was one interpretation that has now
   been refuted, but the observation stands.

2. **Update the M13 doc's H6 section** to link this verify record and
   note the refutation, so future readers understand the pump's
   justification is empirical-symptom-based, not H6-mechanism-based.

3. **Add a jco+Node test of `variant1`** as an M14 acceptance criterion.
   If jco shows the same on-time 500 ms fire as wasmtime, then H7 is
   refuted too and H8/H9 become the leading candidates. If jco shows
   10 s late, we have a bare-tokio reproducer under jco that would let
   us report the issue to jco or Node WASI upstream and get a real
   fix instead of a pump workaround.

4. **Also eliminate the Session.open orphan** (M13 §"Secondary approach"
   — 15 LOC, low risk). Under all of H7/H8/H9 the orphan makes the first
   pump cycle degenerate; removing it improves latency-to-first-sample
   regardless of which deeper hypothesis is correct.

5. **Do not** invest in tokio internals patching or an upstream tokio
   PR based on H6. The bare-tokio behaviour is correct; whatever's
   causing M13 is not in tokio's current-thread scheduler.

## Wasmtime/tokio version notes

- **wasmtime 47.0.2 (90fed3c6a 2026-07-21)** — homebrew default at the
  time of this record.
- **tokio 1.53.1** and **tokio 1.51.0** both produce identical results
  on wasip2 for variants 1, 4, 5, 6.
- **rustc 1.97.1 stable** with **wasm32-wasip2** target.
- No panics, no `unreachable` traps, no `wasi:*` errors on any variant.
  Cross-runtime spawn and stranded-task cases work identically to
  native (aarch64-apple-darwin) reference runs.

No wasmtime version quirks discovered. No tokio version quirks
discovered. The delta between wasmtime and jco (H7) is the leading
follow-up.

## File manifest

- `crates/m14-verify-reproducer/Cargo.toml` — standalone-workspace
  crate manifest, tokio-only dep.
- `crates/m14-verify-reproducer/src/bin/variant1.rs` — bare tokio,
  primary H6 test.
- `crates/m14-verify-reproducer/src/bin/variant3.rs` — nested
  block_on (panics on wasip2 the same as native; not a valid path
  without patch 0023 §B's block_in_place shim).
- `crates/m14-verify-reproducer/src/bin/variant4.rs` — sequential
  cycles.
- `crates/m14-verify-reproducer/src/bin/variant5.rs` — stranded task
  across cycles.
- `crates/m14-verify-reproducer/src/bin/variant6.rs` — cross-runtime
  spawn.
- `docs/milestone-14-verify-unpark.md` — this file.
- Workspace-root `Cargo.toml` gets one new `exclude` entry for the new
  crate.

## Related documents

- `docs/milestone-13-stall-investigation.md` — H6 source; §H4 the
  actual confirmed root cause (router-side lease expiry).
- `docs/milestone-12-net-zruntime-fix-path1.md` — patch 0023 design.
- `docs/milestone-11-net-zruntime-fix.md` — the M11 stop-and-document
  that led here.
- `patches/0023-zenoh-runtime-wasm-block-on.patch.designed` — the
  `ZRUNTIME_POOL.block_on(&Application, ...)` shim whose behaviour
  the reproducer confirms is a plain `Runtime::block_on`.
