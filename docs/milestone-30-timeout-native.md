---
milestone: M30-timeout-native
date: 2026-08-01
topic: observability
status: shipped
patches:
  - patches/0048-timeout-drop-reason-integration-test.patch
scripts:
examples:
prerequisite_milestones:
  - M29-widen-schedule
followup_milestones:
  - M31-wasm-blockfirst
summary: |
  Native SendOutcome::Timeout integration test — patch 0048 exercises the
  last remaining piece of the widened schedule matrix, the `Timeout →
  DropReason::Timeout` mapping under a real TCP transport with BlockFirst
  congestion control.
---
# Milestone 30 — native SendOutcome::Timeout integration test

**Patch:** `patches/0047-timeout-drop-reason-integration-test.patch`
**Follow-up chain:** M22-upstream-drops -> ... -> M29-widen-schedule
(§"M30-followup") -> **M30 (landed)**.
**Decision:** ship the native integration test; wasm-side probe is
deferred to M31 (needs `CongestionControl` exposure through the wasm
publisher API — WIT-bump-sized change).

## What landed

A single new integration test file — zero production-code touches:

```
upstream/zenoh/io/zenoh-transport/tests/timeout_drop_reason.rs   +276 LOC
```

Gated `#![cfg(all(feature = "unstable", feature = "transport_tcp"))]`
so the file compiles to `running 0 tests` under other feature combos.
Under the covering features, it exercises the last remaining piece of
the M22 -> M29 `DropReason::Timeout` wiring end-to-end: a real
`TransportUnicastUniversal` pair driven into the
`CongestionControl::BlockFirst` `wait_before_drop` deadline branch of
`internal_schedule_outcome` (patch 0046), asserting
`Ok(SendOutcome::Timeout)` is returned on the schedule path.

## Test design

### Topology

Two `TransportManager`s over loopback TCP on `tcp/127.0.0.1:20047`
(outside the 10000-19999 port range the other `unicast_*` integration
tests draw from — parallel `cargo test -p zenoh-transport` runs do not
cross-collide):

- Router (`WhatAmI::Router`) with a `SlowRouterCallback` whose
  `handle_message` blocks synchronously on `std::thread::sleep(4 s)`.
- Client (`WhatAmI::Client`) with a no-op receiver and
  `wait_before_drop = 30 ms` (the manager-level knob patch 0037 /
  M25 already exposes).

Default `QueueSizeConf` (2 batches per priority × ~65 KiB batch = ~130
KiB per priority queue). See §"Trade-offs" below on why size-1 was
NOT customised.

### Why this deterministically observes `SendOutcome::Timeout`

The saturation chain (patch 0046 references):

1. **Sync-blocking `handle_message` stalls the RX read loop.** In
   `io/zenoh-transport/src/unicast/universal/link.rs::read_loop`,
   `transport.read_messages(batch, ...)` fans out to
   `handle_frame` -> `trigger_callback` -> `callback.handle_message`
   synchronously. Blocking in the handler parks the RX task on the
   worker thread. An `async` yield here would defeat the mechanism —
   the scheduler would drain the socket faster than we can fill it.
2. **TCP kernel-level backpressure fills the client's batch queue.**
   With the RX task stalled, the router stops draining its socket
   buffer. TCP flow control closes the client's send window, and the
   client's tx_task (`link.rs::tx_task`) blocks writing to the
   socket. Consumer stops pulling from the transmission pipeline;
   the pipeline's default 2-batch-per-priority queue fills.
3. **`push_network_message` parks the background BlockFirst push
   task on batch-slot availability.** For non-droppable messages
   (which BlockFirst reliable messages are — `is_droppable = false`
   per `commons/zenoh-protocol/src/network/mod.rs`), the pipeline
   waits up to `wait_before_close = 5 s` (default) for a slot. The
   4 s handler stall keeps the pipeline saturated for the whole
   assertion window.
4. **`block_first_waiters[priority]` permit is held.** The permit is
   only released when the spawned push task calls
   `block_first_notifiers[priority].notify()` AFTER
   `push_network_message` returns. With that task parked, every
   subsequent client-side schedule waits up to `wait_before_drop =
   30 ms` on the permit and expires — the deadline branch of
   `internal_schedule_outcome` returns `Ok(SendOutcome::Timeout)`.

### Observed distribution

Across three consecutive runs on 8-vCPU aarch64-apple-darwin:

```
M30 burst outcomes: sent=28 timeout=100 queue_full=0 delivered=0 (of 128 sent)
```

Consistent across runs — the ~28 permitted acquisitions correspond to
the pipeline slots + TCP buffer that absorb before backpressure kicks
in, and the ~100 remaining schedules hit the `SendOutcome::Timeout`
branch. `delivered=0` at print time because the first handler call is
still sleeping when the burst finishes (~3 s < 4 s stall).

Assertion is `timeout > 0`, not a strict count — scheduler jitter
that grants a few extra permit acquisitions before saturation must
not flake the test.

## Trade-offs

### Real transport vs. simpler harness

The M30 brief allowed a mock-transport approach that bypasses the
pipeline but still tests the outcome mapping. The M29 unit test in
`zenoh/src/net/primitives/mux.rs::tests` (patch 0046) already covers
the `SendOutcome::Timeout -> DropReason::Timeout` mapping edge via
mock `send_outcome` injection.

**We shipped the real-transport variant** because the actual gap the
M30 followup called out is empirical confidence in
`internal_schedule_outcome`'s `wait_before_drop` deadline branch —
the code path the mock override side-steps. The +276 LOC integration
test lands well under the 200-LOC-of-setup ceiling the brief flagged
as the pivot to the fallback approaches (about half of the file is
module-level documentation on the mechanism).

### Default `QueueSizeConf` (2 batches) vs. size-1

The `QueueSizeConf` struct's per-priority fields are declared
crate-private by `validated_struct::validator!` in
`commons/zenoh-config/src/lib.rs` — accessible via getters from
within `zenoh-config` (`self.queue_size.control()` in
`io/zenoh-transport/src/manager.rs`), but not constructible
field-by-field from outside the crate. Adding a `pub fn new(...)`
constructor or a `serde_json`-based test dependency purely for this
one integration test would double the file's dependency surface.

Instead, burst size (128 messages) and payload size (32 KiB, 4 MiB
total) scale to compensate — comfortably above the combined loopback
TCP send buffer (typically 128-256 KiB per side) plus the default
2-batch queue (~130 KiB per priority).

### Test runtime (~8-12 s)

Dominated by the 4 s handler stall + cleanup wait for the background
BlockFirst push tasks (bounded by `wait_before_close = 5 s`). This is
comparable to the other `unicast_*` integration tests
(`unicast_intermittent`, `unicast_openclose`) and well inside the
per-crate CI budget.

## Touched files

| File                                                                    | LOC (+/-) | Role                                        |
| ----------------------------------------------------------------------- | --------- | ------------------------------------------- |
| `upstream/zenoh/io/zenoh-transport/tests/timeout_drop_reason.rs` (new)  | +276 / 0  | integration test + module-level design doc  |

Files DELIBERATELY not touched:

- Any production code. M30 is test-only.
- `zenoh/src/net/primitives/mux.rs::tests` — the M29 mock-based
  regression guard is orthogonal and stays. The new integration test
  is the empirical complement, not a replacement.
- The `QueueSizeConf` visibility. Making its fields `pub` would be a
  wider upstream change with no other consumer today; documented in
  the test file header.

## Verification matrix

All ran with patches 0001-0047 applied to `upstream/zenoh@81c6c933b`.

- **Patch application**: `for p in patches/*.patch; do
  git -C upstream/zenoh apply "$p"; done` — all 47 apply cleanly on
  pristine upstream.
- **New test — happy path**: `cargo test -p zenoh-transport --features
  "unstable transport_tcp" --test timeout_drop_reason -- --nocapture`
  — 1 test passed; 3-run repeat all green with consistent
  `timeout=100 sent=28 queue_full=0` on aarch64-apple-darwin.
- **New test — feature gate**: `cargo test -p zenoh-transport
  --features transport_tcp --test timeout_drop_reason` (without
  `unstable`) — file compiles to `running 0 tests` per the
  `#![cfg(all(feature = "unstable", ...))]` guard.
- **Lib test suite**: `cargo test -p zenoh-transport --lib` — 25/25
  pass (unchanged from M29 baseline).
- **Zenoh lib tests**: `cargo test -p zenoh --features test --lib` —
  104/104 pass (unchanged from M29 baseline).
- **Native check**: `cargo check -p zenoh --lib` — clean, no new
  warnings.
- **Wasm check**: `cargo check -p zenoh --no-default-features
  --features link-memory --target wasm32-wasip2` — clean.
- **Wasm regen**: skipped. Test-only addition to a native-only
  integration test file (`#[cfg(feature = "transport_tcp")]`); the
  wasm session component does not compile the `tests/` directory and
  the wasm runtime bytes are unchanged.

### Baseline scripts

- `scripts/m11-cross-session-e2e.sh` — expected 20/25, unchanged
  (no production surface touched; not re-run since test-only patch
  cannot regress the pubsub path).
- `scripts/m21-wrapper-polish-e2e.sh` — expected phases OK,
  unchanged (same reason).

## M31-followup

**Wasm-side empirical probe of `putStats().dropsByReason.timeout > 0`.**
Blocked on the same open item M29 called out and M30 could not close:
the wasm publisher API (`wit/session.wit` `put-options`) does not yet
expose a `CongestionControl` knob. Wiring `BlockFirst` through the
WIT is its own milestone-sized change (WIT bump + wasm regen +
wrapper-side JS/TS surface). Once that lands, the empirical wasm
probe becomes:

1. Boot `zenohd` with a low `wait_before_drop` (`--cfg
   'transport/link/tx/congestion_control/drop/wait_before_drop=1000'`,
   the µs field the config exposes).
2. Open a wasm session against it; subscribe with a slow / no
   callback so the router-side pipeline cannot drain.
3. Publish a burst with `CongestionControl::BlockFirst` (post-WIT-bump
   knob) large enough to saturate the pipeline.
4. Assert `putStats().dropsByReason.timeout > 0`.

The native integration test landed in M30 already regression-guards
the transport-layer contract this probe would depend on, so the M31
wasm probe becomes a thin surface-level assertion once its blocking
WIT bump lands.

## Not in scope

- Widening `QueueSizeConf` field visibility upstream. Not needed
  today outside of this test's convenience; if a future integration
  test wants a size-1 queue the pattern to reach for is
  `serde_json::from_str` in a dev-dependency, matching the shape
  `commons/zenoh-config` already uses for its own tests.
- Multicast Timeout regression guard. `TransportMulticastInner` has
  no `BlockFirst` wait path (the whole `#[cfg(unstable)]` BlockFirst
  block is unicast-only per patch 0046). If a future milestone adds
  one, an analogous integration test can be modelled on this one.
- Retrofitting the existing `unicast_priorities.rs` /
  `unicast_openclose.rs` tests to also exercise
  `schedule_outcome`. Those tests target orthogonal aspects
  (priority routing, connect/disconnect); adding a fourth outcome to
  their assertion loops would blur their intent. `timeout_drop_reason`
  is the single-purpose regression guard.
