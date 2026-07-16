# FC-0009 — Capability Grant Model

- **Status:** Draft
- **Version:** 0.1
- **Depends on:** FC-0001, FC-0003, FC-0004, FC-0005, FC-0006
- **Enables:** FC-0010, FC-0011

## Abstract

This document specifies how a FortuneCookie authorization decision names the
capabilities it grants and how those grants are typed, constrained,
attenuated, and traced. It defines a *grant description* — serializable data
that can cross artifact and network boundaries — as distinct from an
*actual capability* — a Component Model resource or import that is not
serializable and cannot exist outside a runtime.

FortuneCookie authorizes; it does not itself deliver capabilities. The
runtime capability broker (FC-0010) materializes grant descriptions into
actual capabilities and enforces every constraint the grant carries.

## Motivation

Prior sketches of "capability-oriented authorization" collapsed two very
different things:

- The *statement* that a subject may perform an operation.
- The *ability* to perform it.

Only the first is meaningful across a cookie boundary. The second is
inseparable from the runtime that materializes it: a `wasi:http/outgoing-
handler` handle only makes sense as a Component Model resource in a
running verifier.

Separating these lets FortuneCookie:

- express authorization portably;
- respect the Component Model's capability discipline;
- attenuate at the boundary between grant description and runtime
  capability, not inside the guest;
- carry unforgeable provenance from grant to capability handle.

## Design principles

- **Grants describe. Capabilities are.** A grant is serialisable data. A
  capability is a runtime resource with lifetime and identity.
- **A grant is anchored on a WIT identity.** The vocabulary of what can be
  granted is the vocabulary of Component Model interfaces — `wasi:*`,
  `fortunecookie:*`, and organizational packages.
- **Attenuation is enforced by the broker.** The runtime never hands the
  guest an unrestricted underlying resource and hopes the guest respects a
  metadata annotation.
- **Every capability traces to a cookie.** A capability handle exposes,
  through a dedicated interface, the FortuneCookie that authorised it,
  the delegation chain, and the effective constraints.
- **Grants can only decrease.** Delegation can add constraints; it cannot
  remove them. A grant that appears to widen its parent is a
  `manifest-error`.

## Grant description

A **grant description** names an authorised interface and its constraints.
It is CBOR-serialisable and carries no runtime state.

The CDDL is:

```cddl
grant = {
    interface:   interface-id,
    ? resource:  tstr,                     ; resource class within the interface
    ? operations: [+ tstr],                ; permitted operations/methods
    ? constraints: [* constraint],         ; typed further restrictions
    ? expires-at:  posix-time,
    ? provenance:  grant-provenance,
}

interface-id = {
    namespace: tstr,                       ; e.g. "wasi"
    package:   tstr,                       ; e.g. "filesystem"
    interface: tstr,                       ; e.g. "types"
    version:   tstr,                       ; e.g. "0.2.3"
}

constraint =
      string-constraint
    / bytes-constraint
    / integer-constraint
    / boolean-constraint
    / list-string-constraint

string-constraint       = { "kind": "string",       "key": tstr, "value": tstr }
bytes-constraint        = { "kind": "bytes",        "key": tstr, "value": bstr }
integer-constraint      = { "kind": "integer",      "key": tstr, "value": int  }
boolean-constraint      = { "kind": "boolean",      "key": tstr, "value": bool }
list-string-constraint  = { "kind": "list-string",  "key": tstr, "value": [* tstr] }

grant-provenance = {
    cookie-id:        component-id,        ; issuing cookie (FC-0003)
    signers:          [+ signer-ref],      ; signer principals from FC-0006
    delegation-chain: option<component-id>, ; digest of ancestry, if any
    issued-at:        posix-time,
}

signer-ref = { "type": tstr, "value": tstr }
```

### Interface identity

Every grant names a Component Model interface. The four fields
(`namespace`, `package`, `interface`, `version`) form the canonical WIT
identity. For example:

```yaml
interface:
    namespace: "wasi"
    package:   "filesystem"
    interface: "types"
    version:   "0.2.3"
```

Renders as `wasi:filesystem/types@0.2.3` — the string the WIT tooling
uses. Runtimes SHOULD accept both the four-field form (canonical) and the
string form (input); they SHALL emit only the four-field form when
producing grant descriptions.

Version identifiers are semver-compatible where the underlying package
follows semver.

### Resource and operations

Some interfaces are broad enough that "grant of the interface" is too
coarse. Two orthogonal refinements:

- `resource` names the specific resource class in the interface
  (`descriptor`, `outgoing-handler`, `session`).
- `operations` lists the permitted operations against that resource.

Neither is required. A grant of `wasi:clocks/wall-clock@0.2.3` needs
neither because the interface is small and non-mutating; a grant of
`wasi:filesystem/types@0.2.3` almost always names a `descriptor`
resource and a restricted operation set.

### Constraints

Constraints are typed key-value pairs. Well-known keys are documented per
interface (see §Standard capability vocabulary). Runtimes SHALL ignore
unknown constraint keys **only** when the interface's grant descriptor
explicitly permits forward-compatible extensions; otherwise, an unknown
constraint is a `grant-error` and the grant SHALL NOT be materialised.

Constraints are typed rather than freeform strings so the broker can
enforce them programmatically. `path-prefix` as a `string-constraint`
lets the broker anchor the filesystem descriptor's root; the guest
cannot escape by re-interpreting a magic string.

### Expiration

`expires-at` is a POSIX-time upper bound on the grant. A grant with no
`expires-at` inherits the cookie's `expires` (FC-0003); a grant with an
`expires-at` earlier than the cookie's expires narrows the window and
this is the expected pattern.

A capability materialised from a grant SHALL be revoked no later than
`expires-at`. Revocation is broker-implementation detail (FC-0010); the
guarantee here is that the broker refuses to *materialise* an expired
grant and MUST invalidate a live capability once its grant expires.

### Provenance

Every grant carries provenance back to the cookie that authorised it:

- `cookie-id` — SHA-256 of the manifest that produced this grant.
- `signers` — the signer principals whose signatures verified for that
  cookie (FC-0006).
- `delegation-chain` — a single hash summarising the ancestry when the
  cookie is a delegate; the computation is defined below and inherited
  by FC-0007.
- `issued-at` — POSIX time the grant was produced.

Provenance is populated by the runtime when it emits a grant description;
guest components SHALL NOT set it. Provenance MUST survive attenuation
(§Attenuation rules) — a child grant's provenance names its own cookie,
but `delegation-chain` binds it back to the root.

### Delegation-chain hash

The `delegation-chain` field is defined normatively here. FC-0007
inherits this definition and does not redefine it.

For a cookie `C`:

- **If `C` is not a delegate** (its manifest has no `delegation`
  record, FC-0003), then `delegation-chain = none`.
- **If `C` is a delegate** with ancestor chain
  `A₁, A₂, …, Aₙ` where `A₁` is the root and `Aₙ` is `C`'s immediate
  parent, then

  ```
  delegation-chain = SHA-256(
      cookie-id(A₁) || cookie-id(A₂) || … || cookie-id(Aₙ)
  )
  ```

  where `cookie-id(Aᵢ)` is the 32-byte SHA-256 of the canonical
  manifest of `Aᵢ` (FC-0002/FC-0003 §Cookie identity). Concatenation
  is byte-level with no separator.

The hash covers the ancestry **up to but not including** `C`. The
current cookie's identity is already surfaced by
`grant-provenance.cookie-id`; including it in `delegation-chain` would
be redundant. Verifiers reconstruct the chain and re-compute the hash
from the ancestor cookie ids resolved through FC-0007.

Because `cookie-id` is a function of the fully-signed canonical
manifest, and `delegation-chain` covers only cookie ids, a verified
`delegation-chain` transitively authenticates the entire ancestry
under the trust of the ancestor signers — no additional evidence is
required beyond the ancestor manifests.

## Requested vs. effective grants

A component may *request* a grant it does not receive. The runtime
distinguishes two objects:

- **Requested grant** — a grant description emitted by a component's
  `authorize` output (or by an application layer). Names the desired
  interface, resource, operations, and constraints.
- **Effective grant** — a grant description as materialised by the
  broker, after the broker has applied host-side attenuation and the
  runtime's trust policy.

An effective grant SHALL NOT be broader than the requested grant on any
dimension. If host policy narrows a requested grant, the requested and
effective descriptions may differ; the audit log SHOULD include both.
Guest components see only the effective grant on the resulting
capability's `grant-evidence` interface (§Provenance access).

## Attenuation rules

Attenuation is the reduction of authority. Grants may be attenuated at
three points:

1. **Issuer.** The issuer bounds every dimension when signing the cookie.
2. **Delegator.** A delegating holder may issue a child cookie that
   narrows any dimension. It may never widen.
3. **Broker.** Host policy may reduce the effective grant further at
   materialisation time (for example, drop `write` from an operations
   list when the host is running in read-only mode).

Attenuation is monotone across all three points. Formally, for a grant
`g` and its attenuation `g'`:

- `g'.interface == g.interface`.
- `g'.resource == g.resource` or `g'.resource ⊊ g.resource` for
  interfaces where resources are sets (rare; see §Standard capability
  vocabulary).
- `g'.operations ⊆ g.operations`.
- For every constraint `c` in `g'`, `c` either equals a constraint in
  `g` or *narrows* it in a semantics-defined way.
- `g'.expires-at ≤ g.expires-at`.

Interfaces SHALL define, in their FC-0011 vocabulary entry, what
"narrowing" means for each of their well-known constraint keys. Example:

- `wasi:filesystem/types@0.2.3` — `path-prefix` narrows when the child
  prefix is a prefix-string of the parent prefix.
- `wasi:http/outgoing-handler@0.2.0` — `authority` list narrows when
  the child list is a subset; `methods` narrows the same way.
- `wasi:sockets/tcp@0.2.3` — `authority-cidr` narrows when the child
  CIDR is contained in the parent.

A grant that is not a valid attenuation of its predecessor is a
`grant-error`.

## Standard capability vocabulary

FC-0009 fixes the following capability vocabulary for version `0.1`.
Each entry names the WIT interface, the well-known constraint keys, and
their narrowing semantics. The complete catalogue for the ecosystem
lives in FC-0011; this section is the mandatory core.

### `wasi:clocks/wall-clock@0.2.3`

- Constraints: none defined.
- Runtimes always grant this in a deterministic manner (FC-0005
  §Determinism).

### `wasi:random/random@0.2.3`

- Constraints: `deterministic` (bool). When `true`, the broker returns a
  seeded generator; the seed source is a broker configuration.

### `wasi:http/outgoing-handler@0.2.0`

- Constraints:
  - `authority` (`list-string`) — allowed hosts. Narrowing: subset.
  - `methods` (`list-string`) — allowed HTTP methods. Narrowing: subset.
  - `path-prefix` (`string`) — required URL path prefix. Narrowing:
    prefix-extension.
  - `max-request-body-bytes` (`integer`) — narrowing: `≤`.
  - `max-response-body-bytes` (`integer`) — narrowing: `≤`.

### `wasi:filesystem/types@0.2.3`

- Resource: `descriptor`.
- Constraints:
  - `root` (`string`) — anchor path. Narrowing: prefix-extension.
  - `operations` (`list-string`) — subset of `["read","write","stat",
    "list","create"]`. Narrowing: subset.
  - `follow-symlinks` (`boolean`) — narrowing: `true → false`.
  - `expires-at` (`integer`) — narrowing: `≤`.

### `fortunecookie:evidence/signatures@0.1.0`

- Constraints: none defined.
- Grant of this interface exposes the artifact's signature evidence
  (FC-0006) to the guest. Runtimes SHOULD grant it by default to
  constraint components performing executable trust evaluation.

Additional interfaces — identity providers, TPM measurement, PKCS#11,
KMS integrations, cloud-provider workload identity — are catalogued in
FC-0011.

### WASI version pins

The vocabulary above names specific WASI package versions. FC-0009 pins
these versions normatively so that portability across runtimes is
predictable. The complete pinned set for `fortunecookie:*@0.1.0`:

| WIT package                          | Pinned version |
| ------------------------------------ | -------------- |
| `wasi:clocks/wall-clock`             | `0.2.3`        |
| `wasi:clocks/monotonic-clock`        | `0.2.3`        |
| `wasi:random/random`                 | `0.2.3`        |
| `wasi:filesystem/types`              | `0.2.3`        |
| `wasi:filesystem/preopens`           | `0.2.3`        |
| `wasi:http/types`                    | `0.2.0`        |
| `wasi:http/outgoing-handler`         | `0.2.0`        |
| `wasi:http/incoming-handler`         | `0.2.0`        |
| `wasi:sockets/tcp`                   | `0.2.3`        |
| `wasi:sockets/udp`                   | `0.2.3`        |

Amendment policy:

- **Pin bumps are RFC amendments.** A pinned version SHALL NOT be
  advanced by runtime configuration, tooling choice, or
  cargo-component autofetch. A proposed bump lands as an amendment to
  this RFC.
- **Runtimes MAY support multiple concurrent versions.** A
  conformant runtime SHALL provide the pinned versions above; it MAY
  additionally provide neighbouring versions for components built
  against a different pin. Multi-version support is a runtime
  configuration choice, not a specification requirement.
- **Ecosystem catalogue.** FC-0011 will maintain the ecosystem-wide
  pin table for the broader vocabulary (identity providers, KMS,
  cloud-metadata, TPM, PKCS#11). The `fortunecookie:*` package pins
  (FC-0004, FC-0006, this RFC, FC-0010) remain with those RFCs;
  FC-0011 pins only the third-party WIT packages the vocabulary
  imports.
- **Preview 3 migration.** WASI Preview 3 is under active
  development. When it stabilises, a dedicated RFC will define the
  migration — mixed-preview support is not attempted at 0.1.

Runtimes SHALL surface which pinned versions they support in their
conformance statement (FC-0012 § Conformance statement).

## Grant lifecycle

```
    ┌───────────────────────────┐
    │ FortuneCookie evaluation  │  produces requested-grants
    └────────────┬──────────────┘
                 │
                 ▼
    ┌───────────────────────────┐
    │ Broker admits / narrows   │  produces effective-grants
    └────────────┬──────────────┘
                 │
                 ▼
    ┌───────────────────────────┐
    │ Broker materialises       │  produces capability handles
    └────────────┬──────────────┘
                 │
                 ▼
    ┌───────────────────────────┐
    │ Component uses handle     │  bounded by constraints
    └────────────┬──────────────┘
                 │
                 ▼
    ┌───────────────────────────┐
    │ Capability expires /      │
    │ revoked / handle dropped  │
    └───────────────────────────┘
```

Materialisation, revocation, and capability handle semantics are
specified in FC-0010.

## Revocation

Grants may be revoked. Sources of revocation:

- **Time.** Reaching `expires-at`.
- **Cookie revocation.** The issuer publishes a revocation for the
  cookie id; the broker MUST refuse to materialise new grants and
  SHOULD invalidate live capabilities that trace to that cookie.
- **Signer revocation.** A signer's key is revoked; every cookie signed
  only by that signer becomes untrusted.
- **Host policy.** The runtime configuration changes to disallow the
  interface, or narrows what may be granted.

Revocation liveness is a broker property. FC-0009 does not mandate how
quickly a revocation propagates; FC-0010 sets recommended defaults.

## Provenance access

A capability handle materialised by the broker exposes provenance to
its guest through the `fortunecookie:authorization@0.1.0/grants`
interface:

```wit
package fortunecookie:authorization@0.1.0;

interface grants {
    use fortunecookie:core/types.{component-id, attribute-value, posix-time};

    record interface-id {
        namespace: string,
        package:   string,
        interface: string,
        version:   string,
    }

    variant constraint {
        string-value(tuple<string, string>),
        bytes-value(tuple<string, list<u8>>),
        integer-value(tuple<string, s64>),
        boolean-value(tuple<string, bool>),
        list-string-value(tuple<string, list<string>>),
    }

    record signer-ref {
        kind:  string,
        value: string,
    }

    record grant-provenance {
        cookie-id:        component-id,
        signers:          list<signer-ref>,
        delegation-chain: option<component-id>,
        issued-at:        posix-time,
    }

    record effective-grant {
        interface:   interface-id,
        resource:    option<string>,
        operations:  list<string>,
        constraints: list<constraint>,
        expires-at:  option<posix-time>,
        provenance:  grant-provenance,
    }

    /// A guest may enumerate every effective grant it currently holds.
    /// The broker MUST return only grants materialised for this
    /// component instance; grants for other instances are not visible.
    list: func() -> list<effective-grant>;
}
```

Provenance is read-only. The guest SHALL NOT be able to forge
`cookie-id`, `signers`, or `delegation-chain`. Runtimes SHALL enforce
this by populating the resource inside the host, not the guest.

## Auditing

Every materialised grant SHOULD be logged with:

- Cookie id.
- Effective grant description (canonical CBOR).
- Signer(s) whose signature admitted the cookie.
- Timestamp.
- Requester (which component instance).

The audit record is what makes offline explanation possible. FC-0010
defines the runtime interface for emitting audit events.

## Grant-producing interface

Components that participate in authorisation output requested grants via
`fortunecookie:authorization@0.1.0/authorizer`. This is a **distinct
interface** from `fortunecookie:core/produce` (FC-0004), which emits
attributes; the two names have been kept apart deliberately so that
`component-role` (FC-0003) can distinguish them:

- `produce` (FC-0004): attribute production; role `"produce"`.
- `authorizer.authorize` (FC-0009, here): grant production; role
  `"authorize"`.

```wit
package fortunecookie:authorization@0.1.0;

interface authorizer {
    use fortunecookie:core/types.{explanation, posix-time};
    use grants.{interface-id, constraint};

    record requested-grant {
        interface:   interface-id,
        resource:    option<string>,
        operations:  list<string>,
        constraints: list<constraint>,
        expires-at:  option<posix-time>,
    }

    variant authorize-result {
        ok(list<requested-grant>),
        deny(explanation),
    }

    authorize: func() -> authorize-result;
}
```

A component exporting `authorizer` participates in the authorization
phase alongside `verify` (FC-0004); the runtime aggregates its output
into the final grant set the broker sees.

## Interaction with the core interfaces

FC-0004 keeps `verify` as the core decision function. `authorizer` adds
a second output shape: rather than a boolean-ish `decision`, it emits
`requested-grants`.

The precise interaction with the aggregate decision is normative and
specified in FC-0005 §Decision aggregation and grant integration. The
summary:

- `verify` produces the top-level `allow`/`deny`/`abstain`/`challenge`.
- `authorizer.authorize` returns either `deny(explanation)` — treated
  as a `verify.deny` at aggregation — or `ok(list<requested-grant>)`
  when the component permits the operation.
- Requested grants are unioned into the effective grant set **only**
  when the final aggregate decision is `allow`. On any other outcome
  (`deny`, `abstain`, `challenge`) they are discarded and no capability
  is materialised.

## Security considerations

- **Constraint semantics are load-bearing.** A wrong "narrowing" rule in
  FC-0011 can silently widen authority under delegation. Every vocabulary
  entry SHALL define the narrowing predicate explicitly.
- **Provenance is not consent.** A capability's `signers` field lists
  who signed, not who owns the resource. Applications MUST NOT infer
  ownership from provenance.
- **Effective vs. requested divergence must be visible.** If the broker
  silently narrows a grant, the guest should learn via
  `grants.list()`; hiding the divergence risks bugs where guests assume
  they got what they asked for.
- **Serialisable grants can be transported.** A grant description is
  data; it can be logged, cached, or shipped elsewhere. Applications
  SHALL treat grants as sensitive when their `constraints` reveal
  internal topology (allowlists, cloud accounts).

## Open questions

- Should grants support **transferability**? A grant currently belongs
  to the component instance it was materialised for. A resource-token
  model that lets components hand grants to other components would
  need explicit language.
- Should grants declare **quotas** as first-class constraints (request
  count, byte volume) rather than leaving those to per-interface
  vocabulary?
- Should **negative constraints** ("must not access X") be permitted, or
  are they always expressible as a narrower positive constraint?
- How does an application inject **request-time context** into the
  grant model (e.g., the specific resource being accessed), given
  that grants are pre-computed at verification time?

## References

- FC-0002 — Artifact Format.
- FC-0003 — Manifest Schema.
- FC-0004 — Standard WIT Interfaces.
- FC-0005 — Execution Model.
- FC-0006 — Signature and Evidence Model.
- FC-0010 — Runtime Capability Broker.
- FC-0011 — Standard Capability Vocabulary.
- WebAssembly Component Model — <https://component-model.bytecodealliance.org/>.
- WASI Preview 2 — <https://github.com/WebAssembly/WASI>.
