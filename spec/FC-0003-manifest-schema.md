# FC-0003 — Manifest Schema

- **Status:** Draft
- **Version:** 0.2
- **Depends on:** FC-0001, FC-0002, FC-0014
- **Enables:** FC-0005, FC-0007

## Abstract

This document defines the schema of a FortuneCookie manifest — the CBOR
payload of the signed envelope defined in FC-0002. Every type is
declared in the `fortunecookie:manifest@1.0.0` WIT package under
[`wit/manifest/`](../wit/manifest/); this document is the normative
reader-facing companion to that package. Canonical wire encoding is
defined by FC-0014 (WIT → Canonical CBOR).

This RFC normatively fixes field names, types, cardinalities, and
semantics for manifest schema version `1`.

## Design principles

- **Small surface.** The manifest describes what needs to be resolved and
  executed; policy semantics live in components.
- **Stable field identifiers.** Field names are UTF-8 strings, not integers.
  Human readability during debugging outweighs a few bytes of size.
- **No floating-point.** All numeric fields are integers or fixed-format
  timestamps. Floats are prohibited by FC-0002's canonical CBOR rules and
  by FC-0014's float ban in signed contexts.
- **Content-addressed everything.** Components and delegation parents are
  referenced by cryptographic digest, not by name.
- **One schema language.** Every FC-0003 type is defined in
  `fortunecookie:manifest@1.0.0`. CDDL is retained only as an informative
  projection (Appendix A) for readers whose language tooling for WIT is
  still maturing.

## Cookie identity

The **cookie id** is not a stored field. It is the SHA-256 digest of the
canonical CBOR encoding of the manifest payload (the payload of the
`COSE_Sign_Tagged` structure in the envelope). Any tool that needs to
reference a cookie — a delegation parent link, a cache key, an audit log
entry — SHALL derive the id this way.

Storing the id inside the manifest would create a self-reference and make
canonical encoding impossible.

## Schema

Every FC-0003 type is defined in [`fortunecookie:manifest@1.0.0`](../wit/manifest/).
Canonical wire encoding is FC-0014.

### Files

- [`wit/manifest/package.wit`](../wit/manifest/package.wit) — package
  declaration, doc-comment conventions in force, and the informative
  `manifest-schema` world.
- [`wit/manifest/types.wit`](../wit/manifest/types.wit) — all records,
  variants, and enums that make up the manifest.

### Top-level types

The following table names each WIT type and points at the section that
gives its field semantics. All references are to the `types` interface
of the manifest package.

| WIT type            | Kind    | Semantics                     |
| ------------------- | ------- | ----------------------------- |
| `manifest`          | record  | Top-level manifest structure. |
| `schema-version`    | alias (u8) | See §`version`.            |
| `posix-time`        | alias (s64) | See §Time.                |
| `cookie-id`         | alias (list<u8>, `@wire: bytes`) | 32-byte SHA-256 digest. |
| `principal`         | variant | See §Principals.              |
| `component-role`    | enum    | See §`components`.            |
| `component-source`  | variant | See §`component-source`.      |
| `component-decl`    | record  | See §`components`.            |
| `execution-graph`   | record  | See §`graph`.                 |
| `graph-edge`        | record  | See §`graph`.                 |
| `attribute-import`  | record  | See §`attribute-import`.      |
| `delegation-record` | record  | See §`delegation`.            |
| `metadata-value`    | variant | See §`metadata`.              |
| `metadata-entry`    | record  | See §`metadata`.              |
| `config-value`      | variant (structurally identical to `metadata-value`) | See §`config`. |
| `config-entry`      | record  | See §`config`.                |

### Example manifest (WIT record literal)

The following pseudocode uses WIT record syntax; the on-wire form is
the canonical CBOR encoding produced by FC-0014.

```
manifest {
    version:     1,
    issuer:      principal::did-web("auth.example.com"),
    issued:      1789430400,
    not-before:  none,
    expires:     some(1789516800),
    nonce:       none,
    components:  [
        component-decl {
            id:       <32-byte SHA-256 digest of the time-window bytes>,
            name:     "business-hours",
            role:     component-role::verify,
            source:   component-source::embedded,
            imports:  some(["clock"]),
            provides: none,
            consumes: none,
            config:   some([
                config-entry { key: "tz",    value: metadata-value::string("America/Los_Angeles") },
                config-entry { key: "open",  value: metadata-value::string("09:00") },
                config-entry { key: "close", value: metadata-value::string("17:00") },
            ]),
        },
        component-decl {
            id:       <32-byte SHA-256 digest of the github-team bytes>,
            name:     "gh-eng-team",
            role:     component-role::verify,
            source:   component-source::oci("oci://registry.example.com/fc/github-team:2.3.1"),
            imports:  some(["http", "identity"]),
            provides: none,
            consumes: none,
            config:   some([
                config-entry { key: "org",  value: metadata-value::string("example") },
                config-entry { key: "team", value: metadata-value::string("engineering") },
            ]),
        },
    ],
    graph:      some(execution-graph {
        edges:   none,
        verify:  some(["business-hours", "gh-eng-team"]),
        imports: none,
    }),
    delegation: none,
    metadata:   some([
        metadata-entry { key: "fc.audience", value: metadata-value::string("internal-docs") },
        metadata-entry { key: "fc.subject",  value: metadata-value::string("employee") },
        metadata-entry { key: "fc.purpose",  value: metadata-value::string("document-access") },
    ]),
}
```

Under FC-0014 the on-wire encoding of this value is a canonical CBOR
map whose top-level keys appear in bytewise-lexicographic order of their
encoded key bytes. See FC-0014 Appendix B for a worked-example byte
dump.

## Field semantics

### `version`

The `manifest.version` field. WIT type `schema-version` (`u8`). This
document defines value `1`. A verifier that does not implement the
received version SHALL reject the artifact before signature validation
is attempted for policy purposes (rejection is not a policy outcome).

### `issuer`

The `manifest.issuer` field. WIT type `principal`. This is the logical
issuer principal and is distinct from the COSE signer identity: one
issuer may sign with several keys, and one key may sign for several
issuers. Trust decisions (FC-0006) evaluate both the principal and the
signer.

### Principals

WIT variant `principal`. Four cases:

- `did-web(string)` — a `did:web` identifier, e.g. `auth.example.com`.
- `did-key(string)` — a `did:key` identifier per the draft did:key method.
- `spiffe(string)` — a SPIFFE ID, e.g. `spiffe://example.com/svc`.
- `opaque(string)` — a runtime-specific fallback identifier.

Wire encoding follows FC-0014 §variant: a CBOR map
`{"type": <case-name>, "value": <payload>}` where the case-name text
carried on the CBOR `type` field is `"did:web"`, `"did:key"`,
`"spiffe"`, `"opaque"`. The DID methods use the W3C colon
convention (`did:web`, `did:key`) rather than the WIT kebab spelling
(`did-web`, `did-key`); this is a documented deviation from the
general FC-0014 §variant rule that WIT case names map verbatim to the
wire `type` field. FC-0006 §Signer identification is the normative
source for the wire spelling and the reference producer
`fc-manifest` emits these exact strings; the CDDL at
`spec/FC-0002/schemas/fortunecookie-wire.cddl` mirrors them in the
`principal-kind` rule.

### Time

Times are the WIT alias `posix-time` (`s64`) — seconds since
1970-01-01T00:00:00Z, no leap seconds. Fields:

- `manifest.issued` — required.
- `manifest.not-before` — optional. When set, verification is not valid
  before this instant.
- `manifest.expires` — optional. When set, verification is not valid
  after this instant.

Wall-clock times are sourced from the runtime's `clock` capability
(FC-0009). The runtime SHALL reject if:

- `issued` is in the future relative to the verification clock (with a
  configured skew tolerance);
- `not-before` is set and the verification clock is earlier;
- `expires` is set and the verification clock is later.

Rejection at this stage is a framing failure, not a policy failure.

### `nonce`

`manifest.nonce`. Optional. WIT type `option<list<u8>>` annotated
`/// @wire: bytes` (CBOR byte string encoding). When present, length is
8..64 bytes inclusive.

When present, the verifier MAY require single-use semantics via an
external replay cache. The nonce is not interpreted by the runtime.

### `components`

`manifest.components`. WIT type `list<component-decl>`. The ordered array
of components declared by this cookie. Names SHALL be unique within the
manifest. Order is significant only when `graph` is absent; see FC-0005
for graph construction.

Each `component-decl` carries:

- `id: list<u8>` (`/// @wire: bytes`) — SHA-256 digest of the component
  binary. Exactly 32 bytes.
- `name: string` — label for logs and graphs; 1..64 UTF-8 bytes.
- `role: component-role` — one of `verify`, `produce`, `authorize`,
  `explain`, `delegate`.
- `source: component-source` — variant with cases `embedded`,
  `oci(string)`, `https(string)`, `cas(string)`.
- `imports: option<list<string>>` — declared capability imports.
- `provides: option<list<string>>` — attribute names this component's
  `produce` yields.
- `consumes: option<list<string>>` — attribute names this component
  reads.
- `config: option<list<config-entry>>` — per-instantiation
  configuration, wire-encoded as a CBOR map keyed by `config-entry.key`
  (see §Metadata for the map convention).

The five roles correspond to the five standard interfaces a component
may export:

| Role         | Interface                                                    | Purpose                                    |
| ------------ | ------------------------------------------------------------ | ------------------------------------------ |
| `verify`     | `fortunecookie:core/verify`                                  | Return a decision (allow/deny/abstain/challenge). |
| `produce`    | `fortunecookie:core/produce`                                 | Emit attributes for later components.      |
| `authorize`  | `fortunecookie:authorization/authorizer` (FC-0009)           | Emit requested capability grants.          |
| `explain`    | `fortunecookie:core/explain`                                 | Emit human-readable diagnostics.           |
| `delegate`   | `fortunecookie:core/delegate`                                | Emit a delegation descriptor (FC-0007).    |

A component MAY export multiple interfaces but SHALL be invoked in
exactly one role per manifest declaration. Multi-role invocation
requires multiple entries in `components[]` naming the same
`component-decl.id` with different `role` values and distinct `name`s.

Every component whose `source` is `component-source::embedded` SHALL
have matching bytes in the envelope's component bag (FC-0002). Every
component whose `source` is a reference SHALL be resolved through the
mechanisms of FC-0008.

### `component-source`

WIT variant `component-source`. See the section above for the four cases.

Wire encoding follows FC-0014 §variant. `embedded` is a unit case
(`{"type": "embedded"}`); the other cases carry an opaque string payload.

### `graph`

`manifest.graph`. WIT type `option<execution-graph>`. When present:

- `graph.edges: option<list<graph-edge>>` — explicit dependency edges
  between components. Each `graph-edge { from: string, to: string }`
  names two component names that MUST appear in `components[]`.
- `graph.verify: option<list<string>>` — ordered set of
  verify-component names whose decisions are aggregated (FC-0005).
- `graph.imports: option<list<attribute-import>>` — cross-cookie
  attribute imports. Valid iff the manifest carries a `delegation`
  record.

When absent, the runtime constructs an implicit graph using each
component's `provides` and `consumes` fields.

An explicit `graph` overrides implicit inference; if a component
appears in no edge, it is executed only if its role is `verify` or
`explain`.

### `attribute-import`

WIT record `attribute-import`:

- `from: list<u8>` (`/// @wire: bytes`) — ancestor cookie id (must
  appear in `delegation.via` or be resolvable by walking parents).
- `key: string` — attribute name in the ancestor's bag.
- `%as: option<string>` — optional local rename. When absent, the
  imported attribute is available in the delegate's local namespace as
  `<hex(from)[..12]>::<key>`.

The `%` prefix is the WIT lexer's escape for the reserved word `as`;
the on-wire map key is the literal string `"as"` per FC-0014 §record.

Cross-cookie composition semantics are specified in FC-0007
§Cross-cookie attribute imports.

### `delegation`

`manifest.delegation`. WIT type `option<delegation-record>`. Present
iff this cookie is a delegate. Fields:

- `parent: list<u8>` (`/// @wire: bytes`) — cookie id of the immediate
  parent (SHA-256 of the parent manifest).
- `via: option<list<list<u8>>>` (element-wise `/// @wire: bytes`) —
  ancestry chain, root-first. Each element is a 32-byte cookie id
  encoded as a CBOR byte string; the outer list is a CBOR array of
  those byte strings. When absent, the verifier reconstructs the
  ancestry by walking parents.
- `depth: option<u64>` — length of the ancestry chain including this
  cookie. MAY be used to enforce a maximum delegation depth policy in
  the verifier configuration.

Delegation semantics — including how components are effectively unioned
across the chain — are specified in FC-0007.

### `metadata`

`manifest.metadata`. WIT type `option<list<metadata-entry>>`. An opaque
key-value bag. Well-known keys are namespaced by reverse-DNS convention
(e.g. `"com.example.audience"`). The runtime SHALL NOT let metadata
influence authorization decisions. Metadata MAY influence tooling,
audit logs, and explanation components.

Each `metadata-entry { key: string, value: metadata-value }` contributes
one entry to a CBOR map. Wire form: producers SHALL encode the
`list<metadata-entry>` as a CBOR map (major type 5) keyed by
`metadata-entry.key`; consumers SHALL decode it likewise. Keys SHALL be
unique per canonical form.

`metadata-value` is a WIT variant with cases:

- `boolean(bool)`
- `integer(s64)`
- `string(string)`
- `bytes(list<u8>)` (`/// @wire: bytes`)
- `list-string(list<string>)`
- `map(list<u8>)` (`/// @wire: bytes`) — nested map. WIT value-types
  cannot be recursive, so the payload is *projected as canonical CBOR
  bytes*: an implementation SHALL encode the nested
  `list<metadata-entry>` as a CBOR map (major type 5) keyed by
  `metadata-entry.key` per FC-0014, then carry the resulting
  canonical byte sequence in this case's payload. Consumers unwrap
  the payload and re-decode.

Wire encoding of each variant follows FC-0014 §variant. FC-0002's
prohibition on floating-point values means `metadata-value` deliberately
has no `float` case.

### `config`

`component-decl.config`. WIT type `option<list<config-entry>>`. Every
`config-entry { key: string, value: config-value }` contributes one entry
to a CBOR map; the wire convention is the same as `metadata`.

`config-value` is a WIT variant structurally identical to
`metadata-value` — same cases, same wire encoding — declared as a
distinct nominal type so the two universes can evolve independently
in a future FC-0003 revision.

## Well-known metadata keys

Version `1` reserves the following keys:

| Key                | `metadata-value` case | Purpose                                              |
| ------------------ | --------------------- | ---------------------------------------------------- |
| `fc.audience`      | `string`              | Human-readable audience label (e.g. `"prod-api"`).   |
| `fc.subject`       | `string`              | Human-readable subject label (identity, resource).   |
| `fc.purpose`       | `string`              | Freeform short description.                          |
| `fc.toolchain`     | `string`              | Issuer toolchain version, for diagnostics.           |

Additional well-known keys are added by RFC amendment.

## Determinism

Given a logical manifest, canonical CBOR (FC-0014) produces a
byte-identical payload. This means:

- The cookie id is a pure function of the manifest content.
- Two independent tools that produce the same logical manifest produce
  bit-identical `.fc` files (given the same signing key and toolchain).
- Diff-friendly review is possible on the CBOR-decoded WIT form.

## Compatibility

Version `1` producers SHALL emit only the fields defined by the WIT
package. Verifiers SHALL reject unknown top-level (and nested
structured) fields; extensibility happens through a future manifest
schema version, not through opportunistic field additions. This
prevents ambient trust in unspecified data.

Metadata is not affected by this rule — the metadata map is expressly
the extension point for tool-defined data that does not influence
authorization.

Schema-version compatibility follows FC-0014 §WIT schema versioning:

- Adding a new required field to a WIT record is a **breaking** change;
  bump the manifest schema version and negotiate on the outer version
  field.
- Adding an optional field (`option<T>`) is a **minor** change: existing
  signed artifacts omit the field, which decodes as `none` under the
  new schema.
- Adding a variant or enum case is a **breaking** change for verifiers
  that must reject unknown case names.

## Security considerations

- The signature covers the manifest but not, directly, referenced component
  bytes. Verifiers MUST validate every referenced component against the
  hash declared in `component-decl.id` before instantiation (FC-0008,
  FC-0005).
- Because `component-decl.id` is the sole binding between the manifest
  and runtime code, a weak identity hash breaks the whole model. Version
  `1` fixes SHA-256. Cryptographic agility for identity is deferred to
  a future RFC alongside signature agility (FC-0006).
- `metadata` is not part of any policy computation. Trust boundaries
  SHALL NOT rely on metadata values.
- Encoding malleability is a signature-bypass risk. Verifiers SHALL
  enforce canonical form per FC-0014 §Canonical-form enforcement; see
  fc-manifest's `parse_canonical` for the reference implementation.

## Open questions

- Should `component-decl.config` be a typed schema per component instead
  of an unstructured map? Typed configs give better tooling but push
  per-component schemas into the manifest layer.
- Should `graph` be mandatory once the ecosystem matures, to avoid
  implicit attribute-name coupling between components?
- Is `nonce` best positioned in the manifest or in the COSE unprotected
  header?
- FC-0014 documents `/// @wire: bytes` and `/// @wire: hex-text` as
  field-level annotations. This RFC additionally relies on an
  open-keyed-map convention for `metadata` / `config` / `metadata-
  value::map`. Should FC-0014 be extended with a `/// @wire: map`
  annotation to name that convention formally, or should WIT gain a
  first-class map type upstream and let FC-0003 migrate to it?

## References

- FC-0002 — Artifact Format.
- FC-0006 — Signature and Evidence Model.
- FC-0007 — Delegation Semantics.
- FC-0014 — WIT → Canonical CBOR Mapping.
- RFC 8949 — Concise Binary Object Representation (CBOR).
- WebAssembly Component Model — WIT —
  <https://component-model.bytecodealliance.org/design/wit.html>.

## Appendix A — CDDL projection (informative)

The following CDDL is provided as a familiar-shape reference for readers
whose WIT tooling is still maturing. It is not normative: any conflict
with the WIT package in `wit/manifest/` resolves in favour of the WIT.

CDDL uses the CDDL-idiomatic `?` marker for optional fields; the
equivalent WIT expression is `option<T>` (see FC-0014 §option).

```cddl
; FortuneCookie manifest, schema version 1 (informative CDDL projection).

manifest = {
    version:      1,                     ; schema version, exactly 1 for this document
    issuer:       principal,             ; logical issuer identity
    issued:       posix-time,            ; unix seconds
    ? not-before: posix-time,            ; optional; verification is not valid before this
    ? expires:    posix-time,            ; optional; if absent, cookie has no expiry
    ? nonce:      bstr .size (8..64),    ; optional replay-mitigation nonce
    components:   [* component-decl],    ; declared components (embedded or referenced)
    ? graph:      execution-graph,       ; optional explicit dependency graph
    ? delegation: delegation-record,     ; present iff this cookie attenuates a parent
    ? metadata:   {* metadata-key => any},
}

; ─── Principals ────────────────────────────────────────────────────────────
; The DID case names use the W3C colon convention on the wire
; (`did:web`, `did:key`) rather than the WIT kebab spelling; see
; FC-0006 §Signer identification for the normative wire spelling.

principal = did-web / did-key / spiffe-id / opaque-principal

did-web         = { "type": "did:web",  "value": tstr }
did-key         = { "type": "did:key",  "value": tstr }
spiffe-id       = { "type": "spiffe",   "value": tstr }
opaque-principal = { "type": "opaque",  "value": tstr }

; ─── Time ──────────────────────────────────────────────────────────────────

posix-time = int      ; seconds since 1970-01-01T00:00:00Z, no leap seconds

; ─── Components ────────────────────────────────────────────────────────────

component-decl = {
    id:       component-id,              ; content hash
    name:     tstr .size (1..64),        ; label for logs and graphs; unique within manifest
    role:     component-role,            ; which interface(s) this component exports
    source:   component-source,          ; where the bytes come from
    ? imports:   [* capability-import],  ; declared capability dependencies
    ? provides:  [* tstr],               ; attribute names this component's `produce` yields
    ? consumes:  [* tstr],               ; attribute names this component reads
    ? config:    {* tstr => any},        ; per-instantiation configuration (unstructured)
}

component-id   = bstr .size 32           ; SHA-256 digest

component-role = "verify" / "produce" / "authorize" / "explain" / "delegate"

component-source =
      { "type": "embedded" }
    / { "type": "oci",     "value": tstr }
    / { "type": "https",   "value": tstr }
    / { "type": "cas",     "value": tstr }

capability-import = tstr                 ; well-known capability name, see FC-0009

; ─── Execution graph ───────────────────────────────────────────────────────

execution-graph = {
    ? edges:   [* graph-edge],           ; explicit dependency edges between components
    ? verify:  [* tstr],                 ; ordered set of verify-component names to poll
    ? imports: [* attribute-import],     ; cross-cookie attribute imports (delegates only)
}

graph-edge = { "from": tstr, "to": tstr }   ; component names, both must appear in components[]

attribute-import = {
    from:   component-id,                ; ancestor cookie id
    key:    tstr,                        ; attribute name in the ancestor's bag
    ? as:   tstr,                        ; local rename (default: `<hex(from)[..12]>::<key>`)
}

; ─── Delegation ────────────────────────────────────────────────────────────

delegation-record = {
    parent:    component-id,             ; cookie id of the parent (SHA-256 of parent manifest)
    ? via:     [* component-id],         ; optional ancestry chain, root-first
    ? depth:   uint,                     ; length of ancestry chain including this cookie
}

; ─── Metadata ──────────────────────────────────────────────────────────────

metadata-key = tstr                      ; freeform; conventions are documented per-namespace
```

Note: the CDDL projection above intentionally does not attempt to express
`metadata-value` — CDDL's `any` sink is the informative fallback. The
authoritative universe of metadata values is the WIT `metadata-value`
variant.
