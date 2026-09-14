# FC-0001 — Architecture Overview

- **Status:** Draft
- **Version:** 0.1
- **Depends on:** —
- **Superseded by:** —

## Abstract

FortuneCookie is a capability-based authorization system built on the
WebAssembly Component Model. It distributes authorization as signed, portable
executable software rather than as serialized policy interpreted by
application-specific engines. This document describes the overall architecture,
component categories, execution model, trust model, and relationship to related
systems. It is **informative** — the normative content is layered across
FC-0002 through FC-0010.

## Motivation

Every established authorization system serializes policy as data that some
verifier must interpret:

| System                    | Policy representation           |
| ------------------------- | ------------------------------- |
| JWT                       | Signed claims                   |
| OAuth 2.0 scopes          | Opaque strings                  |
| Macaroons                 | Serialized caveats              |
| Biscuits                  | Datalog blocks                  |
| XACML                     | XML rules                       |
| OPA / Rego                | Rego source                     |
| Cedar                     | Cedar source                    |

Each system invents a policy language, every host embeds an interpreter, and
new requirements force language extensions or entirely new languages. Policy
implementations are rarely portable between hosts.

FortuneCookie takes a different position:

> Authorization logic is software. Distribute it as software.

The verifier does not interpret policy. It **executes** signed WebAssembly
components published against standardized WIT interfaces. Any language that
targets the Component Model becomes an authorization language.

## Design Goals

FortuneCookie is designed around seven properties. Each is elaborated by a
downstream RFC.

| Goal                      | Implication                                                     | Elaborated in |
| ------------------------- | --------------------------------------------------------------- | ------------- |
| Portable                  | Same component runs on every conformant runtime.                | FC-0004, FC-0010 |
| Language independent      | No implementation language is privileged.                       | FC-0004 |
| Offline verifiable        | No round-trip to a central authorization service is required.   | FC-0005 |
| Delegable                 | Authority can be attenuated through composition.                | FC-0007 |
| Reusable                  | Authorization logic ships as versioned software libraries.      | FC-0008 |
| Cryptographically verifiable | Every component is signed before execution.                  | FC-0006 |
| Capability-oriented       | Policy expresses "may do X", not "is user Y".                   | FC-0004, FC-0009 |

## Conceptual Model

The central abstraction is intentionally simple:

> A FortuneCookie is a signed collection of executable WebAssembly components.

Each component performs one well-defined authorization task. A verifier
executes the components, following their standardized interfaces, to reach an
authorization decision.

```
FortuneCookie
├── Manifest
├── Signatures
├── Component A   ("time window")
├── Component B   ("device trust")
└── Component C   ("project membership")
```

The artifact carries no authorization semantics of its own. It packages
software. All semantics live in the components.

## System Layers

FortuneCookie factors into five layers. Each layer has one job.

```
┌─────────────────────────────────────────┐
│ Applications                            │  business logic
├─────────────────────────────────────────┤
│ FortuneCookie Runtime                   │  loads, verifies, dispatches
├─────────────────────────────────────────┤
│ Execution Engine                        │  orchestrates the graph
├─────────────────────────────────────────┤
│ WebAssembly Component Model             │  contracts (WIT) and linking
├─────────────────────────────────────────┤
│ WebAssembly Runtime  (wasmtime, …)      │  sandbox, execution, resource limits
└─────────────────────────────────────────┘
```

Applications ask the runtime "may this holder do X?" and receive a decision.
Everything below the application boundary is standardized.

## Artifact

The `.fc` artifact is a signed envelope containing:

- a **manifest** (FC-0003) describing the cookie,
- one or more **signatures** (FC-0006) covering the manifest and payloads,
- zero or more **embedded components** (FC-0002),
- zero or more **references** to external components (FC-0008), and
- optional **metadata**.

The envelope format (FC-0002) is deliberately narrow. It packages software; it
does not encode policy. This separation keeps the artifact format stable while
authorization capabilities evolve through the component ecosystem.

## Component Model

Every component exports one or more standard WIT interfaces (FC-0004):

```wit
interface verify {
    verify: func(context: context) -> decision;
}

interface produce {
    produce: func(context: context) -> attributes;
}

interface explain {
    explain: func(context: context) -> explanation;
}

interface delegate {
    delegate: func(context: context) -> delegation;
}
```

Because WIT defines the ABI, an authorization component written in Rust,
Go (via TinyGo), C, Kotlin, or AssemblyScript is interoperable by
construction.

## Component Categories

Four categories emerge naturally from real deployments. The category is a
soft classification derived from the interfaces a component exports; the
runtime treats components uniformly.

### Constraint components

Decide whether authorization should continue. Export `verify`.

Examples: time-of-day windows, source-IP CIDR lists, MFA freshness, licence
validity, certificate-transparency inclusion.

Outputs `allow`, `deny`, or `abstain`.

### Attribute producers

Compute or fetch attributes consumed by later components. Export `produce`.

Examples: department, clearance, tenant, Kubernetes namespace, cloud account,
TPM state, organizational role.

### Resolvers

Retrieve information from external systems. Export `produce` and typically
depend on capability interfaces (FC-0009) like HTTP, LDAP, or identity
providers.

Examples: OIDC token introspection, SPIFFE workload identity, Kubernetes
SubjectAccessReview, cloud metadata, TPM measurements, LDAP group lookup.

Resolvers let integrations be shared as reusable components rather than
being re-implemented in every application.

### Explanation components

Produce human-readable diagnostics. Export `explain`. They **must not**
influence the authorization decision — a verifier is free to skip them
without changing the outcome.

Examples: "denied because device attestation missing", "allowed via
'production-oncall' delegation", "expired 2 minutes ago".

## Execution Context

A traditional authorization system standardizes attributes ("subject",
"resource", "action", "current time", "IP"). FortuneCookie inverts this: the
runtime exposes **capability interfaces** (FC-0009), and components acquire
what they need through those.

```
capability             backed by
──────────────         ─────────────────────────────
clock                  WASI clocks
random                 WASI random
filesystem             WASI filesystem  (usually denied)
http                   WASI http  or a scoped shim
identity               OIDC / SPIFFE / IDP-provided tokens
tpm                    host TPM interface (attested workloads)
cloud                  cloud metadata endpoints
```

The runtime configures the capability set per verification. A component that
requests a capability the runtime does not offer fails cleanly (FC-0005 §
Failure Handling); it does not fall back to host state.

## Execution Graph

Authorization is not inherently sequential. Components form a directed
acyclic graph:

```
        ┌─── clock ───────────┐
        │                     ▼
identity ──► oidc-claims ──► role-check ──┐
        │                                 ▼
        └─── ip-cidr ────────────────► decision
```

Independent nodes may execute concurrently. Ordering is determined only by
data dependencies (attribute reads). FC-0005 specifies how the graph is
constructed from the manifest and how results are aggregated.

## Delegation

Delegation is composition, not modification. A holder attenuates a cookie by
issuing a new cookie that:

- inherits the parent cookie's signatures,
- references the parent cookie by content-hash,
- and adds further executable constraints.

```
Original capability
       │
       ▼
     Delegate  (adds "only from 10.0.0.0/8")
       │
       ▼
Further delegate  (adds "only before 17:00 UTC")
```

The effective authorization is the conjunction of all delegated policy.
Authority monotonically decreases. FC-0007 specifies the encoding, cycle
prevention, and depth limits.

## Distribution

Embedding every component in every cookie would defeat the "components as
libraries" model. Components may therefore be referenced (FC-0008):

- `oci://` — OCI-compatible registries.
- `https://` — plain HTTPS with content-hash verification.
- `cas://` — content-addressable storage.

Referenced components are content-addressed. Verifiers cache them locally.
Two cookies that reference the same time-window component share the same
cached artifact and share the same signature-verification result.

## Trust Model

Verification separates two independent questions (FC-0006):

1. **Is this component authentic?** — determined by signature verification.
2. **Do I trust the signer?** — determined by verifier configuration.

An organization may trust multiple independent authorities in parallel:

```
Enterprise root
  ├─► Platform team           (trusts: base runtime components)
  ├─► SRE team                (trusts: on-call delegation policies)
  └─► External auditor        (trusts: compliance attestations)
```

Trust is entirely a verifier concern. A cookie is never "trusted" — its
signer is, or is not, for the current verifier's configuration.

## Security Model

FortuneCookie assumes:

- Components execute inside a WebAssembly sandbox.
- Execution is deterministic where the specification requires it (FC-0005).
- Signatures ensure component integrity.
- Capabilities bound observable host state.

FortuneCookie **does not** assume, and does not enforce:

- Honest verifiers. Like Macaroons, FortuneCookie provides **distributed
  authorization**, not cryptographic enforcement. A malicious verifier can
  ignore policy.
- Confidentiality of protected content. Encryption is out of scope;
  complementary technologies (Attribute-Based Encryption, secure enclaves)
  fill that gap.

## Relationship to Existing Systems

| System        | Distributes                                | FortuneCookie distinction                          |
| ------------- | ------------------------------------------ | -------------------------------------------------- |
| JWT           | Signed claims                              | Executable authorization, not just assertions       |
| OAuth 2.0     | Identity delegation via tokens             | Capability delegation via executable components     |
| Macaroons     | Serialized caveats                         | Executable attenuation, no caveat language          |
| Biscuits      | Datalog                                    | Arbitrary WebAssembly instead of a fixed language   |
| OPA / Rego    | Rego source                                | Portable components, language independent           |
| Cedar         | Cedar source                               | Portable components, language independent           |
| ABE           | Cryptographic enforcement                  | Complementary; FC decides, ABE enforces             |
| Zanzibar      | Centralized relation graph                 | Decentralized, offline verifiable                   |

## Standard Component Libraries

A reusable library ecosystem is expected to emerge around common
integrations:

- Time / calendar restrictions
- Network / IP / ASN restrictions
- Geographic restrictions
- MFA freshness
- TPM attestation
- OIDC claim assertions
- SPIFFE workload identity
- Kubernetes SubjectAccessReview
- Cloud provider workload identity
- GitHub / GitLab organization membership
- LDAP / SCIM integration

Organizations compose these rather than reimplementing them. See
`components/` for first-party components tracked in this repository.

## Extensibility

New interfaces can be added without touching the artifact format. Anticipated
future directions include:

- Auditing and telemetry interfaces
- Provenance / supply-chain metadata
- Optimization and partial evaluation
- Zero-knowledge proof integration
- Attribute-Based Encryption integration
- Zanzibar interoperability shims
- Policy discovery and capability negotiation
- Formal verification metadata

The artifact format (FC-0002) is intentionally narrow so that innovation
happens in components and interfaces rather than in the envelope.

## Non-goals

FortuneCookie deliberately does **not**:

- Define an authorization policy language.
- Standardize an identity model.
- Standardize a session or token-refresh protocol.
- Enforce authorization decisions cryptographically.
- Prescribe application integration patterns.

Each of these is either the domain of a component library or of a
complementary technology.

## Open Questions

Architectural questions deferred to sibling RFCs:

- **Manifest encoding** (FC-0002, FC-0003) — CBOR vs. JSON vs. protobuf.
- **Decision algebra** (FC-0005) — pure conjunction, weighted, or richer
  combinators.
- **Registry protocol** (FC-0008) — canonical OCI or a bespoke protocol.
- **Delegation encoding** (FC-0007) — embedded ancestry vs. Merkle DAG
  references.
- **Cryptographic agility** (FC-0006) — signature algorithm negotiation and
  key rotation.

## References

- WebAssembly Component Model — <https://component-model.bytecodealliance.org/>
- WASI Preview 2 — <https://github.com/WebAssembly/WASI>
- Macaroons — Birgisson et al., NDSS 2014.
- Biscuit — <https://biscuitsec.org/>
- COSE (RFC 9052) — CBOR Object Signing and Encryption.
