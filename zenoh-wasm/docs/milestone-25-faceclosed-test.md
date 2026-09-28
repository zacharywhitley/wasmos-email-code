---
milestone: M25-faceclosed-test
date: 2026-08-01
topic: observability
status: shipped
patches:
  - patches/0035-mux-faceclosed-cfgtest.patch
scripts:
examples:
prerequisite_milestones:
  - M22-upstream-drops
  - M24-probe-doc
followup_milestones:
  - M26-invariant-test
summary: |
  Deterministic Mux FaceClosed unit test — patch 0035 lands a Rust unit
  test for the `Weak<dyn TransportUnicastTrait>` upgrade-fail path that
  M24's empirical probe could not reliably hit on loopback.
---
# Milestone 25 — deterministic Mux FaceClosed unit test

**Status:** Shipped. One new patch (`patches/0035-mux-faceclosed-
cfgtest.patch`), test-only. No wrapper source change, no WIT change,
no runtime wasm regen.

## Overview

Closes the M24-probe-doc M25-followup: patch 0030 (M22-upstream —
drop-reason enrichment) wires `Mux::send_push_with_reason` to map
`TransportUnicast::schedule -> Err(_)` (the `Weak<dyn
TransportUnicastTrait>` upgrade fail — the transport was torn down
between the moment the router captured the destination face and the
moment it tried to schedule) to `Err(DropReason::FaceClosed)`. The
M24 empirical probe (`crates/zenoh-wasm-npm-package/examples/m24-
faceclosed-probe.mjs`) could not reliably reproduce the race on
loopback (see `docs/milestone-24-probe-doc.md` §"Why loopback cannot
reliably reproduce the race" for the three narrower race windows that
would be required). This milestone ships the deterministic Rust unit
test the M24 landing recommended (its option 1 — smallest patch, no
new integration harness).

## Design

### Helper — `broken_transport_unicast()`

Adds a factory in `io/zenoh-transport/src/unicast/test_helpers.rs`
(feature-gated by `zenoh-transport`'s existing `test` feature — the
same gate the pre-existing `mock_transport_unicast` uses):

```rust
pub fn broken_transport_unicast() -> TransportUnicast {
    let inner = Arc::new(MockTransportUnicastInner { ... });
    let erased: Arc<dyn TransportUnicastTrait> = inner;
    let transport = TransportUnicast::from(&erased);
    drop(erased);              // Weak::upgrade -> None forever
    transport
}
```

The factory reuses the existing `MockTransportUnicastInner` (no new
mock impl, no new trait boilerplate). Its trick is dropping the sole
strong `Arc` before returning — `TransportUnicast` internally holds
only a `Weak`, so every subsequent `TransportUnicast::get_inner()`
returns `Err("Transport unicast closed")` deterministically. The
mock's `on_schedule` callback is `unreachable!()` — if it ever fires
the "broken" invariant has broken.

The design considered a `#[cfg(test)] pub fn broken()` on
`TransportUnicast` itself (the M24-probe-doc recommendation's exact
signature) but rejected it because `#[cfg(test)]` items in
`zenoh-transport` are not visible to `zenoh`'s test build — Rust
compiles a crate's `cfg(test)` items only when building that specific
crate's tests, not its dependents. The existing `feature = "test"`
gate on `test_helpers` module is the established pattern for
cross-crate test infrastructure (see `net::tests::regions` which
uses `mock_transport_unicast` under the same gate) and the M25
helper slots in beside it.

Alternative rejected: an `AtomicBool` `broken` flag on
`MockTransportUnicastInner` whose `schedule` returns `Err(_)` when
set. Same test coverage but larger footprint — the mock already
returns `Ok(true)` and lives entirely inside `MockTransportUnicastInner`;
the flag would double the mock's state and needs a `set_broken()`
setter for the "flip mid-test" case that the M25 tests do not need.
The drop-the-Arc approach is 8 lines vs ~20.

### Tests — `mux::tests` (feature-gated)

`#[cfg(all(test, feature = "test"))] mod tests { ... }` at the bottom
of `zenoh/src/net/primitives/mux.rs`. Three tests:

1. **`send_push_with_reason_broken_transport_maps_to_face_closed`** —
   the primary regression guard for patch 0030. Builds a `Mux`
   around `broken_transport_unicast()`; asserts
   `send_push_with_reason` returns `Err(DropReason::FaceClosed)`.
2. **`send_push_with_reason_healthy_transport_returns_ok`** — the
   control case. Builds a `Mux` around a healthy
   `mock_transport_unicast` whose `schedule` returns `Ok(true)`;
   asserts the outcome is `Ok(())` and the mock received exactly
   one scheduled message. Together with (1), this pins both
   branches of the `match self.handler.schedule(msg)` in
   `Mux::send_push_with_reason` — the `Ok(true) → Ok(())` and the
   `Err(_) → FaceClosed` arms.
3. **`send_push_broken_transport_returns_false`** — sanity that
   the older bool `send_push` path (patch 0026 / M18-upstream)
   still collapses the same `Err(_)` outcome into `false`, so the
   two call sites in `pubsub::route_data` and any other consumer
   stay behavior-compatible on the same underlying transport
   failure.

The `Ok(false) → Err(DropReason::QueueFull)` arm and the
`interceptor-rejected → Err(DropReason::Other)` arm of
`Mux::send_push_with_reason` are not covered by this patch — the
QueueFull case would need a second mock variant, and the Other
case would need a rejecting `InterceptorsChain`. Both are already
exercised by higher-level M18/M22 e2e coverage
(`scripts/m22-observability-e2e.sh`) and by upstream test coverage.
This milestone specifically targets the FaceClosed gap the M24
probe could not close.

## Verification

Fresh worktree, all patches 0001-0035 applied.

* **`cargo test -p zenoh --features test --lib mux::tests`** — 3/3
  PASS. Requires the `--features test` flag because `test_helpers`
  is gated by `zenoh-transport`'s `test` feature (established
  convention, unchanged by this patch).

  ```
  running 3 tests
  test net::primitives::mux::tests::send_push_with_reason_broken_transport_maps_to_face_closed ... ok
  test net::primitives::mux::tests::send_push_broken_transport_returns_false ... ok
  test net::primitives::mux::tests::send_push_with_reason_healthy_transport_returns_ok ... ok
  test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 82 filtered out
  ```

* **Full zenoh lib test suite** — `cargo test -p zenoh --features
  test --lib` — 85/85 PASS (82 pre-existing + 3 new).

* **`cargo check -p zenoh` native (default features)** — clean.

* **`cargo check -p zenoh --target wasm32-wasip2
  --no-default-features --features link-memory`** — clean.

* **`patches/0035-mux-faceclosed-cfgtest.patch` applies cleanly**
  on top of 0001-0034 on a fresh submodule checkout of
  `upstream/zenoh` at 81c6c93 (`git -C upstream/zenoh apply
  --check patches/0035-mux-faceclosed-cfgtest.patch`).

* **No runtime wasm regeneration needed** — the changes are
  test-only (`#[cfg(feature = "test")]` on the helper,
  `#[cfg(all(test, feature = "test"))]` on the tests). Nothing
  reaches `crates/zenoh-wasm-*` source or the runtime's compiled
  wasm module.

* **Baselines untouched** — the M11 / M21 / M22 / M23 e2e scripts
  were not re-run because no source under `crates/zenoh-wasm-*`
  changed. The M25 patch's blast radius is confined to
  `#[cfg(feature = "test")]` code in `zenoh-transport` and
  `#[cfg(all(test, feature = "test"))]` code in `zenoh` — neither
  of which is compiled by any of the release builds those scripts
  exercise.

## Files touched

* `patches/0035-mux-faceclosed-cfgtest.patch` — new; the test-only
  patch adding `broken_transport_unicast()` (37 lines) plus
  `mux::tests` (109 lines). Total 146 insertions, 0 deletions.
* `docs/milestone-25-faceclosed-test.md` — this file.

No changes under `crates/zenoh-wasm-*/src`, `wit/`, or `scripts/`.
The M24-probe-doc landing doc stays immutable per the "keep landed
docs untouched" convention — this file is the closing entry.

## M26-followup: counter-invariant integration test

`Mux::send_push_with_reason` is where the drop *reason* is determined,
but the counter attribution — the invariant
`sum(FaceState::drops_by_reason) == FaceState::push_drops` — happens
one layer up in `net::routing::dispatcher::pubsub::route_data`. That
call site takes the `reason` returned by
`send_push_with_reason` and does two atomic bumps:
`src_face.push_drops.fetch_add(1, ...)` and
`src_face.bump_push_drop_by_subscriber(&dst_face.zid, reason)` (the
latter also indexes into `drops_by_reason[reason as usize]` — see
patch 0029 / M20-upstream).

The `BoundedDropsBySubscriber` unit tests in
`net::routing::dispatcher::face::tests` already exercise the
per-subscriber cap / LRU / per-shard semantics; what's missing is a
`route_data`-level test that spins up a source face + destination
face pair, calls the source face's `Primitives::send_push_consume`
through the router with a broken destination transport, and asserts
that after N such calls the src face's `push_drops == N` AND
`drops_by_reason[FaceClosed] == N`. That test would need the M22
`Harness` / gateway setup from `net::tests::regions` (its
`Harness::new_face` uses `mock_transport_unicast`); swapping in
`broken_transport_unicast` there gives the same deterministic
FaceClosed reproducer at the whole-router level.

Deferred as **M26-faceclosed-counters** because:

* The M25 scope-discipline budget (~200 lines, test-only) doesn't
  fit a `Harness`-level test, which requires wiring the region /
  gateway topology and reading through the M22 forwarding tests to
  match conventions.
* The counter invariant is currently tested implicitly at the
  observability layer by `scripts/m22-observability-e2e.sh` — a
  functioning wasm session with real drops shows the same invariant
  hold on `putStats().dropsByReason` vs `putStats().dropped`.
* The M25 patch already proves the Mux-level layer is correct; the
  M26 test would be a defense-in-depth guard against a future
  refactor of `route_data` that accidentally drops the reason
  before bumping.
