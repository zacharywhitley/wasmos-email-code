---
milestone: M29-enamespace-other
date: 2026-08-01
topic: observability
status: shipped
patches:
  - patches/0045-invariant-tests-enamespace-other.patch
scripts:
examples:
prerequisite_milestones:
  - M28-other-drop-test
followup_milestones:
  - M30-remote-enamespace
summary: |
  `ENamespace`-wrapped `DropReason::Other` integration test — patch 0045
  covers the SECOND `Other` source: `ENamespace::send_push_with_reason`
  returning `Err(DropReason::Other)` when its `handle_namespace_ingress`
  rejects the pushed `wire_expr`.
---
# Milestone 29 — `ENamespace`-wrapped `DropReason::Other` integration test

**Status:** Shipped. One new patch
(`patches/0045-invariant-tests-enamespace-other.patch`), test-only.
No wrapper source change, no WIT change, no runtime wasm regen.

## Overview

Closes the M28-followup coverage gap: the SECOND `DropReason::Other`
source patch 0030 (M22-upstream — drop-reason enrichment) wired,
`ENamespace::send_push_with_reason` returning `Err(DropReason::Other)`
when its `handle_namespace_ingress` rejects the pushed `wire_expr`
(prefix mismatch against the face's configured namespace).

M28 patch 0043 covered the analogous `Mux::can_schedule → false →
Other` interceptor branch. Both `Other` sources land at the SAME
`route_data` counter-attribution site in
`net::routing::dispatcher::pubsub.rs`, so a bug that broke one would
very likely break the other — but a dedicated ENamespace-wrapped
integration test closes the coverage claim to strictness and guards
against a future fold-in refactor that silently reattributes one
axis onto another.

After M29 the coverage matrix at this layer is:

| `DropReason` variant       | Populated? | Integration coverage |
|----------------------------|:----------:|----------------------|
| `QueueFull`                | yes | M27 patch 0041 (`all_queue_full_face_drops_all_charged_to_queue_full`, `intermittent_queue_full_races_healthy_deliveries`, `mixed_face_closed_and_queue_full`) + M28 patch 0043 (`mixed_all_four_reasons_partition_correctly`) |
| `FaceClosed`               | yes | M26 patch 0039 (`all_broken_face_drops_all_charged_to_face_closed`, `mixed_faces_partitions_correctly`, `multi_broken_subscribers_scale_linearly`) + M27 patch 0041 (`mixed_face_closed_and_queue_full`) + M28 patch 0043 (`mixed_all_four_reasons_partition_correctly`) |
| `Other` (Mux branch)       | yes | M28 patch 0043 (`interceptor_reject_face_drops_all_charged_to_other`, `mixed_all_four_reasons_partition_correctly`) |
| `Other` (ENamespace branch)| yes | **M29 patch 0045** (`enamespace_ingress_mismatch_charges_other`) |
| `UnknownSubscriber`        | no  | Intentionally unwired — routing no-op on empty route, not a drop. See `DropReason` enum doc in `net::primitives::mod.rs`; M26 patch 0039 has an executable guard (`empty_route_no_matching_subscriber_is_no_op`). |
| `Timeout`                  | no  | Intentionally unwired — no natural bump site under fire-and-forget `send_push`. |

Coverage at the `route_data` layer is now complete for every
populated `DropReason` variant AND for both routes to `Other` (Mux
interceptor + ENamespace prefix filter).

## Design

### Option decision

The M28 landing doc enumerated two options for the ENamespace-Other
gap and deferred both as "meaningfully larger than the M28 injection
was":

* **Option 1 — `MockScheduleMode::NamespaceMismatch` variant.**
  Extend `MockScheduleMode` with a variant that wraps the destination
  face's Mux with an ENamespace after gateway registration. This
  requires either a new seam in `Gateway::new_transport_unicast`
  (production code change) or an `ArcSwap` on
  `FaceState::primitives` (wider blast radius) — the
  transport-unicast path constructs the `Mux` internally and offers
  no seam for wrapping the primitives in an `ENamespace`.

* **Option 2 — `FaceDef.namespace: Option<OwnedNonWildKeyExpr>`
  field.** Same construction constraint as Option 1: needs a seam in
  `Gateway::new_transport_unicast` to wrap the mux at construction
  time. Both share the same production-code-change downside.

**Chose Option 3 (from the task's `## Scope discipline` guidance):
add a local-session helper on the harness, using the existing
`Gateway::new_session` API which already accepts an arbitrary
`Arc<dyn EPrimitives + Send + Sync>`.** Reasons:

1. **Zero production-code change.** `Gateway::new_session(primitives)`
   is the exact construction path production wasm sessions with a
   namespace take (`Runtime::new_primitives` at line 428:
   `router.new_session(Arc::new(ENamespace::new(ns, e_primitives)))`).
   The M29 helper mirrors it verbatim.
2. **Blast radius is smaller than Option 1 or 2.** Two files
   modified: `regions/mod.rs` (one new helper + one import) and
   `regions/pubsub_invariants.rs` (one test + doc extension).
3. **Directness.** The test exercises the EXACT `ENamespace::
   send_push_with_reason → Err(DropReason::Other)` branch patch 0030
   wired; the ENamespace's inner primitives is a `RecordingPrimitives`
   whose recorder-empty invariant becomes the M29 equivalent of
   M28's "recorder empty proves rejection preceded transport"
   observable.

Options 1 and 2 remain recorded in the M30-followup below as the
next axes to close should a future refactor make the mux-layer
ENamespace wrap materially different from the local-session
ENamespace wrap (unlikely — both take the same `Arc<dyn EPrimitives>`
storage slot on `FaceState::primitives`).

### Files touched

* `zenoh/src/net/tests/regions/mod.rs` —
  * New `Harness::new_session_with_namespace(namespace)` helper.
    Constructs a local session whose `FaceState::primitives` is
    `Arc::new(ENamespace::new(namespace, recorder))` — same
    construction path as `Runtime::new_primitives` when
    `Config::namespace` is set.
  * Import addition:
    `crate::net::routing::namespace::ENamespace`.

* `zenoh/src/net/tests/regions/pubsub_invariants.rs` —
  * Module doc-comment extended with the M29 row of the coverage
    matrix and the second-source ENamespace-Other observable at this
    layer (patch 0030 wires TWO `Other` sources — the
    `Mux::can_schedule` branch and the
    `ENamespace::handle_namespace_ingress` branch).
  * One new test appended below the M28 tests (see next section).
  * Import addition: `zenoh_keyexpr::OwnedNonWildKeyExpr`.

### Direction distinction

The ENamespace wrapper only guards the router→session direction. The
DECLARE the test injects on the subscriber face
(`sub_face.declare_subscriber(None, 1, "denied/x")`) goes through
`Face::send_declare` — the session→router direction — which does NOT
pass through `ENamespace::send_declare`. The router therefore
registers the subscription against `denied/x` on this face.

Every subsequent push matching `denied/x` fans out to this face's
`FaceState::primitives` (== ENamespace), which then checks
`handle_namespace_ingress` on the pushed `wire_expr` "denied/x"
against namespace `"allowed"`, finds no prefix match, and returns
`Err(DropReason::Other)`. The `route_data` counter site (patch 0030
addition in `net::routing::dispatcher::pubsub.rs`) bumps
`push_drops` + `drops_by_reason[Other]` + the per-subscriber map
entry for `sub_face.zid`.

### Recorder-empty observable

Same pattern the M28 patch 0043 uses at the Mux layer, applied here
one layer up: the ENamespace short-circuits at
`handle_namespace_ingress` BEFORE forwarding to the wrapped inner
primitives (`RecordingPrimitives`). The recorder must therefore
observe zero pushes even though every push was routed to this face.
This is the observable that distinguishes ENamespace-Other from a
naive "the Mux dropped it" scenario at this layer.

## Test coverage (M29 addition)

| test | primitives wrap | route.len() | axis | expected drops | invariant asserted |
|------|-----------------|-------------|------|----------------|---------------------|
| **M29** `enamespace_ingress_mismatch_charges_other` | ENamespace("allowed", recorder) | 1 | Other-only (ENamespace source) | `push_drops == 100`, `drops_by_reason[Other] == 100`, other slots == 0 | sum invariant; `rebroadcast_drops == 0`; per-sub map has 1 entry at N; wrapped recorder empty (rejection precedes forwarding) |

Fires `N=100` pushes and stays well under 100 ms on a laptop
(measured 6 ms including harness setup).

## Verification

Fresh worktree, all patches 0001-0044 applied to `upstream/zenoh`
at 81c6c93, then 0045 applied cleanly on top.

* **`cargo test -p zenoh --features test --lib pubsub_invariants`** —
  10/10 PASS (4 M26 + 3 M27 + 2 M28 + 1 M29).

  ```
  running 10 tests
  test net::tests::regions::pubsub_invariants::all_broken_face_drops_all_charged_to_face_closed ... ok
  test net::tests::regions::pubsub_invariants::all_queue_full_face_drops_all_charged_to_queue_full ... ok
  test net::tests::regions::pubsub_invariants::empty_route_no_matching_subscriber_is_no_op ... ok
  test net::tests::regions::pubsub_invariants::enamespace_ingress_mismatch_charges_other ... ok
  test net::tests::regions::pubsub_invariants::intermittent_queue_full_races_healthy_deliveries ... ok
  test net::tests::regions::pubsub_invariants::interceptor_reject_face_drops_all_charged_to_other ... ok
  test net::tests::regions::pubsub_invariants::mixed_all_four_reasons_partition_correctly ... ok
  test net::tests::regions::pubsub_invariants::mixed_face_closed_and_queue_full ... ok
  test net::tests::regions::pubsub_invariants::mixed_faces_partitions_correctly ... ok
  test net::tests::regions::pubsub_invariants::multi_broken_subscribers_scale_linearly ... ok

  test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 93 filtered out
  ```

* **`cargo test -p zenoh --features test --lib`** — 103/103 PASS
  (102 pre-existing + 1 new).

* **`cargo check -p zenoh` native (default features)** — clean.

* **`cargo check -p zenoh --target wasm32-wasip2 --no-default-features
  --features link-memory`** — clean.

* **`patches/0045-invariant-tests-enamespace-other.patch` applies
  cleanly** on top of 0001-0044 on a fresh submodule checkout at
  81c6c93 (`git -C upstream/zenoh apply --check
  patches/0045-invariant-tests-enamespace-other.patch` returns 0).

* **No runtime wasm regeneration needed** — the changes are
  test-only. `#[cfg(feature = "test")]` gates:
  * `zenoh/src/net/tests/mod.rs`: `#[cfg(feature = "test")]
    pub(crate) mod regions;` — covers the
    `Harness::new_session_with_namespace` helper and the new
    `pubsub_invariants` test.
  Nothing reaches `crates/zenoh-wasm-*` source or the runtime's
  compiled wasm module.

* **Baselines untouched** — the M11 / M21 / M22 / M23 e2e scripts
  were not re-run because no source under `crates/zenoh-wasm-*`
  changed and the patch's blast radius is confined to
  `#[cfg(feature = "test")]` code in `zenoh`. Same reasoning as the
  M26 / M27 / M28 landing docs.

## M30-followup: mux-layer ENamespace wrap for a South-peer face

The M29 `enamespace_ingress_mismatch_charges_other` test uses a
LOCAL session (`Gateway::new_session`) whose `FaceState::primitives`
is directly an `ENamespace`. In production, an ENamespace-wrapped
face is a client session with a `Config::namespace` set; the
production wasm sessions match this shape exactly (see
`Runtime::new_primitives` at line 424-435 of
`zenoh/src/net/runtime/mod.rs`).

The one remaining shape M29 does NOT exercise: a REMOTE peer whose
`FaceState::primitives` is an `ENamespace(namespace, Mux(...))`
composition — i.e. a namespaced transport-unicast destination. This
happens in production only if a peer/router runs with a configured
`namespace` and accepts inbound connections; the M29 local-session
test doesn't cover it because
`Gateway::new_transport_unicast` currently offers no seam for
wrapping the mux at construction time (the mux is created inside
the function).

The gap is small in practice — both compositions store the ENamespace
at the same `FaceState::primitives` slot the `route_data` counter
site consults, so the M29 test's assertions about drop attribution
would fail identically under either composition if the counter site
regressed. But a mux-layer test would close the coverage claim to
strictness. Two paths for M30 (both meaningfully larger than the
M29 injection was; deferred as a nice-to-have rather than a
coverage-critical gap):

* Add a `#[cfg(feature = "test")]` `Gateway::new_transport_unicast_
  wrapped` method that accepts a wrapping closure `FnOnce(Arc<Mux>)
  -> Arc<dyn EPrimitives + Send + Sync>`. Test-only; minimal API
  surface addition; the wrap runs before `FaceStateBuilder::new`
  captures the primitives arc.

* Add `ArcSwap<dyn EPrimitives>` to `FaceState::primitives`. Enables
  post-registration wrap (mirroring the M28 `Mux::interceptor` slot
  approach) but is a production ABI change with a wider blast radius
  than the M30 followup would justify.

Recommend the first for M30 if pursued.

`UnknownSubscriber` and `Timeout` remain intentionally unwired at
the source (see `net::primitives::mod.rs` — no natural bump site
under the current fire-and-forget `send_push` shape) — no
integration coverage is required at this layer for either.
