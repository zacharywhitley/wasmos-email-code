# FC-0022 — PKCS#11 Signer and Verifier

- **Status:** Reference (see [spec/README.md § RFC status designations](README.md#reference))
- **Version:** 0.5
- **Depends on:** FC-0006 (Signature and Evidence Model — the signer
  contract this document extends), FC-0021 (Principal Scheme Registry
  — `pkcs11` is one `PrincipalResolver` implementation).
- **Enables:** Hardware-backed signer identities without relying on
  inline public keys carried in the trust store; hardware-backed
  signing without relying on inline private keys.

## Scope

This document is a **Reference** RFC. It describes two reference
implementations that ship a `pkcs11:` scheme on both sides of the FC
signature boundary:

- **`fc-principal-resolver-pkcs11`** — implements the FC-0021
  `PrincipalResolver` trait for `pkcs11:` principals. Resolves the
  URI to a leaf certificate, walks the chain to a configured trust
  anchor, and returns the leaf public key.
- **`fc-signer-pkcs11`** — implements the FC-0006 `fc_issuer::Signer`
  trait for `pkcs11:` signing keys. Delegates the actual
  `C_SignInit` / `C_Sign` primitive to an injected `SignFetcher`
  closure so the crate stays out of the pkcs11-bridge / cryptoki
  version fight.

FortuneCookie's normative surfaces are FC-0021's `PrincipalResolver`
trait and FC-0006's `Signer` trait. How a particular impl of either
trait works — whether it walks an X.509 chain, fetches a DID document,
or delegates to an HSM — is an implementation detail of that impl.
Nothing in this document is required of another `pkcs11:` implementation
as long as it honours the two normative traits.

## Change Log

- **0.5** — Broaden scope to cover the signer side. Renames the RFC
  from "PKCS#11 Trust Anchors and Chain of Trust" to "PKCS#11 Signer
  and Verifier". Adds § Signing contract documenting the
  `fc-signer-pkcs11` `SignFetcher` injection pattern, the
  `Pkcs11Signer` / `Pkcs11SignerConfig` public surface, the error
  taxonomy the fetcher surfaces (NotFound / TokenError / Timeout /
  MalformedResponse), and the invariant that the signer MUST NOT
  re-hash or re-frame the RFC 9052 §4.4 `Sig_structure` bytes before
  handing them to the token. The verifier side is unchanged; the
  `pkcs11:` URI syntax and CertFetcher bundle format sections apply
  to both.
- **0.4** — Reclassify as **Reference**. The chain shape a `pkcs11:`
  resolver walks is not part of the FC-wide surface: no consumer
  reads it, no FC-0011 constraint kind matches on it, and the runtime
  is authoritative on chain accept/reject. Deleted § Chain metadata
  evidence, the `EVIDENCE_CERT_CHAIN_*` constants, the
  `ResolveMetadata::chain` field on the abstract resolver interface,
  and the `Pkcs11Config::anchor_ders` root-fingerprint plumbing.
  The resolver still walks the chain; it just stops reaching into
  FC-wide crates to advertise what it walked.
- **0.3** — Add § CertFetcher bundle format. Wave 25
  (`fc-principal-resolver-pkcs11` `Pkcs11Resolver::resolve`) landed a
  fetcher-bytes convention where the `CertFetcher` callback MAY return
  either a single leaf DER or a DER concatenation of
  `leaf || intermediates... || root`; the resolver auto-detects,
  parses the tail iteratively, and passes it to
  `x509_path::validate_chain` as intermediates.
- **0.2** — Reconcile with implementation landings. Wave 23
  (`fc-principal-resolver-pkcs11` crate) landed as commit `250d457`.
- **0.1** — Initial draft.

## Abstract

`pkcs11`-scheme principals identify signers via a PKCS#11 URI (the
RFC 7512 subset defined in § pkcs11: URI syntax below). Both the
verifier and signer sides route through an injected fetcher closure so
the FortuneCookie crates stay out of the pkcs11-bridge / cryptoki
version fight.

**Verifier.** `fc-principal-resolver-pkcs11` fetches the leaf
certificate for a `pkcs11:` URI via an injected `CertFetcher`
callback, validates the chain against a configured set of trust
anchors and an optional revocation set using `pkcs11-x509` semantics,
extracts the leaf public key, and returns a `ResolvedPrincipal`
carrying that key. The chain walk is what makes the leaf key
trustworthy; nothing about the shape of the walk is surfaced onward.

**Signer.** `fc-signer-pkcs11` implements `fc_issuer::Signer` over an
injected `SignFetcher` callback. The signer forwards the RFC 9052
§4.4 `Sig_structure` bytes verbatim to the fetcher, which drives
`C_SignInit` / `C_Sign` against the token and returns the raw
signature bytes for the `COSE_Signature.signature` field.

## Motivation

Static inline public keys in the wave-1 trust store have three real
weaknesses that operators keep running into:

1. **Key rotation requires a config rewrite.** Every rotation is a
   coordinated change across every deployment that pins the key.
   For a corporate signer with a hundred consuming environments,
   this is a scheduled outage rather than a background operation.
2. **Keys can leak.** Any inline key in TOML lives on disk as
   bytes. Backups, config exports, and CI logs all become potential
   exfiltration channels. There is no way to bind trust to hardware
   state — the key is trusted iff its bytes match, and the bytes are
   copyable.
3. **No chain-of-trust semantics.** An operator who wants to say
   "trust anything signed by a certificate that chains to CA X" has
   nothing to say it with. The wave-1 trust store expresses trust
   in leaf keys, not in issuers.

PKCS#11 tokens (SoftHSM2 for development, YubiHSM / Luna / Nitrokey
for hardware, WebAuthn or WebCrypto adapters via the `tegmentum`
crates for browser-adjacent deployments) address all three:

- **Rotation happens at the token.** The trust store references the
  cert by PKCS#11 URI, not by key bytes. Rotating the signer cert
  on the token immediately updates every consumer without a config
  change.
- **The key never leaves the HSM boundary.** Signing happens inside
  the token; the resolver only ever handles the certificate. Backup
  media and CI logs cannot exfiltrate the private key because they
  never see it.
- **CA-chain trust is first class.** The resolver validates the
  chain to a configured trust anchor and populates chain-metadata
  evidence describing that chain. A guest policy or an operator
  audit can express "the signer's cert chains to root X" using the
  root fingerprint the resolver publishes.

FC-0022 pins the pieces of that story: the URI syntax the resolver
accepts, the validation contract it enforces, the evidence entries
it populates on success, and the deprecation timeline for the inline
key shape it replaces.

## pkcs11: URI syntax

FortuneCookie accepts the RFC 7512 subset of the `pkcs11:` URI shape:

```
pkcs11:[slot-id=<n>;][object=<label>;][pin-value=<pin>]
```

Concretely:

- `slot-id=<n>` — the token slot identifier. Optional; the resolver
  MAY dispatch on `object` alone when the embedder's `CertFetcher`
  callback knows how to disambiguate.
- `object=<label>` — the certificate object label on the token.
  This is the primary handle guest-facing manifests reference.
- `pin-value=<pin>` — a PIN literal. **SHOULD NOT appear in shipped
  TOML.** PINs belong in the embedder's `pkcs11-bridge`
  configuration alongside slot passwords and connection parameters,
  not in the trust store that identifies signers. A resolver
  encountering `pin-value=...` in a trust-store entry SHOULD emit a
  deprecation-adjacent diagnostic (details are embedder-specific)
  because the presence of a PIN in the URI indicates a configuration
  smell rather than a hard error.

Per RFC 7512, attribute values are percent-encoded. Whether the
resolver decodes before dispatch or passes the URI through opaquely
follows the embedder's `pkcs11-bridge` convention; see § Open
questions § URI percent-encoding for the current disposition.

**Reserved for future FortuneCookie extension:** a
`pkcs11-scheme=<subscheme>` attribute, intended to disambiguate
transport-flavoured variants such as `pkcs11-webauthn` or
`pkcs11-webcrypto` without changing the top-level scheme string.
FC-0022 does not enumerate those variants — they are embedder
concerns per § Interaction with FC-0021 — but reserves the attribute
name so a future embedder using it does not collide with a later
FortuneCookie standardisation.

## CertFetcher bundle format

The `CertFetcher` callback signature returns `Vec<u8>`. The wave-25
`Pkcs11Resolver` accepts two byte-shapes on that return, and
auto-detects which one it received:

- **Single-cert.** The bytes are the leaf X.509 certificate DER
  and nothing else. No intermediates, no root. This is the shape
  the wave-23 fetcher contract implicitly pinned; wave 25 keeps it
  valid for stub fetchers and for deployments where the leaf alone
  is sufficient (see the root-fingerprint fallback below).
- **Concatenated.** The bytes are a DER concatenation of the whole
  chain, in leaf-to-root order:

  ```
  leaf DER || intermediate-1 DER || intermediate-2 DER || ... || root DER
  ```

  Each element is a bare `Certificate` DER (an ASN.1 `SEQUENCE`); no
  outer wrapper, no length prefix, no separator. The resolver parses
  the buffer as an ASN.1 `SEQUENCE`, extracts the first certificate as
  the leaf, then iteratively parses the tail as additional
  certificates and passes them to `x509_path::validate_chain` as
  intermediates. Chain order matters — the resolver does not
  reorder — so a mis-ordered concatenation fails chain validation the
  same way a mis-issued intermediate would.

Auto-detection is byte-driven: the resolver parses one ASN.1
`SEQUENCE` at the head, treats the parsed bytes as the leaf, and
then walks forward from the end offset. A buffer that decodes to
exactly one certificate is single-cert; a buffer whose tail parses
into one or more further certificates is concatenated. The callback
signature is unchanged from wave 23; only the interpretation of the
returned bytes is extended.

### Recommendations for embedder fetchers

- **Process fetchers SHOULD return the concatenated form.** A
  fetcher that shells out to a signing agent, a `pkcs11-tool`
  wrapper, or a `cryptoki`-linked helper typically has access to
  the full chain the token issued the leaf under. Returning the
  concatenated `leaf || intermediates... || root` bundle lets
  `x509-path` walk every link the token issued the leaf under.
- **Stub fetchers MAY return leaf-only.** Smoke tests,
  deterministic unit fixtures, and CLI stubs that only need to
  exercise the leaf-key extraction path are allowed to return
  single-cert bundles.

## Chain-validation contract

The `pkcs11`-scheme resolver validates the leaf certificate returned
by the `CertFetcher` callback against a configured set of trust
anchors and an optional revocation set (dbx-shaped list of revoked
certificate identifiers). Validation uses `pkcs11-x509` semantics:

- **Signature verification on each link** from leaf up to a
  configured trust anchor.
- **Validity window enforcement** against the verifier's clock (the
  same `now()` the FC-0006 verify pipeline uses for envelope
  freshness), so a chain that is signature-valid but expired fails.
- **CA constraints** (`BasicConstraints`, `KeyUsage`,
  `ExtendedKeyUsage`) enforced per RFC 5280. A leaf marked
  `cA=true` in `BasicConstraints`, or an intermediate lacking the
  CA marker, is rejected.
- **Revocation lookup** against the optional revocation set. A
  match at any link in the chain fails the validation.

A failed validation surfaces as `ResolveError::MalformedKey` with a
diagnostic identifying the failing link (leaf, intermediate index,
or root) and the failure class (signature, validity window,
constraint, revocation). The resolver SHALL NOT return `Ok(_)` for
a chain that failed any of the checks above.

Trust anchors and the revocation set are **embedder-configured** at
resolver-construction time. They are NOT part of the `.fc` envelope
and NOT part of the guest manifest. This preserves the FC-0006
invariant that trust configuration is an operator concern, not a
signer concern — a signer cannot expand the trust surface by
shipping a bigger envelope.

## Chain metadata surface

The resolver walks the chain and either accepts or rejects the leaf's
public key. Nothing else about the chain is surfaced onward: no
evidence entries, no `ResolveMetadata` fields carrying the leaf DN,
no fingerprint of the root the chain terminated at. The runtime is
authoritative on the walk; the walk's shape stops at the resolver
boundary.

If a real consumer asks for chain shape later — an audit guest that
wants the leaf subject text, an FC-0011 constraint kind that matches
on a root fingerprint — it can be added as an evidence kind at that
point, without needing to be reserved on the wire today.

## Signing contract

`fc-signer-pkcs11` is the signer-side counterpart to
`fc-principal-resolver-pkcs11`. It implements `fc_issuer::Signer`
over a `pkcs11:` URI naming a token-resident signing key.

### SignFetcher injection

`fc-signer-pkcs11` MUST NOT depend on `pkcs11-bridge`,
`pkcs11-wasm-host`, or any concrete cryptoki binding — those crates
pin different wasmtime versions from FortuneCookie's, and a direct
dependency would create a workspace-wide version fight. Instead, the
crate accepts a `SignFetcher` closure at construction time:

```rust
pub type SignFetcher =
    Arc<dyn Fn(&SignRequest) -> Result<Vec<u8>, SignFetchError> + Send + Sync>;
```

Embedders build the fetcher against whatever PKCS#11 backend they
already use — `pkcs11-bridge` for the browser-adjacent story, native
`cryptoki` for host-side signing, a KMS RPC wrapper for cloud
deployments — and hand the closure to `Pkcs11Signer::new` alongside
the signing key's public parameters (algorithm, public key, principal).
The mirror of `fc-principal-resolver-pkcs11`'s `CertFetcher` pattern is
intentional: injection is what keeps both crates version-independent.

### SignRequest payload

Every `fc_issuer::Signer::sign` call surfaces to the fetcher as a
`SignRequest` carrying:

- **`pkcs11_uri`** — the RFC 7512 URI naming the signing object,
  verbatim from `Pkcs11Signer::pkcs11_uri`.
- **`algorithm`** — the COSE algorithm the signer is configured for.
  The fetcher uses this to pick the corresponding PKCS#11 mechanism
  (`CKM_EDDSA`, `CKM_ECDSA`, `CKM_RSA_PKCS_PSS`, …).
- **`message`** — the RFC 9052 §4.4 `Sig_structure` bytes `fc-issuer`
  assembled, canonical-CBOR-encoded.

`fc-signer-pkcs11` MUST forward `message` verbatim to the fetcher. The
crate MUST NOT re-hash, re-frame, or otherwise transform the payload
before invocation. The COSE algorithm registration (RFC 9053) already
specifies which digest the underlying algorithm applies internally;
double-hashing produces silently-wrong signatures that verify against
neither peer.

Fetchers MAY log a `SignRequest::message_digest()` (SHA-256 over
`message`) as a per-signing-operation correlation id — the digest is
stable, log-safe, and lets operators cross-reference an HSM audit-log
entry with an eventual FortuneCookie envelope without echoing raw
message bytes into either log. This is an operator affordance, not
a normative field.

### Error taxonomy

`SignFetchError` distinguishes four failure classes; `fc-signer-pkcs11`
lifts each into `fc_issuer::SignerError::Backend` with a distinct
diagnostic prefix so operators can grep by class:

| Variant             | Retryable? | Meaning                                                                                                          |
| ------------------- | ---------- | ---------------------------------------------------------------------------------------------------------------- |
| `NotFound`          | No         | The token has no object matching the URI, or the object cannot sign under the requested mechanism.               |
| `TokenError`        | Yes        | Session error, wrong PIN, hardware fault, `CKR_DEVICE_ERROR`. Retryable transport-class failure.                 |
| `Timeout`           | Yes        | The token did not respond within the fetcher's deadline.                                                         |
| `MalformedResponse` | No         | The token returned bytes the fetcher could not interpret as a raw signature (e.g. wrapped DER, wrong length).    |

`Pkcs11SignerError::Encoding` covers construction-time validation
mistakes — the URI does not start with `pkcs11:`, or the public key
does not match the declared algorithm per
`PublicKey::matches_algorithm`. Encoding errors are permanent by
construction; a caller that receives one has a configuration bug, not
a runtime one.

### Signature-bytes contract

The bytes the fetcher returns are written verbatim into
`COSE_Signature.signature`. Length and encoding depend on the
algorithm:

- **EdDSA (Ed25519)** — 64 raw bytes (concatenated `R || s`).
- **ES256 / ES384** — fixed-width `r || s` per COSE (48 bytes for
  ES256, 64 for ES384). If the token returns DER-wrapped ECDSA, the
  fetcher MUST strip the wrapper before returning.
- **PS256** — 256 bytes (the PSS signature for a 2048-bit RSA key).

Fetchers that return the wrong shape surface as
`SignFetchError::MalformedResponse` on the caller side — the signer
itself does no re-encoding beyond forwarding the bytes.

### Trust-store symmetry

The public key parameters in `Pkcs11SignerConfig` (algorithm, public
key, principal) are typically loaded from the same trust configuration
that seeded `Pkcs11Config::trust_anchors` on the verifier side. An
operator running both sides in the same process reads the trust config
once and hands the leaf-key half to the signer and the anchor half to
the resolver.

## Inline-key deprecation timeline

As of this RFC, the `fc-trust-store` inline `key = "<hex>"` shape is
**deprecated**. Existing TOML files continue to parse without
error; the trust store SHOULD emit a deprecation diagnostic when it
loads an inline-key entry, but MUST NOT reject the load.

A future major version bump MAY remove the inline shape entirely.
FC-0022 does not pin a removal date because the removal decision
depends on operator uptake of token-backed trust configuration; the
deprecation notice is intended to start the clock, not to end it.

Migration guidance for operators:

1. **Provision the signing key in a PKCS#11 token.** SoftHSM2
   suffices for development; production deployments should use
   whatever HSM the operator already runs.
2. **Issue a certificate** for that key. The CA can be an internal
   CA, an external CA, or a self-signed root if the deployment is
   small enough that no chain is required.
3. **Install the certificate or its CA as a trust anchor** in the
   embedder's `pkcs11-bridge` configuration.
4. **Replace the TOML entry.** An inline entry of the form

   ```toml
   [[trusted_signer]]
   type = "did:web"
   value = "auth.example.com"
   key = "<hex>"
   ```

   becomes

   ```toml
   [[trusted_signer]]
   type = "pkcs11"
   value = "pkcs11:object=my-signer-cert"
   ```

   The `key` field is not carried across; the resolver derives the
   key from the token via the injected `CertFetcher`.

Trust-store entries that name schemes other than `pkcs11` continue
to accept the inline `key` field for the duration of the deprecation
window; the deprecation is scoped to inline-key entries, not to any
particular scheme.

## Interaction with FC-0021

`pkcs11` is one `PrincipalResolver` implementation registered
against the FC-0021 registry. Nothing about the registry pattern
changes:

- The resolver's `scheme()` method returns the literal string
  `"pkcs11"`.
- The registry compares scheme strings bytewise per FC-0021
  § Conformance, so `"pkcs11"` and any subscheme variant (see below)
  are distinct registry keys and do not collide.
- Third-party embedders MAY register additional `pkcs11-*`
  subschemes — `pkcs11-webauthn`, `pkcs11-webcrypto`, or vendor
  variants — as **distinct** `PrincipalResolver` implementations
  keyed by distinct scheme strings. FC-0022 does not enumerate
  these; they are embedder concerns and would each carry their own
  resolver crate.
- A runtime that ships `fc-principal-resolver-pkcs11` gets the
  `"pkcs11"` scheme by default; runtimes that do not want it drop
  the resolver from the registry at construction time, exactly as
  FC-0021 § Default schemes shipped by fc-verify prescribes for the
  four wave-1 defaults.

FC-0021's § Extension model example — registering third-party
resolvers alongside the defaults — is the mechanism FC-0022 relies
on. The `pkcs11` scheme's only distinction is that its resolver is
maintained inside the FortuneCookie source tree; the extension
mechanism itself is unchanged.

## Security considerations

- **Token I/O is a network-ish operation.** PKCS#11 tokens sit
  behind a driver, sometimes across a network (network-attached
  HSMs, browser-adjacent PKCS#11 adapters). Reads can time out and
  can leak timing information about which slot or object was
  requested. Resolvers SHOULD NOT be invoked on the hot verify
  path if latency matters; embedders MAY cache resolutions with a
  bounded TTL, with the same fail-closed posture as `did:web`
  caching from FC-0021.
- **A malicious `CertFetcher` can return arbitrary bytes.** The
  callback is injected by the embedder. This is not a new attack
  surface — an embedder that runs untrusted code is compromised by
  definition per FC-0006 § Threat model — but it is worth naming:
  chain validation runs against whatever bytes the callback
  produces, so a compromised callback that returns an
  attacker-signed leaf will fail chain validation against the
  configured trust anchors and surface as `MalformedKey`. The
  runtime's fail-closed disposition holds.
- **The trust boundary is the token plus the anchors plus the
  revocation source.** What the resolver returns is only as
  trustworthy as those three inputs combined. An operator who
  configures a permissive anchor set (e.g. the system CA bundle)
  gets a permissive resolver; an operator who configures a
  narrow anchor set (their internal CA only) gets a narrow
  resolver. FC-0022 does not opinionate on the anchor set; it
  makes the mechanism explicit so the operator can reason about
  it.
- **PINs in URIs.** As noted in § pkcs11: URI syntax, the
  `pin-value` attribute SHOULD NOT appear in shipped trust-store
  entries. A PIN in TOML is a leak vector on par with an inline
  private key; embedders SHOULD route PINs through the
  `pkcs11-bridge` configuration path instead.

## Conformance

A conforming runtime:

- **SHALL** support the `pkcs11` scheme, meaning it SHALL accept
  `"pkcs11"` as a valid scheme string and look up a registered
  `PrincipalResolver` for it per FC-0021 § Conformance.
- **MAY** ship a default `Pkcs11Resolver` implementation. Embedders
  are free to plug in their own — a WebCrypto-backed resolver, a
  vendor cryptoki wrapper, a mock resolver for tests — provided it
  meets the chain-validation and evidence-population contracts
  below.
- **SHOULD** emit a deprecation diagnostic when it loads an
  `fc-trust-store` containing inline-key entries per § Inline-key
  deprecation timeline.
- **SHALL** populate the five chain-metadata evidence entries
  listed in § Chain metadata evidence on every `Ok(ResolvedPrincipal)`
  return from a chain-validating resolver. A resolver that returns
  `Ok(_)` without those entries is non-conforming.
- **SHALL** surface chain-validation failures as
  `ResolveError::MalformedKey` with a diagnostic identifying the
  failing link, per § Chain-validation contract. Silent success
  on a failed chain is non-conforming.
- **SHALL** treat trust anchors and revocation sets as
  embedder-configured. A resolver SHALL NOT accept trust anchor
  material carried in the `.fc` envelope or in the guest manifest.

## Open questions

- **URI percent-encoding.** RFC 7512 percent-encodes attribute
  values. Whether `fc-principal-resolver-pkcs11` decodes the URI
  before dispatch or forwards it opaquely to the `CertFetcher`
  callback follows the `pkcs11-bridge` convention. If bridges
  diverge, FC-0022 will pin a decode point in a future revision.
- **Chain-metadata vocabulary evolution.** If a real use case
  surfaces for full-DER inspection (browser attestation display,
  operator forensics UI), the choice is between a new
  `get-cert-chain-der` Host method versus embedding DER in a new
  evidence entry. The Host-method path preserves the shape/substance
  asymmetry documented in § Chain metadata evidence; the evidence-
  entry path is simpler but breaks the invariant. Deferred pending
  a concrete use case.
- **Root fingerprint algorithm.** SHA-256 is the wave-23 choice
  because it is the ubiquitous fingerprint algorithm in existing
  X.509 tooling. A future revision MAY add SHA-384 or SHA-512
  entries alongside for post-quantum readiness; adding a new
  evidence kind is additive and does not break wire compatibility.
- **Cross-scheme composition.** An embedder might register a
  `Pkcs11Resolver` alongside a `DidWebResolver`. Today the
  registry compares scheme strings bytewise and the strings are
  disjoint (`"pkcs11"` vs `"did:web"`), so there is no ambiguity
  and no preference order is needed. Document that here for
  readers arriving with FC-0015 composite-broker intuition: no
  preference, no chaining, no fallback — a `Principal` names
  exactly one scheme and that scheme's resolver runs.
- **`pkcs11-*` subscheme enumeration.** FC-0022 reserves the
  `pkcs11-scheme=<subscheme>` attribute name but does not
  enumerate variants. If two embedders independently ship
  `pkcs11-webauthn` with different semantics, a future FC will
  need to arbitrate. Deferred until a second implementation
  surfaces.

*Resolved in v0.2:* trust-config schema — wave 23 nailed down the
`key_ref = { type, value }` sub-table on `fc-trust-store` alongside
the inline-key deprecation, and wave 24 threads the same shape
through `fc-cli`'s `--trust-config` schema. See § Inline-key
deprecation timeline for the resolved contract; the FC-0021 §
Trust configuration section pins the two invariants at the RFC
level.

## References

- FC-0006 — Signature and Evidence Model (evidence surface;
  authoritative verification decision).
- FC-0011 — Standard Capability Vocabulary (chain-policy
  expressions built on top of chain-metadata evidence).
- FC-0014 — WIT → Canonical CBOR Mapping (evidence entry
  encoding rules).
- FC-0021 — Principal Scheme Registry (the registry `pkcs11`
  plugs into).
- RFC 7512 — The PKCS #11 URI Scheme.
- RFC 5280 — Internet X.509 Public Key Infrastructure Certificate
  and Certificate Revocation List (CRL) Profile.
- RFC 4514 — Lightweight Directory Access Protocol (LDAP): String
  Representation of Distinguished Names (used for
  `cert-chain-leaf-subject` / `cert-chain-leaf-issuer` form).
- `pkcs11-bridge`, `pkcs11-wasm-host`, `pkcs11-x509` — embedder-
  side crates providing the `CertFetcher` callback surface, the
  WASM host bindings, and the chain-validation implementation the
  default `Pkcs11Resolver` composes.
