# FC-0025 — Static Grant Declarations

- **Status:** Draft
- **Version:** 0.1
- **Depends on:** FC-0002, FC-0003, FC-0007, FC-0009, FC-0014
- **Enables:** admission-time verification without component execution

## Abstract

Extend the FC-0003 manifest schema with an optional
`static_grants` field: a canonical-CBOR map of interface identity
to grant description that declares a cookie's authoritative grant
set without requiring a runtime to execute the cookie's `authorize`
components. Verifiers that cannot execute components (WebAssembly
guests, embedded evaluators, admission controllers running in
resource-constrained environments) read the grants directly.
Runtimes that DO execute components MUST verify the components'
output matches the declaration or reject the cookie.

## Motivation

FC's grant model is component-driven: every `EffectiveGrant` in
`fortunecookie:authorization/grants` originates from an `authorize`
component's output, computed at execution time (FC-0005 Phase 6).
This is expressive — an authorize component can consult context,
timing, resource attributes, or the delegation chain when
producing grants — but it forecloses a class of consumers that
cannot instantiate wasm components at all.

The concrete case that motivated this RFC is the FortuneCookie
integration with the wasmos runtime (see
`wasmos/docs/adr/0002-fc-admission-integration.md`). fc-admission
is a WebAssembly guest that runs inside wasmos and needs to
verify workload tokens at admission time — before the workload
itself starts. Because fc-admission is itself a guest, it cannot
nest wasm execution to run the FC cookie's authorize components.
Without a way to read grants statically, fc-admission can verify
that a cookie's signature chain is genuine but cannot say what
the cookie authorises, which is the answer the admission
contract (`wasmos:admission/decision`) demands.

Adjacent motivations that surface once the mechanism exists:

- **Hot-path admission.** Even for hosts that CAN execute
  components, doing so on the critical path of every workload
  admission is expensive. A static declaration lets the
  admission decision run in microseconds rather than
  milliseconds.
- **Auditability.** A cookie whose grants are declared statically
  can be inspected and diffed without a runtime — `fc audit
  grants foo.fc` reads the JSON representation directly.
- **Deployment simplicity.** Policy cookies (top-of-chain
  authority artifacts) usually express a fixed menu. Requiring a
  wasm component to return a constant is ceremony without
  benefit.

The design keeps existing dynamic-authorize cookies working
unchanged. `static_grants` is optional; when absent, verification
proceeds exactly as before.

## Specification

### Manifest addition

Extend the `Manifest` record (FC-0003 §Manifest schema) with one
optional field:

```
static_grants: BTreeMap<InterfaceId, StaticGrant>  // optional; absent = "run authorize"
```

Where `StaticGrant` is a new record:

```
record StaticGrant {
    /// Operations authorised on this interface. Free-form strings per
    /// the interface's operation vocabulary (FC-0011 for standard
    /// interfaces; service-specific vocabularies for others).
    operations: Vec<String>,

    /// Typed narrowing constraints (FC-0009 §Narrowing constraints).
    /// Same shape as the `Constraint` variant already used by
    /// `Manifest::delegation_constraints`. Empty vector = "no
    /// narrowing beyond what the interface itself imposes."
    constraints: Vec<Constraint>,

    /// Optional resource discriminator — a stable string that
    /// distinguishes multiple grants of the same interface when the
    /// runtime materialises them (e.g. filesystem descriptor id, port
    /// number). None = "any / not applicable."
    resource: Option<String>,

    /// Optional wall-clock expiry (POSIX seconds). When present,
    /// narrower than or equal to Manifest::expires; a static_grant
    /// with expires_at > Manifest::expires is a manifest-error.
    expires_at: Option<i64>,
}
```

The `InterfaceId` key reuses the existing definition
(`fc_manifest::InterfaceId`) that `delegation_constraints`
already uses.

### Wire encoding

Canonical CBOR per FC-0014. The outer map is canonically sorted by
the encoded interface-id text (matching the sort rule already
established for `delegation_constraints`). Within `StaticGrant`:

- `operations` sorted lexicographically before encoding.
- `constraints` sorted per FC-0009 §Constraint canonical ordering.
- Optional fields omitted from the CBOR map when absent (not
  encoded as `null`).

Structurally-equal manifests round-trip to byte-identical CBOR.

### Verifier semantics

A verifier that receives a manifest with `static_grants` present:

1. **Uses `static_grants` as the authoritative grant set for this
   cookie.** No authorize component execution is required to
   determine what this cookie grants.
2. **Enforces the FC-0007 grant intersection rule against
   ancestors' static grants** when the ancestry chain also carries
   `static_grants`. A child declaring an interface, operation, or
   constraint the parent did not is a `manifest-error`.
3. **If both `static_grants` and authorize components are present**
   and the runtime executes the authorize components: the
   components' aggregated grant output MUST equal `static_grants`.
   A mismatch is a `manifest-error` — a cookie that says one thing
   statically and something else dynamically is inconsistent.
4. **If the runtime does not execute components** (fc-admission is
   the canonical case): `static_grants` is authoritative and
   authorize components are ignored for the grant decision. The
   components are still verified for signature integrity as part
   of the standard FC-0005 Phase 3 resolution pass.

A verifier that receives a manifest WITHOUT `static_grants`
present:

1. **Proceeds exactly as today.** Grants come from executing
   authorize components at FC-0005 Phase 6.
2. **Verifiers that cannot execute components** SHOULD reject the
   cookie with a distinctive error (`static-grants-required`)
   rather than fall through — silently returning no grants is a
   trust footgun.

### Interaction with delegation

Chains where every cookie carries `static_grants`:

- Grant intersection (FC-0007 §Grant intersection) applies to the
  static declarations directly. `G = intersect(G₁, G₂, …, Gₙ)`
  where each `Gᵢ` is the parent's `static_grants` map.
- Effective grants = the intersection of the chain's static
  declarations.
- Expiry: `min(expires_at across chain, min(Manifest::expires))`.

Chains where some cookies carry `static_grants` and some do not:

- Cookies with `static_grants`: use them.
- Cookies without: authorize components must run to compute
  their contribution.
- If a verifier cannot execute components AND any cookie in the
  chain lacks `static_grants`, the verifier MUST reject the chain.

This means a wasmos-policy cookie AND every workload token
below it need static declarations for fc-admission to accept the
chain. That's the intended shape for the wasmos integration —
tokens issued by FC's issuer will carry static declarations by
construction.

### Issuer obligations

An issuer (fc-issuer or equivalent) that emits a cookie with
`static_grants` MUST:

- Populate the map from the same source that would drive the
  authorize component's output — a static config or policy
  document. Divergence here is the "cookie says X statically,
  computes Y dynamically" bug the semantics rules out.
- Sort keys and constraints canonically before encoding.
- Set `expires_at` on any grant that intrinsically expires
  (short-lived caps, session-scoped grants); leave `None` for
  grants that live for the cookie's full lifetime.
- Verify that the declaration is a subset of the parent's
  declaration (if this is a delegate). Static declarations do
  not exempt an issuer from FC-0007 §Grant intersection.

### CLI surface

`fc issue` and `fc delegate` grow an optional
`--static-grants <path>` flag pointing at a JSON file with the
grant declarations. When provided, the resulting cookie carries
`static_grants`. See FC-0019 §CLI JSON schemas for the
`static_grants` JSON shape (parallel to the existing
`delegation_constraints[]` shape).

## Security considerations

**Trust in the declaration.** `static_grants` is part of the
signed manifest — the issuer's signature attests to what they
declared. A tampered `static_grants` invalidates the signature
and is caught by FC-0006 verification. This is the same trust
model as every other manifest field.

**Divergence between static and dynamic.** The v0.1 rule requires
authorize components (when both are present and run) to produce
grants equal to `static_grants`. This closes a rug-pull vector
where a cookie declares one thing statically for admission and
computes another thing dynamically for hot-path grants.

**Missing static grants + non-executing verifier.** A verifier
that cannot execute components MUST reject cookies without
`static_grants` (per §Verifier semantics). Failing closed here
prevents a subtle attack where an admission-only verifier
approves a cookie based on "no grants declared, so admission is
trivially safe" — which is the wrong reading.

**Static-only widening.** An issuer's tooling that generates
`static_grants` without cross-checking against the ancestry
could emit grants that widen. The v0.1 rule (§Interaction with
delegation) requires the intersection check at issuance and at
verification. Verifiers enforce this on parse.

**Constraint schema.** `Constraint` is a typed variant already
used by `delegation_constraints`. Reusing it means the vocabulary
questions (which keys, which types) are already answered by
FC-0009 + FC-0011. A new grant field would not need to reinvent
this.

**Downgrade attack.** A cookie holder cannot strip `static_grants`
from a cookie they hold — the manifest is signed, and re-signing
without the field requires the issuer's key. This is the standard
FC threat model.

## Open questions

- Should `static_grants` be REQUIRED for cookies whose chain
  root is a "policy" cookie? Currently optional; a future
  amendment could mandate presence for the root when a
  deployment declares itself admission-optimised. Deferred.
- Should `authorized_grants` be a better name than
  `static_grants`? "Authorized" reads clearly but conflicts with
  the WIT interface name (`authorizer`). Reader input welcome
  during draft review.
- Should `StaticGrant.resource` be a typed resource identifier
  (`interface-id`, `handle-id`, ...) rather than a free-form
  string? Deferred to whichever real deployment first needs a
  concrete resource discriminator.
- How does `static_grants` interact with `delegation_constraints`
  in the same manifest? Both narrow; the current model has them
  compose (delegation_constraints narrows a child's inherited
  grants; static_grants declares its own). A cookie carrying
  both should be well-defined — spec addition on next revision.

## References

- FC-0002 — Artifact Format (canonical CBOR envelope, signed
  payload).
- FC-0003 — Manifest Schema (target of the `static_grants`
  addition).
- FC-0007 — Delegation Semantics (grant intersection, chain
  verification).
- FC-0009 — Capability Grant Model (`EffectiveGrant`,
  `Constraint`, `InterfaceId`).
- FC-0011 — Standard Capability Vocabulary (operation names,
  constraint keys).
- FC-0014 — WIT → Canonical CBOR Mapping (wire encoding rules
  for maps, tuples, sorts).
- FC-0019 — CLI JSON Schemas (parallel structure for CLI JSON
  representation).
- `wasmos/docs/adr/0002-fc-admission-integration.md` — the
  admission integration that motivated this RFC.
