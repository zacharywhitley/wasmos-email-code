# FortuneCookie Specifications

FortuneCookie is specified as a family of RFCs modeled on how HTTP, OCI, and
WebAssembly evolve: a stable core with independently versioned extensions.

Each RFC is a Markdown file in this directory, numbered `FC-NNNN`.

## RFC index

| RFC     | Title                                                                                | Status  |
| ------- | ------------------------------------------------------------------------------------ | ------- |
| FC-0001 | [Architecture Overview](./FC-0001-architecture.md)                                   | Draft   |
| FC-0002 | [Artifact Format (`.fc`)](./FC-0002-artifact-format.md) — machine-readable CDDL companion at [`FC-0002/schemas/`](./FC-0002/schemas/) — v0.2 | Draft   |
| FC-0003 | [Manifest Schema](./FC-0003-manifest-schema.md)                                      | Draft   |
| FC-0004 | [Standard WIT Interfaces](./FC-0004-standard-wit-interfaces.md)                      | Draft   |
| FC-0005 | [Execution Model](./FC-0005-execution-model.md)                                      | Draft   |
| FC-0006 | [Signature and Evidence Model](./FC-0006-signature-and-evidence-model.md)            | Draft   |
| FC-0007 | [Delegation Semantics](./FC-0007-delegation-semantics.md)                            | Draft   |
| FC-0008 | [Component Distribution](./FC-0008-component-distribution.md)                        | Draft   |
| FC-0009 | [Capability Grant Model](./FC-0009-capability-grant-model.md)                        | Draft   |
| FC-0010 | [Runtime Capability Broker](./FC-0010-runtime-capability-broker.md)                  | Draft   |
| FC-0011 | [Standard Capability Vocabulary](./FC-0011-standard-capability-vocabulary.md)        | Draft   |
| FC-0012 | [Reference Runtime](./FC-0012-reference-runtime.md) — reflection + audit CLI         | Draft   |
| FC-0013 | [Revocation Transport](./FC-0013-revocation-transport.md)                            | Draft   |
| FC-0014 | [WIT → Canonical CBOR Mapping](./FC-0014-wit-to-canonical-cbor-mapping.md)            | Draft   |
| FC-0015 | [Broker Registry](./FC-0015-broker-registry.md)                                      | Draft   |
| FC-0016 | [Broker Registry Reflection](./FC-0016-broker-registry-reflection.md)                | Draft   |
| FC-0017 | [CLI Audit Subcommands](./FC-0017-cli-audit.md)                                      | Draft   |
| FC-0018 | [Phase 6 Role Exports](./FC-0018-phase-6-role-exports.md)                            | Draft   |
| FC-0019 | [CLI JSON Schemas for `fc issue` and `fc delegate`](./FC-0019-cli-json-schemas.md) — v0.2 | Draft   |
| FC-0020 | [CLI Stream Ergonomics for `fc issue` and `fc delegate`](./FC-0020-cli-stream-ergonomics.md) | Draft   |
| FC-0021 | [Principal Scheme Registry](./FC-0021-principal-scheme-registry.md) — v0.3           | Draft   |
| FC-0022 | [PKCS#11 Trust Anchors and Chain of Trust](./FC-0022-pkcs11-trust-anchors-and-chain-of-trust.md) — v0.2 | Draft   |

## Statuses

- **Planned** — reserved number, no document yet.
- **Draft** — document exists and is being iterated on.
- **Experimental** — document is stable enough to implement against; breaking
  changes still possible.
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
