# FC-0019 — CLI JSON Schemas for `fc issue` and `fc delegate`

- **Status:** Draft, pending real-user validation (see [spec/README.md § RFC status designations](README.md#rfc-status-designations))
- **Version:** 0.2
- **Depends on:** FC-0002, FC-0006, FC-0007, FC-0009, FC-0011, FC-0012, FC-0021
- **Enables:** —

## Change Log

- **0.2 (touch-up)** — Add a cross-reference under § Open questions
  to the wave-26 operator-facing TOML schema
  `spec/FC-0012/schemas/trust-config.schema.json`. The addition is
  purely descriptive prose: the JSON manifest surface FC-0019
  formalises and the operator TOML surface FC-0012 pins now both
  reference the same RFC 3986 scheme-shape pattern
  `^[a-z][a-z0-9+.-]*(?::[a-z0-9+.-]*)?$` for principal-kind
  strings, so third-party tooling that validates both surfaces can
  reuse the same regex. No wire-shape change; version stays at 0.2.
- **0.2** — Open the `issuer.kind` field to arbitrary scheme
  strings matching the RFC 3986 scheme-shape pattern
  `^[a-z][a-z0-9+.-]*(?::[a-z0-9+.-]*)?$`, matching the wave-24
  `fc-trust-store` TOML surface and FC-0021 § Extension model.
  The four FC-0006 default spellings (`did-web`, `did-key`,
  `spiffe`, `opaque`) continue to validate; third-party schemes
  (`did:web`, `corp:employee-id`, `pkcs11`, …) now validate on
  the JSON path too. Cross-reference to FC-0021 added under
  § Depends on; the § Open questions § JSON schema surface entry
  is marked resolved.
- **0.1** — Initial draft. Enumerated `issuer.kind` as the four
  FC-0006 defaults; formalised the two top-level schemas and the
  seven shared sub-schemas; pinned the machine-readable Draft
  2020-12 JSON Schema artefacts under `spec/FC-0019/schemas/`.

## Abstract

This document formalises the two JSON schemas the FortuneCookie
reference CLI accepts on the `--manifest` input of its producer
subcommands:

- **Root schema** — consumed by `fc issue` for constructing a signed
  root `.fc` envelope.
- **Delegation schema** — consumed by `fc delegate` for constructing a
  signed child (delegate) `.fc` envelope from a parent envelope.

Both schemas share four sub-schemas: the **issuer** identity record,
the typed **attribute** vocabulary, the **component** declaration, and
the per-interface **delegation-constraints** vector that both surfaces
gained in Wave 14 (FC-0009 § Narrowing constraints).

The wire shape of these two schemas is currently only pinned in the
`fc-cli` crate's Rust `serde` types. That is enough for operators who
compile the reference CLI, but it forces third-party tooling —
Terraform providers, CI templates, IDE extensions, policy compilers,
alternate-language CLIs — to either shell out to `fc issue` and `fc
delegate` or read Rust source to reproduce the schema. FC-0019 lifts
the schema into the RFC family so a producer can emit compatible
JSON without depending on `fc-cli`'s Rust internals.

FC-0019 does not change the wire shape. It documents the shape that
`fc-cli` already ships and pins it so third-party producers can rely
on it not drifting silently.

## Motivation

Operators write manifests by hand or via tooling. Both audiences
benefit from a published schema:

- **Hand-authors** need one place to look for the exact field names,
  the exact `kind` discriminants, and the exact rejection rules for
  malformed input. Today that place is `fc-cli`'s Rust source; a
  hand-author who does not read Rust has no primary source.
- **Tool authors** need a wire contract they can validate against
  without linking `fc-cli`. A Terraform provider that generates
  manifests for a delegation pipeline is well served by a JSON Schema
  it can point at (or hand-implement) rather than a Rust API it must
  re-implement. Likewise for an IDE extension that lints manifests
  before an operator invokes the CLI.
- **Alternate-language CLIs** conformant to the reference runtime
  (FC-0012 § Conformance statement) can accept the same JSON shape
  and remain interoperable with hand-authored manifests written for
  the reference CLI.

The schemas are deliberately **small**: the CLI is a driver for
`fc_manifest::Manifest` and `fc_issuer::issue` / `issue_delegate`, and
the JSON surface adds nothing to that beyond an operator-friendly
serialisation of the same record. FC-0019 does not invent new
vocabulary — every kind discriminant already appears in FC-0006
(issuer identity), FC-0009 (interface identity, constraint kinds), and
FC-0018 (component role vocabulary).

## Shared sub-schemas

The two top-level schemas (§ Root schema, § Delegation schema)
compose the same building blocks. This section pins each block once so
the two schemas can reference them by name.

### `issuer`

The signer identity stamped onto the manifest's `issuer` field.
Mirrors the FC-0006 `Principal` selector. As of FC-0019 v0.2, the
`kind` field carries **any scheme string** admitted by the RFC 3986
scheme-shape pattern below, matching the wave-24 `fc-trust-store`
TOML surface pinned by FC-0021 § Extension model. Third-party
schemes registered against a `PrincipalResolverRegistry` (for
example `corp:employee-id`, `pkcs11`) validate here without an
FC-0019 amendment; the four FC-0006 default spellings (`did-web`,
`did-key`, `spiffe`, `opaque`) continue to load verbatim.

```text
issuer := {
  "kind":  <scheme-string>,
  "value": <string>
}
```

where `<scheme-string>` matches the JSON Schema pattern

```text
^[a-z][a-z0-9+.-]*(?::[a-z0-9+.-]*)?$
```

- `kind` is a scheme string. The four FC-0006 defaults are
  `did-web`, `did-key`, `spiffe`, `opaque`; third-party schemes MAY
  use a single colon to separate scheme family from sub-scheme
  (`did:web`, `corp:employee-id`) or omit the colon for
  single-word tags. The pattern rejects uppercase letters,
  whitespace, and other unstructured input while admitting the
  DID-method family, single-word tags, and dotted / hyphenated
  third-party schemes exercised by FC-0021 § Concrete examples.
- `value` is the principal's opaque textual identity: a DNS name for
  `did-web`, a multibase-encoded public key for `did-key`, a SPIFFE
  ID for `spiffe`, an arbitrary string for `opaque`, or the
  scheme-specific identifier the registered resolver expects for
  any other `kind`.
- A `kind` that fails the pattern above is a Framing-class rejection
  (FC-0012 § CLI exit-code table, code `64`). The JSON Schema pins
  the shape check; the CLI additionally rejects a `kind` whose
  scheme is not registered in the runtime's
  `PrincipalResolverRegistry` per FC-0021 § Conformance
  (`RegistryError::UnknownScheme` surfaces as Framing).

### `attribute-value`

The typed value carried by an entry in `attributes[]`. Mirrors the
`MetadataValue` variant vocabulary.

```text
attribute-value := {
  "kind":  "string" | "integer" | "boolean" | "bytes-hex" | "list-string",
  "value": <any-matching-kind>
}
```

- `string` — `value` is a JSON string.
- `integer` — `value` is a JSON number, decoded as a signed 128-bit
  integer.
- `boolean` — `value` is a JSON boolean.
- `bytes-hex` — `value` is a lower-case hex string; the decoded bytes
  ride in the manifest as `MetadataValue::Bytes`. Non-hex characters
  are Framing-class rejections.
- `list-string` — `value` is a JSON array of strings; each element
  becomes an `MetadataValue::Text` entry in the resulting array.

The same five-kind vocabulary is reused for `constraint-value` below
so an operator learns one JSON shape and reuses it for two surfaces.

### `attribute`

One `(key, value)` entry in the manifest's `attributes[]` bag.

```text
attribute := {
  "key":   <string>,
  "value": <attribute-value>
}
```

- Duplicate `key`s within a single `attributes[]` array are
  Framing-class rejections. First-writer-wins is **not** applied at
  the JSON surface — the CLI rejects the array rather than silently
  dropping a later entry.

### `interface-id`

Canonical WIT interface identity, per FC-0009 § Interface identity.

```text
interface-id := "<namespace>:<package>/<interface>@<version>"
```

Example: `wasi:filesystem/types@0.2.3`. The manifest parser
converts to and from the four-field `InterfaceId` record; on the JSON
wire the field is a single string in canonical form. A malformed
interface id (missing `:`, missing `/`, missing `@`, empty segment)
is a Framing-class rejection.

### `constraint-value`

The typed value carried by a `constraint`. Same shape as
`attribute-value`; carried on a separate name only to make the
composition explicit and to allow the two vocabularies to diverge in
a future revision without a source rename.

```text
constraint-value := {
  "kind":  "string" | "integer" | "boolean" | "bytes-hex" | "list-string",
  "value": <any-matching-kind>
}
```

The five kinds map onto FC-0011 § Constraint vocabulary as follows:

| JSON `kind`     | Wire tag (FC-0009)     | Rust variant (`Constraint`)  |
| --------------- | ---------------------- | ---------------------------- |
| `string`        | `"string-value"`       | `StringValue(key, string)`   |
| `integer`       | `"integer-value"`      | `IntegerValue(key, i64)`     |
| `boolean`       | `"boolean-value"`      | `BooleanValue(key, bool)`    |
| `bytes-hex`     | `"bytes-value"`        | `BytesValue(key, bytes)`     |
| `list-string`   | `"list-string-value"`  | `ListStringValue(key, list)` |

### `constraint`

One `(key, value)` narrowing constraint under an `interface-constraints`
entry.

```text
constraint := {
  "key":   <string>,
  "value": <constraint-value>
}
```

Duplicate `key`s within a single interface are Framing-class
rejections so operator typos surface at the CLI boundary rather than
as silent overrides.

### `interface-constraints`

The per-interface bundle of narrowing constraints.

```text
interface-constraints := {
  "interface":   <interface-id>,
  "constraints": [ <constraint>, ... ]
}
```

- `interface` is a canonical `interface-id`.
- `constraints[]` is a possibly-empty list. An empty list is
  accepted (it declares "interface is mentioned but no keys
  narrowed"); duplicate interfaces across the enclosing
  `delegation_constraints[]` are Framing-class rejections.

### `delegation-constraints`

The top-level `delegation_constraints[]` vector on both schemas.

```text
delegation-constraints := [ <interface-constraints>, ... ]
```

The vector translates into the `Manifest.delegation_constraints`
`BTreeMap<InterfaceId, Vec<Constraint>>` documented in FC-0009
§ Storage. Ordering across the vector does not affect the resulting
map; duplicate interfaces are still Framing-class rejections.

### `component`

One entry in the manifest's `components[]` list.

```text
component := {
  "id":       <hex-64>,
  "name":     <string>,
  "role":     "verify" | "produce" | "explain" | "delegate" | "authorize",
  "source":   <component-source>,
  "imports":  [ <string>, ... ]?,
  "provides": [ <string>, ... ]?,
  "consumes": [ <string>, ... ]?
}
```

- `id` is a 64-lower-case-hex-character string (32 bytes). For an
  `inline-hex` source, `id` MUST equal the SHA-256 of the decoded
  `data`; the reference runtime rejects a mismatched pair at
  bag-integrity time (FC-0002 § Bag integrity).
- `name` is a human-readable identifier used by logs and graph
  diagnostics. Required by the manifest schema.
- `role` is one of the five FC-0018 role tags. Unknown roles are
  Framing-class rejections.
- `source` is one of the two variants in § `component-source` below.
- `imports`, `provides`, `consumes` are optional string arrays. When
  omitted they default to the empty array. The CLI does not enforce
  interface-id canonicality on these lists; they are opaque hints
  for the runtime's graph inference layer.

### `component-source`

```text
component-source := { "kind": "inline-hex", "data": <hex> }
                  | { "kind": "oci",        "ref":  <string> }
```

- `inline-hex` — `data` is a hex string; the decoded bytes are added
  to the envelope's component bag under `id`.
- `oci` — `ref` is an OCI reference URL (`oci://…`); the bytes are
  fetched at runtime by the reference runtime's registry layer
  (FC-0008 § Component distribution).

Unknown `kind` values are Framing-class rejections.

## Root schema (`fc issue`)

The `--manifest` input to `fc issue` is a single JSON object with the
following shape. Field types are defined in § Shared sub-schemas.

A machine-readable JSON Schema (Draft 2020-12) mirror of this section
lives at `spec/FC-0019/schemas/fc-issue-manifest.schema.json`, sharing
its sub-schemas with the delegation schema through
`spec/FC-0019/schemas/definitions.schema.json`. The schema files are
normative in the sense that they MUST match FC-0019 prose; if they
diverge, this document wins and the schemas are updated.

```text
root-manifest := {
  "issuer":                 <issuer>,
  "issued":                 <u64>?,
  "expires":                <u64>?,
  "attributes":             [ <attribute>, ... ]?,
  "components":             [ <component>, ... ]?,
  "delegation":             null | { "parent": <hex-64>, "depth": <u32>? },
  "constraints":            [ ]?,
  "delegation_constraints": [ <interface-constraints>, ... ]?
}
```

Field semantics:

- `issuer` (required) — the FC-0006 principal that will sign the
  envelope. `--signer` supplies the corresponding private key; this
  RFC does NOT define a schema for embedding signer keys in JSON
  (see § Security considerations).
- `issued` (optional) — POSIX timestamp stamped onto the manifest's
  `issued` field. When omitted, `fc issue` uses `--issued-at` if
  passed, or the process wall clock otherwise. When both `issued`
  and `--issued-at` are present, `--issued-at` wins.
- `expires` (optional) — POSIX timestamp for the manifest's
  `expires` field. When omitted, the manifest carries no expiry.
- `attributes[]` (optional, default `[]`) — populates the manifest's
  `metadata` bag. Duplicate keys are Framing-class rejections.
- `components[]` (optional, default `[]`) — the manifest's
  `components` declaration. Each entry follows the `component`
  sub-schema.
- `delegation` (optional, default `null`) — root cookies typically
  omit this field. When present, it points at a parent cookie id
  (32-byte hex) and MAY carry a `depth` field. Non-`null` values are
  only meaningful when the root manifest is being re-signed as a
  synthetic delegate; a hand-authored root cookie SHOULD leave this
  field unset.
- `constraints[]` (accepted for forward compatibility, MUST be empty)
  — reserved for a future FC amendment. `fc issue` rejects a
  non-empty array as Framing.
- `delegation_constraints[]` (optional, default `[]`) — per-interface
  narrowing constraints attached to a **root** cookie so operators
  can ship pre-narrowed. `fc issue` enforces only the schema shape
  here (canonical interface id, no duplicate interfaces, no duplicate
  keys within an interface); the intersection algorithm defined in
  FC-0009 § Narrowing constraints is applied downstream by any
  subsequent `fc delegate` run against the resulting envelope.

Example (matches the FC-0012 § `fc issue` documentation example):

```json
{
  "issuer":  { "kind": "did-web", "value": "auth.example.com" },
  "issued":  1789430400,
  "expires": 1789516800,
  "attributes": [
    { "key":   "fc.audience",
      "value": { "kind": "string", "value": "internal-docs" } }
  ],
  "components": [
    { "id":     "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20",
      "name":   "policy",
      "role":   "verify",
      "source": { "kind": "oci", "ref": "oci://registry/example:1.0" } }
  ],
  "delegation": null,
  "constraints": [],
  "delegation_constraints": [
    {
      "interface": "wasi:filesystem/types@0.2.3",
      "constraints": [
        { "key":   "root",
          "value": { "kind": "string", "value": "/allowed" } }
      ]
    }
  ]
}
```

## Delegation schema (`fc delegate`)

The `--manifest` input to `fc delegate` is a single JSON object with
the following shape.

A machine-readable JSON Schema (Draft 2020-12) mirror of this section
lives at `spec/FC-0019/schemas/fc-delegate-manifest.schema.json` and
references the same shared sub-schemas as the root schema through
`spec/FC-0019/schemas/definitions.schema.json`. The schema files are
normative in the sense that they MUST match FC-0019 prose; if they
diverge, this document wins and the schemas are updated.

```text
delegate-manifest := {
  "issuer":                 <issuer>,
  "issued":                 <u64>?,
  "expires":                <u64>?,
  "attributes":             [ <attribute>, ... ]?,
  "components":             [ <component>, ... ]?,
  "depth":                  <u32>,
  "delegation_constraints": [ <interface-constraints>, ... ]?
}
```

Field semantics:

- `issuer` (required) — the FC-0006 principal that will sign the
  child envelope. Same shape as § Root schema.
- `issued` (optional) — POSIX timestamp for the child manifest's
  `issued` field. Same override rules as § Root schema.
- `expires` (optional) — POSIX timestamp for the child manifest's
  `expires` field. When set and greater than the parent envelope's
  `expires`, `fc delegate` errors out with a Framing-class rejection
  rather than silently narrowing (FC-0007 § Delegation timing).
  Equal values are accepted (the boundary case is not widening).
- `attributes[]` (optional, default `[]`) — same shape as § Root
  schema.
- `components[]` (optional, default `[]`) — same shape as § Root
  schema.
- `depth` (required, `u32`) — delegation depth for the child. Root's
  depth is `0`; a direct delegate of a root is `1`; each additional
  hop `+ 1`. `fc_issuer::issue_delegate` rejects `depth == 0` at
  sign time so a spec that stamps zero surfaces as Framing.
- `delegation_constraints[]` (optional, default `[]`) —
  per-interface narrowing constraints that ride on the child
  manifest. `fc delegate` intersects this vector with whatever the
  parent envelope's manifest already carries per FC-0009 § Narrowing
  constraints (see § Layer semantics below).

Note that `delegate-manifest` does **not** carry a `delegation`
sub-object: the child's `delegation.parent` field is derived from the
`--parent` envelope's cookie id, and `delegation.depth` is derived
from the JSON `depth` field. `constraints[]` is not accepted on the
delegation schema.

Example (matches the FC-0012 § `fc delegate` documentation example):

```json
{
  "issuer":  { "kind": "did-web", "value": "delegate.example.com" },
  "issued":  1789430400,
  "expires": 1789516800,
  "attributes": [
    { "key":   "fc.audience",
      "value": { "kind": "string", "value": "internal-docs" } }
  ],
  "components": [],
  "depth": 1,
  "delegation_constraints": [
    {
      "interface": "wasi:filesystem/types@0.2.3",
      "constraints": [
        { "key":   "operations",
          "value": { "kind": "list-string", "value": ["read"] } }
      ]
    }
  ]
}
```

## Layer semantics for `delegation_constraints[]`

`delegation_constraints[]` appears on both schemas but carries subtly
different obligations at each surface.

- **On `fc issue` (root).** There is no parent to widen against, so
  the CLI enforces only the schema shape: the interface id parses
  canonically, no interface is duplicated across the vector, no key
  is duplicated within an interface. A well-formed vector survives
  the canonical CBOR round-trip and lands on the root manifest's
  `delegation_constraints` map as-is. A malformed vector surfaces as
  Framing (§ Exit codes).
- **On `fc delegate` (child).** `fc delegate` performs the same
  schema-shape check and additionally intersects the child's
  `delegation_constraints[]` with the parent envelope's already-
  merged set. The intersection algorithm is **normative in FC-0009
  § Narrowing constraints**; FC-0019 does not re-specify it. Widening
  — a child value that would relax a parent's for the same
  `(interface, key)` — is rejected as Framing so a signer cannot
  silently mint a child that carries more authority than the parent.

FC-0009 § Never widen is the single source of truth for the
widening test. A conformant producer that emits compatible JSON
does not need to reimplement the intersection; it only needs to
emit a vector that FC-0009's intersection would accept.

## Exit-code semantics for JSON parse failures

All JSON-shape rejections from the two schemas surface as **Framing**
(exit code `64`) per the FC-0012 § CLI exit-code table. Concretely
that includes:

- serde parse errors (missing required fields, wrong type, malformed
  JSON tokens),
- unknown top-level fields (see § Forward compatibility),
- unknown discriminants for `issuer.kind`, `attributes[].value.kind`,
  `components[].role`, `components[].source.kind`,
  `delegation_constraints[].constraints[].value.kind`,
- non-canonical `interface-id`, duplicate interface, or duplicate
  key within an interface (per FC-0009 § Storage),
- duplicate `attribute` key within `attributes[]`,
- non-hex characters in a hex field (`components[].id`,
  `components[].source.data`, `delegation.parent`, `bytes-hex`
  values),
- component-id length mismatch (must be 32 bytes / 64 hex chars),
- inline-component id / SHA-256 mismatch (bag-integrity failure),
- non-empty `constraints[]` on `fc issue`,
- `delegation_constraints[]` widening on `fc delegate` (see § Layer
  semantics),
- `depth == 0` on `fc delegate`.

Signer-key loading failures surface as **Config** (exit code `65`)
per FC-0012 § `fc issue` and § `fc delegate`; envelope-write failures
surface as **IssueOutput** (`71`) or **DelegateOutput** (`72`).
FC-0019 does not add any new exit codes.

## Forward compatibility

- **Unknown top-level fields SHOULD be rejected.** Both schemas MUST
  be parsed with `deny_unknown_fields`-equivalent semantics: an
  operator who writes `attribute` for `attributes` gets a hard
  Framing error rather than a silently-empty metadata bag.
- **Unknown nested fields inside typed sub-schemas SHOULD be
  rejected.** Every sub-schema in § Shared sub-schemas is closed:
  the CLI rejects `attribute-value` objects, `component` objects,
  `component-source` objects, `interface-constraints` objects, and
  `constraint` objects that carry fields not enumerated above.
- **Version bumps happen through an FC-0019 amendment.** A conformant
  producer relies on the schema shape frozen here; a new field
  arrives with a new FC-0019 minor version (§ Change log) and an
  RFC-family review, not through a silent addition in a `fc-cli`
  point release.
- **Renames are amendments, not silent aliases.** A future version
  MAY introduce a rename (e.g. `attributes[]` → `metadata[]`) but
  MUST accept both names for at least one FC-0019 minor version, and
  MUST document the deprecation in the § Change log.

Producers that want long-term compatibility SHOULD emit only the
fields defined in this document. Consumers (fc-cli or a
conformant substitute) SHALL reject unknown fields.

## Security considerations

- **Signer material is out of scope.** Neither schema carries the
  signer's private key. The `--signer <hex-or-path>` flag on
  `fc issue` and `fc delegate` is the only path for private-key
  material; FC-0019 does NOT define a JSON schema for embedding
  signer keys in the manifest. A producer that wants to bundle the
  signer key alongside the manifest MUST do so out of band (a
  separate file, a secret manager, a hardware token) — putting the
  signer key in the JSON would defeat the FC-0006 principal /
  signature separation.
- **Component bytes ride in the envelope, not in the schema.** An
  `inline-hex` component source declares the bytes on the JSON, but
  the SHA-256 identity check happens in the reference runtime's
  bag-integrity layer (FC-0002 § Bag integrity). A producer that
  emits a mismatched `(id, data)` pair MUST expect Framing. Third-
  party producers SHOULD compute the SHA-256 themselves rather than
  copy an `id` from the fixture that generated the bytes.
- **`delegation_constraints[]` does not implement policy.** The
  vector declares intent; the runtime applies the intersection and
  the per-interface narrowing predicates (FC-0011). A producer
  that emits `delegation_constraints[]` MUST NOT assume the runtime
  will "believe" the field verbatim — it will re-derive the
  effective set from the chain.
- **`opaque` issuer identity is unauthenticated.** The `opaque`
  variant on `issuer.kind` carries an arbitrary string; the
  reference runtime treats it as an identifier the trust-store
  entries pin explicitly. Producers that need cryptographically
  bound identity SHOULD prefer `did-web`, `did-key`, or `spiffe`.

## Conformance

A conforming runtime SHALL accept the two schemas as specified in
§ Root schema and § Delegation schema. Concretely:

- SHALL parse the field names, types, and discriminants exactly as
  described.
- SHALL reject unknown top-level and nested fields (§ Forward
  compatibility).
- SHALL surface Framing errors (exit code `64`) for the parse
  failures enumerated in § Exit-code semantics.
- SHALL apply the FC-0009 § Narrowing constraints intersection on
  `fc delegate` and reject widening as Framing.

A conforming producer SHALL emit only fields defined in this
document and SHALL emit `interface-id` in the canonical
`namespace:package/interface@version` form. Additional
CLI-specific behaviours — e.g. `--issued-at` overriding the
manifest's `issued`, `--signer` accepting inline hex vs. a file
path — are runtime-side concerns and out of scope for FC-0019.

FC-0019 is a **wire-shape RFC**: an alternate-language producer that
emits identical JSON to what `fc-cli` accepts is conformant to
FC-0019 whether or not it also implements the FC-0012 reference-
runtime CLI surface.

## Open questions

- **Machine-readable schema artefact.** Resolved. Draft 2020-12 JSON
  Schema mirrors of the root and delegation schemas ship under
  `spec/FC-0019/schemas/` (see § References). The prose here remains
  the authoritative source; the schema files must match it and are
  updated if they diverge. The companion CDDL artefact for the CBOR
  wire side is also resolved: `spec/FC-0002/schemas/fortunecookie-
  wire.cddl` formalises the FC-0002/FC-0003/FC-0006/FC-0009/FC-0014
  wire types (see [FC-0002 §Machine-readable wire schema](./FC-0002-artifact-format.md#machine-readable-wire-schema)).
  Third-party tools that produce or validate `.fc` envelopes without
  reading Rust source can now pin to that file rather than mirroring
  the RFC prose by hand.
- **Signer-key envelope.** Some operators would prefer a single
  self-contained JSON blob that carries both the manifest and a
  reference to the signing key (e.g. a KMS URI). Deferred: it would
  couple this RFC to a key-material vocabulary that FC-0006 does
  not yet fix.
- **Stream input.** Resolved. Both subcommands recognise `--manifest -`
  as a stdin sentinel with an 8 MiB payload cap; the normative
  contract is formalised in [FC-0020 — CLI Stream Ergonomics for
  `fc issue` and `fc delegate`](./FC-0020-cli-stream-ergonomics.md).
  FC-0020 does not change the JSON wire shape defined here; it pins
  the source-side conventions so a third-party producer can rely on
  them not drifting silently.
- **JSON schema surface — arbitrary scheme strings on
  `issuer.kind`.** *Resolved in v0.2.* The wave-24 `fc-trust-store`
  TOML surface accepts arbitrary scheme strings for the
  `principal.type` field per FC-0021 § Extension model; keeping the
  JSON path enumerated at the four FC-0006 defaults would have made
  a third-party scheme registerable through TOML but not JSON. v0.2
  replaces the four-enum `issuer.kind` with an RFC-3986-shaped
  pattern (`^[a-z][a-z0-9+.-]*(?::[a-z0-9+.-]*)?$`) that admits the
  four defaults verbatim, the DID-method-family colon spellings
  (`did:web`, `did:key`), and third-party schemes
  (`corp:employee-id`, `pkcs11`) while rejecting whitespace,
  uppercase letters, and other unstructured input. The scheme is
  still validated against the runtime's
  `PrincipalResolverRegistry` at CLI entry — a `kind` whose scheme
  no resolver owns surfaces as
  `RegistryError::UnknownScheme` (Framing) per FC-0021 §
  Conformance.
- **Operator-facing TOML schema — sibling artefact.** *Informational.*
  The wave-26 companion artefact
  [`spec/FC-0012/schemas/trust-config.schema.json`](./FC-0012/schemas/trust-config.schema.json)
  formalises the `fc verify --trust-config <path>` TOML surface —
  the operator-side counterpart of the JSON manifest surface
  FC-0019 formalises here. Both surfaces use the **same** open
  scheme pattern `^[a-z][a-z0-9+.-]*(?::[a-z0-9+.-]*)?$` on their
  principal-kind fields: FC-0019 pins it on `issuer.kind`, and
  `trust-config.schema.json` pins the same pattern under
  `#/$defs/scheme` and applies it to `[[signer]].principal.type`,
  `[[trusted_signer]].type`, `[[principal_resolver]].scheme`, and
  the resolver-backed `key_ref.type`. The operator TOML surface
  complements the JSON manifest surface FC-0019 formalises; both
  use the same open-scheme pattern, so a third-party validator
  (Terraform provider, IDE extension, CI linter) that wants to
  cover both surfaces can share one scheme-shape regex across
  them. FC-0019 does not depend on the TOML file at wire level —
  the shared regex is the only coupling — but a producer that
  ships tooling for both surfaces SHOULD track FC-0012's schema
  change log alongside this one.

## References

- FC-0002 — Artifact Format (envelope shape; bag integrity).
- FC-0006 — Signature and Evidence Model (issuer principal
  vocabulary; signer key channel).
- FC-0007 — Delegation Semantics (parent cookie id; depth; timing
  clamp).
- FC-0009 — Capability Grant Model (§ Narrowing constraints as the
  normative source for the intersection algorithm; § Interface
  identity; § Storage).
- FC-0011 — Standard Capability Vocabulary (constraint kinds and
  per-interface narrowing predicates).
- FC-0012 — Reference Runtime (§ `fc issue` and § `fc delegate` CLI
  sections; § CLI exit-code table).
- FC-0018 — Phase 6 Role Exports (component `role` vocabulary).
- Reference implementation: `runtime/crates/fc-cli/src/issue.rs`,
  `runtime/crates/fc-cli/src/delegate.rs`, and
  `runtime/crates/fc-cli/src/json_constraints.rs`.
- Machine-readable schema artefacts: `spec/FC-0019/schemas/` —
  `fc-issue-manifest.schema.json`, `fc-delegate-manifest.schema.json`,
  and the shared `definitions.schema.json`, together with a `README.md`
  describing how to consume them (ajv, jsonschema, cue, Rust
  `jsonschema` crate). The schemas are normative in the sense that
  they must match this document; if they diverge, this document wins.
- Sibling operator-facing schema: `spec/FC-0012/schemas/`
  `trust-config.schema.json` mirrors the `fc verify --trust-config`
  TOML surface (see § Open questions § Operator-facing TOML schema
  above). It uses the same RFC 3986 scheme-shape pattern on its
  principal-kind fields; FC-0019 does not depend on that file at
  wire level but third-party tooling that covers both surfaces
  MAY share the pattern.
