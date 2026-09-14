# FC-0021 — Principal Scheme Registry

- **Status:** Draft, pending real-user validation (see [spec/README.md § RFC status designations](README.md#rfc-status-designations))
- **Version:** 0.6
- **Depends on:** FC-0006 (Signature and Evidence Model), FC-0014 (WIT → Canonical CBOR Mapping), FC-0015 (Broker Registry — reference for the registry pattern)
- **Enables:** Non-DID identity vocabularies without a further FC-0006 amendment.

## Change Log

- **0.6** — Register `sigstore-oidc` as a reserved scheme name for
  Fulcio-attested OIDC identities. Following the pattern set by
  `spiffe` in v0.5, `sigstore-oidc` occupies a name in the registry
  with a documented resolver contract but no shipped `fc-verify`
  implementation; an embedder that needs identity binding on
  Fulcio-signed envelopes ships the resolver under
  `fc-principal-resolver-sigstore` following the
  `fc-principal-resolver-pkcs11` template (see FC-0022). Adds
  § Reserved scheme names entry for `sigstore-oidc`, extends
  § Concrete examples with a resolver sketch, a
  `[[principal_resolver]]` TOML block, and an `fc.signer` header
  decode. The wire form is `type = "sigstore-oidc"` (kebab-cased per
  the FC-0014 default — no DID-method colon exception applies), with
  `value` shaped as `<issuer-url>#<subject>[?<claim>=<value>&...]`.
  Motivating design note:
  [spec/notes/sigstore-integration.md](notes/sigstore-integration.md)
  §4.2 Option C / §5 Shape 2. Additive; no existing normative surface
  changes, no wire bytes for the wave-1 schemes are affected, and
  Shape-1 (`did:key` of the ephemeral pubkey) remains the default
  spelling shipped by `fc-sign-sigstore`.
- **0.5** — Cut the `SpiffeResolver` and `OpaqueResolver` stubs from
  the shipped default set. Both were placeholder implementations that
  returned an error for every call — `SpiffeResolver::resolve` always
  returned `NotFound("SPIFFE trust bundle not configured")`,
  `OpaqueResolver::resolve` always returned `UnsupportedScheme`.
  Neither delivered on what the § Default schemes prose promised
  (SPIFFE trust-bundle validation, opaque pass-through to the runtime
  trust policy), and the promised follow-on waves never came. Reframe
  § Default schemes: only `did:web` and `did:key` ship as concrete
  resolvers; `spiffe` and `opaque` remain reserved scheme names for
  embedder-supplied resolvers. Update § Concrete examples to drop the
  Spiffe / Opaque constructor references. Wire form and open-scheme
  registry are unchanged; deployers with a real SPIFFE or opaque need
  register their own resolver as they already do for any private
  scheme.
- **0.4** — Align § Concrete examples with wave-25 fc-cli shipped
  code. The `[[principal_resolver]]` `did-web` transport `type` is
  documented as `"blocking-https"` (library-agnostic; the wave-25
  fc-cli backend under the hood is `ureq`). The previous wave-24
  `type = "reqwest"` spelling that landed in code but was never
  operator-visible is no longer accepted; the TOML keyword was
  renamed before any operator had a chance to depend on it, so no
  backward-compat alias is kept (see `fc-cli` unit test
  `did_web_with_reqwest_transport_no_longer_parses`). Additive text
  only; no existing section is restructured.
- **0.3** (wave-24 completion cite) — Mark wave 24 (CLI `--trust-config` schema end-to-end, start-up seam threading `PrincipalResolverRegistry` through `fc-runtime-wasmtime`, `get-evidence` population of the five `cert-chain-*` entries) complete in § Migration plan with commit `45d1b2a`. No prose or contract change beyond the completion marker.
- **0.3** — Reconcile with implementation landings. Mark wave 23
  (`fc-principal-resolver-pkcs11` crate, `fc-trust-store` inline-key
  deprecation with `key_ref` migration path, commit `250d457`)
  complete in § Migration plan. Renumber the CLI `--trust-config` schema extension as wave 24
  and mark it in progress (`fc-cli` `--trust-config` schema, start-up
  seam threading a `PrincipalResolverRegistry` into the verifier, and
  `get-evidence` population of the `cert-chain-*` entries). Correct
  the § Rust API examples to match the shipped surface: the registry
  error enum is `RegistryError` (not `ResolverRegistryError`), and
  the verifier builder method is
  `with_principal_resolver_registry`. Correct the § Concrete examples
  resolver constructors (`SpiffeResolver::new()` and
  `OpaqueResolver::new()` take no arguments) and the
  `CorpEmployeeIdResolver` snippet (`ResolveMetadata` has no
  `Default` impl; fields are named explicitly). Note the
  `HttpTransport` alias's actual `Result<Vec<u8>, String>` shape.
- **0.2** — Add § Concrete examples with runnable Rust snippets, a
  TOML trust-store example, and a scheme-registration walkthrough
  grounded in the wave-22 API surface. Mark the scheme-normalisation
  open question resolved (registry compares scheme strings bytewise;
  no case-folding, no whitespace stripping). Mark wave 21 (enum →
  struct collapse) and wave 22 (`PrincipalResolver` trait plus
  registry, four default resolvers) complete in § Migration plan.
  Wave 23 (CLI `--trust-config` schema extension) remains upcoming.
- **0.1** — Initial draft.

## Abstract

FortuneCookie's wave-1 `Principal` type is a closed four-variant enum:
`DidWeb`, `DidKey`, `Spiffe`, `Opaque`. Every future identity
vocabulary an operator wants to plug in — a corporate employee-ID
scheme, an HTTPS URL-based principal, an IETF-track post-DID identity
proposal — has to squeeze into `Opaque` or wait for an FC-0006
amendment to add a new enum variant. FC-0021 replaces the closed enum
with an **open (scheme, value) tuple** plus a **registry of scheme
handlers**.

Concretely:

- `fc_manifest::Principal` becomes `struct Principal { scheme: String,
  value: String }`. The four wave-1 enum variants become named
  constructors on that struct.
- A `PrincipalResolver` trait maps `(scheme, value)` to a public key
  and trust metadata. Each scheme ships as one implementation of the
  trait.
- A `PrincipalResolverRegistry` indexes resolvers by scheme string.
  `fc-verify` ships two default resolvers — `did:web` and `did:key` —
  that an embedder can drop or replace. `spiffe` and `opaque` are
  reserved scheme names an embedder registers a resolver against
  when they need them.
- Third-party schemes register their own resolvers at start-up in the
  same way FC-0015 embedders register third-party brokers.

The wire form does **not** change. Existing envelopes on disk carry
the same bytes; existing verifiers using the wave-1 schemes observe
no behavioural difference at the wire layer. The change is a Rust
API refactor plus a design contract for extension.

## Motivation

The FortuneCookie maintainer flagged three concrete problems with the
wave-1 shape:

1. **DIDs carry brand baggage.** The DID stack grew up alongside
   self-sovereign-identity and blockchain-adjacent projects, and a
   large fraction of enterprise operators reach for a different
   vocabulary the moment they see `did:*`. FortuneCookie's identity
   layer does not depend on any of the DID ecosystem's contested
   properties — the runtime only needs to map a string identifier to a
   public key — so pinning the enum to DID methods overstates the
   coupling.
2. **Real integrations already exist that don't fit.** Deployments in
   the wild use HTTPS URLs, SPIFFE IDs (already accommodated),
   internal employee-ID schemes, and CI-issued workload identities
   that are not modelled as DID methods. Today an operator has two
   choices: cram the identifier into `Principal::Opaque` (losing the
   ability for the runtime to resolve it) or fork the RFC. Neither is
   satisfactory.
3. **New identity vocabularies would require RFC amendments.** The
   current shape means every new vocabulary has to amend FC-0006 or
   the `Principal` enum — an unnecessarily heavy process for what is
   ultimately a data-driven decision about how a runtime resolves a
   name to a key. A scheme registry mirrors the FC-0015
   `BrokerRegistry` pattern that already ships and works.

DIDs themselves remain a fully-supported default. Nothing in FC-0021
removes them, deprecates them, or makes them harder to use. FC-0021
recasts them as **one implementation** of an extension mechanism
rather than as the vocabulary hard-coded into every FortuneCookie
runtime.

## Wire form

The wire form is a canonical CBOR map with two text-string keys:

```
Principal = {
    "type"  : text,   ; the scheme
    "value" : text,   ; the scheme-specific identifier
}
```

Both keys stay text-string per FC-0014 § Variant. The `type` field
carries any scheme string. For backward compatibility, the four
wave-1 spellings continue to work unchanged:

- `"did:web"` — DID method `web`.
- `"did:key"` — DID method `key`.
- `"spiffe"` — SPIFFE ID.
- `"opaque"` — runtime-specific fallback.

New schemes MAY register any string that does not collide with the
four default schemes above. The colon convention documented in
FC-0006 § Wire spelling of DID method case names continues to hold
for DID methods; other schemes are free to use any character set that
survives CBOR text encoding, subject to § Open questions §
Normalisation below.

**Wire migration: none.** No existing envelope needs to be rewritten;
no `principal-kind` CDDL rule needs to be renamed; no CBOR bytes
change for any principal that was expressible under the wave-1 enum.
FC-0021 is a Rust API refactor plus a design contract for extension.

## Rust API

The normative Rust implementation lives in `fc_manifest` (the
`Principal` type) and `fc_verify` (the resolver trait and registry).
Wave-1 pattern matches against the old enum variants become string
comparisons against `principal.scheme.as_str()`; compile-time
exhaustiveness on principal kind is lost, and that trade is
documented in § Trade-offs below.

### `Principal`

```rust
pub struct Principal {
    pub scheme: String,
    pub value: String,
}

impl Principal {
    pub fn did_web(value: impl Into<String>) -> Self {
        Self { scheme: "did:web".into(), value: value.into() }
    }
    pub fn did_key(value: impl Into<String>) -> Self { /* ... */ }
    pub fn spiffe(value: impl Into<String>) -> Self  { /* ... */ }
    pub fn opaque(value: impl Into<String>) -> Self  { /* ... */ }
}
```

The four constructors carry the wave-1 spellings verbatim so
call-site diffs during the wave-21 refactor are mechanical:
`Principal::DidWeb(v)` → `Principal::did_web(v)`.

Additional constructors — one per newly registered scheme — MAY be
provided by the crate that owns the resolver, but are not required.
A caller MAY always construct a `Principal` from its scheme and value
fields directly.

### `PrincipalResolver`

```rust
pub trait PrincipalResolver: Send + Sync {
    /// The scheme string this resolver handles. Compared bytewise
    /// against `Principal::scheme` at lookup time.
    fn scheme(&self) -> &str;

    /// Resolve the scheme-specific value to a verification key and
    /// trust metadata.
    fn resolve(&self, value: &str) -> Result<ResolvedPrincipal, ResolveError>;
}
```

`ResolvedPrincipal` carries the public key(s) plus trust metadata
(fetch time, TTL, cert chain, transparency-log inclusion, etc.).
The exact shape is deferred to the implementation wave (see
§ Migration plan wave 22). What FC-0021 pins is the trait signature
and the registry indexing surface.

The `Send + Sync` bounds are load-bearing: the registry stores
`Arc<dyn PrincipalResolver>` and is designed to be shared across
threads on the verify path.

### `PrincipalResolverRegistry`

Mirrors `fc_broker_registry::BrokerRegistry` operation-for-operation:

```rust
impl PrincipalResolverRegistry {
    pub fn new() -> Self;
    pub fn register(
        &mut self,
        resolver: Arc<dyn PrincipalResolver>,
    ) -> Result<(), RegistryError>;
    pub fn get(&self, scheme: &str) -> Option<Arc<dyn PrincipalResolver>>;
    pub fn get_or_error(
        &self,
        scheme: &str,
    ) -> Result<Arc<dyn PrincipalResolver>, RegistryError>;
    pub fn known_schemes(&self) -> Vec<String>;
}

pub enum RegistryError {
    DuplicateScheme(String),
    UnknownScheme { requested: String, known: Vec<String> },
}
```

The semantics track FC-0015 exactly:

- **Fail-fast registration.** A second registration under the same
  scheme returns `DuplicateScheme` and leaves the incumbent
  resolver in place. Silent shadowing would be a supply-chain
  hazard for the same reason FC-0015 rejects it: a mis-configured
  start-up could redirect signer resolution to an
  attacker-controlled resolver without a diagnostic.
- **Structured lookup errors.** `get_or_error`'s `UnknownScheme`
  variant carries both the requested scheme and every scheme
  currently registered, sorted by bytewise comparison, so a single
  call produces a self-contained error message.
- **Sorted `known_schemes`.** The vector is deterministic across
  runs.

### Wave-1 pattern match → scheme comparison

Wave-1 code like:

```rust
match principal {
    Principal::DidWeb(host) => ...,
    Principal::DidKey(k)    => ...,
    Principal::Spiffe(id)   => ...,
    Principal::Opaque(s)    => ...,
}
```

becomes:

```rust
match principal.scheme.as_str() {
    "did:web" => /* use principal.value */,
    "did:key" => ...,
    "spiffe"  => ...,
    "opaque"  => ...,
    other     => /* dispatch via registry, or fail */,
}
```

Compile-time exhaustiveness on the principal kind is lost. In its
place, the runtime SHALL route unknown schemes through the resolver
registry rather than accept-then-ignore them. The trade-off is
explicit: an open extension surface for the ability to detect a typo
at compile time. See § Trade-offs.

## Default schemes shipped by fc-verify

`fc-verify` ships two default resolvers. Every runtime that
imports `fc-verify` gets them; an embedder can drop or replace
either at registry-construction time.

- **`did:web`.** HTTPS lookup at
  `https://<host>/.well-known/did.json`. Fallback semantics: cache
  with TTL; offline fail-closed. This is the wave-1 behaviour
  carried forward unchanged.
- **`did:key`.** Parse the multibase-encoded key material directly
  from `Principal::value`. No lookup. No network I/O.

An embedder that wants stricter semantics — for example, a runtime
that refuses to resolve `did:web` because the deployment does not
allow outbound HTTPS from the verify path — SHALL drop the
corresponding resolver from the registry at construction time.
Dropping a resolver is a construction-time decision, not a runtime
toggle, so the wired-up scheme set is auditable from a single call
to `known_schemes()`.

### Reserved scheme names

The following scheme names are reserved for embedder-supplied
resolvers. `fc-verify` does not ship an implementation for either —
the registration table is deliberately incomplete on these until an
embedder has real semantics to plug in.

- **`spiffe`.** Intended for SPIFFE ID validation against a
  workload-trust bundle. An embedder that ships an
  `spiffe`-scheme resolver drives its own bundle loading and
  JWT-SVID / mTLS-SVID verification; nothing about that shape
  belongs in `fc-verify`.
- **`opaque`.** Intended for the "runtime knows this identifier
  out-of-band" escape hatch — a corporate identifier the runtime's
  trust policy recognises but no generic resolver could decode. An
  embedder that ships an `opaque`-scheme resolver decides what
  "recognise" means for its deployment.
- **`sigstore-oidc`.** Intended for Fulcio-attested OIDC identities
  — the sigstore-integration Shape 2 spelling defined in
  [spec/notes/sigstore-integration.md](notes/sigstore-integration.md)
  §5. The scheme name is kebab-cased (`sigstore-oidc`) per the
  FC-0014 §Variant default — the DID-method colon-preserving
  exception in FC-0006 §Wire spelling of DID method case names does
  not apply here because sigstore's own tooling never spells a
  single-string canonical identity. The `value` half is a normalised
  OIDC identity of the form
  `<issuer-url>#<subject>[?<claim>=<value>[&<claim>=<value>]...]`,
  where `<issuer-url>` is the OIDC issuer's HTTPS URL as it appears
  in the ID token's `iss` claim, `<subject>` is the ID token's `sub`
  claim verbatim, and the optional query string carries additional
  workload claims the operator wants to constrain (see § Concrete
  examples § Registering the `sigstore-oidc` resolver for the
  GitHub-Actions example). The `#` separator is safe: OIDC issuers
  are HTTPS URLs whose fragment component is empty by construction,
  and no real-world identity provider emits a `sub` claim containing
  `#`. Query keys sort bytewise ascending in the canonical form so
  two operators computing the same principal produce byte-identical
  wire values. An embedder that ships a `sigstore-oidc`-scheme
  resolver walks the envelope's `x5chain` evidence (FC-0006
  § Registered evidence labels, RFC 9360 label 33) against a
  configured Fulcio-root anchor, parses the end-entity cert's
  SubjectAlternativeName to recover the OIDC issuer + subject,
  compares them (and any constrained workload claims) bytewise
  against the parsed principal value, and returns the end-entity
  SubjectPublicKeyInfo as the resolved key. Rekor inclusion-proof
  verification is Stage 2 concern and remains outside the resolver's
  contract — see the sigstore-integration note §4.3 for the paired
  Stage-2 verifier component sketch.

Registering a resolver against a reserved name follows the same
[extension model](#extension-model) as any other scheme — the
"reserved" designation is documentation, not a mechanism.

## Extension model

An embedder registers a resolver at start-up:

```rust
let mut registry = PrincipalResolverRegistry::new();
registry.register(Arc::new(DidWebResolver::new(...)))?;
registry.register(Arc::new(DidKeyResolver::new()))?;
// Third-party scheme — the "why" of FC-0021:
registry.register(Arc::new(MyCorpEmployeeIdResolver::new(dir_client)))?;
```

The registry defers to `MyCorpEmployeeIdResolver` whenever it sees a
`Principal` whose `scheme` matches `MyCorpEmployeeIdResolver::scheme()`.
Registration and lookup are the only extension points; the resolver
otherwise participates in verification exactly the same way the
default resolvers do.

Errors:

- `DuplicateScheme` — the embedder registered two resolvers for the
  same scheme. Fail-fast rather than silently shadow.
- `UnknownScheme` — the verifier saw a `Principal` at verify time
  whose scheme is not registered. Surfaces to the caller as a
  fail-closed diagnostic per § Conformance below.

**See also.** FC-0022 (PKCS#11 Trust Anchors and Chain of Trust)
specifies the `pkcs11` scheme as one concrete `PrincipalResolver`
implementation registered against this registry, including its
chain-validation contract and the chain-metadata evidence entries
its resolver populates on success.

## Concrete examples

The snippets below are informative and reflect the wave-22 API
surface shipped in `fc_principal_resolver` and `fc_verify`. They are
intended to be copy-paste starting points for operators and
embedders; the normative contract remains § Rust API, § Extension
model, and § Conformance above.

### Registering the default resolvers

An embedder that wants the two default schemes wired up constructs
the registry, then registers one resolver per scheme. The
`did:web` resolver takes an **injectable HTTPS transport** so that
tests can drop in canned bytes and production can drop in a real
HTTPS client:

```rust
use std::sync::Arc;
use fc_principal_resolver::{
    PrincipalResolverRegistry, DidWebResolver, DidKeyResolver,
};

let mut registry = PrincipalResolverRegistry::new();
registry.register(Arc::new(DidWebResolver::new(https_transport())))?;
registry.register(Arc::new(DidKeyResolver::new()))?;
```

The `https_transport()` call returns an `HttpTransport`, aliased in
`fc-principal-resolver` as `Arc<dyn Fn(&str) -> Result<Vec<u8>,
String> + Send + Sync>`: the closure takes a URL, returns raw
document bytes, and signals failure with a plain string (the
resolver treats a leading `"404"` as `ResolveError::NotFound` and
every other error as `ResolveError::NetworkError`). In tests, this
is typically a closure that returns fixed DID-document bytes for a
known host; in production, it is a thin `reqwest` wrapper that
honours the runtime's outbound-HTTPS policy. Isolating the
transport keeps `DidWebResolver` free of network coupling and makes
`fc-verify`'s test matrix hermetic.

Embedders that need `spiffe` or `opaque` support register their
own resolvers for those scheme names using the same
`PrincipalResolverRegistry::register` call. See § Reserved scheme
names above and the [custom-scheme example](#registering-a-custom-scheme)
below.

### Registering a custom scheme

The whole point of the registry: a third-party embedder ships their
own resolver for a scheme the four defaults do not cover — here, a
corporate `corp:employee-id` scheme that consults an internal
directory service.

```rust
use std::sync::Arc;
use fc_principal_resolver::{
    PrincipalResolver, ResolvedPrincipal, ResolveError, ResolveMetadata,
};

struct CorpEmployeeIdResolver {
    dir_client: DirectoryClient,
}

impl PrincipalResolver for CorpEmployeeIdResolver {
    fn scheme(&self) -> &str {
        "corp:employee-id"
    }

    fn resolve(&self, value: &str) -> Result<ResolvedPrincipal, ResolveError> {
        let key = self
            .dir_client
            .lookup_employee_key(value)
            .map_err(|e| ResolveError::NotFound(e.to_string()))?;
        Ok(ResolvedPrincipal {
            principal: fc_manifest::Principal {
                scheme: "corp:employee-id".into(),
                value: value.into(),
            },
            key,
            metadata: ResolveMetadata {
                source_scheme: "corp:employee-id".into(),
                fingerprint: None,
                not_before: None,
                not_after: None,
                chain: None,
            },
        })
    }
}

registry.register(Arc::new(CorpEmployeeIdResolver { dir_client }))?;
```

The resolver's `scheme()` method returns the exact string the
registry uses as its lookup key. `resolve()` maps the
scheme-specific `value` to a public key and trust metadata; any
lookup failure projects onto `ResolveError::NotFound` (or another
variant per the wave-22 error taxonomy), which the registry
propagates to the verifier as a fail-closed diagnostic.

### Registering the `sigstore-oidc` resolver

The `sigstore-oidc` scheme (§ Reserved scheme names above) is a
reserved name: the registry recognises it, but `fc-verify` ships no
implementation. An embedder that needs identity binding on
Fulcio-signed envelopes ships a resolver under
`fc-principal-resolver-sigstore`, following the same shape
`fc-principal-resolver-pkcs11` uses today (see FC-0022). The
snippet below is a **reference sketch, not yet shipped**; it
documents the intended shape so implementers of the follow-on crate
have a target contract.

**Wire form.** `type = "sigstore-oidc"`. `value =
"<issuer-url>#<subject>[?<claim>=<value>&...]"`. Two examples:

- Human OIDC identity:
  `https://accounts.google.com#alice@example.com`
- GitHub Actions workload identity, unconstrained:
  `https://token.actions.githubusercontent.com#repo:tegmentum/fortunecookie:ref:refs/heads/main`
- GitHub Actions workload identity, constrained to a specific
  reusable-workflow reference:
  `https://token.actions.githubusercontent.com#repo:tegmentum/fortunecookie:ref:refs/heads/main?job_workflow_ref=tegmentum/fortunecookie/.github/workflows/release.yml%40refs/heads/main`

The query-string form encodes the operator's Stage-1 trust
statement: "trust this OIDC subject, but only when the Fulcio cert
also carries these workload-claim SAN entries." The resolver
enforces bytewise-equal presence for every listed claim; an envelope
whose cert omits any constrained claim fails as
`ResolveError::NotFound`. Query keys sort bytewise ascending in the
canonical form; percent-encoding follows RFC 3986 § 2.

```rust
use std::sync::Arc;
use fc_principal_resolver::{
    PrincipalResolver, ResolvedPrincipal, ResolveError, ResolveMetadata,
};

/// Reference sketch — not shipped in this RFC. See
/// `spec/notes/sigstore-integration.md` §4.2 Option C for design
/// context. The intended crate name is
/// `fc-principal-resolver-sigstore`, following the
/// `fc-principal-resolver-pkcs11` template.
struct SigstoreOidcResolver {
    /// Configured Fulcio-root trust anchors. Chain validation
    /// terminates here; a chain that does not root to one of these
    /// anchors surfaces as `ResolveError::NotFound`.
    fulcio_roots: Vec<X509>,
    /// Optional Rekor log roots. Not consulted at Stage 1; carried
    /// so a Stage-2 verifier component (see the sigstore-integration
    /// note §4.3) can share configuration with the resolver.
    rekor_roots: Vec<X509>,
    /// Allowlist of OIDC issuer URLs the resolver accepts.
    /// Envelopes whose cert names an issuer outside this list fail
    /// as `ResolveError::NotFound`; combined with the per-principal
    /// issuer check this gives a two-layer allowlist (registry-wide
    /// audience + per-signer identity).
    trusted_issuers: Vec<String>,
    /// Access to the envelope's `x5chain` evidence entry for the
    /// signature currently under resolution. The exact plumbing
    /// depends on how the follow-on crate integrates with
    /// `fc_verify::VerifierBuilder`; the sketch treats it as an
    /// abstract callback.
    x5chain_fetch: Arc<dyn Fn() -> Result<Vec<Vec<u8>>, String> + Send + Sync>,
}

impl PrincipalResolver for SigstoreOidcResolver {
    fn scheme(&self) -> &str {
        "sigstore-oidc"
    }

    fn resolve(&self, value: &str) -> Result<ResolvedPrincipal, ResolveError> {
        // 1. Parse `value` as `<issuer>#<subject>[?<claim>=...]`.
        //    TODO(fc-principal-resolver-sigstore): full RFC-3986
        //    fragment/query parsing with percent-decoding.
        let expected = parse_sigstore_oidc_value(value)
            .map_err(|e| ResolveError::MalformedKey(e.to_string()))?;

        // 2. Walk the envelope's x5chain evidence (RFC 9360 label
        //    33) — DER-decode, chain-validate against
        //    `self.fulcio_roots`, extract the end-entity cert.
        //    TODO: pkcs11-x509-style chain validation, honouring
        //    NotBefore / NotAfter and any pinned SCT.
        let chain = (self.x5chain_fetch)()
            .map_err(|e| ResolveError::NetworkError(e))?;
        let leaf = validate_fulcio_chain(&chain, &self.fulcio_roots)
            .map_err(|e| ResolveError::NotFound(e.to_string()))?;

        // 3. Parse the leaf cert's SubjectAlternativeName. Sigstore
        //    encodes the OIDC issuer either as a URI SAN or as an
        //    OtherName under OID 1.3.6.1.4.1.57264.1.* — the
        //    resolver accepts both. Additional workload claims live
        //    under the sigstore OtherName arc; see
        //    https://github.com/sigstore/fulcio/blob/main/docs/oid-info.md
        //    TODO: real DER walker.
        let observed = extract_oidc_identity(&leaf)
            .map_err(|e| ResolveError::MalformedKey(e.to_string()))?;

        // 4. Compare observed identity + workload claims against the
        //    parsed principal. Any divergence — issuer mismatch,
        //    subject mismatch, constrained claim absent — is
        //    `ResolveError::NotFound`. Also enforce the
        //    registry-wide `trusted_issuers` allowlist.
        if !self.trusted_issuers.iter().any(|iss| iss == &observed.issuer) {
            return Err(ResolveError::NotFound(format!(
                "issuer {} is not in the configured allowlist",
                observed.issuer,
            )));
        }
        if !observed.matches(&expected) {
            return Err(ResolveError::NotFound(format!(
                "Fulcio cert identity {observed} does not match principal {expected}",
            )));
        }

        // 5. Return the end-entity SubjectPublicKeyInfo as the
        //    resolved key. Fingerprint SHA-256 over the raw SPKI
        //    bytes so audit paths get a stable id independent of
        //    cert-chain reshuffles. NotBefore/NotAfter mirror the
        //    Fulcio cert's validity window (typically ~10 minutes).
        let (key, spki_bytes) = extract_public_key(&leaf)
            .map_err(|e| ResolveError::MalformedKey(e.to_string()))?;
        let (not_before, not_after) = cert_validity(&leaf);
        Ok(ResolvedPrincipal {
            principal: fc_manifest::Principal {
                scheme: "sigstore-oidc".into(),
                value: value.into(),
            },
            key,
            metadata: ResolveMetadata {
                source_scheme: "sigstore-oidc".into(),
                fingerprint: Some(sha256(&spki_bytes)),
                not_before: Some(not_before),
                not_after: Some(not_after),
                // A future ResolveMetadata revision could carry the
                // walked cert chain for audit — see FC-0022
                // ChainMetadata. Not on the struct today.
            },
        })
    }
}

// registry.register(Arc::new(SigstoreOidcResolver::new(config)))?;
```

The concrete X.509 SAN walker, the sigstore OtherName-arc claim
extractor, and the Rekor Stage-2 pairing are deliberately out of
scope for this RFC; they belong in the follow-on
`fc-principal-resolver-sigstore` crate's own reference material.

**Deployer trust-config.** The wave-24 `fc-cli --trust-config`
`[[principal_resolver]]` schema (see § CLI `[[principal_resolver]]`
did-web transport (wave-25) for the base shape) accepts a
`sigstore-oidc` resolver kind:

```toml
[[principal_resolver]]
scheme = "sigstore-oidc"
type   = "sigstore-oidc"

# One or more PEM- or DER-encoded Fulcio root certificates. Chain
# validation terminates here; envelopes whose x5chain does not root
# to a configured anchor fail closed.
fulcio_roots = ["/etc/fortunecookie/fulcio.public.pem"]

# One or more Rekor log-root public keys. Not consulted at Stage 1;
# carried so the paired Stage-2 verifier component can share
# configuration.
rekor_roots  = ["/etc/fortunecookie/rekor.public.pem"]

# Allowlist of OIDC issuer URLs. Envelopes whose Fulcio cert names
# an issuer outside this list fail as `ResolveError::NotFound`
# (surfaced as fail-closed at Stage 1 per § Conformance).
trusted_issuers = [
    "https://token.actions.githubusercontent.com",
    "https://accounts.google.com",
]
```

The block registers exactly one resolver under the `sigstore-oidc`
scheme; per-signer identity constraints live on the `fc.signer`
principal value (§ Wire form above) rather than in the
resolver-config file. This mirrors the pkcs11 pattern: the resolver
config carries the trust anchors, and the `[[signer]]`
`principal.value` carries the identity to bind.

**Header decode.** A GitHub Actions workflow signing a FortuneCookie
manifest writes the following `fc.signer` protected-header value:

```
Wire bytes (CBOR):
  a2                                       # map(2)
    64                                     # text(4)
      74 79 70 65                          # "type"
    6d                                     # text(13)
      73 69 67 73 74 6f 72 65 2d 6f 69 64 63
                                           # "sigstore-oidc"
    65                                     # text(5)
      76 61 6c 75 65                       # "value"
    78 5f                                  # text(95)
      "https://token.actions.githubusercontent.com"
      "#repo:tegmentum/fortunecookie:ref:refs/heads/main"

Post-resolution (SigstoreOidcResolver walked x5chain, matched cert
SAN against the parsed principal value, returned the leaf SPKI):
  ResolvedPrincipal {
    principal: Principal {
      scheme: "sigstore-oidc",
      value:  "https://token.actions.githubusercontent.com\
               #repo:tegmentum/fortunecookie:ref:refs/heads/main",
    },
    key: PublicKey::EcdsaP256(<end-entity SPKI bytes>),
    metadata: ResolveMetadata {
      source_scheme: "sigstore-oidc",
      fingerprint:   Some(<sha256 of SPKI bytes>),
      not_before:    Some(<Fulcio cert NotBefore>),
      not_after:     Some(<Fulcio cert NotAfter>),
    },
  }
```

Stage 1 admission passes iff (a) the chain validates, (b) the
observed OIDC issuer is on the resolver's `trusted_issuers`
allowlist, and (c) the observed identity matches the principal
value bytewise. Rekor inclusion-proof verification and the
`fc.issued-at` / cert-validity cross-check remain Stage 2 concerns
per the sigstore-integration note §4.3.

### Wiring into fc-verify

The registry is threaded into the verifier at construction time, in
the same style FC-0015 threads a `BrokerRegistry`:

```rust
let verifier = Verifier::builder()
    .now(now)
    .with_principal_resolver_registry(Arc::new(registry))
    .build()?;
```

The resolver participates as a **secondary trust path**. The
existing `trusted_signer_key` primary path — a direct
`(scheme, value) → key` mapping loaded from the operator's
trust-store — is unchanged: verification consults the trusted-key
table first, and the resolver runs **only** for principals whose
`(scheme, value)` pair is not in that table. This preserves the
wave-1 behaviour that an operator's static trust configuration
always wins over any dynamic resolution, and it keeps the resolver
path off the hot path for the common case where the signer is
already known.

### TOML trust-store schema (post-wave-23)

The wave-22 `fc-trust-store` accepts arbitrary scheme strings on
the `principal.type` field. The four wave-1 kebab spellings
(`did-web`, `did-key`, `spiffe`, `opaque`) load as their colon-form
counterparts (`did:web`, `did:key`, `spiffe`, `opaque`) so existing
trust-store files stay valid; new entries SHOULD use the colon form
for consistency with the wire spelling.

Wave 23 introduces the `key_ref = { type, value }` sub-table for
resolver-backed trust — pointing at a `Pkcs11Resolver` (FC-0022) or
any other registered resolver instead of an inline hex key. Mixing
`key` and `key_ref` on the same row is a load-time error; wave 23
also marks the inline `key` field `#[deprecated]` and emits a
one-shot stderr diagnostic when a load includes any inline-key row.

```toml
# Inline-key entry — deprecated per wave 23.
[[signer]]
principal = { type = "did:web", value = "auth.example.com" }
key       = "<hex>"

# Arbitrary scheme string, inline key.
[[signer]]
principal = { type = "corp:employee-id", value = "e-12345" }
key       = "<hex>"

# Resolver-backed entry — the wave-23 migration target. The
# resolver named by `key_ref.type` (here, `Pkcs11Resolver`) supplies
# the key bytes at verify time from the token identified by
# `key_ref.value`.
[[signer]]
principal = { type = "did:web", value = "hsm.example.com" }
key_ref   = { type = "pkcs11", value = "pkcs11:object=hsm-signer-1" }
```

Any scheme string that survives TOML text encoding is accepted;
the trust-store does not enforce membership in the four defaults.
This is what makes third-party schemes usable end-to-end: the
resolver registers the scheme at start-up, the trust-store carries
static entries for it, and `Verifier` routes to the resolver only
for `(scheme, value)` pairs the trust-store does not pin.

### CLI `[[principal_resolver]]` did-web transport (wave-25)

The wave-24 `fc-cli --trust-config` schema accepts
`[[principal_resolver]]` blocks that register a resolver for a given
scheme; each block declares a `scheme` (the
`PrincipalResolver::scheme` key the registry dispatches on) and a
`type` (the resolver kind). The `did-web` kind takes a nested
`transport = { type = "…", … }` sub-table naming the transport the
resolver uses to fetch DID documents:

```toml
[[principal_resolver]]
scheme = "did:web"
type = "did-web"
transport = { type = "blocking-https", user_agent = "fc/0.1", timeout_ms = 5000 }
```

The transport `type` keyword is deliberately **library-agnostic**.
The wave-25 fc-cli ships a `ureq`-backed implementation under the
hood — a small blocking HTTPS client that keeps the CLI free of the
`tokio + hyper + rustls-native-certs` surface a `reqwest` dependency
would drag in — but the TOML keyword names the *shape* (a blocking
HTTPS transport) rather than the *library*. A future backend swap
(e.g. to a differently-tuned blocking client) does not force
operators to re-edit their trust-config files.

Transport-configuration fields:

- `user_agent` — sent as the `User-Agent` HTTP header on every
  fetch. Operators SHOULD set a value that identifies their
  deployment for audit logs on the DID-document server.
- `timeout_ms` — per-request timeout in milliseconds, applied
  uniformly to connect and response phases. A request exceeding
  the timeout surfaces to `DidWebResolver` as a `NetworkError` and
  fails closed.

A wave-24-shape spelling of `transport = { type = "reqwest", … }`
is no longer accepted. Wave 24 landed the `reqwest` spelling as a
parse-only shape (the closure returned "reqwest transport not yet
wired" at resolve time), and wave 25 renamed the TOML keyword to
`blocking-https` **before any operator had a chance to depend on
the older spelling**. No backward-compatibility alias is kept; the
migration is pinned by the `fc-cli` unit test
`did_web_with_reqwest_transport_no_longer_parses`, which fails
loudly if the `reqwest` keyword ever comes back.

## Trust configuration

The wave-22 `fc-trust-store` accepts arbitrary scheme strings on
the `principal.type` field of each `[[signer]]` row. Concrete
shape and worked examples live in § Concrete examples § TOML
trust-store schema; the two invariants pinned here are:

- **Per-scheme selector.** Every `[[signer]]` row carries an
  explicit `principal.type` field naming the scheme. The
  trust-store does not enforce membership in the four defaults;
  arbitrary scheme strings are accepted so that third-party
  resolvers stay usable end-to-end.
- **Resolver-backed rows.** A row MAY replace the inline `key`
  field with `key_ref = { type = "<scheme>", value = "<uri>" }`
  pointing at a registered resolver. Wave 23 shipped this shape;
  wave 24 threads it through the CLI `--trust-config` schema and
  the runtime start-up seam.

The wave-1 inline-key shape (`key = "<hex>"`) continues to load for
the duration of the FC-0022 deprecation window; a load that mixes
`key` and `key_ref` on the same row is a load-time error.

## Interaction with FC-0006 § Signer identification

FC-0006 § Signer identification remains normative for **how**
signatures reference principals (the `fc.signer` protected-header
field, the wire spelling, and the two-stage verification pipeline).
FC-0021 refines FC-0006 by describing **how** the runtime resolves a
signer principal to a verification key — which is the step FC-0006
§ Signer identification calls out as "resolved by the verifier"
without pinning the shape.

No FC-0006 rewrite is required. A cross-reference from FC-0006 §
Wire spelling of DID method case names pointing at FC-0021 §
Extension model is sufficient: the wire spelling of the four default
schemes remains normative in FC-0006; the ability to extend beyond
those four is normative in FC-0021.

## Interaction with FC-0015 (Broker registry)

The registry pattern is identical:

| Axis                 | FC-0015 broker registry         | FC-0021 principal-scheme registry     |
| -------------------- | ------------------------------- | ------------------------------------- |
| Key                  | canonical `InterfaceId`         | scheme string                         |
| Value                | `Arc<dyn Broker>`               | `Arc<dyn PrincipalResolver>`          |
| Threading            | `Arc<BrokerRegistry>`           | `Arc<PrincipalResolverRegistry>`      |
| Duplicate handling   | `DuplicateInterface` fail-fast  | `DuplicateScheme` fail-fast           |
| Missing handling     | `UnknownInterface { requested, known }` | `UnknownScheme { requested, known }` |
| Ordering             | sorted `known_interfaces`       | sorted `known_schemes`                |

The two registries are **independent**. An embedder can extend
brokers without extending principals and vice versa, and neither
registry has visibility into the other. Runtime plumbing threads
each `Arc<...>` through independently — nothing about FC-0021 asks a
broker to know about resolvers or vice versa.

The intent behind mirroring FC-0015 is that reviewers who have
already internalised the broker-registry contract read the
principal-scheme contract as a straight re-application: the mental
model, the failure classes, and the diagnostics all transfer.

## Migration plan (informative)

FC-0021 is deliberately split across four implementation waves so
each wave lands as an independently reviewable change.

### Wave 21 — collapse the enum *(complete)*

`fc_manifest::Principal` moves from `enum` to `struct { scheme,
value }`. The four wave-1 constructors ship as inherent methods on
the struct. Every workspace pattern-match against
`Principal::DidWeb`, `Principal::DidKey`, `Principal::Spiffe`, or
`Principal::Opaque` becomes a string comparison against
`principal.scheme.as_str()`.

Wave 21 is a **purely mechanical Rust refactor**:

- No test bytes change. Wire encoding for the four default schemes
  is unchanged, so every `cddl_smoke` and `bytes_hex` snapshot
  still round-trips byte-identical.
- No example transcript changes. `examples/multi-signer-cookie` and
  friends still produce the same wire bytes.
- Public API break confined to `fc_manifest::Principal`. Downstream
  callers change `Principal::DidWeb(v)` to `Principal::did_web(v)`
  or construct the struct field-wise.

### Wave 22 — resolver trait and default registry *(complete, commit `7ab7ce7`)*

`PrincipalResolver` and `PrincipalResolverRegistry` ship in the new
`fc_principal_resolver` crate; the two default resolvers
(`DidWebResolver`, `DidKeyResolver`) ship alongside. `Verifier` is
threaded an
`Arc<PrincipalResolverRegistry>` via
`VerifierBuilder::with_principal_resolver_registry`, in the same
way FC-0015 threads an `Arc<BrokerRegistry>`. See § Concrete
examples for the wire-up.

Wave 22 nails down `ResolvedPrincipal`: it carries the resolved
`Principal`, the verification key, and a `ResolveMetadata` record
that captures the source scheme plus optional trust metadata
(fetch time, TTL, cert chain, etc.). `DidWebResolver` takes an
injectable HTTPS transport so the resolver is hermetic under test
and honours the runtime's outbound-HTTPS policy in production.

### Wave 23 — pkcs11 resolver, chain-metadata vocabulary, inline-key deprecation *(complete, commit `250d457`)*

The `fc-principal-resolver-pkcs11` crate ships an
`fc-principal-resolver-pkcs11` resolver that implements
`PrincipalResolver` for the `"pkcs11"` scheme. Following
`DidWebResolver`'s pattern, it takes an injected `CertFetcher`
callback so embedders plug in `pkcs11-bridge`, `pkcs11-wasm-host`,
or a native `cryptoki` binding without dragging their transport
dependency into `fc`. Chain validation runs through `pkcs11-x509`
against operator-configured trust anchors and an optional
revocation set; the resolver extracts the leaf SPKI as
`fc_signature::PublicKey` and surfaces validation failure as
`ResolveError::MalformedKey`.

Wave 23 extends `ResolveMetadata` with an optional
`chain: Option<ChainMetadata>` field carrying the RFC 4514 leaf
subject/issuer, the SHA-256 root fingerprint, and the chain
length. `fc_signature` exports five new evidence-kind constants
(`EVIDENCE_CERT_CHAIN_VERIFIED`, `EVIDENCE_CERT_CHAIN_LEAF_SUBJECT`,
`EVIDENCE_CERT_CHAIN_LEAF_ISSUER`,
`EVIDENCE_CERT_CHAIN_ROOT_FINGERPRINT`,
`EVIDENCE_CERT_CHAIN_LENGTH`) that chain-validating resolvers
populate; FC-0022 pins their semantics and FC-0006's registered
evidence labels section carries the cross-reference.

`fc-trust-store` gains a `key_ref = { type, value }` shape that
points at a resolver-backed entry instead of an inline hex key.
The `type` field carries the scheme string (`"pkcs11"` for the
FC-0022 resolver), and `value` carries the scheme-specific URI or
identifier the resolver dispatches on.
Inline-key entries (`RawSigner::key`) are marked `#[deprecated]`
and load with a single-shot stderr diagnostic citing FC-0022; the
loader continues to accept them for the duration of the deprecation
window. Mixing `key` and `key_ref` on the same entry is a load-time
error.

### Wave 24 — CLI trust-config schema, start-up seam, `get-evidence` population *(complete, commit `45d1b2a`)*

Wave 24 finishes the operator-facing story that wave 23 stopped
short of:

- **`fc-cli --trust-config` schema.** `fc-cli` accepts the wave-23
  TOML shape end-to-end, including `key_ref` entries and the
  arbitrary-scheme `type` field. `fc-cli` validates the schema at
  parse time, wires the trust-store entries through the
  `PrincipalResolverRegistry`, and surfaces `RegistryError::UnknownScheme`
  as a fail-closed CLI diagnostic when a trust-config file names a
  scheme no resolver in the registry owns.
- **Start-up seam.** `fc-runtime-wasmtime` threads an
  `Arc<PrincipalResolverRegistry>` through its start-up path so
  guests observe the wired-up scheme set consistently across the
  CLI, embedder, and test harness entry points.
- **`get-evidence` population.** The runtime writes the five
  `cert-chain-*` evidence entries into the FC-0004 `get-evidence`
  surface whenever a chain-validating resolver returns
  `Ok(ResolvedPrincipal)` with `ResolveMetadata::chain =
  Some(_)`. This closes the loop between wave 23's
  chain-metadata surface and the FC-0006 evidence pipeline that
  guests inspect through the standard Host call.

Wave 24 is the final wave in the FC-0021 arc — after it lands,
operators can register non-default schemes and observe chain-of-trust
evidence without recompiling any FortuneCookie crate.

## Trade-offs

Wave-1 code enjoyed compile-time exhaustiveness on `Principal`. A
programmer who added a new enum variant got a compiler error at every
`match` site that had not yet handled it. FC-0021 gives that up: a
new scheme registered at runtime is a string, and no compiler pass
notices whether every dispatcher handles it.

The mitigations, in order of strength:

- **Registry-mediated dispatch.** Runtime code SHOULD dispatch
  through `PrincipalResolverRegistry::get_or_error`, which turns an
  unregistered scheme into an `UnknownScheme` diagnostic rather than
  a silent misroute. Ad-hoc `match principal.scheme.as_str()`
  ladders in downstream code are discouraged; they are the pattern
  most likely to silently accept a new scheme without handling it.
- **Start-up assertion.** Embedders SHOULD assert at start-up that
  every scheme their trust policy names is present in
  `registry.known_schemes()`. This catches typos in trust-store
  entries at process-launch rather than at first-verify.
- **Conformance test.** A conforming runtime SHALL surface an
  `UnknownScheme` diagnostic and refuse verification when an
  envelope names a scheme the registry does not know. See
  § Conformance.

The trade is intentional: an open extension surface is the wave-11
BrokerRegistry lesson applied to identity, and the maintainability
gain (no RFC amendment per new vocabulary) is judged worth the loss
of one compiler check.

## Security considerations

- **Scheme comparison is stringly typed.** A typo in a resolver
  registration silently misses at lookup time. Mitigation:
  `PrincipalResolverRegistry::register` returns `DuplicateScheme`
  and `get_or_error` returns `UnknownScheme` — both structured —
  and the § Trade-offs section requires embedders to assert at
  start-up that every expected scheme is registered.
- **A malicious embedder could register an attacker-controlled
  resolver for `did:web`.** This is not a new attack surface. An
  embedder that runs untrusted code is compromised by definition
  per FC-0006 § Threat model. FC-0021 does not change the trust
  boundary; it only relocates the extension point from an enum
  amendment to a registry insert.
- **A future scheme MAY require network I/O to resolve.** `did:web`
  already does, so this is not a novel concern. Runtimes SHOULD
  document the network policy per scheme — which resolvers make
  outbound HTTPS calls, what timeouts they use, and whether they
  cache — so operators can reason about the network surface of the
  verify path without reading source.
- **Fail-closed on unknown schemes.** A runtime that encounters a
  scheme it does not resolve SHALL refuse to verify. Silently
  admitting a principal the registry does not understand would
  invert the entire trust posture; § Conformance makes the
  fail-closed rule normative.
- **Registration remains inside the TCB.** Like FC-0015, the
  registry is populated by runtime start-up code, which is inside
  the TCB per FC-0006 § Threat model. Guest code SHALL NOT reach
  the `register` operation.

## Conformance

A conforming runtime:

- **SHALL** support the two default schemes (`did:web`, `did:key`)
  with the semantics documented in § Default schemes shipped by
  fc-verify. A runtime MAY implement either by delegating to a
  resolver registered at start-up, or by compiling it in, at its
  option.
- **MAY** support additional schemes via the registry, including
  the reserved names `spiffe`, `opaque`, and `sigstore-oidc` (see
  § Reserved scheme names). Registered schemes MUST NOT collide
  with the two default spellings above.
- **SHALL** surface an `UnknownScheme` diagnostic and refuse
  verification when it receives an envelope naming a scheme for
  which no resolver is registered. Fail-closed: a runtime SHALL
  NOT treat an unknown scheme as an `opaque` alias.
- **SHALL** reject a second registration under the same canonical
  scheme with a `DuplicateScheme` diagnostic and leave the
  incumbent registration in place. Silent shadowing is a
  supply-chain hazard; see § Security considerations.
- **SHALL** compare scheme identity bytewise. Case folding and
  Unicode normalisation are out of scope for the wave-22 registry
  (see § Open questions § Scheme normalisation for the resolved
  rationale).

A conforming implementation MAY provide additional operations —
`unregister`, `replace`, `iter` — provided they preserve the
guarantees above. FC-0021 intentionally leaves the minimal
contract minimal, matching FC-0015's precedent.

## Open questions

- **JSON schema surface.** *Resolved:* FC-0019 v0.2 replaces the
  four-enum `issuer.kind` field with an RFC-3986-shaped pattern
  (`^[a-z][a-z0-9+.-]*(?::[a-z0-9+.-]*)?$`) so the JSON path accepts
  the same set of scheme strings the wave-24 TOML `--trust-config`
  surface does. The four FC-0006 defaults still validate verbatim;
  third-party schemes (`did:web`, `corp:employee-id`, `pkcs11`) now
  validate on the JSON side too. The runtime's
  `PrincipalResolverRegistry` remains the fail-closed authority on
  which schemes are actually admitted — an unknown scheme surfaces
  as `RegistryError::UnknownScheme` (Framing) per § Conformance.
- **Reserved scheme prefixes.** Should FortuneCookie reserve a
  prefix (`fc.:` or `fortunecookie:`) for future first-party
  extensions, so a third-party scheme registration does not
  accidentally collide with a later FC-standardised scheme? A
  reserved prefix is cheap and pre-empts a class of collision;
  deferred pending community feedback on the extension model.
- **Resolver composition.** Should the registry support a "chain"
  operator that consults resolvers in order until one succeeds?
  Analogous to FC-0015's composite-broker open question. Not
  needed for the four defaults; deferred.

*Resolved in v0.2:* scheme normalisation — the registry compares
scheme strings bytewise (no case folding, no Unicode normalisation,
no whitespace stripping); see § Conformance for the SHALL clause.

## References

- FC-0006 — Signature and Evidence Model (Signer identification;
  wire spelling of DID method case names).
- FC-0014 — WIT → Canonical CBOR Mapping (variant/text-string
  encoding rules).
- FC-0015 — Broker Registry (registry pattern precedent).
- FC-0019 — CLI JSON Schemas (JSON schema surface for
  `fc issue` / `fc delegate`).
- W3C DID Core — the specification the four default `did:*`
  schemes conform to.
- RFC 3986 § 3.1 — URI scheme registration and syntactic
  guidelines that inform the shape of third-party scheme strings.
