# S9 — cross-node actor monitor (resolved: decision + scoped plan)

Resolves design spike **S9** from `IMPLEMENTATION.md`. Like S4–S8 this is
a *decision and a scoped plan, **not code***. It is the genuine §15.2
"cross-node supervision" item that S8 D4 named and deferred behind its
detector: S8 v1 detects **peer/node** loss (coarse); S9 delivers a
**specific remote actor's** supervision events (`Down`/`Restarted`) while
its node stays up. Section refs (§) point into `DESIGN.md`. Builds
directly on S8 (`PeerDown`/`monitor_peer`) and C1 phases 1–3.

## The binding constraint (unchanged from S8, restated)

§2.3 (not a distributed-Erlang clone / not transparent) and §15.2
(cross-node supervision deferred) still bind. S9 stays the **BEAM
`monitor` subset, never `link`**:

- S9 delivers a remote actor's `MonitorEvent` as **observation only**.
  The remote node's *own* local `supervise` loop still owns
  restart/backoff/limits — S9 confers **no remote restart, no remote
  `link`, no cross-node supervision *tree***. The observer merely
  *learns* the remote actor restarted or went down.
- `girder-core` gains **no** node concept (as in S8 D1). `MonitorEvent`
  (`Restarted{name,old,new}` / `Down{name,incarnation,reason}`) is
  *already the exact right shape* — the remote node knows its own
  `IncarnationId`s and sends them. Node-scoping stays a runtime wrapper
  (`monitor_remote(NodeId, ActorName)`), not a core change.
- **Transport (`girder-transport`) stays byte-for-byte untouched** — it
  is a dumb byte mux (C1 layering). All S9 vocabulary is a *runtime*
  control layer atop the existing `WireMsg` request/reply.

## What exists (the precise gap)

- **Local supervision is complete:** `supervise()` emits
  `MonitorEvent::{Restarted,Down}` on a per-actor
  `broadcast::Sender<MonitorEvent>`; `Runtime::monitor(name) ->
  Option<Receiver<MonitorEvent>>` subscribes locally.
- **The wire is request/reply only:** `connect()`'s serve loop decodes
  each inbound `WireMsg{to,message_type,payload,correlation}` and routes
  `to` into the **local registry** via `self.call`. There is **no
  control vocabulary** (no "subscribe", no server-initiated push) and
  **no fire-and-forget** primitive — `*End::request` always awaits a
  reply oneshot.
- **S8 gives only node granularity:** `PeerDown{node}` fires when the
  link dies; it cannot say "remote actor *svc* on a *live* peer died."

## Decisions

| # | Decision | Rationale |
|---|---|---|
| **D1** | **Runtime-level control vocabulary over the *existing* `WireMsg`; transport + core untouched.** Reserve a `message_type` namespace (`@sub` / `@evt`) that `connect()`'s serve loop intercepts **before** routing to `self.call`. `@sub{actor}` = "start sending me this actor's `MonitorEvent`s"; `@evt{actor,event}` = one serialized `MonitorEvent`. | Keeps the C1 layering rule absolute: `girder-transport` is a dumb mux (zero change), `girder-core` gains no node concept (S8 D1). A reserved namespace is the minimal honest mechanism — a typed runtime wire enum would restructure the gated `WireMsg` encode/decode for no functional gain. `ActorName` is opaque-by-convention and host-assigned, so an `@`-prefixed control type cannot collide with a guest `message_type`. |
| **D2** | **Push reuses request/reply: each `@evt` is an ordinary `WireMsg` request whose reply is empty.** No fire-and-forget added to the transport. | The transport has no one-way primitive and the discipline forbids churning the gated leaf crate. An empty-reply request *is* a one-way notification with free delivery confirmation + natural backpressure. Zero transport change; the proven phase-1/2/3 path carries it. |
| **D3** | **Delivery type = `girder-core::MonitorEvent`, addressed by a runtime `monitor_remote(peer: NodeId, name: ActorName) -> broadcast::Receiver<MonitorEvent>`.** No new event type. | `MonitorEvent` already carries `name`+`incarnation`+`Termination`/restart edges; the remote node owns and sends real `IncarnationId`s. A parallel "remote event" type would be redundant and split the vocabulary. The `(NodeId,ActorName)` scoping is the wrapper, exactly mirroring S8's `monitor_peer`. |
| **D4** | **Subscription lifetime is bounded by S8 peer-liveness — no separate timeout/heartbeat.** When `connect()`'s loop ends (link dead, the S8 substrate), every remote subscription *through* that peer ends; the observer already gets `PeerDown{node}` (S8) as the terminal signal. The remote side's forwarder task dies with the link. | This is the designed S8→S9 composition: S8 is the detector substrate S9 builds on. A live-peer/dead-actor is `@evt(Down)`; a dead peer is `PeerDown` — together they cover both failure granularities with **no new liveness machinery**. |
| **D5** | **Smallest gated increment.** `monitor_remote(peer,name)` sends `@sub`; the peer's serve loop intercepts `@sub`, calls its local `self.monitor(name)`, spawns a forwarder that re-sends each `MonitorEvent` back as an `@evt` request; the origin's serve loop intercepts `@evt` and delivers to the local `monitor_remote` broadcast. **Gate:** `c1_remote_actor_down_observed` — A `monitor_remote(B,"svc")`; B spawns a faulty "svc" that traps past its restart limit; B's *local* supervisor emits `Down`; A observes that `Down` with the real `FailureClass`. Deterministic (reuses the `faulty-actor` fixture + existing supervision); loopback (control vocabulary is transport-agnostic — TCP/QUIC already gated for the byte path). | Maximum reuse: no transport change, no core change, no new liveness. Only new surface = the `@sub`/`@evt` intercepts in the serve loop + the `monitor_remote` channel. Same gate shape as every C1/S8 increment. |

## Deliberate omissions (deferred, honest — not gaps)

| Deferred | Why |
|---|---|
| **Remote `link` / remote restart / cross-node supervision *trees*.** | The §2.3 transparency line (D1). S9 is monitor-only observation; supervising a remote subtree is a different, larger model (and arguably an anti-goal). |
| **Subscription resync after a transient reconnect.** | v1 ends a subscription on peer-down (D4) and surfaces `PeerDown`; the observer re-subscribes explicitly on reconnect. Automatic resync needs a membership/epoch view (out of scope, named). |
| **`@sub` unsubscribe / subscription GC.** | v1 subscriptions live until peer-down. Explicit unsubscribe + forwarder GC for long-lived churny observers is a follow-up; the bounded-by-peer-liveness rule keeps v1 leak-free for the common case. |
| **Backpressure beyond the per-`@evt` ack.** | The empty-reply request gives one-event-at-a-time delivery; a high-rate restart storm is throttled by that round-trip. Windowed/batched delivery is a perf follow-up (no measured need — §18). |
| **Transport auth.** | Still S4/S7-deferred (orthogonal). |

## Status

**RESOLVED → BUILT & gated.** Decision resolved first (the §2.3
constraint keeps it monitor-only/observation), then implemented exactly
as planned (S4→C1, S5→T1, S6→phases, S7→QUIC, S8→detect):

- **D1** — `@sub`/`@evt` reserved-`message_type` vocabulary intercepted
  in `connect()`'s serve loop *before* `self.call`. `girder-transport`
  and `girder-core` are **byte-for-byte untouched**; the core↔wire
  conversion is a runtime-local serde mirror (`WireMonitorEvent`/
  `WireTermination`/`WireFailure`) so `girder-core` stays dep-free.
- **D2** — each `@evt` is an ordinary `WireMsg` request with an empty
  reply; no fire-and-forget added to the gated leaf crate.
- **D3** — `Runtime::monitor_remote(NodeId, ActorName) ->
  broadcast::Receiver<MonitorEvent>` delivers the *existing*
  `girder_core::MonitorEvent`; it `await`s the `@sub` ack so the remote
  forwarder is subscribed before return (no early-event race).
- **D4** — the forwarder loop dies when `end.request` fails (link dead,
  the S8 substrate); subscription lifetime is bounded by S8
  peer-liveness, no new heartbeat. Pairs with `monitor_peer`'s
  terminal `PeerDown`.
- **Gate** — `c1_remote_actor_down_observed`: A `monitor_remote(B,"svc")`;
  B's faulty `svc` traps past its local restart limit; B's *own*
  supervisor declares `Down`; A observes it as
  `Termination::Failed(FailureClass::Trap(_))` across the node boundary.
  Restart events arrive as `Restarted` en route. Deterministic
  (loopback; reuses `faulty-actor` + existing supervision). Full
  `ci-local` ALL GREEN (default + `--features quic` leg).

Remote `link`/restart/supervision-trees, reconnect resync,
unsubscribe-GC, and windowed backpressure remain deferred with
rationale. The §15.2 promotion (cross-node *actor monitor* done; remote
restart/`link`/trees still deferred) is recorded in `DESIGN.md` §0 +
§15.2. Transport, core, phases 1–3 and S8 are untouched.
**Nothing remains on the cross-node actor monitor.**
