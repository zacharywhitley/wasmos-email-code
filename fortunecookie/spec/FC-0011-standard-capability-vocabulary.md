# FC-0011 — Standard Capability Vocabulary

- **Status:** Draft
- **Version:** 0.1
- **Depends on:** FC-0004, FC-0006, FC-0009, FC-0010
- **Enables:** FC-0012

## Abstract

FC-0009 defines the *shape* of a capability grant — an interface identity,
a resource class, an operations list, typed constraints, and narrowing
rules. FC-0011 fills in the *vocabulary*: the concrete WIT interfaces the
FortuneCookie ecosystem catalogues, with their well-known constraint keys
and narrowing predicates.

The vocabulary is layered:

1. **WASI baseline** — Preview 2 interfaces referenced by FC-0009 and
   FC-0010.
2. **FortuneCookie native** — `fortunecookie:evidence`,
   `fortunecookie:authorization`, `fortunecookie:broker`.
3. **Identity providers** — OIDC, SPIFFE, WebAuthn.
4. **Attestation and hardware** — TPM, TDX, SEV-SNP, PKCS#11, KMS.
5. **Cloud and platform** — AWS/GCP/Azure metadata, Kubernetes
   SubjectAccessReview.
6. **Data plane** — secrets, scoped databases.

Every entry in this document is either **Draft** or **Reserved**. A
Reserved entry names an interface without defining its constraint
semantics; it is a placeholder for a follow-on RFC. Reserved entries
SHALL NOT be granted by conformant runtimes.

## Amendment policy

The vocabulary is intentionally versioned separately from the core
specs so it can evolve at ecosystem pace. Additions are RFC amendments
to FC-0011 and land as `Draft` → `Experimental` → `Accepted` following
the process in `spec/README.md`.

The WASI package pins are inherited from FC-0009 §WASI version pins.
FC-0011 does not re-pin them; a pin bump in FC-0009 propagates here.

## Notation

For each interface entry:

- **Identity** — canonical WIT identity.
- **Resource** — the resource class the grant materialises (if any).
- **Operations** — enumerated operation labels the grant may authorise.
- **Constraint keys** — well-known constraint keys with their
  attribute-value types.
- **Narrowing** — the predicate that determines when a child grant is
  a valid attenuation of a parent grant.
- **Materialised by** — the typed broker that materialises this
  interface (FC-0010).

Constraint keys not listed for an interface are unknown for that
interface; runtimes SHALL reject grants that carry unknown keys.

Narrowing predicates use the notation of FC-0009 §Attenuation rules.

---

# 1. WASI baseline

## `wasi:clocks/wall-clock@0.2.6`

- **Resource:** none.
- **Operations:** `now`, `resolution`.
- **Constraint keys:** none.
- **Narrowing:** trivial (constraints are absent).
- **Materialised by:** provided as a baseline import (FC-0010
  §Baseline imports); not brokered per-grant.

Runtimes SHALL provide a fixed wall clock for the duration of a
verification (FC-0005 §Phase 5).

## `wasi:clocks/monotonic-clock@0.2.6`

- **Resource:** none.
- **Operations:** `now`, `resolution`, `subscribe-instant`,
  `subscribe-duration`.
- **Constraint keys:** none.
- **Narrowing:** trivial.
- **Materialised by:** baseline.

## `wasi:random/random@0.2.6`

- **Resource:** none.
- **Operations:** `get-random-bytes`, `get-random-u64`.
- **Constraint keys:**
  - `deterministic` (`boolean`) — when `true`, the runtime provides a
    deterministic PRNG seeded by a broker-configured seed.
- **Narrowing:** `deterministic=false → true` is monotonic (making
  determinism more restrictive is a narrowing). `deterministic=true →
  false` widens and is forbidden.
- **Materialised by:** baseline.

## `wasi:filesystem/types@0.2.6`

- **Resource:** `descriptor`.
- **Operations:** subset of `read`, `write`, `stat`, `list`, `create`,
  `remove`.
- **Constraint keys:**
  - `root` (`string`) — anchor directory. Narrowing:
    prefix-extension (child root SHALL start with parent root).
  - `follow-symlinks` (`boolean`) — `true → false` is narrowing.
  - `max-open-descriptors` (`integer`) — `child ≤ parent`.
- **Narrowing:** `operations` subset; constraints as above.
- **Materialised by:** `fortunecookie:broker/filesystem-broker`
  (FC-0010).

## `wasi:filesystem/preopens@0.2.6`

- **Reserved.** Preopens are a static concept incompatible with
  per-verification grant issuance. A future RFC may define whether
  preopens are a granted or configured capability. Runtimes SHALL NOT
  grant this interface via FortuneCookie today.

## `wasi:http/types@0.2.0` and `wasi:http/outgoing-handler@0.2.0`

- **Resource:** `restricted-outgoing-handler` (broker-typed wrapper
  around WASI's outgoing handler).
- **Operations:** enumerated HTTP methods (`GET`, `POST`, …).
- **Constraint keys:**
  - `authority` (`list-string`) — allowed hosts. Narrowing: subset.
  - `path-prefix` (`string`) — required URL path prefix. Narrowing:
    prefix-extension.
  - `max-request-body-bytes` (`integer`) — narrowing: `≤`.
  - `max-response-body-bytes` (`integer`) — narrowing: `≤`.
  - `tls-min-version` (`string`, one of `TLS1.2`, `TLS1.3`) —
    narrowing: `TLS1.2 → TLS1.3` (stricter).
- **Materialised by:** `fortunecookie:broker/http-broker` (FC-0010).

## `wasi:http/incoming-handler@0.2.0`

- **Reserved.** Incoming HTTP handling is a server responsibility
  outside the FortuneCookie verification model. A future RFC may
  address integrations.

## `wasi:sockets/tcp@0.2.6`

- **Draft.**
- **Resource:** `restricted-tcp-socket`.
- **Operations:** `connect`, `listen`.
- **Constraint keys:**
  - `authority-cidr` (`list-string`) — allowed remote CIDRs.
    Narrowing: every child CIDR is contained in some parent CIDR
    (subset in the "contained-in" partial order); an empty child
    set is a valid (fully-restricted) narrowing.
  - `ports` (`list-string`) — allowed remote port ranges as `"lo-hi"`
    strings, `lo ≤ hi ≤ 65535`. Narrowing: after range normalisation
    to a set of non-overlapping ranges, every child range is
    contained in some parent range.
  - `local-ports` (`list-string`) — allowed local bind ports.
    Narrowing: as `ports`.
  - `max-concurrent` (`integer`) — narrowing: `child ≤ parent`.
- **Materialised by:** `fortunecookie:broker/socket-broker` (typed
  broker layout mirrors the filesystem broker; the concrete WIT for
  this broker lands with the first runtime that implements it and is
  tracked as an open work item under FC-0010).

## `wasi:sockets/udp@0.2.6`

- **Draft.**
- **Resource:** `restricted-udp-socket`.
- **Operations:** `bind`, `send`, `receive`.
- **Constraint keys:** identical to `wasi:sockets/tcp@0.2.6`
  (`authority-cidr`, `ports`, `local-ports`, `max-concurrent`) with
  the same narrowing predicates. UDP-specific constraints (broadcast
  suppression, per-packet body caps) are reserved for a follow-on
  revision.
- **Materialised by:** `fortunecookie:broker/socket-broker`.

---

# 2. FortuneCookie native

## `fortunecookie:evidence/signatures@0.1.0`

- **Resource:** none.
- **Operations:** read-only introspection (see FC-0006).
- **Constraint keys:** none.
- **Narrowing:** trivial.
- **Materialised by:** baseline (imported by every component running
  under the `verifier` world, FC-0004).

Runtimes MAY constrain access to `get-evidence` by policy, but
constraints are runtime configuration rather than grant fields.

## `fortunecookie:authorization/grants@0.1.0`

- **Resource:** none.
- **Operations:** `list`, `grant-for` (see FC-0009).
- **Constraint keys:** none.
- **Narrowing:** trivial.
- **Materialised by:** baseline; every component that receives at
  least one effective grant imports this.

## `fortunecookie:authorization/authorizer@0.1.0`

- **Reserved.** Guests **export** `authorizer`; they do not import it.
  This entry exists to document that this interface is not a
  capability that can be granted.

## `fortunecookie:broker/broker@0.1.0`

- **Resource:** `session`.
- **Operations:** `request` (dynamic acquisition).
- **Constraint keys:**
  - `allow-interfaces` (`list-string`) — interface identities the
    grant may request via `broker.request`. Narrowing: subset.
  - `max-requests` (`integer`) — narrowing: `≤`.
- **Narrowing:** as above.
- **Materialised by:** runtime-native (there is no meta-broker for
  the broker).

Runtimes MAY disallow dynamic acquisition entirely, in which case
this interface is not grantable and requesting it fails
`request-error::not-available`.

---

# 3. Identity providers

Identity providers are FortuneCookie's answer to "who is the subject?"
without embedding an identity model. Each interface names a verifier
for an external identity, not the identity itself.

## `fortunecookie:identity/oidc@0.1.0`

- **Draft.**
- **Resource:** `id-token-verifier`.
- **Operations:** `verify`, `introspect`.
- **Constraint keys:**
  - `issuer` (`string`) — the `iss` claim to require. Narrowing:
    equality only (child issuer SHALL equal parent).
  - `audience` (`list-string`) — allowed `aud` values. Narrowing:
    subset.
  - `max-age-seconds` (`integer`) — narrowing: `≤`.
  - `require-mfa` (`boolean`) — narrowing: `false → true`.
- **Narrowing:** as above.
- **Materialised by:** `fortunecookie:broker/identity-broker`
  (defined in a follow-on RFC).

## `fortunecookie:identity/spiffe@0.1.0`

- **Draft.**
- **Resource:** `svid-verifier`.
- **Operations:** `verify-x509`, `verify-jwt`.
- **Constraint keys:**
  - `trust-domain` (`string`) — required trust domain. Narrowing:
    equality.
  - `path-prefix` (`string`) — required SPIFFE ID path prefix.
    Narrowing: prefix-extension.
- **Narrowing:** as above.
- **Materialised by:** as OIDC.

## `fortunecookie:identity/webauthn@0.1.0`

- **Draft.**
- **Resource:** `webauthn-verifier`.
- **Operations:** `verify-assertion`, `verify-attestation`.
- **Constraint keys:**
  - `rp-id` (`string`) — required Relying Party ID (a DNS name).
    Narrowing: equality only.
  - `require-user-verification` (`boolean`) — `false → true` is
    narrowing (stricter). `true → false` widens and is forbidden.
  - `require-user-presence` (`boolean`) — same narrowing as
    `require-user-verification`.
  - `require-attestation` (`boolean`) — `false → true` narrows.
  - `allowed-transports` (`list-string`) — subset of `usb`, `ble`,
    `nfc`, `internal`, `hybrid`. Narrowing: subset.
  - `allowed-attestation-formats` (`list-string`) — subset of
    `packed`, `tpm`, `android-key`, `android-safetynet`, `fido-u2f`,
    `apple`, `none`. Narrowing: subset. Including `none` in a child
    while the parent excludes it is widening and forbidden.
  - `min-signature-counter` (`integer`) — narrowing: `child ≥ parent`
    (higher counter is stricter, guards against cloned authenticators).
- **Materialised by:** follow-on broker RFC (`fortunecookie:broker/
  webauthn-broker`, name reserved).

---

# 4. Attestation and hardware

## `fortunecookie:attestation/tpm@0.1.0`

- **Draft.**
- **Resource:** `tpm-verifier`.
- **Operations:** `verify-quote`, `read-pcr`.
- **Constraint keys:**
  - `pcr-indices` (`list-string`) — permitted PCR indices as
    stringified integers. Narrowing: subset.
  - `expected-pcr` (`bytes`) — expected PCR hash (single PCR grants).
    Narrowing: equality.
  - `require-attestation-key-cert` (`boolean`) — narrowing:
    `false → true`.
- **Materialised by:** `fortunecookie:broker/attestation-broker`
  (follow-on RFC).

## `fortunecookie:attestation/tdx@0.1.0`

- **Draft.**
- **Resource:** `tdx-verifier`.
- **Operations:** `verify-quote`, `read-report-data`.
- **Constraint keys:**
  - `mrtd` (`bytes`) — required 48-byte measurement of the TD.
    Narrowing: equality only.
  - `mrconfig-id` (`bytes`) — required 48-byte configuration ID.
    Narrowing: equality only.
  - `mrowner` (`bytes`) — required 48-byte owner ID. Narrowing:
    equality only.
  - `mrownerconfig` (`bytes`) — required 48-byte owner config ID.
    Narrowing: equality only.
  - `rtmr` (`list-string`) — required runtime measurement registers
    as `"<index>:<hex>"` strings for `index ∈ {0..3}`. Narrowing:
    superset (a child that pins more RTMRs is stricter).
  - `min-tcb-svn` (`integer`) — minimum TCB SVN. Narrowing:
    `child ≥ parent`.
  - `require-debug-disabled` (`boolean`) — `false → true` narrows.
- **Materialised by:** follow-on broker RFC.

## `fortunecookie:attestation/sev@0.1.0`

- **Draft.**
- **Resource:** `sev-snp-verifier`.
- **Operations:** `verify-quote`, `read-report-data`.
- **Constraint keys:**
  - `measurement` (`bytes`) — required 48-byte launch measurement.
    Narrowing: equality only.
  - `host-data` (`bytes`) — required 32-byte host-supplied data.
    Narrowing: equality only.
  - `id-key-digest` (`bytes`) — required 48-byte ID-key digest.
    Narrowing: equality only.
  - `author-key-digest` (`bytes`) — required 48-byte author-key
    digest. Narrowing: equality only.
  - `min-tcb` (`integer`) — minimum reported TCB version (packed
    per AMD spec). Narrowing: `child ≥ parent`.
  - `require-migrate-disabled` (`boolean`) — `false → true` narrows.
  - `require-debug-disabled` (`boolean`) — `false → true` narrows.
- **Materialised by:** follow-on broker RFC.

## `fortunecookie:crypto/pkcs11@0.1.0`

- **Draft.**
- **Resource:** `restricted-pkcs11-session`.
- **Operations:** `find-key`, `verify`, `sign`, `wrap`, `unwrap`.
- **Constraint keys:**
  - `slot` (`string`) — required PKCS#11 slot label. Narrowing:
    equality.
  - `key-label-prefix` (`string`) — permitted key label prefix.
    Narrowing: prefix-extension.
  - `allowed-mechanisms` (`list-string`) — permitted mechanisms
    (e.g., `CKM_ECDSA`, `CKM_SHA256_RSA_PKCS_PSS`). Narrowing:
    subset.
- **Materialised by:** `fortunecookie:broker/pkcs11-broker`
  (FC-0010).

## `fortunecookie:crypto/kms@0.1.0`

- **Draft.**
- **Resource:** `kms-client`.
- **Operations:** `encrypt`, `decrypt`, `sign`, `verify`,
  `generate-data-key`, `wrap-key`, `unwrap-key`.
- **Constraint keys:**
  - `provider` (`string`) — one of `aws`, `gcp`, `azure`,
    `hashicorp-vault`, `pkcs11`, `local`. Narrowing: equality only
    (a delegate cannot switch providers).
  - `key-id-prefix` (`string`) — permitted provider-native key
    identifier prefix. Narrowing: prefix-extension. Interpretation
    is provider-specific (`arn:aws:kms:*:*:key/<id>` for AWS,
    `projects/*/locations/*/keyRings/*/cryptoKeys/<id>` for GCP);
    the constraint operates on prefix equality of the rendered
    string.
  - `allowed-algorithms` (`list-string`) — permitted algorithm
    identifiers, in the provider's native form (`RSAES_OAEP_SHA_256`,
    `ECDSA_SHA_256`, etc.). Narrowing: subset.
  - `require-hardware-backed` (`boolean`) — `false → true` narrows;
    forces the KMS-side key material to be non-exportable
    hardware-backed.
  - `max-plaintext-bytes` (`integer`) — narrowing: `child ≤ parent`.
- **Materialised by:** provider-specific typed brokers under
  `fortunecookie:broker/{aws,gcp,azure,vault}-kms-broker` (names
  reserved; concrete WIT lands with the first runtime implementation).
- **Note:** per-provider constraint sets (grant conditions, KMS
  operator quirks) MAY be added as `allowed-*` list-string
  constraints in follow-on revisions of this vocabulary. The core
  constraints above are portable across every listed provider.

---

# 5. Cloud and platform

## `fortunecookie:cloud/aws-workload@0.1.0`

- **Draft.**
- **Resource:** `aws-caller-identity`.
- **Operations:** `get-caller-identity` (STS-equivalent verification).
- **Constraint keys:**
  - `account-id` (`string`) — required AWS account. Narrowing:
    equality.
  - `role-arn-prefix` (`string`) — permitted assumed-role ARN prefix.
    Narrowing: prefix-extension.
- **Materialised by:** follow-on RFC.

## `fortunecookie:cloud/gcp-workload@0.1.0`

- **Reserved.**

## `fortunecookie:cloud/azure-workload@0.1.0`

- **Reserved.**

## `fortunecookie:cloud/k8s-review@0.1.0`

- **Draft.**
- **Resource:** `subject-access-reviewer`.
- **Operations:** `submit-review`.
- **Constraint keys:**
  - `cluster` (`string`) — required cluster identifier. Narrowing:
    equality.
  - `namespace` (`string`) — permitted namespace. Narrowing:
    equality.
  - `resource-kinds` (`list-string`) — permitted API resources.
    Narrowing: subset.
- **Materialised by:** follow-on RFC.

---

# 6. Data plane

## `fortunecookie:secrets/read@0.1.0`

- **Draft.**
- **Resource:** `secret-reader`.
- **Operations:** `read`.
- **Constraint keys:**
  - `store` (`string`) — required secret store label. Narrowing:
    equality.
  - `name-prefix` (`string`) — permitted secret-name prefix.
    Narrowing: prefix-extension.
- **Materialised by:** follow-on RFC.

Runtimes SHOULD constrain this interface tightly: a secret read
authorised by a FortuneCookie can leak into any subsequent capability
the guest calls, so the recommended pattern is short-lived cookies
and small `name-prefix` grants.

## `fortunecookie:data/scoped-database@0.1.0`

- **Reserved.**

---

## Pin table

The `fortunecookie:*` package pins introduced above:

| WIT package                                       | Pinned version |
| ------------------------------------------------- | -------------- |
| `fortunecookie:identity/oidc`                     | `0.1.0`        |
| `fortunecookie:identity/spiffe`                   | `0.1.0`        |
| `fortunecookie:identity/webauthn`                 | `0.1.0`        |
| `fortunecookie:attestation/tpm`                   | `0.1.0`        |
| `fortunecookie:attestation/tdx`                   | `0.1.0`        |
| `fortunecookie:attestation/sev`                   | `0.1.0`        |
| `fortunecookie:crypto/pkcs11`                     | `0.1.0`        |
| `fortunecookie:crypto/kms`                        | `0.1.0`        |
| `fortunecookie:cloud/aws-workload`                | `0.1.0`        |
| `fortunecookie:cloud/k8s-review`                  | `0.1.0`        |
| `fortunecookie:secrets/read`                      | `0.1.0`        |

Reserved packages carry no pinned version until they promote from
Reserved to Draft.

## Constraint value types

FC-0009 defines `constraint` as one of five variants. FC-0011 uses
those variants uniformly:

- `string-value` for hostnames, prefixes, ARNs, PEM identifiers.
- `list-string` for enumerations and allowlists.
- `integer` for byte caps and TTLs.
- `boolean` for compound predicates (`follow-symlinks`,
  `deterministic`).
- `bytes` for opaque cryptographic material (PCR hashes, key
  identifiers).

Interfaces SHOULD NOT invent constraint value shapes that don't fit
one of these variants; a proposed extension is an RFC change to
FC-0009, not to FC-0011.

## Conformance

A conforming runtime SHALL support the interfaces catalogued as
**Draft** among:

- WASI baseline (§1).
- FortuneCookie native (§2).

For all other interfaces (identity providers, attestation, hardware,
cloud, data plane), the runtime MAY choose to support any subset. A
runtime SHALL document in its conformance statement (FC-0012 §
Conformance statement) which interfaces it advertises and which it
does not.

Reserved interfaces SHALL NOT be materialised by any conformant
runtime.

## Open questions

- Should identity-provider interfaces expose the verified claims as
  **attributes** (via a `produce`-style side channel) or as return
  values on the verifier resource?
- Should hardware attestation constraints include a **freshness**
  key (`max-quote-age`) uniformly, or per-technology?
- Is the split between "runtime-native" typed brokers (filesystem,
  http, pkcs11) and "follow-on RFC" brokers (identity, tpm, cloud)
  worth formalising, or should they be uniform?
- How do we prevent vocabulary sprawl over time?

## References

- FC-0004 — Standard WIT Interfaces.
- FC-0006 — Signature and Evidence Model.
- FC-0009 — Capability Grant Model (§Attenuation rules, §Standard
  capability vocabulary, §WASI version pins).
- FC-0010 — Runtime Capability Broker.
- WASI Preview 2 — <https://github.com/WebAssembly/WASI>.
