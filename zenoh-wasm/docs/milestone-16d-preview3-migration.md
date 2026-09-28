---
milestone: M16d-preview3-migration
date: 2026-07-31
topic: foundation
status: design-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M15-net-zruntime-distributed-pubsub
followup_milestones:
summary: |
  WASI Preview 3 migration plan (design only) — characterizes what a
  migration from the current Preview-2-plus-JSPI stack to Preview 3
  native async would look like, piece-by-piece against the M11-M15
  chain. Estimates ~250 LOC of workaround becomes deletable (patch
  0025's `yield_now`, host-impl wake injection, `PortableLink` retry
  loop, the `session.pump` WIT export). Blocker is Rust-side
  `cargo-component` + `wit-bindgen` maturity for the async recv path;
  realistic production window is Q1-Q2 2027.
---
# Milestone 16-d (part B) — WASI Preview 3 migration plan

Status: **design only**. This document characterizes what a migration
from our current Preview-2-plus-JSPI stack to WASI Preview 3 native
async would look like, what LOC becomes deletable, which pieces of
the M11-M15 chain would survive, and where the tools/spec still lag.
No code is landed in this milestone; the changes described here are
staged for a future M17+ when the Rust toolchain fully catches up.

The design is anchored to the state of the ecosystem as of
2026-07-31. WASI 0.3.0 shipped 2026-06-11; the M15 workaround chain
was landed 2026-07-30 against a still-Preview-2 toolchain because the
Rust guest generator and jco output paths for Preview 3 async
components are only just crossing the "usable for a real project"
bar. This document tracks that gap and describes the mechanical
revert plan once the bar is crossed.

---

## Contents

1. Executive summary
2. Feature comparison: Preview 2 + JSPI-wake vs. Preview 3 native async
3. The M15 → Preview 3 delta (piece-by-piece)
4. LOC deletable when Preview 3 lands
5. Migration path (WIT, host-impl, session-component, wrapper)
6. Toolchain readiness
7. Timeline estimate
8. What survives from the M11-M15 chain
9. Risks + open questions

---

## 1. Executive summary

- **WASI 0.3.0 shipped 2026-06-11.** `future<T>` and `stream<T>` are
  first-class WIT types with a formal Canonical ABI. Wasmtime 43+
  and jco 1.20 both pass upstream P3 tests. The spec is technically
  final for the async-import primitives we need.
- **On Node.js**, jco 1.20 emits ES modules that back Preview 3
  async imports with native JS `async` functions on top of a shipped
  Preview-Three-Shim package. `--async-mode jspi` is preserved only
  as the Preview-2-era bridge for legacy sync-wrapped-suspending
  imports — Preview 3 does not need JSPI on the recv path.
- **Result if we migrated today**: patch 0025 (the `yield_now` in
  `read_loop`) becomes deletable; the JS-side wake injection in
  `runtime/host-impl/websocket.js` becomes deletable; the
  `PortableLink::read` would-block retry loop becomes deletable; the
  `session.pump(park-ms)` WIT export becomes deletable. Net: ~250
  LOC of workaround gone, plus a ~30-50% simplification of
  `session.ts`'s lifecycle.
- **Blocker.** The Rust-side story (`cargo-component` + `wit-bindgen`)
  supports async in principle but our specific dependency graph
  (patched Zenoh transport calling into a `future<T>` recv) has not
  been proven end-to-end. `wit-bindgen`'s `inter-task-wakeup` feature
  is where the hard-earned M15 chain would be replaced; there's no
  turnkey example that shows a Zenoh-shaped transport using it. We
  estimate an M17 spike (~1-2 weeks) is what closes that gap.
- **Timeline.** Realistic production-adoption window on Node.js +
  browsers is **Q1-Q2 2027** — after WASI 1.0 stabilizes, after the
  Rust binding generator's async surface has one or two full release
  cycles of hardening on long-lived streams, and after the browser
  vendors ship native Component Model runtimes (currently
  pre-implementation). Between now and then, the M15 workarounds are
  the pragmatic path.

---

## 2. Feature comparison: Preview 2 + JSPI-wake vs. Preview 3 native async

| Property                              | Preview 2 + JSPI + M15 wake            | Preview 3 native async                       |
|---------------------------------------|----------------------------------------|----------------------------------------------|
| Async WIT signature for recv          | `recv() -> result<option<list<u8>>, ws-error>` (sync WIT, wrapped in `WebAssembly.Suspending` by jco) | `recv() -> future<result<list<u8>, ws-error>>` (native async, `stream<u8>` even better) |
| Guest calls suspend model             | Wasm stack frozen for JSPI suspend duration; tokio's timer wheel not polled | Guest task suspended at CM task boundary; other guest tasks (including tokio-driven ones) continue to make progress |
| Cancellation                          | Manual: close the underlying JS `Socket`, hope the pending Promise resolves | Native: drop the `future<T>` / close the `stream<T>`; the ABI signals cancellation to the host |
| Backpressure                          | None — the JS Socket buffers unboundedly | Built into `stream<T>` via buffer-full / buffer-empty signals in the Canonical ABI |
| Wake injection                        | 800 ms `setInterval` per Socket resolving pending `_pendingResolve` with `None` | Not needed — the CM scheduler and the host runtime cooperate natively |
| `yield_now` in read/write loops       | Patch 0025 (cfg(wasm)): explicit `tokio::task::yield_now().await` after every read/write batch | Not needed — awaiting an async import in the loop naturally yields |
| Pump export                           | `session.pump(park-ms)` + `setInterval` in JS drives one iteration of the tokio scheduler every 500 ms | Not needed — the CM host runs guest tasks whenever a `future<T>` they awaited resolves |
| Would-block loop in `PortableLink`    | `LinkError::Other("would-block")` → `yield_now` → retry | Not needed — sentinel-`None` disappears; recv either returns bytes or completes with a `stream<T>` end |
| Nested `block_on` audit               | Patches 0016 / 0017 / 0023 to fix nested `block_in_place` deadlocks | Not needed — no more `block_on` in the guest at all; async is native |
| Per-Session concurrency mutex         | `AsyncMutex` in `session.ts` serializes overlapping JSPI suspends to avoid instance-level starvation | Not needed — the CM subtask model has real concurrency at the ABI |
| Bundle size cost of workarounds       | +842 B (patch 0025 code) + ~50 lines JS wake injection + ~30 lines PortableLink loop + `AsyncMutex` (~150 lines) | 0 |
| CPU cost at idle (measured)           | 0.0 – 0.1 % on Node (M15 §"CPU cost of wake injection") | 0 % (no timer) |
| Cross-session pub/sub reliability     | 25/25 samples over 7.5 s with `pump: true`; degrades to 0/25 without | Native — no opt-in flag needed |

Preview 3's model has parity or better on every axis. The M15 stack
is not a stopgap in the sense of "worse than the correct answer" —
it's a stopgap in the sense of "the correct answer's implementation
doesn't exist yet in a form we can ship."

---

## 3. The M15 → Preview 3 delta (piece-by-piece)

### 3a. Patch 0025 — `yield_now` in `read_loop` + `write_loop`

**What it is.** Two `#[cfg(target_family = "wasm")]`-gated
`tokio::task::yield_now().await` calls inserted after successful
read/write branches in
`io/zenoh-transport/src/unicast/universal/link.rs`. Purpose: hand
control back to the tokio scheduler so the timer wheel has a chance
to advance between JSPI-suspending recv calls under heavy traffic.

**What Preview 3 replaces it with.** Nothing. Awaiting a real async
import (`future<T>` recv) is itself a scheduler yield in the CM async
model. The tokio timer driver polls between subtask completions
without needing a manual yield.

**Delete plan.** Remove the patch file, drop it from the patch chain
list in `docs/milestone-8-publish-checklist.md` and CI scripts.
Delta: -57 patch lines, +0 upstream source lines.

### 3b. JS-side wake injection (`runtime/host-impl/websocket.js`)

**What it is.** Per-Socket `setInterval(WAKE_INTERVAL_MS=800)` that
resolves any pending recv Promise with `undefined`. The guest then
sees `Ok(None)`, and (via `PortableLink::read`) yields and retries.
Overrides via `ZENOH_WAKE_INTERVAL_MS` env var, module-level
`setWakeIntervalMs()` export.

**What Preview 3 replaces it with.** Nothing. The recv function
becomes an async import that resolves only when a WebSocket message
actually arrives (or the future is dropped, which cancels the
subscription). No sentinel `None`, no wake tick.

**Delete plan.** Remove `_wakeInterval`, `_pendingResolve`,
`_onClose`/`_onError`/`close` cleanup for the wake timer,
`setWakeIntervalMs`/`getWakeIntervalMs`/`WAKE_INTERVAL_MS`. The
`Socket` class shrinks by ~50 lines. Its behavior collapses to
"queue inbound frames; hand the next one to the async import when
called."

### 3c. `PortableLink::read` / `read_exact` would-block loop
(`crates/zenoh-wasm-link-external/src/adapter.rs`)

**What it is.** wasm-cfg-gated loop: on `LinkError::Other("would-block")`,
`yield_now`, retry. Absorbs the wake-injected `None` sentinel so it
does not tear down the transport link.

**What Preview 3 replaces it with.** The whole notion of a
"would-block" magic string vanishes. `PortableLink::read` becomes a
straight `stream.next().await` or `future<T>.await`.

**Delete plan.** Remove the wasm-cfg loop; keep the native branch
byte-identical. Adapter simplifies from ~200 lines to ~50.

### 3d. `session.pump(park-ms)` WIT export + JS interval driver
(`wit/session.wit`, session-component, `session.ts`)

**What it is.** An opt-in WIT method exposed by the session component
(currently `pump(park-ms: u32) -> result<_, session-error>`). The JS
wrapper starts a `setInterval(500ms)` that calls it. Inside the
method, we `ZRUNTIME_POOL.block_on(&ZRuntime::Application, ...)` for
`park-ms` and drive one iteration of the scheduler. **Required** for
cross-session pub/sub in the M15 world.

**What Preview 3 replaces it with.** Nothing. The CM host runs guest
tasks whenever a `future<T>` they awaited resolves; there is no
scheduler-drive gap to plug.

**Delete plan.** Remove the WIT export, the session-component impl,
the `startPump()` / `stopPump()` methods on the wrapper. Drop the
`pump` option from `Session.open`. Delta: ~120 lines across three
files, and one WIT surface method disappears.

### 3e. Nested `block_on` + `block_in_place` fixes (patches 0016,
0017, 0018, 0023)

**What they are.** Patches that make Zenoh's transport spawn paths
wasm-safe by removing nested `block_in_place` calls that deadlock
JSPI reentry, and add a wasm-aware `Runtime::block_on` primitive.
Together they land the "session opens in 55 ms, not 10 s" behavior.

**What Preview 3 replaces them with.** Preview 3 eliminates the
underlying pattern. In an async CM guest there is no `block_on` at
all — the guest's top-level export is itself async, and every I/O
call is an async import. The nested-runtime problem is a
Preview-2-era artifact of pretending sync WIT bindings are sync when
they're actually JSPI-wrapped async.

**Delete plan.** Ambivalent. Patches 0016-0018 also cover a handful
of native-target correctness issues (Windows Instant handling in
0018, spawn-blocking use on wasm in 0017, nested-block_on audit
findings in 0016) that survive independently of the CM async story.
Recommendation: keep the native-relevant hunks, drop the wasm-only
hunks. Net: ~40% of these patches deletable, 60% still relevant.

### 3f. Per-Session `AsyncMutex` concurrency guard
(`src/session.ts`, M10-interim)

**What it is.** JS-side mutex serializing overlapping suspending
calls to avoid two-in-flight JSPI suspends starving each other on
the shared wasm instance.

**What Preview 3 replaces it with.** The CM subtask model gives
first-class concurrency at the ABI. Multiple in-flight `future<T>`
calls are the design; they don't starve each other because the
scheduler tracks them as separate subtasks.

**Delete plan.** Remove `AsyncMutex`, the `withSessionLock` wrapper,
`debugConcurrency` / `strictConcurrency` options. Keep the option
API for one release cycle marked deprecated (some consumers may
still reason about it in tests). Delta: ~180 lines gone, 5 files
simplified.

---

## 4. LOC deletable when Preview 3 lands

Rough accounting on the current worktree (all `#[cfg(target_family
= "wasm")]`-only unless noted):

| Piece                                                       | Files touched | Approx LOC deletable |
|-------------------------------------------------------------|---------------|---------------------:|
| Patch 0025 (`yield_now` in read_loop / write_loop)          | 1 patch       | 57 (patch file)      |
| `PortableLink::read` / `read_exact` wasm loop               | 1 rust        | 60                   |
| `runtime/host-impl/websocket.js` wake infra                 | 1 js          | 80                   |
| `session.pump(park-ms)` WIT export + guest impl + JS driver | wit + rust + ts | 140                |
| `AsyncMutex` + `withSessionLock` + concurrency options      | 5 ts          | 200                  |
| Patches 0016 / 0017 / 0018 / 0023 (wasm-only hunks)         | 4 patches     | ~180 (of ~300 total) |
| **Total deletable at Preview 3 cutover**                    |               | **~700**             |

Of the 25 upstream patches (0001-0023 + 0025), between **4 and 6**
become fully redundant (0022, 0023, 0025, and the wasm-cfg pieces of
0016 / 0017 / 0018). The other 18-20 patches — feature-gates,
platform-cfg gates, dead-code cleanups, socket2/link-commons
featureset patches — are still required regardless of the async
model, because they gate wasm compilability of upstream Zenoh at
all. Preview 3 does not change that upstream ships with a lot of
native-only code paths.

---

## 5. Migration path (WIT, host-impl, session-component, wrapper)

Ordered by dependency:

### Step 1 — WIT (add `future` / `stream` types)

`wit/deps/host/websocket.wit` today:

```wit
interface websocket {
    recv: func() -> result<option<list<u8>>, ws-error>;
    send: func(bytes: list<u8>) -> result<_, ws-error>;
    close: func();
}
```

Preview 3 shape (two candidate designs):

```wit
// Option A: async import returning a future
interface websocket {
    recv: async func() -> result<list<u8>, ws-error>;
    send: async func(bytes: list<u8>) -> result<_, ws-error>;
    close: func();
}

// Option B: full stream (preferable for high-throughput links)
interface websocket {
    open: func() -> tuple<stream<list<u8>>, stream<list<u8>>>;  // recv, send
    close: func();
}
```

Option A is a minimal shift — one modifier (`async`) per method, no
new resource shapes. Option B is more idiomatic Preview 3 but
requires rewriting `PortableLink` to consume/produce streams instead
of one-frame-at-a-time reads. Recommended: land Option A first, then
consider Option B when we have real backpressure requirements (M18+).

### Step 2 — Host-impl (`runtime/host-impl/websocket.js`)

Rewrite to expose an async function instead of a sync-wrapped-suspending
one:

```js
// Preview 2 (today):
export const websocket = {
    Socket: class { async recv() { /* ... resolves later ... */ } },
};

// Preview 3 (target):
export const websocket = {
    Socket: class {
        async recv() {
            // returns a Promise<Result<Uint8Array, WsError>>
            // no more _pendingResolve, no wake, no sentinel None
        }
    },
};
```

jco 1.20's Preview-Three-Shim wires the async function directly into
the guest's `future<T>` recv without any JSPI wrapping. Delete
`_wakeInterval`, `_pendingResolve`, `setWakeIntervalMs`,
`getWakeIntervalMs`.

### Step 3 — Session component (`crates/zenoh-wasm-session-component`)

Regenerate bindings with a `wit-bindgen` version that supports
async. Update the impl to consume `future<T>` / `stream<T>` types
from the recv side; `wit-bindgen`'s `async-spawn` feature gives us
`wit_bindgen::spawn()` for launching guest-side subtasks.

Delete the pump export impl. Delete the wasm-cfg
`Runtime::block_on(&ZRuntime::Application, ...)` wrappers around
each export (top-level export is itself `async` now, so tokio
scheduler-drive is native).

### Step 4 — Wrapper (`crates/zenoh-wasm-npm-package/src/session.ts`)

Delete `startPump()`, `stopPump()`, the `pump` option. Delete
`AsyncMutex` and `withSessionLock`. Delete `debugConcurrency` /
`strictConcurrency` after one deprecation cycle.

Rewire `Session.open` to use jco's Preview 3 output (drop `--async-mode
jspi` from the transpile invocation; keep only `--async-imports` for
the async host imports).

### Step 5 — Upstream patch revert

Drop patch 0025 from the patch list. Split patches 0016 / 0017 / 0018
/ 0023 into native-hunk-only and wasm-hunk-only variants; drop the
wasm-only variants. Ship the trimmed patch chain.

### Step 6 — E2E regression sweep

Re-run all 15 round-trips from M15 §"Prior-round-trip regression
outcomes". Any that regress signal a piece of the M15 chain we
mistakenly assumed was Preview-3-obsolete. Add any regressions found
back as thin Preview-3-native equivalents.

---

## 6. Toolchain readiness

Snapshot as of 2026-07-31, informed by the WASI Subgroup meeting
notes and the wasmCloud community launch coverage of jco 1.20 (May
2026):

| Tool                    | P3 status                                                | Blocker for us? |
|-------------------------|----------------------------------------------------------|-----------------|
| **wasm-tools**          | `future<T>` / `stream<T>` in the WIT parser + Canonical ABI validator since the P3 release train | No — ready |
| **wit-bindgen (Rust)**  | Async guest + host generators shipped; `async-spawn` and `inter-task-wakeup` are opt-in features. Long-lived stream hardening still called out as a work-in-progress | **Yes** — our recv path is a long-lived stream. Needs one-two release cycles of hardening before we bet the transport on it |
| **cargo-component**     | Emits P3-shaped components via wit-bindgen features; no dedicated `wasm32-wasip3` target yet — components still built as `wasm32-wasip2` cdylib with P3 shape coming through WIT imports | Partial — usable, but the build story is not as clean as `wasm32-wasip3` will eventually be |
| **wasmtime**            | WASI 0.3 preview in 37 (Feb 2026); RC in 43 (Mar 2026); 46+ defaults P3 on. Reference native async host runtime | No — well ahead of us |
| **jco 1.20**            | Passes all 46 upstream Wasmtime P3 tests. Ships Preview-Three-Shim package (2026-05-27). Emits ES modules from Rust/Python P3 components today | No — ready for our shape |
| **jco `--async-mode jspi`** | Marked EXPERIMENTAL in transpile docs. Retained as Preview-2-era bridge for legacy sync-wrapped-suspending imports. Preview 3 output does not require it | No — we can drop it |
| **Node.js JSPI**        | JSPI reached W3C Phase 4 (Apr 2025), shipped in Chrome 137 / Firefox 139 / Node 25. Still available if we want it | Not required for P3 recv path |
| **Browser-native CM**   | Not shipped in any engine yet. Part of the CM 1.0 program | Blocker for **native** in-browser P3, but jco's ES-module output runs in browsers today |

**Bottleneck ranking for our shape:**

1. `wit-bindgen`'s long-lived-stream hardening (in progress; likely
   Q3 2026).
2. `cargo-component`'s `wasm32-wasip3` target (nice-to-have; the
   `wasm32-wasip2` + WIT-P3-shape route works but is not as clean).
3. Rust ecosystem maturity for the "Zenoh-shaped transport calls
   into `future<T>` recv" pattern — no turnkey example yet. This is
   what an M17 spike would build.

Not on the critical path: wasmtime, jco, wasm-tools, Node.js JSPI,
V8 JSPI. These are all ahead of where we need them.

---

## 7. Timeline estimate

Rough, in quarters:

| Window            | State of the world                                                    | Our recommended posture               |
|-------------------|-----------------------------------------------------------------------|---------------------------------------|
| **Now (Q3 2026)** | WASI 0.3.0 shipped; wit-bindgen async usable but stream hardening in flight | Ship M15 stack; open M17 spike to prototype a P3 recv against wit-bindgen async |
| **Q4 2026**       | `wit-bindgen` stream hardening lands; jco 1.21+ smooths JS authoring | Land M17 prototype; measure LOC saved; start writing the migration guide |
| **Q1 2027**       | WASI 1.0 stabilization window; sync-call overhead reduction lands    | Land M18: full Preview 3 cutover on Node.js. Ship a `0.2.0-alpha.1` on P3 native async |
| **Q2 2027**       | Browser vendors ship native Component Model (candidate — no vendor commitment yet) | If native browser CM lands, deprecate the jco-ES-module path for browsers |
| **Q3+ 2027**      | CM 1.0 stable; multiple production consumers on P3               | Delete deprecated JSPI paths; ship a `1.0.0` |

**Big caveats:**

- The 2027 dates assume browser vendors ship native CM within the
  next 12 months. If that slips (likely), the migration still
  happens on Node.js + Deno + Bun where jco output runs; the
  browser story stays on jco-ES-modules-in-a-bundler indefinitely.
- The 2027 dates assume Zenoh upstream absorbs some of the wasm-cfg
  patches we currently carry, at least the ones that survive
  independently of async. If not, our patch-chain-maintenance cost
  stays roughly constant.

---

## 8. What survives from the M11-M15 chain even after Preview 3

Preview 3 obsoletes the async workarounds but not the featureset,
platform, and compile-gate patches. Concretely:

**Fully deletable when P3 lands** (call this set S1):

- `patches/0022-zenoh-runtime-wasm-handover.patch` — ZRuntime pool
  handover, needed because block_on-on-wasm was broken. Preview 3
  removes block_on entirely.
- `patches/0023-zenoh-runtime-wasm-block-on.patch` — the wasm-safe
  block_on primitive. Same reason.
- `patches/0025-zenoh-read-loop-yield.patch` — the yield insertion.
  Native async removes the need.
- The wasm-only hunks of patches 0016 / 0017 / 0018 — nested-block_on
  and spawn-blocking fixes. Same reason.

**Still needed** (call this set S2):

- `patches/0001-zenoh-runtime-wasm-featureset.patch` — feature-gates
  the tokio runtime pieces upstream doesn't build on wasm.
- `patches/0002-zenoh-util-wasm.patch` — wasm-cfg for zenoh-util.
- `patches/0003-zenoh-link-commons-wasm-featureset.patch` — same
  story for link-commons.
- `patches/0004-zenoh-task-wasm-featureset.patch` — task crate wasm
  feature-gates.
- `patches/0005-zenoh-transport-wasm-featureset.patch` — transport
  crate wasm cfg.
- `patches/0006-zenoh-ext-wasm-featureset.patch` — ext crate wasm cfg.
- `patches/0007-zenoh-link-external.patch` — the whole "external link"
  abstraction, required for zenoh-wasm's link-injection model.
- `patches/0008-socket2-wasm-cfg.patch` — socket2 needs wasm cfg.
- `patches/0009-zenoh-sync-wasm-event-listener.patch` — event-listener
  crate has no wasm-safe primitive; patch provides one.
- `patches/0010-zenoh-plugin-trait-wasm.patch` — plugin trait
  wasm-cfg.
- `patches/0011-zenoh-orchestrator-scouting-wasm.patch` — scouting
  wasm cfg.
- `patches/0012-zenoh-session-drop-wasm-fix.patch` — session drop
  ordering on wasm, correctness fix.
- `patches/0013-zenoh-link-external-canonical-key.patch` — canonical
  key for external link lookup.
- `patches/0014-zenoh-orchestrator-scouting-bail-refinement.patch` —
  scouting exit-path refinement.
- `patches/0015-zenoh-wasm-dead-code-cleanup.patch` — cleanup.
- `patches/0019-zenoh-per-session-external-registry.patch` —
  per-session external-link registry for multi-session isolation.
- `patches/0020-zenoh-session-close-wasm-fire-and-signal.patch` —
  wasm-safe close-async primitive.
- `patches/0021-zenoh-orchestrator-peer-mode-wasm.patch` — peer-mode
  wasm cfg.
- Native-only hunks of patches 0016 / 0017 / 0018 — genuine
  cross-platform correctness fixes.

So ~18-20 patches survive; ~4-6 patches disappear or shrink
substantially. The maintenance-burden reduction from Preview 3 is
real but not existential — the patch-chain-of-featureset-gates
persists.

**What also survives** (from the wrapper side, non-patch):

- Auto-reconnect state machine (M8) — CM async doesn't obsolete
  "the WebSocket died, reopen the raw session, re-declare
  subscriptions." That logic is above the transport layer.
- `closeWithAck` application-layer goodbye (M9-close-ack) — this
  is a query/reply protocol on top of Zenoh, not a wasm-async issue.
- Auto WebSocket preconnect / registration (M6/M7) — the wrapper
  still needs to open the WebSocket and hand it to the host-impl
  before session.open runs.
- Async iterable ergonomics for Subscription / Queryable /
  ReplyStream (M8-wrapper) — these are TypeScript surface
  conveniences, orthogonal to CM async.
- Bundle-size optimizations (M8-size) — the wasm-strip + wasm-opt
  -Oz pass survives; Preview 3 might grow the guest slightly
  (subtask state machinery) but nothing about size optimization is
  Preview-2-specific.

---

## 9. Risks + open questions

- **`wit-bindgen` long-lived stream hardening.** Our recv path is
  the canonical "long-lived stream under load" case that the
  wasmCloud P3 write-up called out as still being hardened. If it
  regresses in the direction of "streams drop frames under
  backpressure," we're worse off than the M15 wake stack. Mitigation:
  M17 spike must include a soak test that mirrors M11's `M11_TARGET
  =25`-sample cross-session sweep.
- **`--async-mode jspi` might disappear.** The jco docs mark it
  EXPERIMENTAL; a future release might deprecate or remove it. If
  M18 slips past that removal, our current alpha builds will need
  to move to Preview 3 as a hard requirement rather than a choice.
  Mitigation: track jco release notes; pin jco version in
  `scripts/regen-runtime.sh`.
- **Browser-native CM slippage.** No vendor has committed to a
  ship date. If it slips past 2027, we stay on jco-ES-modules
  indefinitely on the browser side. That's not a regression — we're
  on jco-ES-modules today — but it caps the addressable "run
  natively without a bundler" story.
- **Rust `wasm32-wasip3` target.** `cargo-component` doesn't ship
  a dedicated P3 target yet. If the P3 shape leaks into the wasip2
  ABI in ways that surprise the build system, we may see cryptic
  errors. Mitigation: build against a known-good `cargo-component`
  version and pin it.
- **Zenoh upstream posture on CM.** The upstream project has no
  stated position on Component Model async. If our M18 needs to
  upstream any of the "async-native" hunks, they'll go through the
  same review cycle we've already been navigating for the wasm-cfg
  patches. Mitigation: keep the wasm-only pieces isolated in our
  patch chain, don't try to upstream P3 async changes until
  upstream shows interest.
- **AsyncMutex regressions.** The M10-interim guard exists because
  a specific class of concurrent-call bug caused silent hangs.
  Preview 3's subtask concurrency should obviate it, but any bug
  in the subtask scheduler on the guest side would re-surface the
  hang. Mitigation: keep the concurrency-guard code around behind
  a deprecation warning for one release cycle post-migration; add
  a diagnostic-only mode that logs concurrent-call sites even
  after the mutex is removed.

---

## 10. Deliverable summary

This document. No code changes. No CHANGELOG entry (the migration
is not consumer-facing until M18).

The plan is: ship M15 through M16-x on the current Preview 2 +
JSPI stack; open M17 as a scoped spike to prototype a Preview 3
recv end-to-end (target: Q4 2026); land M18 as the full cutover
(target: Q1 2027); publish `0.2.0-alpha.1` on native Preview 3
async once the cutover ships.

## References

- WASI 0.3 release notes — https://wasi.dev/releases/wasi-p3
- WASI roadmap — https://wasi.dev/roadmap
- Bytecode Alliance — Road to Component Model 1.0 —
  https://bytecodealliance.org/articles/the-road-to-component-model-1-0
- Component Model — Canonical ABI reference —
  https://component-model.bytecodealliance.org/advanced/canonical-abi.html
- wasmCloud — Async Components on WASI P3 —
  https://wasmcloud.com/blog/wasi-p3-on-wasmcloud/
- wasmCloud community meeting notes (jco 1.20 / P3 launch) —
  https://wasmcloud.com/community/2026-05-27-community-meeting/
- jco transpiling docs (`--async-mode jspi`) —
  https://bytecodealliance.github.io/jco/transpiling.html
- Rust Project Goals — Wasm Components 2026 —
  https://rust-lang.github.io/rust-project-goals/2026/wasm-components.html
- JSPI proposal Overview —
  https://github.com/WebAssembly/js-promise-integration/blob/main/proposals/js-promise-integration/Overview.md
- V8 JSPI blog — https://v8.dev/blog/jspi
- wit-bindgen — https://github.com/bytecodealliance/wit-bindgen

Cross-refs to internal docs:

- M15 landing record — `docs/milestone-15-net-zruntime-distributed-pubsub.md`
- M14 pump architecture — `docs/milestone-14-net-zruntime-pump.md`
- M10-interim concurrency guard — `docs/milestone-10-interim-concurrency-guard.md`
- Publish checklist (patch chain, tag flow) — `docs/milestone-8-publish-checklist.md`
