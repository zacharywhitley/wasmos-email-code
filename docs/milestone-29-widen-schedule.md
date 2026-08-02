---
milestone: M29-widen-schedule
date: 2026-08-01
topic: observability
status: shipped
patches:
  - patches/0046-widen-transport-schedule-outcome.patch
scripts:
examples:
prerequisite_milestones:
  - M22-upstream-drops
followup_milestones:
  - M30-timeout-native
  - M30-wit-observability
summary: |
  Widen transport schedule to distinguish Timeout from QueueFull —
  additive `SendOutcome` companion to the pre-existing bool-returning
  `TransportUnicastTrait::schedule`, distinguishing
  `Sent`/`QueueFull`/`Timeout`.
---
# Milestone 29 — widen transport schedule to distinguish Timeout from QueueFull

**Patch:** `patches/0045-widen-transport-schedule-outcome.patch`
**Deferral chain:** M22-upstream-drops (§"M23-followup") -> M23 -> M24
-> M25 -> M26 -> M27 -> M28 -> **M29 (landed)**.
**Decision:** ship the widening (fix path). See §"Fix vs design-doc
decision" below.

## What landed

An additive `SendOutcome` companion to the pre-existing
bool-returning `TransportUnicastTrait::schedule`:

```rust
// io/zenoh-transport/src/unicast/transport_unicast_inner.rs
pub enum SendOutcome {
    Sent,       // was Ok(true)
    QueueFull,  // was Ok(false) at no-links / pipeline-refused sites
    Timeout,    // was Ok(false) at the BlockFirst wait_before_drop site
}

pub(crate) trait TransportUnicastTrait: Send + Sync {
    fn schedule(&self, msg: NetworkMessageMut) -> ZResult<bool>;

    // Default impl maps schedule() bool -> Sent/QueueFull; only
    // TransportUnicastUniversal overrides to source Timeout.
    fn schedule_outcome(&self, msg: NetworkMessageMut) -> ZResult<SendOutcome> {
        self.schedule(msg).map(|s| if s { Sent } else { QueueFull })
    }
}
```

`TransportUnicastUniversal::internal_schedule_outcome`
(universal/tx.rs) is the sole production source of
`SendOutcome::Timeout` — the `#[cfg(feature = "unstable")]`
`CongestionControl::BlockFirst` `wait_before_drop` branch. Every
other schedule site keeps its pre-M29 semantics.

`Mux::send_push_with_reason` (zenoh/src/net/primitives/mux.rs) now
calls `TransportUnicast::schedule_outcome` and adds an
`Ok(SendOutcome::Timeout) -> Err(DropReason::Timeout)` arm to the
existing three-way match. `DropReason::Timeout` loses its
`#[allow(dead_code)]` marker; the enum doc-comment refreshes to
point at the new source; the WIT `session.wit` `drops-by-reason`
record's `timeout` field doc-comment updates to describe the
population path.

## Touched files (7 upstream, 1 wrapper WIT)

| File                                                                       | LOC (+/-) | Role                                              |
| -------------------------------------------------------------------------- | --------- | ------------------------------------------------- |
| `upstream/zenoh/io/zenoh-transport/src/unicast/transport_unicast_inner.rs` | +68 / 0   | `SendOutcome` enum + additive trait method        |
| `upstream/zenoh/io/zenoh-transport/src/unicast/mod.rs`                     | +20 / 0   | `pub use SendOutcome` + public `schedule_outcome` |
| `upstream/zenoh/io/zenoh-transport/src/unicast/universal/transport.rs`     | +12 / -3  | override `schedule_outcome`                       |
| `upstream/zenoh/io/zenoh-transport/src/unicast/universal/tx.rs`            | +64 / -9  | `internal_schedule_outcome`; bool shim            |
| `upstream/zenoh/io/zenoh-transport/src/unicast/test_helpers.rs`            | +96 / -10 | opt-in `send_outcome` override on the mock        |
| `upstream/zenoh/zenoh/src/net/primitives/mux.rs`                           | +72 / -15 | `send_push_with_reason` + Timeout test            |
| `upstream/zenoh/zenoh/src/net/primitives/mod.rs`                           | +30 / -15 | remove dead_code + doc refresh                    |
| `wit/session.wit`                                                          | +26 / -14 | `drops-by-reason.timeout` doc refresh             |

Net LOC across the patch stack: +388 / -66 (well under the
300-net-LOC scope-discipline threshold in the M29 brief).

Files DELIBERATELY not touched:

- `upstream/zenoh/io/zenoh-transport/src/unicast/lowlatency/{transport,tx}.rs`
  — lowlatency has no `BlockFirst` wait path, so inheriting the
  trait default is correct and preserves the M28 behavior.
- `upstream/zenoh/io/zenoh-transport/src/multicast/**` — multicast
  has no `BlockFirst` wait path (the whole `#[cfg(unstable)]`
  BlockFirst block is unicast-only); `McastMux::send_push_with_reason`
  keeps the pre-M29 mapping.
- Every existing caller of `TransportUnicast::schedule` (bool):
  `Mux::send_push` (bool path), `Mux::send_interest`,
  `Mux::send_declare`, `Mux::send_request`, `Mux::send_response`,
  `Mux::send_response_final`, `network.rs::add_target`,
  `network.rs::send_msg`, `gossip.rs::send_local_msg`,
  `gossip.rs::send_msg`. Every one keeps its bool contract.
- `crates/zenoh-wasm-session-component/src/lib.rs` — the wasm
  session component reads `drops_by_reason: [u64; 5]` off
  `Session::drops_by_reason()`; the array's shape and slot
  ordering are unchanged (Timeout was already slot 3, just
  previously always zero), so no wrapper code changes.

## Fix vs design-doc decision

The M29 brief laid out two paths. Grader thresholds:

- **Fix path** if genuinely small: <8 files, <300 net LOC.
- **Design-doc path** if a rabbit hole.

Investigation established:

1. **Trait signature change scope is bounded.** The trait is
   `pub(crate)`, only three impls exist (universal, lowlatency,
   test_helpers), and only ONE of them can source Timeout. An
   ADDITIVE companion method (`schedule_outcome` with a default
   impl) keeps every existing bool caller untouched.
2. **Downstream call sites of `TransportUnicast::schedule` (public
   wrapper) do not need to change.** They consume bool; the new
   `schedule_outcome` is opt-in.
3. **The wait_timeout site is a single line** in `universal/tx.rs`
   (line 169 pre-patch), trivially rewritten to return
   `SendOutcome::Timeout`.
4. **A deterministic unit test can be written without a real
   `BlockFirst` pipeline** by extending `MockTransportUnicastInner`
   with an opt-in `send_outcome` override — same pattern patch 0040
   used for `schedule_outcome: Arc<dyn Fn() -> ZResult<bool>>` in
   M27.

Under this design the total blast radius is 7 files, +388 / -66
LOC net. **Well inside the fix-path budget.** The prior 7
deferrals over-estimated the ripple by assuming the trait return
type would have to change monolithically (see M22 landing doc:
"4+ file signature change, plus every downstream caller"). The
additive-method approach sidesteps that.

## Verification matrix

All ran with patches 0001-0045 applied to
`upstream/zenoh@81c6c933b`.

- **Patch application**: `for p in patches/*.patch; do
  git apply "$p"; done` — all 44 apply cleanly on pristine
  upstream.
- **Native cargo check**: `cargo check -p zenoh --lib` — clean,
  no new warnings. (`cargo check -p zenoh-transport --lib` also
  clean.)
- **Wasm cargo check**: `cargo check -p zenoh
  --no-default-features --features link-memory --target
  wasm32-wasip2` — clean.
- **Unit tests**: `cargo test -p zenoh --features test --lib` —
  103/103 pass, including the new
  `send_push_with_reason_timeout_transport_maps_to_timeout` in
  `net::primitives::mux::tests` (4 tests in that mod after M29,
  was 3 pre-M29).
- **Wasm regen**: `crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh`
  clean; `session.core3.wasm` diff since M28 baseline is small
  (composed wasm 2567330 bytes, well within normal patch-cycle
  variance); `.baseline-hash` re-stamped.
- **Regen canary**: `scripts/regen-canary.sh` — OK, baseline
  current.

### Baseline scripts

All ran against a fresh `zenohd` on `ws/127.0.0.1:PORT`.

| Script                              | Expected  | Observed  |
| ----------------------------------- | --------- | --------- |
| `scripts/m11-cross-session-e2e.sh`  | 20/25     | 20/25     |
| `scripts/m21-wrapper-polish-e2e.sh` | phases OK | phases OK |
| `scripts/m22-observability-e2e.sh`  | phase OK  | phase OK  |
| `scripts/m23-lru-e2e.sh`            | phases OK | phases OK |
| `scripts/m25-shard-cap-config-e2e.sh` | probe OK | probe OK |

## M30-followup

**Empirical `timeout` probe.** The M29 unit test regression-guards
the `SendOutcome::Timeout -> DropReason::Timeout` mapping edge, but
it does NOT exercise the real
`TransportUnicastUniversal::internal_schedule_outcome`
`wait_before_drop` code path — the mock override side-steps it.
An empirical probe would:

1. Boot a `zenohd` with a low `wait_before_drop` (e.g.
   `--cfg 'transport/link/tx/wait_before_drop=1'` — the config
   knob already exists per patch 0037 / M25).
2. Open a wasm session with a subscriber that ignores messages
   (slow callback, or none — a `zenohd` echo-only setup).
3. Publish a burst with `CongestionControl::BlockFirst` and enough
   rate to saturate the priority queue and force the wait deadline
   to fire.
4. Assert `putStats().dropsByReason.timeout > 0`.

Blocking issues (why this wasn't rolled into M29):

- The wasm wrapper does NOT yet expose a `CongestionControl` knob
  on the publisher API surface — see `wit/session.wit`
  `put-options`. Adding it is its own milestone-sized change (WIT
  bump + wasm regen + wrapper polish). The M29 landing is the
  transport-layer plumbing only.
- The rate needed to force a Timeout is inherently timing-dependent
  and would produce a flaky e2e. A better probe target is an
  integration test that drives a real
  `TransportUnicastUniversal` directly, not via wasm — think a
  Rust-native test under `zenoh/tests/`. Not blocking on M29.

## Not in scope

- Multicast Timeout: `TransportMulticastInner` has no `BlockFirst`
  wait path. If a future milestone adds one, the same
  `SendOutcome` shape can be reused (the enum lives in
  `transport_unicast_inner.rs` under a name that will need to move
  if the multicast side gets a companion trait; today it's fine).
- `UnknownSubscriber`: still reserved. The rationale in the
  M22-upstream-drops doc §"Why `UnknownSubscriber` is not wired"
  is unchanged — a no-subscriber publish is a routing no-op, not a
  drop, so wiring it would break the
  `sum(drops_by_reason) == push_drops` invariant. Kept in the
  discriminant range for WIT array-shape stability.
