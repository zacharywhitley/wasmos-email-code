# FC-0007 — Delegation Semantics

- **Status:** Draft
- **Version:** 0.3
- **Depends on:** FC-0002, FC-0003, FC-0005, FC-0006, FC-0009
- **Enables:** FC-0010

## Change Log

- **0.3** (2026-07-24) — Non-normative clarifications. Expanded
  §Externally-driven issuance from a placeholder to a concrete
  minimum-artifact shape (fields required on the child manifest,
  admissibility of the chosen signer, semantic equivalence with
  component-driven issuance). Added §Application: service-root
  delegating to an issuer service, walking through the
  service-publishes-policy-cookie / issuer-signs-children /
  service-verifies-chain pattern as an application of existing
  primitives — the addition is illustrative, not normative. No
  changes to encoding, ancestor resolution, cycles/depth,
  signature inheritance, component composition, grant
  intersection, delegation timing, revocation, or the trust
  model summary.

- **0.2** (2026-07-17) — Amendment landing WebMachine's proposed
  `delegation-result` shape from
  [`spec/notes/webmachine-integration.md`](notes/webmachine-integration.md)
  § 4.2. The `delegate` role now returns a record that carries
  `permitted-signers: list<principal>` (plural) and
  `permitted-scope-hints: list<scope-hint>` (plural) from day one, so
  that a parent MAY simultaneously authorise multiple downstream
  signers and multiple attenuation strategies without a later
  wire-schema break. Prose additions to §Component-driven issuance,
  §Delegation-result record, and a fortunecookie-side reference to the
  scope-hint enum declared by
  [`wit/broker/attenuation-broker.wit`](../wit/broker/attenuation-broker.wit).
  No changes to grant intersection, timing, or revocation semantics.
- **0.1** — Initial draft: delegation encoding, ancestor resolution,
  cycles/depth, signature inheritance, component composition,
  cross-cookie attribute imports, grant intersection, delegate
  issuance, and revocation.

## Abstract

This document specifies how a FortuneCookie **attenuates** into a child
cookie: how the child references its parent, how the parent's signatures
are inherited, how components compose across the chain, how effective
grants intersect, how cycles and depth are bounded, and how revocation
propagates. It also specifies the runtime path from a `delegate`
component's `delegation-result` (FC-0004) to a newly-issued signed
child cookie.

The delegation model rests on one non-negotiable property:

> Authority cannot increase. A delegate is always weaker than its
> parent.

## Motivation

Macaroons demonstrated that delegation as *attenuation* (adding caveats)
is far easier to reason about than delegation as *reissuance* (rewriting
a token). FortuneCookie inherits that intuition and expresses it in the
component-and-signature model:

- A holder that wants to attenuate a cookie issues a **child cookie**
  whose manifest references the parent by cookie id.
- The child's components extend the parent's — additional constraints,
  narrower grant descriptions, tighter expiry.
- The child is independently signed by the delegator.
- A verifier evaluates the child *and* the parent as a conjoint policy.

This is compositional: delegation of a delegation is just another
child, and the chain is a delegation DAG (in practice a chain, but the
model allows fan-out for issuance patterns like multi-party
attenuation).

## Delegation encoding

A delegate cookie carries a `delegation` record in its manifest
(FC-0003 §Delegation) with three fields:

- `parent` — the SHA-256 cookie id of the immediate parent.
- `via` — optional root-first list of ancestor cookie ids for compact
  verification. When present, the runtime SHALL verify that `via[-1] ==
  parent` and that every entry corresponds to a resolvable ancestor.
  When absent, the runtime reconstructs the ancestry by walking parents
  one at a time.
- `depth` — total length of the ancestry chain including the current
  cookie. The runtime SHALL reject when `depth` exceeds its configured
  maximum (default 8).

The child does **not** copy the parent's manifest. It references it by
cookie id and lets the verifier resolve and re-verify it. This keeps
delegate cookies small and lets revocation on the parent propagate
cleanly.

### Ancestor resolution

Ancestors resolve through the same channels as regular referenced
components (FC-0008): a runtime-configured cache, an OCI registry, a
CAS store, or an HTTPS URL. Ancestor artifacts SHALL be content-
addressed by their cookie id; unlike component references, there is no
mutable-tag concern because cookie ids are hashes by construction.

Runtimes SHOULD cache resolved ancestor cookies aggressively — a single
long delegation chain will resolve the same ancestor on every
verification.

### Ancestry hash

The `delegation-chain` hash surfaced to guests via
`fortunecookie:authorization/grants` is defined normatively in FC-0009
§Delegation-chain hash. FC-0007 inherits that definition without
modification.

## Cycles and depth

The runtime SHALL reject a manifest whose delegation chain contains a
cycle. Because ancestry is content-addressed (each ancestor is named by
its cookie id, itself the hash of that ancestor's manifest), the only
way to introduce a cycle is a hash collision on SHA-256 — the
`manifest-error` here is a safety net rather than a common failure
mode.

Depth is bounded by runtime configuration. Recommended default: 8. A
manifest whose `depth` exceeds the limit is a `manifest-error`; a
runtime whose ancestor walk reaches the limit before terminating
naturally is a `manifest-error`. Both surface distinctly from a policy
denial per FC-0005 § Failure semantics.

Rationale for a bounded depth: verification cost is linear in chain
length (every ancestor is re-verified), and unbounded depth is a
denial-of-service vector.

## Signature inheritance

A delegate is independently signed by the delegator. It does **not**
strip or replace the parent's signatures — the parent cookie retains
its own signature table, resolved and re-verified as part of ancestor
resolution.

Effective trust of the chain is the conjunction of the trust decisions
on each cookie in the chain:

- The **root** must be signed by a signer the verifier's bootstrap
  trust policy (FC-0006 §Bootstrap trust policy) admits.
- Each subsequent cookie must be signed by a signer the verifier
  admits under the same or a delegated-signer policy.
- If any cookie in the chain fails admission, the whole chain fails,
  regardless of how many downstream cookies were signed by strongly-
  trusted signers.

Delegated-signer policies MAY permit the parent cookie's issuer to
sign the delegate (a "self-delegation" pattern) without adding the
delegator to the top-level trust configuration. This is a runtime
configuration choice; FC-0007 does not mandate it.

## Component composition

The runtime evaluates the delegation chain by unioning the components
of every cookie into a single execution graph. Concretely, for a chain
`A₁ (root) → A₂ → … → Aₙ (delegate under verification)`:

1. Resolve every ancestor per §Ancestor resolution.
2. Verify every ancestor's manifest signature per FC-0006.
3. Verify every ancestor's referenced components per FC-0005 §Phase 3.
4. Union the components from `A₁ … Aₙ` into a single execution set.
5. Compose the graphs (see §Graph composition below).
6. Execute the composed graph per FC-0005.

Because the manifest's `components[]` array assigns a unique `name`
within a single manifest but not across manifests, the runtime SHALL
namespace component names by their originating cookie id when unioning.
The rendered name is `<hex(cookie-id)[..12]>:<name>`; issuers writing
`graph.edges` and `component-decl.consumes` MUST NOT rely on
cross-cookie name equality.

### Graph composition

Ancestry graphs union in the natural way:

- `graph.verify` from each cookie contributes to the aggregate
  `verify` list; verify order is: root's verifies first, then A₂'s,
  and so on, with the delegate's last.
- `graph.edges` from each cookie are merged. Cross-cookie edges are
  not permitted at 0.1 — an edge in a delegate's graph SHALL name only
  components declared in the delegate's own manifest. Cross-cookie
  *data flow* is expressed exclusively through `graph.imports` (see
  §Cross-cookie attribute imports).
- Attribute-producer conflicts across cookies (two ancestors both
  provide `com.example.department`) are `manifest-error` for the
  child, on the theory that a delegate should not silently rely on
  which ancestor "wins".

Rationale for forbidding raw cross-cookie edges: the composition would
require issuers of one cookie to know the internal names of another,
which breaks the "delegate without coordinating with the ancestor"
property. `graph.imports` restores that expressiveness under a
disciplined, explicit namespace.

### Cross-cookie attribute imports

A delegate that needs to consume an attribute produced by one of its
ancestors declares the dependency explicitly in `graph.imports`
(FC-0003):

```
graph:
  imports:
    - from: <cookie-id of the producing ancestor>
      key:  "com.example.department"
      as:   "com.example.parent-department"      # optional rename
```

Each `attribute-import` entry:

- **`from`** SHALL be the cookie id of an ancestor of the current
  cookie. The runtime verifies this by matching against the ancestry
  it has already resolved for delegation. An `attribute-import`
  naming a cookie id that is not in the ancestry is a
  `manifest-error`.
- **`key`** SHALL be an attribute key the named ancestor's components
  actually produce. If no component in that ancestor's manifest lists
  `key` in `component-decl.provides`, the entry is a
  `manifest-error`.
- **`as`** is the local attribute name the imported value is exposed
  under. Its shape is deliberately constrained:
  - When omitted, the import is exposed as
    `<hex(from)[..12]>::<key>`. The runtime constructs the prefix
    from the first 12 hex characters of `from`. This default
    guarantees that no imported attribute can silently shadow a
    local attribute name, and it makes the origin visible in
    audit logs.
  - When provided, it MAY be an unqualified name only if that name
    does not collide with any locally produced attribute in the
    delegate's manifest **and** does not collide with any other
    import. A collision is a `manifest-error`; the delegate must
    disambiguate by choosing a distinct name.

Runtime semantics:

- After ancestor verification (§Component composition), for each
  `attribute-import` entry the runtime SHALL look up the effective
  attribute-bag value for `key` in the ancestor's completed
  attribute bag and insert it into the delegate's attribute bag
  under the resolved local name (either `as` or the default prefix
  form).
- Imports are read-only from the delegate's perspective. A delegate
  component that lists an imported name in its own
  `component-decl.provides` is a `manifest-error`.
- Imports occur **before** any of the delegate's own producers run,
  so imported values are available to the delegate's producers,
  verifiers, and authorizers under normal graph-scheduling rules.
- If the ancestor's producer for `key` failed (returned empty
  attributes), the imported value is absent; the delegate's
  consumers observe `ctx.get(...) -> none` just as they would for a
  missing local producer.

Imports are strictly ancestor→delegate; a delegate SHALL NOT import
attributes from a sibling delegation branch (a cookie that is not an
ancestor). Because ancestry is a single directed path in version 0.1,
this restriction is naturally enforced.

The audit event for a materialised grant SHOULD include the resolved
local names and their `from` cookie ids so downstream tooling can
trace which attribute originated where.

### Verify aggregation

FC-0005 §Decision aggregation defines strict conjunction over the
concatenation of `V₁ … Vₙ` and `A₁ … Aₘ` (verify and authorize
projections). When a delegation chain is verified, the concatenation
extends to include *every* cookie's verifies and authorizes, root
first, then delegate last. Every ancestor's verify components must
agree to `allow` (or `abstain`) or the aggregate denies.

## Grant intersection

For grants, delegation is monotone attenuation. Formally, for chain
`A₁ → … → Aₙ` where each `Aᵢ` contributes an effective grant set
`Gᵢ`, the effective grants for the chain are

```
G = intersect(G₁, G₂, …, Gₙ)
```

where `intersect` operates on grants sharing an `interface-id`. For a
given interface identity present in every `Gᵢ`:

- `operations` is the set intersection.
- Each constraint is narrowed per its interface's narrowing predicate
  (FC-0009 §Attenuation rules; FC-0011 for the vocabulary).
- `expires-at` is `min` across the chain.

If any `Gᵢ` omits an interface identity that appears in `Gⱼ` for
`j > i`, the delegate has attempted to introduce authority its
ancestry did not carry. This is a `manifest-error` — the delegate's
`authorizer` output is rejected wholesale, not silently narrowed.

Concretely: a delegate SHALL emit only grants for interfaces its
parent already authorised. Adding a new interface to the grant set is
widening, which is prohibited.

The broker (FC-0010) executes this intersection at materialisation
time. See FC-0010 §Interaction with delegation.

## Delegation timing

Timing bounds compose:

- `issued` — the earliest of `min(A_i.issued)` and the delegate's
  `issued`. In practice the delegate's `issued` is always later than
  every ancestor's; enforcement is that the verifier's clock is at or
  after the maximum `issued` in the chain, subject to the configured
  skew.
- `not-before` — the maximum across the chain.
- `expires` — the minimum across the chain. A delegate CANNOT extend
  its parent's expiry.

A chain in which any cookie has expired renders the whole chain
expired. Runtimes SHALL reject expired chains at admission
(FC-0005 §Phase 2) rather than at aggregation.

## Issuing a delegate

Delegate cookies are issued in one of two ways.

### Component-driven issuance

A parent cookie's `delegate` component exports
`fortunecookie:core/delegate.delegate` (FC-0004). At delegation time
the runtime:

1. Instantiates the parent cookie and executes the graph as usual.
2. Invokes the `delegate` component and receives a
   `delegation-result` (see §Delegation-result record). The result
   carries both the *permissions* the parent grants over the shape of
   the child and the concrete *descriptor* fields the runtime uses to
   assemble the child:
   - `permitted-signers: list<principal>` — the set of downstream
     signer identities the parent authorises. See §Delegation-result
     record for the rationale.
   - `permitted-constraint-additions: list<constraint>` — the extra
     narrowing constraints the parent authorises the runtime to add
     to the child (subject to §Grant intersection monotonicity).
   - `permitted-depth: u32` — the maximum additional depth the parent
     permits below itself. The runtime clamps
     `child.delegation.depth` to `min(parent.depth + 1, parent.depth
     + permitted-depth)` and rejects a chain that would exceed either
     bound.
   - `permitted-scope-hints: list<scope-hint>` — which attenuation
     strategies the parent authorises for the child; see
     §Delegation-result record.
   - `additional-components: list<component-id>` — additional
     components to include in the child cookie, by id.
   - `config-overrides: list<config-override>` — additional
     constraint config for the child cookie.
   - `expires-at: option<posix-time>` — optional stricter `expires`
     for the child cookie.
3. Constructs a **draft child manifest**:
   - `version = 1`.
   - `issuer` = a runtime-configured delegator principal drawn from
     `permitted-signers`. When `permitted-signers` is empty the
     runtime SHALL reject the delegation as
     `parent-not-permitted`.
   - `issued` = the current clock.
   - `expires` = `min(parent.expires, result.expires-at)`.
   - `components` = `parent.components ∪ result.additional-
     components`, with `config-overrides` applied.
   - `delegation = { parent = parent-cookie-id, depth = parent.depth
     + 1 }`.
   - `metadata` = a runtime-configured audit envelope.
4. Signs the manifest with a runtime-configured delegator key whose
   principal appears in `permitted-signers`.
5. Assembles a `.fc` envelope per FC-0002.
6. Returns the envelope bytes to the caller of the delegation
   operation.

The runtime — not the guest — issues the cookie. A guest can *describe*
the child but never *sign* it; signing keys never cross the sandbox
boundary.

### Delegation-result record

The `delegate` role returns a `delegation-result` record (FC-0004,
kept in sync with `wit/core/delegate.wit`). Its v0.2 shape:

```wit
record delegation-result {
    /// Downstream signer identities the parent authorises. See
    /// prose below for why this is a list from day one.
    permitted-signers: list<principal>,

    /// Extra narrowing constraints the parent authorises the runtime
    /// to add to the child. Each entry is subject to the monotone
    /// attenuation rules in §Grant intersection.
    permitted-constraint-additions: list<constraint>,

    /// Maximum additional delegation depth the parent permits below
    /// itself. The runtime rejects a child whose depth would exceed
    /// either the configured maximum (§Cycles and depth) or the
    /// parent's `permitted-depth`.
    permitted-depth: u32,

    /// Attenuation strategies the parent authorises for the child.
    /// Case names mirror the enum in
    /// `wit/broker/attenuation-broker.wit`
    /// (`in-graph`, `same-host`, `cross-host`, `offline`).
    permitted-scope-hints: list<scope-hint>,

    // Descriptor fields carried over from the v0.1
    // `delegation-descriptor`.
    additional-components: list<component-id>,
    config-overrides:      list<config-override>,
    expires-at:            option<posix-time>,
}
```

The v0.1 shape wrapped a singular `delegation-descriptor` inside a
`variant delegation-result { ok(...), err(...) }`. v0.2 flattens the
record and lets the WIT function return `result<delegation-result,
explanation>` so the plural permission lists are always present on
the success branch. Runtimes that already handle the v0.1 shape MUST
migrate — because the crate versions are still 0.1.x and no external
consumer is pinned, this is a clean break rather than a compatibility
shim.

**Why `list<principal>` (plural).** A parent cookie almost always
grants authority to more than one downstream signer at once:

- A tenant root key (`did:web:controld.example`) and a scoped
  ephemeral key (`did:key:z6Mk…`) that the runtime rotates on a
  short cadence — the child SHOULD be acceptable when signed by
  either, so that key rotation never invalidates in-flight
  delegations.
- A federation configuration where the child is co-signed by both a
  primary issuer and a peer host acting as witness — both principals
  must appear in the same `permitted-signers` list, or the parent
  must issue a fresh delegation for each cosignature scheme.

A singleton `permitted-signer: principal` would force one of these
patterns to be encoded out-of-band (e.g. by having the parent's
`delegate` component enumerate a family of candidate results and
having the runtime probe until one succeeds). WebMachine's
integration note § 4.2 argues, correctly, that this is exactly the
sort of accidental structural asymmetry that becomes impossible to
remove once consumers depend on the singleton shape. The plural list
is strictly more expressive at zero cost: a policy that wants a
single signer emits `[signer]`, a policy that wants any of three
emits `[a, b, c]`, and a policy that wants to deny delegation
altogether emits `[]` — which the runtime treats as
`parent-not-permitted` per §Component-driven issuance.

**Why `list<scope-hint>` (plural).** The parent SHOULD be able to
authorise multiple attenuation *strategies* simultaneously without
committing to which one the guest will actually pick. For example:

- Permit `in-graph` (composition-only fastpath — cheap, no signing)
  AND `cross-host` (independently signed envelope) so that a child
  can be spawned locally OR handed to a sibling execd, at the
  guest's discretion.
- Permit `same-host` AND `offline` so that a locally-shared cell
  works with composition today but an operator archiving the same
  cookie to disk still gets a signed envelope.

A singleton `permitted-scope-hint: scope-hint` would force the
parent to pre-commit — the delegate would then have to negotiate
with the guest out-of-band ("I'll allow either, tell me which") or
issue two separate delegation results. Both patterns are
strictly worse than a plural list. The `scope-hint` enum
itself is normatively declared once, alongside its consumer, in
[`wit/broker/attenuation-broker.wit`](../wit/broker/attenuation-broker.wit)
§ `scope-hint`. `wit/core/delegate.wit` redeclares the enum locally
in v0.2 to keep the core WIT parseable in isolation (matching the
same choice made for `constraint` and `cookie-id` in the broker
WIT); the case names — `in-graph`, `same-host`, `cross-host`,
`offline` — are the normative identifiers regardless of which file
declares them. A future revision MAY switch to `use fortunecookie:
broker/attenuation-broker.{scope-hint}` once the broker package
becomes a reliable dependency for every core-WIT consumer.

**Wire-schema break avoidance.** WebMachine's proposal (§ 4.2 of
[`spec/notes/webmachine-integration.md`](notes/webmachine-integration.md))
frames the amendment as a schema-stability argument: *"extending a
wire schema later is often impossible; consumers built against a
singleton-shape can't be retrofitted to accept plural without
breaking their trust model."* FC-0007 v0.2 accepts that framing.
Because the delegation-result flows through the FC-0004 verifier
world and is CBOR-canonicalised per FC-0014, changing a singular
`permitted-signer` to a plural `permitted-signers` later would be
either a hard break (every consumer re-parses) or a compatibility
tag (every consumer branches). Shipping the plural shape today,
before any consumer pins the WIT, costs nothing and removes both
failure modes from the roadmap.

### Externally-driven issuance

A delegator SHALL be able to issue a child cookie without executing the
parent. The tooling for this — key management, envelope assembly,
signature generation — is out of scope for FC-0007 (an issuer SDK will
grow from `runtime/crates/fc-issuer` in FC-0012). What is in scope is
the resulting artifact: it SHALL be a valid `.fc` envelope per FC-0002
whose manifest satisfies every rule in this RFC.

Concretely, the minimum shape of an externally-issued child cookie is:

- `version = 1`.
- `issuer` = a principal that the parent's authorization surface admits
  as a downstream signer. In the component-driven path this comes from
  the parent's `delegate` component's `permitted-signers` output; for
  externally-driven issuance the delegator's tooling MUST have
  independent evidence that the chosen signer is admissible — either
  by having previously executed the parent's `delegate` component and
  cached the result, or by the verifier's delegated-signer policy
  (§Signature inheritance) permitting the signer without cookie-level
  authorization.
- `issued`, `not-before`, `expires` per §Delegation timing. `expires`
  SHALL NOT extend beyond the parent's.
- `delegation = { parent, depth = parent.depth + 1, via? }` per
  §Delegation encoding.
- `components`, `graph`, `grants` — any valid subset of what §Grant
  intersection and §Component composition permit relative to the
  parent. Grants that would widen ancestry are `manifest-error`.
- One or more signatures (FC-0006) from the chosen `issuer`'s key,
  covering the canonical CBOR encoding of the manifest per FC-0014.

An externally-issued cookie is indistinguishable from a component-driven
one at verification time. The distinction is operational — who
constructed the manifest and where the signing key lived — not
semantic. FC-0006 admission, FC-0007 chain verification, and FC-0009
grant intersection apply identically.

Externally-driven issuance is the natural fit for two operational
patterns FC-0007 supports but does not require a live parent runtime
for: **offline attenuation** (a holder narrows a cookie on an
air-gapped machine and hands it off) and **service-root issuance** (a
service publishes a static delegation cookie once, granting a downstream
issuer authority to sign children on its behalf — see §Application:
service-root delegating to an issuer service).

## Application: service-root delegating to an issuer service

FC-0007's primitives compose into an idiomatic pattern where a
**service** (e.g. a runtime, a data store, an API) delegates authority
to a separate **issuer service** to hand out per-workload or per-caller
tokens on the service's behalf. The service holds the root of trust;
the issuer holds only what the service delegated to it; every token the
issuer produces attenuates from the service's own grant set.

This is not a new mechanism — it is `delegate` component +
`permitted-signers` + §Grant intersection, applied to a service-root
parent. It appears here as an example because "service delegates to
issuer" is a specific application worth calling out explicitly, and
because the mechanics differ operationally (though not semantically)
from token-holder-attenuates-token-holder.

### Shape

Three artifacts, three signatures:

1. **`service-policy.fc`** — a root cookie signed by the service's
   own trust anchor (admitted by the verifier's bootstrap trust
   policy per FC-0006). Its grant set enumerates the capability
   **menu** the service is willing to see the issuer hand out. It
   contains a `delegate` component (this RFC §Component-driven
   issuance) whose `delegation-result` fixes:
     - `permitted-signers = [issuer-public-key]`
     - `permitted-depth` — how deep chains under this policy may go
       (typically 1 or 2)
     - `permitted-scope-hints` — usually `[offline]`, since child
       tokens are independently-signed static artifacts
     - `permitted-constraint-additions` — the extra narrowing the
       service authorises the issuer to apply
   The service publishes this cookie once and hands it to the issuer
   out-of-band during setup.

2. **`caller-token.fc`** — a per-caller child cookie signed by the
   issuer's key. Parent = `service-policy.fc`. Grants ⊆ the
   service-policy grant set (§Grant intersection enforces subset).
   The issuer produces these on demand, typically via externally-
   driven issuance (§Externally-driven issuance), one per caller or
   per session.

3. **The service's verifier** — at admission time, the service runs
   FC verification on `caller-token.fc`. The chain terminates at the
   service's own trust anchor (which the verifier's bootstrap trust
   policy admits by construction). Grants that fall outside the
   policy menu are rejected by §Grant intersection. Expired,
   revoked, or excessive-depth chains fail per the trust model
   summary.

The service's authority never leaves the service. The issuer holds a
scoped delegation, not a raw signing key with universal power. The
menu is expressed as the policy cookie's grant set — no separate
schema-publishing or vocabulary-discovery mechanism is needed
because the parent's grants already declare what the issuer may
attenuate down from.

### Why this pattern uses existing primitives without ceremony

- The **menu** is the parent's grant set. §Grant intersection
  enforces subset automatically; the issuer cannot hand out anything
  the service didn't authorise. No new "vocabulary" concept.
- **Audience separation** across multiple service deployments is
  automatic. Each service has its own trust anchor in its own
  bootstrap trust policy (FC-0006). A caller token whose chain
  terminates at service-A's anchor does not verify against service-B
  — service-B's bootstrap trust policy refuses roots signed by an
  anchor it doesn't hold.
- **Menu evolution** is standard FC lifecycle. The service signs a
  new `service-policy.fc`, optionally revokes the old one via
  FC-0013, and the issuer starts issuing children under the new
  policy.
- **Externally-driven issuance** is what the issuer uses to produce
  child tokens without re-executing the parent every time. The
  issuer runs the parent's `delegate` component once during setup,
  caches the resulting authorization envelope, and thereafter signs
  children directly per §Externally-driven issuance.
- **Non-goals still apply.** Cross-organisational delegation with
  different trust roots at each hop is deferred (§Non-goals). The
  service-and-issuer pattern stays inside a single trust root (the
  service's), with the issuer as an intermediate signer authorised
  by `permitted-signers` — comfortably inside the current model.

### Illustrative deployment: wasmos + FC issuer

The wasmos runtime (see the wasmos repository's
`docs/adr/0002-fc-admission-integration.md`) uses exactly this
pattern:

- `wasmos-policy.fc` is the service-policy cookie, signed by a
  wasmos deployment's trust anchor. Its grants enumerate the wasmos
  capability menu (`wasmos:storage/*`, `wasmos:network/*`, etc.).
- FC's issuer holds the delegation and produces per-workload
  `workload-token.fc` children on demand.
- wasmos runs an `fc-admission.wasm` component that verifies incoming
  workload tokens against the wasmos trust anchor. Because the
  grants in the child are already a subset of the wasmos-authored
  menu, no schema translation is needed at admission — the token's
  grants are natively in wasmos's own capability vocabulary.

## Revocation

Revocation propagates down the chain:

- **Parent expiration.** When any ancestor expires, the delegate is
  effectively expired regardless of its own `expires`.
- **Parent revocation.** When any ancestor's cookie id is revoked
  (§Revocation registry below), the whole chain fails admission.
- **Signer revocation.** When any signer in the chain becomes
  untrusted (FC-0006 §Signer rotation), that cookie's admission
  fails, and the chain along with it.
- **Delegate revocation.** Revoking the delegate leaves the parent
  intact but denies use of this specific delegate. Sibling delegates
  are unaffected.

The broker (FC-0010 §Revocation) invalidates any live capability
whose provenance traces to a revoked chain.

### Revocation registry

Revocation transport is normatively specified in **FC-0013**. FC-0007
requires only that the runtime consult a conformant revocation
registry — the concrete artifact format (`.fcrev`), CBOR schema,
signature model, freshness rules, and cache lifecycle are all
FC-0013's responsibility.

A runtime that cannot reach any revocation authority is in a
degraded state — FC-0013 §Freshness modes defines the two supported
behaviours (strict-revocation, permissive-revocation).

## Trust model summary

A delegate is accepted iff:

1. Every ancestor and the delegate itself pass FC-0006 host admission.
2. Every ancestor and the delegate itself pass FC-0005 verification
   (their `verify` and `authorize` components all `allow` under
   FC-0005 aggregation, with the chain treated as a single graph).
3. The delegate's grant set is a valid attenuation of the intersected
   ancestry grant set.
4. Depth is within the runtime's configured limit.
5. No ancestor is revoked, expired, or signed by an untrusted signer.

Any failure yields a distinctive error class (`manifest-error`,
`signature-error`, `resolution-error`, `execution-error`, or the
policy result of the composed graph) per FC-0005 §Failure semantics.
Delegation itself never contributes a novel error class.

## Non-goals

FC-0007 does **not**:

- Specify the **revocation transport**. That belongs to FC-0013
  (`.fcrev` signed sets over content-addressed distribution).
- Standardise **online delegation** (a live "may I attenuate?"
  request between holder and issuer). All delegation here is offline
  and produces a fresh signed artifact.
- Standardise **cross-organisational delegation** with different
  trust roots at each hop. The current model presumes each hop is
  trusted by the same policy at the verifier; a follow-on RFC will
  handle federated trust once we have concrete deployments.

## Open questions

- Should `not-before` and `expires` be enforced per-cookie or purely
  as the composed min/max? Per-cookie gives per-hop auditability;
  composed is simpler.
- Should FC-0007 mandate an audit event per delegation-chain
  verification, or is FC-0010's per-capability audit sufficient?
- How should a runtime handle a chain in which the delegate carries
  an `authorize` component but the parent does not? Under the
  current rules the delegate's grant is discarded (nothing to
  intersect with). A permissive alternative would treat the parent
  as authorizing the universe of grants it does not explicitly
  restrict — but that inverts monotonicity.
- `graph.imports` currently supports only ancestor→delegate imports,
  matching the single-parent chain model. Should a future revision
  permit sibling imports if delegation grows into a DAG in practice?

## References

- FC-0002 — Artifact Format.
- FC-0003 — Manifest Schema (§Delegation, `component-role`).
- FC-0005 — Execution Model (§Decision aggregation and grant
  integration, §Interaction with delegation).
- FC-0006 — Signature and Evidence Model.
- FC-0009 — Capability Grant Model (§Delegation-chain hash,
  §Attenuation rules).
- FC-0010 — Runtime Capability Broker (§Interaction with delegation).
