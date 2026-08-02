---
milestone: M27-invariant-queue
date: 2026-08-01
topic: observability
status: shipped
patches:
  - patches/0041-invariant-tests-queue-full.patch
scripts:
examples:
prerequisite_milestones:
  - M26-invariant-test
followup_milestones:
  - M28-other-drop-test
summary: |
  QueueFull + mixed-reason counter-invariant tests — patch 0041 extends
  the M26 invariant coverage over the `Ok(false) → DropReason::QueueFull`
  branch and under MIXED FaceClosed + QueueFull fan-outs.
---
# Milestone 27 — QueueFull + mixed-reason counter-invariant tests

**Status:** Shipped. One new patch
(`patches/0040-invariant-tests-queue-full.patch`), test-only. No
wrapper source change, no WIT change, no runtime wasm regen.

## Overview

Closes the M26-invariant-test M27-followup: integration-level
regression guard for the counter invariant

```text
sum(FaceState::drops_by_reason) == FaceState::push_drops
```

along the `Ok(false) → DropReason::QueueFull` branch of
`Mux::send_push_with_reason` (patch 0030) and under MIXED
FaceClosed + QueueFull fan-outs — both axes that patch 0039
(M26-invariant-test) explicitly deferred, because
`MockTransportUnicastInner::schedule` was hard-coded to return
`Ok(true)` and had no per-face outcome knob.

The M26 patch covered the `Err(_) → DropReason::FaceClosed`
axis end-to-end via the drop-Arc pattern; the missing coverage
was:

* The symmetric `Ok(false) → DropReason::QueueFull` mapping —
  what happens end-to-end when the destination transport reports
  its outbound queue full rather than closed.
* The mixed case — two destinations in the same `route_data`
  fan-out, one dropping to FaceClosed and one to QueueFull.
  Guards against a future refactor that folds the two DropReason
  arms of route_data's dispatch into a single slot (which would
  leave the M26 all-broken test green but silently double-count
  into one reason).
* The intermittent case — a single face oscillating between
  healthy and queue-full deliveries. Confirms the invariant holds
  under alternating outcomes.

## Design

### Mock extension approach: Option A (closure) chosen

The M26 landing doc (`docs/milestone-26-invariant-test.md`
§"M27-followup") enumerated two options:

* **Option A — closure field on `MockTransportUnicastInner`.**
  Add a `schedule_outcome: Arc<dyn Fn() -> ZResult<bool> + Send +
  Sync>` field invoked on every `schedule()` call. A single new
  constructor `mock_transport_unicast_with_outcome()` accepts the
  closure. Default constructor `mock_transport_unicast()`
  delegates with `|| Ok(true)` — zero behavior change for the M25
  Mux unit tests and the M26 broken-face integration tests. Most
  flexible: the same field supports permanent `Ok(false)`,
  permanent `Err(_)`, alternating patterns via a captured
  `Arc<AtomicU64>`, or arbitrary stateful patterns.

* **Option B — new `QueueFullMockTransportUnicastInner` struct.**
  Duplicate the ~40 lines of trait boilerplate (12
  `unimplemented!()` stubs) with `Ok(false)` hard-coded in
  `schedule`. Simpler for the single-outcome QueueFull case; loses
  alternating / mixed-per-call patterns without a third variant.

**Chose Option A.** Two reasons: (a) the alternating test
(`intermittent_queue_full_races_healthy_deliveries`) needs
per-call state that Option B cannot express without either a
counter shared with the recorder callback or a third mock struct;
and (b) the closure adds ~15 LOC vs. Option B's ~40 LOC of
duplicated trait boilerplate. The `Fn() -> ZResult<bool> + Send +
Sync + 'static` bound satisfies via a plain closure over
`Arc<AtomicU64>` — no `Mutex` needed because the shared state is
atomic.

### Ordering of `on_schedule` vs. `schedule_outcome`

`on_schedule` fires FIRST, then `schedule_outcome`. This is
important for the alternating case: the outcome closure captures
an `Arc<AtomicU64>` that is bumped by `on_schedule` only on
`NetworkBody::Push` bodies, so the outcome closure sees the
just-bumped counter and can decide `Ok(true)` / `Ok(false)` from
Push parity. Setup-time OAM traffic (link-state gossip during
`gateway.new_transport_unicast`) does NOT perturb the counter, so
the alternation is deterministic regardless of how many
non-Push messages precede the first push. First push → counter
becomes 1 → `Ok(true)` (accepted); second push → counter becomes
2 → `Ok(false)` (queue-full).

### FaceDef refactor: `broken: bool` → `mock_mode: MockScheduleMode`

Patch 0039 (M26-invariant-test) added a `broken: bool` field to
`FaceDef`. M27 replaces it with a four-variant enum
`MockScheduleMode { Healthy, Broken, QueueFullAll,
QueueFullAlternating }`. Rationale: a face is deterministically
ONE of these at construction time, combining them ("broken AND
queue full") is not meaningful (the drop-Arc pattern short-
circuits at `Weak::upgrade` before the schedule outcome closure
ever runs), and the enum is `#[derive(Default, Clone, Copy)]` so
`FaceDef` stays `Copy` (many existing tests rely on that).

The four M26 tests in `pubsub_invariants.rs` are updated from
`.broken(true)` to `.mock_mode(MockScheduleMode::Broken)`. No
other call sites needed to change (only pubsub_invariants used
`.broken`).

### Files touched

* `io/zenoh-transport/src/unicast/test_helpers.rs` —
  * `MockTransportUnicastInner` gains a `schedule_outcome:
    Arc<dyn Fn() -> ZResult<bool> + Send + Sync>` field.
  * `schedule()` invokes `on_schedule` first, then returns
    `(self.schedule_outcome)()`.
  * `mock_transport_unicast()` defaults `schedule_outcome` to
    `Arc::new(|| Ok(true))` — preserves pre-M27 semantics.
  * New `mock_transport_unicast_with_outcome()` accepts a
    caller-supplied closure.
  * `broken_transport_unicast()` sets `schedule_outcome` to an
    `unreachable!()` panic-guard (same reasoning as its existing
    `on_schedule` guard — if it ever fires, the drop-Arc
    invariant has broken).
* `zenoh/src/net/tests/regions/mod.rs` —
  * New `MockScheduleMode` enum (four variants) — replaces the
    M26 `broken: bool` field on `FaceDef`.
  * `Harness::new_face` dispatches on `cfg.mock_mode` to build
    the appropriate `on_schedule` + `schedule_outcome` pair.
    Broken drops the Arc post-registration (unchanged M26
    behavior); QueueFullAll builds `Arc::new(|| Ok(false))`;
    QueueFullAlternating captures a `Arc<AtomicU64>` Push-only
    counter shared between `on_schedule` and `schedule_outcome`.
  * `FaceDef::broken(bool)` builder method renamed to
    `.mock_mode(MockScheduleMode)`.
* `zenoh/src/net/tests/regions/pubsub_invariants.rs` —
  * Four M26 tests updated from `.broken(true)` to
    `.mock_mode(MockScheduleMode::Broken)`.
  * Three new tests appended below the M26 tests (see coverage
    matrix).
  * Module doc-comment expanded to cover both M26 and M27.

## Test coverage matrix

The three new tests complement the four M26 tests. Reason axes
(FaceClosed / QueueFull) × axis multiplicity (single-reason /
mixed / intermittent) are now all covered.

| test | mock_mode(s) | route.len() | axis | expected drops | invariant asserted |
|------|--------------|-------------|------|----------------|---------------------|
| **M27 #1** `all_queue_full_face_drops_all_charged_to_queue_full` | 1× QueueFullAll | 1 | QueueFull-only | `push_drops == 100`, `drops_by_reason[QueueFull] == 100`, other slots == 0 | `sum(drops_by_reason) == push_drops`; single-dest fan-out → `rebroadcast_drops == 0`; per-sub map has 1 entry |
| **M27 #2** `mixed_face_closed_and_queue_full` | 1× Broken + 1× QueueFullAll | 2 | FaceClosed + QueueFull | `push_drops == 200`, `drops_by_reason[FaceClosed] == 100`, `drops_by_reason[QueueFull] == 100` | `sum(drops_by_reason) == push_drops` under mixed reasons; per-sub map has BOTH ZIDs at N; UnknownSubscriber / Timeout / Other all 0 |
| **M27 #3** `intermittent_queue_full_races_healthy_deliveries` | 1× QueueFullAlternating | 1 | Push-parity-based Ok(true)/Ok(false) | `push_drops == 50`, `drops_by_reason[QueueFull] == 50` (exact, not tolerance — Push-only counter is deterministic) | invariant holds under intermittent drops; healthy fraction reached recorder; per-sub map has 1 entry at N/2 |

Comparison with the M26 tests it complements:

| M26 test | M27 counterpart | Reason axis |
|---|---|---|
| `all_broken_face_drops_all_charged_to_face_closed` | M27 #1 (`all_queue_full_face_drops_all_charged_to_queue_full`) | Symmetric coverage of the two `DropReason` branches Mux populates |
| `mixed_faces_partitions_correctly` (broken vs healthy) | M27 #2 (`mixed_face_closed_and_queue_full`) | Broken vs failing-in-two-ways; #2 catches double-counting across reason axes |
| `multi_broken_subscribers_scale_linearly` | (no direct counterpart — the "scale" property is same-reason and already covered) | — |
| `empty_route_no_matching_subscriber_is_no_op` | (no counterpart needed — routing no-op does not depend on transport outcome) | — |

Invariant confirmed under all reason axes tested at this layer:
FaceClosed-only (M26 #1), FaceClosed-only scale (M26 #3),
FaceClosed + healthy (M26 #2), no-op (M26 #4), QueueFull-only
(M27 #1), FaceClosed + QueueFull (M27 #2), intermittent
QueueFull (M27 #3). Every test asserts
`sum(drops_by_reason) == push_drops` AND that only the expected
reason slots bumped (unrelated slots stay at 0).

Every test fires `N=100` pushes and stays under 100 ms on a
laptop.

## Verification

Fresh worktree, all patches 0001-0040 applied to
`upstream/zenoh` at 81c6c93.

* **`cargo test -p zenoh --features test --lib pubsub_invariants`** —
  7/7 PASS (4 M26 + 3 M27).

  ```
  running 7 tests
  test net::tests::regions::pubsub_invariants::all_broken_face_drops_all_charged_to_face_closed ... ok
  test net::tests::regions::pubsub_invariants::all_queue_full_face_drops_all_charged_to_queue_full ... ok
  test net::tests::regions::pubsub_invariants::empty_route_no_matching_subscriber_is_no_op ... ok
  test net::tests::regions::pubsub_invariants::intermittent_queue_full_races_healthy_deliveries ... ok
  test net::tests::regions::pubsub_invariants::mixed_face_closed_and_queue_full ... ok
  test net::tests::regions::pubsub_invariants::mixed_faces_partitions_correctly ... ok
  test net::tests::regions::pubsub_invariants::multi_broken_subscribers_scale_linearly ... ok

  test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 88 filtered out; finished in 0.01s
  ```

* **`cargo test -p zenoh --features test --lib`** — 95/95 PASS
  (92 pre-existing + 3 new).

* **`cargo check -p zenoh` native (default features)** — clean.

* **`cargo check -p zenoh --target wasm32-wasip2 --no-default-features
  --features link-memory`** — clean.

* **`patches/0040-invariant-tests-queue-full.patch` applies cleanly**
  on top of 0001-0039 on a fresh submodule checkout at 81c6c93
  (`git -C upstream/zenoh apply --check
  patches/0040-invariant-tests-queue-full.patch`).

* **No runtime wasm regeneration needed** — the changes are
  test-only. `#[cfg(feature = "test")]` gates:
  * `io/zenoh-transport/src/unicast/mod.rs` line 19-20:
    `#[cfg(feature = "test")] pub mod test_helpers;` — covers the
    `MockTransportUnicastInner` schedule_outcome addition and the
    new `mock_transport_unicast_with_outcome` constructor.
  * `zenoh/src/net/tests/mod.rs` line 1-2:
    `#[cfg(feature = "test")] pub(crate) mod regions;` — covers
    the `MockScheduleMode` / `FaceDef` refactor and the
    `pubsub_invariants` test additions.
  Nothing reaches `crates/zenoh-wasm-*` source or the runtime's
  compiled wasm module.

* **Baselines untouched** — the M11 / M21 / M22 / M23 e2e scripts
  were not re-run because no source under `crates/zenoh-wasm-*`
  changed and the patch's blast radius is confined to
  `#[cfg(feature = "test")]` code in `zenoh` and `zenoh-transport`.
  Neither is compiled by any of the release builds those scripts
  exercise. Same reasoning as the M26 landing doc §Verification
  (which already established this precedent for the M25 / M26
  test-only additions).

## M28-followup: `Other` (interceptor-rejected) branch coverage

The `DropReason::Other` branch of `Mux::send_push_with_reason` is
still not covered at the integration layer. It fires when the
router-side `EPrimitives::can_schedule` (interceptor chain)
rejects the message BEFORE it reaches the transport pipeline —
typical trigger is an ACL / QoS interceptor. Wiring an
integration test would need either:

* A no-op interceptor that returns `false` from `can_schedule`
  (needs an `InterceptorsChain` builder API that doesn't currently
  exist for the harness's `Mux`), OR
* An `ENamespace`-wrapped destination whose namespace prefix
  rejects the push at ingress. This is already partially covered
  by the existing `namespace.rs` unit tests but not at the
  `route_data` fan-out layer.

Deferred because (a) the interceptor path is exercised in
production by ACL config in zenohd (the `Other` reason is the
usual observable outcome of a deny-by-default ACL) so the
practical coverage gap is smaller than M26 / M27's FaceClosed /
QueueFull ones were, and (b) plumbing a new interceptor mock
would exceed the M27 scope-discipline budget (the M27 patch is
already ~500 LOC of test-only additions on top of the M26
baseline).

The `UnknownSubscriber` and `Timeout` variants of `DropReason`
remain intentionally unwired (see `net::primitives::mod.rs`
lines 55-70) — no natural bump site under the current
fire-and-forget `send_push` shape, so no integration coverage is
required.
