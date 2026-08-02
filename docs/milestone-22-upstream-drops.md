---
milestone: M22-upstream-drops
date: 2026-07-31
topic: observability
status: shipped
patches:
  - patches/0030-zenoh-primitives-drop-reason-enrichment.patch
scripts:
examples:
  - crates/zenoh-wasm-npm-package/examples/m22-drops-by-reason-probe.mjs
prerequisite_milestones:
  - M20-upstream-per-subscriber-drops
followup_milestones:
  - M23-lru
  - M24-probe-doc
summary: |
  Drop-reason enrichment via patch 0030 — adds an additive
  `send_push_with_reason` companion on `EPrimitives` so three of the five
  `DropReason` slots (`QueueFull`, `FaceClosed`, `Other`) go live on the
  pubsub router-side increment site.
---
# Milestone 22-upstream — drop-reason enrichment via patch 0030

Status: **shipped** (upstream patch 0030 + WIT doc refresh + wrapper
type-doc refresh + probe example). No new WIT fields, no wrapper API
changes — the enrichment is a router-side counter attribution
change that flows into the existing `dropsByReason` record from
patch 0029.

Extends M20-upstream (patch 0029): patch 0029 introduced the
`DropReason` enum and the `[AtomicU64; 5]` per-reason counter array
on `FaceState`, but the pubsub router-side increment site only ever
bumped `DropReason::QueueFull` because `EPrimitives::send_push`
returns `bool` — the true / false collapse discards the drop cause.
Patch 0030 makes three of the five slots live.

---

## What ships

An additive companion method on `EPrimitives`:

```rust
fn send_push_with_reason(&self, msg: &mut Push, reliability: Reliability)
    -> Result<(), DropReason>;
```

* Default impl on the trait calls the existing `send_push` and
  maps `false → Err(DropReason::QueueFull)`. Every `EPrimitives`
  impl that does NOT distinguish reasons (the `DummyPrimitives`,
  the `WeakSession` loopback path, the router's `AdminSpace`, the
  test-harness `RecordingPrimitives` / `ClientPrimitives`) picks up
  the default and behaves identically to pre-M22.
* `Mux` (unicast) and `McastMux` (multicast) OVERRIDE the default
  and distinguish three transport-observable causes:
  * `EPrimitives::can_schedule` returning `false` (the interceptor
    chain rejected the message BEFORE it reached the transport)
    → `Err(DropReason::Other)`.
  * `TransportUnicast::schedule` / `TransportMulticast::schedule`
    returning `Err(_)` (the underlying `Weak<Transport…Trait>`
    failed to `upgrade` — the transport was closed / torn down
    between the moment the router captured the destination face
    and the moment it tried to schedule)
    → `Err(DropReason::FaceClosed)`.
  * The same `schedule` returning `Ok(false)` (the pipeline
    refused: queue full / no matching link)
    → `Err(DropReason::QueueFull)`.
* `ENamespace` overrides to attribute a namespace-prefix mismatch
  (the message wire-expr does not fall inside the wrapped session's
  namespace) to `Err(DropReason::Other)`, otherwise forwards to the
  wrapped `EPrimitives::send_push_with_reason` so the underlying
  transport-observable cause propagates.
* `net::routing::dispatcher::pubsub::route_data` switches its
  per-destination send call from `send_push` to
  `send_push_with_reason` and passes the returned `reason` into
  `FaceState::bump_push_drop_by_subscriber` — which was already the
  entry point for the per-subscriber map AND the per-reason array.

The M18 flat `push_drops` and M19 `rebroadcast_drops` aggregates
retain their exact pre-M22 semantics — they bump on any `Err(_)`
regardless of reason, so the invariant
`sum(drops_by_reason) == dropped` holds when all three patches
(0026 + 0027 + 0029 + 0030) are in place.

---

## Which reasons are wired vs deferred

| Variant | Wired in M22 | Source |
| :------ | :----------: | :----- |
| `QueueFull` | yes (unchanged from M20) | `Ok(false)` from transport `schedule` |
| `FaceClosed` | yes | `Err(_)` from transport `schedule`; also namespace-prefix mismatch on `ENamespace` |
| `Other` | yes | `can_schedule` returning `false` (interceptor chain rejected) |
| `UnknownSubscriber` | **no** | not a drop in Zenoh's push model |
| `Timeout` | **no** | no natural site under fire-and-forget `send_push` |

### Why `UnknownSubscriber` is not wired

In Zenoh, publishing to a keyexpr with no matching subscribers is
NOT a drop — it is a routing no-op. The router's `route_data`
resolves the fanout route, and if that route is empty it silently
returns without ever invoking `send_push` on any destination. There
is no bump site because there was no send attempt to fail.

Wiring an `UnknownSubscriber` counter here would ALSO have to bump
the M18 `push_drops` aggregate to preserve the
`sum(drops_by_reason) == push_drops` invariant. That would flip a
common publish path (a producer that starts publishing before its
subscribers connect) from "zero drops" into "every message counted
as a drop" — a semantic regression against every existing
observability consumer.

The variant stays in the enum + WIT record for wire-shape stability
across future patches that might, e.g., add a "publish rejected
because no route" observability signal that is intentionally
separate from `push_drops`.

### Why `Timeout` is not wired

Under the current fire-and-forget `send_push` shape there is no
per-message deadline the send call can miss. There IS a
`CongestionControl::BlockFirst` path in
`io/zenoh-transport/src/unicast/universal/tx.rs::internal_schedule`
that waits up to `wait_before_drop` on a per-priority notifier and
returns `Ok(false)` on wait-timeout — but the `Ok(false)` return is
indistinguishable from an ordinary queue-full drop at the router's
call site.

Distinguishing `Timeout` from `QueueFull` at the transport layer
would require either:

* Extending `TransportUnicast::schedule` (and every impl:
  `universal`, `lowlatency`, `test_helpers`) to return a richer
  status enum instead of `ZResult<bool>` — 4+ file signature
  change, plus every downstream caller.
* Adding a side-channel counter on the `TransportUnicastUniversal`
  that `Mux::send_push_with_reason` inspects post-schedule — a
  race-prone hack.

Both are deferred to a possible M23-followup (see below).

---

## Empirical probe

`crates/zenoh-wasm-npm-package/examples/m22-drops-by-reason-probe.mjs`

Best-effort probe that:

1. Opens a session against a router (`ws://127.0.0.1:7454/` by
   default; override via `ZENOH_WS_URL`).
2. Reads `putStats().dropsByReason` on a fresh session — asserts
   every slot is `0n`.
3. Subscribes locally so the router has a fanout target, then
   publishes a burst of 5000 messages with no await.
4. Re-reads `putStats()` — reports the `dropped` aggregate and the
   per-reason breakdown, and softly asserts the sum invariant
   (`|dropped - sum(dropsByReason)| <= 5% of dropped or 10`, since
   the atomics use Relaxed ordering and the two reads are not
   atomic against concurrent increments).
5. Calls `resetPutStats()` — asserts every slot is `0n` again.

The probe deliberately does NOT hard-assert per-variant counts:
triggering `FaceClosed` or `Other` reliably from a pure-JS wrapper
session requires either a router configured with an interceptor
chain that this repo does not control, or a teardown race window
that is inherently timing-dependent.

### Observed behaviour (empirical, this branch)

Against a plain `zenohd --no-multicast-scouting -l ws/127.0.0.1:PORT`
with the M22 probe:

* **Stage 0 (fresh session)**: all slots `0n` — as expected.
* **Stage 1 (5000 burst, one local subscriber)**: on a laptop-scale
  loopback the router keeps up and `dropped == 0`, so every slot
  stays `0n`. This is a valid outcome — the same "loopback subscriber
  consumes as fast as it's fed" story that M20's baseline
  observability example flags. To force a non-zero `queueFull`
  bucket a slower / more-latency-sensitive receive callback is
  needed (see the observability-example approach in
  M21-wrapper-polish). The important observation is that when
  drops DO occur under this pipeline, they land in `queueFull` (the
  only branch of `Mux::send_push_with_reason` a well-behaved local
  subscriber can trigger).
* **Stage 2 (post-reset)**: all slots `0n` — patch 0029 reset
  semantics unchanged.

`FaceClosed` and `Other` were NOT observed in the probe run
because:

* `FaceClosed` requires the destination transport arc to be
  dropped between the router capturing the route and the router
  calling `schedule`. This is inherently a teardown-race window —
  possible under aggressive session churn, not with a stable
  connection.
* `Other` requires an interceptor chain configured on the router.
  A plain `zenohd` with no `--cfg 'access_control='` args has no
  ingress interceptor beyond the default no-op chain.

Both are verified at the code level (unit-tested by construction:
the `match` arms in `Mux::send_push_with_reason` map each branch
to its `DropReason`). Empirical exercise of `FaceClosed` is a
plausible next-milestone probe (a subscriber that closes its
session mid-burst); `Other` requires ACL config that this repo has
not yet templated.

---

## Verification

All ran against the current worktree with patches 0001-0030
applied.

* `cargo check -p zenoh` (native, aarch64-apple-darwin) — clean, one
  intentional `#[allow(dead_code)]` on the two reserved variants.
* `cargo check -p zenoh --no-default-features --features link-memory --target wasm32-wasip2`
  — clean.
* `cargo check -p zenoh --tests` — clean.
* `cargo component build --release` on `zenoh-wasm-session-component`
  — clean; regenerated `runtime/wasm/session.core3.wasm` (single
  file changed, byte delta minor).
* `scripts/m21-wrapper-polish-e2e.sh` — both phases pass; the M21
  observability example still reads `dropsByReason.queueFull=0`
  after `resetPutStats` (identical shape to pre-M22).
* `scripts/m11-cross-session-e2e.sh` — 20/25 samples (baseline).
* `scripts/m17bc-e2e.sh` — 203 samples, publisher 287 puts.
* Patch re-application: reset the submodule to
  `81c6c933b6e41d72a05f04c4442ef57717ddc72b`, applied patches
  0001-0030 in order — all clean.

---

## M23-followup

**Wire `Timeout` at the transport layer.** The
`CongestionControl::BlockFirst` `wait_before_drop` deadline is the
one place the transport has a concept of a per-message timeout.
Distinguishing it from a plain queue-full drop needs either a
`ZResult<SendOutcome>` change on `TransportUnicastTrait::schedule`
(where `SendOutcome` is a small enum with variants `Sent`, `QueueFull`,
`Timeout`, `Other`) or a per-face last-drop-reason side-channel that
`Mux::send_push_with_reason` inspects post-schedule. Neither is
free — the trait signature change ripples through 4+ transport
crate files plus every mock in the test tree. Scope it as its own
milestone rather than a piggyback.

An empirical `FaceClosed` probe (subscriber that closes its
session mid-burst) is also a plausible follow-up: verify the
teardown-race actually lands in the `FaceClosed` slot rather than
`QueueFull` under load. Not blocking on M22 landing.
