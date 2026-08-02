---
milestone: M28-other-drop-test
date: 2026-08-01
topic: observability
status: shipped
patches:
  - patches/0043-invariant-tests-other-drop-reason.patch
scripts:
examples:
prerequisite_milestones:
  - M22-upstream-drops
  - M26-invariant-test
  - M27-invariant-queue
followup_milestones:
  - M29-enamespace-other
summary: |
  `DropReason::Other` counter-invariant integration test — closes the last
  uncovered `DropReason` axis at the router-integration layer: the
  `Mux::can_schedule → false → Other` branch typically triggered by an ACL
  / QoS interceptor.
---
# Milestone 28 — `DropReason::Other` counter-invariant integration test

**Status:** Shipped. One new patch
(`patches/0043-invariant-tests-other-drop-reason.patch`), test-only.
No wrapper source change, no WIT change, no runtime wasm regen.

## Overview

Closes the last uncovered `DropReason` axis at the router-integration
layer: `DropReason::Other`, i.e. the branch of
`Mux::send_push_with_reason` (patch 0030) that fires when
`Mux::can_schedule` returns `false` — the interceptor chain rejected
the message BEFORE it reached the transport pipeline (typical
production trigger: an ACL / QoS / access-control interceptor).

Complements the M26 patch 0039 (`FaceClosed`) and M27 patch 0041
(`QueueFull` + `FaceClosed`+`QueueFull` mixed) tests in the same
module. After M28 the coverage matrix at this layer is:

| `DropReason` variant | Populated? | Integration coverage |
|----------------------|:----------:|----------------------|
| `QueueFull`     | yes | M27 patch 0041 (`all_queue_full_face_drops_all_charged_to_queue_full`, `intermittent_queue_full_races_healthy_deliveries`, `mixed_face_closed_and_queue_full`) + M28 patch 0043 (`mixed_all_four_reasons_partition_correctly`) |
| `FaceClosed`    | yes | M26 patch 0039 (`all_broken_face_drops_all_charged_to_face_closed`, `mixed_faces_partitions_correctly`, `multi_broken_subscribers_scale_linearly`) + M27 patch 0041 (`mixed_face_closed_and_queue_full`) + M28 patch 0043 (`mixed_all_four_reasons_partition_correctly`) |
| `Other`         | yes | **M28 patch 0043** (`interceptor_reject_face_drops_all_charged_to_other`, `mixed_all_four_reasons_partition_correctly`) |
| `UnknownSubscriber` | no  | Intentionally unwired — routing no-op on empty route, not a drop. See `DropReason` enum doc in `net::primitives::mod.rs`; M26 patch 0039 has an executable guard (`empty_route_no_matching_subscriber_is_no_op`). |
| `Timeout`       | no  | Intentionally unwired — no natural bump site under fire-and-forget `send_push`. |

Coverage at the `route_data` layer is now complete for every
populated `DropReason` variant, both in single-axis dedicated tests
and in the all-four-way mixed fan-out.

## Design

### Option 1 vs Option 2 decision

The M27-invariant-queue landing doc enumerated two options:

* **Option 1 — `InterceptorsChain` injection into the destination
  `Mux`.** Extend `MockScheduleMode` with an `InterceptorReject`
  variant. The mock transport is healthy (`schedule → Ok(true)`); the
  rejection happens one layer above, at
  `Mux::can_schedule`. `Harness::new_face` downcasts
  `face.state.primitives` to `Mux` and stores an always-rejecting
  `InterceptorsChain` in the `Mux::interceptor` slot immediately
  after `gateway.new_transport_unicast` returns. The same
  `pub(crate)` field `set_interceptors_from_factories` uses in
  production; no signature changes anywhere.

* **Option 2 — `ENamespace` ingress-rejection mock.** Wrap the
  destination's primitives with an `ENamespace` whose namespace
  prefix doesn't match the pushed key expression. `ENamespace`
  overrides `send_push_with_reason` to return
  `Err(DropReason::Other)` on ingress mismatch (patch 0030
  addition).

**Chose Option 1.** Reasons:

1. Blast radius is smaller — Option 1 touches TWO files
   (`regions/mod.rs` for the `MockScheduleMode` variant and its
   wiring, `regions/pubsub_invariants.rs` for the tests); Option 2
   would need a new EPrimitives wrapper insertion point in the
   harness (the mock transport → gateway → primitives → face
   pipeline currently has no seam for a wrapping `ENamespace`
   between the `Mux` and the face), plus namespace-config surface
   area on `FaceDef` (`namespace: Option<OwnedNonWildKeyExpr>`), plus
   the ENamespace wrapper Arc glue.
2. Directness — Option 1 exercises the `Mux::send_push_with_reason`
   `can_schedule → false` branch that patch 0030 explicitly wires;
   Option 2 exercises the `ENamespace::send_push_with_reason`
   override that patch 0030 also wires but which is one layer up
   from where `route_data` charges the drop. The M28 primary target
   is the `Mux`-layer branch — that's the "canonical" way an
   interceptor rejection reaches `route_data` in production (ACL /
   QoS interceptors flow through `Mux::interceptor`, not through an
   `ENamespace` wrapper unless the config explicitly requests a
   namespace).
3. Reuses existing plumbing — the `Mux::interceptor` field is
   `pub(crate)` (crate-visible from `zenoh::net::tests::regions`),
   and `InterceptorsChain::new(vec![Box::new(...)], version)` is
   also `pub(crate)`. No new visibility needed on production types.

Option 2 is now recorded in the M29-followup below as the next
axis to close should a future refactor make an ENamespace-wrapped
path materially different from the raw Mux path.

### Files touched

* `zenoh/src/net/tests/regions/mod.rs` —
  * New `MockScheduleMode::InterceptorReject` variant (fifth).
  * `Harness::new_face` gains an `InterceptorReject` match arm that
    uses the healthy `mock_transport_unicast` (transport reports
    `Ok(true)`) and, after registration, downcasts
    `face.state.primitives` to `Mux` and stores an always-rejecting
    `InterceptorsChain` in `mux.interceptor`.
  * New `RejectAllInterceptor` helper — a private, test-only
    `InterceptorTrait` impl whose `intercept()` unconditionally
    returns `false`.
  * Import additions: `Mux` (via `crate::net::primitives`) +
    `InterceptorContext`, `InterceptorTrait`, `InterceptorsChain`
    (via `crate::net::routing::interceptor`).

* `zenoh/src/net/tests/regions/pubsub_invariants.rs` —
  * Module doc-comment extended with the four-outcome
    `Mux::send_push_with_reason` mapping and the coverage matrix
    (`FaceClosed` / `QueueFull` / `Other` × M26 / M27 / M28).
  * Two new tests appended below the M27 tests (see next section).

### Injection ordering

The rejecting interceptor is stored on the `Mux::interceptor` slot
AFTER `gateway.new_transport_unicast` returns. Rationale: during
that call, the router HAT drives an initial link-state OAM exchange
through the new face's transport, and
`set_interceptors_from_factories` runs on the empty test-config
factory set. If the rejecting interceptor were in place at that
moment, the OAM exchange would flow through it — which is harmless
for the current OAM path (OAM does not go through
`send_push_with_reason`) but would risk breaking a future refactor
that routes OAM through the interceptor chain. Post-registration
injection is strictly safer.

### Recorder shape observable

`Other` and `QueueFull` diverge in one visible way at this layer:
under `Other`, the message never reaches the transport pipeline
(rejection short-circuits at `Mux::can_schedule`); under `QueueFull`,
the message DOES reach `TransportUnicast::schedule` and the
transport's `on_schedule` callback runs before the outcome closure
returns `Ok(false)`. `interceptor_reject_face_drops_all_charged_to_
other` asserts the destination recorder is EMPTY as its
`Other`-specific probe; `mixed_all_four_reasons_partition_correctly`
asserts the queue-full sub's recorder saw every push while the
broken and interceptor-rejected subs' recorders stayed empty.

## Test coverage (M28 additions)

| test | mock_mode | route.len() | axis | expected drops | invariant asserted |
|------|-----------|-------------|------|----------------|---------------------|
| **M28 #1** `interceptor_reject_face_drops_all_charged_to_other` | 1× InterceptorReject | 1 | Other-only | `push_drops == 100`, `drops_by_reason[Other] == 100`, other slots == 0 | sum invariant; `rebroadcast_drops == 0`; per-sub map has 1 entry at N; destination recorder empty (rejection precedes transport) |
| **M28 #2** `mixed_all_four_reasons_partition_correctly` | 1× Healthy + 1× Broken + 1× QueueFullAll + 1× InterceptorReject | 4 | FaceClosed + QueueFull + Other | `push_drops == 300`, `drops_by_reason[{FaceClosed, QueueFull, Other}] == 100 each` | sum invariant under three-reason mix; `rebroadcast_drops == 300`; per-sub map has 3 entries (only failing faces) at N each; healthy sub's recorder saw N pushes |

Every test fires `N=100` pushes and stays well under 100 ms on a
laptop (measured 6 ms for the pair on aarch64-apple-darwin).

## Verification

Fresh worktree, all patches 0001-0042 applied to `upstream/zenoh` at
81c6c93, then 0043 applied cleanly on top.

* **`cargo test -p zenoh --features test --lib pubsub_invariants`** —
  9/9 PASS (4 M26 + 3 M27 + 2 M28).

  ```
  running 9 tests
  test net::tests::regions::pubsub_invariants::all_broken_face_drops_all_charged_to_face_closed ... ok
  test net::tests::regions::pubsub_invariants::all_queue_full_face_drops_all_charged_to_queue_full ... ok
  test net::tests::regions::pubsub_invariants::empty_route_no_matching_subscriber_is_no_op ... ok
  test net::tests::regions::pubsub_invariants::intermittent_queue_full_races_healthy_deliveries ... ok
  test net::tests::regions::pubsub_invariants::interceptor_reject_face_drops_all_charged_to_other ... ok
  test net::tests::regions::pubsub_invariants::mixed_all_four_reasons_partition_correctly ... ok
  test net::tests::regions::pubsub_invariants::mixed_face_closed_and_queue_full ... ok
  test net::tests::regions::pubsub_invariants::mixed_faces_partitions_correctly ... ok
  test net::tests::regions::pubsub_invariants::multi_broken_subscribers_scale_linearly ... ok

  test result: ok. 9 passed; 0 failed; 0 ignored; 0 measured; 93 filtered out
  ```

* **`cargo test -p zenoh --features test --lib`** — 102/102 PASS
  (100 pre-existing + 2 new).

* **`cargo check -p zenoh` native (default features)** — clean.

* **`cargo check -p zenoh --target wasm32-wasip2 --no-default-features
  --features link-memory`** — clean.

* **`patches/0043-invariant-tests-other-drop-reason.patch` applies
  cleanly** on top of 0001-0042 on a fresh submodule checkout at
  81c6c93 (`git -C upstream/zenoh apply --check
  patches/0043-invariant-tests-other-drop-reason.patch` returns 0).

* **No runtime wasm regeneration needed** — the changes are
  test-only. `#[cfg(feature = "test")]` gates:
  * `zenoh/src/net/tests/mod.rs`: `#[cfg(feature = "test")]
    pub(crate) mod regions;` — covers the `MockScheduleMode`
    variant, the `RejectAllInterceptor` helper, and the two
    `pubsub_invariants` tests.
  Nothing reaches `crates/zenoh-wasm-*` source or the runtime's
  compiled wasm module.

* **Baselines untouched** — the M11 / M21 / M22 / M23 e2e scripts
  were not re-run because no source under `crates/zenoh-wasm-*`
  changed and the patch's blast radius is confined to
  `#[cfg(feature = "test")]` code in `zenoh`. Same reasoning as the
  M26 / M27 landing docs.

## M29-followup: `ENamespace`-wrapped `Other` path coverage

The M28 `interceptor_reject_face_drops_all_charged_to_other` test
exercises `Mux::send_push_with_reason`'s `can_schedule → false`
branch. But patch 0030 also wired a second `Other` source: the
`ENamespace::send_push_with_reason` override that returns
`Err(DropReason::Other)` when the ingress-namespace filter rejects a
message. That path is currently exercised only by the
`namespace.rs` unit tests, not at the `route_data` fan-out layer.

The gap is small in practice — both `Other` sources land at the
same `route_data` counter site, so a regression that broke one
would very likely break the other — but a dedicated `ENamespace`-
wrapped integration test would close the coverage claim to
strictness. That requires either:

* A `FaceDef::namespace(OwnedNonWildKeyExpr)` builder that wraps
  the face's primitives in `ENamespace::new(namespace,
  mux.clone())` before the `FaceState` is built (needs a new seam
  in `Harness::new_face` between `mock_transport` construction and
  `gateway.new_transport_unicast`), OR
* An `EPrimitives` decorator injection point on the source face's
  transport pipeline that mirrors the `Mux::interceptor` slot
  approach used by M28 (post-registration wrap of the primitives
  Arc), which is less invasive but currently has no supporting
  field on `Face` or `FaceState`.

Both options are meaningfully larger than the M28 injection was
(M28 exploited that `Mux::interceptor` was already a mutable
`ArcSwapOption` slot). Deferred to M29 as a nice-to-have rather
than a coverage-critical gap.

`UnknownSubscriber` and `Timeout` remain intentionally unwired at
the source (see `net::primitives::mod.rs` — no natural bump site
under the current fire-and-forget `send_push` shape) — no
integration coverage is required at this layer for either.
