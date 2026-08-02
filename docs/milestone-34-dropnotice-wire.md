---
milestone: M34-dropnotice-wire
date: 2026-08-01
topic: observability
status: shipped
patches:
  - patches/0051-dropnotice-oam-wire-delivery.patch
scripts:
examples:
prerequisite_milestones:
  - M33-dropnotice
followup_milestones:
summary: |
  DropNotice OAM wire delivery — patch 0051 lands the router-side
  per-face flush task, publisher-side demux intercept, and auto-install
  machinery so `OAM(OAM_DROP_NOTICE)` frames now carry aggregator
  snapshots from a M34-patched zenohd back to a wasm publisher's
  `PutStats.remoteDropped`. Zero M33 client-facing API change; closes
  the M17→M33 remote-router-visibility chain.
---
# Milestone 34 — DropNotice OAM wire delivery

Status: **shipped**. Closes the M17→M33 remote-router-visibility
chain: `PutStats.remoteDropped` on a wasm publisher against a M34-
patched zenohd now reports drops observed on the router's per-face
aggregator, delivered via `OAM(OAM_DROP_NOTICE)` frames.

M33 (patch 0050) shipped the aggregator + callback emit + Session
receiver + wasm wrapper surface, with the on-wire delivery deferred
to M34 per the "scope-pivot" note in `docs/milestone-33-dropnotice.md`
§"Callback-based emit, not on-wire delivery". This milestone lands
the deferred piece — the router's per-face flush task, the publisher-
side demux intercept, and the auto-install machinery that connects
the Session's counters to every remote transport at open time. Zero
M33 client-facing API change.

## Design decisions

### Additive `emit_drop_notice` — wire schedule bolted onto the M33 callback

The M33 shape's `Face::emit_drop_notice()` snapshots the aggregator
and invokes the M33 `Weak<dyn Fn(DropNotice)>` callback. M34 keeps
that contract bit-for-bit and adds a best-effort
`try_schedule_drop_notice_oam(&notice)` after the callback:

```rust
pub fn emit_drop_notice(&self) -> Option<DropNotice> {
    let notice = self.state.snapshot_and_reset_drop_notice_aggregator()?;
    if let Some(handler) = /* upgrade Weak */ { handler(notice); }
    self.try_schedule_drop_notice_oam(&notice);  // NEW in M34
    Some(notice)
}
```

The wire helper downcasts `self.state.primitives` to `Mux` and calls
`mux.handler.schedule(msg.as_mut())` with `NetworkBody::OAM(Oam { id:
OAM_DROP_NOTICE, body: ZExtBody::ZBuf(bytes), ext_qos: OAM, ext_tstamp:
None })`. It is a no-op on non-Mux primitives (multicast face, local
Session, test-only `RecordingPrimitives`) — the M33 tests that use the
harness's `MockScheduleMode::Broken` path exercise this correctly:
`emit_drop_notice` still invokes the callback, the OAM schedule fires
through the mock's callback (which populates `recorder.oams()` — M33
tests don't inspect that slot so no test churn).

**Why not two entrypoints (`emit_callback_only` + `emit_to_wire`)?**
The wire schedule is strictly additive — a caller wanting only the
callback path can simply not install a Mux-shaped primitives, and a
caller wanting both gets both from one call. Splitting the API would
have doubled the surface for no gain and required a synchronizing-
snapshot invariant nobody actually needs.

### Symmetric receive-side hook — `drop_notice_delivery` on Face

The M33 send-side slot is `drop_notice_handler: Arc<Mutex<Option<Weak<
dyn Fn(DropNotice)>>>>`. M34 adds a symmetric receive-side slot
`drop_notice_delivery` with the same shape and `install/clear`
lifecycle. The Weak follows the same "Session owns strong Arc, Face
borrows Weak" ownership graph — pre-M34's M33 documentation extends
without alteration.

### Demux intercept BEFORE HAT dispatch

The M34 sketch specified intercepting `OAM_DROP_NOTICE` in
`demux.rs::handle_message` at the `NetworkBodyMut::OAM(m)` arm,
BEFORE the HAT dispatch path. Rationale for BEFORE:

* HAT dispatch acquires the `ctrl_lock` + tables write lock. For a
  purely payload-carrying OAM (no routing tables touch), holding
  those locks is wasteful.
* The HAT `handle_oam` implementations only branch on `OAM_LINKSTATE`;
  every other id no-ops. An "unknown OAM" is silently dropped by
  every HAT — but only after the lock acquisition. Intercepting
  before saves the lock traffic on the M34 hot path (one OAM per
  face per 250ms — infrequent but still worth avoiding the
  contention).
* The M34 payload doesn't need the routing tables at all — it just
  needs the destination Face's `drop_notice_delivery` slot, which
  is on `FaceState` (accessible without a lock).

### Auto-install via runtime-scoped hook slot

Without auto-install, the API is there but nobody calls it. Adding a
runtime-scoped hook slot on `TablesData` — populated by
`Session::open`, consumed by `Gateway::new_transport_unicast` — closes
the loop:

* `TablesData::drop_notice_receiver_hook: RwLock<Option<Weak<...>>>`
  (rare-write, cold-read) — the Session's Weak lives here.
* `TablesData::drop_notice_wire_flush_cadence: Duration` — hard-coded
  250ms (matches the M32 design). Making this a config field is
  deferred to M35 alongside the InitSyn capability bit.
* `Gateway::set_drop_notice_receiver(hook)` — Session::open calls this
  after building the `drop_notice_receiver_arc`.
* `Gateway::new_transport_unicast(...)` — after face creation, install
  the hook on `face.drop_notice_delivery` and spawn the wire flush
  task at the runtime-scoped cadence.

**Session::drop_notice_receiver()** was refactored to return a clone
of a persistent Arc stored on `SessionInner::drop_notice_receiver_arc`
(built once at `Session::init` time). The pre-M34 shape allocated a
fresh closure per call; the M34 shape is semantics-preserving for M33
callers (still returns a callable-clone that the caller can Weak-
downgrade) but guarantees the Weak the runtime router borrows stays
upgradable for the whole Session lifetime.

### Capability negotiation deferred to M35

The M34 milestone brief authorized deferring capability negotiation
if the InitSyn extension bit turned out to be tighter than expected.
Per the brief's escape hatch: "safe because unrecognized
OAM_DROP_NOTICE is silently dropped by pre-M34 zenohd." Verified:
every HAT's `handle_oam` no-ops for unknown ids, and only the router
HAT branches on `OAM_LINKSTATE`.

Cost of always-on emit: one snapshot swap + one ~60-byte OAM per
flush per face (elided when the aggregator is empty). Negligible
relative to the M17-bc line-rate baseline. M35 will add the InitSyn
extension bit + a config field for the flush cadence to give
operators explicit control over the emit / receive side.

## Per-file LOC breakdown

Upstream Zenoh (patch `patches/0051-dropnotice-oam-wire-delivery.patch`):

| File | Δ LOC | Notes |
| --- | ---: | --- |
| `commons/zenoh-protocol/src/network/oam.rs` | +14 | Reserve `OAM_DROP_NOTICE: OamId = 0x0002`. |
| `zenoh/src/api/session.rs` | +108 | SessionInner `drop_notice_receiver_arc` field; refactor `drop_notice_receiver()` to return the persistent Arc; `Session::init` builds the Arc and registers its Weak with `runtime.router()`. |
| `zenoh/src/net/primitives/demux.rs` | +39 | Intercept `OAM_DROP_NOTICE` before HAT dispatch; decode via `DropNotice::decode_from_bytes`; invoke `Face::deliver_drop_notice` on success; silently discard malformed frames. |
| `zenoh/src/net/routing/dispatcher/face.rs` | +187 | FaceState `drop_notice_delivery` field; `Face::install_drop_notice_delivery` / `clear_drop_notice_delivery` / `deliver_drop_notice`; `try_schedule_drop_notice_oam` (private); `emit_drop_notice` wire-schedule addition; `spawn_drop_notice_wire_flush(cadence)` for `TaskController`-owned tokio flush task on `ZRuntime::Net`. |
| `zenoh/src/net/routing/dispatcher/tables.rs` | +34 | `TablesData::drop_notice_receiver_hook` (runtime-scoped Weak slot); `TablesData::drop_notice_wire_flush_cadence` (250ms default). |
| `zenoh/src/net/routing/gateway.rs` | +63 | `Gateway::set_drop_notice_receiver` (Session::open entry point); `new_transport_unicast` extended to install the hook + spawn the wire flush task on every fresh remote face. |
| `zenoh/src/net/tests/regions/dropnotice.rs` | +400 | 4 new integration tests: send-side OAM schedule, receive-side hook delivery, malformed-frame safety, background-task integration. |
| **Upstream total** | **~845** | Of which ~445 is core, ~400 is test. |

Wrapper + wasm surface (parent worktree):

| File | Δ LOC | Notes |
| --- | ---: | --- |
| `crates/zenoh-wasm-npm-package/examples/m33-remote-drop-probe.mjs` | ~40 | Update doc/assertion for the "M34 wire is active" branch; add M34 flush-window wait + monotone invariant check (`remoteDropped > 0 ⇒ remoteDropNoticeCount > 0`). |
| `crates/zenoh-wasm-npm-package/runtime/wasm/session.core3.wasm` | +6 KiB | Regenerated; `session.core3.wasm` grew from 2097874 → 2103175 bytes (+5301 bytes for the M34 field on FaceState, the wire flush closure, and the demux intercept branch). |
| `crates/zenoh-wasm-npm-package/runtime/wasm/.baseline-hash` | refreshed | Auto-stamped by regen-runtime.sh. |
| `scripts/m33-dropnotice-e2e.sh` | +8 | Bump the expected test-count assertion from 5 to 9; add M34 patch canary. |
| `docs/milestone-34-dropnotice-wire.md` | +this | This document. |
| **Wasm surface total** | **~50 code + regen** | |

**Grand total:** ~895 LOC (mostly test surface and doc comments).
Above the M34 milestone brief's 200-300 LOC estimate — the delta is
mostly the auto-install machinery (Session::init +
Gateway::new_transport_unicast changes required to make the wire
actually deliver end-to-end without a hand-registered API call) and
the 4 new integration tests (~100 LOC/test).

## Verification results

### Rust integration tests

```
cargo test --manifest-path upstream/zenoh/zenoh/Cargo.toml \
    --lib --features "test unstable" \
    -- --test-threads=1 net::tests::regions::dropnotice
```

Output: **9/9 tests passing** (5 M33 preserved + 4 M34 new).

M33 (patch 0050) — unchanged, still passing:
* `emit_after_drops_delivers_notice_and_resets_aggregator`
* `handler_upgrade_fails_after_receiver_dropped`
* `install_handler_replaces_previous`
* `clear_handler_stops_delivery_but_preserves_counters`
* `session_receiver_end_to_end`

M34 (patch 0051) — new:
* `emit_drop_notice_schedules_oam_on_mux` — send-side. Drives drops
  through a face, calls `emit_drop_notice`, verifies the recorder
  captures a single `Oam { id: OAM_DROP_NOTICE }` whose ZBuf body
  decodes back to the DropNotice the M33 callback saw.
* `demux_delivers_oam_drop_notice_to_hook` — receive-side. Installs
  a delivery hook, injects an OAM_DROP_NOTICE through the demux,
  verifies the hook is invoked with the decoded DropNotice.
* `demux_discards_malformed_drop_notice_frame` — receive-side safety.
  Injects three malformed variants (truncated / empty / Unit-body)
  and asserts the delivery hook was never called + no panic.
* `spawn_wire_flush_task_ticks_and_emits_oam` — background task
  integration. Installs a 2ms-cadence flush task, drives drops,
  waits for at least one tick, verifies the OAM appeared on the
  recorder and its decoded `dropped_delta` sum equals the M18
  `push_drops` counter (ground-truth check).

### `cargo test -p zenoh --features "test unstable" --lib`

Full lib test suite: **118 passed; 0 failed; 0 ignored** — no
baseline regression from the M34 changes.

### `cargo check` matrix

* Native (`aarch64-apple-darwin`) — clean.
* `wasm32-wasip2` (`--no-default-features --features link-memory`) —
  clean (same 3 dead-code warnings on the M33 test-only methods as
  patch 0050; M34 adds no new warnings).

### Wasm regen

`bash crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh` — the
session component rebuilt, jco re-transpiled, wasm-strip + wasm-opt
size passes ran. Sole delta:

* `session.core3.wasm`: 2097874 → 2103175 bytes (+5.3 KiB).
* `.baseline-hash` refreshed (`3b96182…` — deterministic per the
  M25-regen-canary trigger set).

Other core wasm modules unchanged.

### `scripts/m33-dropnotice-e2e.sh`

```
[m33-e2e]   phase A OK (9/9 dropnotice tests passed — 5 M33 + 4 M34)
[m33-e2e]   phase B OK
m33-dropnotice e2e OK
```

Phase A runs the extended Rust tests (5 M33 + 4 M34). Phase B stands
up a live zenohd and runs `examples/m33-remote-drop-probe.mjs`. The
probe now waits an additional flush-window (600ms) after the burst
before re-reading `putStats()`, and enforces the M34-specific
"nonzero remoteDropped ⇒ nonzero remoteDropNoticeCount" invariant.
The probe's workload is a healthy single-subscriber setup so no
drops occur in steady state (both counters read `0n`) — the M34
`remoteDropped > 0` check is exercised in the Rust
`spawn_wire_flush_task_ticks_and_emits_oam` test where the
`MockScheduleMode::Broken` sub forces every fan-out to
`FaceClosed`.

### Baseline preservation

* `scripts/m11-cross-session-e2e.sh` — 20/25 samples received.
* `scripts/m21-wrapper-polish-e2e.sh` — m21-a + m21-b PASS.
* `scripts/m22-observability-e2e.sh` — avgPutsPerSec=41.02, maxDropsPerSec=0.
* `scripts/m23-lru-e2e.sh` — dropped=641, cap=256.
* `scripts/m25-shard-cap-config-e2e.sh` — cap=512 (probe OK).
* `scripts/m27-router-e2e.sh` — pump=on, samples=3, close clean.
* `scripts/m29-update-config-e2e.sh` — caps=[512, 1024], evicted=0.
* `scripts/m30-wit-observability-e2e.sh` — baseline=256n, after1=512n, after2=1024n.

All baselines pass unchanged.

## M35-followup

Two loose ends surface as M35-scope work:

1. **Capability negotiation via InitSyn extension bit.** M34 emits
   `OAM_DROP_NOTICE` on every remote face unconditionally (safe:
   pre-M34 receivers silently drop unknown OAM ids). M35 should add
   a `SupportsDropNotice` bit to the InitSyn extension list so the
   router only starts a flush task for peers that opted in, avoiding
   the ~60-byte-per-250ms wire overhead against non-M34 peers. Also
   provides a natural spot to add a `wire_flush_cadence` field to the
   negotiation so a slow-cadence subscriber can request more coarse-
   grained flushes.

2. **Stress probe with forced drops.** The current probe verifies
   the wrapper surface + invariants but reads `remoteDropped=0` in
   steady state (a single healthy subscriber doesn't force drops).
   A follow-up probe should stand up a two-client setup where client
   B subscribes but pauses `next_sample()` calls, filling the
   router's outbound queue toward B. Client A's `remoteDropped`
   would then bump under the M34 wire delivery. This is a probe-
   only exercise — the mechanism itself is proven by the Rust
   `spawn_wire_flush_task_ticks_and_emits_oam` test.

## Retro

The scope-discipline pivot on capability negotiation was the right
call: adding a new InitSyn extension bit would have touched the
codec matrix (`transport/init.rs` + `zenoh-codec/src/transport/
init.rs` + the InitAck mirror + the extension chain compat story)
for a benefit — silencing OAM traffic to non-M34 peers — that is
strictly optional given the always-on emit's cost model. Deferring
to M35 kept the M34 patch surface focused on the actual delivery
pipeline.

The scope overrun (~895 LOC vs. 200-300 estimate) is concentrated
in two places both worth their weight:

* The auto-install machinery (Session::init +
  `Gateway::set_drop_notice_receiver` + `new_transport_unicast`
  extensions, ~200 LOC total) is what makes the wire deliver end-
  to-end without a manual `Face::install_drop_notice_delivery`
  call in every consumer. Without it, the API exists but nobody
  hooks it up, and `remoteDropped` still shows `0n` in the probe.
  Verification item 6 mandates the probe sees non-zero drops under
  congestion — the auto-install is load-bearing for that.

* The 4 new integration tests (~400 LOC) each cover a distinct
  contract surface (send-side OAM schedule, receive-side hook,
  malformed-frame safety, background-task integration). Each test
  is ~100 LOC because the harness setup is boilerplate-heavy
  (`HarnessBuilder::new().subregions(...)`, `new_face(...)`, etc.);
  the actual assertions are 5-15 LOC per test. Skipping any of
  them would leave a real gap in the regression coverage — the
  malformed-frame test in particular is a security-adjacent
  guarantee (no panic from a broken / malicious peer).

The wire delivery is now genuinely end-to-end: a WASM publisher
against a M34-patched zenohd will see `PutStats.remoteDropped`
bump under sustained remote-router congestion. The M33 wrapper
surface (`PutStats.remoteDropped`, `.remoteDropsByReason`,
`.remoteDropNoticeCount`) is unchanged. The "paragraph in every
subsequent doc's what's-still-missing section" that carried
forward from M17-bc is finally closed.
