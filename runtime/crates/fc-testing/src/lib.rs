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
use fc_context::{AttributeValue, Explanation, ExplanationDetail};
use fc_manifest::{
    ComponentDecl, ComponentRole, ComponentSource, Constraint, ExecutionGraph, InterfaceId,
    Manifest, MetadataValue, Principal, MANIFEST_VERSION,
};
use fc_signature::Algorithm;
use fc_signer_software::Ed25519Signer;

mod principal_resolver;
mod wat_templates;

pub use principal_resolver::{
    fixture_did_key_principal, fixture_did_web_principal,
    fixture_ed25519_resolved_principal, fixture_pkcs11_principal, MockPrincipalResolver,
    PrincipalResolverRegistryBuilder,
};
pub use wat_templates::{
    DelegationResult, GuestConfigOverride, GuestConstraint, GuestPrincipal, GuestScopeHint,
    InterfaceIdSpec, RequestedGrantSpec, RequestedGrantSpecRaw,
};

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

    /// A WAT source handed to [`WasmFixture::from_wat_and_wit`] failed
    /// to parse into a WebAssembly core module. The wrapped `String` is
    /// the `Display` of the underlying [`wat::Error`], preserved verbatim
    /// so tests can assert on it if they want to.
    #[error("wat: {0}")]
    Wat(String),

    /// The WIT source or world selection handed to
    /// [`WasmFixture::from_wat_and_wit`] failed to parse or resolve.
    #[error("wit: {0}")]
    Wit(String),

    /// The `wit_component` embed / encode pipeline refused the
    /// `(core module, WIT world)` pair — most commonly because the core
    /// module's imports/exports do not match the world's shape.
    #[error("wit-component: {0}")]
    WitComponent(String),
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
/// let manifest = ManifestBuilder::new(Principal::did_web("auth.example.com"))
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
    delegation_constraints: BTreeMap<InterfaceId, Vec<Constraint>>,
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
            delegation_constraints: BTreeMap::new(),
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

    /// Append one FC-0009 delegation narrowing [`Constraint`] under
    /// `interface` in the builder's `delegation_constraints` map (wave
    /// 13). Callers may chain the setter to accumulate several
    /// constraints for the same interface; the order they are appended
    /// in matches insertion order into the interface's inner `Vec`.
    /// Canonical CBOR encoding of the map is deterministic regardless
    /// of insertion order (see
    /// [`fc_manifest::Manifest::write`]).
    ///
    /// # Examples
    ///
    /// ```
    /// use fc_manifest::{Constraint, InterfaceId, Principal};
    /// use fc_testing::ManifestBuilder;
    ///
    /// let iface = InterfaceId::new("wasi", "filesystem", "types", "0.2.3");
    /// let manifest = ManifestBuilder::new(Principal::did_web("auth.example.com"))
    ///     .with_delegation_constraint(
    ///         iface.clone(),
    ///         Constraint::StringValue("root".into(), "/allowed".into()),
    ///     )
    ///     .build();
    /// assert_eq!(manifest.delegation_constraints.get(&iface).unwrap().len(), 1);
    /// ```
    pub fn with_delegation_constraint(
        mut self,
        interface: InterfaceId,
        constraint: Constraint,
    ) -> Self {
        self.delegation_constraints
            .entry(interface)
            .or_default()
            .push(constraint);
        self
    }

    /// Batch setter for [`Manifest::delegation_constraints`]. Every
    /// `(interface, constraints)` pair in `entries` overwrites any
    /// existing bucket for that interface — call
    /// [`Self::with_delegation_constraint`] instead if you want to
    /// append to an existing bucket.
    ///
    /// Convenient when a test wants to pin a many-interface map in one
    /// shot rather than chaining a call per constraint. The insertion
    /// order into the map does not affect the canonical CBOR bytes
    /// (see [`fc_manifest::Manifest::write`]); tests that care about
    /// wire equality only need to agree on the `(interface,
    /// constraints)` pairs, not their input order.
    pub fn delegation_constraints(
        mut self,
        entries: Vec<(InterfaceId, Vec<Constraint>)>,
    ) -> Self {
        for (interface, constraints) in entries {
            self.delegation_constraints.insert(interface, constraints);
        }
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
            // FC-0009 § Narrowing constraints. Populated via
            // [`Self::with_delegation_constraint`] /
            // [`Self::delegation_constraints`]; callers that never touch
            // either setter fall through here with an empty map, matching
            // the pre-wave-13 default.
            delegation_constraints: self.delegation_constraints,
            // FC-0025 — default None (dynamic authorize-driven grants).
            // Fixtures that need static declarations grow a builder
            // setter for this field on demand.
            static_grants: None,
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
/// let manifest = ManifestBuilder::new(Principal::did_web("auth.example.com"))
///     .issued(1_789_430_400)
///     .build();
/// let signer = StubSigner::ed25519(Principal::did_web("signer.example.com"));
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

// ─── Delegation fixtures ──────────────────────────────────────────────

/// Default issuance timestamp used by the parent manifest in
/// [`DelegatePair::deterministic`] / [`DelegatePair::build`]. Freezing
/// the wall clock is what lets two calls with byte-identical inputs
/// return byte-identical envelopes.
const DELEGATE_PAIR_PARENT_ISSUED: i64 = 1_700_000_000;
/// Default issuance timestamp used by the delegate manifest — offset a
/// hundred seconds after the parent so the two timestamps are trivially
/// distinguishable in log output.
const DELEGATE_PAIR_DELEGATE_ISSUED: i64 = 1_700_000_100;

/// A parent + delegate cookie pair, both signed by real
/// [`Ed25519Signer`]s, ready to be dropped into a downstream test that
/// needs a well-formed two-level delegation shape.
///
/// # Why this exists
///
/// Every delegation-aware crate (`fc-verify`, `fc-broker`, the CLI's
/// delegate-issuance path) has ended up inlining the same ~50 lines of
/// scaffolding — build a root manifest, sign it, extract its cookie id,
/// build a delegate manifest that names the parent, sign that, keep both
/// envelopes plus both signers in a tuple so a trust-list fixture can
/// consume both public keys. This struct is that tuple, but with a name.
///
/// # Determinism
///
/// [`Self::deterministic`] uses fixed Ed25519 seeds and fixed
/// principals, and Ed25519 signatures are RFC 8032 §5.1.6 deterministic,
/// so two calls to `deterministic()` return byte-identical envelopes,
/// cookie ids, and signatures. That property is the whole reason this
/// helper exists — it lets downstream regression suites use exact
/// equality comparisons over envelope bytes.
#[derive(Debug, Clone)]
pub struct DelegatePair {
    /// The root (parent) manifest. Carries no delegation record.
    pub parent_manifest: Manifest,
    /// The parent envelope: canonical CBOR framing + `COSE_Sign_Tagged`
    /// + empty component bag, signed by `parent_signer`.
    pub parent_envelope: Vec<u8>,
    /// SHA-256 of the parent's canonical manifest bytes (its cookie id).
    /// Equal to `parent_manifest.cookie_id()`.
    pub parent_cookie_id: [u8; 32],
    /// The Ed25519 signer whose signature covers `parent_envelope`.
    /// `parent_signer.public_key()` is the exact key a verifier needs
    /// to validate the parent's COSE signature.
    pub parent_signer: Ed25519Signer,
    /// The delegate manifest. Its `delegation` field is
    /// `Some(DelegationRecord { parent: parent_cookie_id, via: [], depth: Some(1) })`
    /// — the record `fc_issuer::delegation_record_from_parent` computes
    /// off `parent_envelope`.
    pub delegate_manifest: Manifest,
    /// The delegate envelope: canonical CBOR framing +
    /// `COSE_Sign_Tagged` + empty component bag, signed by
    /// `delegate_signer`, structurally attenuating `parent_envelope`.
    pub delegate_envelope: Vec<u8>,
    /// SHA-256 of the delegate's canonical manifest bytes.
    pub delegate_cookie_id: [u8; 32],
    /// The Ed25519 signer whose signature covers `delegate_envelope`.
    pub delegate_signer: Ed25519Signer,
}

impl DelegatePair {
    /// Build a parent + delegate pair with fixed Ed25519 seeds and
    /// `did:web` principals, chosen for byte-determinism.
    ///
    /// * parent  seed = `[0xA1; 32]`, principal = `did:web:parent.example.com`
    /// * delegate seed = `[0xD2; 32]`, principal = `did:web:delegate.example.com`
    ///
    /// See [`Self::build`] to override the seeds or principals.
    pub fn deterministic() -> Result<Self, TestingError> {
        Self::build(
            [0xA1; 32],
            Principal::did_web("parent.example.com"),
            [0xD2; 32],
            Principal::did_web("delegate.example.com"),
        )
    }

    /// Build a parent + delegate pair with caller-chosen seeds and
    /// principals.
    ///
    /// The manifests carry no components and no execution graph. The
    /// delegate's `delegation` record is computed by
    /// [`fc_issuer::delegation_record_from_parent`], so `depth` is
    /// `Some(1)` and `via` is empty — the standard shape a two-level
    /// delegation fixture wants.
    ///
    /// The `issued` timestamps are frozen constants so structurally
    /// identical calls yield byte-identical envelopes. Tests that need
    /// a specific wall-clock time should either post-mutate the
    /// returned manifests before re-issuing, or hand-assemble their
    /// fixture directly.
    pub fn build(
        parent_signer_seed: [u8; 32],
        parent_principal: Principal,
        delegate_signer_seed: [u8; 32],
        delegate_principal: Principal,
    ) -> Result<Self, TestingError> {
        // ── Parent ───────────────────────────────────────────────
        let parent_signer =
            Ed25519Signer::from_seed(parent_signer_seed, parent_principal.clone());
        let parent_manifest = ManifestBuilder::new(parent_principal)
            .issued(DELEGATE_PAIR_PARENT_ISSUED)
            .build();
        let parent_envelope =
            fc_issuer::issue(&parent_manifest, &BTreeMap::new(), &parent_signer)?;
        let parent_cookie_id = parent_manifest.cookie_id();

        // ── Delegate ─────────────────────────────────────────────
        // `delegation_record_from_parent` computes SHA-256 over the
        // parent envelope's embedded manifest bytes. Both routes hash
        // the *same* canonical bytes, so the debug-assert below is a
        // tripwire for any future drift between
        // Manifest::cookie_id() and the issuer's parent-info walker.
        let delegation = fc_issuer::delegation_record_from_parent(&parent_envelope)?;
        debug_assert_eq!(
            delegation.parent, parent_cookie_id,
            "cookie-id agreement between Manifest::cookie_id and \
             delegation_record_from_parent",
        );

        let delegate_signer =
            Ed25519Signer::from_seed(delegate_signer_seed, delegate_principal.clone());
        // ManifestBuilder does not expose a delegation() setter — the
        // builder is deliberately narrow, and this fixture is the only
        // in-crate consumer that needs a delegate manifest, so we splice
        // the record onto the built manifest instead of widening the
        // public builder surface.
        let mut delegate_manifest = ManifestBuilder::new(delegate_principal)
            .issued(DELEGATE_PAIR_DELEGATE_ISSUED)
            .build();
        delegate_manifest.delegation = Some(delegation);
        let delegate_envelope = fc_issuer::issue_delegate(
            &parent_envelope,
            &delegate_manifest,
            &BTreeMap::new(),
            &delegate_signer,
        )?;
        let delegate_cookie_id = delegate_manifest.cookie_id();

        Ok(Self {
            parent_manifest,
            parent_envelope,
            parent_cookie_id,
            parent_signer,
            delegate_manifest,
            delegate_envelope,
            delegate_cookie_id,
            delegate_signer,
        })
    }
}

/// A chain of `N` delegate cookies rooted at a single root cookie: each
/// entry in [`Self::envelopes`] attenuates the one before it, and
/// [`Self::signers`] carries the [`Ed25519Signer`] whose public key
/// covers each envelope in turn.
///
/// The three parallel `Vec`s all have length `depth + 1` — index `0`
/// is the root cookie (which carries no delegation record), index `1`
/// is its immediate delegate (depth `1`), and index `depth` is the leaf
/// (depth `depth`). Root-first ordering matches the FC-0007 §Delegation
/// encoding ancestry convention.
///
/// # Determinism
///
/// As with [`DelegatePair`], every Ed25519 signature is deterministic
/// (RFC 8032 §5.1.6) and every seed / principal is a fixed function of
/// the level index, so [`Self::deterministic`] returns byte-identical
/// envelopes across calls.
#[derive(Debug, Clone)]
pub struct DelegateChain {
    /// Envelopes root-first: `envelopes[0]` is the root cookie,
    /// `envelopes[depth]` is the leaf. Length `depth + 1`.
    pub envelopes: Vec<Vec<u8>>,
    /// Cookie ids root-first (same ordering as `envelopes`). Each
    /// entry is the SHA-256 of the corresponding manifest's canonical
    /// bytes. Length `depth + 1`.
    pub cookie_ids: Vec<[u8; 32]>,
    /// Ed25519 signers root-first. `signers[i]`'s public key covers
    /// `envelopes[i]`'s COSE signature, so populating a trust list is a
    /// straight `for s in signers { … s.public_key() … }`. Length
    /// `depth + 1`.
    pub signers: Vec<Ed25519Signer>,
    /// Convenience alias for `envelopes.last().unwrap()`. For `depth = 0`
    /// this is the root envelope; for `depth > 0` this is the deepest
    /// delegate.
    pub leaf: Vec<u8>,
}

impl DelegateChain {
    /// Build a delegation chain of length `depth + 1` (one root plus
    /// `depth` delegates).
    ///
    /// * Every principal is a `did:web` of the form
    ///   `chain-<i>.example.com` where `i` is the level index
    ///   (`0` = root, `depth` = leaf).
    /// * Every Ed25519 seed is `[(i + 1) as u8; 32]` — a fixed function
    ///   of the level index so the chain is byte-deterministic across
    ///   calls, and each level's seed is distinct.
    /// * Every manifest's `issued` timestamp is `1_700_000_000 + i * 100`,
    ///   so each level is trivially distinguishable in log output.
    ///
    /// # `depth = 0`
    ///
    /// A depth-zero chain is just the root cookie — `envelopes.len() ==
    /// 1`, `signers.len() == 1`, and the root manifest carries no
    /// `delegation` record. This is the "empty chain" boundary case —
    /// downstream tests that want at least one delegate should pass
    /// `depth >= 1`.
    pub fn deterministic(depth: u32) -> Result<Self, TestingError> {
        // Sizing: one root + `depth` delegates = `depth + 1` levels.
        // `usize + 1` cannot overflow on any target we compile for
        // (`u32::MAX + 1 <= usize::MAX` on 64-bit targets and this
        // helper's tests never approach that scale).
        let levels = depth as usize + 1;
        let mut envelopes: Vec<Vec<u8>> = Vec::with_capacity(levels);
        let mut cookie_ids: Vec<[u8; 32]> = Vec::with_capacity(levels);
        let mut signers: Vec<Ed25519Signer> = Vec::with_capacity(levels);

        // ── Root (level 0) ──────────────────────────────────────
        let root_principal = Principal::did_web("chain-0.example.com");
        let root_signer = Ed25519Signer::from_seed([1u8; 32], root_principal.clone());
        let root_manifest = ManifestBuilder::new(root_principal)
            .issued(1_700_000_000)
            .build();
        let root_envelope =
            fc_issuer::issue(&root_manifest, &BTreeMap::new(), &root_signer)?;
        let root_cookie_id = root_manifest.cookie_id();
        envelopes.push(root_envelope);
        cookie_ids.push(root_cookie_id);
        signers.push(root_signer);

        // ── Delegates (levels 1..=depth) ────────────────────────
        for i in 1..levels {
            let principal = Principal::did_web(format!("chain-{i}.example.com"));
            // `(i + 1) as u8` wraps around at level 254 (seed [0;32]
            // then [1;32] again). That's well past any depth this
            // helper is designed for — the tests exercise depths of
            // 2 and 5 — and detectable via
            // `delegate_chain_zero_depth_returns_error_or_just_a_root`
            // sibling tests if a caller pushes far enough.
            let seed = [(i + 1) as u8; 32];
            let signer = Ed25519Signer::from_seed(seed, principal.clone());
            // The parent for level `i` is the envelope we just pushed —
            // the previous iteration's leaf. Clone to sidestep the
            // borrow checker: `envelopes.last()` would immutably-borrow
            // the vec across the mutation below.
            let parent_envelope = envelopes[i - 1].clone();
            let delegation = fc_issuer::delegation_record_from_parent(&parent_envelope)?;
            let mut manifest = ManifestBuilder::new(principal)
                .issued(1_700_000_000 + (i as i64) * 100)
                .build();
            manifest.delegation = Some(delegation);
            let envelope = fc_issuer::issue_delegate(
                &parent_envelope,
                &manifest,
                &BTreeMap::new(),
                &signer,
            )?;
            let cookie_id = manifest.cookie_id();
            envelopes.push(envelope);
            cookie_ids.push(cookie_id);
            signers.push(signer);
        }

        // `envelopes` is non-empty (level 0 was pushed unconditionally),
        // so `last().unwrap()` is safe.
        let leaf = envelopes
            .last()
            .expect("chain always contains at least the root envelope")
            .clone();
        Ok(Self {
            envelopes,
            cookie_ids,
            signers,
            leaf,
        })
    }
}

// ─── WebAssembly Component fixture helpers ─────────────────────────────

/// The FC-0004 verifier world WIT text used by
/// [`WasmFixture::verifier_wat`] and every pre-built verifier fixture.
///
/// This constant is a *copy* of the LOCAL WIT tree that lives under
/// `runtime/crates/fc-runtime-wasmtime/wit/` (`types.wit`, `context.wit`,
/// `verify.wit`, and `world.wit` — the FC-0004 slice trimmed down to
/// what the scaffold executor supports). Keeping the copy in-crate is
/// deliberate: `fc-testing` must not depend on `fc-runtime-wasmtime`
/// (that would create a `fc-testing → fc-runtime-wasmtime → fc-testing`
/// cycle via dev-deps) and must stay wasmtime-free so downstream tests
/// without any wasm-execution need do not pay wasmtime's compile cost.
///
/// If `wit/core/` reconciliation lands and the runtime crate stops
/// carrying a local WIT copy, update this constant to point at whatever
/// canonical location replaces it. Until then, this string must be kept
/// structurally in sync with the four `.wit` files above.
const VERIFIER_WIT: &str = r#"
package fortunecookie:core@0.1.0;

interface types {
    type name = string;
    type attribute-key = string;
    type component-id = list<u8>;
    type posix-time = s64;

    variant attribute-value {
        boolean(bool),
        integer(s64),
        %string(string),
        bytes(list<u8>),
        list-string(list<string>),
    }
    record attribute { key: attribute-key, value: attribute-value }
    record attributes { entries: list<attribute> }
    variant decision {
        allow,
        deny(deny-reason),
        abstain,
        challenge(challenge-request),
    }
    record deny-reason { code: string, message: string }
    record challenge-request {
        code: string,
        message: string,
        params: list<attribute>,
    }
    enum severity { info, warning, error }
}

interface context {
    use types.{name, attribute-key, attribute-value, attributes, posix-time, component-id, severity};
    resource ctx {
        self-name: func() -> name;
        cookie-id: func() -> component-id;
        now: func() -> posix-time;
        get: func(key: attribute-key) -> option<attribute-value>;
        all: func() -> attributes;
        config: func(key: string) -> option<attribute-value>;
        log: func(severity: severity, message: string);
    }
}

interface verify {
    use types.{decision};
    use context.{ctx};
    verify: func(c: borrow<ctx>) -> decision;
}

world verifier {
    import types;
    import context;
    export verify;
}
"#;

/// World name selected out of [`VERIFIER_WIT`] by the verifier fixture
/// helpers. Matches the `world verifier` item at the bottom of that WIT.
const VERIFIER_WORLD_NAME: &str = "verifier";

/// Absolute path to the canonical FC-0004 `wit/core/` directory,
/// resolved at compile time from this crate's `CARGO_MANIFEST_DIR`.
///
/// `wit/core/` is home to the wide `verifier` world and the narrower
/// `verifier-verify-only` alias world (see `wit/core/world.wit`).
/// Building a fixture against the workspace-canonical world tree —
/// rather than an in-crate WIT copy such as [`VERIFIER_WIT`] or
/// [`wat_templates::PHASE6_WIT`] — is the guest-facing story for
/// hand-authored components, so [`Phase6GuestBuilder::verify_only_allow`]
/// points at it.
///
/// The path is embedded at compile time via [`env!`], so it is stable
/// against `cwd` changes at test time but does depend on the fc-testing
/// crate living at `runtime/crates/fc-testing/` under the repository
/// root — the same layout every workspace crate assumes. The tree at
/// this path must have its `deps/` symlinks materialised via
/// `make wit-deps-link` (see the `wit-deps-link` Makefile target); a
/// fresh clone runs `make wit-deps` before `cargo test`.
pub(crate) const WIT_CORE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../wit/core");

/// A prebuilt WebAssembly Component together with its manifest id.
///
/// # Why this exists
///
/// Every wasm-consuming test in the workspace — in `fc-runtime-wasmtime`,
/// `fc-broker-fs-wasmtime`, and `examples/wasm-cookie` — currently
/// re-implements the same ~40-line scaffold:
///
/// ```text
/// WAT string
///   -> wat::parse_str(...)
///   -> wit_component::embed_component_metadata(...)
///   -> wit_component::ComponentEncoder::default().module(...).encode()
///   -> SHA-256 the encoded bytes for the manifest component id
/// ```
///
/// `WasmFixture` collapses that scaffold to a one-liner. `.bytes` drops
/// straight into the component bag a manifest declares, `.id` drops
/// straight into the [`fc_manifest::ComponentDecl::id`] field.
///
/// # What this crate does not do
///
/// `WasmFixture` is a *fixture-building library*, not a runtime. It does
/// not execute the component it produces, it does not link
/// [`wasmtime`](https://docs.rs/wasmtime), and it does not verify FC-0006
/// COSE signatures. All of those live in downstream crates.
///
/// # Determinism
///
/// The pre-built fixtures ([`WasmFixture::allow`],
/// [`WasmFixture::deny_empty`], [`WasmFixture::abstain`], and
/// [`WasmFixture::trap`]) are byte-deterministic across calls: two builds
/// of the same fixture return byte-identical `bytes` and identical `id`.
/// This is the whole reason the helper exists — downstream regression
/// suites can use exact-equality comparisons over the built bytes.
/// Determinism holds because `wat`, `wit-parser`, and `wit-component` are
/// pinned to fixed versions in this crate's Cargo.toml and none of the
/// three inject timestamps into their output.
///
/// # Examples
///
/// ```
/// # fn ok() -> Result<(), fc_testing::TestingError> {
/// use fc_testing::WasmFixture;
///
/// let allow = WasmFixture::allow()?;
/// assert!(!allow.bytes.is_empty());
/// assert_eq!(allow.id.len(), 32);
/// # Ok(()) }
/// # ok().unwrap();
/// ```
#[derive(Debug, Clone)]
pub struct WasmFixture {
    /// The encoded WebAssembly Component bytes — the output of
    /// `wit_component::ComponentEncoder::encode()` on the composed core
    /// module. Suitable for handing straight to a manifest's embedded
    /// component bag.
    pub bytes: Vec<u8>,
    /// SHA-256 of [`Self::bytes`] — the manifest component id.
    /// Equivalent to `fc_artifact::component_id(&self.bytes)`.
    pub id: [u8; 32],
}

impl WasmFixture {
    /// Build a fixture from a raw core-module WAT source and a WIT world
    /// definition.
    ///
    /// * `wat_source` — WebAssembly Text for a core module. Must parse
    ///   under the pinned `wat = "1"` version.
    /// * `wit_source` — a WIT text containing at least one `world` item.
    ///   Must parse under `wit-parser = "0.251"`.
    /// * `world_name` — the world within `wit_source` the encoder should
    ///   target. Passed verbatim to [`wit_parser::Resolve::select_world`].
    ///
    /// Returns [`TestingError::Wat`] if `wat_source` does not parse,
    /// [`TestingError::Wit`] if `wit_source` does not parse or the named
    /// world is not present, and [`TestingError::WitComponent`] if the
    /// embed / encode pipeline rejects the pair (most commonly because
    /// the core module's imports/exports do not match the world's
    /// shape).
    pub fn from_wat_and_wit(
        wat_source: &str,
        wit_source: &str,
        world_name: &str,
    ) -> Result<Self, TestingError> {
        // WAT -> core-module bytes.
        let core_bytes =
            wat::parse_str(wat_source).map_err(|e| TestingError::Wat(e.to_string()))?;

        // WIT text -> a Resolve populated with the caller's package,
        // then pick the requested world out of it.
        let mut resolve = wit_parser::Resolve::default();
        let pkg = resolve
            .push_str("fixture.wit", wit_source)
            .map_err(|e| TestingError::Wit(format!("push_str: {e}")))?;
        let world = resolve
            .select_world(&[pkg], Some(world_name))
            .map_err(|e| TestingError::Wit(format!("select_world({world_name}): {e}")))?;

        Self::encode(core_bytes, &resolve, world)
    }

    /// Build a fixture from a raw core-module WAT source and a WIT
    /// package rooted on disk at `wit_dir`.
    ///
    /// * `wat_source` — WebAssembly Text for a core module.
    /// * `wit_dir` — a directory that holds a `fortunecookie:*` (or any
    ///   other) WIT package. `wit-parser` recursively parses the
    ///   directory and any `deps/` subdirectory the same way
    ///   `wasm-tools component wit <dir>` does, so multi-file trees
    ///   (`world.wit` + `types.wit` + siblings) resolve exactly as they
    ///   do for the runtime crate's `wasmtime::component::bindgen!`
    ///   macro.
    /// * `world_name` — the world within the root package to target.
    ///
    /// This helper exists so fc-testing can reach into the canonical
    /// `wit/core/` tree — home of the FC-0004 `verifier` and
    /// `verifier-verify-only` worlds — without vendoring another copy
    /// of the WIT into the crate. Every consumer that wants to target
    /// a workspace-canonical world (rather than the fixture-local
    /// [`wat_templates::PHASE6_WIT`]) should use this method.
    ///
    /// Returns [`TestingError::Wat`] if `wat_source` does not parse,
    /// [`TestingError::Wit`] if the WIT tree at `wit_dir` does not
    /// parse or the named world is not present, and
    /// [`TestingError::WitComponent`] if the embed / encode pipeline
    /// rejects the pair.
    pub fn from_wat_and_wit_dir(
        wat_source: &str,
        wit_dir: &std::path::Path,
        world_name: &str,
    ) -> Result<Self, TestingError> {
        let core_bytes =
            wat::parse_str(wat_source).map_err(|e| TestingError::Wat(e.to_string()))?;

        let mut resolve = wit_parser::Resolve::default();
        let (pkg, _sources) = resolve
            .push_dir(wit_dir)
            .map_err(|e| TestingError::Wit(format!("push_dir({}): {e}", wit_dir.display())))?;
        let world = resolve
            .select_world(&[pkg], Some(world_name))
            .map_err(|e| TestingError::Wit(format!("select_world({world_name}): {e}")))?;

        Self::encode(core_bytes, &resolve, world)
    }

    /// Shared tail for [`Self::from_wat_and_wit`] and
    /// [`Self::from_wat_and_wit_dir`]: embed the world metadata into
    /// the core module, run the component encoder in validate mode,
    /// and compute the SHA-256 manifest id off the encoded bytes.
    fn encode(
        mut core_bytes: Vec<u8>,
        resolve: &wit_parser::Resolve,
        world: wit_parser::WorldId,
    ) -> Result<Self, TestingError> {
        // Embed the WIT world metadata into the core module, then run
        // it through the component encoder. `validate(true)` catches
        // guest/world mismatches early so downstream failures are
        // localised to fixture construction.
        wit_component::embed_component_metadata(
            &mut core_bytes,
            resolve,
            world,
            wit_component::StringEncoding::UTF8,
        )
        .map_err(|e| TestingError::WitComponent(format!("embed: {e}")))?;

        let mut encoder = wit_component::ComponentEncoder::default()
            .validate(true)
            .module(&core_bytes)
            .map_err(|e| TestingError::WitComponent(format!("encoder.module: {e}")))?;
        let bytes = encoder
            .encode()
            .map_err(|e| TestingError::WitComponent(format!("encoder.encode: {e}")))?;

        // Manifest component id = SHA-256 of the encoded bytes. Same
        // digest `fc_artifact::component_id` computes — we compute it
        // here directly to avoid dragging `fc_artifact` into this
        // helper's dependency footprint (it already lands transitively
        // via the manifest builder above, but the SHA-256 helper is
        // trivial enough to inline).
        let mut h = Sha256::new();
        h.update(&bytes);
        let id: [u8; 32] = h.finalize().into();
        Ok(Self { bytes, id })
    }

    /// Convenience: build a fixture that targets the FC-0004 `verifier`
    /// world (`types` + `context` imports, `verify` export). The caller
    /// supplies just the body of the core `verify` function; the wrapper
    /// composes it into the standard scaffold:
    ///
    /// ```text
    /// (module
    ///   (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    ///     (func $drop-ctx (param i32)))
    ///   (memory (export "memory") 1)
    ///   (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    ///     i32.const 128)
    ///   (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    ///     <wat_verify_body>)
    ///   (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32)))
    /// ```
    ///
    /// `<wat_verify_body>` runs as the body of a function typed
    /// `(param i32) (result i32)` — the parameter is the borrowed `ctx`
    /// resource handle, the result is a pointer into linear memory
    /// holding a canonical-ABI-lowered `decision` value.
    pub fn verifier_wat(wat_verify_body: &str) -> Result<Self, TestingError> {
        let wat = format!(
            r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 128)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
{wat_verify_body})
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#
        );
        Self::from_wat_and_wit(&wat, VERIFIER_WIT, VERIFIER_WORLD_NAME)
    }

    /// Pre-built verifier fixture whose `verify` export returns
    /// `Decision::Allow` (variant discriminant `0`).
    ///
    /// The core WAT drops the borrowed `ctx` handle (required by the
    /// canonical ABI), writes the discriminant byte at offset 64 in
    /// linear memory, and returns that pointer.
    pub fn allow() -> Result<Self, TestingError> {
        Self::verifier_wat(
            "    local.get 0
    call $drop-ctx
    (i32.store8 (i32.const 64) (i32.const 0))
    i32.const 64",
        )
    }

    /// Pre-built verifier fixture whose `verify` export returns
    /// `Decision::Deny` (variant discriminant `1`) with an empty `code`
    /// and empty `message`.
    ///
    /// The two `(pointer, length)` string slots that the canonical ABI
    /// expects for the `deny-reason` payload are left at their
    /// zero-initialised default values, which lift to `""` on the host
    /// side. See `runtime/crates/fc-runtime-wasmtime/src/tests.rs`
    /// (`deny_component`) for the payload layout in full.
    pub fn deny_empty() -> Result<Self, TestingError> {
        Self::verifier_wat(
            "    local.get 0
    call $drop-ctx
    (i32.store8 (i32.const 64) (i32.const 1))
    i32.const 64",
        )
    }

    /// Pre-built verifier fixture whose `verify` export traps
    /// immediately via `unreachable`. Wasmtime surfaces this as a
    /// `Trap`; `fc-runtime-wasmtime` in turn wraps it as
    /// `WasmtimeExecutorError::Trap`.
    pub fn trap() -> Result<Self, TestingError> {
        Self::verifier_wat("    unreachable")
    }

    /// Pre-built verifier fixture whose `verify` export returns
    /// `Decision::Abstain` (variant discriminant `2`). Like `allow`,
    /// `abstain` is payload-free — only the discriminant byte is
    /// written to the return area.
    pub fn abstain() -> Result<Self, TestingError> {
        Self::verifier_wat(
            "    local.get 0
    call $drop-ctx
    (i32.store8 (i32.const 64) (i32.const 2))
    i32.const 64",
        )
    }
}

// ─── FC-0005 Phase 6 guest fixture builder ─────────────────────────────

/// FC-0005 Phase 6 guest fixture builder.
///
/// Consolidates the WAT + `wit-component` embed / encode pipeline that
/// `runtime/crates/fc-runtime-wasmtime/tests/phase6_exports.rs`
/// currently hand-rolls into a single, argument-parameterised API.
/// Every helper returns owned `Vec<u8>` component bytes — the same
/// shape a wit-bindgen-authored guest would produce — so callers can
/// hand the result straight to `fc-issuer`'s embedded-component bag or
/// to a wasmtime linker without further ceremony.
///
/// # What lives here
///
/// * [`Self::produce`] / [`Self::produce_err`] — guests that opt into
///   the `fortunecookie:core/produce@0.1.0#produce` export and return
///   respectively `Ok(list<attribute>)` and `Err(explanation)`.
/// * [`Self::explain_ok`] / [`Self::explain_err`] — guests that opt
///   into the `fortunecookie:core/explain@0.1.0#explain` export and
///   return respectively `Ok(explanation)` and `Err(explanation)`.
///   `explain_ok` takes an optional [`ExplanationDetail`] so callers
///   can exercise both the empty-details and the one-detail branches
///   without redundant helpers.
/// * [`Self::delegate_ok`] / [`Self::delegate_err`] — guests that opt
///   into the `fortunecookie:core/delegate@0.1.0#delegate` export.
///   The `ok` branch takes a fully-populated [`DelegationResult`]
///   (fc-testing's own mirror of the WIT record — see
///   [`wat_templates`] for the field-by-field mapping) so tests can
///   exercise the delegate role with any shape a wit-bindgen guest
///   would emit.
/// * [`Self::verify_only_allow`] — a slim `verify` guest that always
///   returns `Decision::Allow`. Uses a narrow `verify-guest` world so
///   the produced component opts into no other role exports; this is
///   the "least invasive" Phase 6 guest a caller can hand to the
///   runtime.
/// * [`Self::no_role_guest`] — a component that exports NONE of the
///   four role exports. The complementary "opt-out demonstration"
///   fixture that lets tests exercise
///   `WasmtimeExecutor::execute_produce` / `execute_explain` /
///   `execute_delegate`'s `Ok(None)` branch.
///
/// # Determinism
///
/// Every helper is byte-deterministic: two calls with structurally
/// identical inputs return byte-identical component bytes. Both
/// `wit-component`'s encoder and `wat`'s parser are pinned and
/// timestamp-free (see this crate's `Cargo.toml`), so downstream
/// regression suites can use exact-equality comparisons over the
/// returned bytes.
///
/// # Non-goals
///
/// * `Phase6GuestBuilder` does not link, instantiate, or otherwise
///   execute the components it emits — those steps live in
///   `fc-runtime-wasmtime`. See this crate's
///   `tests/phase6_integration.rs` for an end-to-end example that
///   drives a produce guest through the runtime.
/// * It does not vendor a `DelegationResult`-mirror conversion into
///   the runtime's bindgen types — that conversion lives in the
///   integration test (dev-dep) and is intentionally kept out of the
///   fc-testing library so the crate stays wasmtime-free.
///
/// # Examples
///
/// ```
/// # fn ok() -> Result<(), fc_testing::TestingError> {
/// use fc_context::AttributeValue;
/// use fc_testing::Phase6GuestBuilder;
///
/// let bytes = Phase6GuestBuilder::produce(&[
///     ("phase-6.produce", AttributeValue::Boolean(true)),
/// ])?;
/// assert!(!bytes.is_empty());
/// # Ok(()) }
/// # ok().unwrap();
/// ```
pub struct Phase6GuestBuilder;

impl Phase6GuestBuilder {
    /// Emit a component that exports `produce` and returns
    /// `Ok(attributes)` verbatim.
    ///
    /// `attributes` is an ordered slice of `(key, value)` pairs whose
    /// order is preserved on the wire — a wit-bindgen host will
    /// observe the same order in the resulting `list<attribute>`.
    pub fn produce(attributes: &[(&str, AttributeValue)]) -> Result<Vec<u8>, TestingError> {
        let layout = wat_templates::produce_ok_layout(attributes);
        let wat = wat_templates::role_module_wat("produce", &layout);
        WasmFixture::from_wat_and_wit(&wat, wat_templates::PHASE6_WIT, "produce-guest")
            .map(|f| f.bytes)
    }

    /// Emit a component that exports `produce` and returns
    /// `Err(explanation)`.
    pub fn produce_err(explanation: Explanation) -> Result<Vec<u8>, TestingError> {
        let layout = wat_templates::err_layout_align_4(&explanation);
        let wat = wat_templates::role_module_wat("produce", &layout);
        WasmFixture::from_wat_and_wit(&wat, wat_templates::PHASE6_WIT, "produce-guest")
            .map(|f| f.bytes)
    }

    /// Emit a component that exports `explain` and returns
    /// `Ok(explanation)` with the supplied summary and (optionally)
    /// one detail line.
    ///
    /// # Why `Option<ExplanationDetail>` rather than
    /// `Vec<ExplanationDetail>`
    ///
    /// The runtime's Phase 6 explain surface accepts an arbitrary
    /// number of details, but every downstream fixture author who
    /// reached for this helper in practice wanted either "no details"
    /// or "exactly one detail". Restricting the surface to `Option`
    /// keeps the API narrow. Tests that need N details should call
    /// [`WasmFixture::from_wat_and_wit`] directly and supply their
    /// own layout — the value is in the shortcut, not the ceiling.
    pub fn explain_ok(
        summary: &str,
        detail: Option<ExplanationDetail>,
    ) -> Result<Vec<u8>, TestingError> {
        let layout = wat_templates::explain_ok_layout(summary, detail);
        let wat = wat_templates::role_module_wat("explain", &layout);
        WasmFixture::from_wat_and_wit(&wat, wat_templates::PHASE6_WIT, "explain-guest")
            .map(|f| f.bytes)
    }

    /// Emit a component that exports `explain` and returns
    /// `Err(explanation)`.
    pub fn explain_err(explanation: Explanation) -> Result<Vec<u8>, TestingError> {
        let layout = wat_templates::err_layout_align_4(&explanation);
        let wat = wat_templates::role_module_wat("explain", &layout);
        WasmFixture::from_wat_and_wit(&wat, wat_templates::PHASE6_WIT, "explain-guest")
            .map(|f| f.bytes)
    }

    /// Emit a component that exports `delegate` and returns
    /// `Ok(delegation_result)`. `result` is fc-testing's own mirror
    /// of the WIT `delegation-result` record — see [`DelegationResult`]
    /// for the field-by-field mapping and defaults.
    pub fn delegate_ok(result: DelegationResult) -> Result<Vec<u8>, TestingError> {
        let layout = wat_templates::delegate_ok_layout(&result);
        let wat = wat_templates::role_module_wat("delegate", &layout);
        WasmFixture::from_wat_and_wit(&wat, wat_templates::PHASE6_WIT, "delegate-guest")
            .map(|f| f.bytes)
    }

    /// Emit a component that exports `delegate` and returns
    /// `Err(explanation)`. Mirrors the `delegate_guest_err` fixture
    /// `runtime/crates/fc-runtime-wasmtime/tests/phase6_exports.rs`
    /// currently hand-rolls.
    pub fn delegate_err(explanation: Explanation) -> Result<Vec<u8>, TestingError> {
        let layout = wat_templates::delegate_err_layout(&explanation);
        let wat = wat_templates::role_module_wat("delegate", &layout);
        WasmFixture::from_wat_and_wit(&wat, wat_templates::PHASE6_WIT, "delegate-guest")
            .map(|f| f.bytes)
    }

    /// Emit a slim `verify` guest whose export always returns
    /// `Decision::Allow`.
    ///
    /// # Target world
    ///
    /// Targets the canonical `verifier-verify-only` world declared in
    /// `wit/core/world.wit` (`fortunecookie:core@0.1.0`). That world is
    /// the FC-0004 narrow alias of the wide `verifier` world — it
    /// carries the same FC-0004 baseline imports (`types`, `context`,
    /// the FortuneCookie sibling packages, and the WASI subset) but
    /// exports `verify` alone. Encoding a verify-only guest under this
    /// world drops the world-level metadata for the three unused Phase 6
    /// role exports (`produce`, `explain`, `delegate`), keeping the
    /// resulting component strictly smaller than the same guest wrapped
    /// under the wide `verifier` world would be. See the
    /// [`Phase6GuestBuilder`] module tests for a regression guard that
    /// locks in the direction of that size inequality.
    ///
    /// # Migration from the local `verify-guest` world
    ///
    /// Earlier revisions targeted the crate-local `verify-guest` world
    /// in [`wat_templates::PHASE6_WIT`] because the wide `verifier`
    /// world in `wit/core/world.wit` (four required exports) would fail
    /// wit-component's validate pass for a verify-only guest. Wave 9
    /// shipped the `verifier-verify-only` alias world, and this helper
    /// now points at it — the public signature is unchanged.
    pub fn verify_only_allow() -> Result<Vec<u8>, TestingError> {
        let wat = wat_templates::verify_allow_wat();
        WasmFixture::from_wat_and_wit_dir(
            &wat,
            std::path::Path::new(WIT_CORE_DIR),
            "verifier-verify-only",
        )
        .map(|f| f.bytes)
    }

    /// Emit a WIDE-world `verify` guest whose `verify` export returns
    /// `Decision::Allow`. Every other role export declared by the wide
    /// `verifier` world (`produce`, `explain`, `delegate`, plus the
    /// FC-0009 authorize export) is stubbed to return `i32.const 0` —
    /// wit-component's `validate(true)` pass requires the core module
    /// to cover every world-level export, but the runtime only invokes
    /// each role when the caller asks for it, so the stubs' return
    /// areas are never lifted.
    ///
    /// # `verify_only_allow` vs `verify_wide_allow`
    ///
    /// Prefer the sibling [`Self::verify_only_allow`] whenever the
    /// caller only needs a verify guest under the narrow
    /// `verifier-verify-only` world — for example:
    ///
    /// * component-size regression tests (the narrow world produces
    ///   strictly smaller bytes because it drops the three unused role
    ///   descriptors — see the crate's
    ///   `phase6_verify_only_allow_component_is_smaller_than_wide_verifier`
    ///   test),
    /// * isolated verify unit tests that never route through
    ///   [`WasmtimeExecutor::execute`], and
    /// * any consumer that runs its own bindgen keyed off the narrow
    ///   world.
    ///
    /// Reach for `verify_wide_allow` instead when the caller drives the
    /// guest through `fc_runtime_wasmtime::WasmtimeExecutor::execute`
    /// or the native `fc_runtime::Executor` with a wide-world manifest
    /// — those entry points select the wide `verifier` world by name
    /// (see the runtime crate's bindgen invocation) and cannot lift a
    /// narrow-world component. In that path, only the wide-world guest
    /// clears the runtime's world-selection gate.
    ///
    /// # Byte determinism
    ///
    /// Same contract as every other `Phase6GuestBuilder` helper: two
    /// calls return byte-identical bytes.
    pub fn verify_wide_allow() -> Result<Vec<u8>, TestingError> {
        let wat = wat_templates::verify_wide_allow_wat();
        WasmFixture::from_wat_and_wit_dir(
            &wat,
            std::path::Path::new(WIT_CORE_DIR),
            "verifier",
        )
        .map(|f| f.bytes)
    }

    /// Emit a component that exports NONE of the four role exports —
    /// the "opt-out demonstration" fixture. `execute_produce`,
    /// `execute_explain`, and `execute_delegate` all surface this as
    /// `Ok(None)` rather than trapping.
    pub fn no_role_guest() -> Result<Vec<u8>, TestingError> {
        let wat = wat_templates::no_role_wat();
        WasmFixture::from_wat_and_wit(&wat, wat_templates::PHASE6_WIT, "no-role-guest")
            .map(|f| f.bytes)
    }

    /// Emit a component that exports `authorize` and returns
    /// `Ok(list<requested-grant>)` with the supplied specs verbatim.
    ///
    /// The wave-11 FC-0009 widening applies:
    ///
    /// * the emitted export signature is `(param i32) (result i32)` —
    ///   `borrow<ctx>` under canonical ABI. The core WAT drops the
    ///   borrowed handle via `[resource-drop]ctx` before returning.
    /// * the leading `component-id` field is populated from each
    ///   [`RequestedGrantSpec::component_id`] (32 canonical bytes),
    ///   satisfying the runtime's `component_id_from_wit(_,
    ///   "authorize.component-id")` length guard.
    ///
    /// # Target world
    ///
    /// Targets the crate-local `authorize-guest` world declared in
    /// [`wat_templates::PHASE6_WIT`]. That world imports a sibling
    /// `fortunecookie:authorization/authorize-ctx@0.1.0` interface for
    /// the ctx resource-drop and exports
    /// `fortunecookie:authorization/authorizer@0.1.0` — the wave-11
    /// authorizer interface.
    ///
    /// # Byte determinism
    ///
    /// Identical to the other `Phase6GuestBuilder` helpers: two calls
    /// with structurally-identical `grants` produce byte-identical
    /// component bytes. The layout writer lives in
    /// [`wat_templates::authorize_ok_layout`].
    pub fn authorize_ok(grants: &[RequestedGrantSpec]) -> Result<Vec<u8>, TestingError> {
        let layout = wat_templates::authorize_ok_layout(grants);
        let wat = wat_templates::authorize_module_wat(&layout);
        WasmFixture::from_wat_and_wit(&wat, wat_templates::PHASE6_WIT, "authorize-guest")
            .map(|f| f.bytes)
    }

    /// Emit a component that exports `authorize` and returns
    /// `Ok(list<requested-grant>)` whose leading `component-id: list<u8>`
    /// field carries the caller-supplied bytes **verbatim**, including
    /// non-canonical lengths.
    ///
    /// # For GUARD tests only
    ///
    /// Production authorize guests must emit canonical FC-0002 32-byte
    /// component ids and should use [`Self::authorize_ok`]. This raw
    /// helper exists so tests that pin the runtime's
    /// `component_id_from_wit(_, "authorize.component-id")` length
    /// guard can hand the layout writer 16-byte, 40-byte, or otherwise
    /// non-32-byte payloads. The emitted component still parses cleanly
    /// as a wasm component and exports the wave-11 `authorizer`
    /// interface — only the `component-id` payload length differs from
    /// what `authorize_ok` would emit.
    ///
    /// The emitted WAT lays out the caller's raw bytes at the correct
    /// canonical-ABI offset for the `component-id: list<u8>` field: a
    /// `(ptr, len)` header at offset 0 inside each `requested-grant`
    /// record points at the raw byte payload. Every other field —
    /// `interface`, `resource`, `operations`, `constraints`,
    /// `expires-at` — matches the layout [`Self::authorize_ok`]
    /// produces, so a well-formed grant carrying a misshapen
    /// `component-id` still lifts up to the point the runtime's length
    /// guard fires.
    ///
    /// # Byte determinism
    ///
    /// Same contract as [`Self::authorize_ok`]: byte-identical inputs
    /// produce byte-identical component bytes.
    ///
    /// # Doctest — trip the length guard with a 16-byte fill
    ///
    /// A 16-byte `component` fills the WIT list<u8> header the runtime
    /// would then reject via `component_id_from_wit(_,
    /// "authorize.component-id")`. The helper still emits a well-formed
    /// component:
    ///
    /// ```
    /// # fn ok() -> Result<(), fc_testing::TestingError> {
    /// use fc_testing::{
    ///     InterfaceIdSpec, Phase6GuestBuilder, RequestedGrantSpecRaw,
    /// };
    ///
    /// let short = RequestedGrantSpecRaw {
    ///     component: vec![0xa5u8; 16], // WRONG length — will trip the runtime guard
    ///     interface: InterfaceIdSpec::new("wasi", "filesystem", "types", "0.2.3"),
    ///     ..RequestedGrantSpecRaw::default()
    /// };
    /// let bytes = Phase6GuestBuilder::authorize_ok_raw(&[short])?;
    /// assert!(!bytes.is_empty());
    /// # Ok(()) }
    /// # ok().unwrap();
    /// ```
    pub fn authorize_ok_raw(
        grants: &[RequestedGrantSpecRaw],
    ) -> Result<Vec<u8>, TestingError> {
        let layout = wat_templates::authorize_ok_layout_raw(grants);
        let wat = wat_templates::authorize_module_wat(&layout);
        WasmFixture::from_wat_and_wit(&wat, wat_templates::PHASE6_WIT, "authorize-guest")
            .map(|f| f.bytes)
    }

    /// Emit a component that exports `authorize` and returns
    /// `Err(explanation)`.
    ///
    /// The wave-11 FC-0009 widening applies — see [`Self::authorize_ok`]
    /// for the ctx-drop and world-selection details. The runtime treats
    /// this branch as advisory (FC-0009 § Authorize dispatch): the
    /// aggregated verify decision must stay unchanged and the
    /// explanation lands on
    /// [`fc_runtime::RuntimeResult::explanations`].
    pub fn authorize_deny(explanation: Explanation) -> Result<Vec<u8>, TestingError> {
        let layout = wat_templates::authorize_deny_layout(&explanation);
        let wat = wat_templates::authorize_module_wat(&layout);
        WasmFixture::from_wat_and_wit(&wat, wat_templates::PHASE6_WIT, "authorize-guest")
            .map(|f| f.bytes)
    }

    /// Emit a component that exports `authorize`, reads
    /// `ctx.cookie-id()` at call time, and returns a single grant whose
    /// `component-id` field carries the 32 bytes the host just returned.
    ///
    /// # `grant.component_id` is IGNORED at runtime
    ///
    /// This helper covers the ctx-read regression [wave 13 flagged had
    /// gone missing after the FC-0009 authorize retrofit landed](). The
    /// guest *overwrites* the grant's `component-id` in linear memory
    /// with the bytes it just read from `ctx.cookie-id()`, so whatever
    /// value the caller passed in [`RequestedGrantSpec::component_id`]
    /// is discarded before the grant is lifted back to the host. That
    /// field's only role in this helper is as an "expected" value the
    /// caller can assert on: build the fixture against a canned 32-byte
    /// id, drive the guest through
    /// [`fc_runtime_wasmtime::WasmtimeExecutor::execute`], and check
    /// that `RuntimeResult.grants[0].component` equals the envelope's
    /// cookie id.
    ///
    /// The other fields on [`RequestedGrantSpec`]
    /// (`interface`, `resource`, `operations`, `constraints`,
    /// `expires_at`) ARE honoured verbatim — the layout writer bakes
    /// them into the return-area image the guest returns as-is. Only
    /// `component_id` is overwritten.
    ///
    /// A cleaner surface would be a new type without a
    /// `component_id` field, but wave 13 keeps
    /// [`RequestedGrantSpec`] backward-compatible so existing fixtures
    /// (and the existing [`Self::authorize_ok`] helper) keep working.
    ///
    /// # ctx read semantics
    ///
    /// * Signature — `borrow<ctx>` in, `list<requested-grant>` out, per
    ///   the wave-11 widened FC-0009 authorize world.
    /// * Call — `ctx.cookie-id()` returns a 32-byte canonical FC-0002
    ///   id (the cookie the runtime is currently verifying).
    /// * Copy — `memory.copy` moves the 32-byte payload into the
    ///   already-allocated `component-id` slab inside the return area.
    /// * Drop — the borrowed ctx handle is dropped before the guest
    ///   returns, satisfying the canonical-ABI ownership rule for
    ///   `borrow<T>` params.
    ///
    /// # Byte determinism
    ///
    /// The emitted component bytes depend only on `grant`; two calls
    /// with byte-identical specs return byte-identical component
    /// bytes.
    pub fn authorize_ok_uses_cookie_id(
        grant: &RequestedGrantSpec,
    ) -> Result<Vec<u8>, TestingError> {
        let layout = wat_templates::authorize_ok_layout(std::slice::from_ref(grant));
        let cid_ptr = wat_templates::first_grant_component_id_ptr(&layout);
        let wat = wat_templates::authorize_module_wat_uses_cookie_id(&layout, cid_ptr);
        WasmFixture::from_wat_and_wit(&wat, wat_templates::PHASE6_WIT, "authorize-guest")
            .map(|f| f.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use fc_artifact::Envelope;

    fn test_issuer() -> Principal {
        Principal::did_web("auth.example.com")
    }

    fn test_signer() -> StubSigner {
        StubSigner::ed25519(Principal::did_web("signer.example.com"))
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
        let s = StubSigner::ed25519(Principal::did_key("z6MkExample"));
        assert_eq!(s.algorithm, Algorithm::EdDSA);
        assert!(s.kid.is_empty());
        assert_eq!(s.principal, Principal::did_key("z6MkExample"));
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

    // ── Delegation fixtures ─────────────────────────────────────────

    use fc_issuer::Signer as _;
    use fc_signature::{PublicKey, SignatureTable};

    /// Convert an `fc_manifest::Principal` (an open `(scheme, value)`
    /// struct per FC-0021) into the corresponding
    /// `fc_signature::Principal` (still a closed FC-0006 enum). Only the
    /// four historical schemes have signature-layer analogues; any other
    /// scheme is a test-side wiring mistake and panics loudly so the
    /// broken case is easy to locate.
    fn to_sig_principal(p: &Principal) -> fc_signature::Principal {
        match p.scheme.as_str() {
            "did:web" => fc_signature::Principal::DidWeb(p.value.clone()),
            "did:key" => fc_signature::Principal::DidKey(p.value.clone()),
            "spiffe" => fc_signature::Principal::Spiffe(p.value.clone()),
            "opaque" => fc_signature::Principal::Opaque(p.value.clone()),
            // TODO: `fc_signature::Principal` is still a closed
            // four-variant enum, so any scheme outside the FC-0003
            // default set has no signature-layer analogue to emit. If
            // that enum is ever opened up (or replaced with an open
            // `(scheme, value)` shape mirroring `fc_manifest::Principal`),
            // extend this mapping. Until then a test constructing a
            // `Principal` with an unknown scheme is a wiring mistake.
            other => panic!(
                "to_sig_principal: no fc_signature::Principal variant for scheme `{other}` — the enum is still closed to the four wave-1 defaults",
            ),
        }
    }

    #[test]
    fn delegate_pair_deterministic_produces_byte_identical_envelopes() {
        // The defining property of the helper — two `build()` calls
        // with byte-identical inputs return byte-identical envelopes.
        // Ed25519 signatures are RFC 8032 §5.1.6 deterministic, so this
        // holds down to the last COSE_Signature byte.
        let a = DelegatePair::build(
            [0x11; 32],
            Principal::did_web("parent.example.com"),
            [0x22; 32],
            Principal::did_web("delegate.example.com"),
        )
        .expect("build a");
        let b = DelegatePair::build(
            [0x11; 32],
            Principal::did_web("parent.example.com"),
            [0x22; 32],
            Principal::did_web("delegate.example.com"),
        )
        .expect("build b");
        assert_eq!(a.parent_envelope, b.parent_envelope);
        assert_eq!(a.delegate_envelope, b.delegate_envelope);
        assert_eq!(a.parent_cookie_id, b.parent_cookie_id);
        assert_eq!(a.delegate_cookie_id, b.delegate_cookie_id);
    }

    #[test]
    fn delegate_pair_parent_cookie_id_appears_in_delegate_delegation_record() {
        // The delegate's manifest.delegation.parent MUST equal the
        // parent's cookie id — otherwise `fc_issuer::issue_delegate`
        // would have refused to sign, but this test locks in that the
        // fixture wires it correctly rather than relying on the issuer
        // to catch a mistake.
        let pair = DelegatePair::deterministic().expect("deterministic");
        let record = pair
            .delegate_manifest
            .delegation
            .as_ref()
            .expect("delegate manifest carries a delegation record");
        assert_eq!(record.parent, pair.parent_cookie_id);
        assert_eq!(record.depth, Some(1));
        assert!(record.via.is_empty());
    }

    #[test]
    fn delegate_pair_envelope_parses() {
        // Both envelopes must survive framing + COSE_Sign parsing.
        // This is the "well-formed on the wire" assertion — downstream
        // tests that hand the envelope to `fc_verify` want to know the
        // fixture at least clears the framing gate.
        let pair = DelegatePair::deterministic().expect("deterministic");
        for envelope in [&pair.parent_envelope, &pair.delegate_envelope] {
            let env = Envelope::parse(envelope).expect("envelope parses");
            assert_eq!(env.version, fc_artifact::ENVELOPE_VERSION_1);
            let table = SignatureTable::parse(&env.cose_sign_bytes)
                .expect("cose parses");
            assert_eq!(table.entries.len(), 1);
        }
    }

    #[test]
    fn delegate_pair_signers_expose_public_keys_for_trust_lists() {
        // Both signers must expose a `PublicKey::Ed25519` variant with
        // non-empty bytes — the shape a trust list is expected to hold.
        let pair = DelegatePair::deterministic().expect("deterministic");
        match pair.parent_signer.public_key() {
            PublicKey::Ed25519(k) => assert!(k.iter().any(|&b| b != 0), "parent public key is non-empty"),
            other => panic!("expected Ed25519 public key, got {other:?}"),
        }
        match pair.delegate_signer.public_key() {
            PublicKey::Ed25519(k) => assert!(k.iter().any(|&b| b != 0), "delegate public key is non-empty"),
            other => panic!("expected Ed25519 public key, got {other:?}"),
        }
        // And the two public keys are distinct (different seeds → different keys).
        assert_ne!(
            pair.parent_signer.public_key_bytes(),
            pair.delegate_signer.public_key_bytes(),
        );
    }

    #[test]
    fn delegate_chain_depth_2_produces_expected_shape() {
        // depth = 2 → 1 root + 2 delegates = 3 envelopes. Leaf carries
        // depth = Some(2).
        let chain = DelegateChain::deterministic(2).expect("build");
        assert_eq!(chain.envelopes.len(), 3);
        assert_eq!(chain.cookie_ids.len(), 3);
        assert_eq!(chain.signers.len(), 3);
        assert_eq!(chain.leaf, *chain.envelopes.last().unwrap());

        // Round-trip the leaf and inspect its delegation depth.
        let env = Envelope::parse(&chain.leaf).expect("leaf envelope parses");
        let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose parses");
        let leaf_manifest =
            Manifest::parse_canonical(&table.payload).expect("leaf manifest parses");
        let record = leaf_manifest
            .delegation
            .expect("leaf carries a delegation record");
        assert_eq!(record.depth, Some(2));
    }

    #[test]
    fn delegate_chain_depth_5_shape() {
        // depth = 5 → envelopes.len() == 6 and the leaf delegation
        // depth is 5. Root cookie carries no delegation record.
        let chain = DelegateChain::deterministic(5).expect("build");
        assert_eq!(chain.envelopes.len(), 6);
        assert_eq!(chain.cookie_ids.len(), 6);
        assert_eq!(chain.signers.len(), 6);

        // Root has no delegation record.
        let root_env = Envelope::parse(&chain.envelopes[0]).expect("root envelope parses");
        let root_table =
            SignatureTable::parse(&root_env.cose_sign_bytes).expect("cose parses");
        let root_manifest =
            Manifest::parse_canonical(&root_table.payload).expect("root manifest parses");
        assert!(root_manifest.delegation.is_none());

        // Leaf carries depth = Some(5).
        let leaf_env = Envelope::parse(&chain.leaf).expect("leaf envelope parses");
        let leaf_table =
            SignatureTable::parse(&leaf_env.cose_sign_bytes).expect("cose parses");
        let leaf_manifest =
            Manifest::parse_canonical(&leaf_table.payload).expect("leaf manifest parses");
        let record = leaf_manifest
            .delegation
            .expect("leaf carries a delegation record");
        assert_eq!(record.depth, Some(5));
    }

    #[test]
    fn delegate_chain_each_link_verifies_via_signature() {
        // Every envelope in the chain must:
        //  (a) carry an fc.signer header equal to the corresponding
        //      signer's principal, and
        //  (b) cryptographically verify under that signer's public key.
        // (b) is the strong assertion — it exercises the entire Ed25519
        // sign/verify pipeline end-to-end for every level of the chain.
        let chain = DelegateChain::deterministic(3).expect("build");
        let aad = fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1);
        for (i, (envelope_bytes, signer)) in
            chain.envelopes.iter().zip(chain.signers.iter()).enumerate()
        {
            let env = Envelope::parse(envelope_bytes)
                .unwrap_or_else(|e| panic!("level {i} envelope parse: {e:?}"));
            let table = SignatureTable::parse(&env.cose_sign_bytes)
                .unwrap_or_else(|e| panic!("level {i} cose parse: {e:?}"));
            assert_eq!(table.entries.len(), 1);
            let expected = to_sig_principal(&signer.signer_principal());
            assert_eq!(
                table.entries[0].signer, expected,
                "level {i} fc.signer does not match signer's principal"
            );
            table
                .verify(&table.entries[0], &aad, &signer.public_key())
                .unwrap_or_else(|e| panic!("level {i} signature must verify: {e:?}"));
        }
    }

    // ── WasmFixture ────────────────────────────────────────────────

    #[test]
    fn wasm_fixture_allow_produces_deterministic_bytes() {
        // The defining property of the pre-built fixtures — two builds
        // of the same fixture must be byte-identical. `wit-component`'s
        // encoder does not inject timestamps, so this holds down to the
        // last component byte.
        let a = WasmFixture::allow().expect("build a");
        let b = WasmFixture::allow().expect("build b");
        assert!(!a.bytes.is_empty(), "allow fixture must produce bytes");
        assert_eq!(a.bytes, b.bytes, "allow fixture bytes must be identical");
        assert_eq!(a.id, b.id, "allow fixture ids must be identical");
    }

    #[test]
    fn wasm_fixture_deny_empty_produces_deterministic_bytes() {
        let a = WasmFixture::deny_empty().expect("build a");
        let b = WasmFixture::deny_empty().expect("build b");
        assert!(!a.bytes.is_empty(), "deny_empty fixture must produce bytes");
        assert_eq!(a.bytes, b.bytes);
        assert_eq!(a.id, b.id);
    }

    #[test]
    fn wasm_fixture_abstain_produces_deterministic_bytes() {
        let a = WasmFixture::abstain().expect("build a");
        let b = WasmFixture::abstain().expect("build b");
        assert!(!a.bytes.is_empty(), "abstain fixture must produce bytes");
        assert_eq!(a.bytes, b.bytes);
        assert_eq!(a.id, b.id);
    }

    #[test]
    fn wasm_fixture_trap_produces_deterministic_bytes() {
        let a = WasmFixture::trap().expect("build a");
        let b = WasmFixture::trap().expect("build b");
        assert!(!a.bytes.is_empty(), "trap fixture must produce bytes");
        assert_eq!(a.bytes, b.bytes);
        assert_eq!(a.id, b.id);
    }

    #[test]
    fn wasm_fixture_id_is_sha256_of_bytes() {
        // The advertised `id = SHA-256(bytes)` contract. Recomputing the
        // digest directly must match the value the fixture stashed. This
        // is what lets downstream tests key a component bag by `.id`
        // and later recover the component from a `.fc` envelope by
        // hashing `.bytes` back.
        let f = WasmFixture::allow().expect("build allow");
        let mut h = Sha256::new();
        h.update(&f.bytes);
        let expected: [u8; 32] = h.finalize().into();
        assert_eq!(
            f.id, expected,
            "WasmFixture::id must equal SHA-256 of WasmFixture::bytes"
        );
        // And the same digest fc-artifact computes via its public helper.
        assert_eq!(f.id, fc_artifact::component_id(&f.bytes));
    }

    #[test]
    fn wasm_fixture_from_wat_and_wit_accepts_arbitrary_worlds() {
        // A tiny WIT world that exports a primitive-returning function.
        // Nothing FC-0004 about it — the point is to prove
        // `from_wat_and_wit` is not hard-wired to the verifier world.
        let wit = r#"
package example:demo@0.1.0;

world minimal {
    export run: func() -> u32;
}
"#;
        let wat = r#"
(module
  (memory (export "memory") 1)
  (func (export "run") (result i32)
    i32.const 42))
"#;
        let f = WasmFixture::from_wat_and_wit(wat, wit, "minimal").expect("build");
        assert!(!f.bytes.is_empty(), "arbitrary-world fixture must produce bytes");
        // Determinism holds for arbitrary WITs too.
        let g = WasmFixture::from_wat_and_wit(wat, wit, "minimal").expect("build b");
        assert_eq!(f.bytes, g.bytes);
        assert_eq!(f.id, g.id);
    }

    #[test]
    fn wasm_fixture_from_wat_and_wit_wat_error() {
        // Broken WAT must surface as TestingError::Wat with the wat
        // crate's diagnostic preserved — downstream test authors rely on
        // that message to figure out which WAT literal is wrong.
        let wit = r#"
package example:demo@0.1.0;
world minimal { export run: func() -> u32; }
"#;
        let broken_wat = "(module (this is not wat";
        match WasmFixture::from_wat_and_wit(broken_wat, wit, "minimal") {
            Err(TestingError::Wat(msg)) => assert!(!msg.is_empty()),
            other => panic!("expected Wat error, got {other:?}"),
        }
    }

    #[test]
    fn wasm_fixture_prebuilt_fixtures_differ_from_each_other() {
        // Each pre-built fixture must produce distinct bytes (they
        // differ by exactly one discriminant byte inside the WAT, or by
        // the entire body in the trap case). If two of them coincide,
        // downstream tests that key on `.id` to distinguish them would
        // silently confuse allow-guest with abstain-guest.
        let allow = WasmFixture::allow().expect("build allow");
        let deny = WasmFixture::deny_empty().expect("build deny");
        let abstain = WasmFixture::abstain().expect("build abstain");
        let trap = WasmFixture::trap().expect("build trap");
        for (a, b) in [
            (&allow, &deny),
            (&allow, &abstain),
            (&allow, &trap),
            (&deny, &abstain),
            (&deny, &trap),
            (&abstain, &trap),
        ] {
            assert_ne!(a.id, b.id, "distinct fixtures must have distinct ids");
            assert_ne!(a.bytes, b.bytes, "distinct fixtures must have distinct bytes");
        }
    }

    #[test]
    fn delegate_chain_zero_depth_returns_error_or_just_a_root() {
        // Contract choice locked in: depth = 0 is not an error — it
        // returns a chain of length 1 (just the root), and the root
        // manifest carries no delegation record.
        let chain = DelegateChain::deterministic(0).expect("depth-zero chain builds");
        assert_eq!(chain.envelopes.len(), 1);
        assert_eq!(chain.cookie_ids.len(), 1);
        assert_eq!(chain.signers.len(), 1);
        assert_eq!(chain.leaf, chain.envelopes[0]);

        let env = Envelope::parse(&chain.leaf).expect("root envelope parses");
        let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose parses");
        let manifest =
            Manifest::parse_canonical(&table.payload).expect("root manifest parses");
        assert!(
            manifest.delegation.is_none(),
            "the depth-zero chain root is a root cookie, not a delegate"
        );
    }

    // ── Phase6GuestBuilder ─────────────────────────────────────────

    /// Cheap component-shape validator: run the bytes through
    /// `wasmparser::Parser::new(0).parse_all(...)` and assert every
    /// payload parses without error. This exercises the framing +
    /// section boundaries a wasmtime compile would exercise, without
    /// paying the cranelift + module-instantiation cost.
    fn assert_parses_as_component(bytes: &[u8]) {
        // Bit 12 of byte 4 in the leading module header identifies a
        // component (`\0asm\x0d\0\x01\0` for components vs.
        // `\0asm\x01\0\0\0` for core modules). Verify that shape
        // before handing the bytes to wasmparser so a WAT-only shortcut
        // surfaces here rather than as a downstream lift failure.
        assert!(
            bytes.len() >= 8,
            "component bytes must have a full 8-byte header"
        );
        assert_eq!(&bytes[..4], b"\0asm", "leading magic must be \\0asm");
        let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        // Component-Model preview 2 header carries the layer bit set.
        assert_ne!(
            version & 0x0001_0000,
            0,
            "component header must have layer=1 (found {version:#010x})"
        );

        let parser = wasmparser::Parser::new(0);
        for payload in parser.parse_all(bytes) {
            payload.expect("component bytes must parse cleanly under wasmparser");
        }
    }

    /// Assert that the emitted component's ONLY Phase 6 export is the
    /// interface for the given role. Poking the raw sections keeps this
    /// helper free of wasmtime instantiation while still confirming the
    /// world matches the intent.
    fn assert_component_exports_role(bytes: &[u8], expected_role: &str) {
        let parser = wasmparser::Parser::new(0);
        let mut found: Vec<String> = Vec::new();
        for payload in parser.parse_all(bytes) {
            let payload = payload.expect("component parses");
            if let wasmparser::Payload::ComponentExportSection(reader) = payload {
                for export in reader {
                    let export = export.expect("component export parses");
                    found.push(export.name.name.to_string());
                }
            }
        }
        let expected_name =
            format!("fortunecookie:core/{expected_role}@0.1.0");
        let phase6_roles = ["verify", "produce", "explain", "delegate"];
        assert!(
            found.iter().any(|n| n == &expected_name),
            "expected export `{expected_name}` in {found:?}",
        );
        for role in phase6_roles {
            if role == expected_role {
                continue;
            }
            let name = format!("fortunecookie:core/{role}@0.1.0");
            assert!(
                !found.iter().any(|n| n == &name),
                "did not expect role export `{name}` in {found:?}",
            );
        }
    }

    /// Assert that the emitted component's ONLY Phase 6 export is the
    /// FC-0009 `authorizer` interface. Locks in the world selection
    /// [`Phase6GuestBuilder::authorize_ok`] /
    /// [`Phase6GuestBuilder::authorize_deny`] performs — the resulting
    /// component MUST export `authorizer` and MUST NOT export any of
    /// the four `fortunecookie:core/*` role interfaces.
    fn assert_component_exports_authorize(bytes: &[u8]) {
        let parser = wasmparser::Parser::new(0);
        let mut found: Vec<String> = Vec::new();
        for payload in parser.parse_all(bytes) {
            let payload = payload.expect("component parses");
            if let wasmparser::Payload::ComponentExportSection(reader) = payload {
                for export in reader {
                    let export = export.expect("component export parses");
                    found.push(export.name.name.to_string());
                }
            }
        }
        let expected_name = "fortunecookie:authorization/authorizer@0.1.0".to_string();
        assert!(
            found.iter().any(|n| n == &expected_name),
            "expected export `{expected_name}` in {found:?}",
        );
        for role in ["verify", "produce", "explain", "delegate"] {
            let name = format!("fortunecookie:core/{role}@0.1.0");
            assert!(
                !found.iter().any(|n| n == &name),
                "authorize-only guest MUST NOT export `{name}`; found {found:?}",
            );
        }
    }

    /// Same as [`assert_component_exports_role`] but for the no-role
    /// guest — asserts NO Phase 6 role export appears.
    fn assert_component_exports_no_roles(bytes: &[u8]) {
        let parser = wasmparser::Parser::new(0);
        let mut found: Vec<String> = Vec::new();
        for payload in parser.parse_all(bytes) {
            let payload = payload.expect("component parses");
            if let wasmparser::Payload::ComponentExportSection(reader) = payload {
                for export in reader {
                    let export = export.expect("component export parses");
                    found.push(export.name.name.to_string());
                }
            }
        }
        for role in ["verify", "produce", "explain", "delegate"] {
            let name = format!("fortunecookie:core/{role}@0.1.0");
            assert!(
                !found.iter().any(|n| n == &name),
                "no-role guest MUST NOT export {name}; found {found:?}",
            );
        }
    }

    #[test]
    fn phase6_produce_ok_parses_and_exports_produce() {
        let bytes = Phase6GuestBuilder::produce(&[
            ("phase-6.produce", AttributeValue::Boolean(true)),
            ("phase-6.count", AttributeValue::Integer(42)),
        ])
        .expect("produce guest builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_role(&bytes, "produce");
    }

    #[test]
    fn phase6_produce_ok_is_byte_deterministic() {
        let a = Phase6GuestBuilder::produce(&[(
            "phase-6.produce",
            AttributeValue::Boolean(true),
        )])
        .expect("build a");
        let b = Phase6GuestBuilder::produce(&[(
            "phase-6.produce",
            AttributeValue::Boolean(true),
        )])
        .expect("build b");
        assert_eq!(
            a, b,
            "byte-identical inputs must produce byte-identical component bytes"
        );
    }

    #[test]
    fn phase6_produce_err_parses_and_exports_produce() {
        let bytes = Phase6GuestBuilder::produce_err(Explanation {
            summary: "produce failed".into(),
            details: Vec::new(),
        })
        .expect("produce_err guest builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_role(&bytes, "produce");
    }

    #[test]
    fn phase6_explain_ok_parses_and_exports_explain() {
        let bytes = Phase6GuestBuilder::explain_ok(
            "phase-6-explain-ok",
            Some(ExplanationDetail {
                component: "verifier".into(),
                severity: fc_context::Severity::Info,
                message: "hello".into(),
            }),
        )
        .expect("explain_ok builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_role(&bytes, "explain");
    }

    #[test]
    fn phase6_explain_ok_no_details_parses() {
        let bytes = Phase6GuestBuilder::explain_ok("empty-details", None)
            .expect("explain_ok with no detail builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_role(&bytes, "explain");
    }

    #[test]
    fn phase6_explain_err_parses_and_exports_explain() {
        let bytes = Phase6GuestBuilder::explain_err(Explanation {
            summary: "explain failed".into(),
            details: Vec::new(),
        })
        .expect("explain_err builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_role(&bytes, "explain");
    }

    #[test]
    fn phase6_delegate_ok_empty_parses_and_exports_delegate() {
        // The "empty" DelegationResult is the canonical
        // parent-not-permitted baseline — permitted-signers = [] and
        // every other list empty. Locking in that the layout writer
        // handles the all-zero case unlocks the same shape as the
        // other role helpers.
        let bytes = Phase6GuestBuilder::delegate_ok(DelegationResult::default())
            .expect("delegate_ok builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_role(&bytes, "delegate");
    }

    #[test]
    fn phase6_delegate_ok_populated_parses() {
        // A representative non-empty DelegationResult — one signer,
        // depth = 2, expires-at set. Exercises every non-trivial
        // layout writer (variant with string payload, u32, option<s64>)
        // without stressing every collection.
        let bytes = Phase6GuestBuilder::delegate_ok(DelegationResult {
            permitted_signers: vec![GuestPrincipal::DidWeb("child.example.com".into())],
            permitted_depth: 2,
            expires_at: Some(1_800_000_000),
            ..DelegationResult::default()
        })
        .expect("delegate_ok populated builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_role(&bytes, "delegate");
    }

    #[test]
    fn phase6_delegate_err_parses_and_exports_delegate() {
        let bytes = Phase6GuestBuilder::delegate_err(Explanation {
            summary: "delegate failed".into(),
            details: Vec::new(),
        })
        .expect("delegate_err builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_role(&bytes, "delegate");
    }

    #[test]
    fn phase6_verify_only_allow_parses_and_exports_verify() {
        let bytes = Phase6GuestBuilder::verify_only_allow().expect("verify_only_allow builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_role(&bytes, "verify");
    }

    #[test]
    fn phase6_verify_wide_allow_parses_and_declares_all_wide_world_exports() {
        // The wide `verifier` world declares four Phase 6 role exports at
        // the world level (verify, produce, explain, delegate). A
        // wide-world guest MUST cover every one — wit-component's
        // validate pass rejects a core module whose exports don't match
        // the world's exports. This locks in that
        // Phase6GuestBuilder::verify_wide_allow satisfies that
        // constraint by declaring stubs for the three unused roles.
        //
        // We assert directly on the component's export section rather
        // than instantiating under wasmtime — parsing sections keeps
        // this test wasmtime-free (verify_wide_allow's callers are the
        // ones that pay for wasmtime instantiation) while still catching
        // any world / export drift.
        let bytes = Phase6GuestBuilder::verify_wide_allow().expect("verify_wide_allow builds");
        assert_parses_as_component(&bytes);

        let parser = wasmparser::Parser::new(0);
        let mut found: Vec<String> = Vec::new();
        for payload in parser.parse_all(&bytes) {
            let payload = payload.expect("component parses");
            if let wasmparser::Payload::ComponentExportSection(reader) = payload {
                for export in reader {
                    let export = export.expect("component export parses");
                    found.push(export.name.name.to_string());
                }
            }
        }
        for role in ["verify", "produce", "explain", "delegate"] {
            let name = format!("fortunecookie:core/{role}@0.1.0");
            assert!(
                found.iter().any(|n| n == &name),
                "wide-world verify guest MUST declare export `{name}`; found {found:?}",
            );
        }

        // Determinism: mirror the other Phase 6 helpers' contract.
        let again =
            Phase6GuestBuilder::verify_wide_allow().expect("verify_wide_allow builds twice");
        assert_eq!(
            bytes, again,
            "verify_wide_allow must be byte-deterministic across calls"
        );
    }

    /// Build a "wide" verifier guest whose core module implements all
    /// four FC-0005 Phase 6 role exports (`verify`, `produce`, `explain`,
    /// `delegate`) as trivial `i32.const 0` stubs, then wrap it under
    /// the wide `verifier` world declared in `wit/core/world.wit`.
    ///
    /// This is the counterpart the
    /// [`phase6_verify_only_allow_component_is_smaller_than_wide_verifier`]
    /// regression guard compares [`Phase6GuestBuilder::verify_only_allow`]
    /// against. Kept inline in the test module (rather than exposed as
    /// a public helper) because the returned component is not actually
    /// callable at runtime — the stub exports return a bare pointer
    /// with no valid canonical-ABI payload behind it — and the only
    /// caller is the size-comparison test below.
    ///
    /// wit-component's `validate(true)` pass only checks that the core
    /// module's export **signatures** match the world's export
    /// signatures; it does not execute the exports or reason about the
    /// memory they scribble into. The `(i32) (result i32)` signature is
    /// what every Phase 6 export lifts to under the canonical ABI, so
    /// the encoder happily accepts the stubs and emits the wide-world
    /// component we need for the comparison.
    fn wide_verifier_all_roles_stub_bytes() -> Vec<u8> {
        // Every export drops the borrowed ctx handle (canonical-ABI
        // requirement for `borrow<T>` params) and returns `i32.const 0`
        // as the return-area pointer. The bytes at offset 0 have no
        // meaningful layout; wit-component validate only cares about
        // the signature.
        let wat = r#"
(module
  (import "fortunecookie:types/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 65536)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    i32.const 0)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
  (func (export "fortunecookie:core/produce@0.1.0#produce") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    i32.const 0)
  (func (export "cabi_post_fortunecookie:core/produce@0.1.0#produce") (param i32))
  (func (export "fortunecookie:core/explain@0.1.0#explain") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    i32.const 0)
  (func (export "cabi_post_fortunecookie:core/explain@0.1.0#explain") (param i32))
  (func (export "fortunecookie:core/delegate@0.1.0#delegate") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    i32.const 0)
  (func (export "cabi_post_fortunecookie:core/delegate@0.1.0#delegate") (param i32))
  ;; FC-0009 wave-10 widening — authorize now takes `borrow<ctx>` in
  ;; the same shape the other role exports do; drop the borrowed
  ;; handle before returning to satisfy the canonical-ABI ownership
  ;; rule for `borrow<T>`.
  (func (export "fortunecookie:authorization/authorizer@0.1.0#authorize") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    i32.const 0)
  (func (export "cabi_post_fortunecookie:authorization/authorizer@0.1.0#authorize") (param i32))
)
"#;
        WasmFixture::from_wat_and_wit_dir(wat, std::path::Path::new(WIT_CORE_DIR), "verifier")
            .expect("wide verifier fixture builds")
            .bytes
    }

    #[test]
    fn phase6_verify_only_allow_component_is_smaller_than_wide_verifier() {
        // The whole point of the `verifier-verify-only` alias world is
        // that a hand-authored verify-only guest carries strictly less
        // world-level export metadata than the same guest wrapped under
        // the wide `verifier` world — the wide world declares four Phase
        // 6 role exports at the world level, so a component targeting it
        // pays the metadata cost for all four regardless of which ones
        // the guest actually implements.
        //
        // This test locks in the direction of that inequality. The exact
        // byte delta will drift as wit-component's encoder changes; only
        // the sign matters.
        let narrow_bytes =
            Phase6GuestBuilder::verify_only_allow().expect("narrow verify-only builds");
        let wide_bytes = wide_verifier_all_roles_stub_bytes();

        assert!(
            narrow_bytes.len() < wide_bytes.len(),
            "verifier-verify-only world component ({} bytes) must be strictly \
             smaller than the wide verifier world component ({} bytes); delta \
             = {} bytes",
            narrow_bytes.len(),
            wide_bytes.len(),
            (wide_bytes.len() as isize) - (narrow_bytes.len() as isize),
        );
        eprintln!(
            "phase6_verify_only_allow_component_is_smaller_than_wide_verifier: \
             narrow={} bytes, wide={} bytes, delta={} bytes",
            narrow_bytes.len(),
            wide_bytes.len(),
            wide_bytes.len() - narrow_bytes.len(),
        );
    }

    #[test]
    fn phase6_no_role_guest_parses_and_exports_nothing() {
        let bytes = Phase6GuestBuilder::no_role_guest().expect("no_role_guest builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_no_roles(&bytes);
    }

    // ── Phase6GuestBuilder authorize helpers ────────────────────────

    /// A canned `RequestedGrantSpec` used by several of the authorize
    /// tests below. Distinct-enough component id + interface id +
    /// operations set that a downstream `execute_authorize` round-trip
    /// can assert every field independently.
    fn sample_grant_spec() -> RequestedGrantSpec {
        RequestedGrantSpec {
            component_id: [0xA5u8; 32],
            interface: InterfaceIdSpec::new("wasi", "filesystem", "types", "0.2.3"),
            resource: Some("descriptor".into()),
            operations: vec!["read".into(), "stat".into()],
            constraints: Vec::new(),
            expires_at: Some(1_800_003_600),
        }
    }

    #[test]
    fn phase6_authorize_ok_empty_parses_and_exports_authorizer() {
        // The empty grant list is the canonical baseline — locks in
        // that the layout writer handles the `list.ptr = 0, len = 0`
        // encoding without any array-slot allocations.
        let bytes = Phase6GuestBuilder::authorize_ok(&[])
            .expect("authorize_ok(empty) builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_authorize(&bytes);
    }

    #[test]
    fn phase6_authorize_ok_one_grant_parses_and_exports_authorizer() {
        // A representative single-grant fixture. Exercises every field
        // in the wave-11 widened `requested-grant` record:
        // component-id (list<u8> of exactly 32), interface-id (four
        // string headers), resource = Some (option<string> = some),
        // operations = non-empty list<string>, and expires-at = Some
        // (option<posix-time> = some).
        let bytes = Phase6GuestBuilder::authorize_ok(&[sample_grant_spec()])
            .expect("authorize_ok(one) builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_authorize(&bytes);
    }

    #[test]
    fn phase6_authorize_ok_multiple_grants_parses() {
        // Two grants back-to-back exercises the array stride at
        // REQUESTED_GRANT_SIZE * i and the deterministic ordering guest
        // callers rely on. The two specs differ in operations so a
        // downstream lift can distinguish them without extra hashing.
        let a = sample_grant_spec();
        let mut b = sample_grant_spec();
        b.operations = vec!["read".into()];
        b.component_id = [0x5Au8; 32];
        let bytes = Phase6GuestBuilder::authorize_ok(&[a, b])
            .expect("authorize_ok(two) builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_authorize(&bytes);
    }

    #[test]
    fn phase6_authorize_ok_is_byte_deterministic() {
        let a = Phase6GuestBuilder::authorize_ok(&[sample_grant_spec()])
            .expect("build a");
        let b = Phase6GuestBuilder::authorize_ok(&[sample_grant_spec()])
            .expect("build b");
        assert_eq!(
            a, b,
            "byte-identical inputs must produce byte-identical component bytes",
        );
    }

    #[test]
    fn phase6_authorize_deny_parses_and_exports_authorizer() {
        let bytes = Phase6GuestBuilder::authorize_deny(Explanation {
            summary: "authorize refused".into(),
            details: Vec::new(),
        })
        .expect("authorize_deny builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_authorize(&bytes);
    }

    #[test]
    fn phase6_authorize_deny_is_byte_deterministic() {
        let a = Phase6GuestBuilder::authorize_deny(Explanation::default())
            .expect("build a");
        let b = Phase6GuestBuilder::authorize_deny(Explanation::default())
            .expect("build b");
        assert_eq!(a, b, "authorize_deny must be byte-deterministic");
    }

    /// A canned [`RequestedGrantSpecRaw`] used by several of the
    /// authorize_ok_raw tests below. Every field but `component` is
    /// populated so the layout writer's non-component-id offsets are
    /// exercised too.
    fn sample_grant_spec_raw() -> RequestedGrantSpecRaw {
        RequestedGrantSpecRaw {
            component: vec![0xA5u8; 32],
            interface: InterfaceIdSpec::new("wasi", "filesystem", "types", "0.2.3"),
            resource: Some("descriptor".into()),
            operations: vec!["read".into(), "stat".into()],
            constraints: Vec::new(),
            expires_at: Some(1_800_003_600),
        }
    }

    #[test]
    fn phase6_authorize_ok_raw_short_component_id_parses_and_exports_authorizer() {
        // A 16-byte component id — half the FC-0002 canonical width. The
        // runtime's `component_id_from_wit(_, "authorize.component-id")`
        // guard will reject it downstream, but the emitted component
        // MUST still parse cleanly and declare exactly the wave-11
        // `authorizer` export. That is the whole point of the raw
        // helper: put a well-formed component on the wire whose only
        // defect is a wrong-length component-id, so guard-tests can
        // observe the guard firing rather than a parse failure.
        let mut spec = sample_grant_spec_raw();
        spec.component = vec![0xA5u8; 16];
        let bytes = Phase6GuestBuilder::authorize_ok_raw(&[spec])
            .expect("authorize_ok_raw(short) builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_authorize(&bytes);
    }

    #[test]
    fn phase6_authorize_ok_raw_canonical_component_id_parses_and_exports_authorizer() {
        // Canonical 32-byte width — the raw helper MUST accept the
        // canonical case too. Otherwise callers who want to mix
        // canonical and non-canonical grants in one guest could not
        // reach for authorize_ok_raw without also fabricating a
        // separate authorize_ok call.
        let bytes = Phase6GuestBuilder::authorize_ok_raw(&[sample_grant_spec_raw()])
            .expect("authorize_ok_raw(canonical) builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_authorize(&bytes);
    }

    #[test]
    fn phase6_authorize_ok_raw_long_component_id_parses_and_exports_authorizer() {
        // A 40-byte component id — 8 bytes past canonical. Trips the
        // runtime's length guard on the OPPOSITE side of the 32-byte
        // boundary from the 16-byte short case above. The emitted
        // component MUST still parse and declare the authorizer export.
        let mut spec = sample_grant_spec_raw();
        spec.component = vec![0xA5u8; 40];
        let bytes = Phase6GuestBuilder::authorize_ok_raw(&[spec])
            .expect("authorize_ok_raw(long) builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_authorize(&bytes);
    }

    #[test]
    fn phase6_authorize_ok_raw_is_byte_deterministic() {
        // Same contract as authorize_ok: byte-identical raw inputs must
        // produce byte-identical component bytes.
        let a = Phase6GuestBuilder::authorize_ok_raw(&[sample_grant_spec_raw()])
            .expect("build a");
        let b = Phase6GuestBuilder::authorize_ok_raw(&[sample_grant_spec_raw()])
            .expect("build b");
        assert_eq!(
            a, b,
            "byte-identical raw inputs must produce byte-identical component bytes",
        );
    }

    #[test]
    fn phase6_authorize_ok_raw_empty_parses_and_exports_authorizer() {
        // The empty grant list is the canonical baseline — the raw
        // helper must handle the `list.ptr = 0, len = 0` encoding the
        // same way authorize_ok does.
        let bytes = Phase6GuestBuilder::authorize_ok_raw(&[])
            .expect("authorize_ok_raw(empty) builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_authorize(&bytes);
    }

    #[test]
    fn phase6_authorize_ok_uses_cookie_id_parses_and_exports_authorizer() {
        // Builds a guest that will copy ctx.cookie-id() over the
        // baked-in component-id. The bytes must (a) parse as a valid
        // component and (b) declare exactly the wave-11 authorizer
        // export. The runtime round-trip lives in
        // `tests/phase6_integration.rs`.
        let bytes = Phase6GuestBuilder::authorize_ok_uses_cookie_id(&sample_grant_spec())
            .expect("authorize_ok_uses_cookie_id builds");
        assert_parses_as_component(&bytes);
        assert_component_exports_authorize(&bytes);
    }

    #[test]
    fn phase6_authorize_ok_uses_cookie_id_is_byte_deterministic() {
        let a = Phase6GuestBuilder::authorize_ok_uses_cookie_id(&sample_grant_spec())
            .expect("build a");
        let b = Phase6GuestBuilder::authorize_ok_uses_cookie_id(&sample_grant_spec())
            .expect("build b");
        assert_eq!(
            a, b,
            "authorize_ok_uses_cookie_id must be byte-deterministic",
        );
    }

    // ── ManifestBuilder delegation_constraints (wave 13 FC-0009) ────

    #[test]
    fn manifest_builder_with_delegation_constraint_appends_under_interface() {
        // The wave-13 `with_delegation_constraint` setter appends a
        // single narrowing constraint under `wasi:filesystem/types@0.2.3`
        // — the canonical single-constraint fixture the task calls out
        // (root = /allowed). The manifest's `delegation_constraints`
        // must round-trip through canonical CBOR unchanged.
        let iface = InterfaceId::new("wasi", "filesystem", "types", "0.2.3");
        let manifest = ManifestBuilder::new(test_issuer())
            .issued(1_800_000_000)
            .with_delegation_constraint(
                iface.clone(),
                Constraint::StringValue("root".into(), "/allowed".into()),
            )
            .build();

        // Structural: the map has exactly one interface, with exactly
        // one constraint under it.
        assert_eq!(manifest.delegation_constraints.len(), 1);
        assert_eq!(
            manifest.delegation_constraints.get(&iface).map(Vec::len),
            Some(1),
        );
        assert_eq!(
            manifest.delegation_constraints.get(&iface).unwrap()[0],
            Constraint::StringValue("root".into(), "/allowed".into()),
        );

        // Wire: canonical CBOR round-trip preserves the field. Compare
        // the map exactly — a single constraint under a single interface
        // trivially matches the encode-side (kind, key) sort order.
        let bytes = manifest.write().expect("canonical encode");
        let round = Manifest::parse_canonical(&bytes).expect("canonical decode");
        assert_eq!(
            manifest.delegation_constraints, round.delegation_constraints,
            "delegation_constraints must survive canonical CBOR round-trip",
        );
        // And a second encode is byte-identical — the sort at encode
        // time is deterministic regardless of input Vec order.
        let bytes2 = round.write().expect("re-encode");
        assert_eq!(bytes, bytes2, "canonical CBOR must be byte-stable");
    }

    #[test]
    fn manifest_builder_with_delegation_constraint_chains_under_same_interface() {
        // Chaining `with_delegation_constraint` twice under the same
        // interface appends into the same bucket rather than
        // overwriting. Locks in the "append, don't replace" contract
        // documented on the setter.
        let iface = InterfaceId::new("wasi", "filesystem", "types", "0.2.3");
        let manifest = ManifestBuilder::new(test_issuer())
            .with_delegation_constraint(
                iface.clone(),
                Constraint::StringValue("root".into(), "/allowed".into()),
            )
            .with_delegation_constraint(
                iface.clone(),
                Constraint::BooleanValue("follow-symlinks".into(), false),
            )
            .build();
        let bucket = manifest
            .delegation_constraints
            .get(&iface)
            .expect("interface bucket present");
        assert_eq!(bucket.len(), 2, "both chained constraints must be present");
        assert_eq!(
            bucket[0],
            Constraint::StringValue("root".into(), "/allowed".into()),
        );
        assert_eq!(
            bucket[1],
            Constraint::BooleanValue("follow-symlinks".into(), false),
        );
    }

    #[test]
    fn manifest_builder_delegation_constraints_batch_setter_installs_all_entries() {
        // The `delegation_constraints(entries)` batch setter is the
        // many-at-once path for tests that want to pin a map in one
        // shot. Locks in that every entry lands under its interface and
        // survives canonical round-trip.
        let fs_iface = InterfaceId::new("wasi", "filesystem", "types", "0.2.3");
        let http_iface = InterfaceId::new("wasi", "http", "types", "0.2.3");
        let manifest = ManifestBuilder::new(test_issuer())
            .delegation_constraints(vec![
                (
                    fs_iface.clone(),
                    vec![Constraint::StringValue("root".into(), "/allowed".into())],
                ),
                (
                    http_iface.clone(),
                    vec![Constraint::IntegerValue("max-body-bytes".into(), 4_096)],
                ),
            ])
            .build();
        assert_eq!(manifest.delegation_constraints.len(), 2);
        assert_eq!(
            manifest.delegation_constraints.get(&fs_iface).map(Vec::len),
            Some(1),
        );
        assert_eq!(
            manifest.delegation_constraints.get(&http_iface).map(Vec::len),
            Some(1),
        );

        let bytes = manifest.write().expect("canonical encode");
        let round = Manifest::parse_canonical(&bytes).expect("canonical decode");
        assert_eq!(manifest.delegation_constraints, round.delegation_constraints);
    }

    #[test]
    fn manifest_builder_default_delegation_constraints_are_empty() {
        // Backward-compat: a manifest built without touching either
        // setter still has an empty map, matching every ManifestBuilder
        // caller that landed before wave 13.
        let manifest = ManifestBuilder::new(test_issuer()).build();
        assert!(
            manifest.delegation_constraints.is_empty(),
            "default manifest MUST have an empty delegation_constraints map",
        );
    }

    #[test]
    fn phase6_all_helpers_are_byte_deterministic() {
        // Determinism holds across every helper — locking this in
        // guards against wit-component / wat / wit-parser injecting
        // timestamps or nondeterministic ordering in a future minor
        // bump.
        let cases: Vec<(&str, Vec<u8>, Vec<u8>)> = vec![
            (
                "produce_err",
                Phase6GuestBuilder::produce_err(Explanation::default()).unwrap(),
                Phase6GuestBuilder::produce_err(Explanation::default()).unwrap(),
            ),
            (
                "explain_ok",
                Phase6GuestBuilder::explain_ok("sum", None).unwrap(),
                Phase6GuestBuilder::explain_ok("sum", None).unwrap(),
            ),
            (
                "explain_err",
                Phase6GuestBuilder::explain_err(Explanation::default()).unwrap(),
                Phase6GuestBuilder::explain_err(Explanation::default()).unwrap(),
            ),
            (
                "delegate_ok",
                Phase6GuestBuilder::delegate_ok(DelegationResult::default()).unwrap(),
                Phase6GuestBuilder::delegate_ok(DelegationResult::default()).unwrap(),
            ),
            (
                "delegate_err",
                Phase6GuestBuilder::delegate_err(Explanation::default()).unwrap(),
                Phase6GuestBuilder::delegate_err(Explanation::default()).unwrap(),
            ),
            (
                "verify_only_allow",
                Phase6GuestBuilder::verify_only_allow().unwrap(),
                Phase6GuestBuilder::verify_only_allow().unwrap(),
            ),
            (
                "verify_wide_allow",
                Phase6GuestBuilder::verify_wide_allow().unwrap(),
                Phase6GuestBuilder::verify_wide_allow().unwrap(),
            ),
            (
                "no_role_guest",
                Phase6GuestBuilder::no_role_guest().unwrap(),
                Phase6GuestBuilder::no_role_guest().unwrap(),
            ),
            (
                "authorize_ok_empty",
                Phase6GuestBuilder::authorize_ok(&[]).unwrap(),
                Phase6GuestBuilder::authorize_ok(&[]).unwrap(),
            ),
            (
                "authorize_ok_one",
                Phase6GuestBuilder::authorize_ok(&[sample_grant_spec()]).unwrap(),
                Phase6GuestBuilder::authorize_ok(&[sample_grant_spec()]).unwrap(),
            ),
            (
                "authorize_deny",
                Phase6GuestBuilder::authorize_deny(Explanation::default()).unwrap(),
                Phase6GuestBuilder::authorize_deny(Explanation::default()).unwrap(),
            ),
        ];
        for (name, a, b) in cases {
            assert_eq!(a, b, "{name} must be byte-deterministic");
        }
    }
}
