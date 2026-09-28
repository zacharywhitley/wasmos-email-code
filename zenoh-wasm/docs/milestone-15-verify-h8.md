---
milestone: M15-verify-h8
date: 2026-07-31
topic: foundation
status: diagnostic-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M14-net-zruntime-pump
followup_milestones:
  - M15-net-zruntime-distributed-pubsub
  - M15-verify-wake
summary: |
  Targeted reproducer for the JSPI-suspending host-import × tokio
  scheduler hypothesis (H8) — a minimal WIT world with one
  `blocking-io.recv` import, held for 5 s inside `Runtime::block_on`
  on wasip2 no-threads under jco + Node. A 500 ms marker registered
  before the suspending call fires only when the recv resolves
  (~5083 ms), confirming H8 in isolation: the timer wheel advances
  against `Instant::now()` correctly but is never polled while the
  wasm stack is JSPI-suspended.
---
# Milestone 15-verify-h8 — targeted reproducer for the JSPI-suspending host-import × tokio scheduler hypothesis

Status: **verification complete; H8 CONFIRMED in isolation**. A single
`WebAssembly.Suspending`-wrapped host import held for 5 s inside
`Runtime::block_on` on wasip2 no-threads under jco+Node prevents
tokio's timer wheel from firing a 500 ms-deadline task registered
before the import call. When the import resolves, the marker fires
within ~1 ms — the wheel is *correctly advancing* (deadline check is
`Instant::now()`-based), just *not polled* while the wasm task stack
is JSPI-suspended.

## The hypothesis under test

Restated precisely (from `docs/milestone-14-net-zruntime-pump.md`
§"Rationale reframe: H8 confirmed as the blocker", cross-referenced
with M13 doc §"H8 candidate"):

> **H8** — While the wasm instance is JSPI-suspended awaiting an
> external Promise (such as `WebSocket.onmessage` inside upstream
> Zenoh's `read_loop::recv`), the entire wasm task stack blocks. Tokio's
> timer wheel does not advance. Timers spawned BEFORE the suspension
> whose deadlines fall DURING the suspension window are delayed until
> the suspending Promise resolves.

M13/M14's evidence was circumstantial (the `pump #0 done t+10019ms`
observation matched the router's 10 s lease-expiry window suspiciously
well but had many co-varying moving parts — patched zenoh-runtime,
session component, jco+node WebSocket recv, real router link, etc.).
M14-verify-unpark refuted H6 in isolation; M14-verify-jco refuted H7
in isolation. This document isolates and tests H8 with the smallest
component possible: one custom WIT import, ~30 LOC of Rust, one ~15
LOC JS host impl.

## Reproducer design

`crates/m15-verify-h8-reproducer/` — a new standalone-workspace crate
depending on bare `tokio` (`rt`, `time`, `macros`, `sync`; matches the
session component's featureset exactly) plus `wit-bindgen` for the
custom-import bindings. Structure:

- `wit/reproducer.wit` — a single WIT world `reproducer` with one
  import: `interface blocking-io { recv: func(delay-ms: u32) -> u32 }`.
  Package `fake:host@0.1.0`. No resources; a plain top-level function
  so the JS export shape stays trivial.
- `src/bin/variant-h8.rs` — the guest. Builds a current-thread runtime,
  enters `block_on`, spawns a marker task with `sleep(500ms)`, yields
  through a `sleep(50ms)` so the marker gets polled and its deadline
  committed to the wheel, then calls `host_import::recv(5000)`. After
  recv returns, drains for 50 ms so the scheduler has a chance to fire
  the marker before `block_on` returns and drops all remaining tasks.
- Native cfg-gated stub for `recv`: `std::thread::sleep(delay_ms)` then
  returns 42. Mirrors the "single-thread scheduler blocked by a
  synchronous call" side of the mechanism as a control.
- `host-impl/blocking-io.mjs` — JS impl: `export async function recv
  (delayMs) { await new Promise(r => setTimeout(r, delayMs)); return 42; }`.
- `driver/main.mjs` — Node driver; imports `<transpile-dir>/variant-h8.js`
  and calls `run.run()`.
- `scripts/m15-verify-h8-e2e.sh` — end-to-end runner: cargo run (native
  control), cargo build wasm32-wasip2, `jco transpile` in two modes
  (default sync-mode; JSPI with `--async-imports 'fake:host/blocking-io@0.1.0#recv'`
  and `--async-exports 'wasi:cli/run@0.2.0#run'`), Node driver run for
  each transpile.

The emitted component's WIT surface, verified via `wasm-tools component
wit`:

```
world root {
  import fake:host/blocking-io@0.1.0;
  import wasi:io/poll@0.2.9;
  import wasi:clocks/monotonic-clock@0.2.9;
  ... (standard wasip2 imports)
  export wasi:cli/run@0.2.0;
}
```

JSPI transpile sanity: `variant-h8.js` contains exactly one
`new WebAssembly.Suspending(async function(...` (wrapping `recv`)
and one `WebAssembly.promising(exports1['wasi:cli/run@0.2.0#run'])`
(the run export). Minimal JSPI shape.

Environment: **Node v26.5.0** (stable global `WebAssembly.Suspending`;
no flag required), **jco 1.15.3**, **wasmtime 47.0.2** (homebrew, used
only for M14-verify reference — jco+Node runs the reproducer in this
milestone), **rustc 1.97.1** stable with **wasm32-wasip2**, **tokio
1.51.0** (pinned to match the session component and M14-verify).

## Empirical results

All timestamps are guest-side `Instant::now()` unless noted. Marker
target deadline is 500 ms after the marker's first poll.

| Config | `marker POLLED-FIRST` | `recv returned` | **`marker FIRED`** | `block_on returned` | Marker delay vs 500 ms |
|---|---:|---:|---:|---:|---:|
| (α) Native (`cargo run`), `std::thread::sleep(5000)` recv | 17 µs | 5060 ms | 5060 ms | 5116 ms | **+4558 ms** |
| (β) jco default sync-mode + Node | 30 ms (of run) | 81 ms (returned 0 — Promise ignored) | *never (guest exits at 132 ms, before deadline)* | 132 ms | *N/A — invalid control* |
| (γ) **jco `--async-mode jspi --async-imports 'fake:host/blocking-io@0.1.0#recv'`** | 30 ms | 5082 ms | **5083 ms** | 5135 ms | **+4581 ms** |

Verbose (γ) transcript (as printed):

```
[driver] WebAssembly.Suspending present
[driver] invoking run.run() at wall t=25.0ms
[h8] start t=0ms
[h8] marker POLLED-FIRST t=29.394417ms
[h8] calling blocking recv(5000) at t=80.366375ms
[host] blocking-io.recv(5000) called at t=107.0ms; awaiting setTimeout…
[host] blocking-io.recv resolving after 5001.1ms
[h8] recv returned 42 at t=5.082188542s
[h8] marker FIRED t=5.083612208s
[h8] post-recv drain done at t=5.135067458s
[h8] block_on returned t=5.13559725s
[driver] run.run() returned undefined after 5137.5ms
```

Notes on config (β): jco 1.15.3 has only `--async-mode sync | jspi`
— it does not expose an asyncify wrapper for custom imports. In
sync-mode, the guest call to `recv(5000)` receives 0 (zero-initialized
return slot) synchronously; the JS Promise is orphaned and resolves
after the guest has already exited. This IS what the M14-verify-jco
Config C ("Node + default transpile") observed for the WASI-only
variant1 shape — bare tokio's own timers work correctly under jco's
default (via `preview2-shim`-driven wasi:io/poll) — but it is not a
control for a real suspending non-WASI import. Only JSPI (γ) or an
explicit asyncify wrapper (unavailable in this jco version) can drive
a Promise-returning JS import to actual completion; the sync-mode row
is included for transparency but does not bear on the H8 question.

## Verdict: **H8 CONFIRMED**

Under jco+Node with `--async-mode jspi` and the fake recv marked as
`--async-imports`, the marker task fires **at recv+ε (~1 ms after recv
resolves)**, not at the marker's actual 500 ms deadline (~530 ms
guest-time). The delay of **+4581 ms vs the marker's own deadline**
is inside the noise of the recv's 5000 ms sleep — the marker's timer
wheel entry stays dormant while the wasm task stack is JSPI-suspended,
and fires only when scheduling resumes.

The wheel is *not* frozen (deadline-shifted by suspension duration):
were the wheel frozen, marker would fire at `~530 ms guest + 5000 ms
suspension = ~5530 ms`. It fires at ~5083 ms, i.e. ~1 ms after
resumption. That means tokio's wheel is deadline-comparison-based
against `Instant::now()`, which continues advancing correctly under
JSPI; the wheel just isn't polled. When scheduling resumes, the wheel
immediately sees "deadline was 530 ms, now is 5082 ms, fire".

Comparison with the native control (α) — `std::thread::sleep(5000)`
on the only thread of a current-thread runtime — gives an
almost-identical +4558 ms delay. The mechanism is the same:
**single-threaded scheduler cannot poll while its one thread is
occupied**, whether that occupation is native `thread::sleep` or
JSPI-suspension. The two match to within ~23 ms of runtime overhead
differences.

## What M15 implementation should target

The confirmed mechanism dictates the fix shape. Tokio's wheel is
correctly-advancing-but-unpolled during JSPI suspension; the fix is
"give the scheduler CPU time even during external-Promise waits".
Since the wasm task stack is atomic under JSPI (there is no way to
run other guest code while it is suspended), the CPU-time injection
must come from either avoiding the suspension entirely OR splitting
the read_loop into a shape where it doesn't hold the stack:

1. **Non-blocking recv semantics** (M13/M14 §H8 option 1). Change
   `zenoh:host/websocket#[method]socket.recv` to
   `recv: func() -> option<list<u8>>` (or `list<u8>` that is empty when
   no data). Upstream's `read_loop` polls the queue synchronously; when
   empty, sleeps via `tokio::time::sleep(1ms)` before retrying. The
   Sleep is a wasi:io/poll subscription that jco's preview2-shim
   correctly drives via `setTimeout`, so the wasm suspends via
   *tokio's own* poll (which was already validated on-time by
   M14-verify-jco Configs C-F). This is invasive — needs a coordinated
   change to `ws-browser-component`, `host-impl/websocket.js`, and
   upstream's `read_loop` (either an upstream patch or a wasm-only
   fork of `zenoh-transport-websocket`).

2. **Bounded suspension pump** (M14's `session.pump(park-ms)` gets us
   the shape; the missing piece is *keeping the pump's stack alive
   without the pump also being blocked on read_loop*). Concretely: run
   the pump inside a `tokio::spawn`ed detached task whose only
   scheduler-time consumer is `tokio::time::sleep`, and drive it from
   JS via a separate WIT-export call that returns *immediately* after
   posting a wake to the runtime handle — never entering `block_on`.
   Would need a `Runtime::handle().wake_by_ref()` shim, which patch
   0023 does not currently expose. Cheaper than option 1 (~50 LOC of
   patches vs several hundred), but does not eliminate the fundamental
   1-second-suspend windows during which no in-wasm code runs.

3. **JS-side wake injection for read_loop** (option 2 from M14 doc's
   H8 §). Every ≤1 s, the JS wrapper posts a synthetic "wake" frame to
   the WebSocket's client-side inbound queue so `socket.recv` resolves
   on demand. read_loop then polls, sees a discardable wake frame,
   discards it, and re-enters recv. This gives the scheduler ~1 s
   maximum blocked windows, short enough that the router's 10 s
   KeepAlive lease survives. The wake frame is discarded client-side
   so no cooperation from the router is needed. Bounded-pump on the JS
   side only; needs no patches to upstream Zenoh or the ws-browser
   component. Estimated ~30 LOC in `host-impl/websocket.js` +
   `session.ts`.

4. **WASI Preview 3 track**. Preview 3's native `async` / `future` /
   `stream` primitives replace polling entirely; the entire H8 class of
   problems disappears once the wit-component ecosystem consumes them.
   Long-term correct answer; not shippable in the M15 timeframe.

Recommendation for M15: **investigate option 3** as the fastest bounded
fix. Option 1 is the correct-in-principle answer but ships slowest.
Option 2 is a mid-tier fallback that keeps M14's pump architecture
alive at the cost of continuing to eat ~200 ms every 500 ms of guest
CPU.

## Zenoh-specific behaviour this reproducer does NOT capture

Deliberately isolated to keep the signal clean, but the following
factors could add secondary pathology in the real cross-session
run:

- **Read/write loop pair**. Upstream's per-link `read_loop` and
  `write_loop` share the Application scheduler. The reproducer has only
  one suspending call at a time; the real run has read_loop suspended
  on recv while write_loop wants to send a KeepAlive. If write_loop's
  `socket.send` is *also* jco-marked as `--async-imports`, its call
  from a task the scheduler cannot poll (because the scheduler is
  frozen behind read_loop's suspension) never fires. This compounds
  H8 but does not create a new mechanism.
- **Keep-alive tracker task**. Registered via `tokio::spawn` inside
  `TransportUnicastLowlatency::open` (or `TransportUnicastUniversal`
  depending on transport shape). Its `sleep_until(next_keepalive)`
  is a wheel entry that H8 kills the same way as the marker in this
  reproducer. Reproducer's marker task is a faithful proxy for
  keep-alive tracker.
- **Router-side lease-expiry**. 10 s hard-coded in `zenoh-transport`.
  The reproducer does not include the router; H8 confirmation here
  is host-side-only. Real e2e observes router-side lease expiry
  triggering transport close, which then propagates back as
  connection reset. The reproducer captures the wasm-side mechanism;
  the router's response to the wasm-side stall is a downstream
  consequence, not a separate hypothesis to test.
- **`futures_executor::block_on` orphan Sleeps** (§H9 in M13). M14
  eliminated this by moving Session.open onto `Runtime::block_on`;
  the reproducer's guest uses `Runtime::block_on` exclusively, so the
  orphan-Sleep pathology is out of scope here. If a real M15 fix leaves
  H9 intact somewhere, it is a separate follow-up.
- **JSPI stack accounting under wasip2 threads-enabled**. The
  reproducer runs on wasip2 no-threads (as the session component does
  in production). A hypothetical wasip2-with-threads variant might
  side-step H8 by putting read_loop on its own scheduler thread; this
  is not testable in the reproducer without changing the target.

## File manifest

- `crates/m15-verify-h8-reproducer/Cargo.toml` — standalone-workspace
  manifest, tokio 1.51.0 pinned, wit-bindgen 0.30 (wasm target only).
- `crates/m15-verify-h8-reproducer/wit/reproducer.wit` — 27-line WIT
  package `fake:host@0.1.0` defining `interface blocking-io` and
  `world reproducer`.
- `crates/m15-verify-h8-reproducer/src/bin/variant-h8.rs` — ~70-line
  guest with cfg-gated native stub and wasm32 wit-bindgen bindings.
- `crates/m15-verify-h8-reproducer/host-impl/blocking-io.mjs` —
  ~20-line JS impl (top-level `export async function recv`).
- `crates/m15-verify-h8-reproducer/driver/main.mjs` — Node driver
  taking transpile-dir as argv[2]; awaits `run.run()`.
- `crates/m15-verify-h8-reproducer/scripts/m15-verify-h8-e2e.sh` —
  cargo run (native α), cargo build wasm, jco transpile ×2, Node
  driver ×2 (β, γ). All-in-one runner.
- `docs/milestone-15-verify-h8.md` — this file.
- Workspace root `Cargo.toml` — one added `exclude` entry for the new
  crate (doc-only workspace hygiene, same shape as m14-verify).

## Related documents

- `docs/milestone-14-net-zruntime-pump.md` — M14 partial-ship, §H8
  confirmed as the blocker. M15's reproducer target.
- `docs/milestone-14-verify-unpark.md` — H6 refutation on bare tokio +
  wasmtime.
- `docs/milestone-14-verify-jco.md` — H7 refutation on bare tokio +
  jco + Node. Note: variant1 there has no custom async import; this
  M15 reproducer adds exactly that missing piece.
- `docs/milestone-13-stall-investigation.md` — H8 original formulation
  (§H8 candidate); H4 the confirmed router-side symptom.
- `crates/m14-verify-reproducer/` — the sibling reproducer this crate
  parallels in shape. M14-verify tested tokio-side; M15-verify tests
  the jco-host-import-side of the same interaction.
