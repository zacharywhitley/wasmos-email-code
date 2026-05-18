# S7 — C1 phase 3: QUIC transport (resolved: decision + scoped plan)

Resolves design spike **S7** from `IMPLEMENTATION.md`. Like S4/S5/S6 this
is a *decision and a scoped plan, **not code***. It exists because phase 3
cannot be built the way phases 1–2 were: QUIC contradicts two
deliberately-documented stances at once, and reversing a documented stance
is an explicit-buy-in decision (the §11 no-wasi precedent), not something
to hack past. Section refs (§) point into `DESIGN.md`. Follows C1 phase 1
(loopback) + phase 2 (TCP), both DONE & gated behind `PeerLink`.

## The tension (why phases 1–2's recipe does not extend)

Phases 1–2 held the **leaf-crate discipline**: `girder-transport` is
*serde + postcard + tokio only — zero new crates* (stated in the crate
docstring, the phase-2 commit, and S4). TCP honored it trivially:
`tokio::net` is already in the tree.

**QUIC cannot.** Two hard facts:

1. **No std/tokio-native QUIC exists.** A QUIC transport *requires* a
   substantial new dependency stack: `quinn` → `rustls` → a crypto
   provider (`ring` / `aws-lc-rs`) + `rcgen` for certs, or `s2n-quic`
   (→ `aws-lc` C library). This is a real expansion of a crate whose
   entire stated principle is dependency-minimalism.
2. **QUIC mandates TLS 1.3.** S4 explicitly put *"transport TLS/auth"*
   **out of the first cut**. There is no "QUIC without TLS"; the protocol
   bakes the handshake in. Phase 3 as written is in direct conflict with
   S4's own deferral.

Surfacing this rather than `cargo add quinn`-ing past it is the
"bigger-than-the-label, don't hack it" discipline. This document resolves
both conflicts narrowly and additively.

## Decisions

| # | Decision | Rationale |
|---|---|---|
| **D1** | **Dependency: `quinn` + `rustls` + `rcgen`, behind an off-by-default `quic` cargo feature.** Default `girder-transport` stays *serde + postcard + tokio* (loopback + TCP) — byte-for-byte the phases 1–2 dep set. QUIC code and its deps compile **only** when `--features quic`. | `quinn` is the de-facto Rust QUIC: tokio-native (matches the TCP path's runtime), **pure-Rust crypto** via `rustls` (no C toolchain / `aws-lc` build on the dual-checkout CI runner — a concrete A1-CI simplification over `s2n-quic`), widely used, reasonable MSRV. Feature-gating makes the amendment *additive and opt-in*: nobody not using QUIC pays a single new dependency. |
| **D2** | **Leaf-crate discipline amended — exactly the §11 shape.** "serde + postcard + tokio only" → **"dependency-minimal *by default*; a QUIC substrate (quinn/rustls/rcgen) is admissible behind the off-by-default `quic` feature, justified per surface."** Same softening as §11's "no `wasi:*`" → "minimal-by-default typed host surface, justified per surface." | A QUIC transport is the literal point of C1 phase 3; the discipline's *intent* (no gratuitous deps in the common path) is preserved by the feature gate. Recorded in `DESIGN.md` §0/§10.1 **on implementation**, mirroring how S5/S6's amendments landed in DESIGN at build time, not at resolution time. |
| **D3** | **S4's "TLS out" amended *narrowly*: QUIC's TLS 1.3 is adopted as transport *substrate*, not as the deferred *authentication* model.** The gate uses an **ephemeral self-signed cert** (rcgen, generated per process) with **server-name / chain verification disabled** for the `127.0.0.1` link. | This is the exact QUIC analogue of loopback/TCP having *no auth*: encryption is the wire substrate QUIC forces; it asserts **no peer identity**. S4's deferral was about *authentication/PKI* — that stays deferred (D6). The amendment is one sentence: "QUIC requires TLS as its wire substrate; Girder adopts it as substrate only, with throwaway certs and verification disabled for the localhost gate." |
| **D4** | **Smallest honest increment: `QuicEnd`, structurally a copy of `TcpEnd`, reusing the *identical* framing.** One client-opened **bidirectional stream** per connection carries the **same** `u32`-BE-length-prefixed postcard `Envelope` datagrams phase 2 already defines (`datagram()` / `Envelope` reused verbatim). Same reader-demux / single-writer / `closed`-flag fast-fail design. New `PeerLink::Quic` variant; `connect` already takes `impl Into<PeerLink>` so phases 1–2 stay byte-for-byte untouched. | Maximum reuse, minimum new surface: the *only* genuinely new code is connection establishment + the rustls/cert glue. The proven Envelope/demux/drop machinery is not reinvented. A stream-per-request design is a *post-gate optimization* (D6), not the increment. |
| **D5** | **Gate mirrors phases 1–2 exactly.** `c1_two_nodes_request_reply_over_quic` — the same two-node assertions (A→B round-trip with real serialization, remote-error propagation, unknown-peer fail-fast) over a real QUIC connection on `127.0.0.1` with the D3 ephemeral cert; plus transport unit tests `quic_concurrent_demux_round_trip` and `quic_connection_drop_fails_fast` paralleling the TCP ones. Feature-gated test (`#[cfg(feature = "quic")]`); `ci-local.sh` / `ci.yml` add a `--features quic` leg. | Correctness parity with the loopback/TCP gates is the bar — same as every prior C1 phase. Perf (QUIC's multistream/0-RTT advantages) is **not** asserted here (§18: integration tests hold correctness; perf is examples/benches). |

## Deliberate omissions (deferred, honest — not gaps)

| # | Deferred | Why |
|---|---|---|
| **D6** | **Real PKI / mTLS / peer-identity binding / cert rotation / ALPN policy.** Still S4-deferred *authentication*. The D3 cert authenticates nothing by design. | Cross-node *auth* needs the same distributed-trust work as cross-node capability delegation (S4 "explicitly OUT"); promoting it is its own spike. |
| **D7** | **Per-request QUIC streams, 0-RTT, datagram mode, connection migration, multistream congestion tuning.** The increment uses one long-lived bi-stream + the TCP framing. | These are QUIC's *performance* wins — justified by a **measured** need (§18), not anticipated. D4's reuse is the correctness-first floor; the optimizations layer on without touching the `PeerLink` seam. |
| **D8** | **QUIC as the default transport.** It stays opt-in (`--features quic`); loopback/TCP remain the dep-minimal default. | Consistent with D1/D2: minimal-by-default. Promotion to default is a separate call once auth (D6) and perf (D7) are real. |

## Status

**RESOLVED → BUILT & gated.** The decision (D1–D8) was resolved first,
then implemented exactly as planned (S4→C1-ph1/2, S5→T1, S6→phases):

- **D1/D2** — `quinn` 0.11 + `rustls` 0.23 (ring, pure-Rust) + `rcgen`
  0.13, all `optional = true` behind the off-by-default `quic` cargo
  feature; `girder-runtime`'s `quic` feature forwards into it. The
  default build is byte-for-byte the phases-1/2 dep set (verified: the
  full default `ci-local` is unchanged and green).
- **D3** — `quic::SkipServerVerify` + a per-listener `rcgen` self-signed
  cert; TLS 1.3-only configs built with an explicit ring provider (no
  process-global provider, no C toolchain on the runner).
- **D4** — `QuicEnd` reuses `datagram()`/`Envelope`/`MAX_FRAME`, the
  reader-demux, single-writer and `closed`-fast-fail verbatim from
  `TcpEnd`, over one role-acquired bi-stream (`open_bi` connector /
  `accept_bi` acceptor). New `PeerLink::Quic` variant + `From`, all
  `#[cfg(feature = "quic")]`; phases 1–2 and the runtime seam untouched.
- **D5** — `c1_two_nodes_request_reply_over_quic` (the same two-node
  assertions over a real QUIC connection) + transport unit tests
  `quic_concurrent_demux_round_trip` / `quic_connection_drop_fails_fast`.
  `ci-local.sh` + `ci.yml` gained a scoped `--features quic` leg
  (clippy `-D warnings` + tests) *after* the default gate.

Authentication (D6) and QUIC-perf — per-request streams / 0-RTT /
datagram / migration (D7) — and QUIC-as-default (D8) remain deferred
with rationale. The D2/D3 stance amendments are recorded in `DESIGN.md`
§0 changelog + §10.1/§11. **Nothing remains on C1 phase 3.**
