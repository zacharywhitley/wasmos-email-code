# FC vs. Biscuit / Macaroons

**Non-normative note.** This document explains where FortuneCookie
and Biscuit / Macaroons overlap, where they differ, and when to
pick which. It exists because FC-0026 §Tier-2 defers a
Biscuit-to-FC bridge — the promotion criterion is "an out-of-tree
deployment reports a bridge is blocking their adoption" — and
prospective adopters comparing the two ecosystems need a written
answer to *"why not just use Biscuit?"* before they can reason
about whether they'd need such a bridge at all.

## The overlap

Both are **delegable capability token formats**. Both:

- Sign the initial authority with a public-key cryptosystem.
- Support attenuation — a holder can create a further-restricted
  child token without contacting the original issuer.
- Verify offline: a resource server holding the root public key
  can accept a token whose chain traces back to that root, without
  a network round trip to the issuer.
- Model capability delegation as monotone narrowing — a child
  can never authorize more than its parent did.

The design instinct is the same: distributed authorization built
on signed, delegable, attenuatable tokens.

## The differences

### Attenuation model

**Biscuit** attenuates via **Datalog caveats**. A parent token
carries facts + rules; a child appends more restrictive facts.
Verification runs the composed Datalog program and checks that
the requested operation matches the resulting rule set.

**FortuneCookie** attenuates via **signed child envelopes**. A
parent cookie declares grants; a child cookie references its
parent's cookie-id and either declares narrower static grants
(FC-0025) or provides a WIT `authorize` component whose output
is monotone-narrower per FC-0007 §Grant intersection.

Implications:

- Biscuit's caveat language is a policy DSL. Expressive, but
  every consumer must ship a Datalog evaluator. Custom predicates
  (`time_before`, `resource_matches`) live inside the language;
  the language extends via built-in additions.
- FC's attenuation is data-driven (static declarations) OR
  code-driven (WIT components). Static declarations need no
  evaluator (fc-admission proves this — a wasm guest can consume
  FC-0025 without executing code). Component-driven attenuation
  uses whatever wasm-component-model-compatible language the
  component author picked.

Which is better depends on the deployment shape:

- Biscuit is more compact when the whole attenuation model
  reduces cleanly to a small Datalog fragment.
- FC is more compact when policy logic is heavyweight enough to
  benefit from a full language (WASM component) or when the
  operational answer is a fixed grant menu (FC-0025 static
  declarations).

### Type surface

**Biscuit** typing is at the Datalog fact level — facts have
positional string, integer, date, bytes, boolean, set arguments.
Rich enough for policy expression; not integrated with any host
API's own type system.

**FortuneCookie** typing is at the WIT interface level
(FC-0004 / FC-0011). A grant like `wasi:filesystem/types@0.2.6`
carries the WIT interface identity — the same identity the
runtime uses to bind imports. Constraints are typed variants
(`string-value`, `integer-value`, ...) that mirror the WIT
constraint vocabulary services declare.

Implications:

- Biscuit is host-API-agnostic. Same token format for any
  service; the service interprets the caveats.
- FC is host-API-aware. The token's grants name specific WIT
  interfaces the runtime is going to instantiate. This matches
  the substrate framing (FC-0026 §Positioning) — the token
  authorises what the runtime is *about to bind*.

For deployments where the authorization model already speaks in
WIT/Component-Model terms (wasmos-style runtimes, wasi-p2 hosts,
Cloudflare Workers with typed bindings), FC's typing avoids the
Datalog-to-WIT translation Biscuit deployments have to build
themselves. For deployments that don't run WebAssembly at all,
Biscuit's model has less impedance.

### Chain-of-trust primitives

Both are single-root by default and both support intermediate
signers. FC-0007 §Application: service-root delegating to an
issuer service formalises the "root delegates a scoped subset to
an issuer, issuer signs children with an authorised key" pattern
that both formats support in practice.

**Biscuit** uses one key per block — the root signs block 1;
whoever attenuates signs block 2 with their own key; block 3
signs block 3, and so on. Verification traverses the chain of
per-block signatures.

**FortuneCookie** uses signed cookies where each cookie references
its parent by content hash. A single cookie may carry multiple
signatures (co-signature scenarios) via its FC-0006 signature
table. Verification traverses the ancestor chain, re-verifying
each parent.

FC's model is heavier per hop (a full canonical CBOR envelope +
signature) but supports richer per-cookie surfaces (multiple
signers, WIT components, per-cookie metadata). Biscuit's model is
compact and adds one block per hop.

### Revocation

**Biscuit** does not include a revocation transport in the base
spec — deployments layer their own (usually a Redis-style block-id
allow/deny list). Newer revision drafts introduce revocation IDs
but consumption is deployment-specific.

**FortuneCookie** revocation is normatively specified in FC-0013,
with `.fcrev` signed revocation sets, freshness modes
(strict / permissive), and a canonical CBOR schema. FC-0024
formalises the transport + cache reference implementation.

Not a value judgement — Biscuit's slimmer scope is an intentional
"leave transport to deployments" choice. But if a deployment
wants a spec'd revocation story out of the box, FC ships it.

### Ecosystem posture

**Biscuit** is a small, focused capability-token library. The
Rust reference implementation is compact (~10K LOC), the
specification is one document, and the deployment target is
"anywhere a client sends a token to a server."

**FortuneCookie** is a broader capability substrate — 28 RFCs
covering artifact format, manifest schema, WIT interfaces,
execution model, signature model, delegation semantics,
capability grant model, standard vocabulary, runtime broker,
CLI, conformance suite, PKCS#11 support, static grant
declarations, external-system bridges, and more. The deployment
target is "wasm-component-model runtime + arbitrary consumers
via bridges."

Neither breadth is universally better. Biscuit's narrower scope
means less to learn, less to maintain, faster convergence on
"is this deployment stable." FC's breadth is what lets one
substrate serve multiple integration patterns (FC-native, FC-in-
JWT, FC-with-OPA) without each pattern reinventing signature
handling or delegation semantics.

## When each fits better

**Pick Biscuit if:**

- Your consumers are not WebAssembly runtimes and never will be.
- Your policy logic reduces cleanly to Datalog caveats.
- Your team already knows Biscuit or wants a minimum-viable
  capability-token deployment.
- You don't need a spec'd revocation transport (or are happy to
  wire your own).
- Token compactness matters more than typed integration with a
  runtime.

**Pick FortuneCookie if:**

- Your consumers include or will include WebAssembly-Component-
  Model runtimes (wasmos, wasi-p2 hosts, Cloudflare Workers with
  typed bindings) — FC's WIT-native typing avoids the
  Datalog-to-WIT translation.
- You want admission decisions that don't require executing
  policy code (FC-0025 static declarations enable wasm-guest
  admission controllers like fc-admission).
- You want a spec'd revocation transport out of the box (FC-0013 /
  FC-0024).
- You want to layer additional systems on top without reinventing
  signature + delegation semantics — FC-0026's bridges (JWT,
  OPA) reuse the same trust anchors and chain-of-trust primitive.
- You want a normative conformance surface (FC-0023) rather than
  a single reference implementation as the definition-of-conformant.

**Neither is a strict superset of the other.** A shop that adopts
Biscuit for one use case and FC for another has a coherent path
— each targets what it targets. The two formats compete less
than a surface reading suggests.

## What a bridge would look like

FC-0026 §Tier-2 named the smallest useful Biscuit bridge as an
**adapter class** (per FC-0026 §Bridge classification): accept a
Biscuit token as FC-equivalent input under an operator-configured
trust-anchor mapping, without translating the token's format.
The mapping declares "this Biscuit root key is admission-
equivalent to this FC anchor; caveats matching these predicates
project into these grant records."

The concrete shape only becomes meaningful once a real deployment
surfaces:

- Which Biscuit fact vocabulary the deployment uses (there's no
  fixed vocabulary in Biscuit spec; each deployment picks).
- Which FC interfaces the Biscuit caveats need to authorise.
- Whether the bridge needs to re-sign as an FC envelope (bridge
  becomes an issuer) or can present Biscuit tokens as first-class
  authority (adapter class per FC-0026).

Attempting to spec the bridge before a real deployment would
either be too generic (a giant mapping DSL nobody uses as-is) or
too specific (baked to one deployment's Biscuit vocabulary
irrelevant to others). Both fail the FC-0026 §Governance rule
about per-bridge RFC required — an RFC that satisfies no real
deployment is worse than no RFC at all.

## Promotion criterion (mechanical)

Per FC-0026 §Tier-2, this defer is revisitable when:

1. An out-of-tree deployment reports that a Biscuit bridge is
   blocking their adoption of FC.
2. The blocker includes specifics on what shape they need
   (adapter vs. translation, which fact vocabulary, which
   interfaces).

Speculative "someone might want this" does not clear the bar.
Until both criteria land, this document is the answer — read
this note, pick the format that fits your deployment, adopt
directly.

## References

- FC-0007 §Application: service-root delegating to an issuer
  service — the pattern both formats support in practice.
- FC-0013 — Revocation Semantics (the transport story Biscuit
  leaves to deployments).
- FC-0025 — Static Grant Declarations (the enabler for wasm-guest
  admission controllers Biscuit doesn't have an analog for).
- FC-0026 §Tier-2 — the governance context this note fulfils.
- [Biscuit specification](https://www.biscuitsec.org/) — the
  authoritative source for Biscuit design decisions.
- [Macaroons paper](https://research.google/pubs/pub41892/) — the
  original caveat-based capability model Biscuit descends from.
