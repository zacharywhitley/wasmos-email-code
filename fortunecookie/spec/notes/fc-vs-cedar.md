# FC + Cedar

**Non-normative note.** This document explains the shape of a
potential Cedar bridge, why FC-0026 §Tier-2 defers it, and what
would move it into tier-1 alongside FC-0028's OPA bridge.

Unlike `fc-vs-biscuit.md` (peer capability format), Cedar is a
**policy engine** — the composition-class layer FC-0028 pins for
OPA applies to Cedar identically. The question this note answers
is not "FC vs. Cedar" but "why FC-0028 for OPA and not Cedar too?"

## The overlap with FC-0028 (OPA)

Cedar and OPA sit at the same layer in the FC-0026 substrate
model: composition-class bridges where the foreign engine runs
INSIDE an FC verify component. The bridge shape is identical:

- The WIT component exports `fortunecookie:core/verify` (FC-0004).
- The policy is embedded in the wasm at build time (FC-0002
  content-addressed integrity protects it — same argument as
  FC-0028 §Policy provenance).
- The bridge projects FC verifier context into the policy engine's
  input model.
- The policy engine returns `allow`/`deny`; the bridge lifts it
  into FC's `decision` variant.
- FC-0025 static_grants provide `input.grants[]` when present;
  otherwise the bridge's evaluation is the authoritative grant
  producer per FC-0005 Phase 6.
- FC-0007 monotonicity applies to policy output — a policy that
  emits grants outside `input.grants[]` is a bridge-side error,
  not a policy warning.

An `fc-cedar-bridge` crate would mirror `fc-opa-bridge`'s
structure line for line: same WIT world, same input schema,
same decision mapping, same content-addressed policy provenance.
The differences are in what runs inside the wasm.

## Where Cedar and OPA diverge

**Policy model.** OPA / Rego is a general-purpose logic language
where the authorization pattern is one of many patterns Rego can
express. Cedar is purpose-built for authorization — principal +
action + resource → permit/forbid, with native RBAC + ABAC
constructs (`in`, `hasTag`, hierarchical entities). Cedar
policies are more constrained; that constraint is a feature
(easier to reason about, formally verifiable) or a limitation
(hard to express non-authorization logic) depending on the use
case.

**Evaluator size.** Cedar's Rust evaluator is smaller than
regorus (Cedar's evaluation semantics are narrower). Both
compile to WASM cleanly; Cedar produces a smaller bridge
component. Not decisive at typical FC cookie sizes, but relevant
for constrained deployments where every KB in the verify graph
matters.

**Formal verification.** Cedar's semantics are proved in Lean —
Rego's aren't. For deployments where the authorization decision
must be argued for in a compliance context (financial services,
regulated healthcare), Cedar's formal foundation is a material
distinction OPA doesn't offer.

**Ecosystem posture.** OPA is the enterprise policy-as-code
default — heavy adoption across Kubernetes, service meshes,
CI/CD, general policy. Cedar is younger (2023) and concentrated
in AWS shops. Adoption is growing but not yet at OPA's scale.

**Language ergonomics.** Cedar's syntax targets policy authors
who don't want to learn Datalog. Rego (which Cedar consciously
positions against) requires deeper language investment. Teams
that have already invested in Rego stay with OPA; teams starting
fresh in an AWS-heavy environment often reach for Cedar.

## Why the defer

FC-0026 §Tier-2 defers Cedar for two reasons:

1. **Parallel maintenance surface.** OPA and Cedar bridges are
   90% identical mechanics with 10% divergence in the evaluator
   embed. Maintaining both from day one means every FC-0004 /
   FC-0025 / FC-0026 change gets tested against two composition
   bridges before ship. Landing FC-0028's OPA bridge first and
   proving the composition shape holds up in real deployments
   surfaces the shape questions once, not twice.
2. **Adoption evidence.** OPA is the enterprise default with an
   order-of-magnitude adoption lead. Building for OPA first
   maximises the "who benefits" answer per unit of maintenance
   cost. Cedar's adoption is real and growing but not yet at
   the scale where a bridge is the throttle on adoption.

The defer is **conditional** — not "we don't like Cedar" but
"OPA first proves the pattern; Cedar second reuses the pattern."

## What a Cedar bridge would look like

Nearly identical to fc-opa-bridge:

```
runtime/crates/fc-cedar-bridge/
  Cargo.toml          # cargo-component cdylib, cedar-policy dep
  wit/
    world.wit         # exports fortunecookie:core/verify
    deps/             # FC-0004 imports (context, grants, signatures, types)
  src/lib.rs          # embed compiled Cedar policy, project input,
                      # evaluate, lift decision

runtime/crates/fc-cedar-bridge-compile/
  Cargo.toml          # host-native compiler CLI
  src/main.rs         # cedar-policy syntax check → bundle into bridge.wasm
```

Input schema mirrors FC-0028 §Input projection, with one
translation: Cedar's evaluation model needs `principal`,
`action`, `resource` — not FC's `cookie` / `chain` / `grants`.
The bridge would either:

- **Project into Cedar's tri-part model**: FC issuer → Cedar
  `principal`; requested cap → Cedar `action`; workload target →
  Cedar `resource`; FC delegation chain + grants → context
  attributes. Semantically load-bearing — a shaped mapping only
  the bridge crate can pin.
- **Or: use Cedar's extension mechanism to model FC's decision
  space directly**. Cedar supports schema-defined entity types;
  a Cedar schema declaring `FcCookie`, `FcInterface`, etc. lets
  policies iterate FC state without the translation.

Which projection is right is a design question that only becomes
answerable when a real Cedar deployment is asking for a bridge.
Speccing it now (either shape) commits to a mapping that first-
users may find awkward.

## Pick-Cedar-if / Pick-OPA-if

Assuming both bridges exist and both work — the choice between
them for a specific deployment:

**Pick OPA if:**

- Your team already runs OPA elsewhere in the stack (K8s
  admission control, service-mesh policy, CI/CD gates). Reusing
  the mental model + policy library across FC and non-FC surfaces
  is worth more than the evaluator-size or formal-verification
  differences.
- Your policies express non-authorization logic (data
  transformation, aggregation, complex rule chaining). Rego's
  general-purpose nature is a positive here.
- You want the largest community and the most policy examples.

**Pick Cedar if:**

- Your deployment is AWS-heavy and Cedar is already the
  policy-language default for adjacent authorization surfaces
  (Verified Permissions, IAM policies expressed in Cedar).
- Formal verification of authorization semantics matters for
  your compliance posture.
- Your policies are strictly authorization (principal + action
  + resource) and don't benefit from Rego's programmability.
- Bridge component size matters (smaller evaluator).

**Run both** if a single deployment has multiple concerns —
FC-0028 §Interaction with FC-0025 and the general FC-0005
aggregation model both permit multiple verify components in one
cookie. A cookie could carry an OPA bridge for one interface
class and a Cedar bridge for another, aggregating decisions per
FC-0005 §Decision aggregation. This composition isn't yet
tested by any real deployment but the substrate permits it.

## Promotion criterion (mechanical)

Per FC-0026 §Tier-2, this defer is revisitable when **both** of
the following hold:

1. FC-0028 (OPA bridge) has landed a reference implementation
   AND at least one out-of-tree deployment has adopted it. The
   composition shape is proven under real load, not just spec.
2. An out-of-tree deployment reports that a Cedar bridge is
   blocking their adoption of FC, with specifics on the input
   projection shape they need (tri-part model vs. schema-defined
   entities).

The first criterion ensures we're not maintaining parallel
half-proven bridges. The second ensures we're building for real
users, not speculative ones.

If criterion 1 lands but criterion 2 doesn't, FC-0028 stays the
sole composition bridge and this defer stays permanent. That's
the acceptable outcome — a maintained OPA bridge with a
comparison note explaining Cedar is a better fit for some
deployments is stronger than a half-maintained bridge pair.

## References

- FC-0026 §Tier-2 — the governance context this note fulfils.
- FC-0028 — OPA / Rego bridge (the composition-class template
  Cedar would mirror).
- FC-0005 §Decision aggregation — how multi-bridge composition
  would resolve competing decisions.
- FC-0025 — Static Grant Declarations (input.grants[] source
  for either bridge).
- [Cedar Policy Language](https://www.cedarpolicy.com/) — the
  authoritative source for Cedar design decisions.
- [Cedar formal specification](https://github.com/cedar-policy/cedar-spec)
  — the Lean proofs referenced under "formal verification."
- Sibling note: `spec/notes/fc-vs-biscuit.md` — the peer-format
  comparison; different concern (Cedar is a policy engine,
  Biscuit is a capability format).
