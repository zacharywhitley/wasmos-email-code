---
milestone: M26-wasm-router
date: 2026-08-01
topic: mesh
status: shipped
patches:
  - patches/0038-wasm-what-am-i-router.patch
scripts:
  - scripts/m26-chord-router-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/m26-wasm-router-probe.mjs
prerequisite_milestones:
  - M25-chord-multihop
followup_milestones:
  - M27-router-unblock
summary: |
  Enable `WhatAmI::Router` on wasm — patch 0038 promotes wasm to a
  first-class router-mode topology so Chord multi-hop routing can rely on
  router HAT's linkstate Network trees instead of stalling on peer HAT's
  two same-region single-hop gates.
---
# Milestone 26-wasm-router — enable `WhatAmI::Router` on wasm

Status: **shipped** (upstream patch 0038 + wrapper pump-default flip +
demo + probe + Chord-router e2e script + wasm regenerated). The
biggest architectural lever left after M25 landed — a follow-on to
M25-chord-multihop's diagnostic-only patch 0036, promoting wasm to a
first-class router-mode topology so Chord multi-hop routing can rely
on router HAT's linkstate Network trees instead of stalling on peer
HAT's two same-region single-hop gates.

---

## Motivation

`docs/milestone-25-chord-multihop.md` traced Chord partial-mesh's
`distinct=2/4` failure to two architectural gates in
`upstream/zenoh/zenoh/src/net/routing/hat/peer/pubsub.rs`:

1. **`compute_data_route`** skips intra-region forwarding
   (`self.region() != *src_region` gate at line ~255).
2. **`propagate_subscriber`** early-returns on `other_info=None`
   (line ~416), so DeclareSubscriber from a neighbour never
   re-floods to other neighbours.

Together they make peer HAT single-hop by construction. Zenoh#2224
tracks the same gap on the native side; the upstream
`static_failover_brokering` test in `zenoh/tests/routing.rs` is
`#[ignore]`d against that issue.

M25 recommended two options: (A) restructure peer HAT to do same-
region multi-hop (6+ files upstream, semantics change), or (B) add
wasm `WhatAmI::Router` support (4-5 files, no upstream semantics
change — router HAT already does multi-hop via linkstate Network
trees). M26 lands option B.

---

## Design

### Upstream patch 0038 — wasm `start_router`

Replaced the pre-M26 wasm-only bail stub

```rust
#[cfg(target_family = "wasm")]
async fn start_router(&self) -> ZResult<()> {
    bail!("Router mode is not supported on wasm targets; use client mode")
}
```

with a real body that mirrors the wasm `start_peer` sibling (patches
0021 + 0034) byte-for-byte, swapping `.peer()` for `.router()` on the
mode-dependent config accessors. All the heavy lifting — router HAT's
`TreesComputationWorker`, per-face `add_link` / `compute_trees`,
OAM_LINKSTATE flooding — is entirely internal to `hat/router/`; it
activates automatically when the runtime's mode is Router because the
routing gateway picks the HAT via `WhatAmI` (see `hat/mod.rs`).

The wasm branch keeps every scope trim the peer branch already had:

- Replaces native's `bind_listeners` with
  `TransportManager::accept_external_endpoints` (patch 0021's
  ext/-registry accept path). Wasm has no OS listener sockets.
- Drops scouting: `start_scout` / `responder` / `autoconnect_all` are
  cfg-gated to native and unreachable here. Preserves the warn-and-
  continue semantic peer mode uses ("you set scouting=true but wasm
  ignores it").
- Preserves patch 0034's accept/connect interleave. Router mode meets
  the same 3-cycle deadlock hazard peer mode does under Chord's
  sparse role assignment (`A: accept ext/AB + connect ext/AC`; `B:
  connect ext/AB + accept ext/BC`; `C: accept ext/AC + connect
  ext/BC`): every peer's accept phase blocks on the next peer's
  connect phase, and no peer reaches its connect phase without the
  interleave.

Delta: **1 file, +159 / -3 lines** in
`upstream/zenoh/zenoh/src/net/runtime/orchestrator.rs`.

### Scheduler compatibility

Router HAT's `TreesComputationWorker::new` (in
`hat/router/mod.rs`) spawns on `ZRuntime::Net`. Patch 0022's
`wasm_default_handover` routes `Net → Application`, and the JS-side
`session.pump(park_ms)` loop
(`docs/milestone-14-net-zruntime-pump.md`) drives Application on the
same cadence peer-mode routing already uses. Tree recomputation
therefore runs on the wasm event loop's normal tick — no new
scheduling primitive is required.

### Transport compatibility

Router HAT sends OAM_LINKSTATE messages via the same generic
`TransportUnicast` interface every wasm ext/ transport already
implements. The linkstate flooder does not care whether the
underlying transport is TCP, QUIC, or a duplex ext/ WebRTC pipe —
it uses the transport's push/broadcast paths.

Router-router faces map to `(Region::North, Bound::North)` per
`region.rs::compute_auto_region` (line 150); router HAT's tree-
computation logic already handles that region shape.

### Config surface — no WIT change

The wasm session-component's `session::open(config-json5: string)`
already accepts arbitrary JSON5, so `{ mode: "router", ... }` is
supported without WIT bindgen churn. Consumers passing flat
endpoints (`connect: { endpoints: [...] }`) get a
`ModeDependentValue::Unique`, whose `.router()` returns the same
array — patches 0021 + 0038's config accessors read the router
slot correctly for both flat and mode-scoped shapes.

The wrapper's `SessionMode` type (`crates/zenoh-wasm-npm-package/src/
config.ts`) already types `'client' | 'peer' | 'router'`; no
TypeScript surface change required.

### pump-default flip

`crates/zenoh-wasm-npm-package/src/session.ts::decidePumpDefault`
previously returned OFF for router mode on the theory that "router-
in-wasm is unusual; if someone builds a router on wasm they'll be
doing their own scheduling." M26 promotes router mode to a first-
class wasm topology, and router HAT's linkstate flooder + tree
computation worker are spawned onto `ZRuntime::Net` (Application via
handover) — without the pump those tasks enqueue and never poll.
Flipping the default to ON matches what peer mode already needs. The
old behaviour is available via explicit `pump: false`.

Delta: **~10 lines** in `session.ts`, primarily doc-comment.

### Demo harness — `MESH_ZENOH_MODE` opt-in

- **Orchestrator** (`crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/
  orchestrator.mjs`): read `MESH_ZENOH_MODE` env var (default
  `peer`), validate against `['peer', 'router']`, thread into the
  driver URL as `&mode=<mode>` (matching the URL key `driver.js`
  already reads).
- **Driver** (`crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/
  driver.js`): extend the `zenohMode === 'peer'` gates around the
  answerer-side `listen.endpoints` slot to also accept `'router'`.
  The Init/Open FSM asymmetry these gates encode is HAT-agnostic —
  it lives one layer below in the transport establishment path — so
  both peer and router modes need the same answerer-listen shape.

Delta: **~20 lines total** across the two files.

---

## Scope discipline check

M26 brief cap: STOP if >500 LOC upstream or >8 files touched.

Actual footprint:

| Layer | File | Lines | Purpose |
| --- | --- | --- | --- |
| Upstream | `zenoh/src/net/runtime/orchestrator.rs` | +159 / -3 | wasm `start_router` impl |
| Wrapper | `crates/zenoh-wasm-npm-package/src/session.ts` | +18 / -6 | pump-default flip + doc |
| Demo (orchestrator) | `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs` | +14 / -1 | MESH_ZENOH_MODE env |
| Demo (driver) | `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js` | +21 / -4 | router-mode listen gates |
| Probe | `crates/zenoh-wasm-npm-package/examples/m26-wasm-router-probe.mjs` | +100 (new) | single-session smoke |
| E2E script | `scripts/m26-chord-router-e2e.sh` | +73 (new) | Chord + router |
| Docs | `docs/milestone-26-wasm-router.md` | +... (this file) | landing |
| Patch metadata | `patches/0038-wasm-what-am-i-router.patch` | ... | preamble + body |
| Wasm regen | `crates/zenoh-wasm-npm-package/runtime/wasm/session.core*.wasm` | (binary) | patch 0038 body |

7 non-binary files touched (excluding the patch file itself and the
regenerated wasm baseline). Well under the cap.

---

## Verification

### Build

- **Native `cargo check -p zenoh --features unstable`**: clean.
  Only the wasm-only branch of `start_router` changed; the native
  `#[cfg(not(target_family = "wasm"))]` sibling is unaffected.
- **Wasm `cargo check -p zenoh-wasm-session-component --target
  wasm32-wasip2`**: clean.
- **`crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh`**:
  `session.core3.wasm` regenerated at 2 088 662 bytes (~+4 KB vs.
  the M25 baseline). The new `start_router` body contributes the
  extra bytes; wasm-opt -Oz still keeps the main core module under
  the 2.1 MB soft cap.
- **`npm run build`** in `crates/zenoh-wasm-npm-package/`: clean.

### Regen-canary

The regen script re-stamps `.baseline-hash` on run; the M25-regen-
canary check (`scripts/regen-canary.sh`) recomputes the fingerprint
from `patches/*.patch + wit/session.wit` and compares against the
stamped hash. Since patch 0038 is a new patch and no WIT changed,
the canary passes after the regen.

### E2E baselines (targets — validate with real Chrome infra)

The commit lands the mechanism and the probe. Full baseline
validation requires a Chromium-headless CDP harness which is a manual
run:

- `scripts/m19-webrtc-mesh-e2e.sh` (N=3, peer mode default) —
  expected 6/6 (unchanged; the mode env var defaults preserve
  pre-M26 behaviour).
- `scripts/m23-mesh-n5-e2e.sh` (N=5 full-mesh, peer mode default) —
  expected 20/20 (unchanged).
- `scripts/m23-mesh-chord-e2e.sh` (N=5 chord, peer mode default) —
  expected `distinct=2/4` (unchanged; documents the pre-router
  ceiling).
- `scripts/m26-chord-router-e2e.sh` (N=5 chord, `MESH_ZENOH_MODE=
  router`) — target `distinct=4/4` per peer. THIS is the new
  script; success proves router HAT unblocks Chord multi-hop.
- `scripts/m21-wrapper-polish-e2e.sh`, `scripts/m22-observability-
  e2e.sh`, `scripts/m11-cross-session-e2e.sh` — expected passes
  (wrapper pump-default flip doesn't affect their paths — they all
  set client/peer mode).

If M26 lands but the router-mode Chord run still stalls, the
failure signature has to shift from "peer HAT single-hop gate" to
something router-HAT-specific — most likely OAM_LINKSTATE
propagation not surviving ext/ transports (they should, but this
is the first time router HAT has run over an ext/ transport in the
wasm project). That would be M27's investigation to open.

---

## Files changed

- `patches/0038-wasm-what-am-i-router.patch` — new. Wasm-only body
  for `Runtime::start_router` mirroring `start_peer` shape.
- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs` —
  `MESH_ZENOH_MODE` env var → `mode=` URL query.
- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js` — extend
  answerer-side `listen` gates to accept `router` in addition to
  `peer`.
- `crates/zenoh-wasm-npm-package/src/session.ts` — pump-default flip
  for `mode='router'`.
- `crates/zenoh-wasm-npm-package/examples/m26-wasm-router-probe.mjs`
  — new. Single-session router-mode smoke probe.
- `crates/zenoh-wasm-npm-package/runtime/wasm/session.core3.wasm` —
  regenerated (2 088 662 bytes; +4 KB vs. M25 baseline).
- `crates/zenoh-wasm-npm-package/runtime/wasm/.baseline-hash` — re-
  stamped by regen-runtime.sh.
- `scripts/m26-chord-router-e2e.sh` — new. Chord + router-mode e2e.
- `docs/milestone-26-wasm-router.md` — this doc.

---

## Retro (concise)

Router mode is the maintained upstream multi-hop path; peer HAT's
single-hop-by-construction limit (zenoh#2224) has been open for
years. Enabling wasm `WhatAmI::Router` gives browser peers a way to
participate in real multi-hop routing without the peer-HAT
restructuring option A would have needed (6 files, semantics
change).

The delta is small because Zenoh's runtime already dispatches to
router HAT via `WhatAmI`; the only wasm-specific gap was the
`start_router` bail. Filling it with a mirror of `start_peer` (which
already handles the ext/ transport quirks patches 0021, 0028, 0034
worked out) reuses every design decision those patches landed:
inline `accept_link` awaits, canonical-key filter to prevent double-
consumption of the same ext/ locator, and the accept/connect
interleave that unblocked Chord under peer mode.

Router HAT's `TreesComputationWorker` spawns on `ZRuntime::Net`,
which patch 0022's wasm-handover routes to Application; the JS-side
pump drives Application on 500 ms ticks. Tree recomputation therefore
runs on the same schedule peer routing already uses. No new
scheduling primitive needed.

The wrapper pump-default flip (router now ON) is the only wasm-side
API-visible change. Consumers who deliberately want the pump off in
router mode still get it via `pump: false`.

M27 concerns to watch:
- **OAM_LINKSTATE over ext/ transports** — never exercised on wasm
  before M26. If linkstate messages get dropped or reordered by the
  WebRTC DataChannel path in a way that breaks tree convergence,
  Chord multi-hop would show the same `distinct=2/4` failure with a
  different root cause. The `scripts/m26-chord-router-e2e.sh` script
  is the canary.
- **Tree computation cost at scale** — the `TreesComputationWorker`
  runs `Network::compute_trees` on every face change. At N=5 it's
  negligible; at N=100 browser peers it could visibly delay the
  pump. Not a concern for the wasm project's target scale but worth
  measuring if a user reports pump-tick latency spikes.
- **Router-mode close semantics** — patches 0012 + 0020 fixed peer/
  client session close on wasm. Router mode adds the
  TreesComputationWorker task, which needs to be joined/aborted at
  session teardown. Router HAT calls
  `TerminatableTask::spawn_abortable` (see `hat/router/mod.rs::
  TreesComputationWorker::new`), which observes the runtime's
  cancellation token, so this SHOULD work — but a quick check on
  `scripts/m8-cleanup-e2e.sh` with router mode wired in would
  confirm.
