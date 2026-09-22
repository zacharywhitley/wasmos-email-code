# FortuneCookie Specifications

FortuneCookie is specified as a family of RFCs modeled on how HTTP, OCI, and
WebAssembly evolve: a stable core with independently versioned extensions.

Each RFC is a Markdown file in this directory, numbered `FC-NNNN`.

## RFC index

| RFC     | Title                                                                                | Status  |
| ------- | ------------------------------------------------------------------------------------ | ------- |
| FC-0001 | [Architecture Overview](./FC-0001-architecture.md)                                   | Draft   |
| FC-0002 | [Artifact Format (`.fc`)](./FC-0002-artifact-format.md) — v0.3          | Reference |
| FC-0003 | [Manifest Schema](./FC-0003-manifest-schema.md)                                      | Draft   |
| FC-0004 | [Standard WIT Interfaces](./FC-0004-standard-wit-interfaces.md)                      | Draft   |
| FC-0005 | [Execution Model](./FC-0005-execution-model.md)                                      | Draft   |
| FC-0006 | [Signature and Evidence Model](./FC-0006-signature-and-evidence-model.md)            | Draft   |
| FC-0007 | [Delegation Semantics](./FC-0007-delegation-semantics.md) — v0.3                     | Draft   |
| FC-0008 | [Component Distribution](./FC-0008-component-distribution.md)                        | Draft   |
| FC-0009 | [Capability Grant Model](./FC-0009-capability-grant-model.md)                        | Draft   |
| FC-0010 | [Runtime Capability Broker](./FC-0010-runtime-capability-broker.md)                  | Draft   |
| FC-0011 | [Standard Capability Vocabulary](./FC-0011-standard-capability-vocabulary.md)        | Draft   |
| FC-0012 | [Reference Runtime](./FC-0012-reference-runtime.md) — reflection + audit CLI — v0.2  | Reference |
| FC-0013 | [Revocation Semantics](./FC-0013-revocation-transport.md) — v0.2                     | Draft   |
| FC-0014 | [WIT → Canonical CBOR Mapping](./FC-0014-wit-to-canonical-cbor-mapping.md)            | Reference |
| FC-0015 | [Broker Registry](./FC-0015-broker-registry.md)                                      | Pending |
| FC-0016 | [Broker Registry Reflection](./FC-0016-broker-registry-reflection.md)                | Pending |
| FC-0017 | [CLI Audit Subcommands](./FC-0017-cli-audit.md)                                      | Pending |
| FC-0018 | [Phase 6 Role Exports](./FC-0018-phase-6-role-exports.md)                            | Pending |
| FC-0019 | [CLI JSON Schemas for `fc issue` and `fc delegate`](./FC-0019-cli-json-schemas.md) — v0.3 | Reference |
| FC-0020 | [CLI Stream Ergonomics for `fc issue` and `fc delegate`](./FC-0020-cli-stream-ergonomics.md) | Pending |
| FC-0021 | [Principal Scheme Registry](./FC-0021-principal-scheme-registry.md) — v0.5           | Pending |
| FC-0022 | [PKCS#11 Signer and Verifier](./FC-0022-pkcs11-trust-anchors-and-chain-of-trust.md) — v0.5 | Reference |
| FC-0023 | [Conformance Suite](./FC-0023-conformance-suite.md) — v0.1                           | Pending |
| FC-0024 | [Revocation Transport and Cache](./FC-0024-revocation-transport-and-cache.md) — v0.1  | Reference |
| FC-0025 | [Static Grant Declarations](./FC-0025-static-grant-declarations.md) — v0.1          | Draft   |
| FC-0026 | [External-System Integration Bridges](./FC-0026-external-integration-bridges.md) — v0.1 | Reference |
| FC-0027 | [JWT / OAuth Bridge](./FC-0027-jwt-oauth-bridge.md) — v0.1                          | Reference |
| FC-0028 | [OPA / Rego Bridge](./FC-0028-opa-rego-bridge.md) — v0.1                            | Reference |
| FC-0029 | [Deferred Authorization and Human Response](./FC-0029-deferred-authorization-and-human-response.md) — v0.1 | Proposed |
| FC-0030 | [Human Resolution Transport](./FC-0030-human-resolution-transport.md) — v0.1 | Draft |
| FC-0031 | [Application Security Model](./FC-0031-application-security-model.md) — v0.1 | Draft |
| FC-0032 | [Verified Capability and Human Authorization System](./FC-0032-verified-authority.md) — v0.1 | Draft |
| FC-0033 | [Evidence Consistency and Attribute Revocation](./FC-0033-evidence-consistency.md) — v0.1 | Proposed |

## Statuses

- **Planned** — reserved number, no document yet.
- **Draft** — document exists and is being iterated on.
- **Reference** — document describes a specific implementation's chosen
  surface (wire encoding, CLI, crate layout); alternative implementations
  MAY diverge if they preserve the semantics defined by the WIT-normative
  RFCs (FC-0004 plus the semantics RFCs FC-0005 / FC-0006 / FC-0007 /
  FC-0009 / FC-0010 / FC-0011). See [RFC status designations](#rfc-status-designations)
  below.
- **Pending** — document exists and is implemented in the reference runtime,
  but has not been driven by a real integration outside this workspace. See
  [RFC status designations](#rfc-status-designations) below.
- **Experimental** — document is stable enough to implement against; breaking
  changes still possible.

## RFC status designations

### Reference

**Reference** is a status the FortuneCookie project uses for RFCs that
describe the reference implementation's chosen surface — the on-wire
encoding of `.fc` envelopes (FC-0002), the WIT-to-CBOR mapping the wire
encoding relies on (FC-0014), the JSON manifest surface the reference CLI
accepts (FC-0019), the reference runtime's crate layout, CLI, and
observability (FC-0012), or particular `PrincipalResolver` /
`fc_issuer::Signer` implementations such as the PKCS#11 chain-walking
resolver and its HSM-signer counterpart (FC-0022).

The **normative** FortuneCookie surface is the WIT interfaces in FC-0004
plus the semantics pinned by FC-0005 / FC-0006 / FC-0007 / FC-0009 /
FC-0010 / FC-0011. Two runtimes that agree on those WIT interfaces and
semantics are FortuneCookie-conformant even if one stores envelopes as
canonical CBOR and the other stores them as JSON, and even if their CLIs
accept different surface syntaxes.

Reference RFCs are useful because they let the reference implementation
be read and reasoned about — a second implementation can pick a different
wire encoding, but it will still need *a* wire encoding, and FC-0002 /
FC-0014 document the shape the reference impl picked. Reference RFCs are
kept version-controlled and reviewed like any other RFC. What they are
NOT is a portability contract: a runtime that reproduces every FC-0002
byte layout but disagrees on FC-0005 semantics is not conformant, and a
runtime that agrees on FC-0005 semantics but ships a different wire
encoding IS.

Conformance for the WIT-normative surface is measured by the fixture
corpus in FC-0023 — two implementations that pass the same fixtures are
observationally identical at the interface layer, regardless of the
encoding they picked underneath.

### Pending

**Pending** is a status the FortuneCookie project uses for RFCs that describe
designs the reference runtime has implemented but which have not yet been
validated by a real user integration outside this workspace.

Pending RFCs stay useful — they explain what the code does and let
contributors reason about it — but the project reserves the right to change
the shape of a pending RFC, or delete it entirely, when a real integration
surfaces requirements that the design didn't anticipate. Users of a pending
RFC should track its changes carefully; the surface may compress, expand, or
reshape without a semver deprecation cycle.

An RFC leaves **Pending** and enters **Experimental** or higher when at least
one non-workspace integration adopts it and the design survives that contact
without a breaking change.

The initial set of Pending RFCs (FC-0015 through FC-0022) are all followers of
the FC-0001..FC-0014 core. They were drafted alongside the reference runtime
during a rapid iteration phase and their surface reflects internal design
choices more than external requirements.
- **Proposed** — considered ready for adoption pending review.
- **Accepted** — normative.
- **Superseded** — replaced by a later RFC (linked from the header).
- **Withdrawn** — abandoned; kept for historical context.

## Authoring an RFC

1. Reserve the next number by adding a row to the index above with status
   `Planned`.
2. Create `spec/FC-NNNN-<slug>.md` using the template below.
3. Iterate through pull requests. Update the index status as the document
   matures.

## Template

```markdown
# FC-NNNN — <Title>

- **Status:** Draft
- **Version:** 0.1
- **Depends on:** <list of RFCs, if any>
- **Supersedes:** <RFC, if any>

## Abstract

## Motivation

## Specification

## Security considerations

## Open questions

## References
```

## Reading order for newcomers

Once drafted, read in this order to build a mental model:

1. **FC-0001** for the "why" and the overall architecture.
2. **FC-0002 and FC-0003** for what a FortuneCookie physically is.
3. **FC-0004 and FC-0005** for how components are called and composed.
4. **FC-0006** for trust and signing.
5. **FC-0007** for how authority attenuates.
6. **FC-0008 and FC-0009** for distribution and the execution environment.
7. **FC-0010** for what a conforming runtime must do.

## Source material

The architecture overview and the monolithic v0.1 draft specification that
seed this RFC family are captured in the repository's original design notes
and will be broken out into the RFCs above.
