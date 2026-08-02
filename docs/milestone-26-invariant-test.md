---
milestone: M26-invariant-test
date: 2026-08-01
topic: observability
status: shipped
patches:
  - patches/0039-pubsub-invariant-tests.patch
scripts:
examples:
prerequisite_milestones:
  - M25-faceclosed-test
followup_milestones:
  - M27-invariant-queue
  - M28-other-drop-test
summary: |
  Counter-invariant integration tests — patch 0039 adds integration-level
  regression guards for `sum(drops_by_reason) == push_drops` (and the
  all-broken-destinations tighter `push_drops ==
  drops_by_reason[FaceClosed]`).
---
# Milestone 26 — counter-invariant integration tests

**Status:** Shipped. One new patch
(`patches/0038-pubsub-invariant-tests.patch`), test-only. No wrapper
source change, no WIT change, no runtime wasm regen.

## Overview

Closes the M25-faceclosed-test M26-followup: integration-level
regression guard for the counter invariant

```text
sum(FaceState::drops_by_reason) == FaceState::push_drops
```

and, in the all-broken-destinations case that patch 0035 pinned at the
`Mux` layer, the tighter

```text
FaceState::push_drops == FaceState::drops_by_reason[FaceClosed as usize]
```

The M25 patch (0035) covered `Mux::send_push_with_reason`'s
`Err(_) -> DropReason::FaceClosed` mapping in isolation, using
`broken_transport_unicast()` against a bare `Mux`. What was not covered
— and what the M25 landing doc's M26-followup explicitly called out —
was the whole-router integration: does `route_data` actually thread
that `DropReason` all the way to `src_face.push_drops` and
`src_face.drops_by_reason[reason]` in lockstep? A future refactor of
`route_data` that accidentally collapsed the `Result<(), DropReason>`
back to a bool (or dropped the `reason` argument before
`bump_push_drop_by_subscriber`) would leave the Mux-level test green
while breaking the invariant this milestone guards.

## Design

### Harness reuse vs new harness

**Decision: reuse.** The existing `Harness` /
`HarnessBuilder` / `FaceDef` / `MockFace` rig in
`zenoh/src/net/tests/regions/mod.rs` (introduced pre-M22 for routing
integration tests, folded / documented in the M22-harness-fold work)
already:

* wraps a `Gateway` without a runtime or real network I/O (~50 ms
  per test on a laptop),
* attaches faces to arbitrary regions with a mock transport,
* records every message the gateway would route to any face,
* exposes the underlying `Face` (and therefore its `FaceState`
  atomic counters) via `MockFace::face: Arc<Face>`.

Building a fresh M26-specific harness would have duplicated ~200
lines of gateway wiring for no coverage gain. Extending the
existing rig with a `broken: bool` flag was ~50 lines added to
`mod.rs` and slotted straight into the same builder-style API the
existing tests use.

### The two-phase drop-Arc pattern

The M25 helper `broken_transport_unicast()` drops the sole strong
`Arc<MockTransportUnicastInner>` BEFORE returning, so the returned
`TransportUnicast(Weak)` can never `upgrade()`. That works for the
Mux-level unit tests in patch 0035 (which build a `Mux` directly
around the returned `TransportUnicast`) but is unusable at the
router integration layer because
`Gateway::new_transport_unicast()` calls `transport.get_whatami()`
and `transport.get_zid()` on registration — both of those go through
`TransportUnicast::get_inner()`, which is `self.0.upgrade()?`; a
pre-broken transport fails registration at the first `get_whatami`.

The M26 harness solves this with a two-phase pattern in
`Harness::new_face`:

1. Register the face normally with a healthy `mock_transport_unicast`
   (keeping the strong `Arc<MockTransportUnicastInner>` alive so
   `get_whatami` / `get_zid` succeed).
2. IMMEDIATELY after `gateway.new_transport_unicast()` returns,
   drop the strong `Arc`. The `Mux`'s `Weak<dyn TransportUnicastTrait>`
   (captured during registration) can no longer upgrade, so every
   subsequent `Mux::send_push_with_reason` short-circuits at
   `get_inner()` and returns `Err("Transport unicast closed")` —
   which patch 0030's `match self.handler.schedule(msg)` maps to
   `Err(DropReason::FaceClosed)`.

The broken face's `on_schedule` callback is a no-op (`|_| {}`), NOT
an `unreachable!()` panic-guard. The tempting panic-guard fires
spuriously during step 1 — the peer HAT's
`new_transport_unicast_face` synchronously calls
`Network::send_on_link` to hand the fresh link the initial
link-state OAM, which reaches `MockTransportUnicastInner::schedule`
while the strong `Arc` is still alive.  Discovered by running an
`unreachable!()` variant of the callback and observing the panic in
`Network::send_on_link` at `network.rs:378`; the fix is
documented in the code comment on the branch.

### Files touched

* `io/zenoh-transport/src/unicast/test_helpers.rs` — **unchanged**.
  Reuses the M25 `broken_transport_unicast()` intent (drop-Arc
  after Weak-capture) but not the exact function, because the
  integration harness needs the two-phase variant above.
* `zenoh/src/net/tests/regions/mod.rs` — extended:
  * `FaceDef` gains a `broken: bool` field + builder method.
  * `Harness::new_face` gains the `if cfg.broken { drop(mock_inner) }`
    branch after gateway registration and a no-op `on_schedule`
    callback for broken faces.
* `zenoh/src/net/tests/regions/pubsub_invariants.rs` — new module,
  four tests (see coverage matrix below).
* Registered `mod pubsub_invariants;` in `mod.rs`.

## Test coverage matrix

| test | route.len() | broken | healthy | expected drops | rebroadcast? | invariant asserted |
|------|-------------|--------|---------|----------------|--------------|---------------------|
| `all_broken_face_drops_all_charged_to_face_closed` | 1 | 1 | 0 | `push_drops == 100`, `drops_by_reason[FaceClosed] == 100`, other slots == 0 | `0` (single-dest) | `push_drops == drops_by_reason[FaceClosed] == sum(drops_by_reason)`, per-sub map has 1 entry at N |
| `mixed_faces_partitions_correctly` | 2 | 1 | 1 | `push_drops == 100`, `drops_by_reason[FaceClosed] == 100` | `100` (multi-dest, 1 drops per push) | healthy face gets every push, per-sub map has ONLY the broken face |
| `multi_broken_subscribers_scale_linearly` | 2 | 2 | 0 | `push_drops == 200`, `drops_by_reason[FaceClosed] == 200` | `200` (every fanned-out send drops) | invariant scales; `rebroadcast_drops <= push_drops` |
| `empty_route_no_matching_subscriber_is_no_op` | 0 | 0 | 1 (on unrelated key) | all zero | `0` | `route.is_empty()` short-circuit does NOT bump any counter (guards against a mis-wired `UnknownSubscriber` in the future) |

Every test fires `N=100` pushes and stays well under 100 ms on a
laptop.

## Verification

Fresh worktree, all patches 0001-0038 applied to
`upstream/zenoh` at 81c6c93.

* **`cargo test -p zenoh --features test --lib pubsub_invariants`** —
  4/4 PASS.

  ```
  running 4 tests
  test net::tests::regions::pubsub_invariants::all_broken_face_drops_all_charged_to_face_closed ... ok
  test net::tests::regions::pubsub_invariants::multi_broken_subscribers_scale_linearly ... ok
  test net::tests::regions::pubsub_invariants::mixed_faces_partitions_correctly ... ok
  test net::tests::regions::pubsub_invariants::empty_route_no_matching_subscriber_is_no_op ... ok

  test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 88 filtered out; finished in 0.01s
  ```

* **`cargo test -p zenoh --features test --lib`** — 92/92 PASS (88
  pre-existing + 4 new). The M25 Mux tests (3) are among the 88.

* **`cargo check -p zenoh` native (default features)** — clean.

* **`cargo check -p zenoh --target wasm32-wasip2 --no-default-features
  --features link-memory`** — clean.

* **`patches/0038-pubsub-invariant-tests.patch` applies cleanly** on
  top of 0001-0037 on a fresh submodule checkout at 81c6c93
  (`git -C upstream/zenoh apply --check
  patches/0038-pubsub-invariant-tests.patch`).

* **No runtime wasm regeneration needed** — the changes are test-only
  (`#[cfg(feature = "test")]` gate on the `regions` module in
  `zenoh/src/net/tests/mod.rs` covers both the harness edits and
  the new `pubsub_invariants` module). Nothing reaches
  `crates/zenoh-wasm-*` source or the runtime's compiled wasm module.

* **Baselines untouched** — the M11 / M21 / M22 / M23 e2e scripts
  were not re-run because no source under `crates/zenoh-wasm-*`
  changed and the patch's blast radius is confined to
  `#[cfg(feature = "test")]` code in `zenoh`. Neither is compiled by
  any of the release builds those scripts exercise.  Same reasoning
  as the M25 landing doc §Verification.

## M27-followup: QueueFull and mixed-reason integration coverage

The `QueueFull` and `Other` branches of
`Mux::send_push_with_reason` (patch 0030) are not yet exercised at
this integration layer. Extending the coverage would give the
harness a `drops_by_reason[QueueFull] == N` guard analogous to
M26's `[FaceClosed] == N`, and a mixed-reason invariant test
(one QueueFull sub + one FaceClosed sub → `sum(drops_by_reason) ==
push_drops` under mixed failure modes, catching any regression that
would double-count into one slot).

The blocker is that the existing `MockTransportUnicastInner::schedule`
hard-codes `Ok(true)` — you can't get `Ok(false)` (queue full)
without either:

* extending the mock with a `schedule_outcome` field (fastest —
  ~15 LOC on top of the existing mock, plus a
  `queue_full_transport_unicast()` constructor), OR
* introducing a new `QueueFullMockTransportUnicastInner` struct
  (~40 LOC of trait boilerplate — 12 `unimplemented!()` stubs)
  alongside the existing mock.

Both are additive test-only patches and the drop-Arc pattern from
M26 does NOT apply — a queue-full transport stays healthy at the
`Weak::upgrade` layer; only `schedule` returns `Ok(false)`. Scoped
out of M26 for two reasons:

1. The M26 patch was already ~200 LOC of test-only additions; a
   fresh mock struct would push toward 300 and drag in a new
   trait-object variant in the harness's `_data` field.
2. QueueFull is easier to elicit end-to-end than FaceClosed
   (M22-observability's transport-pipeline drops are QueueFull);
   the existing wrapper-side e2e coverage
   (`scripts/m22-observability-e2e.sh`) already sees non-zero
   `drops_by_reason[QueueFull]` in a live wasm session, so the
   integration guard's marginal value is smaller than M26's
   FaceClosed guard was.
