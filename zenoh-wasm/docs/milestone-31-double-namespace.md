---
milestone: M31-double-namespace
date: 2026-08-01
topic: observability
status: design-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M30-remote-enamespace
followup_milestones:
summary: |
  Doubly-namespaced remote peer reachability analysis — docs-only landing
  that shows `ENamespace(outer, ENamespace(inner, Mux))` on a remote-peer
  face is unreachable at the current upstream baseline + patches
  0001-0049; test coverage is deferred.
---
# Milestone 31 — Doubly-namespaced remote peer reachability analysis

**Status:** Shipped as **coverage no-op**. Docs-only landing —
no patch, no runtime source change, no wrapper change, no WIT
change, no wasm regen. The composition
`ENamespace(ns_outer, ENamespace(ns_inner, Mux(transport)))` on a
remote-peer `FaceState::primitives` is **unreachable in production**
at the current upstream 1.9.0 baseline plus patches 0001-0049. Test
coverage would exercise a synthetic composition with no production
analog and is deferred until — or unless — a production wrap-
composition site emerges.

## Overview

M30 patch 0047 closed the single-namespace remote-peer coverage
(`ENamespace(namespace, Mux(transport))`), the second and last
composition M29's local-session helper could not exercise. M30's
landing doc left one hypothetical shape open for M31 investigation:

> a namespaced remote-peer face where the ENamespace's inner
> primitives is itself another `ENamespace` — an unlikely but
> possible composition if a router accepted an inbound connection
> from a namespaced peer AND the router itself was configured with
> a namespace, layering the two prefixes.

M31's task: determine whether this shape is reachable, and if so,
add the M30-parallel invariant test (a one-liner on top of the M30
seam because the wrap closure already returns
`Arc<dyn EPrimitives + Send + Sync>`).

The reachability answer: **no**. The composition never arises in a
production build of upstream 1.9.0 with the patch series applied,
and would require either an upstream change to
`Gateway::new_transport_unicast` (to wrap at the transport layer)
or a new call path composing session-layer and transport-layer
wraps — neither of which exists today.

## Reachability analysis

`ENamespace` composition on a `FaceState::primitives` slot requires
two things: **an outer wrap site** and **an inner wrap site**, both
firing in the same face-construction path. Upstream 1.9.0 with
patches 0001-0049 applied has exactly two wrap sites, and they
never co-fire.

### Wrap site 1 — session layer

`Runtime::new_primitives` in
`upstream/zenoh/zenoh/src/net/runtime/mod.rs`, lines 356-372:

```rust
fn new_primitives(
    &self,
    e_primitives: Arc<dyn EPrimitives + Send + Sync>,
) -> (usize, Arc<dyn Primitives>) {
    match &self.namespace {
        Some(ns) => {
            let face = self
                .router
                .new_session(Arc::new(ENamespace::new(ns.clone(), e_primitives)));
            (face.state.id, Arc::new(Namespace::new(ns.clone(), face)))
        }
        None => {
            let face = self.router.new_session(e_primitives);
            (face.state.id, face)
        }
    }
}
```

The wrap is **single-shot** — one `ENamespace::new` per call,
consuming `runtime.namespace` (an `Option<OwnedNonWildKeyExpr>`,
not a stack). There is no recursion, no compose-over-existing-wrap
step.

The only production caller is
`upstream/zenoh/zenoh/src/api/session.rs:944`:

```rust
let (_face_id, primitives) = runtime.new_primitives(Arc::new(session.downgrade()));
```

`session.downgrade()` returns a `WeakSession` — the user-side
callback receiver for the local session. It is not a `Mux`, not an
`ENamespace`, not any transport-layer primitives. **`Runtime::
new_primitives` is called with a `WeakSession` and only a
`WeakSession`** across the entire production codebase.

### Wrap site 2 — transport layer

`Runtime::new_unicast` in
`upstream/zenoh/zenoh/src/net/runtime/mod.rs`, line 976:

```rust
main_handler: runtime
    .state
    .router
    .new_transport_unicast(transport, region, remote_bound)
    .unwrap(),
```

`Gateway::new_transport_unicast` constructs `Mux::new(transport,
InterceptorsChain::empty())` internally and stores the raw
`Arc<Mux>` on `FaceState::primitives`. **No wrap.** No config
option, no feature flag, no code path in the production build
turns this wrap on.

The only wrap-capable variant is `Gateway::new_transport_unicast_
wrapped` (patch 0047, `#[cfg(feature = "test")]`), which is
compiled out in every non-test build.

### Why the two sites never compose

The two sites are called from disjoint runtime entry points:

* `Runtime::new_primitives` is called from `Session::open` — the
  user opens a local session; the runtime wraps and hands back a
  `Face`. The wrapped face's primitives is a `WeakSession`.

* `Runtime::new_unicast` (the `TransportEventHandler` impl) is
  called when the transport manager accepts or dials an inbound
  transport-unicast connection; the runtime constructs a raw
  `Mux(transport)` face. No `ENamespace` wrap is applied.

A single `FaceState::primitives` slot is produced by exactly one
of these sites — never both. There is no code path that takes an
already-constructed face's primitives and wraps it again.

Even if a future upstream change extended `Gateway::new_transport_
unicast` to wrap in an ENamespace (equivalent to the M30 test
seam but production-visible), the resulting shape would be
`ENamespace(peer_ns, Mux(transport))` — still single-wrap. To get
double-wrap you would additionally need a call path that fed such
a wrapped face back through `Runtime::new_primitives` (or an
analog), which does not exist and would be an architectural
change on the order of "runtime nests inside another runtime."

### Test-only reachability

The M30 seam `Gateway::new_transport_unicast_wrapped<F>` takes
`F: FnOnce(Arc<Mux>) -> Arc<dyn EPrimitives + Send + Sync>` and
stores whatever the closure returns on `FaceState::primitives`.
A nested-ENamespace closure

```rust
|mux| Arc::new(ENamespace::new(
    outer_ns,
    Arc::new(ENamespace::new(inner_ns, mux)),
))
```

WOULD produce the doubly-wrapped shape on the face's primitives
slot — but the seam is `#[cfg(feature = "test")]` and the closure
is a purely synthetic construction (no production caller composes
`ENamespace` twice in one closure). The resulting test would
exercise the `impl EPrimitives for ENamespace` short-circuit chain
(`self.handle_namespace_ingress(...) && self.primitives.send_
push(...)`) at depth 2 rather than depth 1 — but that chain is
already exercised at depth 1 by M29 (patch 0045) and M30 (patch
0047), and its recursive composition is a straightforward
consequence of the trait definition, not a subtle interaction
that could regress independently.

## Decision

**Coverage no-op.** The doubly-namespaced remote-peer shape has
**no production analog** in the current codebase. A dedicated test
would exercise a synthetic composition designed solely to be
tested — the definition of speculative coverage.

Aligns with the existing precedent from
`docs/milestone-29-enamespace-other.md` which flags
`UnknownSubscriber` and `Timeout` as "intentionally unwired" —
covered by executable guards where they exist (M26 patch 0039's
`empty_route_no_matching_subscriber_is_no_op`) but not by
dedicated tests until a natural bump site emerges. Same principle
here at one layer up: no bump site for the composition in
production, no dedicated test.

After M31 the `route_data` coverage matrix is unchanged from M30:

| `DropReason` axis                    | Integration coverage |
|--------------------------------------|----------------------|
| `QueueFull`                          | M27 patch 0041 + M28 patch 0043 |
| `FaceClosed`                         | M26 patch 0039 + M27 patch 0041 + M28 patch 0043 |
| `Other` (Mux `can_schedule` branch)  | M28 patch 0043 |
| `Other` (ENamespace, local session)  | M29 patch 0045 |
| `Other` (ENamespace, remote Mux)     | M30 patch 0047 |
| `Other` (nested ENamespace, remote)  | **M31: no-op** — composition unreachable in production |
| `UnknownSubscriber`                  | intentionally unwired (M26 patch 0039 empty-route guard) |
| `Timeout` (send_push_with_reason)    | intentionally unwired at the source; M29 patch 0046 widened the fold; M30 patch 0048 covers the underlying `TransportUnicastUniversal::internal_schedule_outcome` `SendOutcome::Timeout` branch at the integration layer |

Coverage remains strict for every populated `DropReason` variant
AND for every reachable-in-production `Other` source.

## Static assertion / codebase annotation

The task suggested considering "whether the reachability
constraint should be enforced by a static assertion or comment in
the codebase."

**Neither is added.** Reasons:

1. A static assertion on "no doubly-wrapped ENamespace at a
   FaceState::primitives slot" is not expressible in Rust's type
   system — the slot is
   `Arc<dyn EPrimitives + Send + Sync>` (dynamically-typed),
   and a runtime `downcast_ref::<ENamespace>` at every route_data
   dispatch would be a per-message cost paid to detect a
   composition no production code path constructs.

2. A doc-comment on `Runtime::new_primitives` or
   `Gateway::new_transport_unicast` describing the "one-wrap-per-
   face" invariant would be speculative documentation of an
   invariant that is already self-evident from the code (each
   site wraps unconditionally at most once, no recursive step).
   Adding one would be scope creep for a coverage-only landing.

3. The reachability analysis is documented in this landing doc,
   which is discoverable via patch-series history and future
   git-blame on the M30 M31-followup section. If a future upstream
   change introduces a production wrap-composition path, that
   change will invalidate the analysis and the M32-followup below
   picks up the coverage naturally.

## Verification

Docs-only landing — no code compilation to verify, no test suite
to re-run. The reachability analysis was performed by reading:

* `upstream/zenoh/zenoh/src/net/runtime/mod.rs` (session-layer
  wrap site — `Runtime::new_primitives`).
* `upstream/zenoh/zenoh/src/net/routing/gateway.rs` (transport-
  layer construction site — `Gateway::new_transport_unicast`
  and, gated, `Gateway::new_transport_unicast_wrapped`).
* `upstream/zenoh/zenoh/src/net/routing/namespace.rs` (ENamespace
  `impl EPrimitives`).
* `upstream/zenoh/zenoh/src/api/session.rs:944` (only production
  caller of `Runtime::new_primitives`).

* **Baselines untouched** — the M11 / M21 e2e scripts were not
  re-run because no source under `crates/zenoh-wasm-*` changed
  and the landing is docs-only. Same precedent as prior docs-only
  landings.

## M32-followup

The most natural next step is **not** to revisit the composition
directly — the analysis above stands until upstream refactors one
of the two wrap sites. Instead:

* **Watch for an upstream config option that wraps at the
  transport layer.** If a future release adds e.g. an
  `AcceptedPeerNamespace` config that gates inbound-peer traffic
  through an ENamespace at `Gateway::new_transport_unicast`, the
  single-namespace remote-peer shape becomes production-reachable
  (currently only via the M30 test seam). At that point the M30
  patch 0047 test's semantic scope widens from
  "regression-guard for a hypothetical composition" to
  "regression-guard for a production composition", and an M32
  patch would add the doubly-namespaced test on top of the same
  seam — the one-line change M30's landing doc anticipated.
  Neither the seam nor the test surface would grow.

* **If no such upstream change appears**, the doubly-namespaced
  test never needs to land. Coverage stays strict for every
  reachable composition and the deferred synthetic composition
  is documented here for future reference.

`UnknownSubscriber` remains intentionally unwired at the source
(routing no-op on empty route, not a drop). `Timeout` at the
`Mux::send_push_with_reason` fold is wired by M29 patch 0046 and
covered at the transport layer by M30 patch 0048. Neither is a
candidate for further layer-N invariant coverage until a new
bump site emerges.
