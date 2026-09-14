# FC-0006 — Signature and Evidence Model

- **Status:** Draft
- **Version:** 0.1
- **Depends on:** FC-0001, FC-0002, FC-0003, FC-0004
- **Enables:** FC-0007, FC-0009, FC-0010

## Scope

This RFC is normative. Its portability contract covers: the canonical
signed payload and `external_aad` envelope binding; the immutable-
reference rule; the `COSE_Sign` signature-table layout, protected-header
labels, and registered algorithm identifiers; the
`fortunecookie:evidence@0.1.0` WIT package; the two-stage verification
model (host admission plus executable trust evaluation); the wire
spelling of signer principals; and the **names** of reserved
`evidence-entry.kind` values.

Several passages in this document illustrate the normative surface with
concrete choices from the reference Rust runtime — the
`fc_verify::VerifierBuilder` API and its `trusted_signer_key`,
`trusted_signers`, and `verified_signatures` shapes; the specific
numeric COSE private-label assignments used by that runtime for
`rekor-inclusion` and `tpm-attestation` evidence; and the
`examples/multi-signer-cookie/` binary transcript. These live here for
readability and to give implementers a worked example, but they are
**not** the portability contract. An alternative implementation that
honours the normative surface above MAY expose a different API shape
and MAY pick different private-label numbers, and remains
FortuneCookie-conformant. Sections that carry reference-implementation
content are tagged inline.

## Abstract

This document specifies the signature model for FortuneCookie artifacts. It
defines the canonical signed payload, the multi-signer signature table, how
signer identity and algorithm are named, how signatures are exposed to
components at runtime, and how a runtime bootstraps trust in an artifact it
has not yet loaded.

FortuneCookie treats signatures as first-class evidence. The runtime performs
mandatory *host admission* verification before instantiating any component;
components may then perform richer *executable trust evaluation* using
in-guest access to the same evidence via a standardized WIT interface.

## Motivation

Prior sketches spoke of "signing the manifest". That framing under-serves
real deployments, which need:

- multiple signers on a single artifact (issuer + delegator, or issuer + endorser);
- signer rotation without reissuing every downstream cookie;
- threshold and quorum policies (m-of-n);
- transparency-log inclusion proofs;
- hardware-generated signatures (TPM, HSM, PKCS#11);
- algorithm agility across the lifetime of a deployment;
- certificate chains and revocation data.

At the same time, a component signed by an unknown signer cannot itself be
trusted to verify its own artifact. FortuneCookie therefore splits
verification into a mandatory bootstrap stage the host performs natively and
an extensible stage the artifact's components may perform inside the
sandbox.

## Canonical signed payload

FC-0002 defines the artifact envelope. This RFC defines what the signatures
in that envelope actually cover.

The **signed payload** is the canonical CBOR encoding of the manifest
(FC-0003). Because the manifest cryptographically commits to every embedded
component (via `component-decl.id`) and every reference (via the referent's
digest — see §Immutable references below), the manifest is a complete
Merkle-style summary of the artifact. A signature over the manifest
transitively authenticates every payload the runtime will execute.

### Envelope binding via `external_aad`

Signatures MUST also commit to the envelope-version byte defined by
FC-0002. Otherwise a well-intentioned envelope migration or an attacker with
weak downgrade privileges could reuse a signature from envelope version `N`
against a rendered envelope version `M`.

The runtime and issuer SHALL use the following COSE `Sig_structure`
external additional-authenticated-data:

```
external_aad = <full 5-byte envelope header>
             = magic (4 bytes) || envelope-version (1 byte)
             = h'00 66 63 01' || h'01'                (for envelope v1)
             = h'0066636301'                          (5 bytes total)
```

That is, the complete envelope header as it appears on disk (bytes
0..4 inclusive). `external_aad` is standardised by RFC 9052 §4.4 and
is not carried inside the artifact.

The apparent double `0x01` at the end reflects two independent fields:
the final magic byte (a fixed brand byte, invariant across envelope
versions) and the envelope-version byte (currently `0x01`, variable
across future envelope versions).

An issuer producing an artifact for envelope version `0x01` therefore signs

```
Sig_structure = [
    "Signature",                             ; context per RFC 9052 §4.4
    body_protected,                          ; COSE_Sign protected header
    sign_protected,                          ; per-signature protected header
    external_aad = h'0066636301',            ; 5 bytes = full envelope header
    payload = <canonical CBOR manifest>,
]
```

### Immutable references only

Every reference in `component-decl.source` MUST resolve deterministically to
the bytes the manifest's `component-decl.id` hash was computed from. In
practice this means references SHALL be pinned to an immutable identifier:

- `oci://registry.example/fc/time-policy@sha256:abc…` — permitted.
- `oci://registry.example/fc/time-policy:v1.2.3` — forbidden.
- `oci://registry.example/fc/time-policy:latest` — forbidden.

Any reference whose target could legally mutate under the referent's naming
scheme is a `manifest-error` and SHALL be rejected during host admission
(FC-0005 §Phase 2 / §Phase 3). This is not a policy decision the runtime
delegates to trust-evaluation components; a mutable reference invalidates
the signature model itself and is refused unconditionally.

## Signature table

The signature "table" is realised as the `signatures` array of the
`COSE_Sign` structure that already wraps the manifest (FC-0002). No separate
top-level artifact section is required — COSE_Sign has been engineered for
exactly this use case.

Each `COSE_Signature` entry carries:

- a **protected header** covered by the signature,
- an **unprotected header** not covered by the signature (advisory only),
- the **signature bytes** proper.

The protected header of each entry SHALL contain:

| Label            | Purpose                                             |
| ---------------- | --------------------------------------------------- |
| `alg`            | IANA COSE algorithm identifier (RFC 9053).          |
| `kid`            | Opaque key identifier (byte string).                |
| `fc.signer`      | Signer principal (see §Signer identification).      |
| `fc.issued-at`   | POSIX time of the signature (u64). Optional.        |

Runtimes SHALL reject entries where `alg` or `fc.signer` is absent.

Entries MAY carry additional unprotected fields for tooling. Unprotected
data SHALL NOT influence acceptance.

### Registered algorithms

Version `0.1` accepts the following COSE algorithms. Runtimes SHALL support
at minimum `EdDSA` (Ed25519) and `ES256`; the others are OPTIONAL.

| COSE alg   | Registry entry | Notes                                                          |
| ---------- | -------------- | -------------------------------------------------------------- |
| `EdDSA`    | -8             | Ed25519 curve. Recommended default. Deterministic signatures.  |
| `ES256`    | -7             | ECDSA on P-256 with SHA-256. Widely supported by HSMs.         |
| `ES384`    | -35            | ECDSA on P-384 with SHA-384. Optional.                         |
| `PS256`    | -37            | RSA-PSS with SHA-256, 3072-bit minimum. Optional.              |
| `ML-DSA-65`| TBA            | Post-quantum, RFC-track. Reserved; producers SHOULD NOT use.   |

Algorithms not in this table SHALL be rejected during host admission. This
list is deliberately small; adding a required algorithm is an RFC bump, not
a runtime configuration change.

### Multi-signer semantics

`COSE_Sign.signatures` MAY carry multiple entries. Interpretation is
determined by the runtime's trust policy (§Two-stage verification), not by
the artifact:

- **OR** (default) — any one signature verifying under a trusted signer
  suffices.
- **AND** — every signature that names a required signer must verify.
- **m-of-n threshold** — configured per audience.

Verifiers SHALL surface *which* signatures verified as part of the
admission result, so that downstream trust logic can enforce audience-
specific policy.

### Signer rotation

A signer rotates its key without breaking outstanding artifacts by:

1. Publishing the new key under a rotated `kid`.
2. Continuing to publish the old key as `deprecated` in the trust
   configuration.
3. Signing new artifacts with the new key.

Because outstanding artifacts were signed under the previous `kid`, the
runtime looks up the corresponding key via its trust configuration, not via
the artifact. The artifact carries only the `kid`; the material is
resolved by the verifier.

### Multi-signer trust — worked example (informative — reference implementation)

The API names and result-list shapes in this subsection are the
reference Rust runtime's `fc_verify::VerifierBuilder` choices. The
normative surface is only that a verifier trusts a set of
`(principal, public-key)` pairs and reports which signature entries
matched the trust list versus which additionally verified
cryptographically; the specific type and method names below are not
portability contract.

A verifier trusts a **set** of `(principal, public-key)` pairs, never a
singleton. This is a first-class shape of the reference verifier — the
`Vec<(Principal, PublicKey)>` inside `fc-verify` is a list on purpose so
different pairs may share the same principal (rotation) and so the same
key may back multiple principals (federation). Trust configuration and
signature-table interpretation are two distinct axes: the trust list
enumerates *who* the verifier is willing to accept; the signature table
records *who signed*. Verification succeeds when the intersection is
non-empty.

The reference Rust runtime exposes the shape through
`fc_verify::VerifierBuilder::trusted_signer_key`, one call per pair:

```rust
let verifier = fc_verify::Verifier::builder()
    .now(now)
    .trusted_signer_key(root_principal,   root_public_key)
    .trusted_signer_key(scoped_principal, scoped_public_key)
    .trusted_signer_key(peer_principal,   peer_public_key)
    .build()?;
```

The three entries above correspond to the three trust-set use cases
called out in [WebMachine's integration note § 4.1][webmachine]:

1. **Root controld ed25519 key** — the long-lived operator identity that
   admits the deployment.
2. **Per-cell scoped ephemeral signers** — short-lived keys minted for
   cross-host delegation, so a cell can attest to its own work without
   holding the root key.
3. **Peer co-signers for federated deployments** — the same interface
   also lets a verifier accept signatures from a sibling operator's key,
   which is the shape a federated deployment needs.

The reference verifier reports the outcome as two lists on
`Verification`:

- `trusted_signers` — indices of signature entries whose principal
  matches an entry in the trust list (structural equality).
- `verified_signatures` — the SUBSET of `trusted_signers` whose
  cryptographic verification also passed under a configured
  `(principal, public-key)` pair.

`verified_signatures` is never a superset of the trust list: a signature
entry the trust list does not name cannot enter either set. The
distinction between the two lists is what lets a caller enforce
audience-specific policy on top of a permissive default (§Multi-signer
semantics OR / AND / m-of-n).

#### Signer-rotation subvariant (informative — reference implementation)

The same primitive covers signer rotation. Adding two
`trusted_signer_key` entries with the **same principal** and **different
public keys** — `K_old` and `K_new` — accepts a cookie signed with
either key, without reissuance of downstream cookies:

```rust
let verifier = fc_verify::Verifier::builder()
    .now(now)
    .trusted_signer_key(root_principal.clone(), root_public_key_old)
    .trusted_signer_key(root_principal.clone(), root_public_key_new)
    .build()?;
```

This is FC-0006 §Signer rotation applied to the trust list: publishing
the new key alongside the old and continuing to accept both is the
normal state during a rotation window, and the reference verifier
supports it without a schema change — the trust list holds `(principal,
key)` tuples, not `principal -> key` map entries.

The `examples/multi-signer-cookie/` binary demonstrates both shapes
end-to-end: three peer signers on one manifest and a
same-principal-two-keys rotation flip. See its README for the
byte-stable transcript.

[webmachine]: notes/webmachine-integration.md

## Signer identification

The `fc.signer` protected-header field carries a signer principal. It
SHALL be one of the principal shapes defined in FC-0003:

- `did:web` — e.g. `did:web:auth.example.com`.
- `did:key` — self-authenticating key.
- `spiffe` — SPIFFE workload identity.
- `opaque` — runtime-specific fallback (discouraged).

### Wire spelling of DID method case names

The case-name text carried on the CBOR variant `type` field uses the
colon convention verbatim: `did:web`, `did:key`, `spiffe`, `opaque`.
This is the exact string the reference producer `fc-manifest` emits
on the wire, and the CDDL at `spec/FC-0002/schemas/fortunecookie-wire.cddl`
mirrors it in the `principal-kind` rule. The colon spelling is a
documented deviation from the FC-0014 §Variant rule that WIT case
names map verbatim into the CBOR "type" field: the wire preserves the
W3C DID Method natural form (`did:web`, `did:key`) rather than the WIT
kebab spelling (`did-web`, `did-key`). Producers, verifiers, and
third-party CBOR tooling MUST accept and emit the colon form; the
kebab form is not on the wire. See FC-0014 §Variant for the general
mapping rule and its DID-method exception.

See also: FC-0021 § Extension model, which describes how a runtime
resolves the four default schemes above — plus any third-party
schemes an embedder registers — to verification keys. FC-0006
remains normative for how signatures reference principals on the
wire; FC-0021 opens the set of principal schemes beyond the four
enumerated here without amending FC-0006. As one concrete example
of that extension surface, FC-0021 § Reserved scheme names
registers `sigstore-oidc` for Fulcio-attested OIDC identities (wire
form `type = "sigstore-oidc"`, `value =
"<issuer-url>#<subject>[?<claim>=<value>&...]"`) without adding a
fifth entry to the list above; the four historical schemes remain
first-class here, and `sigstore-oidc` joins them via the FC-0021
open registry.

The signer principal is **not** authoritative on its own — the runtime's
trust configuration determines whether that principal is trusted. Two
distinct signers MAY assert the same principal (e.g. a rotating fleet of
short-lived keys under a single DID); the runtime distinguishes them by
`kid`.

The **issuer principal** in the manifest (FC-0003 `issuer`) MAY differ from
the signer principal. A large organisation may sign all cookies with a
shared signing service while manifesting per-team issuers. Trust policy
evaluates both principals.

## Evidence exposure through WIT

Components MAY inspect signatures via the `fortunecookie:evidence@0.1.0`
package. This is essential for executable trust policies (transparency-log
verification, PKCS#11-mediated verification, etc.) but is subordinate to
host admission — a component can only *refine* the trust decision, never
override an admission failure.

```wit
package fortunecookie:evidence@0.1.0;

interface signatures {
    /// Opaque handle to a signature entry. The runtime numbers entries
    /// starting from 0 in the order they appear in the COSE_Sign
    /// structure.
    record signature-id {
        index: u32,
    }

    record signature-info {
        signer:      string,               // FC-0003 principal, rendered as text
        algorithm:   string,               // COSE algorithm name, e.g. "EdDSA"
        kid:         option<list<u8>>,     // key identifier from the protected header
        issued-at:   option<s64>,          // POSIX time, if signer supplied one
    }

    record evidence-entry {
        kind:  string,                     // e.g. "cert-chain", "rekor-inclusion"
        data:  list<u8>,                   // opaque payload
    }

    /// Enumerate the signature table.
    list: func() -> list<signature-id>;

    /// Describe an entry.
    info: func(id: signature-id) -> signature-info;

    /// Raw signature bytes.
    get-signature: func(id: signature-id) -> list<u8>;

    /// The protected header, canonical CBOR bytes.
    get-protected-header: func(id: signature-id) -> list<u8>;

    /// The exact signed payload (canonical manifest). Identical across
    /// signature entries — signatures differ only in header + signer.
    get-signed-payload: func() -> list<u8>;

    /// Digest of the signed payload computed with the named algorithm.
    /// Named algorithms are IANA hash-algorithm names (e.g. "sha-256").
    get-signed-digest: func(algorithm: string) -> list<u8>;

    /// Optional additional evidence entries (cert chains, transparency
    /// log inclusion proofs, TPM attestations) attached out-of-band by
    /// the signer.
    get-evidence: func(id: signature-id) -> list<evidence-entry>;

    /// The envelope external-AAD used during verification. Components
    /// that re-verify a signature need this.
    get-external-aad: func() -> list<u8>;
}
```

The `fortunecookie:evidence` package is imported by every runtime that
supports executable trust policies. A component that does not need
signature evidence simply does not import it.

### Registered evidence labels

The `evidence-entry.kind` string is an open vocabulary — a runtime MAY
surface any kind it can populate — but the following values are
reserved for cross-runtime interoperability. Every kind listed here is
OPTIONAL: a runtime that has no source for it (no PKCS#11 resolver
configured, no Rekor log integration, no TPM binding) simply does not
emit the corresponding entry.

| Kind                          | Populated by                                                                 | Payload semantics                                                                             |
| ----------------------------- | ---------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------- |
| `x5chain`                     | Signers that stamp an RFC 9360 `x5chain` protected header (label `33`).       | CBOR array of DER-encoded X.509 certificates, end-entity first.                               |
| `rekor-inclusion`             | Signers that stamp a Sigstore Rekor inclusion proof (private label `-65537`). | Opaque CBOR envelope; schema is defined by the Rekor deployment.                              |
| `tpm-attestation`             | Signers that stamp a TPM quote (private label `-65538`).                      | Opaque CBOR blob; schema is defined by the attesting TPM.                                     |

The reserved **kind names** in the leftmost column are the portability
contract: any runtime that surfaces a Rekor inclusion proof MUST spell
its `evidence-entry.kind` `rekor-inclusion`, and similarly for
`tpm-attestation` and `x5chain`. The specific numeric COSE
private-label assignments cited in the middle column (`-65537` for
Rekor, `-65538` for TPM) are a reference-implementation choice — they
are the numbers the reference producer stamps and the reference
verifier reads, and they are recorded here for interoperability with
that producer, but they are not required of an alternative producer /
verifier pair that agrees on a different private-use assignment. The
payload semantics referenced by these kinds defer to the external
specifications named in the rightmost column.

Principal resolvers are free to attach their own resolver-specific
evidence kinds when a real consumer needs them, but no such kinds are
registered here. Resolver internals — the chain a PKCS#11 resolver
walked, the DID document a `did:web` resolver fetched — are not part
of the FC evidence surface unless and until a downstream consumer
requires them.

See also: FC-0021 § Extension model for how a runtime routes principal
resolution to a scheme-specific resolver.

## Two-stage verification

Verification splits at a security boundary: the host cannot delegate the
decision "may this artifact execute at all?" to code contained in the
artifact.

### Stage 1 — Host admission

The runtime performs the following checks natively, before any component
is instantiated:

1. Envelope framing (FC-0002 §Parsing algorithm).
2. Manifest schema (FC-0003).
3. Canonical CBOR encoding of both envelope and manifest.
4. Signature table well-formedness — every entry has `alg`, `fc.signer`,
   a `kid` where the algorithm expects one.
5. At least one signature verifies under a **bootstrap trust policy**
   (see below), using `external_aad` = envelope header bytes.
6. Every referenced component resolves to bytes whose SHA-256 matches
   `component-decl.id`.
7. All references are immutable per §Immutable references.
8. No mutable artefact metadata influences acceptance (unprotected COSE
   headers, `manifest.metadata`).

Stage 1 rejects artifacts with a distinct error class (FC-0005 §Failure
semantics). It is intentionally small and non-extensible. A runtime that
grows Stage 1 without an RFC bump SHALL treat itself as non-conformant.

### Bootstrap trust policy

The bootstrap trust policy is the minimal decision "should the runtime
even bother executing this artifact's components?" It SHOULD be:

- Configured statically per runtime instance.
- Expressed as a small allowlist of signer principals or trust roots.
- Independent of any FortuneCookie component (no bootstrap circularity).
- Small enough to audit without additional tooling.

Recommended default: an allowlist of DID methods (`did:web`, `did:key`,
`spiffe`) whose resolved keys must appear in a runtime-managed keyring.
Configuration format is out of scope for this RFC.

Runtimes MAY offer a "no-admission" mode for local development where
Stage 1 admission requires no trust configuration. That mode SHALL be
gated by an explicit flag and SHALL be visible in observability output
so it cannot be accidentally deployed to production.

### Stage 2 — Executable trust evaluation

Once Stage 1 admits the artifact, its constraint components may perform
richer trust checks using `fortunecookie:evidence`. Common patterns:

- **Certificate-path verification** — a component walks the
  `x5chain` evidence, validates it against organisational roots, and
  enforces path constraints the runtime does not encode natively.
- **Transparency-log inclusion** — a component verifies a Rekor / CT
  inclusion proof.
- **PKCS#11 or TPM verification** — a component asks the host for a key
  handle via a capability interface (FC-0009) and re-verifies the
  signature under a hardware-anchored root.
- **Revocation checks** — a component consults OCSP, a CRL, or a
  revocation transparency log.
- **Threshold policy** — a component walks every signature entry and
  enforces an audience-specific quorum.

Stage 2 components run under FC-0005's normal execution model and their
decisions feed into the aggregate `verify` outcome. They can only
*deny*; they cannot *un-deny* an admission failure.

### Trusted bootstrap verifier component (informative)

Runtimes MAY implement Stage 1 itself as a WebAssembly component,
provided that component is supplied by the runtime rather than the
artifact under examination:

```
Runtime
└── trusted admission verifier component (supplied by the runtime)
      ├── artifact bytes
      ├── capability grants (PKCS#11, TPM, KMS)
      └── configured trust roots
```

This lets the runtime keep even its bootstrap logic in WebAssembly for
supply-chain reasons, while preserving the invariant that untrusted code
never decides its own admissibility.

## Threat model

The signature model resists:

- **Payload substitution.** Any change to the manifest changes the
  signed payload and invalidates every signature.
- **Component substitution.** The manifest's `component-decl.id` hashes
  bind each executed component to the signature; substituting bytes
  fails the integrity check in FC-0005 §Phase 3.
- **Envelope downgrade.** Signatures commit to the envelope-version byte
  through `external_aad`.
- **Mutable-reference bait-and-switch.** Mutable references (`:latest`,
  a tag without a digest) are rejected.
- **Signer confusion.** Signer principal and key are separated from the
  logical issuer; trust policy evaluates both.

It does not resist:

- **Malicious verifier.** A verifier that ignores signatures produces
  incorrect decisions. FortuneCookie is a distributed authorization
  system, not a cryptographic enforcement system.
- **Key compromise.** A stolen signer key can sign anything. Rotation
  and revocation (§Signer rotation) mitigate but do not prevent this.
- **Post-quantum attacks on classical signatures.** Ed25519 and ECDSA
  fall to a large-scale quantum adversary. FC-0006 reserves an
  ML-DSA-65 slot for future migration; a full migration RFC will follow
  once IANA registration and interop tooling are stable.

## Interaction with delegation (FC-0007)

Delegated cookies inherit the parent cookie's signatures by reference —
the child manifest names the parent by cookie id, and the runtime
resolves and re-verifies the parent's signatures. Delegates are
independently signed; the effective trust of a delegate is the
intersection of the delegate's signer trust and the parent's, as
specified in FC-0007.

## Open questions

- **Detached signatures.** Should FC-0006 permit a signature-only file
  (`.fc.sig`) that authenticates an out-of-band artifact? Useful for
  offline signing pipelines; deferred.
- **Attribute-carrying evidence.** Should transparency-log inclusion
  proofs be first-class evidence entries with a defined schema, or
  remain opaque `list<u8>` for tooling flexibility?
- **Post-quantum migration timeline.** When ML-DSA reaches broad HSM
  support, does FortuneCookie mandate a dual-sig transition, or migrate
  cleanly?
- **Key discovery.** Should the artifact carry a hint about *where* the
  signer's public key can be resolved (well-known URL, DID document
  location) or should discovery remain entirely a verifier concern?

## References

- RFC 9052 — CBOR Object Signing and Encryption (COSE) Structures.
- RFC 9053 — CBOR Object Signing and Encryption (COSE) Initial
  Algorithms.
- FC-0002 — Artifact Format.
- FC-0003 — Manifest Schema.
- FC-0005 — Execution Model.
- FC-0009 — Capability Grant Model.
