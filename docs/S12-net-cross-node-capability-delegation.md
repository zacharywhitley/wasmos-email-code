# S12-net — cross-node capability delegation (spike, RESOLVED → decline-by-rationale + mTLS substitute)

A spike in the same shape as S0–S11: *decision and scoped plan, not code*.
Section refs (§) point into `DESIGN.md`. This spike resolves the
"cross-node capability delegation" item S4 D5 ("explicitly OUT of the
first cut: per-node `CapTable`; needs a distributed protocol") and the
Phase-E2 line item ("Cross-node cap delegation + revocation").

## The question

Today the §9 Managed capability model is runtime-local: each `Runtime`
owns one `CapTable` (per-runtime `Arc<Mutex<CapTable>>` threaded through
`RoutingCtx`, A2). A capability handle minted on node A is meaningless
on node B — `WireMsg` payloads are opaque bytes; even if a handle's
integer crossed the wire, the receiving node's table has no entry for
it. Should we extend the model so a node-A actor can delegate authority
to a node-B actor, with revocation propagating?

## What pulls this back into scope

After C1 (loopback + TCP + QUIC) + S8 (peer-down) + S9 (remote actor
monitor) + S10 (supervised relocation) + S11 (membership + heartbeat),
the distributed track is *functionally* complete. Authentication is the
last meaningful gap: today `call_remote` over QUIC is encrypted
(self-signed cert) but **not authenticated** — S7 D3 stated this
explicitly ("substrate, not auth; real PKI/mTLS deferred"). A caller
expects "node A is who it says it is" only by way of "the link came up";
once up, any actor on either side can invoke any remote actor.

The cap-delegation framing assumes the answer is "**move authority to
the application layer**" — caps cross the wire, the host on the
receiving side validates them, every remote call carries an authority
witness. The alternative framing is "**keep authority at the transport
layer**" — mTLS pins peer identity, per-peer ACLs on `Runtime` decide
which actors a verified peer may invoke, no app-level cap crosses the
wire.

## Decisions

| # | Decision | Rationale |
|---|---|---|
| **D1** | **Cross-node capability *delegation* is decline-by-rationale.** The §9.2/§9.3 model — opaque `CapabilityId`, owner-bound handles, DFS revocation — is a *node-local* security construct by design: the table is in-process memory; ownership is bound to an `IncarnationId` (A2); revocation is a DFS over the table. None of those primitives generalise across nodes without a distributed protocol (consistent table replication or a quorum-backed authority service), which is well past the §15.2 line S11 closed ("no further distributed scope is planned"). | The "needs a distributed protocol" finding S4 D5 stated is structural, not incidental. Building it correctly requires: cross-node table consistency (otherwise revocation has windows where a remote holder still verifies), authoritative ownership (otherwise a malicious peer claims to own a cap), and partition behaviour (when nodes can't reach each other, are caps valid? if yes → security hole; if no → liveness hole). Each is research-shape, and none of S0–S12 solved them. The two-paragraph S4 D5 deferral was honest. |
| **D2** | **The genuine security gap (peer authentication) is solved at the *transport* layer instead — mTLS + per-peer ACLs.** This is what S7 D6-D8 named as deferred QUIC-perf work; the real headline is *peer identity*, not perf. mTLS pins which node we're talking to; a per-`Runtime` `PeerAcl` map says "node X may invoke actors {a, b}, may not invoke {c}". The §9 cap model stays node-local where it is well-defined; cross-node authority is *peer-scoped*, not *cap-scoped*. | Different mechanism for a different threat: caps protect *intra-process* actor-to-actor authority where the host owns memory; mTLS protects *inter-process* node-to-node identity where the host owns the link. Conflating them was always going to produce the distributed-cap-table problem. A per-peer ACL is **operationally** what a real deployment would write anyway ("service A on node 1 talks to service B on node 2") — caps' DFS-revocation generality is over-engineered for that. |
| **D3** | **The mTLS + per-peer ACL work IS in-scope and merges with E3 (S7 D6-D8).** Originally E3 was scoped as "QUIC perf + mTLS" — D2 here promotes mTLS from "TLS substrate" to the *actual* security boundary across nodes. Concretely: (i) real PKI/peer-identity verification (rcgen out of the substrate role, into authentication); (ii) `Runtime::set_peer_acl(NodeId, allowed: &[ActorName])` (or similar) consulted at `connect()`'s serve loop *before* routing the request into the local registry; (iii) `c1_remote_call_authorized_by_acl` + `c1_remote_call_denied_by_acl` gates. | Same code site as the existing S9 `@sub`/`@evt` intercepts — the request-arrived path is the natural ACL chokepoint. Peer identity is also the prerequisite for *any* future cap-delegation work, so the mTLS path is required regardless. |
| **D4** | **E2 is therefore *closed* by D1+D3, not built as originally framed.** The plan's "E2 build: cross-node cap delegation + revocation" item is withdrawn. The plan's "E3: mTLS + QUIC perf" item is **promoted** and *includes the cross-node authorization story* (D3). | Honest sequencing: the plan asked for a spike before code. The spike's answer is "don't build E2; the actual gap E2 was named for is solved cleanly by promoting E3." |
| **D5** | **Per-cap *within* a node stays full-strength (no regression).** §9.2 owner-bound caps, A2 incarnation-scoping, A3 typed `unauthorized`/`revoked` variants, A4 full delegation + DFS revocation all stand. D4 (the §9.3 source-portability shim) is unchanged. | Nothing about D1's cross-node decline weakens the node-local model. The full Managed model continues to apply within a single `Runtime`. |
| **D6 (anti-goal — explicit)** | **Capabilities will not cross the wire.** Stating it now so future work doesn't drift here ("just put the `u64` in the message" would silently re-open every problem D1 enumerates). A node-A actor cannot hand a cap to a node-B actor; if such authority is needed, it lives in the receiving node's local cap table or its peer ACL. | Same shape as the §2.3 non-goals: state the line before someone draws it implicitly. |

## Deliberate omissions (deferred / anti-goal — explicit)

| Item | Status | Why |
|---|---|---|
| Distributed CapTable (consistent table across nodes; revocation gossips) | Anti-goal-adjacent (D1) | Needs a research-shape distributed protocol; well past S11's principled boundary. |
| Caps inside `WireMsg` payloads (the "just put the integer in the message" approach) | Anti-goal (D6) | Silently re-opens every problem D1 enumerates — the integer is meaningless on the receiving table. |
| Per-actor mTLS identities (each actor a cert) | Out of scope for v1 | Operationally heavy; node-scoped mTLS (D3) is the right granularity for the deployment model. Re-evaluate if per-actor identity becomes a concrete need. |

## Status

**RESOLVED — decline-by-rationale; the gap E2 was named for is solved
by promoting E3 (mTLS + per-peer ACL).** The plan's E2 build item is
withdrawn. E3 absorbs the cross-node-authorization story. The C1
distributed track's principled boundary (S11) is preserved.
