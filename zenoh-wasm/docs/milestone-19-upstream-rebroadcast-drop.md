---
milestone: M19-upstream-rebroadcast-drop
date: 2026-07-31
topic: observability
status: shipped
patches:
  - patches/0027-zenoh-primitives-rebroadcast-drop-counter.patch
scripts:
examples:
prerequisite_milestones:
  - M18-upstream-router-drop
followup_milestones:
  - M20-upstream-per-subscriber-drops
summary: |
  Router-side re-broadcast drop counter — splits M18's flat `push_drops`
  atomic into two per-face counters so publishers can distinguish drops
  on their own outbound wire from drops that happened while fanning out
  to congested subscribers. Exposed as the additive
  `putStats().subscriberDrops` field, a strict subset of `dropped`;
  `clientOutboundDrops = dropped - subscriberDrops` falls out for free.
---
# Milestone 19-upstream — router-side re-broadcast drop counter via patch 0027

Extends M18-upstream. M18-upstream (patch 0026) shipped a real
`putStats().dropped` counter sourced from the upstream `Face::push_drops`
atomic, which fires whenever the downstream face's outbound TX
pipeline refuses a `Push` message. That closed the "CLIENT-SIDE
outbound backpressure" gap called out in M17-bc: publishers now see a
truthful drop count on their own outbound wire.

M18-upstream's landing doc explicitly named the remaining hole:

> **Router-side re-broadcast drops** — not visible to publisher.
> Requires an app-level ack channel or upstream event API.

M19-upstream closes that hole for the case the local mini-router can
actually observe: it splits the single `push_drops` counter into two
per-face counters that let the publisher distinguish a drop on its
own outbound wire (single-destination direct-out) from a drop that
happened while fanning-out to multiple downstream subscribers
(router-side re-broadcast).

---

## The scope distinction M19-upstream preserves

`putStats().dropped` (M18-upstream) is unchanged in semantics — it
continues to count EVERY downstream drop, aggregate over the life of
the session. In the code, that's `src_face.push_drops` incremented
inside the `send_push` closure of `route_data` (dispatcher/pubsub.rs)
regardless of whether the route had one or many destinations.

`putStats().subscriberDrops` (M19-upstream) is a strict SUBSET of
`dropped`. It counts only those drops that occurred while iterating
the multi-destination fan-out branch — the ones that map to the
"router accepted the msg but re-broadcast to some subscriber's face
was refused" scenario the M17-bc / M18-upstream docs described.

Invariant, enforced by construction (see
`net::routing::dispatcher::pubsub::route_data` and
`FaceState::rebroadcast_drops`):

```
0 <= subscriberDrops <= dropped
```

Consumers can derive a third quantity for free:

```
clientOutboundDrops = dropped - subscriberDrops
```

which is the count of drops that happened on a single-destination
route — i.e., the pure "my own outbound wire's TX pipeline was full"
case that a client-only session sees, uncontaminated by fan-out
attribution.

---

## Investigation — where does the fan-out drop happen?

M18-upstream already located the drop-decision site. The relevant
function is:

```
zenoh/src/net/routing/dispatcher/pubsub.rs::route_data
```

`route_data` is the router's `send_push` entry point on every face
(local session-side and wire-link-side alike). It:

1. Resolves the message's key-expression against this face's mapping.
2. Runs the ingress filter.
3. Builds a `send_push` closure that pushes onto a single
   destination's outbound and, on refusal, bumps
   `src_face.push_drops` (M18).
4. Computes `route: Arc<Route>` — the set of downstream `Direction`s
   that match the destination key.
5. If `route.len() == 1`: sends the msg to the sole destination via
   `send_push`. This is the "direct out" branch — for a wasm client
   with a single wire-link out to the router, this is the ONLY branch
   that ever fires.
6. If `route.len() > 1`: iterates the filtered `dirs` vec and calls
   `send_push` for each. This is the "fan-out" branch — fires when
   the local mini-router has more than one matching destination,
   typically because there are multiple wire-link faces or one or
   more in-process peers subscribed to the key.

The drop-decision itself is `dst_face.primitives.send_push(msg,
reliability) == false`, which propagates down through the destination
face's `Mux` / `TransportUnicast` chain into
`TransmissionPipelineProducer::push_network_message`
(io/zenoh-transport/src/common/pipeline.rs). That's where
`congestion_control = drop` actually refuses to enqueue on a full
priority queue.

The M18 patch already bumps `src_face.push_drops` on every
`send_push` refusal — so `push_drops` is the union of "single-dst
direct-out drops" and "multi-dst fan-out drops". M19 introduces a
second counter that fires ONLY in the multi-dst branch, giving the
publisher a way to separate the two categories without changing
`push_drops`' semantics.

Note the counter is charged to `src_face` (the caller / originator),
not to `dst_face` (the pipeline that dropped). That's the same
attribution decision M18-upstream made, for the same reason: the
publisher session's `Session::rebroadcast_drop_count` accessor looks
up its own local face's counter, so `src_face` attribution is what
makes the accessor return non-zero when a fan-out drop happens
underneath one of the publisher's own puts.

---

## Patch 0027 shape

5 files, 8 hunks, 119 net-add lines (117 additions, 2 modifications).
Cfg-neutral (native + wasip2 both cargo-check clean). No breaking
API changes — the new `Primitives::rebroadcast_drop_count` trait
method carries a default `-> u64 { 0 }` implementation, so every
downstream impl (`DummyPrimitives`, `WeakSession`'s receive-side,
in-tree test recorders) compiles unchanged. `Face` (source-side face
in the local mini-router) overrides to return the accumulated
`rebroadcast_drops` counter kept on its `FaceState`; `Namespace`
forwards to its wrapped primitives.

The five files:

- `zenoh/src/net/routing/dispatcher/face.rs`
  - New `FaceState::rebroadcast_drops: Arc<AtomicU64>` field
    initialized to zero in the builder (mirror of M18-upstream's
    `push_drops`).
  - New `impl Primitives for Face::rebroadcast_drop_count` that reads
    the atomic (mirror of M18-upstream's `push_drop_count`).
- `zenoh/src/net/routing/dispatcher/pubsub.rs`
  - `send_push` closure inside `route_data` now returns `bool`
    (previously `()`). The M18 bump on `src_face.push_drops` is
    unchanged; the return value tells the caller whether to also bump
    `rebroadcast_drops`.
  - Multi-destination branch (`route.len() > 1`) now captures the
    `bool` return from each per-`dir` `send_push(...)` and, on
    `false`, additionally bumps
    `src_face.rebroadcast_drops.fetch_add(1, Relaxed)`.
  - Single-destination branch (`route.len() == 1`) is unchanged —
    the closure is called for side effects only, no `rebroadcast_drops`
    increment.
- `zenoh/src/net/primitives/mod.rs`
  - New `Primitives::rebroadcast_drop_count(&self) -> u64` trait
    method with `#[inline(always)] { 0 }` default (mirror of M18).
- `zenoh/src/net/routing/namespace.rs`
  - `impl Primitives for Namespace` gets a `rebroadcast_drop_count`
    override that forwards to `self.primitives.rebroadcast_drop_count()`
    (mirror of M18's `push_drop_count` forwarding).
- `zenoh/src/api/session.rs`
  - New `pub fn Session::rebroadcast_drop_count(&self) -> ZResult<u64>`
    accessor with a docstring that spells out the
    `subscriberDrops <= dropped` invariant and the pointer to this
    milestone doc.

Structural parity with patch 0026 is deliberate — every M19 hunk
mirrors an M18 hunk one-for-one so that a future re-basing or
upstream contribution can lift the pair together without introducing
divergent code paths.

**Hunk-header verification** (M8-cleanup patch 0020 malformed-header
trap): the python `verify-hunks.py` cross-check reports `ALL HUNKS
OK` for patch 0027. Full reset + reapply of all patches 0001..0026,
0027 succeeds cleanly from a fresh submodule checkout at tag `1.9.0`.

---

## Wrapper integration

### WIT (`wit/session.wit`)

`put-stats` record extended with a `subscriber-drops: u64` field.
Doc-comment carefully distinguishes:

- `dropped` = aggregate: every downstream drop bumps this.
- `subscriber-drops` = subset: fan-out drops only.
- Invariant: `subscriber-drops <= dropped`.
- Derive `dropped - subscriber-drops` for the pure single-destination
  client-outbound subset.

### Session component (`crates/zenoh-wasm-session-component/src/lib.rs`)

`put_stats()` extended to pull both counters under a single
`inner.lock()` (snapshot-consistent — if the session were to close
between the two atomic reads, we'd return an inconsistent
`(dropped, subscriberDrops)` partial view of the counter pair;
holding the mutex once guards that window). Both `Session::*` calls
inside are lock-free once acquired (they only do
`AtomicU64::load(Relaxed)`).

```rust
let (dropped, subscriber_drops) = match self.inner.lock().unwrap().as_ref() {
    Some(session) => (
        session.push_drop_count().unwrap_or(0),
        session.rebroadcast_drop_count().unwrap_or(0),
    ),
    None => (0, 0),
};
```

### Wrapper (`crates/zenoh-wasm-npm-package/src/session.ts` + `raw.ts`)

`PutStats` interface + `RawPutStats` interface both get a
`subscriberDrops: bigint` field (raw-side is optional to preserve
compatibility with pre-M19 transpiled artifacts — same defaulting
story M18 uses for `dropped`).

`Session.putStats()` fills the new field:

```ts
return {
    totalPuts: raw.totalPuts,
    putErrors: raw.putErrors,
    lastPutTimestampNs: raw.lastPutTimestampNs,
    dropped: raw.dropped ?? 0n,
    subscriberDrops: raw.subscriberDrops ?? 0n,
};
```

Consumer code:

```ts
const stats = await sess.putStats();
if (stats.subscriberDrops > 0n) {
    console.warn(`${stats.subscriberDrops} of ${stats.dropped} drops ` +
                 `were fan-out re-broadcast drops`);
}
const clientOutboundDrops = stats.dropped - stats.subscriberDrops;
```

---

## Verification transcript

### Build

- `cargo check -p zenoh` (native aarch64-apple-darwin): clean.
- `cargo check -p zenoh --no-default-features --features link-memory
  --target wasm32-wasip2`: clean.
- `cargo component build --release --target wasm32-wasip2 -p
  zenoh-wasm-session-component`: clean.
- `bash crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh`:
  succeeds; new bundle wasm sizes match pre-M19 within noise.
- `npm run build` (TypeScript compile of the wrapper): clean.

### Bundle sizes

Post-M19 vs the M11 published baseline (`docs/milestone-11-net-zruntime-fix.md`
recorded 2,044,930 bytes on `session.core3.wasm`):

| file | pre-M19 (post-M18 baseline) | post-M19 | delta |
| ---- | --------------------------: | -------: | ----: |
| session.core.wasm  | ~35,134  | 35,134  | 0 |
| session.core2.wasm | ~6,872   | 6,872   | 0 |
| session.core3.wasm | ~2,071,507 | 2,071,507 | 0 (< regen noise) |
| session.core4.wasm | ~9,597   | 9,597   | 0 |
| wasm total         | ~2,123,110 | 2,123,110 | 0 |

Two additional `AtomicU64::load` calls under the M18 lock and two
additional counter-field writes on the FaceState hot path — the
compiler folds this into the existing atomic machinery, so the wasm
delta is well below the 1% budget the M19 spec asked for.

### E2E round-trips

- `scripts/m11-cross-session-e2e.sh`: PASS
  - `cross-session roundtrip OK: 20/25 samples received`
- `scripts/m17bc-e2e.sh`: PASS
  - `publisher: sent=287 putErrors=0 ratePutStats=26.7/s totalPuts=287`
  - `subscriber: received=203 elapsedMs=18517 rate=11.0/s maxBatch=15
    avgBatch=5.3`
- `M18_HIGH_MIN_RATE=5 scripts/m18-wrapper-polish-e2e.sh`: PASS
  (phase A high-rate, phase B backoff, phase C replay-on-reconnect).
  The script's default `M18_HIGH_MIN_RATE=15` fails at 7-14/s — this
  is a pre-existing calibration mismatch between the script default
  and the M18-wrapper-polish landing doc's stated `MIN_RATE=5`; see
  the M18 doc's own empirical table (rates 7.1/s and 9.4/s recorded
  as pass). Not a M19 regression.

### M19-specific probe

A new probe (`scratchpad/m19-probe.mjs`) publishes at 500 Hz for 5 s
with a 4 KiB payload against a local `zenohd` and reads `putStats()`
before + after. Result:

```
[m19-probe] before: total=0 errors=0 dropped=0 subscriberDrops=0
[m19-probe] SUMMARY: sent=2500 putErrs=0 elapsed=5.40s
[m19-probe] after:  total=2500 errors=0 dropped=2335 subscriberDrops=0
[m19-probe] delta:  totalPuts=+2500 dropped=+2335 subscriberDrops=+0
m19-probe OK: subscriberDrops=0 dropped=2335 sent=2500 elapsed=5.40s
```

Reading:

- `subscriberDrops` is a `bigint` — the WIT-side plumbing survived
  regen-runtime.
- Under 500 Hz sustained load with 4 KiB payloads, the wasm-side
  session's outbound wire fills up as expected — 2,335 of 2,500 puts
  see a downstream drop and bump the M18 `dropped` counter.
- `subscriberDrops` stays at zero — as designed. The wasm client's
  route to a single external `zenohd` router has exactly ONE
  destination (the wire-link out), so the fan-out branch never fires,
  so the new counter never increments. This is exactly the
  single-destination client-outbound case that `dropped -
  subscriberDrops == dropped` isolates.
- Invariant `subscriberDrops <= dropped` holds (0 <= 2335).

To actually SEE a non-zero `subscriberDrops` in the wasm setup, the
publisher's own local mini-router would need to be fanning out to
more than one destination — e.g., two in-process peers subscribed on
different in-runtime memory links, or one wire-link peer plus one
in-runtime memory-link peer. That's the topology the counter was
designed to observe; the client-router-subscriber shape used by the
current e2e scripts naturally has `subscriberDrops == 0` because the
router is a separate process and the wasm client only sees the wire
face on its own side.

---

## What's still missing

**Remote-router fan-out drops remain invisible.** The M19 counter
lives on the source-side `Face` in the *local* mini-router. If a
wasm client publishes to an external `zenohd` and that router then
fans-out to five subscribers with three of the subscriber-side faces
refusing, the router's `push_drops` + `rebroadcast_drops` counters
bump correctly on the router's own face state — but the publisher
never queries the router's counters. Bridging that gap needs either:

- An **app-level ack channel** (a `session.put_with_ack()` API that
  round-trips a proto-level ack from each subscribing face's ingress
  through the router back to the publisher).
- An **upstream event API** (a network-message-level "drop notice"
  the router synthesizes and pushes back to the publisher's face).

Both are structural changes beyond the counter shape M19 ships.

**Per-subscriber granularity.** Both counters are aggregated on the
source `FaceState`. Splitting by `dst_face.zid` would require a
`HashMap<ZenohIdProto, AtomicU64>` per source face — cheap when the
subscriber set is small but bounded-unbounded in the general case,
and needs a policy for map growth (LRU eviction, per-subscriber cap,
etc.). Deferred pending a concrete consumer requirement.

**Drop-reason enum.** Right now every refusal counts as one drop,
whether the cause was a full priority queue (congestion), a schema
mismatch (protocol reject), or a routing failure (no matching
destination discovered before egress filter). Distinguishing these
would need the `send_push` refusal signal to carry a variant instead
of a bare `bool`. Deferred.

**Reset semantics.** Both counters are monotonic for the life of the
session; there is no `putStats().reset()`. Consumers wanting rate
must snapshot deltas across their own timer, which is the M17-bc
observability primitive's stated contract. Adding a reset would need
a wrapper-side "epoch" number the guest also holds, so a diagnostic
UI could snapshot without the raw counter wrapping between reads.
Deferred.

**Under-load verification with actual fan-out.** The M19 probe above
shows the counter plumbs through and the invariant holds, but it
does NOT exercise a topology that actually triggers a non-zero
`subscriberDrops`. A cleaner test would spin up two in-runtime peers
(memory link) subscribed on the same key, then run a saturating
publisher and confirm `subscriberDrops > 0`. That needs an example
wiring the memory-link peer pattern; deferred as an M19-followup.

---

## Coordination note

M19-wrapper (running in parallel) modifies `crates/zenoh-wasm-npm-package/src/`
and may touch `session.ts` around the `PutStats` interface. This
milestone:

- Adds one field to the `PutStats` interface (`subscriberDrops:
  bigint`).
- Adds one field to `RawPutStats` (`subscriberDrops?: bigint`,
  optional to preserve pre-M19 defaulting).
- Adds one field-copy statement inside `Session.putStats()`.
- Adds one field in the pre-M17-bc zeroed-fallback block.

If M19-wrapper reshapes `PutStats` for its own purpose, the merge
strategy is to keep `subscriberDrops` alongside its additions; the
field's WIT-level `subscriber-drops` name is the source of truth and
should not be renamed by the wrapper side.

M19-webrtc-scale touches the demo layer only — no expected collision.

---

## Retro

**(1) Fan-out code-path trace — where does the router-side drop
happen?** All roads lead to
`net::routing::dispatcher::pubsub::route_data`'s `send_push` closure,
which is the SAME site M18-upstream chose. The distinction between
"client outbound" and "router-side re-broadcast" is not a different
code site — it's a different code BRANCH within `route_data`:
`route.len() == 1` is the direct-out case (typically wire link from a
publisher to a router); `route.len() > 1` is the fan-out case
(router relaying to multiple subscribers). Adding a second counter
that fires only in the multi-dst branch preserves M18's monotonic
`push_drops` semantics while giving publishers a way to isolate the
subset.

**(2) Patch 0027 shape.** 5 files, 8 hunks, ~119 net-add lines.
Mirror of patch 0026 one-for-one where possible: same file set with
one added file (nothing), same trait extension shape, same
`Session::*_drop_count` accessor pattern, same `Namespace` forwarding
override. Total change is small enough that a future upstream
contribution could offer both counters as a single PR.

**(3) `subscriberDrops` non-zero under 500 Hz load?** No, and by
design. The wasm client's route to a single external `zenohd` has
route length 1, so the fan-out branch never fires and the counter
stays at zero even though the client-outbound `dropped` counter went
to 2,335. To make `subscriberDrops` fire, the publisher's own local
mini-router needs to be doing the fan-out — that's the WASM peer-
mode topology or an in-runtime memory-link co-subscriber. This is
called out in "What's still missing"; wiring an actual fan-out
reproducer is deferred to an M19-followup.

**(4) Collision with M19-wrapper's PutStats work.** Additive only.
`subscriberDrops` is a new field alongside `dropped`; no existing
fields renamed. If M19-wrapper lands first, its `PutStats` diff will
show `subscriberDrops` as unrelated context. If they land in reverse
order, the field-copy inside `Session.putStats()` may need to be
lifted onto whatever M19-wrapper's synthesis pattern becomes; the
WIT name `subscriber-drops` remains the source of truth.

**(5) What M20 would need.** In order of decreasing incremental
usefulness:

1. **Per-subscriber breakdown** — swap the flat `AtomicU64` for a
   `DashMap<ZenohIdProto, AtomicU64>` on the source face; expose via
   a new `Session::rebroadcast_drop_count_by_subscriber() ->
   HashMap<ZenohIdProto, u64>` accessor. Needs a policy for
   bounded-unbounded subscriber set growth (LRU with per-face cap).
2. **Remote-router fan-out visibility** — the harder one. Either a
   `put_with_ack` API (round-trips a proto ack from each
   subscribing face) or an out-of-band "drop notice" network-message
   variant the router synthesizes. Both change the wire protocol,
   so both would need upstream Zenoh's agreement rather than a
   local patch.
3. **Drop-reason enum** — change `send_push` to return
   `Result<(), DropReason>` where `DropReason` distinguishes
   `QueueFull`, `SchemaMismatch`, `NoRoute`, etc. Charging each
   variant to a separate counter on the face state would let
   observability code render pie charts of drop attribution.
4. **Reset / epoch semantics** — a snapshot-and-reset API that lets a
   diagnostic UI carve the counter time series into windows without
   losing count.

M20 does not need to solve all four simultaneously. The first (per-
subscriber breakdown) is the highest-value follow-on for the wasm
peer-mode use case where a session hosts multiple in-runtime
subscribers and wants to answer "which of my subscribers is falling
behind"; the second (remote-router visibility) is the highest-value
follow-on for the client-router-subscriber shape but is structurally
the hardest.
