---
milestone: M5-p3-open-questions
date: 2026-07-30
topic: session
status: design-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M5-p2b-wit-split
followup_milestones:
  - M5-p3-session-component-design
summary: |
  Phase 3 open questions needing human input — a prioritised (P0/P1/P2)
  companion to the session-component design record. Records the P1
  resolutions taken 2026-07-30 (full `sample` fields, session invokes
  `link-network::connect` internally, ship patch 0019 per-session
  registry with Phase 3) that feed directly into the Phase 4 landing.
---
# Milestone 5 Phase 3 — open questions needing human input

Companion to `docs/milestone-5-p3-session-component-design.md`.
Prioritised: **P0** blocks Phase 3 implementation from starting; **P1**
should be resolved before the session component is exposed to real
callers; **P2** is deferrable to a post-Phase-3 milestone but the
implementation record should note the direction chosen.

---

## P0 — blockers for starting Phase 3 implementation

**None identified.** The design record picks defaults on every design
question and cites the M3/M4 precedent behind each. An implementation
agent can start cold with the design record and this document without
waiting on further input.

If the agent hits an environment-shape surprise during bring-up
(e.g. jco 1.15 refuses to transpile a wasi:sockets-importing
component, or wac plug fails on some combination the design assumed),
those become P0 at that moment and get filed here.

---

## P1 — should resolve before shipping to real callers

> **Resolution recorded 2026-07-30**: P1.1 → full sample fields
> (encoding + timestamp + source-info); P1.2 → session invokes
> `link-network::connect` internally (no `list<link>` on `open`);
> P1.3 → ship patch 0019 (per-session registry) with Phase 3.

### P1.1 — Sample record: encoding, timestamp, source-info?

The Phase 3 `sample` record is `{key-expr: string, payload: list<u8>}`
only. Real Zenoh consumers usually want encoding (MIME-ish),
timestamp, and source-info. Adding them:

- **Backward-compatible? Yes.** WIT records are open to extension in
  the ABI (with @0.2.0 bump). Callers written against @0.1.0 keep
  working; new callers get the additional fields.
- **Cost? Small.** ~30 LOC in the session guest to copy fields from
  `zenoh::Sample` into the WIT record.
- **Question for a human.** Are there real Phase-3 callers who need
  any of these? If so, add them to Phase 3 rather than deferring to
  @0.2.0. If Phase 3 is a "prove the loop" milestone only, defer.

Recommendation: defer to a companion `@0.1.1` doc-only WIT edit
after Phase 3 lands, unless a caller surfaces during Phase 3
implementation.

### P1.2 — `list<link>` on `session::open` — is the coupling too implicit?

The design has `open(config-json5: string, links: list<link>)`. The
caller must supply exactly one link per `ext/…` entry in the config's
`connect.endpoints`, in the same order. The session component pairs
them by index.

- **Alternative shape 1.** Session component takes NO `links` and
  invokes the imported `link-network::connect(address)` internally
  for each endpoint. Removes the ordering invariant but requires the
  WIT world to expose exactly one link factory (which the current
  §I composition already implies).
- **Alternative shape 2.** Session component takes
  `list<tuple<string, link>>` — explicit endpoint-per-link pairing.
  More verbose but eliminates the ordering trap.

Recommendation: pick alternative 1 (invoke `link-network::connect`
internally). It's actually cleaner because the caller doesn't
duplicate the endpoint into two places. But this couples the
session component to the network-factory shape and requires
special-casing the memory-factory world. Deferred until Phase 3
implementation writes the first driver and can measure the
awkwardness of each option.

### P1.3 — Multi-session hazard: does Phase 3 ship with a per-session registry?

`ExternalLinkRegistry::shared()` is process-wide (M3 patch 0007). If
two session components run in the same wasmtime host (or the same
browser tab under jco), their `ext/…` registrations collide.

- **Symptom.** Second `session::open` fails because the first
  session's `LinkManagerUnicastExternal::new_link` consumed the
  registered link.
- **Mitigation.** Patch 0019 (proposed, not yet written) adds a
  per-session registry setter. Estimated ~50 LOC upstream.
- **Question for a human.** Should Phase 3 ship this patch as part
  of the milestone, or defer to a post-Phase-3 point release when a
  multi-session consumer materialises?

Recommendation: defer. Phase 3 is single-session per component
instance; document the limitation in the landing record. File
patch 0019 as an M5-p3-followup issue.

### P1.4 — jco compatibility of a wasip2-target session component

Phase 2b-ws transpiled a wasm32-wasip2 link component through jco
1.15 successfully. Phase 3's session component is much bigger
(embeds upstream `zenoh`) and hits code paths jco's preview2-shim
hasn't been exercised on.

- **Concrete risks.** (a) tokio's time driver on jco may not route
  cleanly to preview2-shim's `wasi:clocks`; (b) some obscure
  `wasi:cli/environment` or `wasi:filesystem` call reaches jco and
  fails; (c) the session component's dep graph pulls in some crate
  whose wasm-unknown code path (which jco's preview2-shim implements
  for) doesn't compose with the wasip2 code path (which upstream's
  tokio-native code path expects).
- **Only way to know is to run it.** Phase 3 implementation should
  build a minimal jco round-trip alongside the wasmtime round-trip
  early, not defer it to the end.

Recommendation: implementation agent adds a "smoke-test jco
transpile" step within the first day of Phase 3 work, before
building out the full session logic. If it surfaces jco-specific
patch needs, file those and iterate.

---

## P2 — deferrable to post-Phase-3

- **P2.1** Long-poll `recv_async` inside `next-sample` instead of
  `try_recv`. Ergonomic; not correctness.
- **P2.2** Publisher congestion-control / priority / express knobs.
  Deferrable to @0.2.0.
- **P2.3** Get/queryable/reply. Real consumer needed first.
- **P2.4** Native async on WASI 0.3 (`stream<sample>`, `future<...>`).
  Toolchain-dependent; revisit when wasm-tools / wit-bindgen / jco
  ship 0.3 support unflagged.
- **P2.5** WIT-typed `zenoh:runtime/config` interface as an
  alternative to raw JSON5. Real consumer feedback needed first.
- **P2.6** Whether the session component should export any hooks for
  observability (metric emission via `zenoh:host/telemetry`, log
  redirection via `wasi:logging`). Not in Phase 3; useful for M6a
  (router deployment).
