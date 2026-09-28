---
milestone: M30-remote-enamespace
date: 2026-08-01
topic: observability
status: shipped
patches:
  - patches/0047-remote-enamespace-wrapped-mux-test.patch
scripts:
examples:
prerequisite_milestones:
  - M29-enamespace-other
followup_milestones:
  - M31-double-namespace
summary: |
  Remote-peer `ENamespace(Mux)` integration test — patch 0047 closes the
  last coverage gap left open by M29: a REMOTE peer whose
  `FaceState::primitives` is `ENamespace(namespace, Mux(transport))`.
---
# Milestone 30 — Remote-peer `ENamespace(Mux)` integration test

**Status:** Shipped. One new patch
(`patches/0047-remote-enamespace-wrapped-mux-test.patch`),
test-only. No wrapper source change, no WIT change, no runtime
wasm regen.

## Overview

Closes the LAST coverage gap left open by M29 (patch 0045): the ONE
remaining ENamespace-wrapped composition M29's local-session helper
could not exercise — a REMOTE peer whose `FaceState::primitives` is
`ENamespace(namespace, Mux(transport))`. M29 covered the
LOCAL-session shape (`ENamespace(namespace, RecordingPrimitives)`)
via `Gateway::new_session`, which already accepts an arbitrary
`Arc<dyn EPrimitives + Send + Sync>`; M30 covers the REMOTE-peer
shape via a new test-gated `Gateway::new_transport_unicast_wrapped`
method.

Both compositions land at the same `route_data` counter-attribution
site in `net::routing::dispatcher::pubsub.rs` (`ENamespace::
send_push_with_reason` → `Err(DropReason::Other)` on ingress-
prefix mismatch). The M29 local-session test would fail identically
under either composition if the counter site regressed, but a
dedicated remote-peer test closes the coverage claim to strictness
and guards against a future refactor that treats
"local session with namespace" and "remote peer with namespace"
differently at this layer.

After M30 the coverage matrix at the `route_data` layer is:

| `DropReason` axis                    | Integration coverage |
|--------------------------------------|----------------------|
| `QueueFull`                          | M27 patch 0041 (`all_queue_full_face_drops_all_charged_to_queue_full`, `intermittent_queue_full_races_healthy_deliveries`, `mixed_face_closed_and_queue_full`) + M28 patch 0043 (`mixed_all_four_reasons_partition_correctly`) |
| `FaceClosed`                         | M26 patch 0039 (`all_broken_face_drops_all_charged_to_face_closed`, `mixed_faces_partitions_correctly`, `multi_broken_subscribers_scale_linearly`) + M27 patch 0041 (`mixed_face_closed_and_queue_full`) + M28 patch 0043 (`mixed_all_four_reasons_partition_correctly`) |
| `Other` (Mux `can_schedule` branch)  | M28 patch 0043 (`interceptor_reject_face_drops_all_charged_to_other`, `mixed_all_four_reasons_partition_correctly`) |
| `Other` (ENamespace, local session)  | M29 patch 0045 (`enamespace_ingress_mismatch_charges_other`) |
| `Other` (ENamespace, remote Mux)     | **M30 patch 0047** (`remote_enamespace_wrapped_mux_ingress_mismatch_charges_other`) |
| `UnknownSubscriber`                  | no — intentionally unwired (routing no-op on empty route). M26 patch 0039 has an executable guard (`empty_route_no_matching_subscriber_is_no_op`). |
| `Timeout`                            | no — intentionally unwired at the source until a natural `send_push` bump site emerges (see the `DropReason` doc). Patch 0046 M29-widen-schedule wired the fold at `Mux::send_push_with_reason` in preparation. |

Coverage at the `route_data` layer is now strict for every populated
`DropReason` variant AND for every wired `Other` source (Mux
interceptor branch + ENamespace local + ENamespace remote-Mux).

## Design

### Option 1 vs Option 2 decision

The M29 doc's `## M30-followup` section enumerated two paths:

* **Option 1** — Add a `#[cfg(feature = "test")]`
  `Gateway::new_transport_unicast_wrapped` method accepting a wrap
  closure `FnOnce(Arc<Mux>) -> Arc<dyn EPrimitives + Send + Sync>`.
  Test-only; minimal API surface addition; the wrap runs before
  `FaceStateBuilder::new` captures the primitives arc. Production
  `new_transport_unicast` is unchanged.

* **Option 2** — Widen `FaceState::primitives` from
  `Arc<dyn EPrimitives + Send + Sync>` to `ArcSwap<...>`. Enables
  post-registration wrap (mirroring the M28 `Mux::interceptor` slot
  approach used by patch 0043) but is a **production ABI change**
  with a wider blast radius: every reader of `FaceState::primitives`
  in the production hot path (`route_data`, `set_interceptors_
  from_factories`, `handle_close_face`, several more) would need
  updating from an `Arc::clone` to an `ArcSwap::load`.

**Chose Option 1.** Reasons:

1. **Test-gated, zero production-code change.** The new
   `Gateway::new_transport_unicast_wrapped` method sits under
   `#[cfg(feature = "test")]` and is never compiled in a
   production build. The production `new_transport_unicast` path
   is byte-for-byte unchanged.
2. **Narrow blast radius.** Three files touched, two of them
   test-only. The one production-adjacent file
   (`zenoh/src/net/routing/gateway.rs`) receives one new
   `#[cfg(feature = "test")]`-gated method that is unreachable
   from any production code path.
3. **Structural symmetry with M29.** M29's
   `Harness::new_session_with_namespace` wraps a local session's
   primitives before it is stored on `FaceState::primitives`; M30's
   `Harness::new_face_with_namespace` wraps a remote face's
   primitives before it is stored on `FaceState::primitives`. Same
   contract, one layer down. A future reader following the M29
   pattern will find M30 obvious.
4. **Constant-time vs proportional cost.** Option 2 pays an
   `ArcSwap::load` on EVERY `route_data` dispatch in production
   (measured by prior micro-benchmarks to be ~2-3ns per load
   under contention). Option 1 pays zero.

Option 2 remains a legitimate future path if a NON-test use case
emerges for post-registration primitives swap (e.g. live namespace
reconfiguration, hot-swap ACLs). No such use case exists today;
deferring keeps the ABI stable.

### Files touched

* `zenoh/src/net/routing/gateway.rs`:
  * New `#[cfg(feature = "test")]`
    `Gateway::new_transport_unicast_wrapped<F>` method. Mirrors
    `Gateway::new_transport_unicast` but takes a wrap closure
    `FnOnce(Arc<Mux>) -> Arc<dyn EPrimitives + Send + Sync>` and
    stores the WRAPPED primitives on `FaceState::primitives`
    instead of the raw `Arc<Mux>`. The `mux.face` weak reference
    is still populated locally so the inner `Mux` retains the
    face-linked semantics production faces have — the wrap only
    changes which `EPrimitives` implementation `route_data`
    dispatches through.

* `zenoh/src/net/tests/regions/mod.rs`:
  * New `Harness::new_face_with_namespace(cfg, namespace)` helper.
    Constructs a REMOTE (transport-unicast) mock face whose
    `FaceState::primitives` is
    `Arc::new(ENamespace::new(namespace, Arc::new(Mux::new(...))))`
    — the same construction path a namespaced production peer
    accepting an inbound connection takes, translated to the test
    mock-transport. Only `MockScheduleMode::Healthy` is supported
    (the `ENamespace` short-circuits before the wrapped `Mux`'s
    schedule outcome would be consulted; any non-Healthy mode
    would be dead code under the invariant asserted by the test).

* `zenoh/src/net/tests/regions/pubsub_invariants.rs`:
  * Module doc-comment extended with the M30 row of the coverage
    matrix and the REMOTE `ENamespace(Mux)` observable at this
    layer.
  * One new test appended below the M29 test (see next section).

### `set_interceptors_from_factories` behavior under wrap

`FaceState::set_interceptors_from_factories` downcasts
`self.primitives` to `Mux` (or `McastMux`) and silently no-ops on
downcast failure. A wrapped primitives (`ENamespace(Mux)`) therefore
does NOT wire the wrapped inner `Mux`'s interceptor slot from the
gateway's registered factories.

This is desirable for the M30 test: no test factory should perturb
the counters the test asserts on. It also matches the M29 local-
session semantics (which also don't route through
`set_interceptors_from_factories` since `Gateway::new_session`
never calls it at all).

For a future production ENamespace-wrapped remote-peer face
(hypothetical — no such production path exists today), the same
silent no-op WOULD be a subtle regression: interceptors registered
on the gateway would not fire on that face. If a production
use case for this composition emerges, the fix is a one-line
`if let Some(en) = ... .downcast_ref::<ENamespace>() {
    en.inner_mux()...
}` branch in `set_interceptors_from_factories` — but adding it now
would be speculative and out of scope for a coverage-only patch.
Recorded here so a future implementor doesn't have to rediscover it.

### Direction distinction

Same as M29: the `ENamespace` wrapper only guards the
router→session direction. The subscribe DECLARE the test injects on
the subscriber face (`sub_face.declare_subscriber(None, 1,
"denied/x")`) goes through `Face::send_declare` — the
session→router direction — which does NOT pass through
`ENamespace::send_declare`. The router therefore registers the
subscription against `denied/x` on this face.

Every subsequent push matching `denied/x` fans out to this face's
`FaceState::primitives` (== `ENamespace(Mux)`), which checks
`handle_namespace_ingress` on the pushed `wire_expr` "denied/x"
against namespace `"allowed"`, finds no prefix match, and returns
`Err(DropReason::Other)` at the ENamespace layer WITHOUT consulting
the inner `Mux`. The `route_data` counter site (patch 0030 addition
in `net::routing::dispatcher::pubsub.rs`) bumps `push_drops` +
`drops_by_reason[Other]` + the per-subscriber map entry for
`sub_face.zid`.

### Recorder-empty observable

Same pattern as M29 (ENamespace layer) and M28 (Mux
`can_schedule` interceptor branch) at the layers below: the
ENamespace rejection short-circuits at `handle_namespace_ingress`
BEFORE forwarding to the wrapped inner `Mux`. The wrapped `Mux`
never schedules on the underlying mock transport, so the mock's
`on_schedule` callback (which populates the destination's
recorder for pushes) never fires. Recorder stays empty — the
observable that distinguishes ENamespace-Other from a naive "the
Mux dropped it" scenario at this layer.

## Test coverage (M30 addition)

| test | primitives wrap | route.len() | axis | expected drops | invariant asserted |
|------|-----------------|-------------|------|----------------|---------------------|
| **M30** `remote_enamespace_wrapped_mux_ingress_mismatch_charges_other` | ENamespace("allowed", Mux(mock_transport)) | 1 | Other-only (ENamespace-remote-Mux source) | `push_drops == 100`, `drops_by_reason[Other] == 100`, other slots == 0 | sum invariant; `rebroadcast_drops == 0`; per-sub map has 1 entry at N; wrapped recorder empty (rejection precedes forwarding to inner Mux) |

Fires `N=100` pushes and stays well under 100 ms on a laptop
(measured 4 ms including harness setup).

## Verification

Fresh worktree, all patches 0001-0046 applied to `upstream/zenoh`
at 81c6c93, then 0047 applied cleanly on top.

* **`cargo test -p zenoh --features test --lib pubsub_invariants`** —
  11/11 PASS (4 M26 + 3 M27 + 2 M28 + 1 M29 + 1 M30).

  ```
  running 11 tests
  test net::tests::regions::pubsub_invariants::all_broken_face_drops_all_charged_to_face_closed ... ok
  test net::tests::regions::pubsub_invariants::all_queue_full_face_drops_all_charged_to_queue_full ... ok
  test net::tests::regions::pubsub_invariants::empty_route_no_matching_subscriber_is_no_op ... ok
  test net::tests::regions::pubsub_invariants::enamespace_ingress_mismatch_charges_other ... ok
  test net::tests::regions::pubsub_invariants::interceptor_reject_face_drops_all_charged_to_other ... ok
  test net::tests::regions::pubsub_invariants::intermittent_queue_full_races_healthy_deliveries ... ok
  test net::tests::regions::pubsub_invariants::mixed_all_four_reasons_partition_correctly ... ok
  test net::tests::regions::pubsub_invariants::mixed_face_closed_and_queue_full ... ok
  test net::tests::regions::pubsub_invariants::mixed_faces_partitions_correctly ... ok
  test net::tests::regions::pubsub_invariants::multi_broken_subscribers_scale_linearly ... ok
  test net::tests::regions::pubsub_invariants::remote_enamespace_wrapped_mux_ingress_mismatch_charges_other ... ok

  test result: ok. 11 passed; 0 failed; 0 ignored; 0 measured; 94 filtered out
  ```

* **`cargo test -p zenoh --features test --lib`** — 105/105 PASS
  (104 pre-existing after 0046 + 1 new M30).

* **`cargo check -p zenoh` native (default features)** — clean.

* **`cargo check -p zenoh --target wasm32-wasip2 --no-default-features
  --features link-memory`** — clean.

* **`patches/0047-remote-enamespace-wrapped-mux-test.patch` applies
  cleanly** on top of 0001-0046 on a fresh submodule checkout at
  81c6c93 (`git -C upstream/zenoh apply --check
  patches/0047-remote-enamespace-wrapped-mux-test.patch` returns 0).

* **No runtime wasm regeneration needed** — the changes are
  test-only. `#[cfg(feature = "test")]` gates cover:
  * `Gateway::new_transport_unicast_wrapped` in
    `zenoh/src/net/routing/gateway.rs` (the sole production-adjacent
    file touched — but the addition is unreachable from a production
    build).
  * `Harness::new_face_with_namespace` and the new
    `pubsub_invariants` test, both under the existing
    `#[cfg(feature = "test")] pub(crate) mod regions;` gate in
    `zenoh/src/net/tests/mod.rs`.
  Nothing reaches `crates/zenoh-wasm-*` source or the runtime's
  compiled wasm module.

* **Baselines untouched** — the M11 / M21 e2e scripts were not
  re-run because no source under `crates/zenoh-wasm-*` changed and
  the patch's blast radius is confined to `#[cfg(feature = "test")]`
  code in `zenoh`. Same reasoning as the M26 / M27 / M28 / M29
  landing docs.

## M31-followup

The one remaining shape neither M29 nor M30 exercises: a
**namespaced remote-peer face where the ENamespace's inner
primitives is itself another `ENamespace`** — an unlikely but
possible composition if a router accepted an inbound connection
from a namespaced peer AND the router itself was configured with
a namespace, layering the two prefixes. Whether the current
codebase can even reach this composition depends on subtle
interactions between `Runtime::new_primitives` (which wraps at the
session layer) and `Gateway::new_transport_unicast` (which does
not wrap at the transport layer today). If M31 investigates and
finds the composition unreachable, close as a coverage no-op.
Otherwise a third test on top of the M30 seam would suffice —
`Harness::new_face_with_namespace` already takes an
`Arc<dyn EPrimitives + Send + Sync>` from the wrap closure, so
`ENamespace(ns_outer, ENamespace(ns_inner, Mux))` is a one-line
change from M30.

`UnknownSubscriber` and `Timeout` remain intentionally unwired at
the source (see `net::primitives::mod.rs` — no natural bump site
under the current fire-and-forget `send_push` shape, though
patch 0046 M29-widen-schedule has now widened
`Mux::send_push_with_reason` to preserve `Timeout` when the
underlying transport surfaces it). No integration coverage is
required at this layer for either until a bump site emerges.
