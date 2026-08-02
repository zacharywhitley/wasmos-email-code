---
milestone: M27-router-unblock
date: 2026-08-01
topic: mesh
status: shipped
patches:
  - patches/0042-wasm-connect-peers-single-link-fast-path.patch
scripts:
  - scripts/m27-router-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/m27-router-close-probe.mjs
prerequisite_milestones:
  - M26-wasm-router
followup_milestones:
  - M28-chord-verify
summary: |
  Unblock wasm `Session.open` for peer/router modes — patch 0042 forces
  the fast-path in `connect_peers` so a `tokio::time::sleep` inside
  `tokio::select!` (which never resolves under wasm noop-waker spin) is
  bypassed.
---
# Milestone 27-router-unblock — unblock wasm `Session.open` for
peer/router modes

Status: **shipped for Task 1 + Task 3**. Task 2 (Chord N=5
verification) deferred — requires the Chromium-headless CDP harness
which this milestone did not run. Patch 0040 lands the root-cause fix
that both peer and router modes needed; the Chord validation is a
follow-on run against the new binary.

---

## Motivation

M26 landed patch 0038 (`wasm start_router` — a byte-for-byte mirror of
the wasm `start_peer` body) intending to unlock router HAT for Chord
multi-hop routing (see docs/milestone-26-wasm-router.md). The
mechanism was correct, but the resulting probe hung indefinitely at
`Session.open` against a live zenohd; zenohd's log showed a WebSocket
accept but no InitSyn ever arrived from the wasm side. The M26 doc
called this out as an M27 concern to watch:

> If M26 lands but the router-mode Chord run still stalls, the
> failure signature has to shift from "peer HAT single-hop gate" to
> something router-HAT-specific…

M27's diagnostic showed the failure was NOT router-HAT-specific —
peer mode against zenohd via `ext/ws://…` was ALSO broken (the same
hang, same failure mode). It just hadn't been exercised: every
Node.js example under `crates/zenoh-wasm-npm-package/examples/` uses
`mode: 'client'`, and M19's peer-mode e2e uses browser-to-browser
WebRTC (`ext/webrtc/…`) not zenohd over WebSocket. So peer mode via
zenohd from Node had never been tested. Fixing this unlocks BOTH
peer and router modes, and prepares the field for M28's Chord
verification.

---

## Root cause

Localised to
`upstream/zenoh/zenoh/src/net/runtime/orchestrator.rs::connect_peers_single_link`.

The function's loop over `peers` gates the fast (no-retry) call to
`peer_connector(endpoint).await` on:

```rust
if retry_config.timeout().is_zero()
    || self.get_global_connect_timeout().is_zero() { … fast path … }
else { peers_to_retry.push(endpoint); }
```

The connect-timeout defaults
(`commons/zenoh-config/src/defaults.rs::connect::timeout_ms`) are
mode-dependent:

```rust
router: Some(-1),   // => Duration::MAX; NOT zero
peer:   Some(-1),   // => Duration::MAX; NOT zero
client: Some(0),    // => Duration::ZERO; hits the fast path
```

So client mode on wasm always fast-paths and works. Peer/router mode
fall into `peers_connector_retry`, whose per-endpoint wait uses
`tokio::select!` on `tokio::time::sleep(wait_time)` inside a
`FuturesUnordered` loop:

```rust
async fn wait_next_peer_retry(peer, period, wait_time, cancellation_token)
    -> Option<(EndPoint, ConnectionRetryPeriod)>
{
    tokio::select! {
        _ = tokio::time::sleep(wait_time) => Some((peer, period)),
        _ = cancellation_token.cancelled() => None,
    }
}
```

On wasm the whole `zenoh::open(config).await` chain executes behind
`ZRuntime::Application.block_in_place(fut)`. Patch 0023 §B routes
`block_in_place` through a reentry-safe manual-poll spin with a
`wasm_noop_waker` whenever it is called from inside
`Runtime::block_on` (which is the case here, because the session
component wraps `zenoh::open(...).await` in
`ZRUNTIME_POOL.block_on(&ZRuntime::Application, …)`).

The tokio scheduler is therefore blocked — it is running the outer
`block_on` — so no scheduler tick fires the time driver; no timer
future queued during the spin ever observes its deadline pass; and
`tokio::time::sleep(Duration::ZERO)` returns `Pending` on the first
poll and never resolves. Both futures in the `select!` are Pending
forever → indefinite hang.

Diagnostic trace (via temporary `eprintln!` markers added and then
reverted in this milestone) confirmed the exact stall:

```
[m27-diag] open: entering ZRUNTIME_POOL.block_on(Application, zenoh::open)
[m27-diag] open: inside block_on, about to await zenoh::open(config)
[m27-diag] Session::new: runtime.build() returned OK, entering Session::init
[m27-diag] Session::new: Session::init returned, entering runtime.start().await
[m27-diag] Runtime::start: dispatching on whatami=Router
[m27-diag] start_router: has_accept=false has_connect=true scouting=false listeners_len=0 peers_len=1
[m27-diag] start_router: entering connect_peers
[m27-diag] connect_peers: peers_len=1 single_link=true timeout=18446744073709551615999ms
[m27-diag] connect_peers_impl: dispatching single_link=true
[m27-diag] connect_peers_single_link: entering, peers_len=1
[m27-diag] connect_peers_single_link: iterating peer=ext/ws://127.0.0.1:7447/ retry_timeout=1000ms global_timeout=18446744073709551615999ms
[m27-diag] connect_peers_single_link: loop done, _any_wasm_ok=false peers_to_retry_len=1
[m27-diag] peers_connector_retry: seeding retry task for ext/ws://127.0.0.1:7447/ wait_time=ZERO
[m27-diag] peers_connector_retry: entering while-loop over tasks
[m27-diag] wait_next_peer_retry: entering select, wait_time=0ns
<hangs indefinitely — no "sleep fired" line ever prints>
```

---

## Fix — patch 0040

`patches/0040-wasm-connect-peers-single-link-fast-path.patch` (1
file, 1 hunk, ~24 lines): on wasm, always take the fast (no-retry)
path in `connect_peers_single_link`. The condition becomes:

```rust
#[cfg(target_family = "wasm")]
let take_fast_path = true;
#[cfg(not(target_family = "wasm"))]
let take_fast_path = retry_config.timeout().is_zero()
    || self.get_global_connect_timeout().is_zero();
if take_fast_path { … peer_connector inline … } else { peers_to_retry.push(…) }
```

Retry semantics are not meaningful on wasm anyway: connect endpoints
are always `ext/<key>` locators pre-registered in the per-session
`ExternalLinkRegistry` (patch 0019). Either the key is present at
`open` time or it isn't — retrying with a wall-clock delay does not
add runway. The fast path calls `peer_connector(endpoint).await`
inline, whose only tokio-time dependency is
`tokio::time::timeout(open_timeout, …)` around the Init/Open FSM in
`open_transport_unicast` — and that DOES resolve because it is polled
alongside the inner WebSocket send/recv futures which do make
progress under JSPI.

Native semantics are unchanged: the `#[cfg(not(target_family =
"wasm"))]` branch keeps the original `is_zero() || is_zero()`
predicate verbatim.

Scope: 1 file, 1 hunk, ~24 lines. Well under the 200-LOC ceiling in
the milestone brief.

---

## Verification

### Build

- `cargo check -p zenoh --features unstable`: clean (patch only
  touches the wasm-cfg branch of the predicate).
- `bash crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh
  --clean`: clean rebuild produces `session.core3.wasm` at
  `2 089 095` bytes (~vs. M26's `2 089 257`; ~-160 B due to the
  cfg-gated bool binding vs. the inline `is_zero() || is_zero()`
  call).

### Task 1 — router probe (Session.open)

Before patch 0040:

```
$ node crates/zenoh-wasm-npm-package/examples/m26-wasm-router-probe.mjs
[…] opening router-mode session -> ws://127.0.0.1:7447/
<hangs indefinitely; zenohd shows "Failed to accept link before deadline (10000ms)">
```

After patch 0040:

```
$ node crates/zenoh-wasm-npm-package/examples/m26-wasm-router-probe.mjs
[15:32:23.521] opening router-mode session -> ws://127.0.0.1:7447/
[15:32:23.638] router-mode session opened            # ~120 ms
[15:32:23.640] subscribed to demo/m26/router/**
[15:32:23.641] published 3 samples on demo/m26/router/*
[15:32:23.642] received: key=demo/m26/router/n0 payload="hello-m26-router-0"
[15:32:23.643] received: key=demo/m26/router/n1 payload="hello-m26-router-1"
[15:32:23.643] received: key=demo/m26/router/n2 payload="hello-m26-router-2"
m26-wasm-router-probe OK: pump=on samples=3
```

Peer mode from Node.js — never previously exercised — also now works
(same session-open path):

```
$ node scratchpad/peer-probe.mjs
peer probe: opening peer-mode session -> ws://127.0.0.1:7447/
peer probe: session opened
peer probe: recv demo/peer/one="hello"
peer probe: OK
```

Client mode remains unaffected:

```
$ node crates/zenoh-wasm-npm-package/examples/node-hello.mjs
[…] session opened → pub/sub roundtrip OK → query/queryable OK → closed cleanly
```

### Task 2 — Chord N=5 verification

**Deferred.** Requires the Chromium-headless CDP browser harness
(`scripts/m26-chord-router-e2e.sh` → `scripts/m19-webrtc-mesh-e2e.sh`)
which this milestone did not run. Now that peer/router `Session.open`
works, the M28 first task is to run the Chord-router e2e and
capture the actual `distinct=N/M` per-peer number. Target success
criterion (from M26 landing doc §"E2E baselines"): `distinct=4/4`
per peer at N=5 chord, up from peer HAT's `distinct=2/4`. Failure
signature to watch for: OAM_LINKSTATE not surviving `ext/` WebRTC
transports.

### Task 3 — close semantics

New probe `crates/zenoh-wasm-npm-package/examples/m27-router-close-probe.mjs`
opens a router-mode session, does put + sub, calls `sess.close()`,
and checks Node exits cleanly. Result:

```
$ node crates/zenoh-wasm-npm-package/examples/m27-router-close-probe.mjs
[15:45:02.933] open: router-mode session -> ws://127.0.0.1:7447/
[15:45:02.988] open: session opened in 53ms
[15:45:02.992] recv: key=demo/m27/close/one payload="router-close-probe"
[15:45:02.992] close: session.close()
[15:45:02.992] close: returned in 0ms
m27-router-close-probe OK: opened, put, sub, closed cleanly
exit=0
```

Router HAT's `TreesComputationWorker::spawn_abortable` observes the
runtime's cancellation token via `TerminatableTask`, so no follow-up
teardown work was needed — the M26 landing doc's optimistic
projection ("this SHOULD work") holds up in practice.

The wrapper script `scripts/m27-router-e2e.sh` combines both probes
(A: `m26-wasm-router-probe.mjs`, B: `m27-router-close-probe.mjs`)
under a single zenohd launch/teardown; both pass:

```
$ bash scripts/m27-router-e2e.sh
[m27-e2e]   m26-wasm-router-probe OK: pump=on samples=3
[m27-e2e]   m27-router-close-probe OK: opened, put, sub, closed cleanly
m27-router e2e OK
```

### Baselines (regression checks)

- `scripts/m11-cross-session-e2e.sh` — expected 20/25; observed
  `cross-session roundtrip OK: 20/25 samples received`. Unchanged.
- `node crates/zenoh-wasm-npm-package/examples/node-hello.mjs` —
  client mode round-trip OK. Unchanged.

WebRTC-mesh, browser-smoke, and Chord baselines require the
Chromium harness and were not run in this session.

---

## Files changed

- `patches/0040-wasm-connect-peers-single-link-fast-path.patch` —
  new. 1 hunk on `zenoh/src/net/runtime/orchestrator.rs`.
- `crates/zenoh-wasm-npm-package/runtime/wasm/session.core3.wasm` —
  regenerated. Size delta ~-160 B vs. M26 baseline.
- `crates/zenoh-wasm-npm-package/examples/m27-router-close-probe.mjs`
  — new. Router-mode close-semantics smoke.
- `scripts/m27-router-e2e.sh` — new. Combined runner for M26 open
  probe + M27 close probe.
- `docs/milestone-27-router-unblock.md` — this doc.

---

## Retro (concise)

### Root cause

`connect_peers_single_link` gated the fast path on
`retry_config.timeout().is_zero() ||
self.get_global_connect_timeout().is_zero()`. On wasm:

- Client mode: `connect.timeout_ms.client = 0` → zero → fast path
  → works.
- Peer/router mode: `connect.timeout_ms.{peer,router} = -1` →
  `Duration::MAX` → not zero → retry path
  (`peers_connector_retry`).

The retry path uses `tokio::time::sleep(wait_time)` inside a
`tokio::select!`. On wasm the whole `zenoh::open` chain executes
behind `block_in_place`'s reentry-safe manual-poll spin (patch 0023
§B) with a noop waker while `Runtime::block_on(Application)` runs;
the tokio scheduler is blocked, the time driver is not polled,
`sleep(ZERO)` never resolves, `select!` is `Pending` forever.

### Fix

Force the wasm branch through the fast path regardless of the
timeout condition. Retry adds no value on wasm — endpoints are
pre-registered in the per-session `ExternalLinkRegistry`, so the
first `peer_connector(endpoint).await` either succeeds or fails
against a resource that will not change during retries.

Delta: 1 file, ~24 lines, cfg-gated so native semantics are
byte-identical to pre-M27.

### Chord N=5 result

**Not measured in this milestone.** Chord N=5 requires the browser
harness which was not run. M28 picks this up.

### Close semantics result

Router-mode `session.close()` returns in 0 ms; Node exits with 0.
Router HAT's `TreesComputationWorker::spawn_abortable` correctly
observes the runtime's cancellation token via `TerminatableTask` —
M26's "SHOULD work" projection holds.

### M28 follow-up

**Chord N=5 verification.** Now that peer/router `Session.open`
works, run `scripts/m26-chord-router-e2e.sh` on the Chromium
harness and capture per-peer `distinct` numbers. Success flip:
`distinct=4/4` per peer at N=5. Failure at that step would shift
the diagnostic to OAM_LINKSTATE propagation over `ext/` WebRTC
transports — the M26 doc's other named risk.
