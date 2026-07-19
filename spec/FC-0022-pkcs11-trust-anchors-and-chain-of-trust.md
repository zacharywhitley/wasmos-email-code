# FC-0022 — PKCS#11 Trust Anchors and Chain of Trust

- **Status:** Draft, pending real-user validation (see [spec/README.md § RFC status designations](README.md#rfc-status-designations))
- **Version:** 0.3
- **Depends on:** FC-0006 (Signature and Evidence Model — chain-metadata
  evidence lives on the evidence surface), FC-0011 (Standard Capability
  Vocabulary — chain-policy expressions), FC-0021 (Principal Scheme
  Registry — `pkcs11` is one `PrincipalResolver` implementation).
- **Enables:** Hardware-backed signer identities without relying on
  inline public keys carried in the trust store.

## Change Log

- **0.3** — Add § CertFetcher bundle format. Wave 25
  (`fc-principal-resolver-pkcs11` `Pkcs11Resolver::resolve`) landed a
  fetcher-bytes convention where the `CertFetcher` callback MAY return
  either a single leaf DER or a DER concatenation of
  `leaf || intermediates... || root`; the resolver auto-detects,
  parses the tail iteratively, and passes it to
  `x509_path::validate_chain` as intermediates. The new subsection
  pins the two accepted shapes, the root-fingerprint derivation
  (wave-26 `Pkcs11Config.anchor_ders` preferred; fetcher-bundle
  fallback; `[0u8; 32]` placeholder as final fallback), and the
  embedder-fetcher recommendation (process fetchers SHOULD return
  the concatenated form; stub fetchers MAY return leaf-only for
  smoke tests). Additive text only; no existing section is
  restructured.
- **0.2** — Reconcile with implementation landings. Wave 23
  (`fc-principal-resolver-pkcs11` crate, `ResolveMetadata::chain`
  vocabulary on the resolver surface, `fc_signature`
  `EVIDENCE_CERT_CHAIN_*` constants, `fc-trust-store` inline-key
  deprecation with `key_ref` migration path, FC-0006 evidence-label
  registry cross-references) landed as commit `250d457`. Wave 24
  (in progress) threads the `cert-chain-*` evidence entries into
  the FC-0004 `get-evidence` Host call via `fc-runtime-wasmtime`;
  cite the landing commit in § Chain metadata evidence when it
  merges. Mark the `--trust-config` schema open question resolved:
  wave 23 nailed down the TOML shape and wave 24 wires it through
  the CLI.
- **0.1** — Initial draft.

## Abstract

`pkcs11`-scheme principals identify signers via a PKCS#11 URI (the
RFC 7512 subset defined in § pkcs11: URI syntax below).
`fc-principal-resolver-pkcs11` fetches the leaf certificate for that
URI via an injected callback (embedders plug in `pkcs11-bridge`,
`pkcs11-wasm-host`, or a native `cryptoki` binding), validates the
chain against a configured set of trust anchors and an optional
revocation set using `pkcs11-x509` semantics, extracts the leaf
public key, and returns a `ResolvedPrincipal` carrying that key plus
five chain-metadata evidence entries.

The runtime remains authoritative on the verification pass/fail
decision. Guest components see the **shape** of the chain (leaf
subject DN, leaf issuer DN, root fingerprint, chain length, and a
marker attesting that the chain was validated) via the FC-0006
evidence surface, but they never receive the raw leaf, intermediate,
or root DER. This is a deliberate Design C: substance stays with
the runtime, shape is advertised to guests, and the two never
compete for authority over verification.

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

### Root fingerprint derivation

The `cert-chain-root-fingerprint` evidence entry (§ Chain metadata
evidence) is a SHA-256 hash of the root certificate DER. The
resolver derives the DER to hash in the following order, stopping at
the first source that yields it:

1. **`Pkcs11Config.anchor_ders`** *(wave 26)*. The embedder-supplied
   trust anchors carried on the resolver's configuration expose the
   DER for every configured root. The resolver looks up the anchor
   whose `Subject` DN matches `Validated::anchor_subject` (the anchor
   `x509-path` validated the chain against) and hashes that DER.
   This is the preferred source: it works even when the fetcher
   returned a leaf-only bundle.
2. **Fetcher bundle scan.** If `Pkcs11Config.anchor_ders` does not
   contain a matching anchor (or is empty), the resolver scans the
   parsed fetcher bundle for a certificate whose `Subject` DN matches
   `Validated::anchor_subject`. If one is found, the resolver hashes
   that DER. This is the reason the concatenated form is
   recommended for production fetchers — it lets the resolver
   populate the fingerprint even without an explicit `anchor_ders`
   configuration.
3. **Placeholder.** If neither source yields the root DER, the
   resolver populates the entry with `[0u8; 32]`. This is a
   documented placeholder, not a hash of empty input: it indicates
   the resolver could not obtain the root DER, and downstream
   policy that matches on `cert-chain-root-fingerprint` SHOULD treat
   the all-zero value as "unknown" rather than as a real fingerprint
   match.

The verification decision itself does not depend on the root
fingerprint being present — `x509-path` returns `Validated::_` on
the strength of anchor-matched signature verification alone, not on
whether the resolver can reproduce the anchor DER. The fingerprint
is evidence-surface shape data (Design C, § Chain metadata evidence),
so its absence degrades chain-of-trust policy expressiveness but
does not invert the pass/fail verdict.

### Recommendations for embedder fetchers

- **Process fetchers SHOULD return the concatenated form.** A
  fetcher that shells out to a signing agent, a `pkcs11-tool`
  wrapper, or a `cryptoki`-linked helper typically has access to
  the full chain the token issued the leaf under. Returning the
  concatenated `leaf || intermediates... || root` bundle lets the
  resolver populate `cert-chain-root-fingerprint` via the fetcher-
  bundle scan even when `Pkcs11Config.anchor_ders` is not populated,
  which in turn keeps FC-0011 chain-of-trust policies working
  end-to-end.
- **Stub fetchers MAY return leaf-only.** Smoke tests, deterministic
  unit fixtures, and CLI stubs that only need to exercise the
  leaf-key extraction path (not the fingerprint match) are allowed
  to return single-cert bundles. The resolver falls back to
  `[0u8; 32]` for the fingerprint, and tests that do not assert on
  the fingerprint entry keep passing. Tests that DO assert on the
  fingerprint SHOULD arrange for the anchor DER to reach the
  resolver via `Pkcs11Config.anchor_ders`, not via the fetcher.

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

## Chain metadata evidence

On successful validation the `pkcs11`-scheme resolver populates
five evidence entries on the returned `ResolvedPrincipal`. Guests
inspect these via the FC-0004 `get-evidence` Host call.

**Implementation status.** Wave 23 (commit `250d457`) shipped the
vocabulary end of this contract: `fc_signature` exports the five
`EVIDENCE_CERT_CHAIN_*` label constants, and
`fc_principal_resolver::ResolveMetadata` carries the optional
`chain: Option<ChainMetadata>` payload chain-validating resolvers
populate. Wave 24 (in progress, `fc-runtime-wasmtime`) is the
landing that translates a resolver-supplied `ChainMetadata` into
the five entries the FC-0004 `get-evidence` Host call returns;
until it merges, the entries are populated on the resolver side
but not yet plumbed through the guest-visible evidence surface.
Cite the landing commit here once it lands.

| Kind                          | Type      | Value                                                        |
| ----------------------------- | --------- | ------------------------------------------------------------ |
| `cert-chain-verified`         | marker    | single-byte `[0x01]` sentinel                                |
| `cert-chain-leaf-subject`     | text      | leaf `Subject` DN in RFC 4514 form                           |
| `cert-chain-leaf-issuer`      | text      | leaf `Issuer` DN in RFC 4514 form                            |
| `cert-chain-root-fingerprint` | 32 bytes  | SHA-256 of the root cert DER                                 |
| `cert-chain-length`           | u32       | total number of certs in the chain including leaf and root   |

Design intent — **Design C: shape, not substance**:

- `cert-chain-verified` is a marker: its presence attests that the
  runtime validated the chain. Its value is intentionally minimal
  (`[0x01]`) so a policy check reduces to "is the marker present?"
  rather than "does the payload match?" A guest cannot forge the
  marker because guests never write to the evidence surface — only
  the runtime resolver does.
- `cert-chain-leaf-subject` and `cert-chain-leaf-issuer` let audit
  logs record the signer identity in a human-legible form without
  giving the guest access to the raw DER. RFC 4514 form is chosen
  for stability across X.509 libraries.
- `cert-chain-root-fingerprint` is the primary hook for
  chain-of-trust policy expressed via FC-0011 constraint vocabulary:
  a policy of "signer must chain to root X" reduces to a byte
  compare against this entry.
- `cert-chain-length` supports policies that care about intermediate
  count — e.g. rejecting single-cert self-issued chains or capping
  intermediate depth.

**Not surfaced:** the raw leaf, intermediate, or root DER. Guests
receive shape data; substance stays with the runtime, which is
authoritative on validation. This asymmetry is intentional. If a
guest could obtain the raw DER, it could re-implement validation
and disagree with the runtime — and the runtime would then have no
principled way to reconcile the two verdicts. Keeping DER out of
the evidence surface keeps the runtime's decision the only decision.

A future FC amendment MAY add a `get-cert-chain-der` Host method if
a genuine use case surfaces (browser-side attestation display, for
example). FC-0022 explicitly does not ship it today: the shape
data covers the known policy and audit use cases, and adding a Host
method later is easier than removing one already shipped.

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

## Interaction with FC-0006

FC-0006 defines the evidence surface (the CBOR shape of the
`evidence` sequence and the FC-0004 `get-evidence` Host call).
FC-0022 populates the new chain-metadata entry kinds on that
surface without changing its wire form: each entry is one more
`(kind, value)` tuple in the sequence, indistinguishable
structurally from existing entries.

The evidence kinds `cert-chain-verified`,
`cert-chain-leaf-subject`, `cert-chain-leaf-issuer`,
`cert-chain-root-fingerprint`, and `cert-chain-length` are declared
in FC-0022 § Chain metadata evidence and imported into FC-0006 by
reference. When FC-0006's evidence-kind vocabulary is next amended,
the amendment SHOULD carry a see-also pointer to this section so
readers arriving via FC-0006 find the semantics without a spec
hop-search.

The runtime remains the sole authority on evidence-entry writes.
Guests read the surface via `get-evidence`; they do not write to
it, and they cannot invalidate a `cert-chain-verified` marker by
observing its absence — the resolver populates all five entries
atomically as part of `ResolvedPrincipal` construction on the
`Ok(_)` path.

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
- **Guest visibility into chain shape does not authorise
  override.** A guest can read
  `cert-chain-root-fingerprint` and decide it does not like the
  root — but its recourse is to refuse the operation, not to
  admit an operation the runtime refused. Chain metadata is
  advisory shape data on the FC-0006 evidence surface; the
  runtime's pass/fail on the envelope signature is the only
  admission decision.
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
