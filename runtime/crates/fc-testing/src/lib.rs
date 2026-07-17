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
use fc_signer_software::Ed25519Signer;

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
            Principal::DidWeb("parent.example.com".into()),
            [0xD2; 32],
            Principal::DidWeb("delegate.example.com".into()),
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
        let root_principal = Principal::DidWeb("chain-0.example.com".into());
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
            let principal = Principal::DidWeb(format!("chain-{i}.example.com"));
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

    // ── Delegation fixtures ─────────────────────────────────────────

    use fc_issuer::Signer as _;
    use fc_signature::{PublicKey, SignatureTable};

    /// Convert an `fc_manifest::Principal` into the corresponding
    /// `fc_signature::Principal`. Kept local to the tests because the
    /// two enums have the same shape but different identities — there's
    /// no From impl between them by design.
    fn to_sig_principal(p: &Principal) -> fc_signature::Principal {
        match p {
            Principal::DidWeb(s) => fc_signature::Principal::DidWeb(s.clone()),
            Principal::DidKey(s) => fc_signature::Principal::DidKey(s.clone()),
            Principal::Spiffe(s) => fc_signature::Principal::Spiffe(s.clone()),
            Principal::Opaque(s) => fc_signature::Principal::Opaque(s.clone()),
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
            Principal::DidWeb("parent.example.com".into()),
            [0x22; 32],
            Principal::DidWeb("delegate.example.com".into()),
        )
        .expect("build a");
        let b = DelegatePair::build(
            [0x11; 32],
            Principal::DidWeb("parent.example.com".into()),
            [0x22; 32],
            Principal::DidWeb("delegate.example.com".into()),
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
}
