# S11 — cluster membership + failure detector (resolved: scoped, decision not code)

Resolves design spike **S11** from `IMPLEMENTATION.md`. Like S4–S10 this
is a *decision and a scoped plan, **not code***. It consolidates the
three items S8/S9/S10 each explicitly deferred: **heartbeat / positive
liveness**, **partition-vs-death disambiguation**, and **automatic
(vs hand-wired) failover driving**. It is the capstone that turns the
manual S8/S9/S10 helpers into something a deployment can lean on — and,
like S10, the spike's first job is to *scope it away from a §2.3
anti-goal*. Section refs (§) → `DESIGN.md`.

## The reframing: membership ≠ transparent clustering

"Cluster membership" invites the §15.2 *distributed clustering* /
transparent-distribution direction §2.3 rejects. Split it:

1. **Transparent clustering** — location-independent naming, gossip
   dissemination, quorum consensus, auto re-addressing so callers never
   see node identity. **Stays deferred / anti-goal-adjacent** (§2.3
   "not a transparent distributed system"; §5.3 explicit addressing).
   S11 does **not** build this.
2. **An explicit, opt-in failure detector + membership view that *drives
   the primitives already built*** (S8 `monitor_peer`, S9
   `monitor_remote`, S10 `relocate_on_down`). The node set is *given*
   (operator-supplied peers, exactly as `connect` is today); S11 only
   adds **positive liveness** + a per-peer **Up/Suspect/Down** view and
   wires its `Down` transition into the existing `PeerDown` path. This is
   the honest, in-discipline half, and it is pure composition.

## What exists / the precise gap

- S8 detects link **close** (negative signal: `serve_next() → None`).
  A peer that is **wedged but still connected** (hung, GC-stalled,
  half-open NAT) is **undetectable** — S8 explicitly deferred heartbeat.
- S9/S10 fire only on a *delivered* `MonitorEvent::Down` (the remote
  supervisor still ran). A peer whose whole runtime froze emits nothing.
- There is **no membership view**: `peers` is a bare `HashMap`; nothing
  tracks liveness state or transitions; relocation is hand-wired per
  actor. "Is node B up?" has no answer between calls.

The gap is **positive liveness** + a **3-state view** + **auto-driving**
the built primitives — nothing more for v1.

## Decisions

| # | Decision | Rationale |
|---|---|---|
| **D1** | **Explicit, opt-in failure detector that *drives the existing primitives* — not transparent clustering.** The peer set stays operator-supplied (`connect`); no location-independent naming, no gossip, no quorum. Membership `Down` **feeds** the S8 `PeerDown` path (and thereby S10 `relocate_on_down`); it adds **no new failure surface** to `girder-core`. | Keeps the whole S8→S10 line's discipline: explicit, node-scoped, core untouched, §2.3 intact. Transparent clustering is the anti-goal-adjacent half (D-defer). |
| **D2** | **Positive liveness = a fixed-interval `@ping`/`@pong` runtime control vocabulary over the existing request/reply** (the *exact* S9 `@sub`/`@evt` pattern). Miss `N` consecutive ⇒ Suspect; miss `M ≥ N` ⇒ Down. **Not φ-accrual.** | Reuses S9's proven mechanism; `girder-transport` + `girder-core` byte-for-byte untouched. A fixed miss-threshold is deterministically testable (controllable interval); φ-accrual is adaptive/probabilistic — harder to gate, no measured need (§18). Named as a deferred robustness upgrade. |
| **D3** | **Per-peer 3-state view: `Up` → `Suspect` → `Down`.** `Down` is reached by heartbeat-timeout **or** the existing S8 link-close, and is **terminal for v1** (no auto-rejoin / anti-entropy). A network partition is reported as `Down` — the *observable* — **not** disambiguated from death. | One node cannot distinguish partition from death without a witness/quorum — stating that impossibility honestly is the right call (cf. S10's "anti-goal, said plainly"). `Suspect` exists so a brief stall doesn't instantly relocate (crash-loop guard, mirrors §8.3 backoff intent). Auto-rejoin needs anti-entropy → deferred. |
| **D4** | **Membership transitions drive the built primitives; they are not a parallel mechanism.** `Peer→Down` emits the same `PeerDown` S8 defined (now *also* from heartbeat-timeout, not only link-close); an optional registered relocation policy reuses S10 `relocate_on_down`. | Composition, not new vocabulary. A consumer already coding to `monitor_peer`/`relocate_on_down` automatically gains wedged-peer detection with **zero API churn**. |
| **D5** | **Smallest gated increment:** opt-in `Runtime::join_membership(peers, cfg)` spawning a per-peer heartbeat task + `monitor_membership() -> Receiver<MembershipEvent{node, Up/Suspect/Down}>`, with `Down` also firing the existing `PeerDown`. **Gate** `c1_membership_detects_wedged_peer`: A & B in a membership with a short interval; B stops answering `@ping` (a test hook) **without closing the link**; A's view goes `Up→Suspect→Down` within the miss budget and A observes `PeerDown` — the capability S8 alone *cannot* provide (link never closed). Deterministic via a controllable interval + a "freeze heartbeat" switch; reuses S9's control-frame path. | Maximal reuse (S9 vocabulary, S8 `PeerDown`, S10 policy); the only new surface is the heartbeat task + the 3-state view + the config. Same gate shape as every prior increment; the assertion is precisely the *new* power (wedged-but-connected detection). |

## Deliberate omissions (deferred / anti-goal-adjacent — explicit)

| Item | Status | Why |
|---|---|---|
| **Transparent clustering / location-independent naming / auto re-addressing** | Anti-goal-adjacent (D1) | §2.3 / §5.3. The whole S8→S11 arc is *explicit* distribution. |
| **Gossip / SWIM-style dissemination, multi-node membership agreement** | Deferred | v1 is each node's *local* view of *its* peers (operator-supplied set). Cluster-wide agreed membership = §15.2 distributed clustering. |
| **Partition-vs-death disambiguation (quorum / witness)** | Deferred (D3) | Impossible from one node's view; needs a quorum model — its own large spike. |
| **Auto-rejoin / anti-entropy / `Down`→`Up` recovery** | Deferred (D3) | `Down` terminal for v1; rejoin needs reconciliation state. |
| **φ-accrual / adaptive detector, RTT-aware thresholds** | Deferred (D2) | Fixed miss-count is the honest testable floor; adaptivity is a perf upgrade with no measured need (§18). |

## Status

**RESOLVED — decision + scoped plan, not code.** The reframing (D1:
explicit failure-detector driving the built primitives, *not* transparent
clustering) is the deliverable; the mechanism is the proven S9 control-
vocabulary pattern carrying `@ping`/`@pong` (D2) into a 3-state view (D3)
that *feeds* the existing `PeerDown`/`relocate_on_down` (D4) — transport,
core, S8–S10 untouched, no new failure surface.

**Decision point before implementing.** This is the **edge of the
defensible distributed surface**: S11 is the last increment that is clear
composition rather than new speculative infrastructure, and everything
past it (gossip, quorum, transparent clustering) is anti-goal-adjacent or
needs a use-case. Whether to build D5 now, or bank the reframing and stop
the distributed track here, is a scoping call worth surfacing — and it is
worth weighing against the standing **operator-side** blocker (A1: no
green CI run on a real runner — org billing + `TVM_WASM_PAT`), which no
further feature work closes. On a decision to proceed: implement D5
(`join_membership`/`monitor_membership` + `c1_membership_detects_wedged_peer`),
then record the §15.2 update (explicit failure-detector → done;
transparent clustering → still anti-goal-adjacent) in `DESIGN.md`
§0 + §12/§15.2. Phases 1–3, S8–S10, the runtime seam, and `girder-core`
stay untouched either way.
