# FC-0003 — Manifest Schema

- **Status:** Draft
- **Version:** 0.1
- **Depends on:** FC-0001, FC-0002
- **Enables:** FC-0005, FC-0007

## Abstract

This document defines the schema of a FortuneCookie manifest — the CBOR
payload of the signed envelope defined in FC-0002. The schema is expressed in
CDDL (RFC 8610). It normatively fixes field names, types, and cardinalities
for manifest schema version `1`.

## Design principles

- **Small surface.** The manifest describes what needs to be resolved and
  executed; policy semantics live in components.
- **Stable field identifiers.** Field names are UTF-8 strings, not integers.
  Human readability during debugging outweighs a few bytes of size.
- **No floating-point.** All numeric fields are integers or fixed-format
  timestamps. Floats are prohibited by FC-0002's canonical CBOR rules.
- **Content-addressed everything.** Components and delegation parents are
  referenced by cryptographic digest, not by name.

## Cookie identity

The **cookie id** is not a stored field. It is the SHA-256 digest of the
canonical CBOR encoding of the manifest payload (the payload of the
`COSE_Sign_Tagged` structure in the envelope). Any tool that needs to
reference a cookie — a delegation parent link, a cache key, an audit log
entry — SHALL derive the id this way.

Storing the id inside the manifest would create a self-reference and make
canonical encoding impossible.

## CDDL

```cddl
; FortuneCookie manifest, schema version 1.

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

principal = did-web / did-key / spiffe-id / opaque-principal

did-web         = { "type": "did:web",  "value": tstr }   ; e.g. auth.example.com
did-key         = { "type": "did:key",  "value": tstr }   ; RFC-draft did:key
spiffe-id       = { "type": "spiffe",   "value": tstr }   ; e.g. spiffe://example.com/svc
opaque-principal = { "type": "opaque",  "value": tstr }   ; runtime-specific fallback

; ─── Time ──────────────────────────────────────────────────────────────────

posix-time = uint     ; seconds since 1970-01-01T00:00:00Z, no leap seconds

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
      "embedded"                          ; bytes are in the envelope's component bag
    / oci-ref                             ; OCI registry reference
    / https-ref                           ; HTTPS URL
    / cas-ref                             ; content-addressable storage

oci-ref    = { "scheme": "oci",   "value": tstr }   ; e.g. oci://registry/x/fc/time-window:1.2.0
https-ref  = { "scheme": "https", "value": tstr }
cas-ref    = { "scheme": "cas",   "value": tstr }   ; opaque identifier resolved by runtime

capability-import = tstr                 ; well-known capability name, see FC-0009

; ─── Execution graph ───────────────────────────────────────────────────────

execution-graph = {
    ? edges:   [* graph-edge],           ; explicit dependency edges between components
    ? verify:  [* tstr],                 ; ordered set of verify-component names to poll
    ? imports: [* attribute-import],     ; cross-cookie attribute imports (delegates only)
}

graph-edge = { "from": tstr, "to": tstr }   ; component names, both must appear in components[]

; Cross-cookie attribute imports let a delegate consume an attribute
; produced by one of its ancestors without introducing a name conflict
; in its own manifest. Valid only when `delegation` is present.
;
; Semantics defined normatively in FC-0007 § Cross-cookie attribute
; imports.
attribute-import = {
    from:   component-id,                ; ancestor cookie id (must appear in delegation.via or be resolvable)
    key:    attribute-key,               ; attribute name in the ancestor's bag
    ? as:   attribute-key,               ; local rename (default: same as `key`, but prefixed with `<hex(from)[..12]>::`)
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

## Field semantics

### `version`

Manifest schema version. This document defines `1`. A verifier that does not
implement the received version SHALL reject the artifact before signature
validation is attempted for policy purposes (rejection is not a policy
outcome).

### `issuer`

The logical issuer principal. This is distinct from the COSE signer identity:
one issuer may sign with several keys, and one key may sign for several
issuers. Trust decisions (FC-0006) evaluate both the principal and the
signer.

### `issued`, `not-before`, `expires`

Wall-clock times sourced from the runtime's `clock` capability (FC-0009).
The runtime SHALL reject if:

- `issued` is in the future relative to the verification clock (with a
  configured skew tolerance);
- `not-before` is set and the verification clock is earlier;
- `expires` is set and the verification clock is later.

Rejection at this stage is a framing failure, not a policy failure.

### `nonce`

Optional. When present, the verifier MAY require single-use semantics via an
external replay cache. The nonce is not interpreted by the runtime.

### `components`

The ordered array of components declared by this cookie. Names SHALL be
unique within the manifest. Order is significant only when `graph` is
absent; see FC-0005 for graph construction.

Each component declares exactly one `role`. The five roles correspond to
the five standard interfaces a component may export:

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
`component-id` with different `role` values and distinct `name`s.

Every component whose `source` is `"embedded"` SHALL have matching bytes in
the envelope's component bag (FC-0002). Every component whose `source` is a
reference SHALL be resolved through the mechanisms of FC-0008.

### `graph`

When present, `graph.edges` declares data dependencies between components,
and `graph.verify` names the constraint components whose decisions are
aggregated (FC-0005). When absent, the runtime constructs an implicit graph
using each component's `provides` and `consumes` fields.

An explicit `graph` overrides implicit inference; if a component appears in
no edge, it is executed only if its role is `verify` or `explain`.

`graph.imports` is valid only when the manifest carries a `delegation`
record. Each entry names an attribute from a specific ancestor cookie and
optionally renames it into the delegate's local attribute namespace.
Cross-cookie composition semantics are specified in FC-0007
§Cross-cookie attribute imports.

### `delegation`

Present iff this cookie is a delegate. `parent` is the cookie id of the
immediate parent. `via` lists the ancestry root-first for compact
verification; if omitted, the verifier reconstructs it by walking parents.
`depth` MAY be used to enforce a maximum delegation depth policy in the
verifier configuration.

Delegation semantics — including how components are effectively unioned
across the chain — are specified in FC-0007.

### `metadata`

An opaque key-value bag. Well-known keys are namespaced by reverse-DNS
convention (e.g. `"com.example.audience"`). The runtime SHALL NOT let
metadata influence authorization decisions. Metadata MAY influence tooling,
audit logs, and explanation components.

## Well-known metadata keys

Version `1` reserves the following keys:

| Key                | Type   | Purpose                                              |
| ------------------ | ------ | ---------------------------------------------------- |
| `fc.audience`      | tstr   | Human-readable audience label (e.g. "prod-api").     |
| `fc.subject`       | tstr   | Human-readable subject label (identity, resource).   |
| `fc.purpose`       | tstr   | Freeform short description.                          |
| `fc.toolchain`     | tstr   | Issuer toolchain version, for diagnostics.           |

Additional well-known keys are added by RFC amendment.

## Example manifest (informative, JSON-like rendering)

The following JSON-shaped rendering illustrates the fields; the on-the-wire
form is canonical CBOR.

```json
{
  "version": 1,
  "issuer":  { "type": "did:web", "value": "auth.example.com" },
  "issued":  1789430400,
  "expires": 1789516800,
  "components": [
    {
      "id":      "<32-byte SHA-256 of the time-window component bytes>",
      "name":    "business-hours",
      "role":    "verify",
      "source":  "embedded",
      "imports": ["clock"],
      "config":  { "tz": "America/Los_Angeles", "open": "09:00", "close": "17:00" }
    },
    {
      "id":      "<32-byte SHA-256 of the github-team component bytes>",
      "name":    "gh-eng-team",
      "role":    "verify",
      "source":  { "scheme": "oci", "value": "oci://registry.example.com/fc/github-team:2.3.1" },
      "imports": ["http", "identity"],
      "config":  { "org": "example", "team": "engineering" }
    }
  ],
  "graph": {
    "verify": ["business-hours", "gh-eng-team"]
  },
  "metadata": {
    "fc.audience": "internal-docs",
    "fc.subject":  "employee",
    "fc.purpose":  "document-access"
  }
}
```

## Determinism

Given a logical manifest, canonical CBOR (FC-0002) produces a byte-identical
payload. This means:

- The cookie id is a pure function of the manifest content.
- Two independent tools that produce the same logical manifest produce
  bit-identical `.fc` files (given the same signing key and toolchain).
- Diff-friendly review is possible on the CBOR-decoded JSON form.

## Compatibility

Version `1` producers SHALL emit only the fields defined above. Verifiers
SHALL reject unknown top-level fields; extensibility happens through a
future manifest version, not through opportunistic field additions. This
prevents ambient trust in unspecified data.

Metadata is not affected by this rule — the metadata map is expressly the
extension point for tool-defined data that does not influence
authorization.

## Security considerations

- The signature covers the manifest but not, directly, referenced component
  bytes. Verifiers MUST validate every referenced component against the
  hash declared in `components[].id` before instantiation (FC-0008,
  FC-0005).
- Because `components[].id` is the sole binding between the manifest and
  runtime code, a weak identity hash breaks the whole model. Version `1`
  fixes SHA-256. Cryptographic agility for identity is deferred to a
  future RFC alongside signature agility (FC-0006).
- `metadata` is not part of any policy computation. Trust boundaries SHALL
  NOT rely on metadata values.

## Open questions

- Should `component-decl.config` be a typed schema per component instead of
  an unstructured map? Typed configs give better tooling but push per-
  component schemas into the manifest layer.
- Should `graph` be mandatory once the ecosystem matures, to avoid implicit
  attribute-name coupling between components?
- Is `nonce` best positioned in the manifest or in the COSE unprotected
  header?

## References

- RFC 8610 — Concise Data Definition Language (CDDL).
- RFC 8949 — CBOR.
- FC-0002 — Artifact Format.
- FC-0006 — Trust and Signature Model.
- FC-0007 — Delegation Semantics.
