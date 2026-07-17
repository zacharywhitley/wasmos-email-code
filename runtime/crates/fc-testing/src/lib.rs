//! FortuneCookie shared test fixtures.
//!
//! This crate is a *library for other crates' tests*. Downstream crates
//! — `fc-verify`, `fc-cli`, `fc-broker`, and any future consumer that
//! needs to feed a well-formed signed envelope through its public API —
//! should reach for these builders instead of re-implementing the
//! "assemble a manifest, hash the components, drive the issuer" scaffolding
//! in each test module.
//!
//! ## What lives here
//!
//! * [`StubSigner`] — a deterministic [`fc_issuer::Signer`] that emits
//!   `SHA-256(Sig_structure)` as the signature. This is exactly the
//!   pattern `fc-issuer`'s own tests use: it exercises the full COSE
//!   assembly path (protected headers, external AAD, tagged
//!   serialisation) while producing byte-identical output for
//!   byte-identical inputs.
//!
//!   [`SignatureTable::verify`] currently returns
//!   `NotYetImplemented`, so nothing downstream actually checks whether
//!   the bytes here are a real signature. Once a real verifier lands,
//!   tests that need cryptographic verification will need a real signer
//!   — but the fixture surface stays the same.
//!
//! * [`ManifestBuilder`] — a fluent builder that fills in FC-0003
//!   required fields (`version`, `issuer`, `issued`) with sensible
//!   defaults and lets tests pile on components, a verify order, and
//!   optional lifetime bounds. Every call is infallible; the only
//!   errors surface at `build()` time via the underlying
//!   [`Manifest::write`] contract.
//!
//! * [`build_signed_envelope`] — a one-liner around [`fc_issuer::issue`]
//!   that also returns the [`Manifest::cookie_id`] alongside the raw
//!   envelope bytes.
//!
//! * [`synthetic_id`] — a deterministic 32-byte id generator for tests
//!   that need a stable placeholder component id (e.g. delegation
//!   parents that no bytes are attached to).
//!
//! ## What this crate does NOT do
//!
//! * It does not verify signatures — see the [`StubSigner`] note above.
//! * It does not construct the WIT-level `verifier-input` /
//!   `verify-outcome` values from FC-0014. Those live wherever the
//!   verifier under test consumes them.
//! * It does not vendor any test-vector corpus. Vectors live in the
//!   corpus crates alongside the spec they exercise.
//!
//! ## Determinism
//!
//! Every fixture in this crate is byte-deterministic: two callers who
//! build structurally-identical fixtures produce byte-identical
//! envelopes, `cookie_id`s, and signatures. That property is the whole
//! reason this crate exists — it lets downstream tests use exact equality
//! comparisons over envelope bytes instead of parsing them back apart.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};
use thiserror::Error;

use fc_artifact::component_id;
use fc_manifest::{
    ComponentDecl, ComponentRole, ComponentSource, ExecutionGraph, Manifest, MetadataValue,
    Principal, MANIFEST_VERSION,
};
use fc_signature::Algorithm;

/// Errors surfaced by test-fixture helpers.
#[derive(Debug, Error)]
pub enum TestingError {
    /// The underlying issuer refused to assemble the envelope. Wraps
    /// [`fc_issuer::IssuerError`] verbatim; the wrapped `Display` is
    /// stable enough for test assertions.
    #[error("issuer: {0}")]
    Issuer(#[from] fc_issuer::IssuerError),

    /// The manifest could not be canonically encoded, so no cookie id
    /// could be computed. Every field in a [`Manifest`] produced by
    /// [`ManifestBuilder`] is schema-valid by construction, so this is
    /// only reachable if a caller hand-mutates the manifest after
    /// `build()` in a way that violates FC-0003's constraints.
    #[error("manifest encoding: {0}")]
    Manifest(#[from] fc_manifest::ManifestError),
}

/// A deterministic [`fc_issuer::Signer`] for tests.
///
/// The signature returned is `SHA-256(Sig_structure)`. That is not a
/// real cryptographic signature, but it *is* byte-deterministic and
/// depends on every field the RFC 9052 §4.4 `Sig_structure` covers,
/// which is enough for fixture-level equality checks.
///
/// # When to use this
///
/// * Any test where the code under test does not actually verify the
///   signature (which today is essentially all of them — see
///   [`fc_signature::SignatureTable::verify`]'s stub status).
/// * Any test that wants two independent builders to produce
///   byte-identical envelopes for equality assertions.
///
/// # When NOT to use this
///
/// * Any future test that exercises a real cryptographic verifier. When
///   that lands, add an `Ed25519Signer` alongside this one — the fixture
///   surface stays the same.
#[derive(Debug, Clone)]
pub struct StubSigner {
    /// The COSE algorithm this signer reports. Defaults to
    /// [`Algorithm::EdDSA`] — the FC-0006-recommended default.
    pub algorithm: Algorithm,
    /// The `kid` protected header written into the envelope. Empty
    /// means "omit the header" (FC-0006 leaves `kid` optional).
    pub kid: Vec<u8>,
    /// The signer principal written into the `fc.signer` header.
    pub principal: Principal,
}

impl StubSigner {
    /// Construct an Ed25519 stub signer for `principal`, with an empty
    /// `kid`. This is the default choice — it matches FC-0006's
    /// recommended default algorithm.
    pub fn ed25519(principal: Principal) -> Self {
        Self {
            algorithm: Algorithm::EdDSA,
            kid: Vec::new(),
            principal,
        }
    }

    /// Set the `kid` protected header value.
    pub fn with_kid(mut self, kid: Vec<u8>) -> Self {
        self.kid = kid;
        self
    }
}

impl fc_issuer::Signer for StubSigner {
    fn algorithm(&self) -> Algorithm {
        self.algorithm
    }

    fn kid(&self) -> Vec<u8> {
        self.kid.clone()
    }

    fn signer_principal(&self) -> Principal {
        self.principal.clone()
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, fc_issuer::SignerError> {
        let mut h = Sha256::new();
        h.update(message);
        Ok(h.finalize().to_vec())
    }
}

/// Fluent builder for test manifests.
///
/// The builder starts with the FC-0003 required fields (`version = 1`,
/// caller-supplied `issuer`, `issued = 0`) filled in. Every setter
/// takes `mut self` and returns `Self`, so calls chain in the usual
/// builder style.
///
/// The builder's only opinionated behaviour is around the execution
/// graph: [`verify_order`](Self::verify_order) is the sole way to
/// populate a graph, and it emits a graph with empty `edges` and empty
/// cross-cookie `imports`. That is the "verifier-only" shape most tests
/// need. Tests that want richer graphs should build the manifest by
/// hand or extend this builder — the crate is intentionally small.
///
/// # Examples
///
/// ```
/// use fc_manifest::{ComponentRole, Principal};
/// use fc_testing::ManifestBuilder;
///
/// let manifest = ManifestBuilder::new(Principal::DidWeb("auth.example.com".into()))
///     .issued(1_789_430_400)
///     .expires(1_789_516_800)
///     .embed("business-hours", ComponentRole::Verify, b"component-bytes".to_vec())
///     .verify_order(vec!["business-hours".into()])
///     .build();
///
/// assert_eq!(manifest.components.len(), 1);
/// assert_eq!(manifest.graph.as_ref().unwrap().verify, vec!["business-hours"]);
/// ```
#[derive(Debug, Clone)]
pub struct ManifestBuilder {
    issuer: Principal,
    issued: i64,
    not_before: Option<i64>,
    expires: Option<i64>,
    nonce: Option<Vec<u8>>,
    components: Vec<ComponentDecl>,
    verify_order: Option<Vec<String>>,
    metadata: BTreeMap<String, MetadataValue>,
}

impl ManifestBuilder {
    /// Start a builder for a manifest whose logical `issuer` principal
    /// is `issuer`. The `issued` timestamp defaults to `0` — call
    /// [`issued`](Self::issued) to set something realistic if the code
    /// under test cares about the wall-clock field.
    pub fn new(issuer: Principal) -> Self {
        Self {
            issuer,
            issued: 0,
            not_before: None,
            expires: None,
            nonce: None,
            components: Vec::new(),
            verify_order: None,
            metadata: BTreeMap::new(),
        }
    }

    /// Set the manifest's `issued` field (POSIX seconds).
    pub fn issued(mut self, at: i64) -> Self {
        self.issued = at;
        self
    }

    /// Set the manifest's `not-before` field (POSIX seconds).
    pub fn not_before(mut self, at: i64) -> Self {
        self.not_before = Some(at);
        self
    }

    /// Set the manifest's `expires` field (POSIX seconds).
    pub fn expires(mut self, at: i64) -> Self {
        self.expires = Some(at);
        self
    }

    /// Attach a replay-mitigation nonce. Must be 8..=64 bytes per
    /// FC-0003; the underlying [`Manifest::write`] enforces the range
    /// at encode time.
    pub fn nonce(mut self, nonce: Vec<u8>) -> Self {
        self.nonce = Some(nonce);
        self
    }

    /// Append a fully-formed [`ComponentDecl`]. Prefer
    /// [`embed`](Self::embed) for the common case of an embedded
    /// component whose id is the SHA-256 of its bytes.
    pub fn component(mut self, decl: ComponentDecl) -> Self {
        self.components.push(decl);
        self
    }

    /// Append an embedded component with `name` and `role` whose id is
    /// derived from `bytes`. The bytes themselves are not stored in the
    /// manifest — pass the same bytes to [`build_signed_envelope`]'s
    /// `embedded` map (keyed by [`fc_artifact::component_id`]) so the
    /// issuer packs them into the envelope's component bag.
    pub fn embed(mut self, name: &str, role: ComponentRole, bytes: Vec<u8>) -> Self {
        let id = component_id(&bytes);
        self.components.push(ComponentDecl {
            id,
            name: name.to_string(),
            role,
            source: ComponentSource::Embedded,
            imports: Vec::new(),
            provides: Vec::new(),
            consumes: Vec::new(),
            config: BTreeMap::new(),
        });
        self
    }

    /// Set the execution graph's `verify` list — the ordered set of
    /// verify-component names the runtime should poll.
    ///
    /// Passing this populates the manifest's `graph` field with an
    /// [`ExecutionGraph`] whose `edges` and `imports` are empty. Tests
    /// that need richer graphs should build the manifest without this
    /// helper.
    pub fn verify_order(mut self, order: Vec<String>) -> Self {
        self.verify_order = Some(order);
        self
    }

    /// Insert a metadata entry. Well-known keys live under `fc.*`;
    /// FC-0003 forbids metadata from influencing authorization
    /// decisions, so tests may use this freely as a labeling channel.
    pub fn metadata(mut self, key: &str, value: MetadataValue) -> Self {
        self.metadata.insert(key.to_string(), value);
        self
    }

    /// Consume the builder and produce a [`Manifest`].
    pub fn build(self) -> Manifest {
        let graph = self.verify_order.map(|verify| ExecutionGraph {
            edges: Vec::new(),
            verify,
            imports: Vec::new(),
        });
        Manifest {
            version: MANIFEST_VERSION,
            issuer: self.issuer,
            issued: self.issued,
            not_before: self.not_before,
            expires: self.expires,
            nonce: self.nonce,
            components: self.components,
            graph,
            delegation: None,
            metadata: self.metadata,
        }
    }
}

/// Build a signed `.fc` envelope from `manifest`, an `embedded`
/// component bag, and `signer`, returning `(envelope_bytes,
/// cookie_id)`.
///
/// This is a thin convenience over [`fc_issuer::issue`] plus
/// [`Manifest::cookie_id`]: it centralises the "please give me a
/// signed envelope for this fixture" pattern so downstream tests do
/// not have to import `fc-issuer` for a one-liner.
///
/// The `embedded` bag is keyed by 32-byte SHA-256 component ids (see
/// [`fc_artifact::component_id`]). It must contain every manifest
/// component whose `source` is `Embedded`; extra entries are permitted
/// (they ride along in the envelope's component bag).
///
/// # Determinism
///
/// With a [`StubSigner`], two calls with byte-identical `manifest`,
/// `embedded`, and `signer` inputs return byte-identical envelope
/// bytes.
///
/// # Examples
///
/// ```
/// use std::collections::BTreeMap;
/// use fc_manifest::Principal;
/// use fc_testing::{build_signed_envelope, ManifestBuilder, StubSigner};
///
/// let manifest = ManifestBuilder::new(Principal::DidWeb("auth.example.com".into()))
///     .issued(1_789_430_400)
///     .build();
/// let signer = StubSigner::ed25519(Principal::DidWeb("signer.example.com".into()));
/// let (bytes, cookie_id) =
///     build_signed_envelope(&manifest, BTreeMap::new(), &signer).unwrap();
/// assert!(fc_artifact::Envelope::parse(&bytes).is_ok());
/// assert_eq!(cookie_id, manifest.cookie_id());
/// ```
pub fn build_signed_envelope(
    manifest: &Manifest,
    embedded: BTreeMap<[u8; 32], Vec<u8>>,
    signer: &StubSigner,
) -> Result<(Vec<u8>, [u8; 32]), TestingError> {
    let bytes = fc_issuer::issue(manifest, &embedded, signer)?;
    // Compute the cookie id from the same canonical bytes the issuer
    // signed, so any encoding drift between fc_issuer and this helper
    // surfaces immediately.
    let canonical = manifest.write()?;
    let cookie_id = {
        let mut h = Sha256::new();
        h.update(&canonical);
        let out: [u8; 32] = h.finalize().into();
        out
    };
    Ok((bytes, cookie_id))
}

/// Deterministic 32-byte id generator for test fixtures.
///
/// Useful anywhere a test needs a stable placeholder component id that
/// no actual bytes back — for example, the `parent` field of a
/// [`fc_manifest::DelegationRecord`] whose parent cookie is not present
/// in the test.
///
/// The output is `SHA-256(seed)`, so distinct seeds give distinct ids
/// with overwhelming probability and identical seeds always give
/// identical ids.
///
/// # Examples
///
/// ```
/// let a = fc_testing::synthetic_id(b"parent-cookie");
/// let b = fc_testing::synthetic_id(b"parent-cookie");
/// let c = fc_testing::synthetic_id(b"other");
/// assert_eq!(a, b);
/// assert_ne!(a, c);
/// ```
pub fn synthetic_id(seed: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(seed);
    h.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    use fc_artifact::Envelope;

    fn test_issuer() -> Principal {
        Principal::DidWeb("auth.example.com".into())
    }

    fn test_signer() -> StubSigner {
        StubSigner::ed25519(Principal::DidWeb("signer.example.com".into()))
            .with_kid(b"stub-kid".to_vec())
    }

    #[test]
    fn manifest_builder_produces_a_canonical_roundtrip() {
        // The manifest emitted by ManifestBuilder must survive a
        // canonical write / parse round-trip through fc-manifest. This
        // is the closest thing to a "schema conformant" assertion the
        // fixture can make without wiring an envelope.
        let m = ManifestBuilder::new(test_issuer())
            .issued(1_789_430_400)
            .expires(1_789_516_800)
            .embed("hours", ComponentRole::Verify, b"hours.wasm".to_vec())
            .embed("gh-team", ComponentRole::Verify, b"gh.wasm".to_vec())
            .verify_order(vec!["hours".into(), "gh-team".into()])
            .metadata(
                "fc.audience",
                MetadataValue::Text("internal-docs".into()),
            )
            .build();

        let bytes = m.write().expect("canonical encode");
        let round = Manifest::parse_canonical(&bytes).expect("canonical decode");
        assert_eq!(m, round);
    }

    #[test]
    fn build_signed_envelope_produces_bytes_fc_artifact_parses() {
        // The whole point of the fixture: something downstream tests
        // can hand to fc_artifact::Envelope::parse without further
        // ceremony.
        let m = ManifestBuilder::new(test_issuer())
            .issued(42)
            .build();
        let signer = test_signer();
        let (bytes, _cookie_id) =
            build_signed_envelope(&m, BTreeMap::new(), &signer).expect("issue");

        let env = Envelope::parse(&bytes).expect("parses");
        assert_eq!(env.version, fc_artifact::ENVELOPE_VERSION_1);
        assert!(env.component_bag.is_empty());
        // And the COSE payload IS the canonical manifest.
        let table =
            fc_signature::SignatureTable::parse(&env.cose_sign_bytes).expect("cose parses");
        assert_eq!(table.payload, m.write().unwrap());
    }

    #[test]
    fn build_signed_envelope_carries_embedded_components_in_bag() {
        let component_bytes = b"embedded-policy".to_vec();
        let id = component_id(&component_bytes);

        let m = ManifestBuilder::new(test_issuer())
            .issued(0)
            .embed("policy", ComponentRole::Verify, component_bytes.clone())
            .build();
        let mut bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
        bag.insert(id, component_bytes.clone());

        let signer = test_signer();
        let (bytes, _cookie_id) = build_signed_envelope(&m, bag, &signer).expect("issue");
        let env = Envelope::parse(&bytes).expect("parses");
        assert_eq!(env.component_bag.len(), 1);
        assert_eq!(
            env.component_bag.get(id.as_slice()),
            Some(&component_bytes)
        );
    }

    #[test]
    fn returned_cookie_id_matches_manifest_cookie_id() {
        // The two independent code paths — Manifest::cookie_id() and
        // the digest build_signed_envelope computes off Manifest::write()
        // — must agree.
        let m = ManifestBuilder::new(test_issuer()).issued(7).build();
        let signer = test_signer();
        let (_bytes, cookie_id) =
            build_signed_envelope(&m, BTreeMap::new(), &signer).expect("issue");
        assert_eq!(cookie_id, m.cookie_id());
    }

    #[test]
    fn build_is_byte_deterministic() {
        // Two structurally-identical fixtures produce byte-identical
        // envelopes. This is the defining property of the crate — any
        // downstream regression suite that relies on exact-equality
        // over envelope bytes depends on this holding.
        let build_one = || {
            let m = ManifestBuilder::new(test_issuer())
                .issued(100)
                .expires(200)
                .embed("hours", ComponentRole::Verify, b"hours-bytes".to_vec())
                .verify_order(vec!["hours".into()])
                .build();
            let bytes = b"hours-bytes".to_vec();
            let id = component_id(&bytes);
            let mut bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
            bag.insert(id, bytes);
            let signer = test_signer();
            build_signed_envelope(&m, bag, &signer).expect("issue")
        };
        let (a_bytes, a_id) = build_one();
        let (b_bytes, b_id) = build_one();
        assert_eq!(a_bytes, b_bytes, "envelope bytes must be identical");
        assert_eq!(a_id, b_id, "cookie ids must be identical");
    }

    #[test]
    fn verify_order_populates_graph_only_when_set() {
        // No verify_order call -> no graph.
        let m = ManifestBuilder::new(test_issuer()).build();
        assert!(m.graph.is_none());

        // verify_order(...) -> graph with only the verify list.
        let m = ManifestBuilder::new(test_issuer())
            .verify_order(vec!["one".into(), "two".into()])
            .build();
        let g = m.graph.expect("graph populated");
        assert!(g.edges.is_empty());
        assert!(g.imports.is_empty());
        assert_eq!(g.verify, vec!["one".to_string(), "two".to_string()]);
    }

    #[test]
    fn stub_signer_defaults_are_ed25519_no_kid() {
        // The `ed25519(...)` constructor's contract: EdDSA, empty kid,
        // caller-supplied principal.
        let s = StubSigner::ed25519(Principal::DidKey("z6MkExample".into()));
        assert_eq!(s.algorithm, Algorithm::EdDSA);
        assert!(s.kid.is_empty());
        assert_eq!(s.principal, Principal::DidKey("z6MkExample".into()));
    }

    #[test]
    fn synthetic_id_is_deterministic_and_distinct() {
        assert_eq!(synthetic_id(b"a"), synthetic_id(b"a"));
        assert_ne!(synthetic_id(b"a"), synthetic_id(b"b"));
        assert_eq!(synthetic_id(b"a").len(), 32);
    }

    #[test]
    fn missing_embedded_component_surfaces_issuer_error() {
        // A manifest declares an embedded component but the bag is
        // empty. The fixture must forward the underlying
        // IssuerError::MissingEmbeddedComponent verbatim so downstream
        // tests can still assert on the specific issuer error.
        let m = ManifestBuilder::new(test_issuer())
            .embed("policy", ComponentRole::Verify, b"needed".to_vec())
            .build();
        let signer = test_signer();
        match build_signed_envelope(&m, BTreeMap::new(), &signer) {
            Err(TestingError::Issuer(fc_issuer::IssuerError::MissingEmbeddedComponent(_))) => {}
            other => panic!("expected MissingEmbeddedComponent, got {:?}", other),
        }
    }
}
