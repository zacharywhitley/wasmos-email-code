---
milestone: M32-remote-router-design
date: 2026-08-01
topic: observability
status: design-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M22-upstream-drops
  - M23-lru
  - M29-widen-schedule
followup_milestones:
  - M33-dropnotice
summary: |
  Remote-router fan-out drop visibility (design doc) — enumerates the
  design space for surfacing remote-router fan-out drops to the publisher
  so a future milestone can pick a path with eyes open; recommends Option
  B (DropNotice frame).
---
# Milestone 32 — remote-router fan-out drop visibility (design doc)

Status: **design-only** — enumerates the design space for surfacing
remote-router fan-out drops to the publisher, so a future milestone
(M33+) can pick a path with eyes open. **Nothing ships in this
milestone**; no patches, no WIT changes, no wrapper code. The
deliverable is this document and its recommendation.

The problem was surfaced by M17-bc, partially closed by M18-upstream
(patch 0026), partially closed by M19-upstream (patch 0027),
enriched by M20/M22/M23/M29 (patches 0029/0030/0031/0045), and
deferred forward as "protocol-scope work" through every milestone
since. M32 is the milestone that finally sits down and writes the
trade-off table.

---

## Recap — what is already visible, what isn't

The M18/M19/M20/M22/M23/M29 counter family (all wired into
`Session.putStats()`) surfaces drops that happen either on this
session's own outbound wire or inside this session's LOCAL
mini-router when fanning out to in-process peers. In topology
terms:

```
[wasm publisher] ──wire──▶ [local mini-router (in-process)] ──wire──▶ [remote zenohd] ──▶ [subscribers]
                             │                                          │
                    push_drops here                       push_drops here — INVISIBLE
                    rebroadcast_drops here                rebroadcast_drops here — INVISIBLE
                    drops_by_reason here                  drops_by_reason here — INVISIBLE
                    drops_by_subscriber here              drops_by_subscriber here — INVISIBLE
```

Concretely, the counters bump on the `src_face` inside
`net::routing::dispatcher::pubsub::route_data` on the machine that
runs the code. The publisher's local mini-router is that machine;
the publisher's `Session::push_drop_count()` reads its local face's
counter. A REMOTE `zenohd` also has a `route_data`, also bumps its
own faces' counters — but the publisher has no channel back to
read them.

The M19-upstream doc explicitly named this hole:

> **Remote-router fan-out drops remain invisible.** The M19 counter
> lives on the source-side `Face` in the *local* mini-router. If a
> wasm client publishes to an external `zenohd` and that router then
> fans-out to five subscribers with three of the subscriber-side
> faces refusing, the router's `push_drops` + `rebroadcast_drops`
> counters bump correctly on the router's own face state — but the
> publisher never queries the router's counters.

Every subsequent milestone's "what's still missing" section carried
the same paragraph forward. M32 is where the paragraph turns into a
decision.

---

## Scope of the M32 decision

The publisher wants to answer: **"my message was accepted by my
outbound wire; did the downstream router successfully fan it out to
every matching subscriber?"**

Today the honest answer is "I don't know — my `putStats().dropped`
counter is definitionally zero for that case, because the drop
happened past my visibility horizon." M32 enumerates FOUR ways to
change that, plus one hybrid.

Non-goals:

* **Per-subscriber attribution ON THE REMOTE ROUTER.** M20/M23
  already give per-subscriber attribution for LOCAL fan-out; extending
  to remote attribution is orthogonal to visibility (either the
  mechanism carries per-subscriber granularity or it doesn't; that
  choice is called out per-option below).
* **Drop-reason enum for remote drops.** Same story: orthogonal.
* **QoS / backpressure control.** A publisher that CAN see remote
  drops might want to pause; that's a followup milestone once
  visibility exists.
* **Retries.** Same — surfacing drops enables retry policy, but
  retry itself is post-visibility work.

---

## Option A — `put_with_ack` protocol extension

**Shape.** Extend the Zenoh Push protocol so the publisher can
attach an ack-request flag to a `Push` message. The router
originates a `PushAck { seq, delivered_count, dropped_count,
drops_by_reason }` frame after it has completed fan-out (or, in a
looser variant, after it has attempted fan-out). Publisher-side
`Session::put_with_ack(...)` returns a future that resolves with the
ack payload.

**Wire changes.**

* New network message variant `NetworkBody::PushAck { rid: RequestId,
  delivered: u32, dropped: u32, drops_by_reason: [u32; 5] }`. Approx
  40 LOC in `commons/zenoh-protocol/src/network/*` for the
  variant + codec.
* Push message extended with an optional `ack_rid: Option<RequestId>`
  header. Approx 20 LOC in `commons/zenoh-protocol/src/network/push.rs`
  and its codec (breaking codec bytes; needs a Zenoh minor-version
  bump).
* Router-side: `route_data` accumulates a per-put `AckAggregator`
  keyed by `(src_zid, rid)`, decrements as each `send_push` returns,
  emits `PushAck` when all destinations have responded (or on a
  deadline timer). Approx 120-180 LOC in
  `net/routing/dispatcher/pubsub.rs` plus a new
  `AckAggregator` type (~80 LOC on `net/routing/dispatcher/face.rs`
  or a new module).
* Publisher-side: pending-ack map on `Session`, resolved when a
  matching `PushAck` arrives on any face. Approx 120 LOC in
  `zenoh/src/api/session.rs` plus dispatch on `Face::send_response`
  (or a new hook) to route inbound `PushAck` into the map.

**LOC totals (upstream).** ~400-600 LOC net add in upstream Zenoh,
touching 5-8 files, several of which are on the protocol hot path.

**Wrapper LOC.**

* WIT (`wit/session.wit`): new `put-with-ack: func(...) -> result<ack-report, ...>`
  method + `ack-report` record. ~30 LOC.
* Session component (`crates/zenoh-wasm-session-component/src/lib.rs`):
  new `put_with_ack` method that wraps `session.put_with_ack()`.
  ~40 LOC.
* Wrapper (`crates/zenoh-wasm-npm-package/src/session.ts`):
  `Session.putWithAck(...)` + `AckReport` interface + feature-detect
  fallback. ~80 LOC.
* Wrapper (`raw.ts`): optional method binding + type. ~20 LOC.

**Wrapper total.** ~170 LOC.

**Grand total.** ~570-770 LOC. Largest of the four.

**Backward-compat.**

* **Old routers with new publishers.** Old routers do not know the
  `ack_rid` header on `Push`. Two sub-cases:
  * If the header is added as a proper Zenoh protocol extension
    (`Extension` list, which upstream Zenoh already supports for
    unknown-tolerant additions), old routers will decode + IGNORE
    the extension. Publisher's ack future never resolves —
    publisher must apply a timeout. This is the safe path but
    requires the timeout to be documented as "expected on old
    routers, not a bug."
  * If added as a required header, old routers reject the message.
    Not acceptable.
* **New routers with old publishers.** Old publishers never set
  `ack_rid`; new routers see `ack_rid.is_none()` and skip the
  ack path entirely. Trivially compatible.
* **New router + new publisher, mixed subscriber set.** Ack sums
  only over destinations the ROUTER knows about at fan-out time.
  Late-arriving subscribers are invisible (same as today's
  per-put fanout — the message is not re-fanned).
* **Multi-hop router chains.** A publisher on router A publishing
  to a subscriber on router B (chained via inter-router hop) —
  router A's ack sums only over router A's fan-out, treating the
  inter-router hop as one destination. Whether that hop's onward
  fan-out succeeded is invisible. Fixable only by making
  `PushAck` itself hop-aware (aggregate across hops before
  responding to the origin), which is another ~100-150 LOC in
  the routing layer and a new interaction with the routing
  hat/graph. **This is a serious limitation for meshed
  deployments.**

**Performance overhead.**

* Per-put: one extra small message per put on the router→publisher
  path. At typical Push sizes (few KiB payload) an ack (~24 bytes
  before extension overhead, larger with `drops_by_reason`) is
  small in absolute terms but a **100% increase in message count
  in the direction router→publisher**.
* Router-side: one `AckAggregator` allocation per pending ack,
  freed on completion. At 1 kHz publish rate with 100ms typical
  completion time, ~100 aggregators outstanding per publisher.
* Codec: modest; new variant matches existing `Response`-family
  encoding size (~20 bytes overhead per ack).
* **Under load the ack path is itself subject to congestion drop
  on the router→publisher wire.** Ironically the mechanism
  intended to visibilize drops may itself become the drop victim.
  Publisher must treat "no ack received within deadline" as
  ambiguous ("delivered but ack lost" vs. "not delivered").

**Real-time latency.** Best available — the ack fires as soon as
fan-out completes on the router, so publisher sees the drop within
one router→publisher round-trip (typically ms to tens of ms). This
is what the "real-time" in the option name refers to. Bounded by
the ack-deadline timer.

**Scalability.**

* Per publisher: constant memory (bounded by the pending-ack map
  size, which is bounded by the ack timeout × publish rate).
* Per router: `O(pending_puts_across_all_publishers)`. For a
  router serving 1000 publishers at 100Hz each with 50ms typical
  completion, that's ~5000 aggregators in flight — manageable but
  not free. Memory per aggregator on the order of 40-80 bytes;
  ~400 KiB steady state on the busy router.
* Network: `O(publish_rate)` extra messages per publisher on the
  return path.

**Verdict.** Highest fidelity, highest cost, hardest to ship
correctly (especially multi-hop). Requires an upstream Zenoh PR
that changes the wire protocol.

---

## Option B — Drop-notice frame (router-initiated, batched)

**Shape.** Router accumulates per-publisher drop counters on its
own face state (which patch 0026/0027/0029 already does today), and
periodically pushes a `DropNotice { since_ts, since_seq,
dropped_delta, rebroadcast_delta, drops_by_reason_delta }` frame
back to every publisher-face that has bumped a counter since the
last notice. Batching keeps overhead low; delta-only encoding
keeps the frame small even under sustained load.

**Wire changes.**

* New network message variant
  `NetworkBody::DropNotice { since_ts_ms: u64, dropped_delta: u32,
  rebroadcast_delta: u32, drops_by_reason_delta: [u32; 5] }`.
  Approx 40 LOC in `commons/zenoh-protocol/src/network/*`.
* Optional per-subscriber breakdown attached as an extension list
  entry (list of `(zid, count)` pairs), sized-capped like the
  M23 LRU. Approx 30 LOC codec.
* Router-side: timer task per face (or a global flush task) that
  reads the M18/M19/M20 counters, computes deltas since the last
  flush, sends a `DropNotice` if any delta is non-zero. Approx
  150 LOC in `net/routing/dispatcher/face.rs` plus a `tokio::task`
  handle stored on `FaceState`. Config knob for flush cadence
  (default e.g. 250ms) + threshold (default e.g. 100 drops force
  early flush).
* Publisher-side: handler on `Face` that receives `DropNotice`
  and forwards to a `Session`-side counter set — mirroring the
  existing M18/M19/M20/M22 counter shape but for the REMOTE
  attribution. Approx 100 LOC in
  `zenoh/src/api/session.rs` + `Face::send_response`-style hook.

**LOC totals (upstream).** ~300-400 LOC net add.

**Wrapper LOC.**

* WIT: extend `put-stats` with a `remote-router-drops` record
  mirroring the existing `dropped` / `subscriber-drops` /
  `drops-by-reason` fields but attributed to remote fan-out.
  Approx 40 LOC.
* Session component: pass through the new counter set. Approx
  30 LOC.
* Wrapper: extend `PutStats` interface with the new record.
  Approx 60 LOC.

**Wrapper total.** ~130 LOC.

**Grand total.** ~430-530 LOC. Middle of the pack.

**Backward-compat.**

* **Old routers with new publishers.** Old routers never emit
  `DropNotice`. Publisher's `remoteRouterDrops` counters stay at
  zero (indistinguishable from "no drops happened"). Same
  ambiguity the current M18 field has for pre-M18 routers, and
  documented the same way.
* **New routers with old publishers.** Old publishers don't
  register a handler for `DropNotice` — either they silently
  ignore unknown network messages (need to verify the current
  decode path treats unknown variants as skip vs. error) OR the
  router must feature-detect the publisher (via handshake
  capability bit) and suppress the frame. Cleanest solution:
  add a "supports drop-notice" capability bit to the transport
  handshake; router only sends the frame to publishers that
  advertise it.
* **Multi-hop.** Each router in the chain accumulates ITS OWN
  drops on its own face state. The origin publisher receives
  DropNotice ONLY from the router it directly connects to; that
  router in turn should aggregate onward-hop drops into its
  own counters (or emit a chained DropNotice). Feasible but
  adds ~50 LOC per hop-boundary; the invariants around
  "double-counting between chained routers" need careful design.
* **Notice frame lost in transit.** Notices are cumulative deltas;
  a lost notice loses the deltas it carried. Mitigation: emit
  the notice on a reliable-QoS wire priority; alternately, encode
  the ABSOLUTE counter value (not delta) and let the publisher
  compute deltas, which is loss-tolerant at the cost of larger
  frames.

**Performance overhead.**

* Per-put: **zero** — no per-message overhead, either wire or CPU.
  This is B's biggest structural advantage over A.
* Per-second: one small frame per publisher per flush cadence,
  independent of publish rate. At 250ms cadence, 4 frames/second
  per publisher; at ~40 bytes/frame + extension overhead
  ~80 bytes total, that's ~2.5 kbps of overhead per publisher —
  negligible for any realistic transport.
* Router CPU: one atomic read per counter per flush per face —
  trivial.
* Under-load characterization: overhead is `O(publisher_count ×
  flush_cadence⁻¹)`, INDEPENDENT of drop rate. A publisher with
  1M drops/second and one with 0 drops/second cost the router
  the same (both get one frame per cadence, one carrying deltas,
  one carrying zeroes — or the router elides the zero-delta case
  and only the drop-experiencing publisher pays; even simpler).

**Real-time latency.** Bounded by the flush cadence. At default
250ms cadence, drops become visible within 0-250ms of occurring.
Tunable knob (config `router.drop_notice_cadence_ms`). The
threshold-based early-flush knob (flush immediately if delta
>= 100) preserves near-real-time visibility for drop bursts while
keeping steady-state overhead low.

**Scalability.**

* Per publisher: constant memory (small counter set + last-notice
  timestamp).
* Per router: `O(publisher_count)` memory for the per-face
  accumulator (already extant in patches 0026/0027/0029 —
  DropNotice repurposes the existing storage).
* Network: `O(publisher_count × cadence⁻¹)`, independent of
  publish rate — the STRONGEST scaling property of any option.
  A router serving 10 000 publishers at 4 Hz cadence = 40 kHz
  DropNotice traffic across all faces; still small in absolute
  terms.

**Verdict.** Best cost/benefit ratio. Router-initiated so no
per-put ceremony from the publisher. Batching decouples overhead
from drop rate. Multi-hop story is soluble with per-hop
accumulation. Only real downside vs. A is the per-put latency
(250ms typical vs. sub-ms for A) — which is fine for observability
but too coarse for a "put_with_ack for at-least-once delivery" use
case (which is a QoS problem, not this milestone's).

---

## Option C — Periodic drop-stats poll via admin space

**Shape.** Router exposes per-face push-drop counters via its
existing admin queryable at
`@/router/<zid>/faces/<face-zid>/drops` (or similar). Publisher
polls this queryable at desired cadence using the existing
`Session::get(...)` API. No new network-message type; the
observability channel is Zenoh's existing get/reply.

**Wire changes.**

* No new network message types. Uses existing `NetworkMessage::Request(Query)`
  and `NetworkMessage::Response(Reply)`.
* Extend the router-side admin queryable registration to include
  per-face drop counters. Approx 80-120 LOC in
  `zenoh/src/net/routing/hat/**/admin.rs` (or wherever the current
  admin space is registered) + a helper to render the
  M18/M19/M20/M23/M29 counter set as JSON or a proto-defined
  record.
* Config knob to enable the "drop stats in admin space" —
  probably always-on if the admin space itself is on, opt-out
  otherwise.

**LOC totals (upstream).** ~100-150 LOC net add — genuinely small,
because the transport mechanism (get/reply, admin space queryable)
already exists.

**Wrapper LOC.**

* WIT: no changes required for the primitive. Optionally a
  helper record type for the response payload. ~0-30 LOC.
* Session component: no changes.
* Wrapper: a helper `Session.getRemoteRouterDrops(routerZid?)`
  that wraps `session.get(...)` with a canonical selector and
  parses the response. Approx 50 LOC.
* Optional wrapper: a `RemoteDropsPoller` class that runs a
  background polling loop and surfaces the deltas as an
  event/observable, mirroring `PutStatsRateReporter`. Approx
  80 LOC.

**Wrapper total.** ~130 LOC (with poller) or ~50 LOC (raw only).

**Grand total.** ~180-280 LOC. **Smallest of the four options.**

**Backward-compat.**

* **Old routers with new publishers.** Old routers do not have
  the drop-counter admin entries. `Session::get(...)` on the
  selector returns an empty reply set. Publisher's poller sees
  "no data" and can either warn (feature-detect fallback) or
  silently zero the counters. Analogous to the current
  `getRouterConfig` pattern.
* **New routers with old publishers.** Old publishers simply
  don't poll. Zero additional cost.
* **Multi-hop.** Publisher's `Session::get` naturally traverses
  the mesh — the reply comes back from whichever router hosts
  the queryable. To query drop stats for INTERMEDIATE routers,
  publisher would issue separate gets to each router's admin
  space (routers advertise themselves via scouting / admin
  discovery). This is actually the ONLY option that natively
  handles multi-hop attribution without extra design work.
* **Access control.** The admin space is potentially sensitive
  — leaking per-face drop counts to any publisher may be
  undesirable. Would need to be gated by the existing admin-space
  ACL story (which mostly ships today).

**Performance overhead.**

* Per-put: **zero** — no per-message overhead.
* Per-poll: one `Query` / `Reply` round-trip. At typical Zenoh
  get overhead (~200 bytes wire, one router→publisher hop) this
  is significantly more per-frame overhead than B, but far
  less frequent — poll cadence is publisher-chosen, typically
  1-10s (much slower than B's default 250ms cadence).
* Router CPU: per-poll, the router walks its face list, formats
  the counters, sends a reply. Cheap in absolute terms; expensive
  compared to B's atomic-read-and-forget if the poll cadence is
  high.
* If a publisher polls at 1Hz for 10 000 publishers, that's
  10 kHz admin queries per router — comparable to B's 40 kHz
  DropNotice at 4 Hz cadence, but each admin query is
  significantly more expensive to process than a DropNotice
  push.

**Real-time latency.** Poor. Bounded by poll cadence, which is
publisher-side. Faster polling = higher overhead. Typical:
seconds to tens of seconds of latency. Acceptable for a
"periodic status page" use case; unacceptable for a
"pause-when-remote-router-is-dropping" reactive loop.

**Scalability.**

* Per publisher: `O(1)` memory (last-known counters, plus poll
  timer state).
* Per router: `O(publisher_count × poll_frequency)` request
  handling load. Scales POORLY if many publishers poll
  frequently. A slack-of-thumb: this option scales well when
  poll cadence is low (seconds+), scales badly when it's
  sub-second.
* Network: `O(publisher_count × poll_frequency)` — same story.
  At 1Hz poll from 1000 publishers, that's 1000 admin queries/s
  per router, comparable to a small heavy-use HTTP API.

**Verdict.** Cheapest to ship, cleanest for multi-hop, but
worst latency and worst under-load scaling. Best when the
consumer only needs "reasonably fresh" drop stats and is
willing to poll on a slow cadence. A viable INTERIM solution
if M32 discovers a consumer needs remote-drop visibility RIGHT
NOW and the LOC budget for A/B is too high.

---

## Option D — Async-hook API (consumer-facing, wire-agnostic)

**Shape.** Consumer registers a callback:
`session.onRouterDrop((notice: RouterDropNotice) => {...})`. Zenoh
internally chooses the wire mechanism (recommended: B). Consumer
API is decoupled from the wire.

**Wire changes.** None. Option D is a wrapper on top of another
option (typically B).

**LOC totals (upstream).** 0 new upstream LOC — Option D lives
entirely in the wrapper. **However**, D REQUIRES either A, B, or
C to be already shipped underneath. LOC for D is additive on top
of whichever is chosen.

**Wrapper LOC.**

* WIT: extend `session` resource with an
  `on-router-drop: func(callback: ...) -> ...`. WIT doesn't
  support closures directly across the ABI boundary — closest
  Zenoh-wasm precedent is polling via an existing
  `Subscription.next-sample`-style resource. So the "callback"
  is actually a `RouterDropSubscription` resource with a
  `next-drop-notice()` method. ~30 LOC WIT.
* Session component: ~50 LOC for the resource wiring.
* Wrapper: `Session.onRouterDrop(cb)` runs a `for await`
  loop over `RouterDropSubscription.nextDropNotice()` and
  invokes `cb` on each. ~80 LOC. Optionally an async-iterator
  form (`session.routerDropNotices()`) mirroring the M17-bc
  batch subscription iterator pattern. ~30 LOC.

**Wrapper total.** ~190 LOC ADDED ON TOP OF whichever wire
option is chosen.

**Grand total (D over B).** ~620-720 LOC.
**Grand total (D over C).** ~370-470 LOC.

**Backward-compat.** Inherits the story of the underlying option.
The wrapper layer's feature-detect surface (see M18/M19/M20
patterns) handles the "underlying capability absent → callback
never fires" case cleanly.

**Performance overhead.** Inherits the wire option's overhead.
The wrapper adds one bounded channel per subscription + one
tokio task; negligible.

**Real-time latency.** Inherits the wire option's latency.

**Scalability.** Inherits.

**Verdict.** Not a wire mechanism, an API-shape choice. The
question "should the consumer see drops via a callback or via
polling" is orthogonal to the "how does the publisher learn about
remote drops" question. If a wire mechanism (A/B/C) is picked, D
is a small additive ergonomics layer that any future milestone
can bolt on regardless.

---

## Option E — hybrid: admin-space poll for aggregate + rare DropNotice for bursts

**Shape.** A hybrid that came up mid-investigation. Not one of the
original four, but worth calling out:

* Router exposes drop counters via admin space (Option C
  mechanism) — publisher polls at slow cadence for baseline
  visibility.
* Router additionally emits a DropNotice (Option B mechanism)
  BUT only when a per-face drop-rate threshold is exceeded (e.g.,
  more than 1000 drops in a 250ms window) — the notice is a
  "hey, something's wrong" signal, not a routine data channel.
* Publisher's poller reacts to the notice by IMMEDIATELY
  re-polling the admin space at high cadence for the next N
  seconds, then relaxes back to baseline.

**Rationale.** Steady-state overhead of C (small; publisher-chosen
cadence). Burst-detection latency of B (bounded by the notice
frame, sub-second). Best of both worlds at the cost of two
mechanisms to design, ship, and version.

**LOC totals.** Approximately additive: C's ~130 + B's ~430 minus
the counter-plumbing overlap ~50 → ~510 LOC. Highest wrapper-side
complexity because two mechanisms have to be composed.

**When to pick E.** If M33+ real-world telemetry shows drop
distributions are bursty (long quiet periods punctuated by
congestion spikes), the hybrid may end up shipping anyway. But
that's a call worth deferring until B or C has shipped alone and
its real behaviour is measured, not a bet to place now.

---

## Comparison table

| Dim | A: put_with_ack | B: DropNotice | C: Admin poll | D: hook (over B/C) | E: hybrid |
| :-- | :--: | :--: | :--: | :--: | :--: |
| Upstream LOC | 400-600 | 300-400 | 100-150 | 0 | 400-550 |
| Wrapper LOC | 170 | 130 | 130 | +190 | 260 |
| Total LOC | **570-770** | **430-530** | **230-280** | +190 on top | **660-810** |
| New wire types | 2 (`PushAck`, `Push.ack_rid` ext) | 1 (`DropNotice` + optional ext) | 0 | inherits | 1 |
| Protocol version bump | yes (new message + `Push` header change) | recommended (new message + capability bit) | no | inherits | recommended |
| Backward-compat safe | yes with Extension pattern | yes with capability bit | yes (get returns empty) | inherits | yes |
| Per-put overhead | 1 ack msg + aggregator alloc | zero | zero | inherits | zero |
| Per-second overhead | O(publish rate) | O(1/cadence) | O(1/poll rate) | inherits | O(1/poll rate) + burst |
| Real-time latency | best (ms) | good (250ms tunable) | poor (s to 10s) | inherits | good (250ms burst) |
| Multi-hop story | hard (needs per-hop aggregation) | soluble | native (get traverses) | inherits | soluble |
| Per-subscriber attribution | possible in ack payload | possible in ext list | native (already in admin data) | inherits | native |
| Scalability | O(publish × publisher) | O(publisher / cadence) | O(publisher × poll rate) | inherits | O(publisher × poll rate) |

---

## Recommendation for M33+

**Recommendation: Option B (DropNotice), with Option D layered on
top when a real consumer asks for the callback shape.**

Reasoning:

1. **Cost/benefit.** B is roughly 2x the LOC of C but delivers
   real-time visibility (250ms typical vs. seconds), which is the
   ONE thing this whole design space is trying to solve. Paying 2x
   the code to actually meet the requirement is the right trade.
2. **Overhead scaling.** B's per-second overhead is decoupled from
   publish rate. A's per-put overhead scales with the very metric
   we're trying to observe (a publisher publishing hard is also
   the one generating the most acks). B's overhead is bounded by
   config, independent of workload. This matters more than raw
   LOC.
3. **Backward-compat.** B's capability-bit-gated approach is
   cleaner than A's Extension pattern, and both are cleaner than
   requiring a version cliff. B can ship in the field alongside
   pre-B routers without operational surprise.
4. **Multi-hop.** B's story (per-hop accumulation into
   already-existing counters, chained notice emission) reuses the
   M18/M19/M20 storage; A needs a whole new hop-aware ack
   protocol which is genuinely hard to specify.
5. **Upstream contribution posture.** A `DropNotice` frame is a
   plausible upstream Zenoh contribution — it fills an
   observability hole every Zenoh user has, uses idiomatic
   protocol patterns (like existing `KeepAlive` /
   `AckTimestamp`-style frames), and doesn't touch the Push
   codec. A `put_with_ack` is a much heavier upstream ask —
   changes the semantics of Push, competes with any future
   upstream at-least-once-QoS work, and is more likely to be
   rejected as scope-creep.
6. **When D matters.** Once B ships, a wrapper-only D layer costs
   ~190 LOC to give consumers the ergonomic callback shape they
   asked for. Ship it in the M-following whenever a consumer
   requests it; the underlying B counter set is enough for
   diagnostic polling in the interim.

**Fallback recommendation: Option C, if the M33+ budget is <200
LOC upstream and the consumer accepts second-scale latency.** A
20-line proof of concept can register a counter-serializing
queryable on the router's existing admin space in less than a
day. That's a real path if the M32-followup priority is "any
visibility at all, ship it now" and B is too expensive for the
current milestone slot.

**Do not pick A** unless a specific consumer requirement forces
per-put semantics (e.g., "publisher wants to retry on drop"). The
sub-ms latency is not worth the wire-protocol risk and the
multi-hop pain. If per-put semantics ARE the requirement, that
should be a separate protocol-level "at-least-once QoS"
milestone, not a bolt-on to observability.

**Do not pick E** in M33. Ship B first, measure real-world drop
distributions, and revisit E only if the measurements show
bursty patterns that B's cadence knob can't cover well.

---

## What M33+ implementation would need if B is chosen

Not a plan — just the shape of the M33+ investigation so this
milestone's recommendation carries actionable next-steps.

1. **Design the wire message.** Precise byte layout, extension
   list slot for per-subscriber breakdown, capability-bit
   negotiation, protocol version bump story.
2. **Router-side accumulator.** Where the flush timer lives —
   per face, per session, or global? What's the flush cadence
   default and the tuning knob path? Interaction with the M23
   LRU (evicted-subscriber counter needs to travel in the
   notice too).
3. **Publisher-side counter storage.** Where the remote-router
   drop counters live on `Session`. Whether they share the
   M18/M19/M20 counter fields (attribution collision) or get
   their own namespace (`remoteDropped`, `remoteSubscriberDrops`
   etc. — probably the latter for observability clarity).
4. **WIT surface.** Extend `put-stats` with a
   `remote-router-drops` sub-record? Or a top-level
   `remote-put-stats` companion? Both are viable; the sub-record
   is cheaper for consumers but couples the two counter families
   at the WIT level (harder to feature-detect independently).
5. **Multi-hop invariants.** Precise definition of what a chained
   `DropNotice` sums over and how double-counting is avoided.
6. **Test topology.** M11-cross-session covers single-hop; a M33
   probe would need a chained-router topology (publisher → router
   A → router B → subscribers) to exercise the multi-hop path.

---

## What was deliberately NOT investigated

* **Zenoh upstream community appetite** for any of A/B/C as
  contributions. This design doc is scoped to the wasm project's
  own patch chain. If M33+ intends to try upstreaming, that
  should include a preliminary sync with Zenoh maintainers
  before the code is written.
* **Retry policy.** Once drops are visible, what should a
  publisher do? Out of scope — that's the QoS milestone, not
  this one.
* **Backpressure.** "Publisher pauses when remote drops are
  rising" is a knob the M18/M19/M20 counters already enable for
  local drops; extending to remote drops is a trivial wrapper
  once B ships. Out of scope for the WIRE-mechanism decision.
* **Latency measurement of the visibility path itself.** How
  long does it take between "drop happens on the router" and
  "publisher observes the counter"? For A, one router→publisher
  round trip. For B, up to one flush cadence. For C, up to one
  poll cadence. Concrete numbers require an implementation to
  measure — deferred to M33+.

---

## Verification

* `scripts/m11-cross-session-e2e.sh` — unaffected (docs-only
  milestone; no code changed). Not re-run in M32 for this reason.
* Design doc is standalone-readable — the "Recap" and "Scope"
  sections above set enough context that a reader who has never
  seen M17-bc / M18 / M19 / M20 / M22 can still follow the
  trade-off table.

## Deliverables

* This document.
* No patches, no WIT changes, no wrapper code, no probe scripts.

## Retro

The four-option framing from the M32 milestone brief held up: A/B/C
are genuinely the three wire-mechanism choices, and D is genuinely
a consumer-API-shape choice orthogonal to the wire. The hybrid
Option E fell out of the analysis naturally and is worth calling
out for M33+ to keep in mind, though not to build on day one.

The dominant finding is that **Option B is the sweet spot**
because its per-second overhead is decoupled from publish rate,
which is the one property that matters most under production
load. Options A and C both have overheads that scale with
something the operator doesn't fully control (A: publish rate; C:
poll rate). Option B's overhead scales with a knob the router
operator sets and forgets.

LOC totals landed in the range predicted by pattern-matching to
patches 0026 (M18) and 0027 (M19) — each of those was ~200 LOC in
upstream Zenoh + ~40 LOC in the wrapper. Option B's ~300-400 LOC
upstream estimate is 1.5x-2x the M18/M19 shape, which tracks: B
introduces a new wire frame AND a router-side timer task AND a
publisher-side handler, versus M18/M19's pure atomic-counter
additions. If M33+ funds B, the LOC estimate is worth trusting to
within ±30%.

The recommendation to defer Option A entirely is the strongest
finding in this doc: `put_with_ack` sounds attractive because
it's the "most correct" answer, but it's expensive in the wrong
places (per-put wire overhead scaling with publish rate; wire
protocol change with multi-hop pain), and its "sub-ms latency"
advantage isn't what the observability use case actually needs.
If a future milestone genuinely needs sub-ms per-put ack
semantics, that's the at-least-once-QoS milestone, and it should
be scoped as such — not as an observability solution.
