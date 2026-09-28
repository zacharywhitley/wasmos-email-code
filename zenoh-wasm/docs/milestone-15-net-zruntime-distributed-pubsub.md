---
milestone: M15-net-zruntime-distributed-pubsub
date: 2026-07-31
topic: foundation
status: shipped
patches:
  - patches/0025-zenoh-read-loop-yield.patch
scripts:
examples:
prerequisite_milestones:
  - M14-net-zruntime-pump
  - M15-verify-wake
  - M15-verify-h8
followup_milestones:
  - M16c-auto-pump
  - M16c-wake-polish
summary: |
  Distributed pub/sub on wasm via combined wake + yield — patch 0025
  inserts a wasm-only `tokio::task::yield_now().await` at the tail of
  the read/write loop success arms, `host-impl/websocket.js` adds a
  per-`Socket` 800 ms wake `setInterval` that resolves pending recv
  with `None`, `PortableLink` absorbs the resulting `would-block`
  errors, and the pump's `PARK_MS` drops from 200 to 1. Cross-session
  e2e now delivers 25/25 samples on three consecutive runs — the
  milestone every prior milestone in the chain was building toward.
---
# Milestone 15 — distributed pub/sub on wasm via combined wake + yield

Status: **shipped**. Cross-session pub/sub between two Node wasm
sessions against a shared zenohd now delivers **25/25 samples**
(three consecutive runs, `M11_TARGET=25`) with the default script's
`20/25` target reached in ~7.5 seconds. This is the milestone every
prior milestone was building toward — distributed Zenoh on WebAssembly
now works end-to-end.

## Executive summary

Two coordinated changes made distributed pub/sub work on wasm:

1. **Upstream patch 0025 (`0025-zenoh-read-loop-yield.patch`)** —
   inserts `#[cfg(target_family = "wasm")] tokio::task::yield_now().await;`
   at the tail of the successful-read arm of `read_loop`
   (`io/zenoh-transport/src/unicast/universal/link.rs`) and the
   successful-write arm of `write_loop`. Native builds are untouched.
2. **JS-side wake injection at `runtime/host-impl/websocket.js`** —
   per-`Socket` `setInterval(WAKE_INTERVAL_MS=800)` that resolves any
   pending `recv` Promise with `undefined` (marshalled as WIT `None`).
3. **Workspace-side would-block absorption
   (`crates/zenoh-wasm-link-external/src/adapter.rs`)** —
   `PortableLink::read` / `read_exact` catch `LinkError::Other("would-block")`,
   `yield_now`, and retry, so wake-triggered `None`s do not tear down
   the link. Cfg-gated to wasm; native semantics unchanged.
4. **Pump `PARK_MS` tuning (`crates/zenoh-wasm-npm-package/src/session.ts`)** —
   reduced from 200 to 1. The wake+yield loop and the pump's yield_now
   loop share the same scheduler; a 200-iter pump call ended up
   spending ~800 ms per iter waiting for the read loop's wake cycle,
   bounding the pump-call duration to ~160 s. `PARK_MS=1` bounds one
   pump call to one wake window so put/query calls slot in promptly.

The **M11 example scripts now opt into `pump: true`** — the pump is
still opt-in (default `false` preserves M14's smaller stall surface)
but M15's cross-session path unequivocally needs it.

**Definitive result** (m11 cross-session e2e, `M11_TARGET=25`, three
consecutive runs):

| Run | Result | Duration |
|-----|--------|----------|
| 1   | `cross-session roundtrip OK: 25/25 samples received` | 7.5 s |
| 2   | `cross-session roundtrip OK: 25/25 samples received` | 7.5 s |
| 3   | `cross-session roundtrip OK: 25/25 samples received` | 7.5 s |

At the default `M11_TARGET=20` (script default; sub exits early):
20/25 with sub receiving in 7.5 s window, three consecutive runs.

## The empirical chain

M11 → M12 → M13 → M14 → M15-verify-h8 → M15-verify-wake → M15
(this milestone).

* **M11** discovered that distributed pub/sub was 0/25: the wasm
  session opens, subscribes, publishes — but the peer receives
  nothing. Analysis pointed at ZRuntime pool being spawned onto the
  wrong runtime handles for wasm.
* **M12** verified the ZRuntime handover architecture (`patches/0022`).
  1/25 samples on the empirical run; not enough.
* **M13** proposed cfg-splitting the five spawn sites (Path 2) so
  the transport tasks land explicitly on `Application` on wasm; the
  patch was designed but not landed as `0024-*.designed` — Path 2
  alone doesn't fix the stall without a proper Runtime block_on.
* **M14** landed `Runtime::block_on` via `patches/0023` (patch 0023),
  making Session.open fast (~55 ms), and added an opt-in pump WIT
  export + JS interval loop. Pump ticks 0 stalled ~10s (H8 identified
  as the root cause).
* **M15-verify-h8** confirmed H8 in isolation: a JSPI-suspending host
  import freezes tokio's timer wheel polling for the duration of the
  suspension. Marker `sleep(500ms)` registered before a suspending
  5-second recv fires at recv-return time, not at 530 ms — +4554 ms
  delay.
* **M15-verify-wake** empirically tested wake injection as the fix.
  Naive wake alone was refuted (same 5084 ms marker as baseline).
  Wake + `tokio::task::yield_now().await` in the guest's recv loop
  worked: 1687 ms marker, ~4.4× improvement. Bounded stall = 2 × wake
  window.
* **M15 (this milestone)** applies that shape to the real pub/sub
  path: patch 0025 for the upstream yield, host-impl for the wake,
  PortableLink for the yield-and-retry glue, PARK_MS tuning for pump
  compatibility.

## H8 mechanism recap

Under wasip2 + jco `--async-mode jspi` + Node ≥ 22.4, host imports
marked `--async-imports` are wrapped in `WebAssembly.Suspending`.
When the wasm guest calls such an import, the wasm task stack
suspends at the JS boundary; the JS event loop runs; the Promise
resolves; the wasm task stack resumes.

`zenoh:host/websocket.recv` is such an import (its Promise resolves
only when a WebSocket frame arrives). Between suspension and
resumption, tokio's timer wheel is **correctly advancing** against
`Instant::now()` but **never polled** — the wasm stack is frozen, so
no scheduler code runs. On resumption, all overdue wheel entries fire
in a burst.

For a wasm session waiting on quiescent traffic (subscriber sitting
idle after `subscribe()`), this means the write side's `KeepAlive`
timer never fires. The router lease expires at t≈10 s, the router
closes the link, and the subscriber receives zero samples.

## Wake-injection design

The wake fires every `WAKE_INTERVAL_MS` (default 800 ms; overridable
via `ZENOH_WAKE_INTERVAL_MS` env var or the module-level
`setWakeIntervalMs()` export). On tick, if a `_pendingResolve` is set
on the `Socket` (guest is JSPI-suspended on `recv`), the wake resolves
that promise with `undefined`. `jco`'s WIT marshalling turns
`undefined` into `None` for the `option<list<u8>>` return type.

The guest sees `Ok(None)` from `HostSocket::recv()`. The
`ws-browser-component`'s `GuestLink::read` maps that to
`Err(LinkError::Other("would-block"))` per the existing convention.

Where an unabsorbed error would kill the read_loop, the M15
`PortableLink::read` (workspace crate `zenoh-wasm-link-external`)
matches on the "would-block" magic string, calls
`tokio::task::yield_now().await` to give the scheduler a poll cycle,
and retries. When real data eventually arrives, the retry sees `Ok(n)`
and returns bytes upstream normally. On native builds the loop is
`cfg`-elided; the plain `map_link_err` propagation runs as before.

Patch 0025 provides a **second yield opportunity** after each
successful `read_messages` in upstream's `read_loop`. Under heavy
traffic (many samples/sec), the wake-triggered would-block rarely
happens — recv returns real data before wake fires — so the yield
in `PortableLink::read` is inactive. Patch 0025's yield fires after
every batch, keeping the scheduler ticking.

## Wake sentinel discrimination

The design uses **WIT `None` as the wake sentinel**, deliberately
overloading the existing "would-block" semantics. Alternatives
considered and rejected:

* **Empty `Uint8Array`** — would return `Ok(Some(vec![]))`; risks
  confusing upstream `read_batch` which may treat zero-length reads
  as EOF.
* **New WIT method** — larger surface change; the existing
  `option<list<u8>>` already accommodates this cleanly.
* **Sentinel byte in the payload** — real Zenoh frames could contain
  the byte; discrimination isn't reliable.

`None`-as-wake keeps the WIT contract unchanged; guest and host both
already know about `None` (documented in `wit/deps/host/websocket.wit`
as "queue is empty; retry after the JS event loop has a chance to
fire onmessage").

## Patch 0025 shape

`patches/0025-zenoh-read-loop-yield.patch`, 57 lines total:

* **Hunk 1** — `write_loop` at line 319, adds
  `#[cfg(target_family = "wasm")] tokio::task::yield_now().await;`
  after `pipeline.refill(batch, priority);`.
* **Hunk 2** — `read_loop` at line 470, adds the same after
  `transport.read_messages(...)?;`.

Both hunks are inside the successful-branch of the surrounding
`tokio::select!` block. Hunk-header line counts verified via awk
cross-check: `@@ -319,6 +319,19 @@` (write_loop, -6 +19 lines) and
`@@ -470,6 +483,32 @@` (read_loop, -6 +32 lines). Full-reset +
reapply of 0001-0023 + 0025 succeeds cleanly (`git apply --check`
green).

Explicitly cfg-gated on `target_family = "wasm"` to keep the native
build byte-identical. Rationale documented in-patch: on native, the
current-thread scheduler polls the timer driver during its normal
park cycle; the extra yield is redundant. Keeping it off-native also
bounds the observation surface for the wasm hot path.

## Wake injection code changes

`crates/zenoh-wasm-npm-package/runtime/host-impl/websocket.js`,
~50 lines added:

* Module-level `WAKE_INTERVAL_MS` (default 800, env-overridable
  via `process.env.ZENOH_WAKE_INTERVAL_MS`).
* `setWakeIntervalMs(n)` / `getWakeIntervalMs()` exports for
  programmatic tuning.
* `Socket` constructor gets `this._wakeInterval = setInterval(...)`
  that resolves any pending recv with `undefined`.
* `.unref()` on the timer where available (Node) so it doesn't
  keep the process alive; the browser variant of `setInterval`
  doesn't expose `unref`, so we guard.
* `_onClose`, `_onError`, and `close()` all `clearInterval(this._wakeInterval)`.

`crates/zenoh-wasm-link-ws-browser-component/host-impl/websocket.js`
is unchanged — it is a pure-poll variant (no `_pendingResolve` state)
used by non-JSPI paths (browser-component tests). Wake injection
would be a no-op there.

## Session lifecycle wiring (session.ts)

No new wake state in `session.ts`. The wake is entirely contained in
`host-impl/websocket.js` and attaches to each `Socket` at construction
via `registerPreconnected`. Session teardown paths (`close`,
`closeAsync`, reconnect) already close the underlying WebSockets,
which triggers `Socket.close()` (or `_onClose`), which clears the
wake timer.

The only session.ts change is a `PARK_MS = 200 → 1` in `startPump()`.
Documented in-file. Design intent: with wake+yield engaged, each pump
call would otherwise block for up to `200 * WAKE_INTERVAL_MS = 160 s`
because pump's `yield_now` loop and the read_loop's wake+yield loop
share the same scheduler. `PARK_MS = 1` caps a pump call to
~1 × wake window.

## Bundle size delta

Measured on the composed `session-ws.wasm` after `regen-runtime.sh`.
Post-jco + wasm-strip + wasm-opt -Oz, byte-for-byte:

| File               | Before   | After    | Delta   |
|--------------------|---------:|---------:|--------:|
| session.core.wasm  |   35,134 |   35,134 |   0     |
| session.core2.wasm |    6,872 |    6,872 |   0     |
| session.core3.wasm | 2,068,511 | 2,069,353 | +842 (+0.04%) |
| session.core4.wasm |    9,597 |    9,597 |   0     |
| **total (raw)**    | 2,120,114 | 2,120,956 | +842 (+0.04%) |

Well under the +2 % ceiling. Almost all of it is the ~30 lines of
`PortableLink::read` cfg-gated wasm loop bytes; patch 0025's two
`yield_now().await` calls compile to just a few instructions each.

## CPU cost of wake injection

Measured with a Node process holding an open wasm session, `pump: true`,
against a running zenohd, no user traffic (KeepAlives only). Sampled
with `ps -p <pid> -o %cpu=` every 500 ms for 7.5 s (15 samples):

```
  cpu=0.1%  (initial 500 ms after warmup completes)
  cpu=0.0%  (14 subsequent samples)
```

Effectively unmeasurable at idle. The wake timer fires 1.25×/s
(800 ms period); each tick is a `setInterval` callback that at most
resolves one Promise. The wake path is dominated by node internal
event-loop cost, not by wasm work.

## Prior-round-trip regression outcomes

All 14 documented round-trips pass with M15 in place. Executed in the
order listed:

| # | Test                                    | Outcome |
|---|-----------------------------------------|---------|
| 1 | wasmtime m5p1 (link)                    | `link roundtrip OK` |
| 2 | wasmtime m5p2a clock                    | `clock roundtrip OK` |
| 3 | wasmtime m5p2a random                   | `random roundtrip OK` |
| 4 | wasmtime m5p2a wasi-tcp                 | `wasi-tcp link roundtrip OK` |
| 5 | `scripts/m5p2b-ws-e2e.sh`               | `ws-browser link roundtrip OK` |
| 6 | `scripts/m5p4-session-e2e.sh`           | `get/queryable roundtrip OK` |
| 7 | `scripts/m5p5-browser-session-e2e.sh`   | `session roundtrip OK` |
| 8 | `scripts/m6-node-session-e2e.sh`        | `session roundtrip OK` |
| 9 | `scripts/m7-npm-package-e2e.sh`         | `session roundtrip OK (node + browser)` |
| 10 | `scripts/m7-deno-session-e2e.sh`       | `session roundtrip OK` |
| 11 | `scripts/m7-webrtc-session-e2e.sh`     | `webrtc link roundtrip OK` |
| 12 | `scripts/m8-cleanup-e2e.sh`            | `close-async peer-ack observed` + `reconnect roundtrip OK` |
| 13 | `scripts/m9-close-ack-e2e.sh`          | `close-ack roundtrip OK` |
| 14 | `scripts/m10i-concurrent-safe-e2e.sh`  | `concurrent-safe roundtrip OK` |
| 15 | `scripts/m11-cross-session-e2e.sh` (M11_TARGET=25) | `cross-session roundtrip OK: 25/25 samples received` |

Zero regressions. `cargo check --workspace` clean.

## What consumers can now do

The `@tegmentum/zenoh-wasm` npm package supports **real distributed
pub/sub** between wasm sessions and a Zenoh router. Two independent
Node processes can each open a wasm session with
`{ pump: true }`, and one's `session.put(...)` reaches the other's
`session.subscribe(...)` via the shared router. The router's
KeepAlive lease is respected; the wasm side sends KeepAlives every
~2.5 s as designed.

Concretely, `examples/m11-cross-session-pub.mjs` and
`examples/m11-cross-session-sub.mjs` (both now opting into
`pump: true`) demonstrate the pattern. Both examples run under Node
≥ 22.4 with jco-transpiled JSPI-async imports.

## Follow-ups

**M16+ candidates**:

* **Auto-enable pump.** `pump: true` is still an OpenOption default
  `false`. With M15 landed, the pump is the single point on which
  cross-session pub/sub depends. A future milestone should either
  (a) default `pump: true` for `client` mode, or (b) auto-detect a
  transport that JSPI-suspends and enable pump automatically.

* **Wake-interval tuning per link.** Currently one module-global
  `WAKE_INTERVAL_MS`. A future refinement: per-Socket interval based
  on observed traffic density (adaptive backoff — reduce interval
  when we're seeing frequent would-blocks, extend when traffic is
  steady).

* **Wake-related traffic amortization for many sessions.** Each
  `Socket` has its own `setInterval`. Ten sessions = ten timers. A
  shared "wake dispatcher" timer that walks all live Sockets on each
  tick would cut Node's timer-heap load. Cheap optimization; only
  matters for many-sockets consumers.

* **WASI Preview 3 replacement.** Preview 3 will expose native async
  in WIT (no `--async-mode jspi` shim). At that point the WIT recv
  can be `async` directly, tokio's timer driver polls between
  awaits without wake injection, and patch 0025 + the entire wake
  infrastructure can be reverted.

* **Router-in-browser.** With distributed pub/sub working
  client-side, the next reach: run zenohd itself (peer or router mode)
  inside the wasm session and let two browsers talk directly via
  WebRTC-transport without a native router in between. The pieces
  already exist (`webrtc-component`); needs an M16-shape peer-mode
  session and inter-session routing.

* **Real distributed consumer app.** M11 verified the shape with a
  25-sample throwaway. A follow-up demo should host a persistent
  browser-side app (chat / status board / collab whiteboard) that
  survives router restarts, reconnects, and cross-browser samples.

* **npm publish.** With M15 shipping the last-blocking milestone,
  `@tegmentum/zenoh-wasm` becomes a candidate for a public
  `0.1.0-alpha.2` release. Requires a semver bump, a CHANGELOG
  entry, and a `README.md` refresh (M15 is the "distributed pub/sub
  works" milestone worth flagging).

## Files touched

New:

* `patches/0025-zenoh-read-loop-yield.patch` — 57 lines, two
  cfg-gated `yield_now().await` calls in `write_loop` and
  `read_loop`.
* `docs/milestone-15-net-zruntime-distributed-pubsub.md` (this
  document).

Modified:

* `crates/zenoh-wasm-link-external/src/adapter.rs` — `PortableLink::read`
  and `PortableLink::read_exact` grow a wasm-cfg would-block loop
  with `tokio::task::yield_now().await`.
* `crates/zenoh-wasm-link-external/Cargo.toml` — adds `tokio` as a
  direct dep (was implicit via `zenoh-link-commons`).
* `crates/zenoh-wasm-npm-package/runtime/host-impl/websocket.js` —
  adds `WAKE_INTERVAL_MS`, `setWakeIntervalMs`, `getWakeIntervalMs`
  exports; per-Socket wake timer in the constructor; timer cleared
  on `_onClose`, `_onError`, and `close`.
* `crates/zenoh-wasm-npm-package/src/session.ts` — `PARK_MS = 200 → 1`
  in `startPump()`.
* `crates/zenoh-wasm-npm-package/examples/m11-cross-session-pub.mjs` —
  opts into `{ pump: true }`.
* `crates/zenoh-wasm-npm-package/examples/m11-cross-session-sub.mjs` —
  opts into `{ pump: true }`.
* `crates/zenoh-wasm-npm-package/runtime/wasm/session.core3.wasm` +
  regen — +842 bytes.

Unchanged:

* `wit/deps/host/websocket.wit` — the existing `recv() -> result<option<list<u8>>, ws-error>`
  contract already accommodates the wake sentinel via `None`.
* `patches/0024-zenoh-transport-wasm-spawn-application.patch.designed` —
  kept as-is for potential future revisiting; not renamed to
  `.rejected` because it may still be relevant to a spawn-locality
  audit down the line. M15 lands on a different mechanism.
