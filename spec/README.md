# FortuneCookie Specifications

FortuneCookie is specified as a family of RFCs modeled on how HTTP, OCI, and
WebAssembly evolve: a stable core with independently versioned extensions.

Each RFC is a Markdown file in this directory, numbered `FC-NNNN`.

## RFC index

| RFC     | Title                                                                     | Status  |
| ------- | ------------------------------------------------------------------------- | ------- |
| FC-0001 | [Architecture Overview](./FC-0001-architecture.md)                        | Draft   |
| FC-0002 | [Artifact Format (`.fc`)](./FC-0002-artifact-format.md)                   | Draft   |
| FC-0003 | [Manifest Schema](./FC-0003-manifest-schema.md)                           | Draft   |
| FC-0004 | [Standard WIT Interfaces](./FC-0004-standard-wit-interfaces.md)           | Draft   |
| FC-0005 | [Execution Model](./FC-0005-execution-model.md)                           | Draft   |
| FC-0006 | Trust and Signature Model                                                 | Planned |
| FC-0007 | Delegation Semantics                                                      | Planned |
| FC-0008 | Component Distribution (OCI / CAS)                                        | Planned |
| FC-0009 | Standard Capability Interfaces                                            | Planned |
| FC-0010 | Reference Runtime                                                         | Planned |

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
