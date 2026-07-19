//! Principal-resolver test-fixture helpers.
//!
//! This module is the fixture-side companion to
//! [`fc_principal_resolver`]. Downstream crates that need a
//! resolver-shaped seam under test — `fc-verify`, `fc-runtime-wasmtime`,
//! `fc-cli`, any bespoke integration harness — should reach for the
//! helpers here instead of re-implementing "build a fake resolver that
//! returns canned responses" scaffolding per test module.
//!
//! ## What lives here
//!
//! * [`MockPrincipalResolver`] — a [`PrincipalResolver`] implementation
//!   whose behaviour is described entirely by a map of canned responses
//!   per `value`, plus an optional default response for unmatched
//!   values. Every call is infallible from the mock's perspective — it
//!   returns whatever the caller pre-declared. If no per-value response
//!   matches and no default was registered, the mock returns
//!   [`ResolveError::NotFound`] with a canned message so callers can
//!   still distinguish "you forgot to program the mock" from "the code
//!   under test asked for a scheme it should not have asked for".
//!
//! * [`PrincipalResolverRegistryBuilder`] — a fluent builder that owns
//!   its own scheme uniqueness enforcement, so tests that assemble a
//!   registry out of mocks and real resolvers in one shot do not have
//!   to chain `.register(...).expect(...)` calls. `build()` panics on
//!   duplicate schemes — the builder is a *test* convenience, and a
//!   duplicate scheme in a test setup is a programmer error, not a
//!   runtime condition to recover from.
//!
//! * [`fixture_did_web_principal`] / [`fixture_did_key_principal`] /
//!   [`fixture_pkcs11_principal`] — canned [`Principal`] values that
//!   downstream tests can drop into a manifest or signature entry
//!   without hard-coding scheme+value pairs themselves. The `did:key`
//!   fixture uses a specific 32-byte Ed25519 multibase; the `pkcs11`
//!   fixture uses the wave-N FC-0022 attribute-string form (`object=…;
//!   slot-id=…`) so it round-trips cleanly through the eventual
//!   PKCS#11-backed resolver.
//!
//! * [`fixture_ed25519_resolved_principal`] — a fully-formed
//!   [`ResolvedPrincipal`] backed by a deterministic Ed25519 key
//!   (`[0xE1; 32]`) and populated metadata. Callers can hand this to a
//!   `respond_ok(...)` call on [`MockPrincipalResolver`] without having
//!   to construct a `ResolvedPrincipal` themselves.
//!
//! * [`fixture_chain_metadata`] — a canned [`ChainMetadata`] with
//!   `verified = true`, RFC 4514 subject/issuer text, a fixed 32-byte
//!   root fingerprint, and `chain_length = 3` (leaf → intermediate →
//!   root). Downstream tests that want to assert a resolver populated
//!   a chain summary get a stable reference value without dragging in a
//!   real X.509 stack.
//!
//! ## Determinism
//!
//! Every fixture in this module is byte-deterministic: two callers who
//! build structurally-identical fixtures produce byte-identical
//! `ResolvedPrincipal` / `ChainMetadata` / `Principal` values.
//!
//! ## Non-goals
//!
//! * The mock does not simulate network delay, retry behaviour, or
//!   partial failures. A resolver seam under test is a request/response
//!   pair — anything richer belongs in a bespoke fake.
//! * The pkcs11 principal is a *shape* fixture — no real HSM is
//!   consulted. FC-0022's PKCS#11-backed resolver ships in a follow-on
//!   crate and is out of scope here.

use std::collections::HashMap;
use std::sync::Arc;

use fc_manifest::Principal;
use fc_principal_resolver::{
    ChainMetadata, PrincipalResolver, PrincipalResolverRegistry, ResolveError,
    ResolveMetadata, ResolvedPrincipal,
};
use fc_signature::PublicKey;

// ---------------------------------------------------------------------------
// MockPrincipalResolver
// ---------------------------------------------------------------------------

/// A [`PrincipalResolver`] whose behaviour is entirely table-driven.
///
/// The mock stores a `scheme` (used verbatim as its
/// [`PrincipalResolver::scheme`] return value) plus a
/// `HashMap<value, Result<ResolvedPrincipal, ResolveError>>` of canned
/// responses. On [`resolve`](PrincipalResolver::resolve):
///
/// * if a per-`value` response is registered, the mock returns a clone
///   of it verbatim;
/// * else, if a default error was registered via
///   [`respond_default_error`](Self::respond_default_error), the mock
///   returns a clone of it;
/// * else, the mock returns [`ResolveError::NotFound`] with a message
///   naming the unmatched value.
///
/// # When to use this
///
/// Any test that wants a resolver seam to drive from the outside — for
/// example a `fc-verify` regression suite that pins how the verifier
/// behaves when a resolver returns `NetworkError` vs `MalformedKey`.
///
/// # When NOT to use this
///
/// Tests that exercise the real `did:web` / `did:key` decoding paths.
/// Reach for the concrete [`fc_principal_resolver::DidWebResolver`] /
/// [`fc_principal_resolver::DidKeyResolver`] there — the mock is a
/// canned response table, not a decoder.
///
/// # Examples
///
/// ```
/// use fc_principal_resolver::{PrincipalResolver, ResolveError};
/// use fc_testing::{
///     fixture_ed25519_resolved_principal, MockPrincipalResolver,
/// };
///
/// let mock = MockPrincipalResolver::new("did:web")
///     .respond_ok("auth.example.com", fixture_ed25519_resolved_principal())
///     .respond_error(
///         "gone.example.com",
///         ResolveError::NotFound("gone".into()),
///     );
/// assert_eq!(mock.scheme(), "did:web");
/// assert!(mock.resolve("auth.example.com").is_ok());
/// assert!(matches!(
///     mock.resolve("gone.example.com").unwrap_err(),
///     ResolveError::NotFound(_),
/// ));
/// ```
#[derive(Debug)]
pub struct MockPrincipalResolver {
    /// The scheme this mock advertises via
    /// [`PrincipalResolver::scheme`]. Set at construction time and
    /// never mutated after — matching the `stable for the lifetime of
    /// the resolver` contract the trait declares.
    pub scheme: String,
    /// Canned per-`value` responses. Key is the `value` half of a
    /// [`Principal`]; the mock returns a clone of the corresponding
    /// `Result` on a matching [`PrincipalResolver::resolve`] call.
    pub responses: HashMap<String, Result<ResolvedPrincipal, ResolveError>>,
    /// Optional default error returned when no per-`value` entry
    /// matches. Left `None` by default; callers who want an explicit
    /// "unknown value" behaviour set this via
    /// [`respond_default_error`](Self::respond_default_error).
    ///
    /// When both this field and a per-`value` entry match, the
    /// per-`value` entry wins — the default is a *fallback*, not a
    /// pre-empting override.
    pub default_error: Option<ResolveError>,
}

impl MockPrincipalResolver {
    /// Construct an empty mock that advertises `scheme` on the
    /// [`PrincipalResolver::scheme`] channel.
    ///
    /// A mock with no responses registered returns
    /// [`ResolveError::NotFound`] on every call — the least-surprising
    /// default so tests that accidentally forget to program the mock
    /// still get a structured error rather than a panic.
    pub fn new(scheme: impl Into<String>) -> Self {
        Self {
            scheme: scheme.into(),
            responses: HashMap::new(),
            default_error: None,
        }
    }

    /// Register a canned successful response for `value`.
    ///
    /// A subsequent [`PrincipalResolver::resolve`] call with the same
    /// value clones the stored `resolved` and returns it verbatim.
    /// Overwrites any previously-registered response for the same
    /// value.
    pub fn respond_ok(
        mut self,
        value: impl Into<String>,
        resolved: ResolvedPrincipal,
    ) -> Self {
        self.responses.insert(value.into(), Ok(resolved));
        self
    }

    /// Register a canned error response for `value`.
    ///
    /// A subsequent [`PrincipalResolver::resolve`] call with the same
    /// value clones the stored `err` and returns it verbatim.
    /// Overwrites any previously-registered response for the same
    /// value.
    pub fn respond_error(
        mut self,
        value: impl Into<String>,
        err: ResolveError,
    ) -> Self {
        self.responses.insert(value.into(), Err(err));
        self
    }

    /// Register a default error returned on
    /// [`PrincipalResolver::resolve`] for any value that has no
    /// per-value entry.
    ///
    /// The default is a fallback: a matching per-value response wins.
    /// Overwrites any previously-registered default.
    pub fn respond_default_error(mut self, err: ResolveError) -> Self {
        self.default_error = Some(err);
        self
    }
}

impl PrincipalResolver for MockPrincipalResolver {
    fn scheme(&self) -> &str {
        &self.scheme
    }

    fn resolve(&self, value: &str) -> Result<ResolvedPrincipal, ResolveError> {
        if let Some(response) = self.responses.get(value) {
            return clone_result(response);
        }
        if let Some(default) = &self.default_error {
            return Err(clone_resolve_error(default));
        }
        Err(ResolveError::NotFound(format!(
            "MockPrincipalResolver({}): no response registered for value {value:?}",
            self.scheme,
        )))
    }
}

/// Deep-clone a [`ResolveError`].
///
/// [`fc_principal_resolver::ResolveError`] does not derive [`Clone`] —
/// its `thiserror` derive draws only [`Debug`] and [`std::error::Error`]
/// — so the fixture-side clone has to be inlined here. Every variant is
/// a plain [`String`] payload, so the reconstruction is exhaustive by
/// construction and any future variant added upstream will break this
/// match at compile time.
fn clone_resolve_error(err: &ResolveError) -> ResolveError {
    match err {
        ResolveError::NotFound(msg) => ResolveError::NotFound(msg.clone()),
        ResolveError::NetworkError(msg) => ResolveError::NetworkError(msg.clone()),
        ResolveError::MalformedKey(msg) => ResolveError::MalformedKey(msg.clone()),
        ResolveError::UnsupportedScheme(msg) => {
            ResolveError::UnsupportedScheme(msg.clone())
        }
    }
}

/// Deep-clone a canned response, in the shape the mock's [`resolve`]
/// implementation hands back.
fn clone_result(
    response: &Result<ResolvedPrincipal, ResolveError>,
) -> Result<ResolvedPrincipal, ResolveError> {
    match response {
        Ok(resolved) => Ok(resolved.clone()),
        Err(err) => Err(clone_resolve_error(err)),
    }
}

// ---------------------------------------------------------------------------
// PrincipalResolverRegistryBuilder
// ---------------------------------------------------------------------------

/// Fluent builder for a populated [`PrincipalResolverRegistry`].
///
/// The builder accepts both mock resolvers (via [`Self::mock`]) and real
/// resolvers (via the generic [`Self::real`]) in any order, tracks
/// scheme uniqueness itself, and produces an [`Arc<PrincipalResolverRegistry>`]
/// ready to hand to a [`fc_verify::VerifierBuilder`] or any other
/// consumer that takes a registry by shared reference.
///
/// # Duplicate scheme handling
///
/// [`Self::build`] panics on the first duplicate scheme. The panic
/// message names the offending scheme so the test log points straight
/// at the misassembly. Test convenience is the whole reason this
/// builder exists — a duplicate scheme in a test setup is a programmer
/// error, and returning a `Result` would just push a
/// `.expect("no duplicates")` on every call site.
///
/// # Examples
///
/// ```
/// use fc_principal_resolver::{DidKeyResolver, PrincipalResolver};
/// use fc_testing::{
///     fixture_ed25519_resolved_principal, MockPrincipalResolver,
///     PrincipalResolverRegistryBuilder,
/// };
///
/// let registry = PrincipalResolverRegistryBuilder::new()
///     .mock(
///         MockPrincipalResolver::new("did:web").respond_ok(
///             "auth.example.com",
///             fixture_ed25519_resolved_principal(),
///         ),
///     )
///     .real(DidKeyResolver::new())
///     .build();
/// assert!(registry.get("did:web").is_some());
/// assert!(registry.get("did:key").is_some());
/// ```
pub struct PrincipalResolverRegistryBuilder {
    resolvers: Vec<Arc<dyn PrincipalResolver>>,
}

impl PrincipalResolverRegistryBuilder {
    /// Construct an empty builder.
    pub fn new() -> Self {
        Self {
            resolvers: Vec::new(),
        }
    }

    /// Enqueue a [`MockPrincipalResolver`] under its declared scheme.
    ///
    /// Duplicate scheme detection happens in [`Self::build`], not
    /// here — the builder accepts every enqueue call so tests can
    /// assemble the resolver list in one chained expression without
    /// interleaved `?` handling.
    pub fn mock(mut self, resolver: MockPrincipalResolver) -> Self {
        self.resolvers.push(Arc::new(resolver));
        self
    }

    /// Enqueue a real (non-mock) [`PrincipalResolver`] implementation.
    ///
    /// The `'static` bound mirrors [`fc_broker_registry::Broker`]'s
    /// bound on registered brokers: the registry stores an
    /// [`Arc<dyn PrincipalResolver>`] and cannot thread a lifetime
    /// through every call site. Concrete resolvers all satisfy this
    /// bound today ([`fc_principal_resolver::DidKeyResolver`],
    /// [`fc_principal_resolver::SpiffeResolver`],
    /// [`fc_principal_resolver::OpaqueResolver`], and
    /// [`fc_principal_resolver::DidWebResolver`] whose closure carries
    /// no non-`'static` captures under any normal deployment shape).
    ///
    /// [`fc_broker_registry::Broker`]: https://docs.rs/fc-broker-registry
    pub fn real<R>(mut self, resolver: R) -> Self
    where
        R: PrincipalResolver + 'static,
    {
        self.resolvers.push(Arc::new(resolver));
        self
    }

    /// Finalise the builder and materialise a shared
    /// [`PrincipalResolverRegistry`].
    ///
    /// # Panics
    ///
    /// Panics if two enqueued resolvers claim the same scheme. The
    /// panic message names the offending scheme so the test log points
    /// straight at the misassembly.
    pub fn build(self) -> Arc<PrincipalResolverRegistry> {
        let mut registry = PrincipalResolverRegistry::new();
        for resolver in self.resolvers {
            let scheme = resolver.scheme().to_string();
            registry.register(resolver).unwrap_or_else(|err| {
                panic!(
                    "PrincipalResolverRegistryBuilder::build: duplicate resolver \
                     registration for scheme {scheme:?}: {err}",
                );
            });
        }
        Arc::new(registry)
    }
}

impl Default for PrincipalResolverRegistryBuilder {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Fixture principals & resolved data
// ---------------------------------------------------------------------------

/// The deterministic 32-byte Ed25519 public key backing
/// [`fixture_ed25519_resolved_principal`]. Every byte is `0xE1` — a
/// visibly-non-zero sentinel that stays clearly distinguishable from
/// the all-zeros key `fc-principal-resolver`'s own tests use.
const FIXTURE_ED25519_KEY: [u8; 32] = [0xE1; 32];

/// The 32-byte root-certificate fingerprint carried on
/// [`fixture_chain_metadata`]. Every byte is `0xC0` — chosen to be
/// visibly-recognisable in a test log so a chain-metadata assertion
/// failure points straight at the fixture.
const FIXTURE_ROOT_FINGERPRINT: [u8; 32] = [0xC0; 32];

/// The chain length carried on [`fixture_chain_metadata`]. `3`
/// corresponds to a leaf → intermediate → root chain — the canonical
/// PKCS#11 shape wave-N FC-0022 targets.
const FIXTURE_CHAIN_LENGTH: u32 = 3;

/// Canonical `did:web` principal fixture: `did:web:auth.example.com`.
///
/// Kept as a function (rather than a `const`) so callers who want to
/// mutate the returned value get a fresh owned copy on each call —
/// [`Principal`] is `Clone` but not `Copy`, and the doc-comment
/// discipline for test fixtures across this crate is "one function per
/// canonical value".
pub fn fixture_did_web_principal() -> Principal {
    Principal::did_web("auth.example.com")
}

/// Canonical `did:key` principal fixture with a real multibase-encoded
/// Ed25519 value.
///
/// The literal below is one of the fixed multibase-encoded Ed25519
/// public keys `fc-principal-resolver` regression suites use across
/// the workspace. Passing this value to
/// [`fc_principal_resolver::DidKeyResolver::resolve`] returns a
/// well-formed [`ResolvedPrincipal`] — the same key most downstream
/// tests already assume — so this fixture doubles as an
/// integration-shaped input for the real resolver.
pub fn fixture_did_key_principal() -> Principal {
    Principal::did_key("z6Mkf5rGMoatrSj1f4CyvuHBeXJELe9RPdzo2PKGNCKVtZxP")
}

/// Canonical `pkcs11` principal fixture: the wave-N FC-0022 shape
/// (`object=trust-anchor-1;slot-id=0`).
///
/// The scheme is set literally to `"pkcs11"` — mirroring the FC-0022
/// registration — and the value uses the `key=value;key=value`
/// attribute-string form that PKCS#11-backed resolvers parse. The
/// `Principal` type carries no scheme validation, so this fixture is
/// safe to construct even before an FC-0022 resolver crate is wired in.
pub fn fixture_pkcs11_principal() -> Principal {
    Principal {
        scheme: "pkcs11".to_string(),
        value: "object=trust-anchor-1;slot-id=0".to_string(),
    }
}

/// A fully-formed [`ResolvedPrincipal`] backed by a deterministic
/// Ed25519 key and populated [`ResolveMetadata`].
///
/// The principal is [`fixture_did_web_principal`] (`did:web`,
/// `auth.example.com`). The key is [`PublicKey::Ed25519`] over
/// [`FIXTURE_ED25519_KEY`] (32 bytes of `0xE1`). The metadata carries a
/// SHA-256 fingerprint of the key bytes, `not_before` = `1_700_000_000`
/// and `not_after` = `1_800_000_000` (both stable seconds-of-epoch
/// values), and [`fixture_chain_metadata`] under `chain`.
///
/// Downstream tests that want a canned "resolver returned a valid
/// principal" response should hand this to
/// [`MockPrincipalResolver::respond_ok`].
pub fn fixture_ed25519_resolved_principal() -> ResolvedPrincipal {
    ResolvedPrincipal {
        principal: fixture_did_web_principal(),
        key: PublicKey::Ed25519(FIXTURE_ED25519_KEY),
        metadata: ResolveMetadata {
            source_scheme: "did:web".to_string(),
            fingerprint: Some(sha256(&FIXTURE_ED25519_KEY)),
            not_before: Some(1_700_000_000),
            not_after: Some(1_800_000_000),
            chain: Some(fixture_chain_metadata()),
        },
    }
}

/// A canned [`ChainMetadata`] value with `verified = true`, a leaf
/// subject/issuer text pair, a fixed 32-byte root fingerprint, and
/// `chain_length = 3` (leaf → intermediate → root).
///
/// The RFC 4514 text below matches the shape FC-0022 exemplifies for
/// PKCS#11-backed resolvers — the specific values are visibly-canonical
/// so downstream tests can assert on them by exact equality.
pub fn fixture_chain_metadata() -> ChainMetadata {
    ChainMetadata {
        verified: true,
        leaf_subject: "CN=svc.example.com,O=Example,C=US".to_string(),
        leaf_issuer: "CN=Example Intermediate CA,O=Example,C=US".to_string(),
        root_fingerprint: FIXTURE_ROOT_FINGERPRINT,
        chain_length: FIXTURE_CHAIN_LENGTH,
    }
}

/// SHA-256 helper — inlined so this module does not have to reach for
/// [`fc_artifact::component_id`], which would drag component-id
/// framing into a resolver fixture that has nothing to do with it.
fn sha256(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().into()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use fc_principal_resolver::DidKeyResolver;

    #[test]
    fn mock_respond_ok_returns_configured_resolved() {
        // The mock's happy path: register a canned success, resolve the
        // same value, get the identical ResolvedPrincipal back.
        let resolved = fixture_ed25519_resolved_principal();
        let mock = MockPrincipalResolver::new("did:web")
            .respond_ok("auth.example.com", resolved.clone());
        let got = mock
            .resolve("auth.example.com")
            .expect("registered value must resolve to Ok");
        assert_eq!(got.principal, resolved.principal);
        assert_eq!(got.metadata.source_scheme, resolved.metadata.source_scheme);
        assert_eq!(got.metadata.fingerprint, resolved.metadata.fingerprint);
        match (&got.key, &resolved.key) {
            (PublicKey::Ed25519(a), PublicKey::Ed25519(b)) => assert_eq!(a, b),
            other => panic!("expected two Ed25519 keys, got {other:?}"),
        }
    }

    #[test]
    fn mock_respond_error_returns_configured_error() {
        // A canned NetworkError should surface verbatim on a matching
        // value. Locks in that the mock does not translate the error
        // variant it stores — the whole point of the mock is to let the
        // code under test observe every variant fc-principal-resolver
        // can produce.
        let mock = MockPrincipalResolver::new("did:web").respond_error(
            "gone.example.com",
            ResolveError::NetworkError("connection refused".into()),
        );
        let err = mock.resolve("gone.example.com").expect_err("must be Err");
        match err {
            ResolveError::NetworkError(msg) => assert_eq!(msg, "connection refused"),
            other => panic!("expected NetworkError, got {other:?}"),
        }
    }

    #[test]
    fn mock_default_error_covers_unmatched_values() {
        // A registered default_error is the fallback for values with no
        // per-value entry. A per-value entry that DOES match must win
        // over the default — the default is a floor, not an override.
        let resolved = fixture_ed25519_resolved_principal();
        let mock = MockPrincipalResolver::new("did:web")
            .respond_ok("auth.example.com", resolved.clone())
            .respond_default_error(ResolveError::UnsupportedScheme(
                "test-default-error".into(),
            ));

        // Per-value entry wins.
        let ok = mock
            .resolve("auth.example.com")
            .expect("per-value entry must win over default");
        assert_eq!(ok.principal, resolved.principal);

        // Unmatched value falls through to the default.
        let err = mock
            .resolve("unmapped.example.com")
            .expect_err("unmatched must fall through to default_error");
        match err {
            ResolveError::UnsupportedScheme(msg) => assert_eq!(msg, "test-default-error"),
            other => panic!("expected UnsupportedScheme, got {other:?}"),
        }
    }

    #[test]
    fn mock_no_response_and_no_default_returns_structured_not_found() {
        // A mock that has neither a per-value entry nor a default_error
        // must return a structured NotFound rather than panicking or
        // silently returning Ok — this is the "you forgot to program the
        // mock" contract documented on the type.
        let mock = MockPrincipalResolver::new("did:web");
        let err = mock.resolve("anything.example.com").unwrap_err();
        match err {
            ResolveError::NotFound(msg) => {
                assert!(
                    msg.contains("MockPrincipalResolver"),
                    "message should point at the mock: {msg}",
                );
                assert!(
                    msg.contains("anything.example.com"),
                    "message should carry the unmatched value: {msg}",
                );
            }
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[test]
    fn registry_builder_composes_multiple_mocks() {
        // The builder must accept a mix of mocks and real resolvers,
        // preserve every scheme under its own key, and hand back an
        // Arc-wrapped registry the caller can share.
        let registry = PrincipalResolverRegistryBuilder::new()
            .mock(
                MockPrincipalResolver::new("did:web")
                    .respond_ok("auth.example.com", fixture_ed25519_resolved_principal()),
            )
            .mock(
                MockPrincipalResolver::new("pkcs11")
                    .respond_default_error(ResolveError::UnsupportedScheme(
                        "pkcs11 stub".into(),
                    )),
            )
            .real(DidKeyResolver::new())
            .build();
        assert!(registry.get("did:web").is_some());
        assert!(registry.get("pkcs11").is_some());
        assert!(registry.get("did:key").is_some());
        // Sorted alphabetically — did:key, did:web, pkcs11.
        assert_eq!(
            registry.known_schemes(),
            vec![
                "did:key".to_string(),
                "did:web".to_string(),
                "pkcs11".to_string(),
            ],
        );
    }

    #[test]
    #[should_panic(expected = "duplicate resolver registration")]
    fn registry_builder_panics_on_duplicate_scheme() {
        // Duplicate scheme detection lands at build() time, not at
        // .mock() / .real() enqueue time. This is the test-convenience
        // contract documented on the builder.
        let _ = PrincipalResolverRegistryBuilder::new()
            .mock(MockPrincipalResolver::new("did:web"))
            .mock(MockPrincipalResolver::new("did:web"))
            .build();
    }

    #[test]
    fn fixture_did_web_principal_matches_expected_shape() {
        let p = fixture_did_web_principal();
        assert_eq!(p.scheme, "did:web");
        assert_eq!(p.value, "auth.example.com");
        assert!(p.is_did_web());
        assert_eq!(p.as_did_web(), Some("auth.example.com"));
    }

    #[test]
    fn fixture_did_key_principal_matches_expected_shape() {
        // Sibling assertion for the did:key fixture — locks in the
        // literal multibase value so a future refactor cannot silently
        // change what fixture callers observe.
        let p = fixture_did_key_principal();
        assert_eq!(p.scheme, "did:key");
        assert_eq!(p.value, "z6Mkf5rGMoatrSj1f4CyvuHBeXJELe9RPdzo2PKGNCKVtZxP");
        assert!(p.is_did_key());
    }

    #[test]
    fn fixture_pkcs11_principal_matches_expected_shape() {
        // Sibling assertion for the pkcs11 fixture — the scheme is
        // `pkcs11` (not `pkcs11:` or `pkcs11://`) and the value is the
        // FC-0022 attribute-string shape.
        let p = fixture_pkcs11_principal();
        assert_eq!(p.scheme, "pkcs11");
        assert_eq!(p.value, "object=trust-anchor-1;slot-id=0");
    }

    #[test]
    fn fixture_ed25519_resolved_principal_carries_valid_key() {
        // The fixture's key is a well-formed 32-byte Ed25519 payload
        // over the FIXTURE_ED25519_KEY constant, the fingerprint is the
        // SHA-256 of that same 32 bytes, and both validity bounds are
        // populated with stable seconds-of-epoch values.
        let r = fixture_ed25519_resolved_principal();
        match r.key {
            PublicKey::Ed25519(bytes) => {
                assert_eq!(bytes, FIXTURE_ED25519_KEY);
            }
            other => panic!("expected Ed25519 key, got {other:?}"),
        }
        assert_eq!(r.metadata.source_scheme, "did:web");
        assert_eq!(
            r.metadata.fingerprint,
            Some(sha256(&FIXTURE_ED25519_KEY)),
            "fingerprint must equal SHA-256 of the key bytes",
        );
        assert_eq!(r.metadata.not_before, Some(1_700_000_000));
        assert_eq!(r.metadata.not_after, Some(1_800_000_000));
        assert!(r.metadata.chain.is_some(), "chain metadata must be populated");
        assert_eq!(r.principal, fixture_did_web_principal());
    }

    #[test]
    fn fixture_chain_metadata_carries_expected_length() {
        // Locks in the canonical shape: verified true, subject/issuer
        // are the documented RFC 4514 text, fingerprint is the
        // documented 0xC0-filled 32 bytes, chain_length is 3.
        let c = fixture_chain_metadata();
        assert!(c.verified);
        assert_eq!(c.leaf_subject, "CN=svc.example.com,O=Example,C=US");
        assert_eq!(c.leaf_issuer, "CN=Example Intermediate CA,O=Example,C=US");
        assert_eq!(c.root_fingerprint, FIXTURE_ROOT_FINGERPRINT);
        assert_eq!(c.chain_length, FIXTURE_CHAIN_LENGTH);
        assert_eq!(c.chain_length, 3);
    }

    #[test]
    fn registry_builder_default_is_new() {
        // The Default impl exists as a nicety — a caller writing
        // `PrincipalResolverRegistryBuilder::default().build()` must get
        // the same empty registry as ::new().build().
        let a = PrincipalResolverRegistryBuilder::default().build();
        let b = PrincipalResolverRegistryBuilder::new().build();
        assert!(a.known_schemes().is_empty());
        assert!(b.known_schemes().is_empty());
    }
}
