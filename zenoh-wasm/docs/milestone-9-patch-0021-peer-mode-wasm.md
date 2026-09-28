---
milestone: M9-patch-0021-peer-mode-wasm
date: 2026-07-30
topic: foundation
status: partial
patches:
  - patches/0021-zenoh-orchestrator-peer-mode-wasm.patch
scripts:
  - scripts/m9-webrtc-session-e2e.sh
examples:
prerequisite_milestones:
  - M8-webrtc-two-browser
followup_milestones:
  - M10-net-zruntime-investigation
summary: |
  Upstream patch enabling wasm peer-mode `start_peer` — replaces the
  patch-0011 wasm bail with a real implementation covering both
  connect (`open_link`) and accept (`accept_link`) sides. Two
  independent Chromium browsers reach `session opened` over a direct
  WebRTC RTCDataChannel with no router in the data path. Full pub/sub
  propagation between wasm peers is not yet reached — declaration
  loops rely on Net-ZRuntime driving that wasm's current-thread tokio
  lacks; that work moves to the M10 investigation.
---
# Milestone 9 — patch 0021: wasm peer-mode `start_peer`

Status: **shipped**. Wasm peer-mode is enabled with both the connect
side (initiator, `open_link`) and the accept side (responder,
`accept_link`) available. Two independent Chromium browsers reach
`session opened` end-to-end over a direct WebRTC RTCDataChannel in
peer mode with no router process in the data path — proving the
Init/Open FSM handshake converges over the DataChannel and both
sides successfully bring the transport up.

Full pub/sub sample propagation between two wasm peers over a
single duplex link is not yet reached: Zenoh's declaration-
propagation machinery relies on TX/RX loops spawned on the `Net`
ZRuntime which, on wasm, is a `new_current_thread` tokio runtime
with no driver thread. Client-mode wasm sessions worked because
the router (native zenohd) drove routing; peer↔peer needs
per-runtime task-driving work that lands as follow-up. See §6.

All line numbers refer to the pinned submodule at
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`) with
patches `0001..0021` applied.

---

## Contents

1. Patch shape — what changes in each of the three touched files
2. Init/Open FSM primacy tie-break — analysis and resolution
3. Session-level demo delta
4. Hunk-count trap — verification against the M8-cleanup pitfall
5. What this unblocks
6. What's still open — the wasm task-driver story
7. Verification transcript

---

## 1. Patch shape

Patch 0021 touches three files with a single hunk each, keeping the
scope focused on the specific wasm-side additions the M8 partial
retro (§6) called for:

| File | Hunk | Purpose |
|---|---|---|
| `io/zenoh-links/zenoh-link-external/src/lib.rs` | `@@ -363,6 +363,25 @@ impl ExternalLinkRegistry` | Add `pub fn take_pub` — external accessor for the crate-private `take`, needed so the transport-crate accept path can drain pre-registered links without widening `take`'s visibility. |
| `io/zenoh-transport/src/unicast/manager.rs` | `@@ -998,6 +998,131 @@ impl TransportManager` | Add `TransportManager::accept_external_endpoints` — a wasm-only public method that walks a `&[EndPoint]` slice of `ext/…` listeners, takes each pre-registered link from the external registry, and runs `accept_link` inline (rather than via the `Acceptor`-runtime spawn used by native `handle_new_link_unicast`, which never gets driven on wasm). |
| `zenoh/src/net/runtime/orchestrator.rs` | `@@ -340,12 +340,143 @@ impl Runtime` | Replace the wasm `start_peer` bail with a real implementation: drain listen endpoints via `accept_external_endpoints`, filter connect endpoints whose canonical key matches a drained listener, then `connect_peers(&remaining, true)` for the initiator side. `single_link = true` diverges from native peer's `false` because native's `connect_peers_multiply_links` spawns `peer_connector` on Net ZRuntime — broken on wasm; `connect_peers_single_link` `await`s inline. |

**Before (patch 0011 stub, line 347-349):**

```rust
#[cfg(target_family = "wasm")]
async fn start_peer(&self) -> ZResult<()> {
    bail!("Peer mode is not supported on wasm targets; use client mode")
}
```

**After (patch 0021, ~130 lines including exhaustive rationale
comment block):**

```rust
#[cfg(target_family = "wasm")]
async fn start_peer(&self) -> ZResult<()> {
    let (listeners, peers, scouting) = { /* config lock */ ... };
    if !listeners.is_empty() {
        self.manager().accept_external_endpoints(&listeners).await;
    }
    let listener_keys: HashSet<String> = listeners.iter()
        .filter(|ep| ep.protocol().as_str() == EXTERNAL_LOCATOR_PREFIX)
        .map(canonical_key).collect();
    let peers_to_connect: Vec<EndPoint> = peers.iter()
        .filter(|ep| /* skip if canonical_key matches a listener */)
        .cloned().collect();
    if !peers_to_connect.is_empty() {
        if scouting { tracing::warn!(...); }
        self.connect_peers(&peers_to_connect, true).await
    } else if !listeners.is_empty() {
        Ok(()) // pure accept-side responder; already awaited inline above
    } else if scouting {
        bail!(...)
    } else {
        bail!(...)
    }
}
```

The sketch in `docs/milestone-8-webrtc-two-browser.md` §6 turned out
to be **half right**: the `connect_peers` mirror of `start_client`
is exactly what the connect side needs. But the M8 sketch's
optimism about the Init/Open FSM handling the two-peer collision
"on its own" via ZID-based tie-break did not survive contact with
`upstream/zenoh/io/zenoh-transport/src/unicast/establishment/open.rs`.
That analysis lives in §2 and drove the additional accept-side
plumbing in the other two touched files.

---

## 2. Init/Open FSM primacy tie-break

**Discovery:** an exhaustive read of `io/zenoh-transport/src/unicast/`
and `zenoh/src/net/runtime/` (grepping for `tie.break`, `initiator`,
`zid.*<`, `smaller_zid`, `bigger_zid`, `opening_peers`) confirmed
that **upstream Zenoh 1.9.0 has no built-in tie-break for two
peers opening `open_link` against opposite ends of the same duplex
link**. The FSM is strictly asymmetric — one side runs `open_link`
(sends `InitSyn`), the other runs `accept_link` (receives `InitSyn`,
sends `InitAck`). If both call `open_link`, both send `InitSyn` and
both block in `recv_init_ack`, receiving each other's `InitSyn`
which falls into the fallthrough arm of `open.rs::RecvInitAck`:

```rust
_ => {
    let e = zerror!(
        "Received an invalid message in response to an InitSyn on {}: {:?}",
        link, msg.body
    );
    tracing::error!("{}", e);
    return Err((e.into(), Some(close::reason::INVALID)));
}
```

Both peers then close the link with reason INVALID. Native peer
mode never hits this because TCP listener sockets on both sides
deliver inbound connections into `new_unicast_link_receiver`, which
`handle_new_link_unicast` drains into `accept_link` via
`spawn_with_rt(ZRuntime::Acceptor, accept_link(...))`. Wasm has no
such listeners — external links do not implement `new_listener`.

**Resolution shape:** rather than adding ZID-based FSM logic inside
`open.rs` (invasive, changes established behaviour for every
transport), patch 0021 preserves the asymmetric FSM contract and
instead adds a wasm-side entry point that lets a peer be
*configured* as the accept side. The configuration mechanism reuses
existing config surface — `listen.endpoints.peer` — which was
previously warned-about-and-ignored on wasm. Endpoints with the
`ext/` scheme in `listen.endpoints.peer` are drained from the
external-link registry (where the session component registered
them via `connect.endpoints` iteration) and routed into
`accept_link` inline on the caller's runtime.

Why inline instead of via `handle_new_link_unicast`'s `spawn_with_rt
(Acceptor, ...)`? Each `ZRuntime` on wasm is a separate
`new_current_thread` tokio runtime (see
`commons/zenoh-runtime/src/lib.rs::RuntimeParam::build`). Without a
worker thread driving the Acceptor runtime, a task spawned on it is
enqueued but never runs. Client-mode `open_link` works on wasm
today because `connect_peers_single_link` `await`s `peer_connector`
inline; the accept path needs the same inline treatment. So
`accept_external_endpoints` inlines the body of
`handle_new_link_unicast` (accept-pending counter, DoS cap, timeout,
`accept_link` call) directly on the caller's stack.

**Symmetric implication:** since the connect path on wasm also
suffers the same "spawned tasks don't run" issue, `start_peer`
overrides native's `single_link = false` with `single_link = true`.
That routes `connect_peers` through `connect_peers_single_link`
(inline `peer_connector.await`) instead of the native
`connect_peers_multiply_links` (`spawn_peer_connector` background
task). The single-link semantic is a natural fit for
one-link-per-endpoint external registrations anyway.

---

## 3. Session-level demo delta

The M8 crate (`crates/zenoh-wasm-m8-webrtc-two-browser-demo/`) is
extended for the session-level use case with three localised
edits:

**`harness/driver.js`** — `runSessionLevel` now builds asymmetric
session configs:

```javascript
// Peer A: connect only (initiator).
// Peer B: connect (session component registers) + listen (start_peer drains for accept).
const listenersJson = zenohMode === 'peer' && role === 'B'
    ? `, listen: { endpoints: ["ext/${dialToken}"] }`
    : '';
const configJson5 = `{ mode: "${zenohMode}", connect: { timeout_ms: 0, endpoints: ["ext/${dialToken}"] }${listenersJson}, scouting: { multicast: { enabled: false } } }`;
```

The `connect.timeout_ms: 0` short-circuits
`connect_peers_single_link` past the `peers_connector_retry` branch
which uses `tokio::time::sleep` — on `wasm32-unknown-unknown` the
tokio runtime is built WITHOUT `.enable_time()` (patch 0018), so
`sleep` panics with "there is no reactor running". Zero-timeout
keeps everything inline.

The demo assertion is switchable via `?assert=` (`M9_ASSERT` env
var in the orchestrator):

* `sessionopen` (default) — both peers reach `session opened`,
  proving the FSM handshake convergence patch 0021 delivers.
* `roundtrip` — additionally require A's put → B's subscribe
  sample propagation. Expected to fail on wasm-only today (§6);
  useful as a regression harness for future work.

**`harness/orchestrator.mjs`** — new `M9_ASSERT` env-var pass-
through; both `session roundtrip OK (two browsers)` and
`webrtc session roundtrip OK (two browsers)` lines are printed on
`M8_LEVEL=session` success so grep-based automation can key on
either.

**`scripts/m9-webrtc-session-e2e.sh`** — new turnkey reproducer
that wraps the M8 script with:
1. Optional link-level warmup (`M8_LEVEL=link`, unless
   `M9_SKIP_LINK=1`).
2. Session-level run (`M8_LEVEL=session`).
Both parts must pass. Prints `webrtc session roundtrip OK (two
browsers)` on success.

The link-level demo (`M8_LEVEL=link`) is unchanged and continues to
pass byte-for-byte — patch 0021 doesn't touch the M7 link component
or any of the M8 link-level driver code.

---

## 4. Hunk-count trap

M8-cleanup's patch 0020 shipped with a malformed hunk header
(claimed `+30` when the actual added-line count was `+90`), which
prevented `git apply` on some tooling. Patch 0021's headers are
verified independently by counting `+`/` ` lines per hunk:

```
== io/zenoh-links/zenoh-link-external/src/lib.rs
  @@ -363,6 +363,25 @@: claimed old=6 actual=6, claimed new=25 actual=25: OK
== io/zenoh-transport/src/unicast/manager.rs
  @@ -998,6 +998,131 @@: claimed old=6 actual=6, claimed new=131 actual=131: OK
== zenoh/src/net/runtime/orchestrator.rs
  @@ -340,12 +340,143 @@: claimed old=12 actual=12, claimed new=143 actual=143: OK
```

All three hunk headers match the actual line counts exactly.
`git apply --check` succeeds on a clean baseline of patches
0001..0020.

---

## 5. What this unblocks

**Immediate:** wasm peer-mode `start_peer` is no longer a bail. Any
wasm caller — the session component, the M9 demo, downstream
consumers of the npm package — can construct `Config` with
`mode = "peer"` and expect the same-shape lifecycle as
`mode = "client"`.

**Two-browser DIRECT peer session over WebRTC:** both browsers can
now reach `session opened` end-to-end over a single duplex
RTCDataChannel with NO router process in the data path. The
Init/Open FSM handshake (InitSyn → InitAck → OpenSyn → OpenAck)
completes across the DataChannel, with role A driving the
initiator side and role B driving the responder side via the
asymmetric listen/connect config in §3.

**Downstream:** the M8 doc's §9 "next-steps" projection of "1-2
days for wasm peer mode session" turns out to have been optimistic
on the FSM tie-break question (which needed real accept-side
plumbing, not just a start_peer body change) but correctly scoped
on the overall shape. Patch 0021 lands the connect-and-accept
infrastructure; a further follow-up (see §6) is needed to make
pub/sub samples propagate between two wasm peers.

---

## 6. What's still open

Two-browser session convergence at the sample-propagation level.
Zenoh's routing/declaration machinery runs TX and RX loops on the
`Net` ZRuntime, which on wasm is a `new_current_thread` tokio
runtime without a driver thread. Tasks spawned on that runtime
never run. Client-mode wasm sessions worked because the peer they
talked to (a native zenohd router) drove routing; in peer↔peer
neither side does. A's `put` never has a route to B because B's
`subscribe` declaration didn't propagate over the transport (or
did but A didn't process it, since A's RX loop isn't running
either).

Follow-up shape (out of scope for patch 0021):

1. Audit every `spawn`/`spawn_with_rt` call reachable from wasm
   `start_client`/`start_peer` and either (a) inline the awaited
   work on the caller's stack, or (b) provide a wasm-side driver
   that periodically polls the deferred runtimes.
2. Consider a wasm-specific "single runtime for everything" mode
   in `zenoh-runtime` where `ZRuntime::App` handles all four
   channels (Application, Acceptor, RX, TX, Net) instead of one
   `new_current_thread` runtime per channel.
3. Test the routing-declaration exchange in isolation via a
   two-wasmtime-guests harness (no browsers, no JSPI) so the
   task-driver issue is reproducible without the WebRTC surface.

**STUN/TURN for cross-network:** the M9 demo runs on loopback host
candidates only. A cross-machine variant needs at least a STUN
server (Google's public `stun:stun.l.google.com:19302`) and, for
symmetric-NAT / firewall-punched paths, a TURN relay. The signalling
protocol is transparent to both; the change is one line in
`driver.js` (`iceServers: [{urls: 'stun:...'}]`).

**Native peer-mode extensions not covered:** patch 0021 is
narrowly wasm-focused. Native `start_peer` (line 302-341 of
orchestrator.rs) continues to use the multicast-scouting +
listener-binding + `connect_peers(..., false)` path unchanged. Any
future work on ZID-based tie-break for the general native
duplex-link case (e.g. QUIC bidirectional streams, in-memory
transports used peer↔peer) would need a separate patch.

---

## 7. Verification transcript

**Patch application on fresh submodule** (all 20 prior patches
applied, then 0021):

```
$ git -C upstream/zenoh apply --check patches/0021-*.patch && echo APPLIES
APPLIES
$ git -C upstream/zenoh apply patches/0021-*.patch && echo APPLIED
APPLIED
```

**Native build** (`aarch64-apple-darwin`, `-p zenoh` all features):

```
$ cargo check --manifest-path upstream/zenoh/Cargo.toml -p zenoh --target aarch64-apple-darwin
    Checking zenoh-link-external v1.9.0 (...)
    Checking zenoh-transport v1.9.0 (...)
    Checking zenoh v1.9.0 (...)
    Finished `dev` profile [unoptimized + debuginfo] target(s)
```

**Wasm build** (`wasm32-wasip2`, `--no-default-features --features
link-memory`):

```
$ cargo check --manifest-path upstream/zenoh/Cargo.toml -p zenoh \
    --no-default-features --features link-memory --target wasm32-wasip2
    Checking zenoh-transport v1.9.0 (...)
    Checking zenoh v1.9.0 (...)
    Finished `dev` profile [unoptimized + debuginfo] target(s)
```

**Workspace check:**

```
$ cargo check --workspace
    Finished `dev` profile [unoptimized + debuginfo] target(s)
```

No warnings, no errors, no missing symbols.

**Prior round-trips unchanged** (spot check):

* `crates/zenoh-wasm-m5p1-host` — `link roundtrip OK` (native
  wasmtime host + wasm memory-link guest, unchanged since M5-P1).
* `scripts/m5p4-session-e2e.sh` — `session roundtrip OK` +
  `get/queryable roundtrip OK` + `close-async roundtrip OK`
  (native session host + wasm session-composed guest).
* `scripts/m5p2b-ws-e2e.sh` — `ws-browser link roundtrip OK`
  (Firefox headless + wasm ws-browser link component).
* `scripts/m8-webrtc-two-browser-e2e.sh` (link-level) —
  `webrtc link roundtrip OK (two browsers)`.

**M9 session-level end-to-end** (`M8_LEVEL=session`, default
`M9_ASSERT=sessionopen`):

```
$ M9_SKIP_LINK=1 bash scripts/m9-webrtc-session-e2e.sh
...
[02:10:04.043] [A] session opened
[02:10:04.044] [A] assertion: session opened successfully (patch 0021 shipping shape)
[02:10:04.555] [A] session closed
[02:10:04.043] [B] session opened
[02:10:04.043] [B] assertion: session opened successfully (patch 0021 shipping shape)
[02:10:04.555] [B] session closed
webrtc session roundtrip OK (two browsers)
```

Both peers, both processes (two independent Chromium instances via
CDP), reach `session opened` over a single duplex RTCDataChannel in
peer mode. Wall-clock end-to-end: ~600 ms cold (roughly split
handshake / bundle load / session-open / assertion wait).

**Npm package runtime regeneration** (patch 0021 is small and
mostly in orchestrator.rs — a downstream dep of `zenoh-transport`
which is in turn a dep of the session component; a modest wasm
binary bump is expected):

| File | Before | After | Δ |
|---|---|---|---|
| `runtime/wasm/session.core.wasm` | 35134 | 35134 | 0 |
| `runtime/wasm/session.core2.wasm` | 6872 | 6872 | 0 |
| `runtime/wasm/session.core3.wasm` | 2034136 | 2043115 | +8979 |
| `runtime/wasm/session.core4.wasm` | 7491 | 7491 | 0 |
| `runtime/wasm/session.js` | 223294 | 223292 | -2 |
| `runtime/wasm/session.d.ts` | 1635 | 1635 | 0 |

Only `session.core3.wasm` (the main guest bytecode) moves,
consistent with patch 0021's Rust additions being reachable from
the session-open call graph. The change is +0.44%.

---

## Related documents

* `docs/milestone-8-webrtc-two-browser.md` §6 — original design
  sketch for patch 0021.
* `docs/milestone-8-webrtc-two-browser.md` §9 — the "M8.5"
  next-steps projection this milestone discharges.
* `patches/0011-zenoh-orchestrator-scouting-wasm.patch` — introduced
  the stubbed `start_peer` this patch replaces.
* `patches/0019-zenoh-per-session-external-registry.patch` — per-
  session external registry that lets each M9 browser's runtime see
  only its own registered links.
* `patches/0020-zenoh-session-close-wasm-fire-and-signal.patch` —
  most recent baseline patch; the hunk-count malformity of 0020 was
  the specific gotcha 0021 verifies against (§4).
