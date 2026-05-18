# S8 — cross-node failure detection + supervision (resolved: decision + scoped plan)

Resolves design spike **S8** from `IMPLEMENTATION.md`. Like S4/S5/S6/S7
this is a *decision and a scoped plan, **not code***. It is the next
distributed primitive after C1 phases 1–3 (loopback/TCP/QUIC, all DONE &
gated): you cannot supervise or migrate a remote actor you cannot *detect*
as failed, so detection comes first. Section refs (§) point into
`DESIGN.md`. Follows the S4 "explicitly OUT of the first cut" list
(partition detection beyond connection-drop; cross-node supervision).

## The binding constraint (this shapes everything)

§2.3 is a hard non-goal: Girder is **not a distributed-Erlang clone, not
a transparent distributed system.** §15.2 explicitly *defers*
"cross-node supervision" and "network-transparent messaging." So S8 is a
Phase-C net-new item promoting a §15.2-deferred concern (exactly as C1
itself was) — and it must do so **without** transparency:

- A node supervises **only its own local actors**. There is **no remote
  restart**, no remote `link`, no supervisor reaching across a node
  boundary. The local `supervisor::supervise` loop, `FailureClass`,
  ONE_FOR_ONE + backoff, and `MonitorEvent` stay **exactly as they are**.
- Cross-node is **observation only** — the BEAM `monitor` subset, never
  the `link`-with-remote-restart superset. A node may *learn* that a peer
  (or, later, a specific remote actor) is gone; it may not *control* it.
- This is the direct analogue of C1's layering rule: local
  `ActorName`/§5.3/`IncarnationId` semantics unchanged; **node-scoping
  lives in the transport/runtime seam, not in `girder-core`**.

## What exists today (the precise gap)

- **Local supervision is complete and intra-node:** `supervise()` (one
  task/actor, ONE_FOR_ONE, restart limit + exponential backoff) emits
  `MonitorEvent::{Restarted,Down}` on a `broadcast`; `Runtime::monitor(name)`
  subscribes; faults are classified into `FailureClass`
  (Trap/ResourceExhausted/DeadlineExceeded/SupervisorKilled).
- **C1 surfaces remote failure *synchronously only*.** `call_remote`
  maps `TransportError::Closed` → `CallError::CalleeFailed`, unknown peer
  → `NoSuchActor`. Phases 2/3 made an in-flight call **fail fast** on a
  dropped link (the `closed` flag; `serve_next() → None`). But if you
  hold *no* in-flight call, **nothing tells you a peer died** — there is
  no asynchronous liveness signal and no cross-node monitor.
- **`MonitorEvent::Down` is addressed by local `{name, incarnation}`.** A
  remote actor is `(NodeId, ActorName)` and the local node does not know
  the remote `IncarnationId`. The existing event shape cannot represent a
  remote down without a node-scoped wrapper.

The gap is therefore two distinct things, of very different size:
**(a) peer/node-loss detection** (the connection already half-tells us —
cheap, deterministic, no wire change) and **(b) per-remote-actor down
while its node lives** (needs the peer to *push* a notification — a wire
protocol). S8 resolves (a) as the increment and defers (b) behind it.

## Decisions

| # | Decision | Rationale |
|---|---|---|
| **D1** | **Explicit, node-scoped, observation-only — never transparent.** No remote restart/`link`; each node supervises only local actors; `girder-core` gains **no** node concept. Cross-node = a *monitor* that delivers a node-scoped down signal. | The §2.3 / §15.2 line is non-negotiable. Same discipline as C1 (node-scoping in the transport, core untouched). Anything else would be the distributed-Erlang clone Girder explicitly is not. |
| **D2** | **Detection v1 = connection-liveness, reusing the phase-2/3 `closed` mechanism. No new wire format, no heartbeat yet.** A dropped/closed peer link is promoted from "only observable as a synchronous `call_remote` error / `serve_next()→None`" into an **explicit async signal**. | The phase-2/3 reader task already sets `closed` and ends `serve_next` on link death — the detector substrate is *already built and gated*. The smallest honest increment is to *surface* it, not invent a failure detector. Heartbeat/keepalive for silent half-open links (QUIC has keep-alive; TCP would need an app-level ping) is a named later sub-increment (D-defer). |
| **D3** | **Representation = a node-local synthesized `PeerDown { node: NodeId }`, delivered on a `Runtime::monitor_peer(NodeId)` subscription — *not* a `girder-core::FailureClass`/`MonitorEvent` change.** In-flight remote calls keep their already-shipped `CallError::CalleeFailed` mapping (no churn of the C1 surface). | Peer-loss is a transport/runtime concept; pushing it into `girder-core`'s local fault taxonomy would violate D1's layering and churn a shipped, gated surface for no need. A typed `CallError::Unreachable` is *possible later* but deferred — `CalleeFailed` is already correct and tested. |
| **D4** | **Cross-node *actor* Down (a remote actor dies while its node lives) is deferred behind a wire `Down`-notification protocol.** v1 detects **peer/node** loss only. If the node is gone, every actor on it is unreachable — peer-down *subsumes* node-death, which is the common, deterministic case. | Per-remote-actor liveness needs the peer's local supervisor to *push* `Down` over the transport to interested remote monitors — a genuine protocol extension (frame type, subscription registry, `(NodeId,ActorName)` addressing). That **is** the §15.2 "cross-node supervision" item; v1 is the foundational detector it will build on. Defer, named, not hacked. |
| **D5** | **Smallest gated increment.** `Runtime::monitor_peer(NodeId) -> broadcast::Receiver<PeerDown>`; the `connect()` server loop already exits when `serve_next()` returns `None` — emit `PeerDown(node)` there and remove the peer from the table. **Gate:** `c1_peer_down_observed` — A connects to B; B's endpoint is dropped; A's `monitor_peer(B)` yields `PeerDown(B)` **and** a concurrent `call_remote(B,…)` fails fast. Parity asserted across loopback/TCP (and QUIC under `--features quic`), reusing the existing deterministic drop semantics. No new wire format. | Maximum reuse of the phases-1/3 machinery; the only new surface is the `monitor_peer` channel + the emit-on-`serve_next`-end hook. Deterministic (no timing). Same gate shape as every prior C1 phase. |

## Deliberate omissions (deferred, honest — not gaps)

| Deferred | Why |
|---|---|
| **Heartbeat / keepalive / silent half-open detection.** | v1 detects *closed* links deterministically; a silently-wedged peer that never closes needs liveness probing (φ-accrual or fixed-interval ping). QUIC already has keep-alive; a uniform detector is its own increment. Named, not built. |
| **Per-remote-actor `Down` push protocol (true cross-node supervision, §15.2).** | The D4 wire extension. The real "cross-node supervision" item; v1 is its detector substrate. |
| **Remote restart / remote `link` / migration.** | §2.3 transparency non-goal (D1). Migration is its own §15.2 item that *depends on* this detector. |
| **Partition vs. node-death disambiguation; failure-detector tuning.** | A dropped link cannot by itself distinguish "peer crashed" from "network partitioned." v1 reports the *observable* (link down); richer semantics need the heartbeat + a membership view. |
| **Transport auth.** | Still S4/S7-deferred (orthogonal). |

## Status

**RESOLVED → BUILT & gated.** Decision resolved first (the §2.3
non-transparency constraint fixes the shape — observation-only,
node-scoped, core untouched), then implemented exactly as planned
(S4→C1, S5→T1, S6→phases, S7→QUIC):

- **D1** — `PeerDown { node: NodeId }` lives in `girder-runtime`, **not**
  `girder-core`; it is *not* a `MonitorEvent`/`FailureClass` and confers
  no remote restart/`link`. Local supervision (`supervise`,
  `FailureClass`, ONE_FOR_ONE, `MonitorEvent`) is byte-for-byte untouched.
- **D2/D5** — emit hook added at the end of `connect()`'s serve loop:
  when `serve_next() → None` (the already-built-and-gated phase-2/3
  link-death substrate) the peer is removed from the table and a
  `PeerDown` is broadcast. No new wire format; no heartbeat.
- **D3** — `Runtime::monitor_peer(NodeId) -> broadcast::Receiver<PeerDown>`
  (lazy channel, subscribe before/after `connect`). In-flight
  `call_remote` keeps its shipped `CalleeFailed` mapping; a *post-down*
  call fails fast (`NoSuchActor`, peer dropped). No C1-surface churn.
- **Gate** — `c1_peer_down_observed`: subscribe, `connect`, drop the peer
  end, assert `PeerDown { node }` arrives (bounded, never hangs) and a
  fresh `call_remote` fails fast. Deterministic over loopback; the
  transport-agnostic `serve_next→None` path for TCP/QUIC is already gated
  by `{tcp,quic}_connection_drop_fails_fast`. Full `ci-local` ALL GREEN
  (default + `--features quic` leg).

Per-remote-actor down (the wire `Down`-push protocol — the genuine
§15.2 cross-node *supervision* item), heartbeat/keepalive,
partition-vs-death, remote restart/`link`, and migration remain deferred
with rationale (D4 + omissions). The §15.2 promotion (cross-node
*detection* v1 done; cross-node *supervision* still deferred) is recorded
in `DESIGN.md` §0 changelog + §8.4/§15.2. Phases 1–3, the runtime seam,
and `girder-core` are untouched. **Nothing remains on detection v1.**
