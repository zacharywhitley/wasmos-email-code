# FC-0028 — OPA / Rego Bridge

- **Status:** Reference
- **Version:** 0.1
- **Depends on:** FC-0002, FC-0003, FC-0004, FC-0005, FC-0006,
  FC-0007, FC-0009, FC-0025, FC-0026
- **Enables:** FC deployments whose authorization logic is already
  expressed in Rego to keep their Rego policies unchanged

## Change Log

- **0.1** (2026-07-25) — Initial. Specifies the composition-class
  bridge FC-0026 §Tier-1 committed this RFC to: a WebAssembly
  component that exports `fortunecookie:core/verify` (FC-0004),
  embeds a compiled Rego policy, evaluates the policy against
  FC verifier context on each admit, and returns an FC decision.

## Abstract

OPA is the enterprise default for policy-as-code. A shop that has
existing Rego rules should not have to translate them to consume
FC-derived authority. FC-0028 defines an FC verify component that
embeds a compiled Rego policy, projects FC verifier context into
Rego's `input` document, and lifts the policy's decision back into
FC's decision variant. The policy runs inside the same signed +
integrity-checked component the rest of FC's verify graph runs
in — an operator swapping a Rego policy for a different one
publishes a new component with a new digest, and every FC-0002
integrity check enforces the swap.

The bridge is a **composition** class bridge per
FC-0026 §Bridge classification: FC provides the signed input, OPA
decides on top. FC-0028 does not displace any Rego a shop already
runs; it just changes what the `input` document contains.

## Motivation

Policy-as-code adoption tracks OPA + Rego at scale. Two operational
patterns predominate:

- **Standalone OPA** — a sidecar daemon consulted per request via
  HTTP. Widely deployed; the enforcement path is a network hop.
- **OPA-embedded** — Rego compiled to wasm and evaluated in-process.
  Increasing in adoption; latency wins are significant.

Either pattern can consume FC-derived authority if the FC decision
context (verified signers, delegation chain, effective grants) is
available as `input`. FC-0028 targets the embedded pattern because:

1. It composes cleanly with FC's existing FC-0004 verify component
   surface — no network hop, no new host import.
2. It matches FC's own trust model — the policy is part of the
   signed manifest; a compromised policy can't slip past FC-0002
   integrity.
3. The evaluated-in-process pattern is where OPA is heading; the
   sidecar pattern can adopt this bridge as a follow-up (reverse-
   flow style — a sidecar OPA that treats FC envelopes as policy
   input).

The reference component uses `regorus` (a native Rust Rego
evaluator) so no Go/CGo dependency enters the FC guest surface.
Deployments that prefer the OPA-official wasm build MAY substitute
it — the FC-side contract is what this RFC pins, not the specific
evaluator implementation.

## Specification

### Component shape

An OPA bridge is a WebAssembly component with world:

```wit
world fc-opa-bridge {
    // Standard FC-0004 verify export.
    export fortunecookie:core/verify;

    // Read-only ctx access for the input projection.
    import fortunecookie:core/context;
    import fortunecookie:core/types;
    import fortunecookie:authorization/grants;
    import fortunecookie:evidence/signatures;
}
```

The component:

1. Exports `verify: func(c: borrow<ctx>) -> decision` per FC-0004
   §Verifier world.
2. Reads FC verifier context via the imported interfaces —
   signatures, effective grants staged so far, cookie
   metadata — projecting them into a Rego `input` document
   (§Input projection).
3. Evaluates the embedded Rego policy against the input.
4. Lifts the Rego result back into an FC `decision`
   (§Output mapping).

The Rego policy is **embedded** in the component — compiled into
the wasm during `fc-opa-bridge-compile` (§Toolchain) so that:

- The policy travels with the component through FC-0008 component
  distribution.
- Policy changes require a new component with a new
  content-addressed digest — FC-0002 integrity is what enforces
  the "the policy shipped is the policy that runs" invariant.
- The FC cookie's signature chain protects the policy the same
  way it protects any other component; no separate "policy-
  signing" concept is needed.

### Input projection

The Rego `input` document is a JSON object populated from FC
verifier context. Field names + shapes are pinned; policies rely
on this schema.

```json
{
  "cookie": {
    "id": "sha256:...",
    "issuer": {"scheme": "did:web", "value": "issuer.example"},
    "issued": 1789430400,
    "not_before": null,
    "expires": 1789434000
  },
  "chain": [
    {"cookie_id": "sha256:...", "issuer": {"scheme": "did:web", "value": "..."}}
  ],
  "signatures": [
    {
      "signer": {"scheme": "did:web", "value": "signer.example"},
      "algorithm": "ed25519",
      "trusted": true,
      "verified": true
    }
  ],
  "grants": [
    {
      "interface": "wasi:filesystem/types@0.2.6",
      "operations": ["read"],
      "constraints": [
        {"kind": "string-value", "key": "root", "value": "/allowed"}
      ],
      "resource": null,
      "expires_at": null
    }
  ],
  "attributes": {
    "com.example.tenant": "acme"
  },
  "now": 1789432000
}
```

Field mapping:

| `input.` field           | Source                                                            |
|--------------------------|-------------------------------------------------------------------|
| `cookie.id`              | `Verification::cookie_id` (hex, `sha256:` prefixed)               |
| `cookie.issuer`          | `Manifest::issuer` split into `{scheme, value}`                   |
| `cookie.issued`          | `Manifest::issued`                                                |
| `cookie.not_before`      | `Manifest::not_before` or `null`                                  |
| `cookie.expires`         | `Manifest::expires` or `null`                                     |
| `chain[]`                | `Verification::delegation_chain` — root first, immediate parent last (empty for root cookies) |
| `signatures[]`           | `Verification::signatures.entries` cross-referenced with `trusted_signers` / `verified_signatures` indices |
| `grants[]`               | Either the effective grants materialised by prior verify nodes OR `Manifest::static_grants` (FC-0025) when present |
| `attributes`             | FC-0009 attribute bag exposed via `ctx.all()` |
| `now`                    | `Verifier::now()` — the wall-clock the verifier was built with    |

`grants[]` prefers `static_grants` when present per FC-0025
§Verifier semantics — the bridge cannot execute prior authorize
components any more than fc-admission-component can, so it needs
the same static declaration to reason about pre-decision grants.

### Output mapping

The Rego policy MUST define a rule `allow` (boolean) and MAY
define `deny[msg]` (set of strings) and `grants[]` (array of
grant objects narrower than or equal to `input.grants[]`).

Lift into FC decision:

- `allow = true` and no `deny[msg]` entries → `Decision::Allow`
- `allow = false` OR any `deny[msg]` entries → `Decision::Deny(reason)`
  where `reason` joins the `deny[msg]` strings with `"; "`. If
  `deny[msg]` is empty and `allow` is false, reason is
  `"policy allow rule evaluated to false"`.
- Policy evaluation error (parse, type mismatch, undefined rule) →
  `Decision::Abstain` — the bridge falls through to the next
  verifier in the FC-0005 aggregation. Errors are logged via
  `ctx.log()` for operator visibility.

If the policy emits `grants[]`, the bridge attenuates the FC
effective grant set to that subset. Grants NOT in the policy's
output are dropped from the downstream cap set. The bridge does
NOT widen — a policy-emitted grant not present in `input.grants[]`
is a `Decision::Deny` (Rego policy widening is a policy bug the
bridge surfaces rather than silently accepts).

### Toolchain

Deployments produce a bridge component per policy via a compiler
CLI:

```
fc-opa-bridge-compile --policy policy.rego --out bridge.wasm
```

The compiler:

1. Loads the Rego source file(s).
2. Parses + type-checks against the pinned `input` schema so
   evaluation errors are caught at build time when possible.
3. Emits a wasm component with the policy embedded — either as
   Rego source read by an in-guest regorus, or (future work)
   as a pre-compiled Rego IR shipping alongside a slimmer
   evaluator.
4. Populates the component's provider-manifest (FC-0002 § Component
   distribution) with the policy digest so operators can audit
   what policy is in the wasm without unwrapping it.

The compiled component is then referenced by an FC cookie as any
other verify component — `role: "verify"`, `source: {embedded: ...}`
or an OCI reference — and the FC issuance flow signs the manifest
that includes it.

### Interaction with FC-0025 static_grants

A cookie carrying `static_grants` (FC-0025) already declares its
grants statically. An OPA bridge in the same cookie sees those
grants as `input.grants[]` and MAY narrow them further via its
own `grants[]` output. It MAY NOT widen them — the bridge's
policy runs UNDER the static declaration, not beside it.

A cookie WITHOUT `static_grants` and WITH an OPA bridge in the
verify graph pushes grant-set materialisation into the bridge
itself. The bridge's policy is now the authoritative grant
producer; FC-0005 Phase 6 aggregation surfaces the bridge's
`grants[]` output as the cookie's effective grants.

This gives operators three shapes to choose from:

- **Static-only** (`static_grants` set, no OPA bridge) — grants
  are declared at issuance; no code runs at verify time. Cheapest
  admission path; matches fc-admission-component's design.
- **Bridge-only** (no `static_grants`, OPA bridge present) —
  grants come entirely from Rego evaluation. Most expressive;
  requires the bridge to run at every verification.
- **Static + narrow** (both present) — declaration bounds what the
  bridge can grant; bridge attenuates further based on request
  context. FC-0025's equivalence check (`Manifest::
  verify_static_grants_match`) applies to the bridge's output.

### Reference implementation

`runtime/crates/fc-opa-bridge/` — cargo-component cdylib crate.
Uses `regorus` as the embedded Rego evaluator. Sibling crate
`runtime/crates/fc-opa-bridge-compile/` provides the CLI compiler.

Neither ships in FC-0028 v0.1 as normative code — the RFC pins
the wire contract; the reference implementations follow when a
deployment surfaces the need. Until then, deployments MAY hand-
build compliant bridges by generating the wasm through any
Rego-to-wasm pipeline that honours the input/output schemas
pinned above.

### Non-goals

- FC-0028 does NOT support Rego's `data` document (external policy
  data). All policy inputs come from FC verifier context. If a
  deployment needs external data, it MUST project that data into
  the FC-0009 attribute bag via a `produce` component that runs
  before the OPA bridge.
- FC-0028 does NOT support OPA's HTTP query API. This is an
  in-process embedded pattern only. A sidecar OPA integration
  would be a separate RFC.
- FC-0028 does NOT specify how Rego policies get from an operator's
  editor into an FC cookie. That is deployment tooling —
  fc-opa-bridge-compile is a reference; other pipelines are fine.

## Security considerations

**Policy provenance = component provenance.** Because the Rego
policy is embedded in the wasm component, FC-0002's content-
addressed integrity check protects it. An operator's audit
question "what policy is running?" reduces to "what component
digest is in the manifest?" — the standard FC audit surface. This
is stronger than sidecar OPA where the policy loaded and the
policy audited are separate concerns.

**Rego widening is a bridge error, not a policy warning.** A Rego
policy that emits `grants[]` with an interface not in
`input.grants[]` is trying to widen. FC's monotonicity rule
(FC-0007 §Grant intersection) doesn't permit widening at any
layer, and the bridge enforces this at output-mapping time. A
policy author who expects widening to work has a fundamental
misunderstanding of FC's authority model — the bridge surfaces
that as `Decision::Deny` with a clear reason so the mistake is
visible in test output.

**Evaluation error → abstain, not deny.** A policy that throws
(parse error, undefined rule, type mismatch) yields
`Decision::Abstain`. This preserves FC-0005 §Decision aggregation
semantics — a broken verifier doesn't force a denial when other
verifiers could still succeed. Operators MUST monitor for abstain
rates: a policy stuck in Abstain is silently disabled from the
authorization decision, which is a bigger operational risk than
noisy denies.

**Input projection is authoritative — policies can't fetch
supplementary state.** The bridge exposes exactly `input.cookie`,
`input.chain`, `input.signatures`, `input.grants`, `input.attributes`,
`input.now`. A policy that expects other state (KV lookups, other
cookies' verification results, wall-clock reads) has no way to
get it — regorus running in the guest cannot import arbitrary
hosts. This is a security feature: policies are constrained to
what FC certified.

**Deterministic input ordering.** `chain[]`, `signatures[]`, and
`grants[]` arrays are canonically ordered (chain: root first;
signatures: index-preserved from parse; grants: interface-id
sorted per FC-0025) so a Rego policy that iterates them observes
the same order across runs. Non-deterministic ordering would be a
source of intermittent policy differences on identical input.

**Policy secrets.** A Rego policy embedded in a wasm component
MAY contain string literals an operator considers sensitive
(regex patterns, allow-list URLs). Because the component is
content-addressed and distributable, those literals ARE public
once the component is published. Operators MUST NOT embed
secrets in Rego policies; they should be provided via
`input.attributes` from a trusted attribute-source component.

## Open questions

- **`grants[]` shape.** The bridge accepts `grants[]` narrower
  than `input.grants[]`. Should it accept `grants[]` with
  additional constraints on entries already in `input.grants[]`
  (constraint-narrowing)? v0.1 pins interface-set intersection
  only; constraint-narrowing composability is deferred until a
  policy pattern surfaces it.
- **regorus vs opa-wasm.** The reference uses regorus (Rust,
  slimmer) but OPA-Go's wasm is the canonical Rego evaluator.
  Deployments that already ship OPA-Go wasm elsewhere may want
  the same evaluator here for policy-equivalence guarantees.
  Should the RFC bless one, both, or leave the choice to
  implementers? v0.1 leaves the choice open; the wire contract
  is what's normative.
- **Data-external policies.** Rego's `data` document is
  deliberately out of scope. Would a `wasi:keyvalue` host import
  in the bridge component let policies consult trusted config?
  Would this violate the "input is authoritative" principle?
  Deferred until real deployments push on it.
- **Policy hot-reload.** Compiled-into-component means a policy
  change requires a new component + a new cookie. Deployments
  that push policy updates frequently may find this heavyweight.
  A sidecar / host-import mode could allow hot reload but would
  break the policy-provenance-via-component-digest guarantee.
  Deferred as a separate follow-up RFC if the tradeoff proves
  worth making.
- **Multi-policy composition.** A single cookie can carry multiple
  verify components — including multiple OPA bridges with
  different policies. FC-0005 §Decision aggregation applies:
  strict conjunction. Is that the right composition semantic for
  Rego policies, or should the RFC pin an alternative (e.g.
  first-match, weighted)? v0.1 inherits FC-0005 aggregation
  wholesale; policy-composition alternatives deferred.
- **Bridge component naming.** Reference impl at
  `runtime/crates/fc-opa-bridge/`; deployments may want per-team
  or per-domain bridge variants (fc-opa-bridge-networking,
  fc-opa-bridge-storage). Nothing in the RFC prevents this —
  each variant is just a different compiled component. Worth an
  explicit example in the reference impl README once it ships.

## References

- FC-0002 — Artifact Format (component integrity — how the
  embedded policy stays in the wasm).
- FC-0003 — Manifest Schema (`ComponentDecl` — how the bridge
  appears in the graph).
- FC-0004 — Standard WIT Interfaces (the `verify` world the
  bridge exports).
- FC-0005 — Execution Model (Phase 6 execution, decision
  aggregation).
- FC-0006 — Signature and Evidence Model (signer identity
  projected into `input.signatures[]`).
- FC-0007 — Delegation Semantics (chain projected into
  `input.chain[]`; grant intersection the bridge enforces).
- FC-0009 — Capability Grant Model (grant shape projected into
  `input.grants[]`; constraint vocabulary).
- FC-0025 — Static Grant Declarations (`input.grants[]` sourcing
  when present; interaction with bridge output).
- FC-0026 — External-System Integration Bridges (the composition
  class this bridge inhabits; governance rules).
- FC-0027 — JWT / OAuth Bridge (sibling tier-1 bridge; deployments
  MAY run both).
- [OPA / Rego documentation](https://www.openpolicyagent.org/docs/).
- [regorus](https://github.com/microsoft/regorus) — the Rust Rego
  evaluator the reference implementation targets.
