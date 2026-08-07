# FC-0026 — External-System Integration Bridges

- **Status:** Reference
- **Version:** 0.1
- **Depends on:** FC-0004, FC-0006, FC-0007, FC-0009, FC-0025
- **Enables:** per-bridge RFCs (FC-0027 JWT bridge, FC-0028 OPA
  authorize component, and others as they arrive)

## Change Log

- **0.1** (2026-07-25) — Initial. Names FortuneCookie's positioning
  relative to the existing authorization ecosystem (JWT, OPA, Cedar,
  Biscuit / Macaroons, XACML), classifies each as tier-1 (build a
  bridge), tier-2 (defer pending demand), or tier-3 (skip), and
  documents the governance rules bridges follow. The RFC does not
  itself specify wire formats — subsequent per-bridge RFCs will.

## Abstract

FortuneCookie positions itself as the **signed authority +
delegation substrate** underneath existing authorization tools —
not as a replacement for them. JWTs stay the pragmatic wire format,
OPA and Cedar stay the enterprise policy engines, Biscuit stays a
peer capability format for shops that prefer it, and FC provides
the signed chain-of-trust primitive everything roots at. Bridges
are the primary consumption path for the first wave of adopters,
not migration ramps to FC-native operation.

This RFC pins that positioning, ranks five external systems by
integration priority, and documents the governance rules bridges
follow so the maintained bridge surface stays bounded even as
adoption grows.

## Motivation

A novel authorization format faces adoption chicken-and-egg: nobody
has FC-native infrastructure, so every prospective adopter must
rewrite something to try FC. Comparison narratives make the choice
worse — "FC vs. JWT" or "FC vs. Biscuit" frames FC as displacer,
which raises the migration cost bar.

Bridge-first positioning inverts the trade:

- **Deployment cost drops to zero.** A JWT-native REST API keeps
  its JWT infrastructure; an FC-in-JWT bridge lets an FC envelope
  ride inside a JWT claim without either side rewriting.
- **Policy tooling composes.** OPA users keep Rego; FC provides
  the signed input Rego evaluates. Neither layer rewrites the
  other.
- **FC's unique value stays visible.** The chain-of-trust
  primitive (signed, delegable, statically-declarable per
  FC-0025) is what FC does that nobody else does. Bridges let
  operators try that primitive without leaving the ecosystem they
  already have.

The substrate framing also matches FortuneCookie's internal design.
Every layer of the FC RFC family is composable — FC-0004's WIT
verifier world is agnostic about what the inputs mean; FC-0025 lets
verifiers that can't execute code still consume grants; FC-0007
delegates authority via signed subset envelopes without prescribing
what the authority *is*. Bridges are the outward-facing expression
of the same design instinct: give consumers the substrate; let
them keep their language.

## Specification

### Substrate positioning

FortuneCookie MAY be adopted at any of three integration depths.
The depth is a per-deployment operational choice — the same FC
runtime, verifier, and manifest schema serves all three:

1. **FC-native.** Producers issue `.fc` envelopes; consumers verify
   with fc-verify; grants surface via `fortunecookie:authorization/
   grants`. This is the surface FC-0001..FC-0025 have specified so
   far. First-class, no bridge required.
2. **FC-under.** Producers issue `.fc` envelopes; consumers receive
   an existing wire format (JWT, Biscuit-native) that carries the
   FC envelope as an opaque payload. A **wrapping bridge**
   preserves FC semantics end-to-end; the consumer's existing
   protocol stack doesn't have to change.
3. **FC-projected.** Producers issue `.fc` envelopes; consumers
   receive their existing wire format populated *from* the FC
   envelope's effective grants. A **projection bridge** is lossy —
   constraints and delegation-chain metadata may not survive — but
   lets FC-derived authority reach consumers that have no bridge
   awareness at all.

Bridges are the mechanism for depths 2 and 3. Each bridge belongs
to one of four classes.

### Bridge classification

- **Wrapping** — the foreign wire format carries the FC envelope
  as an opaque payload. Semantics-preserving. Example: an FC
  envelope in a JWT claim, verified by extracting the claim and
  running fc-verify.
- **Projection** — the FC envelope's decision surface is rendered
  into foreign shapes. Lossy in one direction (FC → foreign) or
  the other (foreign → FC). Example: FC effective grants →
  OAuth `scope` string.
- **Composition** — the foreign system runs *inside* an FC
  verifier component. FC provides the signed input; the foreign
  system decides on top. Example: an OPA-Rego evaluator compiled
  to WASM, exported as a `fortunecookie:core/verify` component
  that consults trusted-signer state and returns `allow`/`deny`.
- **Adapter** — a foreign wire format is treated as
  FC-equivalent under an operator-configured mapping. The
  foreign token is not translated to an FC envelope; instead the
  FC runtime consumes it directly via an alternative
  trust-store hook. Highest risk of semantic drift; use only
  when translation is impractical.

Each bridge RFC declares which class it inhabits and pins the
mapping rules explicitly.

### Tier-1 — build

RFCs planned in the immediate horizon:

- **FC-0027 (planned) — JWT / OAuth bridge.** Both wrapping and
  projection variants. Wrapping: standard JWT with an
  `fc-envelope` claim carrying base64-encoded envelope bytes;
  resource servers extract and run fc-verify. Projection: verified
  FC effective grants → OAuth `scope` (space-separated interface
  identifiers) + custom claims for typed constraints. Priority:
  every REST API on Earth speaks JWT. Reach is the reason to build
  this first.
- **FC-0028 (planned) — OPA authorize component.** A composition
  bridge: Rego evaluator compiled to a `fortunecookie:core/verify`
  component. FC provides the signed authority input; the operator's
  existing Rego policies decide *whether* on top. Ships without
  displacing any Rego a shop already runs. Priority: OPA is the
  enterprise default for policy-as-code and the composition shape
  is FC-native.

Both are Reference RFCs. Neither changes FC-0004..FC-0025 wire or
semantic contracts.

### Tier-2 — defer, revisit on demand

RFCs deliberately not planned now:

- **Cedar.** Same composition shape as OPA. Cedar is younger and
  concentrated in AWS shops; adoption doesn't yet justify the
  parallel maintenance surface. Promote to tier-1 when either
  (a) FC-0028 lands and the pattern is proven, and (b) an
  external Cedar deployment surfaces requirements.
- **Biscuit / Macaroons.** Same layer as FC (delegable capability
  tokens); a translation bridge invites "why not just use Biscuit?"
  positioning drift. If a real Biscuit-first deployment surfaces,
  the smallest useful shape is an **adapter** class bridge: accept
  Biscuit tokens as FC-equivalent input under an
  operator-configured trust anchor mapping, without translating
  formats. Until then, publish a comparison note (`spec/notes/
  fc-vs-biscuit.md`) rather than a bridge RFC.

The promotion criterion: an out-of-tree deployment reports that a
tier-2 bridge is blocking their adoption, with specifics on what
shape they need. Speculative tier-1 promotion doesn't clear this
bar.

### Tier-3 — skip

- **XACML.** Nobody is doing greenfield XACML in 2026. Existing
  XACML deployments are locked in and will either rip out XACML
  entirely (in which case they migrate to something modern
  regardless of FC bridges) or stay put (in which case a bridge
  they'll never enable is dead weight). Skip.

If a real-world XACML shop surfaces with a genuine bridge need,
this decision is revisitable — but as a special-case adapter, not
a full projection bridge.

### Governance

The maintained bridge surface is bounded by these rules:

1. **Bridges are Reference status.** Every bridge RFC ships with
   `Status: Reference`. Reference status makes it explicit that
   the bridge documents *this* reference implementation's shape —
   an alternative implementation MAY implement the same bridge
   differently without breaking FC conformance. See
   `spec/README.md` § Reference for the full definition.
2. **Per-bridge RFC required before ship.** No bridge lands as
   pure code — the wire format, mapping rules, and open questions
   MUST appear as an FC-NNNN RFC first. This keeps the semantic
   commitments explicit and reviewable.
3. **Tier-1 cap: two bridges initially.** JWT and OPA. Adding a
   third to tier-1 requires either (a) an existing tier-1 bridge
   deprecating, or (b) an explicit governance decision documented
   in a follow-up amendment to this RFC.
4. **Reverse-flow (foreign → FC) is opt-in per bridge.** A JWT
   bridge doesn't imply a JWT-to-FC translator ships in the same
   RFC. Reverse-flow gets its own §Specification section per
   bridge RFC, or a separate RFC, so the trust boundary shift is
   visible.
5. **No bridge amendment breaks the WIT-normative surface.** A
   bridge that would require a change to FC-0004 through FC-0011
   (the normative surface) blocks on the underlying RFC's
   amendment cycle before the bridge can proceed.

### Non-scope: substrate integrations

The four bridge classes above (wrapping, projection, composition,
adapter) all translate an external token or policy format into
FC-shaped decisions, or vice versa. FortuneCookie can also
participate in an inverse arrangement: the FC verify pipeline is
compiled as a component and plugged into another execution
substrate that consumes admission or authorization decisions
natively through a substrate-defined interface. That arrangement
is a **substrate integration**, not a bridge, and falls outside
this RFC's taxonomy.

The distinguishing property is direction. A bridge (per this RFC)
sits between FC and a foreign *token or policy format* — the
bridge's job is to translate one into the other. A substrate
integration crosses no format boundary: the far side is a runtime
that has already agreed to consume FC-shaped decisions via a WIT
interface *it* defines, with FC's verify pipeline exported as a
guest component conforming to that interface. The reference
example is `runtime/crates/fc-admission-component/`, which exports
`wasmos:admission/control@0.1.0` for consumption by wasmos as its
admission controller. See `spec/notes/wasmos-integration.md` for
the FC ↔ wasmos case, including its relationship to wasmos's
separate ADR-0021 native capability-authority surface.

Substrate integrations do NOT go through this RFC's tier
promotion process (§Tier-1, §Tier-2, §Tier-3). The promotion
criteria — external-token adoption pressure, translation-mapping
stability, per-bridge governance caps — presuppose a foreign
token format on the far side and are inapplicable when no
translation is happening. Governance of a substrate integration
lives with the substrate that defines the interface (in the
wasmos case, wasmos's own ADR-0002); FC contributes the component
implementation and the load-bearing RFC dependencies (FC-0006,
FC-0007, FC-0025). A substrate integration is not a fifth bridge
class and does not amend the four-class taxonomy above.

### Non-goals

- FC-0026 does NOT specify any bridge wire format. That is per-
  bridge RFC territory.
- FC-0026 does NOT commit to bridges beyond the tier-1 pair. The
  tier-2 defer and tier-3 skip decisions are reversible under the
  documented criteria; the RFC pins current-state judgement, not
  a permanent roadmap.
- FC-0026 does NOT establish FC as the "one true" authorization
  format. The substrate framing explicitly acknowledges peer
  formats (Biscuit) and complementary layers (OPA, Cedar) as
  legitimate long-term co-inhabitants of the ecosystem.

## Security considerations

**Bridges are trust boundaries.** Every bridge sits between two
trust models — FC's typed chain-of-trust on one side and the
foreign system's own model on the other. Bridge RFCs MUST name
the trust-boundary transition explicitly: what the FC side
guarantees, what the foreign side assumes, and what the bridge
promises about the correspondence.

**Projection is one-way lossy.** A projection bridge (FC →
foreign) rendering typed FC constraints into a coarser foreign
shape (e.g. FC constraint `path=/allowed/*` → OAuth scope
`fs.read`) MUST document the loss. Consumers of the projected
shape cannot re-derive the original constraints; a foreign
consumer authorising against the projection is operating on a
weaker signal than an FC-native consumer would.

**Wrapping preserves but does not enforce.** A wrapping bridge
(FC envelope in JWT claim) preserves FC semantics end-to-end IFF
the resource server actually verifies the wrapped envelope. A
server that reads the JWT's own claims but never opens the FC
envelope has a shaped-but-empty guarantee. Bridge RFCs MUST
distinguish "the envelope is present" from "the envelope has
been verified" in their consumption model.

**Delegation preservation across bridges.** FC's delegation
chain is meaningful; a projection to a foreign format that
collapses depth (e.g. rendering only the leaf grant's scope,
dropping the ancestor cookie identities) loses audit
attribution. Bridge RFCs SHOULD preserve chain metadata where
the foreign format permits (custom JWT claims, OPA data
inputs) even when the primary consumption path doesn't consume
it.

**Trust anchor sharing.** Deployments that adopt more than one
bridge (a shop with both FC-in-JWT for public APIs and an
OPA-composition FC controller for internal services) SHOULD
share trust anchors so a rotation is one operation rather than
per-bridge. The reference `fc-issuer` + trust-store shapes
already support this; bridge RFCs MUST NOT introduce per-bridge
trust-store forks.

**Adapter class carries the most risk.** An adapter bridge that
accepts a foreign token as FC-equivalent without translation
depends entirely on the operator's mapping being correct. A
misconfigured adapter authorises whatever the foreign token
authorises regardless of what FC's semantics would have said.
Bridge RFCs of adapter class MUST include an explicit
"misconfiguration failure modes" section and a recommended
audit-trail requirement so operators can retrospectively
detect drift.

## Open questions

- **Cross-bridge verification.** If a token arrives at an FC
  runtime having traversed multiple bridges (FC-native → JWT
  wrap → OAuth exchange → JWT wrap → FC-native), the effective
  trust chain may have hidden hops. Do bridges need to record
  their traversal in the FC envelope's metadata? Deferred until
  a real multi-hop deployment surfaces.
- **Reverse-flow trust semantics.** When a foreign token
  (JWT, Biscuit) is translated *into* an FC envelope, what
  trust status does the resulting FC envelope carry? Options:
  (a) fully-signed if the bridge signs with an FC key it
  controls (bridge becomes an issuer); (b) unsigned/advisory
  (bridge produces a hint, not an authority); (c) chain-of-
  custody with the original token attached (verifier sees both).
  Each bridge RFC picks one; harmonisation across bridges is a
  follow-up.
- **Tier-2 promotion mechanism.** The promotion criterion is
  "an out-of-tree deployment blocks on this." Who tracks the
  blockers? A GitHub issue label? A `spec/notes/bridge-demand.md`
  log? Both? Deferred; will settle once the first tier-2
  request lands.
- **What counts as "wrapping" vs "adapter"?** The boundary case
  is a foreign token whose payload IS a valid FC envelope. If
  the runtime unwraps and verifies, it's wrapping; if the
  runtime accepts the foreign token's authority without opening
  the payload, it's an adapter. Bridge RFCs MUST name their
  class in the header so readers can tell without reading the
  full spec.
- **Bridge deprecation.** Reference status makes bridges soft-
  breakable, but a bridge with real adopters isn't cheap to
  deprecate. What's the minimum deprecation notice? What's the
  minimum concurrent-version-support window? Deferred to first
  deprecation.

## References

- FC-0001 — Architecture Overview.
- FC-0004 — Standard WIT Interfaces (the verifier world OPA
  bridges compose into).
- FC-0006 — Signature and Evidence Model (the trust anchor
  bridges share).
- FC-0007 — Delegation Semantics (the chain wrapping bridges
  preserve).
- FC-0009 — Capability Grant Model (the grant shapes projection
  bridges render).
- FC-0025 — Static Grant Declarations (lets wrapping bridges
  ship FC envelopes to verifiers that cannot execute
  authorize components).
- FC-0007 v0.3 §Application: service-root delegating to an
  issuer service — the same pattern bridges reuse when a
  foreign system is authorised to issue on FC's behalf.
- `spec/README.md` §Reference — status semantics bridges inherit.
