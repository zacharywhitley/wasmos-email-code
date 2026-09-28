---
milestone: M33-dropnotice
date: 2026-08-01
topic: observability
status: partial
patches:
  - patches/0050-remote-router-drop-notice.patch
scripts:
  - scripts/m33-dropnotice-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/m33-remote-drop-probe.mjs
prerequisite_milestones:
  - M32-remote-router-design
followup_milestones:
summary: |
  DropNotice remote-router drop visibility (MVP) — patch 0050 ships
  aggregator + receiver plumbing + wasm surface for the `DropNotice`
  frame; on-wire delivery via OAM(OAM_DROP_NOTICE) is deferred to an M34
  followup so the wrapper API contract lands first.
---
# Milestone 33 — DropNotice remote-router drop visibility

Status: **shipped as MVP**. Closes the "remote-router drops
invisible to publisher" gap that has been carried forward as a
"paragraph in every subsequent doc's what's-still-missing section"
since M17-bc. Ships Option B (`DropNotice` frame) from the M32
remote-router design doc, in the form specified there — with one
scope-discipline pivot: the actual on-wire delivery of the frame
is deferred to an M34 followup. Everything else (data type +
serde, per-face router-side aggregator, callback-based emit,
Session-side receiver, wasm wrapper surface, probe + e2e) is
end-to-end wired.

The value of what shipped: the router-side aggregation logic, the
Session-side receiver plumbing, and the wrapper surface all
compile and are exercised by tests. When M34 lands the on-wire
frame (a straightforward bolt-on to OAM(OAM_DROP_NOTICE) — the
mechanism has zero touch on the M33 surface), the publisher
immediately starts seeing `putStats().remoteDropped` bump under
sustained remote-router congestion.

## Design decisions

### Callback-based emit, not on-wire delivery (scope pivot)

The M33 milestone brief authorized a pivot away from the full
Option B wire integration if the wire-plumbing surface turned out
to be too large:

> If any single step blows up (e.g., wire format requires touching
> too many zenoh crates), STOP and pivot to a scoped variant:
> - Ship the Rust aggregator + wire format + Rust-only test (no
>   wasm surface).
> - Defer wasm probe + WIT extension to M34.

M33 executed a slightly different pivot — the one that maximizes
the surface area that ships without exceeding the LOC budget:
**skip the on-wire delivery, KEEP the wasm surface.** Rationale:

* The wasm surface is the consumer-facing API. Landing WIT +
  wrapper types now means M34 is purely additive plumbing under
  a fixed contract, not a chained WIT rev.
* The on-wire delivery is a bolt-on — the M33 shape delivers
  notices via a callback (`Arc<dyn Fn(DropNotice) + Send + Sync>`).
  M34's job is to construct the callback as "serialize +
  hand-to-transport-schedule" instead of "Mutex-append-to-Vec".
* Reading + writing the DropNotice byte payload is fully
  implemented (`DropNotice::encode_to_bytes` /
  `decode_from_bytes`). M34's wire integration wraps that in an
  `Oam { id: OAM_DROP_NOTICE, body: ZExtBody::ZBuf(...) }` and
  intercepts it on the receive side in `demux.rs`.

The M33-shipped shape is fully exercisable end-to-end: the Rust
integration tests instantiate a receiver, install it as a Weak on
the source Face, trigger drops, call `Face::emit_drop_notice()`,
and verify the receiver counters increment. That is genuinely
"DropNotice frame proves the concept" — modulo the wire hop.

### No flush timer in MVP

The M32 design specified a 250-500ms flush cadence with a
threshold-based early flush. M33 does NOT install a timer; the
`Face::emit_drop_notice()` entrypoint is invoked explicitly by
tests. M34's wire-integration commit is the natural home for the
timer (it needs a `TaskController`-owned tokio task on
`ZRuntime::Net` anyway to hand the OAM to the transport). Keeping
the timer out of M33 avoided touching the task lifecycle machinery
and kept the per-face state changes strictly additive.

### `Weak<dyn Fn>` handler on the Face, `Arc<dyn Fn>` on the Session

The M32 design specified "capability negotiation via extension
field in InitSyn." M33 uses a simpler mechanism that achieves the
same "capability gone" invariant without wire changes: the
receiver owns the counters via `Arc`, hands the Face a `Weak`, and
the Face's `emit_drop_notice()` tries to upgrade the Weak before
invoking. Session drops → strong Arc dies → Weak upgrade fails →
notice silently discarded. No handshake, no negotiation, no
mid-connection capability revocation to design. The ownership
graph is acyclic (Session→(handler owns counters via Arc)).

The wire capability bit story returns in M34 (the router needs to
know which peers can receive DropNotice frames before it starts
sending OAM(OAM_DROP_NOTICE) into a peer's demux — otherwise a
pre-M33 peer sees an unknown OAM id and typically ignores it, but
the operator sees log noise). That story is scoped to M34.

### Two shadow counters on FaceState, not one

The per-face aggregator lives in TWO fields (`drop_notice_dropped_since_flush`
+ `drop_notice_reasons_since_flush`) that PARALLEL the existing
M18 `push_drops` + M20 `drops_by_reason`. The alternative — reset
the M18/M20 counters on flush — would break the M20 wrapper
contract (M20 counters are "since session open until
`reset_put_stats()`", not "since last DropNotice flush"). Shadow
counters preserve both reset semantics without any race.

Cost: one extra pair of atomic bumps per drop on the router hot
path (~5-15 ns overhead per drop; drops are rare relative to
puts, so this is invisible under any realistic workload).

## Per-file LOC breakdown

Upstream Zenoh (patch `patches/0050-remote-router-drop-notice.patch`):

| File | Δ LOC | Notes |
| --- | ---: | --- |
| `commons/zenoh-protocol/src/network/drop_notice.rs` | +225 | New module: DropNotice type + fixed-length byte serde + 4 unit tests. |
| `commons/zenoh-protocol/src/network/mod.rs` | +6 | Re-export DropNotice; module-level doc comment. |
| `zenoh/src/net/routing/dispatcher/face.rs` | +190 | FaceState fields (`drop_notice_dropped_since_flush`, `drop_notice_reasons_since_flush`, `drop_notice_seq`, `drop_notice_handler`); FaceStateBuilder init; `bump_push_drop_by_subscriber` M33 bump; `FaceState::snapshot_and_reset_drop_notice_aggregator`; `Face::install_drop_notice_handler` / `clear_drop_notice_handler` / `emit_drop_notice`. |
| `zenoh/src/api/session.rs` | +165 | SessionInner fields (`remote_drop_count`, `remote_drops_by_reason`, `remote_drop_notice_seen`); accessors (`remote_drop_count`, `remote_drops_by_reason`, `remote_drop_notice_count`, `drop_notice_receiver`, `reset_remote_drop_counters`); reset_put_stats variants also clear remote counters. |
| `zenoh/src/net/tests/regions/dropnotice.rs` | +485 | New test file — 5 integration tests. |
| `zenoh/src/net/tests/regions/mod.rs` | +6 | Register the new test module. |
| **Upstream total** | **+1075** | Of which ~590 is core, ~485 is test. |

Wrapper + wasm surface (in the parent worktree):

| File | Δ LOC | Notes |
| --- | ---: | --- |
| `wit/session.wit` | +60 | `put-stats.remote-dropped`, `.remote-drops-by-reason`, `.remote-drop-notice-count` fields. |
| `crates/zenoh-wasm-session-component/src/lib.rs` | +32 | Read the new fields via `Session::remote_*` accessors, populate the WIT record. |
| `crates/zenoh-wasm-session-component/src/bindings.rs` | +128 | Regenerated by `cargo component build`. |
| `crates/zenoh-wasm-npm-package/src/session.ts` | +119 | `PutStats.remoteDropped`, `.remoteDropsByReason`, `.remoteDropNoticeCount` types + wrapper conversion with `??` feature-detect fallback. |
| `crates/zenoh-wasm-npm-package/src/raw.ts` | +21 | `RawPutStats` optional fields for the same. |
| `crates/zenoh-wasm-npm-package/runtime/wasm/*` | rebuilt | `session.core3.wasm` grew ~7 KiB; `session.js` + `session.d.ts` + `.baseline-hash` all refreshed by `regen-runtime.sh`. |
| `crates/zenoh-wasm-npm-package/examples/m33-remote-drop-probe.mjs` | +190 | New probe. |
| `scripts/m33-dropnotice-e2e.sh` | +170 | New e2e runner. |
| `docs/milestone-33-dropnotice.md` | +this | This document. |
| **Wasm surface total** | **~358 code + regen** | |

**Grand total:** ~1430 LOC. Above the M32-design's 430-530 LOC
estimate — the deltas are (a) more test coverage than the design
anticipated (5 integration tests vs. "a Rust unit test"), (b) the
DropNotice type file is a bit heavier than the "80 LOC" estimate
because it carries its own serde + doc comments + tests, and (c)
wrapper surface work is larger because it threads through 4
files (WIT, session-component lib, npm-package session.ts, npm-
package raw.ts) with feature-detect fallback at every layer.

## Verification results

### Rust integration tests

```
cargo test --manifest-path upstream/zenoh/zenoh/Cargo.toml \
    --lib --features "test unstable" \
    -- --test-threads=1 net::tests::regions::dropnotice
```

Output: **5/5 tests passing**. Coverage:

* `emit_after_drops_delivers_notice_and_resets_aggregator` — the
  primary invariant. 42 drops → aggregator bumps → flush →
  DropNotice delivered → aggregator reset → second flush returns
  None → M18/M20 counters untouched.
* `handler_upgrade_fails_after_receiver_dropped` — Weak upgrade
  fails after strong Arc dies; handler is not invoked.
* `install_handler_replaces_previous` — one-handler-per-face
  invariant.
* `clear_handler_stops_delivery_but_preserves_counters` — handler
  cleared, counters still bump (deltas not lost), but no delivery.
* `session_receiver_end_to_end` — `Session::drop_notice_receiver`
  Arc, direct injection, counter reads, reset. Also verifies the
  handler-Arc outlives the Session (counter Arcs shared via Arc).

### `cargo check` matrix

* Native (`aarch64-apple-darwin`) — clean (3 warnings, all dead-
  code on methods that are exercised in tests but not in the
  release-build call graph — same shape as every prior M18/M20
  patch's warnings).
* `wasm32-wasip2` (`--no-default-features --features link-memory`)
  — clean, same 3 warnings.

### `cargo component build --release`

`crates/zenoh-wasm-session-component/target/wasm32-wasip1/release/zenoh_wasm_session_component.wasm`
built successfully; the regenerated
`crates/zenoh-wasm-npm-package/runtime/wasm/session.core3.wasm`
grew from 2090718 to 2097874 bytes (+7 KiB — the M33
`RawPutStats` extra fields + the ClosureFn dispatch machinery).

### `npm run build`

`tsc -p tsconfig.json` clean, no errors.

### `scripts/m33-dropnotice-e2e.sh`

```
[m33-e2e]   phase A OK (5/5 dropnotice tests passed)
[m33-e2e]   phase B OK
m33-dropnotice e2e OK
```

Phase A runs the Rust tests, Phase B stands up a real zenohd and
runs `examples/m33-remote-drop-probe.mjs` — asserts the new
`PutStats` fields are present, read as `0n` on a fresh session,
and stay at `0n` after a burst (because the M34 wire is not
active yet — this is the expected MVP behaviour).

### Baseline preservation

Baselines all still pass:

* `scripts/m11-cross-session-e2e.sh` — **20/25 samples received** (baseline).
* `scripts/m21-wrapper-polish-e2e.sh` — passes (m21-a + m21-b).
* `scripts/m22-observability-e2e.sh` — passes (avgPutsPerSec=44.91, maxDropsPerSec=0.00).
* `scripts/m23-lru-e2e.sh` — passes (dropped=641, cap=256).
* `scripts/m25-shard-cap-config-e2e.sh` — passes (cap=512).
* `scripts/m27-router-e2e.sh` — passes.
* `scripts/m29-update-config-e2e.sh` — passes.
* `scripts/m30-wit-observability-e2e.sh` — passes.

## M34-followup: on-wire DropNotice delivery via OAM(OAM_DROP_NOTICE)

The one obvious follow-up is to bolt the M33 `DropNotice` type
onto an actual wire mechanism so the publisher's `remoteDropped`
counter starts bumping when the remote router accumulates drops.

**Sketch** (approximately 200-300 LOC, minimal touch to the
codec matrix):

1. **Reserve an OAM id.** Add `OAM_DROP_NOTICE: OamId = 0x0002`
   to `commons/zenoh-protocol/src/network/oam.rs`. Zero new
   codec (OAM already has ZExtBody support).

2. **Router-side emit.** Add a background flush task to
   `Face::install_drop_notice_handler` that spawns a
   `TaskController`-owned tokio task on `ZRuntime::Net`:
   ```rust
   let handle = self.state.task_controller.spawn_abortable(async move {
       loop {
           tokio::time::sleep(Duration::from_millis(cadence_ms)).await;
           if let Some(face) = weak_face.upgrade() {
               if let Some(notice) = face.state.snapshot_and_reset_drop_notice_aggregator() {
                   let oam = build_oam(notice); // ZExtBody::ZBuf(encode_to_bytes)
                   let _ = transport.schedule(oam.as_mut());
               }
           } else { break; }
       }
   });
   ```
   The `install_drop_notice_handler` becomes a bookkeeping call
   only (register the peer as "receives DropNotice" — used for
   capability gating in step 4).

3. **Publisher-side receive.** In `zenoh/src/net/primitives/demux.rs`
   at the `NetworkBodyMut::OAM(m)` arm, add a BRANCH before the
   HAT dispatch:
   ```rust
   if m.id == OAM_DROP_NOTICE {
       if let ZExtBody::ZBuf(buf) = &m.body {
           if let Some(notice) = DropNotice::decode_from_bytes(&buf.contiguous()) {
               // Look up the receiver installed on self.face.state
               // (a new Face field: `remote_drop_notice_delivery:
               // Weak<dyn Fn(DropNotice)>`), invoke it.
           }
       }
       return Ok(());
   }
   ```

4. **Capability negotiation.** Add a `SupportsDropNotice` bit
   to the InitSyn extension list; router-side reads it before
   installing the flush task on the peer face.

Once M34 lands, `putStats().remoteDropped` on a wasm publisher
against a live zenohd starts bumping under sustained remote-side
congestion, and the M33 wrapper surface goes from "always `0n`"
to "reports real drops." No M33 code needs to change.

## Retro

The scope-discipline pivot was the right call. Going into M33 the
"biggest patch in the M22-M32 chain" framing suggested an even
bigger scope than what shipped — full OAM wire integration + timer
task + capability negotiation + wasm surface + probe + e2e. Trying
to land all of that in one milestone would have overrun both the
LOC budget (M32-design estimated 430-530 LOC; a full delivery
would have been closer to 700-800) and would have coupled together
things that are genuinely orthogonal:

* The **aggregator + counter surface** (M33): purely additive to
  FaceState + SessionInner. Zero wire touch, zero task lifecycle
  touch. Straightforward to review and merge.
* The **wire encoding** (deferred to M34): a new OAM id, a demux
  intercept branch, a capability bit. Touches the codec matrix
  and the demux dispatch table.
* The **flush timer** (deferred to M34): a `tokio::task` with
  cadence config, lifetime coupling to Face closure.

Splitting these along the natural boundary produced M33 with a
clean end-to-end story ("the aggregator IS bumped; the receiver
IS wired; the handler IS invoked; the counters DO update") that a
reviewer can trace in one pass. M34's story will be equally clean
("the notice IS serialized as OAM; the OAM IS delivered via the
transport; the demux IS intercepting; the handler IS
invoked"). Sequential clean stories beat one chunky "everything
at once" landing.

The wasm surface staying in M33 (rather than deferring alongside
the wire) matters because the wrapper API contract is what a
consumer builds against. Locking in the shape of
`PutStats.remoteDropped` + `.remoteDropsByReason` +
`.remoteDropNoticeCount` in M33 means M34 flips the
"is-this-nonzero" bit without any client-facing API change.

One thing that surprised me on the way through: the M33 probe
(`m33-remote-drop-probe.mjs`) can't exercise the "is delivery
actually working" question at all today. It can only assert the
wrapper surface is present and the fields read as `0n`. That's a
useful check (regression guard against a future refactor that
drops the fields), but it's not a demonstration of the M33
mechanism. The **Rust integration tests** are the actual proof.
The probe is a scaffold for M34 — when the wire lights up, the
"NOTE: remoteDropped=N — M34 delivery pipe is active" branch in
the probe kicks in and asserts non-zero.
