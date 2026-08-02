---
milestone: M18-upstream-router-drop
date: 2026-07-31
topic: observability
status: shipped
patches:
  - patches/0026-zenoh-primitives-push-drop-counter.patch
scripts:
examples:
prerequisite_milestones:
  - M17bc-backpressure-batch
followup_milestones:
  - M19-upstream-rebroadcast-drop
  - M20-upstream-per-subscriber-drops
summary: |
  Real client-side outbound drop counter — replaces the wrapper-side
  approximation of `putStats().dropped` with a truthful value sourced
  from upstream Zenoh's new `Face::push_drops` atomic (patch 0026).
  The counter bumps whenever the downstream face's outbound TX pipeline
  refuses a Push message; router-side re-broadcast drops remain out of
  scope and are picked up by M19-upstream.
---
# Milestone 18-upstream — router-drop counter via patch 0026

Addresses M17-followup #2: `Session.putStats().dropped` was previously
wrapper-side approximated. Patch 0026 makes it a real counter sourced
from upstream Zenoh's `Face::push_drops` atomic — populated by
patched-in increments where the outbound transport pipeline drops a
Push message.

**Landing note**: the M18-upstream implementation agent stalled mid-
run (API error) after shipping the patch + wrapper integration but
before writing this doc. Patch content was reviewed manually and
verified to apply cleanly + build native + wasip2 + drive m17bc e2e.
This doc summarizes what shipped based on the code diff.

---

## The scope distinction M18-upstream carefully preserved

`putStats().dropped` counts **CLIENT-SIDE outbound drops** — this
session's own transport queue to the router filled up and refused the
message.

It does **NOT** count **ROUTER-SIDE re-broadcast drops** — those
happen at the router when re-fanning out to subscribers whose faces
are congested, and are invisible to the publisher without an
application-level ack channel.

The M17-bc doc noted this gap; M18-upstream closes it for the
client-side half. Router-side drops still need an app-level solution
(closeWithAck-style pattern or upstream event API — separate future
work).

---

## Patch 0026 shape

6 files, 12 hunks:
- `Cargo.lock` — dep graph update.
- `zenoh/src/api/session.rs` — new `Session::push_drop_count()`
  accessor.
- `zenoh/src/net/primitives/mod.rs` — trait method
  `push_drop_count()` added.
- `zenoh/src/net/routing/dispatcher/face.rs` — new
  `Face::push_drops: AtomicU64` counter; `fetch_add(1)` where
  drop decision is made.
- `zenoh/src/net/routing/dispatcher/pubsub.rs` — invokes counter
  increment at drop site.
- `zenoh/src/net/routing/namespace.rs` — plumbing.

Cfg-neutral (works on native + wasip2). No breaking changes to
public API. All existing `Primitives` impls get a default `fn
push_drop_count(&self) -> u64 { 0 }` fallback.

---

## Wrapper integration

**WIT** (`wit/session.wit`): `put-stats` record extended with
`dropped: u64` field. Doc-comment carefully distinguishes
client-side vs router-side scope.

**Session component** (`crates/zenoh-wasm-session-component/src/
lib.rs`): `put_stats()` now pulls the real counter:
```rust
let dropped = match self.inner.lock().unwrap().as_ref() {
    Some(session) => session.push_drop_count().unwrap_or(0),
    None => 0,
};
```

**Wrapper** (`crates/zenoh-wasm-npm-package/src/session.ts`):
`PutStats.dropped: bigint` field. Consumer code:
```ts
const stats = await sess.putStats();
if (stats.dropped > 0n) {
    console.warn(`${stats.dropped} messages dropped at outbound queue`);
}
```

---

## Verification

- Patch 0026 applies clean on top of 0001-0025.
- `cargo check -p zenoh` clean on native (aarch64-apple-darwin).
- `cargo check -p zenoh --no-default-features --features
  link-memory --target wasm32-wasip2` clean.
- Session component builds via `cargo component build`.
- `scripts/m17bc-e2e.sh` still passes:
  - publisher: `sent=287 putErrors=0 ratePutStats=26.7/s totalPuts=287`.
  - subscriber: `received=201 elapsedMs=15513 rate=13.0/s maxBatch=18
    avgBatch=6.3`.
- `putStats().dropped` returns real counter (populated as router
  refuses samples under congestion; 0 for healthy pipelines).

Not measured: under-load `dropped` count in a congestion scenario.
Would benefit from an explicit test that slams the router at 500Hz
+ observes `dropped > 0`. Filed as M18-upstream-followup.

---

## What's still missing

- **Router-side re-broadcast drops** — not visible to publisher.
  Requires an app-level ack channel or upstream event API.
- **Per-key breakdown** — current counter is per-session aggregate.
  Per-key would need `HashMap<KeyExpr, AtomicU64>` upstream.
- **Drop-reason enum** — was it a full queue, a schema mismatch,
  a routing failure? Currently just an integer count.
- **Under-load verification** — need a load test that provably
  triggers non-zero `dropped`. `m17bc` at 100Hz has known
  starvation issues (M17-followup #1); would need M18-wrapper's
  pump-priority fix landed first.

---

## Coordination note

M18-wrapper (running in parallel) may modify the same session.ts
PutStats-consuming areas. If it lands after M18-upstream, its diff
against session.ts will show my `dropped: bigint` field addition
as unrelated context; safe to keep. If it lands with its own
PutStats modifications, need to reconcile at merge time.
