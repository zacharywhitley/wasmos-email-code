---
milestone: M25-chord-multihop
date: 2026-08-01
topic: mesh
status: diagnostic-only
patches:
  - patches/0036-peer-pubsub-m25-multihop-diagnostic.patch
scripts:
examples:
prerequisite_milestones:
  - M24-mesh-unblock
followup_milestones:
  - M26-wasm-router
summary: |
  Chord multi-hop routing investigation — diagnostic-only patch 0036
  labels + trace-logs the two architectural gates in peer HAT that make
  peer-mode single-hop by construction; full fix requires wasm
  `WhatAmI::Router` (deferred to M26).
---
# Milestone 25-chord-multihop — Chord multi-hop routing investigation

Status: **diagnostic land, fix deferred** — investigation traced the
`distinct=2/4` failure signature (post-M24) to **two architectural
gates in Zenoh's peer HAT** that together make peer-mode single-hop
by construction; both gates are labelled and trace-logged by patch
0035 so the failure is now indexed to specific code, but the fix
requires either restructuring peer HAT (multi-file upstream) or
adding wasm `WhatAmI::Router` (multi-crate). Neither fits inside a
milestone iteration under the scope-discipline rule; a full plan
lands in `## M26 followup` below.

## Failure signature (unchanged from M24)

`scripts/m23-mesh-chord-e2e.sh` at N=5 chord opens all 5 sessions
in ~1s (thanks to patch 0034's accept/connect interleave), each peer
successfully declares its own subscriber to `demo/m19/**`, and each
peer's `M19_RESULT` reports:

```
M19_RESULT peer=p1 observed_peers=2 expected_peers=4 total=15 distinct=[p2,p4] mode=single-link links=2
M19_RESULT peer=p2 observed_peers=2 expected_peers=4 total=15 distinct=[p3,p1] mode=single-link links=2
M19_RESULT peer=p3 observed_peers=2 expected_peers=4 total=15 distinct=[p5,p2] mode=single-link links=2
M19_RESULT peer=p4 observed_peers=2 expected_peers=4 total=15 distinct=[p1,p5] mode=single-link links=2
M19_RESULT peer=p5 observed_peers=2 expected_peers=4 total=15 distinct=[p3,p4] mode=single-link links=2
```

Every peer's `distinct` set is EXACTLY its two Chord-direct
neighbours; multi-hop propagation across non-adjacent peers is zero.
Full-mesh at the same N=5 delivers `distinct=4/4` per peer (all N-1
observations), confirming the routing engine works when every peer
has a direct face to every other.

## Investigation

Read + traced through `upstream/zenoh/zenoh/src/net/routing/hat/peer/`
(pubsub.rs, mod.rs, interests.rs) and the calling dispatcher in
`dispatcher/pubsub.rs`. The two blocking gates:

### Gate #1 — `compute_data_route` skips intra-region forwarding

`hat/peer/pubsub.rs::compute_data_route` (line ~255):

```rust
for ctx in self.owned_face_contexts(&mres) {
    if ctx.subs.is_some() && self.region() != *src_region {
        route.insert(ctx.face.id, || { ... });
    }
}
```

When a peer B receives a `Push` on face_A_on_B (which is region=North,
owned by peer HAT), the dispatcher walks tables and asks each hat's
`compute_data_route` for candidate destinations. Peer HAT's own
`region()` is North; `src_region` is also North (both wasm peers).
The `self.region() != *src_region` gate evaluates **false** and NO
route is inserted for `face_C_on_B`, `face_D_on_B`, etc. — even if C
and D subscribed. Peer HAT is single-hop by construction: it forwards
across region boundaries (Local → North, South → North) but never
within a region.

### Gate #2 — `propagate_subscriber` skips single-hat re-flooding

`hat/peer/pubsub.rs::propagate_subscriber` (line ~416):

```rust
let Some(other_info) = other_info else {
    debug_assert!(self.owns(ctx.src_face));
    return;
};
```

When a peer B receives DeclareSubscriber from a neighbour A, the
dispatcher iterates regions and calls `propagate_subscriber` on each
region's HAT with `other_info` collected from the OTHER hats
(`hats.values().filter(|hat| hat.region() != dst).flat_map(|hat|
hat.remote_subscribers_of(...))`). For dst=North, "other hats" is
just the Local (broker) HAT. If B's local session hasn't ALSO
subscribed, broker HAT has no matching sub — `other_info=None` —
early return, no DeclareSubscriber sent to C, D. Even if B's local
session HAS subscribed (i.e. `other_info=Some`), the downstream
`maybe_propagate_subscriber` short-circuits every peer face via the
`local_subs.contains_simple_resource(res)` gate (B already declared
its own sub to every neighbour when its local session subscribed —
so every neighbour face's `local_subs` already contains the res).

Net result: DeclareSubscriber from a neighbour is NEVER re-flooded
to other neighbours in peer mode. Interest declarations reach only
the direct neighbours the local peer picks up on its OWN
declarations.

### Upstream corroboration

`upstream/zenoh/zenoh/tests/routing.rs:824` — `#[ignore =
"https://github.com/eclipse-zenoh/zenoh/issues/2224"]` on
`static_failover_brokering`:

> Simulate two peers connecting to a router but not directly
> reachable to each other can exchange messages via the brokering by
> the router.

That test is **exactly** our Chord multi-hop scenario (two peers
non-adjacent, needing a third peer to forward). It's IGNORED and
tracks zenoh#2224 — peer-mode multi-hop is a **known unimplemented
upstream feature**, not a bug in the wasm layer.

### What full-mesh does that Chord doesn't

At N=5 full-mesh, every peer opens N-1=4 direct DataChannels, so
every peer's `face_ctxs` map for `demo/m19/**` contains 4 subs (one
per remote peer, populated by each remote's DeclareSubscriber on
that direct link). `compute_data_route`'s Gate #1 fires the
`self.region() != src_region` branch for the LOCAL face (src_region
= Local, dst region = North) and inserts all 4 peer faces into the
route — no forwarding across peers required. Chord's 2 direct
faces per peer would work identically for direct delivery (Gate #1
inserts the direct-neighbour subs); it's the missing multi-hop that
starves the other 2 subscribers.

### Cross-check: `remote_bound` shape

`upstream/zenoh/zenoh/src/net/runtime/region.rs::compute_region_of`
maps `(WhatAmI::Peer, WhatAmI::Peer) → (Region::North, Bound::North)`.
Every wasm peer-to-peer transport gets `region=North`,
`remote_bound=North`; the `is_north()` branches in
`maybe_propagate_subscriber` (lines 89-93) and `compute_data_route`
(lines 269-303) fire, but nothing in those branches enables intra-
North forwarding. `is_gossip_multihop_enabled` (default false)
switches the peer HAT between `Self::Gossip { Gossip }` and
`Self::Network { Network }` — both variants use the SAME
`HatPubSubTrait` impl, so multihop=true only affects OAM linkstate
propagation, not sample forwarding or subscriber flooding.

## Patch 0035 (landing this milestone)

TRACE-diagnostic patch to `upstream/zenoh/zenoh/src/net/routing/hat/
peer/pubsub.rs`:

  * At each of the three gates in `maybe_propagate_subscriber`
    (`local_subs.contains(res)`, `initial_interest`,
    `should_notify`), a `tracing::trace!(target: "m25_multihop",
    …)` call dumps the gate value + context (res, dst_face,
    remote_bound, region, remote_interests_matching count).
  * `compute_data_route`'s per-face-context loop fires a `trace!`
    every time the same-region gate skips a candidate face.
    Records `dst`, `src_region`, `this_region`.
  * `propagate_subscriber` entry logs `owns_src_face` and
    `other_info.is_some()`; the None-early-return logs an explicit
    "M25 architectural single-hop gate" message.
  * Multi-line block comments above each gate document the finding
    with a link to zenoh#2224 so any future maintainer hits the
    analysis in-code before wondering why Chord partial-mesh
    routing doesn't work.

Enable with `RUST_LOG=m25_multihop=trace` (native) or the wasm-side
equivalent. No behaviour change; existing `#[tracing::instrument]`
attributes and DEBUG-level logs preserved.

## Verification

  * `cargo check -p zenoh --features unstable`: **clean**.
  * `cargo check -p zenoh-wasm-session-component --target
    wasm32-wasip2`: **clean**.
  * `crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh`:
    session.core3.wasm regenerated (2 084 399 bytes; wasm-opt -Oz
    inlined the trace! macros to ~40 additional bytes).
  * `npm run build` in `crates/zenoh-wasm-npm-package/`: **clean**.
  * `scripts/m19-webrtc-mesh-e2e.sh` (N=3 full-mesh):
    **3/3 sessions, 6 distinct-source observations** — preserved.
  * `scripts/m23-mesh-n5-e2e.sh` (N=5 full-mesh):
    **5/5 sessions, 20 distinct-source observations** — preserved.
  * `scripts/m23-mesh-chord-e2e.sh` (N=5 chord), 3× runs:
    **5/5 sessions, distinct=2/4 per peer** — stably unchanged.
    Sample of run 3:
    ```
    M19_RESULT peer=p4 observed_peers=2 expected_peers=4 total=15 distinct=[p2,p5] links=2
    M19_RESULT peer=p5 observed_peers=2 expected_peers=4 total=15 distinct=[p1,p4] links=2
    ```
  * `scripts/m21-wrapper-polish-e2e.sh`: **m21-a PASS, m21-b PASS**.
  * `scripts/m11-cross-session-e2e.sh` (native zenohd bridge):
    **20/25 samples** — preserved.

## Files changed

  * `patches/0035-peer-pubsub-m25-multihop-diagnostic.patch` — 3
    trace! blocks, 2 code-documenting comment blocks, 1 refactor
    (extract `already_declared_local`, `has_subs`, `cross_region`
    booleans so the trace! contexts have named references). +103 /
    -5 in `zenoh/src/net/routing/hat/peer/pubsub.rs`. Diagnostic-
    only.
  * `crates/zenoh-wasm-npm-package/runtime/wasm/session.core3.wasm`
    — regenerated (~40 bytes of inlined trace! calls, dwarfed by
    the wasm-opt round-trip's normal noise).
  * `docs/milestone-25-chord-multihop.md` — this doc.

## Scope discipline (why no fix ships this milestone)

Per M25 brief: "if the fix would require touching more than 5 files
upstream OR the investigation takes more time than seems reasonable
for a milestone iteration, do NOT force-land a fix." A real fix
takes one of two shapes:

### Option A — restructure peer HAT to do same-region multi-hop

Files to touch upstream:

  1. `hat/peer/pubsub.rs::compute_data_route` — lift the
     `self.region() != *src_region` gate for same-region peer
     forwarding, add per-message loop prevention (already-forwarded
     bit on the routing context, or a source-face-exclude filter
     like router HAT uses).
  2. `hat/peer/pubsub.rs::propagate_subscriber` — allow the
     `other_info=None` path to still iterate owned faces (excluding
     src_face) so DeclareSubscriber floods across the graph. Loop
     prevention via the existing `local_subs.contains_simple_
     resource(res)` check.
  3. `hat/peer/queries.rs` — mirror the pubsub change for queryable
     propagation (queries hit the same architectural gate).
  4. `hat/peer/token.rs` — mirror for token propagation.
  5. `hat/peer/interests.rs` — likely needs a matching
     `repropagate_interests` extension so newly-connected peers get
     the multi-hop view.
  6. `net/tests/regions/` — new tests exercising the multi-hop peer
     case (analog of the router-HAT tests).

That's 6 files upstream, plus (probably) `net/protocol/network.rs`
edits if we choose to use linkstate trees for path selection
(cleaner than flood-and-suppress). Scope > 5 files, and touches
`propagate_subscriber` semantics that other hats (client, broker,
router) rely on via the `HatPubSubTrait` contract — a design change,
not a bugfix.

### Option B — add wasm `WhatAmI::Router` support

Router HAT already does multi-hop via `Network` linkstate trees.
Enabling wasm to run as `WhatAmI::Router` would sidestep the peer
HAT entirely.

Files to touch:

  1. `upstream/zenoh/zenoh/src/net/runtime/orchestrator.rs` — add
     a `#[cfg(target_family = "wasm")] start_router` matching the
     existing `#[cfg(target_family = "wasm")] start_peer` shape from
     patch 0021, driven by the same accept/connect interleave from
     patch 0034.
  2. `upstream/zenoh/zenoh/src/net/runtime/mod.rs` — audit the
     wasm-only helpers around `start_peer` for router
     applicability.
  3. `crates/zenoh-wasm-session-component/src/open.rs` — allow
     `mode: router` in the guest config and route it to the wasm
     start_router path.
  4. `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js` —
     add a `zenohMode=router` opt-in (env-var driven, default
     unchanged) and thread it through.
  5. `docs/milestone-26-router-mode-wasm.md` — the design doc for
     the router-mode enablement, including the memory / handshake
     cost analysis (router HAT is more expensive at startup than
     peer HAT — how much matters for browser peers).

That's 4-5 files, but touches the runtime orchestrator (patch 0021
territory) and requires re-validating every existing test under
router mode + the new opt-in default matrix. This is an M26-scale
change, not something to bolt onto M25.

Either option is a distinct milestone. M25 lands the diagnostic
that turns the failure from "broad routing exploration" to
"targeted next iteration."

## M26 followup — recommendation

Prefer **Option B** (wasm router-mode enablement). Rationale:

  * Zenoh's router HAT is the maintained, tested multi-hop code
    path. Zenoh#2224 (peer-mode multi-hop) has been open for years;
    upstream is unlikely to prioritize it. Aligning with router
    HAT keeps the wasm project inside the upstream contract.
  * The MEMORY overhead of router vs. peer HAT is one Network graph
    per hat + tree computation state. At 5-10 peers it's negligible;
    at 100+ browser peers the tree computation could matter, but
    that's not the wasm project's target scale anyway.
  * The current wasm session-component config (`mode: peer`, patch
    0021's `start_peer` semantics) can migrate incrementally — the
    session-component would opt in via a new config knob or a
    default flip once router-mode passes m19+m23 baselines.
  * The failing tests (`m23-mesh-chord-e2e.sh`, and the M25 doc's
    Chord assertion) become gates for router-mode acceptance.

Estimated M26 effort: **medium-to-large** (4-5 files, one new patch
around orchestrator, one demo config knob, one docs pass).

## Retro (concise)

Two architectural gates traced in `hat/peer/pubsub.rs`:
`compute_data_route`'s same-region check (line 255) and
`propagate_subscriber`'s `other_info=None` early return
(line 416). Together they make peer HAT single-hop by
construction; wasm partial-mesh (Chord N≥5) hits both and stalls
at `distinct=2/4`. Full-mesh sidesteps by having direct faces
everywhere. Upstream Zenoh#2224 tracks the same gap on the native
side; the `#[ignore] static_failover_brokering` test in
`zenoh/tests/routing.rs` is the upstream witness.

Landing: patch 0035, trace-annotates all three gates plus a
compute_data_route audit comment; zero behaviour change, zero
baseline regression across m19 / m23-n5 / m21 / m11. Chord test
run 3× stably distinct=2/4.

M26 recommendation: enable `WhatAmI::Router` for wasm (add wasm
`start_router` in orchestrator, thread router mode through the
session-component config, opt-in demo flag). Estimated 4-5 files,
one milestone.
