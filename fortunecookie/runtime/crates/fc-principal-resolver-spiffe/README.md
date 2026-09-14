# fc-principal-resolver-spiffe

FortuneCookie principal resolver for the `spiffe` scheme
([SPIFFE X.509-SVID][spec]).

`fc-principal-resolver` reserves the `spiffe` scheme name (FC-0021
§Reserved scheme names) but ships no default implementation. This
crate is the reference implementation: given a SPIFFE ID of the form
`spiffe://<trust-domain>/<workload-path>`, it fetches the X.509-SVID,
enforces the SPIFFE §4 leaf checks, walks the chain against a
per-trust-domain trust bundle, and returns the leaf's public key for
downstream signature verification by `fc-verify`.

## SPIFFE background

SPIFFE (Secure Production Identity Framework For Everyone) gives
every workload a URI-shaped identity — `spiffe://example.org/db/prod`
— and pairs it with a short-lived X.509 certificate whose
`subjectAltName` extension carries that URI. A workload proves its
identity by presenting the SVID cert during mTLS or by using its
private key to sign an envelope. Verifiers resolve the identity by
validating the SVID's cert chain against a trust bundle configured
for the SVID's trust domain.

The X.509-SVID spec ([`X509-SVID.md`][spec]) constrains what a leaf
SVID may look like:

1. **URI SAN required.** Leaf MUST carry exactly one
   `subjectAltName` extension containing at least one URI matching
   `spiffe://<trust-domain>/<path>`. This is what binds the cert to
   the workload identity.
2. **Not a CA.** Leaf MUST have `basicConstraints.cA = false` (or
   the extension absent).
3. **No `keyCertSign`.** If `keyUsage` is present, `keyCertSign` MUST
   NOT be set — a workload cert must not be usable to issue further
   certs.

This crate enforces all three checks. A leaf that violates any of
them is rejected with `ResolveError::MalformedKey`.

## How it plugs into an FC verifier

`fc-verify` calls into the `PrincipalResolverRegistry` whenever it
sees a `Principal` whose scheme it does not have pinned key material
for. Register this resolver at start-up:

```rust
use std::sync::Arc;
use fc_principal_resolver::PrincipalResolverRegistry;
use fc_principal_resolver_spiffe::{
    SpiffeConfig, SpiffeResolver, TrustBundle,
};

let mut trust_bundle = TrustBundle::new();
trust_bundle
    .add_trust_domain("example.org", [prod_root_der.as_slice()])?;

let resolver = SpiffeResolver::new(
    my_svid_fetcher(),
    SpiffeConfig { trust_bundle },
);

let mut registry = PrincipalResolverRegistry::new();
registry.register(Arc::new(resolver))?;
```

`fc-verify` will then dispatch any `Principal { scheme: "spiffe", .. }`
into this resolver's `resolve` and, on success, use the returned
`PublicKey::P256` to verify the envelope's signature.

## Constructing an `SvidFetcher`

This crate stays out of the SPIFFE transport stack the same way
`fc-principal-resolver-pkcs11` stays out of the PKCS#11 host stack:
it takes an `SvidFetcher` closure at construction time and calls
that closure with the full `spiffe://...` URI when it needs an SVID.

### Against a real Workload API socket

The recommended production shape is to wrap
[`spiffe-tls-cert-resolver`][spiffe-tls] or, for deployments that
would rather avoid another crate, write ~50 lines of Unix-socket +
protobuf glue against the [SPIFFE Workload API v0.7 spec][wapi]:

```rust
use std::sync::Arc;
use fc_principal_resolver_spiffe::{SvidFetcher, SvidFetchError};

let fetcher: SvidFetcher = Arc::new(|uri: &str| {
    // 1. Open the Workload API socket ($SPIFFE_ENDPOINT_SOCKET).
    // 2. Send `FetchX509SVIDRequest`.
    // 3. Stream `FetchX509SVIDResponse` until you see an SVID whose
    //    `spiffe_id` field equals `uri`.
    // 4. Return the SVID's `x509_svid` field (leaf DER) optionally
    //    concatenated with its `bundle` field (intermediates).
    Err(SvidFetchError::TransportError(
        "workload API glue not wired yet".to_string(),
    ))
});
```

The Workload API always returns the leaf as the first entry in the
`x509_svid` field. Any intermediates from the workload's federated
bundle can be appended to form the resolver's `leaf || intermediate(s)`
bundle shape. The trust-domain root itself lives in `TrustBundle`
out-of-band and is NOT expected in the fetcher's response.

### Against a synthetic test fetcher

For tests and dev environments, wire a closure that returns fixed DER
bytes for known URIs. See this crate's test suite for a canonical
shape.

## What the resolver enforces

Given a `Principal { scheme: "spiffe", value }`:

1. **URI parse.** `spiffe://<trust-domain>/<workload-path>`; empty
   trust domains and empty workload paths are rejected up-front.
2. **Fetch.** Injected `SvidFetcher` gets the full `spiffe://...`
   URI. `NotFound` / `TransportError` / `Timeout` variants map to
   `ResolveError::NotFound` / `NetworkError` / `NetworkError`.
3. **Bundle parse.** The fetcher's response is a DER concatenation
   of one or more `Certificate`s: leaf first, then any
   intermediates in leaf-to-root order. The trust-domain root is NOT
   in this bundle.
4. **SPIFFE §4 leaf checks.** URI SAN present + matching, non-CA,
   no `keyCertSign`.
5. **Chain walk.** Leaf → intermediates → an anchor from the
   `TrustBundle` entry for the SVID's trust domain. Each hop's
   signature is verified with `p256` (ECDSA-P256 with SHA-256). A
   trust domain with no registered anchors surfaces as
   `ResolveError::NotFound` — permanent config error, not transient
   network failure. Any signature algorithm other than
   `ecdsa-with-SHA256` on any hop surfaces as
   `ResolveError::UnsupportedScheme`.
6. **Validity windows.** Each hop's `notBefore` / `notAfter` is
   checked against the current wall clock. The leaf's window is also
   surfaced as `not_before` / `not_after` on the resolved metadata.
7. **Public key extract.** Leaf SPKI → `PublicKey::P256` (SEC1
   uncompressed point). SPKI SHA-256 → metadata fingerprint.

## MVP scope

- **ECDSA-P256 only.** The SPIFFE X.509-SVID spec allows RSA (2048
  and 4096) and Ed25519 in addition to ECDSA (P-256, P-384, P-521),
  but real deployments overwhelmingly use P-256. Adding the others
  is a mechanical follow-on: a new arm in `verify_signature` and a
  new arm in `extract_public_key` for each.
- **No JWT-SVID.** Distinct verification pipeline (JWS over
  trust-bundle JWK sets); a follow-on crate can add it without
  touching this X.509-SVID surface.
- **No revocation set.** SPIFFE's canonical revocation mechanism is
  short SVID TTLs + Workload API refresh; the resolver honours cert
  validity windows on every hop but does not carry an FC-side
  `dbx`.

[spec]: https://github.com/spiffe/spiffe/blob/main/standards/X509-SVID.md
[wapi]: https://github.com/spiffe/spiffe/blob/main/standards/SPIFFE_Workload_API.md
[spiffe-tls]: https://crates.io/crates/spiffe-tls-cert-resolver
