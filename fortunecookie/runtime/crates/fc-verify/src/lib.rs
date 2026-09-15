//! FortuneCookie verifier — top-level plumbing.
//!
//! Normative references:
//!
//! * FC-0002 — Artifact Format (envelope framing, canonical CBOR).
//! * FC-0003 — Manifest Schema.
//! * FC-0005 — Runtime Execution Model. This crate implements the
//!   verification prelude Phases 1..5 (parse envelope, parse signature
//!   table, canonical-parse manifest, check trust and time, construct
//!   the execution graph and resolve component bytes). It stops just
//!   before Phase 6 (Execute the authorization graph) — actual
//!   wasmtime instantiation is deferred to a follow-on crate.
//! * FC-0006 — Signature and Evidence Model.
//! * FC-0008 — Component Distribution (the [`Registry`] hook used to
//!   resolve non-embedded components).
//!
//! ## Pipeline
//!
//! [`Verifier::verify`] runs, in order:
//!
//! 1. **Parse envelope framing.** [`fc_artifact::Envelope::parse`]
//!    frames the 5-byte magic + version header, extracts the raw
//!    `COSE_Sign_Tagged` bytes, and asserts every component-bag entry
//!    hashes to its declared id.
//! 2. **Parse the signature table.** [`fc_signature::SignatureTable::parse`]
//!    validates the `COSE_Sign_Tagged` structure and pulls out per-entry
//!    `alg`, `kid`, `fc.signer`, and `fc.issued-at` metadata. The exact
//!    canonical CBOR payload — the bytes the signature covers — is
//!    surfaced as `SignatureTable::payload`.
//! 3. **Canonical-parse the manifest** from `SignatureTable::payload`
//!    via [`fc_manifest::Manifest::parse_canonical`] — never
//!    [`fc_manifest::Manifest::parse`]. Non-canonical bytes are a hard
//!    [`VerifierError::NonCanonicalManifest`] rejection because a lenient
//!    re-encode would let a naive verifier trust bytes that were never
//!    signed. This is FC-0002's "bytes on the wire" rule.
//! 4. **Timing.** With `now` and `skew` from the [`VerifierBuilder`]:
//!
//!    * `issued <= now + skew` (otherwise
//!      [`VerifierError::IssuedInFuture`]);
//!    * if `not_before` is set, `not_before <= now` (otherwise
//!      [`VerifierError::NotYetValid`]);
//!    * if `expires` is set, `expires > now` (otherwise
//!      [`VerifierError::Expired`]).
//!
//!    Timing is checked before trust so a stale or replayed artifact
//!    is rejected on time alone, keeping the audit signal clean.
//! 5. **Trust filter.** For every [`fc_signature::SignatureEntry`],
//!    compare its principal against the union of the builder's
//!    structural trust list ([`VerifierBuilder::trusted_signer`]) and
//!    keyed trust list ([`VerifierBuilder::trusted_signer_key`]) under
//!    structural equality. The indices of matches are stored in
//!    [`Verification::trusted_signers`]. Zero matches is a
//!    [`VerifierError::NoTrustedSignature`].
//!
//!    **Cryptographic verification** runs immediately after the
//!    structural pass and only when the builder gathered at least one
//!    [`VerifierBuilder::trusted_signer_key`] entry. For every entry
//!    already tagged as structurally trusted, if the entry's principal
//!    matches one of the *keyed* trust list's principals, we call
//!    [`fc_signature::SignatureTable::verify`] with the configured
//!    key and the envelope-versioned [`fc_artifact::external_aad`].
//!    Successful entries are recorded in
//!    [`Verification::verified_signatures`]. An empty set when crypto
//!    was required is [`VerifierError::NoVerifiedSignature`] — distinct
//!    from [`VerifierError::NoTrustedSignature`] so a caller can tell
//!    "no principal matched" from "the principal matched but the
//!    signature did not verify against the configured key".
//!
//!    Structural-only trust (no keys configured) remains as a scaffold
//!    escape hatch, kept for callers that have not yet resolved keys
//!    for their trusted signers — see [`VerifierBuilder::trusted_signer`].
//! 6. **Cookie id.** SHA-256 of the same canonical payload bytes we
//!    just parsed. Byte-equal to [`fc_manifest::Manifest::cookie_id`]
//!    when `parse_canonical` succeeded, and cheaper (we already have
//!    the bytes).
//! 7. **Resolve components.** Every `ComponentSource::Embedded`
//!    declaration is looked up in `envelope.component_bag` — an
//!    integrity mismatch is a `fc_artifact::ArtifactError` at parse
//!    time, so anything reaching this step is well-hashed. Non-embedded
//!    declarations are resolved through the injected
//!    [`fc_registry::Registry`], if one was configured. A missing
//!    registry with non-embedded components in the manifest is a
//!    [`VerifierError::Registry`] wrapping [`fc_registry::RegistryError::NotFound`].
//! 8. **Build the graph.** [`fc_graph::Graph::build`] runs FC-0005's
//!    explicit-vs-implicit rules and Kahn scheduling. The result is
//!    projected into an owned [`VerifiedGraph`] — see § Graph
//!    ownership below.
//!
//! The `Verification` returned carries every artifact of the above:
//! the parsed manifest, the signature table, the trust decision, the
//! cookie id, the resolved components, and the graph plumbing.
//!
//! ## Delegation chain verification
//!
//! When a manifest carries a `delegation` record (FC-0007), the
//! pipeline additionally walks the ancestry chain:
//!
//! 1. Cycle detection catches a cookie id that already appeared in
//!    the current walk — a hard [`VerifierError::ChainCycle`]
//!    rejection. Ancestry is content-addressed, so a genuine cycle
//!    requires a SHA-256 collision or a malicious [`ParentSource`].
//! 2. Depth budget from
//!    [`VerifierBuilder::max_delegation_depth`] (default
//!    [`DEFAULT_MAX_DELEGATION_DEPTH`]) — a too-deep chain aborts
//!    before the parent is fetched with
//!    [`VerifierError::ChainTooDeep`].
//! 3. The parent envelope is resolved through
//!    [`VerifierBuilder::parent_source`]; delegates verified without
//!    a parent source configured yield
//!    [`VerifierError::ParentSourceMissing`].
//! 4. The parent envelope is recursively verified against the same
//!    trust policy, clock, skew, registry, and parent source. Any
//!    ancestor failure surfaces as the ancestor's own error variant
//!    with no delegation-specific wrapping — FC-0007's "delegation
//!    never contributes a novel error class" rule.
//! 5. The parent's cookie id must equal the delegate's
//!    `delegation.parent`; a mismatch is
//!    [`VerifierError::ChainHashMismatch`].
//! 6. FC-0007 §Delegation timing: when both sides pin `expires`, the
//!    child's must not exceed the parent's, or
//!    [`VerifierError::ChainExpiresWidens`] fires.
//!
//! The [`Verification`] surfaced to callers exposes the resolved
//! ancestry as two fields — [`Verification::delegation_chain`]
//! (root-first cookie ids, excluding the current cookie) and
//! [`Verification::delegation_depth`] (chain length). Parent
//! [`Verification`]s themselves are dropped after the chain check
//! completes: a caller that needs a parent's manifest can resolve it
//! from its own [`ParentSource`] using the ids in
//! [`Verification::delegation_chain`].
//!
//! Grant intersection, cross-cookie attribute imports, and revocation
//! propagation are FC-0010 / FC-0013 territory and are deliberately
//! *not* enforced here — this crate reports only the chain's
//! cryptographic and structural properties.
//!
//! ## Graph ownership
//!
//! [`fc_graph::Graph`] borrows the [`fc_manifest::Manifest`] it was
//! built from (`Graph<'m>`). We hold the manifest by value inside
//! [`Verification`], and a struct that borrows one of its own fields is
//! notoriously awkward to express in safe Rust.
//!
//! The design note in the task listed three options: `ouroboros`, an
//! owned [`fc_graph::Node`] representation, or "return the graph
//! separately as a structure-of-arrays". We picked the third — the
//! [`VerifiedGraph`] type projects everything the caller needs from
//! [`fc_graph::Graph`] into owned data:
//!
//! * [`VerifiedGraph::topological_order`] — the "would-execute" plan.
//! * [`VerifiedGraph::concurrent_batches`] — Kahn-level batches.
//! * [`VerifiedGraph::verify_order`] — decision-aggregation targets.
//! * [`VerifiedGraph::successors`] and [`VerifiedGraph::in_degree`] —
//!   the adjacency data the runtime needs to fan out execution.
//!
//! No self-referential trickery, no extra dependency, and the runtime
//! keeps the [`fc_manifest::Manifest`] it needs to look up each
//! [`fc_graph::NodeId`]'s [`fc_manifest::ComponentDecl`] alongside the
//! `VerifiedGraph`.

#![deny(missing_docs)]

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};
use thiserror::Error;

use fc_graph::{Graph, NodeId};
use fc_manifest::{ComponentSource, Manifest, Principal};
use fc_principal_resolver::PrincipalResolverRegistry;
use fc_registry::{Registry, RegistryError};
use fc_signature::{PublicKey, SignatureEntry, SignatureTable};
use security_model_core::ModelId;

/// Default clock-skew tolerance applied to `issued` when no explicit
/// value is set on the [`VerifierBuilder`]. Chosen to match typical
/// NTP-loose clocks (a few minutes).
pub const DEFAULT_SKEW_SECONDS: u32 = 300;

/// Default upper bound on the length of a delegation chain (root =
/// depth 0, first delegate = depth 1, ...). Matches FC-0007's
/// recommended default so a runtime that never customises this stays
/// within the RFC.
pub const DEFAULT_MAX_DELEGATION_DEPTH: u32 = 8;

// ─── Parent-cookie resolution ─────────────────────────────────────────────

/// Resolver for parent cookie envelopes.
///
/// Given a parent cookie id (32-byte SHA-256 of the canonical
/// manifest), return the parent envelope bytes. The verifier consults
/// this trait when it walks a delegation chain — see § Delegation
/// chain verification below and FC-0007 §Ancestor resolution.
///
/// Implementations are expected to be content-addressed — the byte
/// string returned SHALL hash to the requested `parent_id`. The
/// verifier does *not* trust the resolver: it re-computes the
/// returned envelope's cookie id and raises
/// [`VerifierError::ChainHashMismatch`] on any drift.
pub trait ParentSource: Send + Sync {
    /// Return the envelope bytes whose cookie id equals `parent_id`,
    /// or a [`ParentSourceError`] if the backend cannot service the
    /// request.
    fn fetch(&self, parent_id: &[u8; 32]) -> Result<Vec<u8>, ParentSourceError>;
}

/// Failure modes surfaced by a [`ParentSource`].
#[derive(Debug, Error)]
pub enum ParentSourceError {
    /// No envelope with the requested cookie id is available to the
    /// backend. The wrapped string is the hex form of the requested
    /// id so callers can render a useful diagnostic.
    #[error("parent {0} not found")]
    NotFound(String),
    /// The backend itself failed (I/O error, permission, transport,
    /// …). The wrapped string is the backend's own error rendered as
    /// a display.
    #[error("parent source backend: {0}")]
    Backend(String),
}

/// A simple in-memory [`ParentSource`] for tests and single-process
/// runtimes.
///
/// The map is content-addressed: [`Self::insert`] computes the
/// SHA-256 cookie id of the supplied envelope bytes and returns it,
/// so every entry structurally satisfies the "hash to key" invariant
/// on which the verifier's chain-hash check relies. Insertion is
/// idempotent — inserting the same bytes twice is harmless.
#[derive(Debug, Default)]
pub struct MemoryParentSource {
    map: Mutex<HashMap<[u8; 32], Vec<u8>>>,
}

impl MemoryParentSource {
    /// Construct an empty [`MemoryParentSource`].
    pub fn new() -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
        }
    }

    /// Store `envelope_bytes` under its own cookie id.
    ///
    /// Returns the SHA-256 of the manifest embedded in the envelope
    /// — the cookie id delegate manifests will name in their
    /// `delegation.parent` field.
    ///
    /// # Panics
    ///
    /// Panics if `envelope_bytes` is not a well-formed `.fc` envelope
    /// (the returned id would be meaningless). Test callers can
    /// count on the panic surfacing a bug in the fixture setup.
    pub fn insert(&mut self, envelope_bytes: Vec<u8>) -> [u8; 32] {
        let id = parent_id_of(&envelope_bytes)
            .expect("MemoryParentSource::insert: envelope bytes are well-formed");
        self.map.lock().unwrap().insert(id, envelope_bytes);
        id
    }
}

impl ParentSource for MemoryParentSource {
    fn fetch(&self, parent_id: &[u8; 32]) -> Result<Vec<u8>, ParentSourceError> {
        match self.map.lock().unwrap().get(parent_id) {
            Some(bytes) => Ok(bytes.clone()),
            None => Err(ParentSourceError::NotFound(hex(parent_id))),
        }
    }
}

/// Compute the cookie id (SHA-256 of the canonical manifest payload
/// signed inside the envelope) for `envelope_bytes`. Used by
/// [`MemoryParentSource::insert`]; kept private because a callers who
/// need this outside the verifier crate should reach for
/// [`fc_manifest::Manifest::cookie_id`] via the manifest, not the
/// envelope.
fn parent_id_of(envelope_bytes: &[u8]) -> Result<[u8; 32], VerifierError> {
    let envelope = fc_artifact::Envelope::parse(envelope_bytes)?;
    let table = SignatureTable::parse(&envelope.cose_sign_bytes)?;
    let mut hasher = Sha256::new();
    hasher.update(&table.payload);
    Ok(hasher.finalize().into())
}

/// A configured verifier.
///
/// Construct via [`Verifier::builder`]; every field is set through
/// [`VerifierBuilder`] and validated at [`VerifierBuilder::build`]
/// time so [`Verifier::verify`] never fails on a policy-shape error.
pub struct Verifier {
    trusted_signers: Vec<Principal>,
    trusted_signer_keys: Vec<(Principal, PublicKey)>,
    registry: Option<Arc<dyn Registry>>,
    parent_source: Option<Arc<dyn ParentSource>>,
    // FC-0021 § Rust API: an optional principal-resolver registry
    // acts as a SECONDARY trust source. When a signature's principal
    // is not in `trusted_signer_keys`, the verifier consults the
    // registered resolver for the principal's scheme, calls
    // `resolve(value)`, and treats the returned key as trust-
    // equivalent for THIS verification. The registry is optional —
    // when absent, verification behaves exactly as it did before
    // wave 22 landed the resolver.
    principal_resolver_registry: Option<Arc<PrincipalResolverRegistry>>,
    max_delegation_depth: u32,
    skew_seconds: u32,
    now: i64,
}

impl std::fmt::Debug for Verifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Only the principals of the keyed trust list are surfaced —
        // the wrapped `PublicKey` is left as its `Debug` impl handles,
        // which is byte-oriented but not secret. Keys we accept here
        // are public by construction, so this is safe.
        f.debug_struct("Verifier")
            .field("trusted_signers", &self.trusted_signers)
            .field("trusted_signer_keys", &self.trusted_signer_keys)
            .field(
                "registry",
                &self.registry.as_ref().map(|_| "<dyn Registry>"),
            )
            .field(
                "parent_source",
                &self.parent_source.as_ref().map(|_| "<dyn ParentSource>"),
            )
            .field(
                "principal_resolver_registry",
                &self
                    .principal_resolver_registry
                    .as_ref()
                    .map(|_| "<PrincipalResolverRegistry>"),
            )
            .field("max_delegation_depth", &self.max_delegation_depth)
            .field("skew_seconds", &self.skew_seconds)
            .field("now", &self.now)
            .finish()
    }
}

/// Fluent builder for [`Verifier`].
///
/// The [`VerifierBuilder::now`] setter is mandatory — a verifier
/// without a clock has no way to enforce `expires` / `not-before`
/// bounds, and silently defaulting to `SystemTime::now()` would make
/// the pipeline non-deterministic for tests and audits. Callers that
/// want wall-clock semantics pass
/// `SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs()` explicitly.
#[derive(Default)]
pub struct VerifierBuilder {
    trusted_signers: Vec<Principal>,
    trusted_signer_keys: Vec<(Principal, PublicKey)>,
    registry: Option<Arc<dyn Registry>>,
    parent_source: Option<Arc<dyn ParentSource>>,
    principal_resolver_registry: Option<Arc<PrincipalResolverRegistry>>,
    max_delegation_depth: Option<u32>,
    skew_seconds: Option<u32>,
    now: Option<i64>,
}

impl std::fmt::Debug for VerifierBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VerifierBuilder")
            .field("trusted_signers", &self.trusted_signers)
            .field("trusted_signer_keys", &self.trusted_signer_keys)
            .field(
                "registry",
                &self.registry.as_ref().map(|_| "<dyn Registry>"),
            )
            .field(
                "parent_source",
                &self.parent_source.as_ref().map(|_| "<dyn ParentSource>"),
            )
            .field(
                "principal_resolver_registry",
                &self
                    .principal_resolver_registry
                    .as_ref()
                    .map(|_| "<PrincipalResolverRegistry>"),
            )
            .field("max_delegation_depth", &self.max_delegation_depth)
            .field("skew_seconds", &self.skew_seconds)
            .field("now", &self.now)
            .finish()
    }
}

impl Verifier {
    /// Start building a verifier.
    pub fn builder() -> VerifierBuilder {
        VerifierBuilder::default()
    }
}

impl VerifierBuilder {
    /// Append a **structural-only** trusted signer principal.
    ///
    /// This is a scaffold escape hatch for callers that have not yet
    /// resolved a public key for `signer`. A signature entry whose
    /// principal matches structurally is treated as trusted, but
    /// [`Verifier::verify`] does *not* run cryptographic verification
    /// on it — the entry appears in [`Verification::trusted_signers`]
    /// but not in [`Verification::verified_signatures`].
    ///
    /// For cryptographic verification, prefer
    /// [`VerifierBuilder::trusted_signer_key`]. Repeating the same
    /// principal is a no-op semantically; duplicates in the list are
    /// harmless.
    pub fn trusted_signer(mut self, signer: Principal) -> Self {
        self.trusted_signers.push(signer);
        self
    }

    /// Append a trusted signer principal *with* the public key that
    /// signs on its behalf.
    ///
    /// Adding at least one keyed entry opts the whole verification into
    /// cryptographic mode: [`Verifier::verify`] then requires that
    /// *some* signature entry both matches a trusted principal and
    /// verifies against a configured key. See § Trust filter in the
    /// crate docs and [`VerifierError::NoVerifiedSignature`].
    ///
    /// The same principal may be added more than once with different
    /// keys (e.g. during key rotation) — the first key that verifies a
    /// given entry wins.
    pub fn trusted_signer_key(mut self, principal: Principal, key: PublicKey) -> Self {
        self.trusted_signer_keys.push((principal, key));
        self
    }

    /// Inject a component registry. Only required when the manifest
    /// contains at least one non-embedded component; embedded-only
    /// manifests verify without a registry configured.
    pub fn registry(mut self, r: Arc<dyn Registry>) -> Self {
        self.registry = Some(r);
        self
    }

    /// Provide a source for resolving parent cookie envelopes.
    ///
    /// Callers who omit this cannot verify delegate cookies;
    /// verification of a delegate cookie without a parent source
    /// returns [`VerifierError::ParentSourceMissing`]. See § Delegation
    /// chain verification in the crate docs and FC-0007 §Ancestor
    /// resolution.
    pub fn parent_source(mut self, source: Arc<dyn ParentSource>) -> Self {
        self.parent_source = Some(source);
        self
    }

    /// Inject a [`PrincipalResolverRegistry`] as a **secondary** trust
    /// source (FC-0021 § Rust API).
    ///
    /// The registry is consulted lazily: when [`Verifier::verify`]
    /// encounters a signature whose principal has NOT been pinned via
    /// [`Self::trusted_signer_key`], it looks up the registered
    /// resolver for the principal's scheme, calls
    /// [`fc_principal_resolver::PrincipalResolver::resolve`], and
    /// treats the returned [`PublicKey`] as trust-equivalent for THIS
    /// verification pass. The resolved key is not persisted onto the
    /// verifier.
    ///
    /// The primary [`Self::trusted_signer_key`] path stays authoritative
    /// — a caller who has an out-of-band key for a principal wins over
    /// the resolver every time. The resolver only runs on principals
    /// the caller has not pinned.
    ///
    /// On resolver error, [`Verifier::verify`] surfaces the failure as
    /// [`VerifierError::UnknownSigner`] with the resolver's cause
    /// carried verbatim in the `cause` field.
    pub fn with_principal_resolver_registry(
        mut self,
        registry: Arc<PrincipalResolverRegistry>,
    ) -> Self {
        self.principal_resolver_registry = Some(registry);
        self
    }

    /// Maximum delegation depth (root = depth 0, first delegate =
    /// depth 1, …). Defaults to [`DEFAULT_MAX_DELEGATION_DEPTH`] when
    /// unset.
    ///
    /// Bounding depth is a denial-of-service defence: chain
    /// verification cost is linear in the chain length because every
    /// ancestor is re-verified from scratch (FC-0007 §Cycles and
    /// depth).
    pub fn max_delegation_depth(mut self, max: u32) -> Self {
        self.max_delegation_depth = Some(max);
        self
    }

    /// Set the clock-skew tolerance applied to `issued`. Defaults to
    /// [`DEFAULT_SKEW_SECONDS`] when unset.
    pub fn skew_seconds(mut self, s: u32) -> Self {
        self.skew_seconds = Some(s);
        self
    }

    /// Set the "now" wall-clock time used for timing checks (POSIX
    /// seconds). Mandatory — see [`VerifierBuilder`].
    pub fn now(mut self, now: i64) -> Self {
        self.now = Some(now);
        self
    }

    /// Finish building the verifier.
    ///
    /// # Errors
    ///
    /// * [`VerifierError::BuilderMissingNow`] if [`Self::now`] was
    ///   never called.
    pub fn build(self) -> Result<Verifier, VerifierError> {
        let now = self.now.ok_or(VerifierError::BuilderMissingNow)?;
        Ok(Verifier {
            trusted_signers: self.trusted_signers,
            trusted_signer_keys: self.trusted_signer_keys,
            registry: self.registry,
            parent_source: self.parent_source,
            principal_resolver_registry: self.principal_resolver_registry,
            max_delegation_depth: self
                .max_delegation_depth
                .unwrap_or(DEFAULT_MAX_DELEGATION_DEPTH),
            skew_seconds: self.skew_seconds.unwrap_or(DEFAULT_SKEW_SECONDS),
            now,
        })
    }
}

/// The output of a successful verification.
///
/// Every field is owned so the caller can hand [`Verification`] to a
/// downstream executor without any lifetime plumbing. See § Graph
/// ownership in the crate docs for how [`VerifiedGraph`] avoids the
/// self-borrow that [`fc_graph::Graph<'m>`] would otherwise impose.
#[derive(Debug)]
pub struct Verification {
    /// The parsed envelope, retained so the caller can hand raw
    /// component bytes back for auditing or re-serialisation.
    pub envelope: fc_artifact::Envelope,
    /// The parsed manifest.
    pub manifest: Manifest,
    /// SHA-256 of the exact canonical payload bytes that were signed
    /// (byte-equal to [`Manifest::cookie_id`]).
    pub cookie_id: [u8; 32],
    /// The parsed signature table.
    pub signatures: SignatureTable,
    /// Indices into [`SignatureTable::entries`] whose principal
    /// matched a trusted signer (structural match against the union of
    /// [`VerifierBuilder::trusted_signer`] and
    /// [`VerifierBuilder::trusted_signer_key`] principals). See §
    /// Trust filter in the crate docs.
    pub trusted_signers: Vec<usize>,
    /// Indices into [`SignatureTable::entries`] that both matched a
    /// trusted principal *and* verified cryptographically against a
    /// configured [`VerifierBuilder::trusted_signer_key`] key.
    ///
    /// This is always a subset of [`Self::trusted_signers`]. It is
    /// empty when no keyed trust entries were configured — in that
    /// case verification runs structurally only, and every entry in
    /// [`Self::trusted_signers`] is treated as "trusted, not verified".
    pub verified_signatures: Vec<usize>,
    /// Owned projection of the executable graph. See
    /// [`VerifiedGraph`] and § Graph ownership.
    pub graph: VerifiedGraph,
    /// Resolved component bytes, keyed by 32-byte SHA-256 id. Every
    /// component declared in [`Verification::manifest`] appears here
    /// exactly once.
    pub components: BTreeMap<[u8; 32], Vec<u8>>,
    /// Ancestry chain of the verified cookie in root-first order,
    /// **excluding** the current cookie itself.
    ///
    /// * For a non-delegate cookie: empty.
    /// * For a delegate cookie: `[root_id, …, parent_id]` — every
    ///   ancestor's cookie id in the order the runtime traversed
    ///   (root first, immediate parent last).
    ///
    /// The parent [`Verification`]s produced during recursion are
    /// dropped; only their cookie ids survive here. Downstream callers
    /// that need the parent's manifest can resolve it themselves via
    /// the [`ParentSource`] they configured on the [`VerifierBuilder`].
    /// See § Delegation chain verification in the crate docs.
    pub delegation_chain: Vec<[u8; 32]>,
    /// Length of [`Self::delegation_chain`], surfaced as its own field
    /// so callers do not have to cast from `usize`.
    ///
    /// * For a non-delegate cookie: `0`.
    /// * For a delegate cookie: `delegation_chain.len() as u32` — the
    ///   depth of the delegate from the root (root = 0, first
    ///   delegate = 1, …).
    pub delegation_depth: u32,
}

impl Verification {
    /// The "would-execute" plan — the topological order the runtime
    /// would run components in.
    ///
    /// Alias for [`VerifiedGraph::topological_order`], surfaced on
    /// [`Verification`] because it is the single most common thing
    /// callers ask of the plumbing.
    pub fn execution_plan(&self) -> &[NodeId] {
        self.graph.topological_order()
    }

    /// The FC-0031 §6 security-model identifier declared by the
    /// verified manifest (`None` on pre-FC-0031 cookies).
    ///
    /// Purely an accessor — `verification.manifest.security_model_id`
    /// is equivalent. Surfaced here because callers who reach a
    /// [`Verification`] typically want to consult this immediately
    /// before evaluating the token against a compiled model.
    pub fn security_model_id(&self) -> Option<ModelId> {
        self.manifest.security_model_id
    }

    /// FC-0031 §6 — assert that the verified manifest is grounded in
    /// the specific compiled model identified by `expected`.
    ///
    /// A caller that does not require a model binding does not need
    /// to call this — `Verifier::verify` never itself demands a
    /// specific model. Applications that treat the model-id as
    /// load-bearing SHOULD call this before consulting any
    /// downstream capability-derivation crate
    /// (e.g. `security-model-fc-verify::verify_operation`), so a
    /// mismatched or absent id is refused before the operation
    /// vocabulary is looked up.
    ///
    /// # Errors
    ///
    /// - [`VerifierError::ExpectedSecurityModel`] when the manifest
    ///   declares a different id, or omits it entirely.
    pub fn require_security_model(&self, expected: ModelId) -> Result<(), VerifierError> {
        match self.manifest.security_model_id {
            Some(actual) if actual == expected => Ok(()),
            Some(actual) => Err(VerifierError::ExpectedSecurityModel {
                expected: expected.to_string(),
                actual: actual.to_string(),
            }),
            None => Err(VerifierError::ExpectedSecurityModel {
                expected: expected.to_string(),
                actual: "<absent>".into(),
            }),
        }
    }
}

/// An owned projection of [`fc_graph::Graph`] into
/// self-contained data.
///
/// See § Graph ownership in the crate docs. Everything the runtime
/// needs to schedule execution is here; the corresponding
/// [`fc_manifest::ComponentDecl`] for a [`NodeId`] is looked up
/// through [`Verification::manifest`]'s `components` array using the
/// same index.
#[derive(Debug, Clone)]
pub struct VerifiedGraph {
    topological_order: Vec<NodeId>,
    concurrent_batches: Vec<Vec<NodeId>>,
    verify_order: Vec<NodeId>,
    produce_order: Vec<NodeId>,
    explain_order: Vec<NodeId>,
    delegate_order: Vec<NodeId>,
    authorize_order: Vec<NodeId>,
    successors: Vec<Vec<NodeId>>,
    in_degree: Vec<u32>,
}

impl VerifiedGraph {
    fn from_graph(g: &Graph<'_>) -> Self {
        let n = g.len();
        let mut successors: Vec<Vec<NodeId>> = Vec::with_capacity(n);
        let mut in_degree: Vec<u32> = Vec::with_capacity(n);
        for i in 0..n {
            let id = NodeId(i as u32);
            successors.push(g.successors(id).to_vec());
            in_degree.push(g.in_degree(id));
        }
        Self {
            topological_order: g.topological_order(),
            concurrent_batches: g.concurrent_batches(),
            verify_order: g.verify_order(),
            produce_order: g.produce_order(),
            explain_order: g.explain_order(),
            delegate_order: g.delegate_order(),
            authorize_order: g.authorize_order(),
            successors,
            in_degree,
        }
    }

    /// The flattened topological order — the "would-execute" plan.
    pub fn topological_order(&self) -> &[NodeId] {
        &self.topological_order
    }

    /// Concurrent-batch decomposition. `result[k]` is the set of
    /// nodes that can execute in parallel once batch `k - 1` has
    /// completed. Mirrors [`fc_graph::Graph::concurrent_batches`].
    pub fn concurrent_batches(&self) -> &[Vec<NodeId>] {
        &self.concurrent_batches
    }

    /// Nodes contributing to decision aggregation in topological
    /// order (roles `verify` and `authorize`). Mirrors
    /// [`fc_graph::Graph::verify_order`].
    pub fn verify_order(&self) -> &[NodeId] {
        &self.verify_order
    }

    /// Nodes whose role is `produce`, in topological order. Mirrors
    /// [`fc_graph::Graph::produce_order`]. Used by FC-0005 Phase 6
    /// executors to schedule attribute-producing components after the
    /// verify pass.
    pub fn produce_order(&self) -> &[NodeId] {
        &self.produce_order
    }

    /// Nodes whose role is `explain`, in topological order. Mirrors
    /// [`fc_graph::Graph::explain_order`]. Used by FC-0005 Phase 6
    /// executors to schedule explanation-emitting components after the
    /// verify pass.
    pub fn explain_order(&self) -> &[NodeId] {
        &self.explain_order
    }

    /// Nodes whose role is `delegate`, in topological order. Mirrors
    /// [`fc_graph::Graph::delegate_order`]. Used by FC-0005 Phase 6
    /// executors to schedule delegation-descriptor components after the
    /// verify pass.
    pub fn delegate_order(&self) -> &[NodeId] {
        &self.delegate_order
    }

    /// Nodes whose role is `authorize`, in topological order. Mirrors
    /// [`fc_graph::Graph::authorize_order`]. Used by FC-0009 § Authorize
    /// dispatch to schedule authorizer components after the verify pass.
    ///
    /// Distinct from [`Self::verify_order`], which also lists `authorize`
    /// nodes because FC-0005 § Decision aggregation treats an authorizer's
    /// `deny` output as a synthetic verify denial. The two helpers cover
    /// different pipeline passes and are consumed by the executor
    /// independently.
    pub fn authorize_order(&self) -> &[NodeId] {
        &self.authorize_order
    }

    /// Immediate consumers of `id` in manifest declaration order.
    ///
    /// # Panics
    ///
    /// Panics if `id` is out of range for this graph.
    pub fn successors(&self, id: NodeId) -> &[NodeId] {
        &self.successors[id.index() as usize]
    }

    /// In-degree of `id`.
    ///
    /// # Panics
    ///
    /// Panics if `id` is out of range for this graph.
    pub fn in_degree(&self, id: NodeId) -> u32 {
        self.in_degree[id.index() as usize]
    }

    /// Number of nodes in the graph.
    pub fn len(&self) -> usize {
        self.in_degree.len()
    }

    /// `true` iff the graph has zero nodes.
    pub fn is_empty(&self) -> bool {
        self.in_degree.is_empty()
    }
}

/// Errors surfaced by [`Verifier::verify`] (and by
/// [`VerifierBuilder::build`]).
#[derive(Debug, Error)]
pub enum VerifierError {
    /// Envelope framing (magic, version, CBOR shape, component-bag
    /// integrity) failed.
    #[error("artifact framing: {0}")]
    Artifact(#[from] fc_artifact::ArtifactError),

    /// Manifest schema violation. Only ever wraps
    /// [`fc_manifest::ManifestError`] variants *other than*
    /// [`fc_manifest::ManifestError::NotCanonical`] — the canonical
    /// check has its own dedicated variant on this enum so callers
    /// can tell schema errors apart from encoding errors without
    /// pattern-matching through two layers.
    #[error("manifest: {0}")]
    Manifest(#[from] fc_manifest::ManifestError),

    /// COSE-level or FC-0006 signature-table structural error.
    #[error("signature: {0}")]
    Signature(#[from] fc_signature::SignatureError),

    /// Execution-graph construction failed (cycle, unknown edge
    /// endpoint, producer conflict, …).
    #[error("graph: {0}")]
    Graph(#[from] fc_graph::GraphError),

    /// Component-registry lookup failed — most commonly a
    /// non-embedded component that this verifier's registry does not
    /// hold, or a required registry that was not configured.
    #[error("registry: {0}")]
    Registry(#[from] RegistryError),

    /// The manifest's `expires` is at or before `now`.
    #[error("manifest expired at {expires}, now {now}")]
    Expired {
        /// The `expires` field from the manifest.
        expires: i64,
        /// The verifier's `now`.
        now: i64,
    },

    /// The manifest's `not-before` is after `now`.
    #[error("manifest not-before {not_before} > now {now}")]
    NotYetValid {
        /// The `not-before` field from the manifest.
        not_before: i64,
        /// The verifier's `now`.
        now: i64,
    },

    /// The manifest's `issued` is beyond `now + skew`.
    #[error("manifest issued at {issued} > now {now} (with skew {skew})")]
    IssuedInFuture {
        /// The `issued` field from the manifest.
        issued: i64,
        /// The verifier's `now`.
        now: i64,
        /// The configured skew tolerance in seconds.
        skew: u32,
    },

    /// No signature in the table was signed by a trusted principal.
    #[error("no trusted signature (0 of {total} signatures matched a trusted signer)")]
    NoTrustedSignature {
        /// Total number of signatures on the envelope.
        total: usize,
    },

    /// Cryptographic verification was required (the caller supplied at
    /// least one [`VerifierBuilder::trusted_signer_key`]) but no
    /// structurally-trusted signature entry verified against any
    /// configured key.
    ///
    /// Distinct from [`Self::NoTrustedSignature`]: the structural
    /// filter *did* match one or more entries, but the cryptographic
    /// check on each of those entries returned an error (wrong key,
    /// algorithm/key mismatch, malformed public-key bytes, or an
    /// algorithm this crate cannot verify yet).
    #[error("no cryptographically-verified signature")]
    NoVerifiedSignature {
        /// Number of structurally-trusted entries that were tried.
        trusted_count: usize,
        /// Number of `(principal, key)` entries the builder held.
        key_count: usize,
    },

    /// The signed payload decoded as a manifest but the on-wire bytes
    /// were not canonical CBOR. This is a hard reject — see
    /// [`fc_manifest::Manifest::parse_canonical`] and FC-0002 §
    /// Canonical encoding.
    #[error("manifest was not canonical CBOR")]
    NonCanonicalManifest,

    /// [`VerifierBuilder::now`] was not called before
    /// [`VerifierBuilder::build`].
    #[error("verifier builder is missing `now` (call `VerifierBuilder::now`)")]
    BuilderMissingNow,

    /// A delegate cookie was passed to [`Verifier::verify`] but the
    /// builder never configured a [`ParentSource`]. See
    /// [`VerifierBuilder::parent_source`].
    #[error("delegate cookie needs a parent_source; call VerifierBuilder::parent_source")]
    ParentSourceMissing,

    /// The configured [`ParentSource`] refused to resolve an ancestor
    /// cookie. Wraps the underlying [`ParentSourceError`] verbatim so
    /// callers can distinguish `NotFound` from a backend failure.
    #[error("parent resolution: {0}")]
    ParentResolve(#[from] ParentSourceError),

    /// A delegate's `delegation.parent` field did not match the
    /// cookie id of the envelope actually resolved by the
    /// [`ParentSource`]. Either the delegate lied about its parent
    /// or the parent source returned the wrong envelope. Both are
    /// treated as chain-integrity failures.
    #[error("delegation.parent {declared} does not match actual parent cookie id {actual}")]
    ChainHashMismatch {
        /// Hex form of the id the delegate declared in
        /// `delegation.parent`.
        declared: String,
        /// Hex form of the id the parent envelope actually hashes to.
        actual: String,
    },

    /// The delegation chain would exceed the configured maximum
    /// depth. Chain verification aborts as soon as `depth` is known
    /// to be too deep — the verifier does not fetch or re-verify
    /// ancestors that are structurally guaranteed to over-run the
    /// bound. See [`VerifierBuilder::max_delegation_depth`].
    #[error("delegation depth {depth} exceeds configured maximum {max}")]
    ChainTooDeep {
        /// The lower bound the verifier has established on the chain
        /// depth — always greater than `max` when this variant fires.
        depth: u32,
        /// The configured maximum from
        /// [`VerifierBuilder::max_delegation_depth`].
        max: u32,
    },

    /// A cookie id appeared twice while walking the delegation
    /// chain. Because ancestry is content-addressed, this can only
    /// arise from a malicious [`ParentSource`] (or a genuine
    /// SHA-256 collision — see FC-0007 §Cycles and depth).
    #[error("delegation cycle detected — cookie {0} appears twice in ancestry")]
    ChainCycle(String),

    /// A delegate declared an `expires` later than its parent's
    /// `expires`. FC-0007 §Delegation timing requires the child's
    /// bound to be the *minimum* across the chain; widening is a
    /// hard reject.
    ///
    /// Fires only when both the delegate and its parent set
    /// `expires`. If either side leaves the field open, the check
    /// is skipped — the aggregate is bounded by whichever cookie
    /// happens to name a bound.
    #[error("delegate expires {expires} is later than parent expires {parent_expires}")]
    ChainExpiresWidens {
        /// The delegate's `expires` value.
        expires: i64,
        /// The parent's `expires` value.
        parent_expires: i64,
    },

    /// FC-0031 §6 — a delegate and its parent declare different
    /// `security_model_id` values. The child's operations are
    /// grounded in a vocabulary the parent never authorised;
    /// mid-chain rebinding is a hard reject the same way widening
    /// is. Fires only when both sides declare an id.
    #[error(
        "delegate security_model_id `{delegate}` differs from parent's `{parent}`"
    )]
    ChainSecurityModelMismatch {
        /// The delegate's declared model id (hex).
        delegate: String,
        /// The parent's declared model id (hex).
        parent: String,
    },

    /// FC-0031 §6 — the caller-supplied expected model id did not
    /// match the verified manifest's declared id. Surfaced by
    /// [`Verification::require_security_model`]; regular
    /// [`Verifier::verify`] does not itself require a specific
    /// model.
    #[error(
        "expected security_model_id `{expected}`, manifest declared {actual}"
    )]
    ExpectedSecurityModel {
        /// The caller-supplied expected id (hex).
        expected: String,
        /// The actual id on the manifest, or the literal string
        /// `"<absent>"` if the manifest carried no id.
        actual: String,
    },

    /// The verifier consulted an injected
    /// [`PrincipalResolverRegistry`] for a signature whose principal
    /// was not pinned via [`VerifierBuilder::trusted_signer_key`], but
    /// the resolver could not turn the principal into a usable key.
    /// The `cause` carries the resolver's own error message so
    /// operators can distinguish "principal not found" from "network
    /// error" from "malformed key material" (see
    /// [`fc_principal_resolver::ResolveError`]).
    ///
    /// Only fires when the caller opted into the resolver by calling
    /// [`VerifierBuilder::with_principal_resolver_registry`] — a
    /// verifier without a registry configured never surfaces this
    /// variant. When the resolver errors on one entry but a different
    /// entry verifies through the pinned-key path, verification
    /// succeeds and this variant is suppressed.
    #[error("resolver could not turn principal {principal} into a key: {cause}")]
    UnknownSigner {
        /// The signature-entry principal whose scheme was in the
        /// resolver registry but whose value the resolver rejected.
        principal: Principal,
        /// The resolver's own error message, rendered verbatim.
        cause: String,
    },
}

impl Verifier {
    /// Run the FC-0005 Phases 1..5 verification prelude against
    /// `envelope_bytes`.
    ///
    /// See the crate-level docs for the exact pipeline; the short
    /// version is: parse envelope, parse signature table, canonical-
    /// parse manifest, check timing, filter by trust, build the graph,
    /// resolve component bytes. When the manifest carries a
    /// `delegation` record, the ancestry chain is walked (see §
    /// Delegation chain verification).
    pub fn verify(&self, envelope_bytes: &[u8]) -> Result<Verification, VerifierError> {
        // Public entry point kicks off recursion with an empty
        // ancestry-seen set. See `verify_recursive` for the actual
        // pipeline. Keeping the public signature stable means
        // callers written against the pre-chain-verification API
        // keep working; delegate cookies simply gain the extra
        // chain checks.
        self.verify_recursive(envelope_bytes, &[])
    }

    /// The verification pipeline, parameterised by the ancestry
    /// walk's `seen` set — the cookie ids of every cookie *below*
    /// this one in the chain (leaf first). Called by
    /// [`Self::verify`] with `seen = &[]` and by itself when a
    /// delegate's parent needs to be resolved and re-verified.
    ///
    /// Recursion is the natural shape: each level owns exactly the
    /// invariants (signature, trust, timing, graph, component bytes)
    /// that FC-0006 §Signature inheritance and FC-0007 §Component
    /// composition require, and Rust's stack easily accommodates the
    /// bounded depth
    /// ([`VerifierBuilder::max_delegation_depth`] defaults to 8).
    /// Parent [`Verification`]s are dropped after the child pulls out
    /// their cookie id — see `delegation_chain` on [`Verification`]
    /// for why we do not surface them.
    fn verify_recursive(
        &self,
        envelope_bytes: &[u8],
        seen: &[[u8; 32]],
    ) -> Result<Verification, VerifierError> {
        // 1. Envelope framing.
        let envelope = fc_artifact::Envelope::parse(envelope_bytes)?;

        // 2. Signature table.
        let signatures = SignatureTable::parse(&envelope.cose_sign_bytes)?;

        // 3. Manifest — STRICT canonical parse. If the payload bytes
        //    are not canonical CBOR the signature covered a byte
        //    string an attacker could have permuted; reject.
        let manifest = match Manifest::parse_canonical(&signatures.payload) {
            Ok(m) => m,
            Err(fc_manifest::ManifestError::NotCanonical) => {
                return Err(VerifierError::NonCanonicalManifest);
            }
            Err(other) => return Err(other.into()),
        };

        // 4. Timing. Check in a fixed order so the error surfaced is
        //    deterministic: issued-in-future, then not-yet-valid, then
        //    expired. This mirrors the order in FC-0003 § Time bounds.
        let now = self.now;
        let skew_i64 = i64::from(self.skew_seconds);
        // Guard against overflow if `now` is near i64::MAX — the
        // saturating add is a defensive extra rather than a
        // load-bearing check (real clocks stay well away from the
        // boundary).
        let upper_issued = now.saturating_add(skew_i64);
        if manifest.issued > upper_issued {
            return Err(VerifierError::IssuedInFuture {
                issued: manifest.issued,
                now,
                skew: self.skew_seconds,
            });
        }
        if let Some(nb) = manifest.not_before {
            if nb > now {
                return Err(VerifierError::NotYetValid {
                    not_before: nb,
                    now,
                });
            }
        }
        if let Some(exp) = manifest.expires {
            if exp <= now {
                return Err(VerifierError::Expired { expires: exp, now });
            }
        }

        // 5. Trust filter. Record every entry whose principal matches
        //    the union of the structural and keyed trust lists; reject
        //    if none do. See § Trust filter in the crate docs.
        //
        //    When a [`PrincipalResolverRegistry`] is configured, the
        //    resolver acts as a SECONDARY trust source: an entry
        //    whose scheme is registered but whose principal is not in
        //    the static trust lists still participates in the crypto
        //    pass below. The `NoTrustedSignature` guard is only
        //    tripped when NO entry matches ANY trust source — static
        //    or dynamic.
        let mut trusted_signers: Vec<usize> = Vec::new();
        for (i, entry) in signatures.entries.iter().enumerate() {
            if self.is_trusted(entry) {
                trusted_signers.push(i);
            }
        }
        let registry_configured = self.principal_resolver_registry.is_some();
        if trusted_signers.is_empty() && !registry_configured {
            return Err(VerifierError::NoTrustedSignature {
                total: signatures.entries.len(),
            });
        }

        // 5b. Cryptographic verification. Runs when EITHER the
        //     builder gathered at least one keyed trust entry OR a
        //     [`PrincipalResolverRegistry`] was injected — both give
        //     us a way to bind a signature entry to a concrete public
        //     key.
        //
        //     For each candidate entry we try two paths, in order:
        //
        //     1. **Pinned keys.** Walk the `trusted_signer_keys` list
        //        and call `SignatureTable::verify` against every key
        //        whose principal matches. The first key that
        //        succeeds locks the entry in as verified. If no
        //        pinned key matched the entry's principal we fall
        //        through to the resolver.
        //
        //     2. **Resolver fallback.** If a registry is configured
        //        AND no pinned key matched this entry's principal,
        //        consult the registry: look up the resolver for the
        //        principal's scheme, call `resolve(value)`, and
        //        verify against the returned key. Resolver errors
        //        are recorded but do not abort — a multi-signer
        //        envelope may still verify via a different entry.
        //
        //     When no entry verifies, the last resolver error (if
        //     any) is surfaced as [`VerifierError::UnknownSigner`];
        //     otherwise the classic
        //     [`VerifierError::NoVerifiedSignature`] fires.
        let crypto_required = !self.trusted_signer_keys.is_empty() || registry_configured;
        let mut verified_signatures: Vec<usize> = Vec::new();
        let mut last_resolver_error: Option<(Principal, String)> = None;

        if crypto_required {
            let external_aad = fc_artifact::external_aad(envelope.version);

            // When the registry is configured every signature entry
            // is a candidate (the resolver decides trust); otherwise
            // stick to the entries the structural trust list already
            // greenlit.
            let candidate_indices: Vec<usize> = if registry_configured {
                (0..signatures.entries.len()).collect()
            } else {
                trusted_signers.clone()
            };

            for i in candidate_indices {
                let entry = &signatures.entries[i];

                // Path 1: pinned keys.
                let mut this_verified = false;
                let mut had_matching_pinned_key = false;
                for (principal, key) in &self.trusted_signer_keys {
                    if !signer_matches(entry, principal) {
                        continue;
                    }
                    had_matching_pinned_key = true;
                    if signatures.verify(entry, &external_aad, key).is_ok() {
                        verified_signatures.push(i);
                        if !trusted_signers.contains(&i) {
                            trusted_signers.push(i);
                        }
                        this_verified = true;
                        break;
                    }
                }
                if this_verified {
                    continue;
                }

                // Path 2: resolver fallback. Only runs when no pinned
                // key was configured for this entry's principal —
                // pinned keys always win. See
                // `VerifierBuilder::with_principal_resolver_registry`.
                if had_matching_pinned_key {
                    continue;
                }
                let Some(registry) = &self.principal_resolver_registry else {
                    continue;
                };
                let (entry_scheme, entry_value) = signer_scheme_value(entry);
                let entry_principal = Principal {
                    scheme: entry_scheme.to_string(),
                    value: entry_value.to_string(),
                };
                let resolver = match registry.get(&entry_principal.scheme) {
                    Some(r) => r,
                    None => {
                        // Registry does not know this scheme —
                        // silently skip this entry; another entry
                        // may still verify.
                        continue;
                    }
                };
                match resolver.resolve(&entry_principal.value) {
                    Ok(resolved) => {
                        if signatures
                            .verify(entry, &external_aad, &resolved.key)
                            .is_ok()
                        {
                            verified_signatures.push(i);
                            if !trusted_signers.contains(&i) {
                                trusted_signers.push(i);
                            }
                        }
                    }
                    Err(e) => {
                        last_resolver_error = Some((entry_principal, e.to_string()));
                    }
                }
            }

            // Sort so the surfaced indices are deterministic even
            // when the resolver path augmented the structural set
            // out of order.
            trusted_signers.sort();
            verified_signatures.sort();

            if verified_signatures.is_empty() {
                if let Some((principal, cause)) = last_resolver_error {
                    return Err(VerifierError::UnknownSigner { principal, cause });
                }
                return Err(VerifierError::NoVerifiedSignature {
                    trusted_count: trusted_signers.len(),
                    key_count: self.trusted_signer_keys.len(),
                });
            }
        }

        // 6. Cookie id — SHA-256 of the exact canonical payload
        //    bytes. Equivalent to `manifest.cookie_id()` because
        //    `parse_canonical` succeeded; computed inline to save the
        //    re-encode.
        let cookie_id: [u8; 32] = {
            let mut hasher = Sha256::new();
            hasher.update(&signatures.payload);
            hasher.finalize().into()
        };

        // 6b. Cycle detection. If this cookie's id already appears
        //     among descendants (`seen`), the ancestry walk has
        //     looped and we cannot terminate. FC-0007 §Cycles and
        //     depth: because ancestry is content-addressed, the
        //     only ways to trip this are a SHA-256 collision or a
        //     malicious [`ParentSource`] that resolves an id to an
        //     envelope whose true cookie id is the same as one
        //     already visited. Both are hard rejects.
        if seen.contains(&cookie_id) {
            return Err(VerifierError::ChainCycle(hex(&cookie_id)));
        }

        // 7. Resolve component bytes. Embedded components come from
        //    the envelope's component bag (already hash-checked by
        //    Envelope::parse); non-embedded ones go through the
        //    injected registry.
        let components = self.resolve_components(&manifest, &envelope)?;

        // 8. Graph.
        let graph = Graph::build(&manifest)?;
        let verified_graph = VerifiedGraph::from_graph(&graph);

        // 9. Delegation-chain verification (FC-0007). Non-delegate
        //    cookies short-circuit to an empty chain — behaviour
        //    identical to the pre-chain-verification pipeline.
        //    Delegates fetch the parent envelope from the injected
        //    [`ParentSource`], recursively verify it under the same
        //    trust policy / clock / registry, and enforce the
        //    structural invariants (hash match, depth bound, expires
        //    monotonicity).
        let (delegation_chain, delegation_depth) = match &manifest.delegation {
            None => (Vec::new(), 0u32),
            Some(delegation) => self.walk_delegation(
                &cookie_id,
                delegation.parent,
                manifest.expires,
                manifest.security_model_id,
                seen,
            )?,
        };

        Ok(Verification {
            envelope,
            manifest,
            cookie_id,
            signatures,
            trusted_signers,
            verified_signatures,
            graph: verified_graph,
            components,
            delegation_chain,
            delegation_depth,
        })
    }

    /// Fetch and recursively verify the parent named by a delegate
    /// cookie. Returns the ancestry chain (root-first, excluding the
    /// delegate itself) and its length.
    ///
    /// The `seen` slice contains cookie ids of every descendant of
    /// the parent we are about to fetch (leaf first). The current
    /// cookie's id is pushed onto that slice before recursing so
    /// cycle detection sees it.
    fn walk_delegation(
        &self,
        cookie_id: &[u8; 32],
        declared_parent: [u8; 32],
        expires: Option<i64>,
        self_manifest_security_model_id: Option<ModelId>,
        seen: &[[u8; 32]],
    ) -> Result<(Vec<[u8; 32]>, u32), VerifierError> {
        // (a) Depth budget. `seen.len()` is the number of cookies
        //     already known to sit below the current one in the
        //     chain. If we resolve a parent, the delegate's final
        //     ancestry chain will contain *at least* seen.len() + 1
        //     entries (this cookie's declared parent plus every
        //     descendant already walked). Failing fast here avoids
        //     an unbounded fetch / re-verify workload driven by a
        //     malicious chain.
        let projected_depth = seen.len() as u32 + 1;
        if projected_depth > self.max_delegation_depth {
            return Err(VerifierError::ChainTooDeep {
                depth: projected_depth,
                max: self.max_delegation_depth,
            });
        }

        // (b) Locate the parent source. Delegates cannot verify
        //     without one — call [`VerifierBuilder::parent_source`]
        //     before handing a delegate to [`Self::verify`].
        let source = self
            .parent_source
            .as_ref()
            .ok_or(VerifierError::ParentSourceMissing)?;
        let parent_bytes = source.fetch(&declared_parent)?;

        // (c) Recurse. Push our cookie id onto the ancestry-seen
        //     slice so the parent's own cycle check can see it. A
        //     fresh Vec is cheap next to the crypto work each level
        //     drives.
        let mut new_seen: Vec<[u8; 32]> = Vec::with_capacity(seen.len() + 1);
        new_seen.extend_from_slice(seen);
        new_seen.push(*cookie_id);
        let parent_verification = self.verify_recursive(&parent_bytes, &new_seen)?;

        // (d) The parent's cookie id must match what the delegate
        //     declared. Any mismatch is a chain-integrity failure —
        //     either the delegate lied or the [`ParentSource`]
        //     returned the wrong envelope.
        if parent_verification.cookie_id != declared_parent {
            return Err(VerifierError::ChainHashMismatch {
                declared: hex(&declared_parent),
                actual: hex(&parent_verification.cookie_id),
            });
        }

        // (e) FC-0007 §Delegation timing: `expires` is the minimum
        //     across the chain. Widening (child's expires > parent's)
        //     is a hard reject when both sides pin a bound; if either
        //     side leaves `expires` open, the aggregate is bounded by
        //     whichever cookie set a value, so no widening is
        //     possible.
        if let (Some(child_exp), Some(parent_exp)) = (expires, parent_verification.manifest.expires)
        {
            if child_exp > parent_exp {
                return Err(VerifierError::ChainExpiresWidens {
                    expires: child_exp,
                    parent_expires: parent_exp,
                });
            }
        }

        // (e2) FC-0031 §6: security_model_id must not silently
        //      rebind across a delegation. Mirrors the issuer-side
        //      DelegationSecurityModelMismatch — a delegate whose
        //      id differs from its parent's is a hard reject.
        //      Inheritance (parent Some / child None) and upgrade
        //      (parent None / child Some) are both permitted; those
        //      paths never surface a mismatch. `child_id` here comes
        //      from the delegate manifest being verified, not from
        //      the parent recursion.
        {
            let child_id = self_manifest_security_model_id;
            let parent_id = parent_verification.manifest.security_model_id;
            if let (Some(c), Some(p)) = (child_id, parent_id) {
                if c != p {
                    return Err(VerifierError::ChainSecurityModelMismatch {
                        delegate: c.to_string(),
                        parent: p.to_string(),
                    });
                }
            }
        }

        // (f) Build our chain from the parent's. The parent's
        //     `delegation_chain` excludes itself (root-first up to
        //     grandparent), so appending the parent's cookie id
        //     yields our own root-first ancestry (excluding us).
        let mut chain = parent_verification.delegation_chain;
        chain.push(parent_verification.cookie_id);
        let depth = chain.len() as u32;

        // Defensive: the projected_depth guard above already ensures
        // depth ≤ max, but a post-hoc check documents the invariant
        // and covers a hypothetical future edge case where a parent
        // contributes more than one entry (not possible in the
        // current single-parent chain model).
        if depth > self.max_delegation_depth {
            return Err(VerifierError::ChainTooDeep {
                depth,
                max: self.max_delegation_depth,
            });
        }

        Ok((chain, depth))
    }

    fn is_trusted(&self, entry: &SignatureEntry) -> bool {
        self.trusted_signers
            .iter()
            .any(|trusted| signer_matches(entry, trusted))
            || self
                .trusted_signer_keys
                .iter()
                .any(|(principal, _)| signer_matches(entry, principal))
    }

    fn resolve_components(
        &self,
        manifest: &Manifest,
        envelope: &fc_artifact::Envelope,
    ) -> Result<BTreeMap<[u8; 32], Vec<u8>>, VerifierError> {
        let mut out: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
        for comp in &manifest.components {
            // Skip components we've already resolved (a manifest may
            // legally list two declarations that share an id — same
            // bytes, different roles is impossible today but the
            // schema doesn't forbid duplicate ids, only duplicate
            // names).
            if out.contains_key(&comp.id) {
                continue;
            }

            match &comp.source {
                ComponentSource::Embedded => {
                    // Envelope::parse has already checked that
                    // `component_bag[id]` hashes to `id`; a lookup
                    // failure here means the manifest declared an
                    // embedded id that never appears in the bag.
                    match envelope.component_bag.get(comp.id.as_slice()) {
                        Some(bytes) => {
                            out.insert(comp.id, bytes.clone());
                        }
                        None => {
                            return Err(VerifierError::Registry(RegistryError::NotFound(hex(
                                &comp.id,
                            ))));
                        }
                    }
                }
                // Non-embedded sources are FC-0008's job: hand them
                // to the registry if we have one, else surface the
                // missing dependency.
                ComponentSource::Oci(_) | ComponentSource::Https(_) | ComponentSource::Cas(_) => {
                    let Some(reg) = &self.registry else {
                        return Err(VerifierError::Registry(RegistryError::NotFound(hex(
                            &comp.id
                        ))));
                    };
                    let bytes = reg.fetch(&comp.id)?;
                    out.insert(comp.id, bytes);
                }
            }
        }
        Ok(out)
    }
}

/// Structural equality between an entry's signer principal (from
/// [`fc_signature::Principal`], still a closed enum for FC-0006) and a
/// policy-configured trusted principal (from [`fc_manifest::Principal`],
/// an open `(scheme, value)` tuple per FC-0021). This bridge extracts
/// the scheme + value from each side and compares them structurally, so
/// unknown FC-0021 schemes fall through by default.
fn signer_matches(entry: &SignatureEntry, trusted: &Principal) -> bool {
    let (entry_scheme, entry_value) = signer_scheme_value(entry);
    entry_scheme == trusted.scheme && entry_value == trusted.value
}

/// Extract the `(scheme, value)` pair from a [`SignatureEntry`]'s
/// closed [`fc_signature::Principal`] enum, matching the FC-0021 open
/// `(scheme, value)` shape [`fc_manifest::Principal`] uses. Kept
/// separate from [`signer_matches`] so the FC-0021 resolver path can
/// synthesise a `fc_manifest::Principal` from an entry without
/// duplicating the four-arm match.
fn signer_scheme_value(entry: &SignatureEntry) -> (&'static str, &str) {
    use fc_signature::Principal as Sig;
    match &entry.signer {
        Sig::DidWeb(s) => ("did:web", s.as_str()),
        Sig::DidKey(s) => ("did:key", s.as_str()),
        Sig::Spiffe(s) => ("spiffe", s.as_str()),
        Sig::Opaque(s) => ("opaque", s.as_str()),
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

// ─── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeMap;

    use fc_artifact::{component_id, ENVELOPE_VERSION_1, MAGIC};
    use fc_issuer::{issue, Signer, SignerError};
    use fc_manifest::{ComponentDecl, ComponentRole, ComponentSource, MANIFEST_VERSION};
    use fc_signature::Algorithm;

    // ── Stub signer ──────────────────────────────────────────────

    /// Deterministic no-op signer: writes a fixed byte string as the
    /// "signature". Verification of the signature bytes is a
    /// downstream crate's job (see crate docs § Trust filter).
    struct StubSigner {
        principal: Principal,
    }

    impl StubSigner {
        fn new(principal: Principal) -> Self {
            Self { principal }
        }
    }

    impl Signer for StubSigner {
        fn algorithm(&self) -> Algorithm {
            Algorithm::EdDSA
        }
        fn kid(&self) -> Vec<u8> {
            b"stub-kid".to_vec()
        }
        fn signer_principal(&self) -> Principal {
            self.principal.clone()
        }
        fn sign(&self, _: &[u8]) -> Result<Vec<u8>, SignerError> {
            Ok(vec![0xaa; 8])
        }
    }

    // ── Fixture helpers ──────────────────────────────────────────

    fn minimal_manifest(
        issued: i64,
        expires: Option<i64>,
        not_before: Option<i64>,
        components: Vec<ComponentDecl>,
    ) -> Manifest {
        Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("auth.example.com"),
            issued,
            not_before,
            expires,
            nonce: None,
            components,
            graph: None,
            delegation: None,
            metadata: BTreeMap::new(),
            delegation_constraints: BTreeMap::new(),
            static_grants: None,
            security_model_id: None,
        }
    }

    fn trusted_signer_principal() -> Principal {
        Principal::did_web("test.example.com")
    }

    fn build_envelope(
        manifest: &Manifest,
        bag: &BTreeMap<[u8; 32], Vec<u8>>,
        principal: Principal,
    ) -> Vec<u8> {
        let signer = StubSigner::new(principal);
        issue(manifest, bag, &signer).expect("issue")
    }

    // ── Success paths ────────────────────────────────────────────

    #[test]
    fn happy_path_no_components() {
        let now = 1_800_000_000;
        let manifest = minimal_manifest(now - 100, Some(now + 3600), None, vec![]);
        let bytes = build_envelope(&manifest, &BTreeMap::new(), trusted_signer_principal());

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .build()
            .unwrap();
        let out = verifier.verify(&bytes).expect("verify");

        assert_eq!(out.cookie_id, manifest.cookie_id());
        assert_eq!(out.trusted_signers, vec![0]);
        // No trusted_signer_key configured, so cryptographic
        // verification is skipped and verified_signatures is empty.
        assert!(out.verified_signatures.is_empty());
        assert_eq!(out.manifest, manifest);
        assert!(out.graph.is_empty());
        assert!(out.execution_plan().is_empty());
        assert!(out.components.is_empty());
    }

    #[test]
    fn happy_path_with_embedded_component() {
        let now = 1_800_000_000;
        let component_bytes = b"policy-wasm".to_vec();
        let id = component_id(&component_bytes);
        let decl = ComponentDecl {
            id,
            name: "policy".into(),
            role: ComponentRole::Verify,
            source: ComponentSource::Embedded,
            imports: vec![],
            provides: vec![],
            consumes: vec![],
            config: BTreeMap::new(),
        };
        let manifest = minimal_manifest(now - 10, Some(now + 3600), None, vec![decl]);

        let mut bag = BTreeMap::new();
        bag.insert(id, component_bytes.clone());
        let bytes = build_envelope(&manifest, &bag, trusted_signer_principal());

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .build()
            .unwrap();
        let out = verifier.verify(&bytes).expect("verify");

        assert_eq!(out.components.len(), 1);
        assert_eq!(out.components.get(&id), Some(&component_bytes));
        assert_eq!(out.execution_plan().len(), 1);
        assert_eq!(out.execution_plan()[0], NodeId(0));
        assert_eq!(out.graph.verify_order(), &[NodeId(0)]);
    }

    // ── Trust rejections ─────────────────────────────────────────

    #[test]
    fn untrusted_signer_rejected() {
        let now = 1_800_000_000;
        let manifest = minimal_manifest(now - 10, Some(now + 3600), None, vec![]);
        let bytes = build_envelope(
            &manifest,
            &BTreeMap::new(),
            Principal::did_web("evil.example.com"),
        );

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .build()
            .unwrap();
        let err = verifier.verify(&bytes).unwrap_err();
        assert!(
            matches!(err, VerifierError::NoTrustedSignature { total: 1 }),
            "expected NoTrustedSignature{{1}}, got {err:?}"
        );
    }

    #[test]
    fn wrong_principal_type_does_not_match() {
        // A trusted did:web with the same string as a signer's
        // did:key must NOT be considered a match — the discriminant
        // is load-bearing.
        let now = 1_800_000_000;
        let signer_value = "auth.example.com".to_string();
        let manifest = minimal_manifest(now - 10, Some(now + 3600), None, vec![]);
        let bytes = build_envelope(
            &manifest,
            &BTreeMap::new(),
            Principal::did_key(signer_value.clone()),
        );

        let verifier = Verifier::builder()
            .trusted_signer(Principal::did_web(signer_value))
            .now(now)
            .build()
            .unwrap();
        assert!(matches!(
            verifier.verify(&bytes),
            Err(VerifierError::NoTrustedSignature { total: 1 })
        ));
    }

    // ── Timing rejections ────────────────────────────────────────

    #[test]
    fn expired_manifest_rejected() {
        let now = 1_800_000_000;
        // expires at `now` — expired (strict inequality: expires > now).
        let manifest = minimal_manifest(now - 100, Some(now), None, vec![]);
        let bytes = build_envelope(&manifest, &BTreeMap::new(), trusted_signer_principal());

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .build()
            .unwrap();
        match verifier.verify(&bytes).unwrap_err() {
            VerifierError::Expired { expires, now: n } => {
                assert_eq!(expires, now);
                assert_eq!(n, now);
            }
            other => panic!("expected Expired, got {other:?}"),
        }
    }

    #[test]
    fn issued_in_future_rejected() {
        let now = 1_800_000_000;
        // issued 1000 seconds in the future, skew 300 -> rejected.
        let manifest = minimal_manifest(now + 1000, Some(now + 4000), None, vec![]);
        let bytes = build_envelope(&manifest, &BTreeMap::new(), trusted_signer_principal());

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .skew_seconds(300)
            .build()
            .unwrap();
        match verifier.verify(&bytes).unwrap_err() {
            VerifierError::IssuedInFuture {
                issued,
                now: n,
                skew,
            } => {
                assert_eq!(issued, now + 1000);
                assert_eq!(n, now);
                assert_eq!(skew, 300);
            }
            other => panic!("expected IssuedInFuture, got {other:?}"),
        }
    }

    #[test]
    fn issued_within_skew_is_accepted() {
        // issued 10 seconds into the future, skew 300 -> ok.
        let now = 1_800_000_000;
        let manifest = minimal_manifest(now + 10, Some(now + 3600), None, vec![]);
        let bytes = build_envelope(&manifest, &BTreeMap::new(), trusted_signer_principal());

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .skew_seconds(300)
            .build()
            .unwrap();
        verifier.verify(&bytes).expect("issued within skew is fine");
    }

    #[test]
    fn not_before_in_future_rejected() {
        let now = 1_800_000_000;
        // not_before is 100 seconds in the future.
        let manifest = minimal_manifest(now - 10, Some(now + 3600), Some(now + 100), vec![]);
        let bytes = build_envelope(&manifest, &BTreeMap::new(), trusted_signer_principal());

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .build()
            .unwrap();
        match verifier.verify(&bytes).unwrap_err() {
            VerifierError::NotYetValid { not_before, now: n } => {
                assert_eq!(not_before, now + 100);
                assert_eq!(n, now);
            }
            other => panic!("expected NotYetValid, got {other:?}"),
        }
    }

    // ── Canonical-form rejection ─────────────────────────────────

    #[test]
    fn non_canonical_manifest_rejected() {
        // Round-trip an envelope, decode the COSE_Sign structure to
        // ciborium::Value, reverse the top-level map order of the
        // *payload* (which is the manifest), and re-encode. That
        // yields bytes that decode to the same logical manifest under
        // Manifest::parse but differ byte-for-byte from the canonical
        // form — the exact NotCanonical trap.
        let now = 1_800_000_000;
        let manifest = minimal_manifest(now - 10, Some(now + 3600), None, vec![]);
        let bytes = build_envelope(&manifest, &BTreeMap::new(), trusted_signer_principal());

        // Extract the envelope layout so we can substitute a new
        // COSE_Sign whose payload is a non-canonical re-encoding of
        // the manifest.
        let envelope = fc_artifact::Envelope::parse(&bytes).unwrap();

        // The canonical payload — reverse its top-level map keys.
        let canonical_payload = manifest.write().unwrap();
        let value: ciborium::Value = ciborium::de::from_reader(&canonical_payload[..]).unwrap();
        let noncanonical_value = match value {
            ciborium::Value::Map(mut entries) => {
                entries.reverse();
                ciborium::Value::Map(entries)
            }
            other => panic!("expected top-level map, got {other:?}"),
        };
        let mut noncanonical_payload = Vec::new();
        ciborium::ser::into_writer(&noncanonical_value, &mut noncanonical_payload).unwrap();
        assert_ne!(noncanonical_payload, canonical_payload);

        // Sanity: the reversed bytes still decode as a manifest
        // under the lenient parser — that's what makes them a
        // legitimate NotCanonical trap rather than an unrelated
        // schema error.
        fc_manifest::Manifest::parse(&noncanonical_payload).unwrap();

        // Hand-assemble a fresh envelope whose COSE payload is the
        // non-canonical bytes. Same magic, same version, same trust
        // principal — only the payload differs.
        let fresh_bytes = build_noncanonical_envelope(
            noncanonical_payload,
            trusted_signer_principal(),
            envelope.component_bag.clone(),
        );

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .build()
            .unwrap();
        match verifier.verify(&fresh_bytes) {
            Err(VerifierError::NonCanonicalManifest) => {}
            other => panic!("expected NonCanonicalManifest, got {other:?}"),
        }
    }

    /// Build an envelope whose COSE_Sign payload is exactly `payload`
    /// (may be non-canonical), signed by a stub signer with `principal`.
    /// Used to force NonCanonicalManifest detection.
    fn build_noncanonical_envelope(
        payload: Vec<u8>,
        principal: Principal,
        bag: BTreeMap<Vec<u8>, Vec<u8>>,
    ) -> Vec<u8> {
        use coset::{
            iana, CoseSignBuilder, CoseSignatureBuilder, HeaderBuilder, TaggedCborSerializable,
        };
        // FC-0021: Principal is an open (scheme, value) struct; render
        // the two fields straight into the FC-0006 `fc.signer` shape.
        let signer_map = ciborium::Value::Map(vec![
            (
                ciborium::Value::Text("type".into()),
                ciborium::Value::Text(principal.scheme.clone()),
            ),
            (
                ciborium::Value::Text("value".into()),
                ciborium::Value::Text(principal.value.clone()),
            ),
        ]);
        let hb = HeaderBuilder::new()
            .algorithm(iana::Algorithm::EdDSA)
            .key_id(b"stub-kid".to_vec())
            .text_value(fc_signature::SIGNER_LABEL.to_string(), signer_map);
        let sig_entry = CoseSignatureBuilder::new()
            .protected(hb.build())
            .signature(vec![0xaa; 8])
            .build();
        let cose = CoseSignBuilder::new()
            .payload(payload)
            .add_signature(sig_entry)
            .build()
            .to_tagged_vec()
            .expect("to_tagged_vec");
        let envelope = fc_artifact::Envelope {
            version: ENVELOPE_VERSION_1,
            cose_sign_bytes: cose,
            component_bag: bag,
        };
        envelope.write().expect("envelope.write")
    }

    // ── Envelope framing rejection ───────────────────────────────

    #[test]
    fn envelope_framing_error_wraps_artifact_error() {
        // Bytes shorter than the header trigger an ArtifactError.
        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(0)
            .build()
            .unwrap();
        let err = verifier.verify(&MAGIC[..]).unwrap_err();
        assert!(
            matches!(err, VerifierError::Artifact(_)),
            "expected Artifact, got {err:?}"
        );
    }

    // ── Registry paths ───────────────────────────────────────────

    #[test]
    fn cas_component_resolved_via_registry() {
        use fc_registry::MemoryRegistry;

        let now = 1_800_000_000;
        let component_bytes = b"cas-wasm".to_vec();
        let id = component_id(&component_bytes);
        let decl = ComponentDecl {
            id,
            name: "cas-comp".into(),
            role: ComponentRole::Verify,
            source: ComponentSource::Cas("test-store".into()),
            imports: vec![],
            provides: vec![],
            consumes: vec![],
            config: BTreeMap::new(),
        };
        let manifest = minimal_manifest(now - 10, Some(now + 3600), None, vec![decl]);
        let bytes = build_envelope(&manifest, &BTreeMap::new(), trusted_signer_principal());

        let registry = MemoryRegistry::new();
        registry.insert(component_bytes.clone()).unwrap();

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .registry(Arc::new(registry))
            .now(now)
            .build()
            .unwrap();
        let out = verifier.verify(&bytes).expect("verify");
        assert_eq!(out.components.get(&id), Some(&component_bytes));
    }

    #[test]
    fn missing_registry_for_non_embedded_component_is_registry_error() {
        // Manifest declares a cas:// component but no registry was
        // configured; verifier must surface a Registry error rather
        // than panicking or silently proceeding.
        let now = 1_800_000_000;
        let id = component_id(b"needed-but-absent");
        let decl = ComponentDecl {
            id,
            name: "missing".into(),
            role: ComponentRole::Verify,
            source: ComponentSource::Cas("nowhere".into()),
            imports: vec![],
            provides: vec![],
            consumes: vec![],
            config: BTreeMap::new(),
        };
        let manifest = minimal_manifest(now - 10, Some(now + 3600), None, vec![decl]);
        let bytes = build_envelope(&manifest, &BTreeMap::new(), trusted_signer_principal());

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .build()
            .unwrap();
        match verifier.verify(&bytes).unwrap_err() {
            VerifierError::Registry(RegistryError::NotFound(_)) => {}
            other => panic!("expected Registry::NotFound, got {other:?}"),
        }
    }

    #[test]
    fn no_components_no_registry_is_fine() {
        // The whole point of the "registry only required when needed"
        // rule: an embedded-only manifest verifies with no registry
        // configured.
        let now = 1_800_000_000;
        let manifest = minimal_manifest(now - 10, Some(now + 3600), None, vec![]);
        let bytes = build_envelope(&manifest, &BTreeMap::new(), trusted_signer_principal());

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .build()
            .unwrap();
        verifier.verify(&bytes).expect("no registry needed");
    }

    // ── Builder-shape errors ─────────────────────────────────────

    #[test]
    fn builder_without_now_is_rejected() {
        let err = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .build()
            .unwrap_err();
        assert!(matches!(err, VerifierError::BuilderMissingNow));
    }

    #[test]
    fn skew_defaults_to_five_minutes_when_unset() {
        // A manifest issued 299 s in the future is accepted at the
        // default skew of 300 s. This pins the default to a concrete
        // value so a silent bump would break the test.
        let now = 1_800_000_000;
        let manifest = minimal_manifest(now + 299, Some(now + 3600), None, vec![]);
        let bytes = build_envelope(&manifest, &BTreeMap::new(), trusted_signer_principal());

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .build()
            .unwrap();
        verifier
            .verify(&bytes)
            .expect("default skew must accept 299 s of future issuance");
    }

    // ── Integrity mismatch surfaces as Artifact error ────────────

    #[test]
    fn integrity_mismatch_in_bag_surfaces_as_artifact_error() {
        // Build a well-formed envelope, then hand-swap a bag entry's
        // bytes so its hash no longer matches the key. Envelope::parse
        // catches this at framing time.
        let now = 1_800_000_000;
        let component_bytes = b"policy-wasm".to_vec();
        let id = component_id(&component_bytes);
        let decl = ComponentDecl {
            id,
            name: "policy".into(),
            role: ComponentRole::Verify,
            source: ComponentSource::Embedded,
            imports: vec![],
            provides: vec![],
            consumes: vec![],
            config: BTreeMap::new(),
        };
        let manifest = minimal_manifest(now - 10, Some(now + 3600), None, vec![decl]);
        let mut bag = BTreeMap::new();
        bag.insert(id, component_bytes);
        // A valid envelope first — proves the framing round-trips.
        let good_bytes = build_envelope(&manifest, &bag, trusted_signer_principal());
        let good_env = fc_artifact::Envelope::parse(&good_bytes).unwrap();

        // Rewrite the bag: same key, different bytes.
        let mut broken_bag: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
        broken_bag.insert(id.to_vec(), b"tampered".to_vec());
        let broken = fc_artifact::Envelope {
            version: good_env.version,
            cose_sign_bytes: good_env.cose_sign_bytes,
            component_bag: broken_bag,
        };
        let broken_bytes = broken.write().unwrap();

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .build()
            .unwrap();
        match verifier.verify(&broken_bytes).unwrap_err() {
            VerifierError::Artifact(fc_artifact::ArtifactError::IntegrityMismatch(_)) => {}
            other => panic!("expected Artifact::IntegrityMismatch, got {other:?}"),
        }
    }

    // ── Cryptographic verification ───────────────────────────────
    //
    // These tests exercise the trusted_signer_key path — a caller who
    // opts into cryptographic verification by handing the builder a
    // (principal, public key) pair. Envelopes are produced via
    // fc-issuer with a real ed25519-dalek / p256 signing key so that
    // fc_signature::SignatureTable::verify has genuine bytes to check.

    use ed25519_dalek::Signer as _;

    /// Fixed Ed25519 seed. Deterministic bytes so tests do not depend
    /// on rng behaviour or the compiler literalising a stack array.
    const ED25519_SEED_TEST_A: [u8; 32] = [
        0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, //
        0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00, //
        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, //
        0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10,
    ];

    /// A different Ed25519 seed for the wrong-key test.
    const ED25519_SEED_TEST_B: [u8; 32] = [
        0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, //
        0xa8, 0xa9, 0xaa, 0xab, 0xac, 0xad, 0xae, 0xaf, //
        0xb0, 0xb1, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, //
        0xb8, 0xb9, 0xba, 0xbb, 0xbc, 0xbd, 0xbe, 0xbf,
    ];

    /// Fixed P-256 scalar (any 32-byte value in `[1, n)`). Used only
    /// for algorithm/key-mismatch testing.
    const P256_SCALAR_TEST_A: [u8; 32] = [
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0b,
    ];

    /// Ed25519 signer that produces genuine RFC 8032 signatures.
    struct Ed25519TestSigner {
        principal: Principal,
        signing_key: ed25519_dalek::SigningKey,
    }

    impl Ed25519TestSigner {
        fn new(principal: Principal, seed: [u8; 32]) -> Self {
            Self {
                principal,
                signing_key: ed25519_dalek::SigningKey::from_bytes(&seed),
            }
        }

        fn verifying_key_bytes(&self) -> [u8; 32] {
            self.signing_key.verifying_key().to_bytes()
        }
    }

    impl Signer for Ed25519TestSigner {
        fn algorithm(&self) -> Algorithm {
            Algorithm::EdDSA
        }
        fn kid(&self) -> Vec<u8> {
            b"ed-test".to_vec()
        }
        fn signer_principal(&self) -> Principal {
            self.principal.clone()
        }
        fn sign(&self, message: &[u8]) -> Result<Vec<u8>, SignerError> {
            Ok(self.signing_key.sign(message).to_bytes().to_vec())
        }
    }

    fn crypto_signer() -> Principal {
        Principal::did_web("crypto.example.com")
    }

    #[test]
    fn trusted_signer_key_with_matching_key_verifies() {
        let now = 1_800_000_000;
        let manifest = minimal_manifest(now - 100, Some(now + 3600), None, vec![]);

        let signer = Ed25519TestSigner::new(crypto_signer(), ED25519_SEED_TEST_A);
        let bytes = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");

        let verifier = Verifier::builder()
            .trusted_signer_key(
                crypto_signer(),
                fc_signature::PublicKey::Ed25519(signer.verifying_key_bytes()),
            )
            .now(now)
            .build()
            .unwrap();
        let out = verifier.verify(&bytes).expect("verify");

        assert_eq!(out.trusted_signers, vec![0]);
        assert_eq!(
            out.verified_signatures,
            vec![0],
            "the entry that matched a keyed principal must also verify cryptographically"
        );
    }

    #[test]
    fn trusted_signer_key_with_wrong_key_fails() {
        let now = 1_800_000_000;
        let manifest = minimal_manifest(now - 100, Some(now + 3600), None, vec![]);

        // Sign with seed A but hand the verifier the public key that
        // corresponds to seed B.
        let signer = Ed25519TestSigner::new(crypto_signer(), ED25519_SEED_TEST_A);
        let attacker = Ed25519TestSigner::new(crypto_signer(), ED25519_SEED_TEST_B);
        let bytes = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");

        let verifier = Verifier::builder()
            .trusted_signer_key(
                crypto_signer(),
                fc_signature::PublicKey::Ed25519(attacker.verifying_key_bytes()),
            )
            .now(now)
            .build()
            .unwrap();
        match verifier.verify(&bytes).unwrap_err() {
            VerifierError::NoVerifiedSignature {
                trusted_count,
                key_count,
            } => {
                assert_eq!(trusted_count, 1);
                assert_eq!(key_count, 1);
            }
            other => panic!("expected NoVerifiedSignature, got {other:?}"),
        }
    }

    #[test]
    fn structural_only_trust_still_works() {
        // No keys configured → cryptographic verification is skipped.
        // This is the scaffold escape hatch documented on
        // `trusted_signer`.
        let now = 1_800_000_000;
        let manifest = minimal_manifest(now - 100, Some(now + 3600), None, vec![]);
        let bytes = build_envelope(&manifest, &BTreeMap::new(), trusted_signer_principal());

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .build()
            .unwrap();
        let out = verifier.verify(&bytes).expect("verify");

        assert_eq!(out.trusted_signers, vec![0]);
        assert!(
            out.verified_signatures.is_empty(),
            "no keys configured => verified_signatures must be empty"
        );
    }

    #[test]
    fn mixed_trust_list_prefers_crypto() {
        // A is trusted structurally-only; B is trusted with a key.
        // The artifact is signed by B — B's index must appear in both
        // `trusted_signers` and `verified_signatures`.
        let now = 1_800_000_000;
        let manifest = minimal_manifest(now - 100, Some(now + 3600), None, vec![]);

        let a = Principal::did_web("structural.example.com");
        let b = Principal::did_web("crypto.example.com");
        let signer = Ed25519TestSigner::new(b.clone(), ED25519_SEED_TEST_A);
        let bytes = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");

        let verifier = Verifier::builder()
            .trusted_signer(a)
            .trusted_signer_key(
                b,
                fc_signature::PublicKey::Ed25519(signer.verifying_key_bytes()),
            )
            .now(now)
            .build()
            .unwrap();
        let out = verifier.verify(&bytes).expect("verify");

        assert_eq!(out.trusted_signers, vec![0]);
        assert_eq!(out.verified_signatures, vec![0]);
    }

    #[test]
    fn crypto_required_but_no_matching_signature() {
        // trusted_signer_key(A, k) but the artifact is signed by B.
        // The structural filter finds nothing, so we get
        // NoTrustedSignature — not NoVerifiedSignature. This documents
        // that the structural check happens first.
        let now = 1_800_000_000;
        let manifest = minimal_manifest(now - 100, Some(now + 3600), None, vec![]);

        let a = Principal::did_web("configured.example.com");
        let b = Principal::did_web("actual-signer.example.com");
        let signer = Ed25519TestSigner::new(b, ED25519_SEED_TEST_A);
        let bytes = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");

        let verifier = Verifier::builder()
            .trusted_signer_key(
                a,
                fc_signature::PublicKey::Ed25519(signer.verifying_key_bytes()),
            )
            .now(now)
            .build()
            .unwrap();
        match verifier.verify(&bytes).unwrap_err() {
            VerifierError::NoTrustedSignature { total: 1 } => {}
            other => panic!("expected NoTrustedSignature, got {other:?}"),
        }
    }

    #[test]
    fn crypto_required_matching_principal_but_wrong_algorithm_key() {
        // trusted_signer_key(A, p256_key) — same principal as the
        // signer, but the key material is for the wrong curve. The
        // artifact is signed with Ed25519. SignatureTable::verify
        // returns AlgorithmKeyMismatch for that entry, and — since it
        // is the only structurally-trusted entry — we aggregate to
        // NoVerifiedSignature.
        let now = 1_800_000_000;
        let manifest = minimal_manifest(now - 100, Some(now + 3600), None, vec![]);

        let signer = Ed25519TestSigner::new(crypto_signer(), ED25519_SEED_TEST_A);
        let bytes = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");

        // Compute a real P-256 public key so PublicKey::P256 parses,
        // guaranteeing the AlgorithmKeyMismatch arm — not
        // PublicKeyParse — is what SignatureTable::verify returns.
        let p256_signing = p256::ecdsa::SigningKey::from_bytes(&P256_SCALAR_TEST_A.into())
            .expect("valid P-256 scalar");
        let p256_bytes = p256_signing
            .verifying_key()
            .to_encoded_point(false)
            .as_bytes()
            .to_vec();

        let verifier = Verifier::builder()
            .trusted_signer_key(crypto_signer(), fc_signature::PublicKey::P256(p256_bytes))
            .now(now)
            .build()
            .unwrap();
        match verifier.verify(&bytes).unwrap_err() {
            VerifierError::NoVerifiedSignature {
                trusted_count,
                key_count,
            } => {
                assert_eq!(trusted_count, 1);
                assert_eq!(key_count, 1);
            }
            other => panic!("expected NoVerifiedSignature, got {other:?}"),
        }
    }

    // ── Delegation-chain verification ─────────────────────────────
    //
    // FC-0007 says the verifier walks the ancestry chain, re-verifies
    // every ancestor under the same trust policy, and enforces four
    // structural properties: parent-hash equality, depth bound,
    // absence of cycles, and expires monotonicity. The tests below
    // exercise each rule on its own — success paths first, then the
    // rejection variants.

    use fc_manifest::DelegationRecord;

    /// Build a delegate manifest from `parent_id`. Same shape as
    /// [`minimal_manifest`] but with a [`DelegationRecord`] pinned to
    /// `parent_id` — depth stays optional because fc-verify does not
    /// consult it (the chain length is authoritative).
    fn delegate_manifest(
        parent_id: [u8; 32],
        issued: i64,
        expires: Option<i64>,
        components: Vec<ComponentDecl>,
    ) -> Manifest {
        Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("auth.example.com"),
            issued,
            not_before: None,
            expires,
            nonce: None,
            components,
            graph: None,
            delegation: Some(DelegationRecord {
                parent: parent_id,
                via: Vec::new(),
                depth: None,
            }),
            metadata: BTreeMap::new(),
            delegation_constraints: BTreeMap::new(),
            static_grants: None,
            security_model_id: None,
        }
    }

    /// Compute the cookie id of `envelope_bytes`. Handy for asserting
    /// against `Verification::delegation_chain` without going through
    /// [`Manifest::cookie_id`] (which requires the manifest itself).
    fn cookie_id_of(envelope_bytes: &[u8]) -> [u8; 32] {
        let env = fc_artifact::Envelope::parse(envelope_bytes).expect("parse");
        let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose parse");
        let mut hasher = Sha256::new();
        hasher.update(&table.payload);
        hasher.finalize().into()
    }

    /// Build a verifier configured with the standard trust principal
    /// and an in-memory parent source.
    fn verifier_with_source(now: i64, source: Arc<dyn ParentSource>) -> Verifier {
        Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .parent_source(source)
            .now(now)
            .build()
            .unwrap()
    }

    #[test]
    fn delegate_verifies_when_parent_in_source_and_trusted() {
        let now = 1_800_000_000;
        // Root cookie — a normal (non-delegating) manifest.
        let root_manifest = minimal_manifest(now - 200, Some(now + 3600), None, vec![]);
        let root_bytes =
            build_envelope(&root_manifest, &BTreeMap::new(), trusted_signer_principal());
        let root_id = cookie_id_of(&root_bytes);

        // Delegate cookie — parent = root_id, expires narrower than
        // root so ChainExpiresWidens does not fire.
        let delegate_manifest = delegate_manifest(root_id, now - 100, Some(now + 1800), vec![]);
        let delegate_bytes = build_envelope(
            &delegate_manifest,
            &BTreeMap::new(),
            trusted_signer_principal(),
        );

        let mut source = MemoryParentSource::new();
        source.insert(root_bytes.clone());
        let verifier = verifier_with_source(now, Arc::new(source));

        let out = verifier.verify(&delegate_bytes).expect("verify delegate");
        assert_eq!(out.delegation_chain, vec![root_id]);
        assert_eq!(out.delegation_depth, 1);
        assert_eq!(out.cookie_id, delegate_manifest.cookie_id());
    }

    #[test]
    fn delegate_rejected_when_parent_source_missing() {
        // No `parent_source` on the builder → verifying a delegate
        // must yield `ParentSourceMissing`, not silently succeed.
        let now = 1_800_000_000;
        let root_manifest = minimal_manifest(now - 200, Some(now + 3600), None, vec![]);
        let root_bytes =
            build_envelope(&root_manifest, &BTreeMap::new(), trusted_signer_principal());
        let root_id = cookie_id_of(&root_bytes);

        let delegate_manifest = delegate_manifest(root_id, now - 100, Some(now + 1800), vec![]);
        let delegate_bytes = build_envelope(
            &delegate_manifest,
            &BTreeMap::new(),
            trusted_signer_principal(),
        );

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .build()
            .unwrap();
        match verifier.verify(&delegate_bytes).unwrap_err() {
            VerifierError::ParentSourceMissing => {}
            other => panic!("expected ParentSourceMissing, got {other:?}"),
        }
    }

    #[test]
    fn delegate_rejected_when_parent_not_in_source() {
        // Parent id well-formed but absent from the source →
        // ParentResolve(NotFound). Confirms the source's own
        // NotFound propagates as-is.
        let now = 1_800_000_000;
        let root_manifest = minimal_manifest(now - 200, Some(now + 3600), None, vec![]);
        let root_bytes =
            build_envelope(&root_manifest, &BTreeMap::new(), trusted_signer_principal());
        let root_id = cookie_id_of(&root_bytes);

        let delegate_manifest = delegate_manifest(root_id, now - 100, Some(now + 1800), vec![]);
        let delegate_bytes = build_envelope(
            &delegate_manifest,
            &BTreeMap::new(),
            trusted_signer_principal(),
        );

        // Empty source — never populated with the root envelope.
        let source = MemoryParentSource::new();
        let verifier = verifier_with_source(now, Arc::new(source));
        match verifier.verify(&delegate_bytes).unwrap_err() {
            VerifierError::ParentResolve(ParentSourceError::NotFound(id_hex)) => {
                assert_eq!(id_hex, hex(&root_id));
            }
            other => panic!("expected ParentResolve(NotFound), got {other:?}"),
        }
    }

    #[test]
    fn delegate_rejected_when_parent_id_hash_mismatch() {
        // Build a delegate whose declared parent id points at a
        // different cookie than the one the source resolves. The
        // source is populated with root_a (so the fetch by root_a_id
        // succeeds) but the delegate's manifest names root_b_id.
        // The source has no entry for root_b_id, so we bypass
        // NotFound by wiring a mock ParentSource that ignores the
        // request and always returns root_a. The verifier catches
        // the mismatch after recursing into root_a.
        let now = 1_800_000_000;
        let root_a_manifest = minimal_manifest(now - 200, Some(now + 3600), None, vec![]);
        let root_a_bytes = build_envelope(
            &root_a_manifest,
            &BTreeMap::new(),
            trusted_signer_principal(),
        );
        let root_a_id = cookie_id_of(&root_a_bytes);

        // A distinct root cookie — different manifest, different id.
        let root_b_manifest = minimal_manifest(now - 150, Some(now + 3600), None, vec![]);
        let root_b_bytes = build_envelope(
            &root_b_manifest,
            &BTreeMap::new(),
            trusted_signer_principal(),
        );
        let root_b_id = cookie_id_of(&root_b_bytes);
        assert_ne!(root_a_id, root_b_id);

        // The delegate claims root_b_id as its parent.
        let delegate_manifest = delegate_manifest(root_b_id, now - 100, Some(now + 1800), vec![]);
        let delegate_bytes = build_envelope(
            &delegate_manifest,
            &BTreeMap::new(),
            trusted_signer_principal(),
        );

        // Mock source that always returns root_a regardless of
        // request — simulates a compromised registry.
        struct AlwaysReturns(Vec<u8>);
        impl ParentSource for AlwaysReturns {
            fn fetch(&self, _: &[u8; 32]) -> Result<Vec<u8>, ParentSourceError> {
                Ok(self.0.clone())
            }
        }

        let source: Arc<dyn ParentSource> = Arc::new(AlwaysReturns(root_a_bytes.clone()));
        let verifier = verifier_with_source(now, source);
        match verifier.verify(&delegate_bytes).unwrap_err() {
            VerifierError::ChainHashMismatch { declared, actual } => {
                assert_eq!(declared, hex(&root_b_id));
                assert_eq!(actual, hex(&root_a_id));
            }
            other => panic!("expected ChainHashMismatch, got {other:?}"),
        }
    }

    #[test]
    fn delegate_rejected_when_depth_exceeds_max() {
        // Build a 3-delegation chain (root → d1 → d2 → d3), verify
        // d3 with max = 2. The eager depth guard aborts at the point
        // we would recurse to the third ancestor — the leaf's chain
        // is at least 3 entries, which exceeds 2.
        let now = 1_800_000_000;
        let root = minimal_manifest(now - 400, Some(now + 3600), None, vec![]);
        let root_bytes = build_envelope(&root, &BTreeMap::new(), trusted_signer_principal());
        let root_id = cookie_id_of(&root_bytes);

        let d1 = delegate_manifest(root_id, now - 300, Some(now + 3600), vec![]);
        let d1_bytes = build_envelope(&d1, &BTreeMap::new(), trusted_signer_principal());
        let d1_id = cookie_id_of(&d1_bytes);

        let d2 = delegate_manifest(d1_id, now - 200, Some(now + 3600), vec![]);
        let d2_bytes = build_envelope(&d2, &BTreeMap::new(), trusted_signer_principal());
        let d2_id = cookie_id_of(&d2_bytes);

        let d3 = delegate_manifest(d2_id, now - 100, Some(now + 3600), vec![]);
        let d3_bytes = build_envelope(&d3, &BTreeMap::new(), trusted_signer_principal());

        let mut source = MemoryParentSource::new();
        source.insert(root_bytes.clone());
        source.insert(d1_bytes.clone());
        source.insert(d2_bytes.clone());

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .parent_source(Arc::new(source))
            .max_delegation_depth(2)
            .now(now)
            .build()
            .unwrap();

        match verifier.verify(&d3_bytes).unwrap_err() {
            VerifierError::ChainTooDeep { depth, max } => {
                assert!(
                    depth > max,
                    "reported depth {depth} should exceed max {max}"
                );
                assert_eq!(max, 2);
            }
            other => panic!("expected ChainTooDeep, got {other:?}"),
        }
    }

    #[test]
    fn two_level_chain_verifies_end_to_end() {
        // Build root → A → B, verify B, assert delegation_chain =
        // [root_id, A_id] (root-first) and delegation_depth = 2.
        let now = 1_800_000_000;
        let root = minimal_manifest(now - 300, Some(now + 3600), None, vec![]);
        let root_bytes = build_envelope(&root, &BTreeMap::new(), trusted_signer_principal());
        let root_id = cookie_id_of(&root_bytes);

        let a_manifest = delegate_manifest(root_id, now - 200, Some(now + 3600), vec![]);
        let a_bytes = build_envelope(&a_manifest, &BTreeMap::new(), trusted_signer_principal());
        let a_id = cookie_id_of(&a_bytes);

        let b_manifest = delegate_manifest(a_id, now - 100, Some(now + 1800), vec![]);
        let b_bytes = build_envelope(&b_manifest, &BTreeMap::new(), trusted_signer_principal());

        let mut source = MemoryParentSource::new();
        source.insert(root_bytes.clone());
        source.insert(a_bytes.clone());

        let verifier = verifier_with_source(now, Arc::new(source));
        let out = verifier.verify(&b_bytes).expect("verify two-level chain");

        // Root-first, excluding the delegate itself.
        assert_eq!(out.delegation_chain, vec![root_id, a_id]);
        assert_eq!(out.delegation_depth, 2);
    }

    #[test]
    fn delegate_rejected_when_child_expires_widens_parent() {
        // Root expires at now + 1_000_000; delegate expires at
        // now + 2_000_000 (later than parent). FC-0007 §Delegation
        // timing forbids widening.
        let now = 1_800_000_000;
        let parent_expires = now + 1_000_000;
        let child_expires = now + 2_000_000;

        let root = minimal_manifest(now - 100, Some(parent_expires), None, vec![]);
        let root_bytes = build_envelope(&root, &BTreeMap::new(), trusted_signer_principal());
        let root_id = cookie_id_of(&root_bytes);

        let child_manifest = delegate_manifest(root_id, now - 50, Some(child_expires), vec![]);
        let child_bytes = build_envelope(
            &child_manifest,
            &BTreeMap::new(),
            trusted_signer_principal(),
        );

        let mut source = MemoryParentSource::new();
        source.insert(root_bytes.clone());
        let verifier = verifier_with_source(now, Arc::new(source));

        match verifier.verify(&child_bytes).unwrap_err() {
            VerifierError::ChainExpiresWidens {
                expires,
                parent_expires: p_exp,
            } => {
                assert_eq!(expires, child_expires);
                assert_eq!(p_exp, parent_expires);
            }
            other => panic!("expected ChainExpiresWidens, got {other:?}"),
        }
    }

    #[test]
    fn delegation_cycle_detected() {
        // Contrive a cycle by wiring a parent source that resolves
        // every request to the same delegate envelope. When the
        // verifier walks up from the leaf, it re-fetches the leaf
        // itself as the parent — the cookie id it computes is
        // already in `seen`.
        let now = 1_800_000_000;
        let dummy_parent_id = fc_testing::synthetic_id(b"nowhere");
        let leaf_manifest = delegate_manifest(dummy_parent_id, now - 100, Some(now + 1800), vec![]);
        let leaf_bytes =
            build_envelope(&leaf_manifest, &BTreeMap::new(), trusted_signer_principal());
        let leaf_id = cookie_id_of(&leaf_bytes);

        struct CycleSource(Vec<u8>);
        impl ParentSource for CycleSource {
            fn fetch(&self, _: &[u8; 32]) -> Result<Vec<u8>, ParentSourceError> {
                Ok(self.0.clone())
            }
        }

        let source: Arc<dyn ParentSource> = Arc::new(CycleSource(leaf_bytes.clone()));
        // Set max delegation depth well above what a well-formed
        // chain would ever need, so ChainTooDeep does not fire
        // before ChainCycle.
        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .parent_source(source)
            .max_delegation_depth(16)
            .now(now)
            .build()
            .unwrap();

        match verifier.verify(&leaf_bytes).unwrap_err() {
            VerifierError::ChainCycle(id) => {
                assert_eq!(id, hex(&leaf_id));
            }
            other => panic!("expected ChainCycle, got {other:?}"),
        }
    }

    #[test]
    fn non_delegate_cookie_reports_zero_depth_and_empty_chain() {
        // Pins the invariant that a root cookie's Verification has an
        // empty delegation_chain and depth == 0 — critical for callers
        // that switch on delegation_depth to decide whether to expect
        // ancestors.
        let now = 1_800_000_000;
        let root = minimal_manifest(now - 100, Some(now + 3600), None, vec![]);
        let root_bytes = build_envelope(&root, &BTreeMap::new(), trusted_signer_principal());

        // Even a verifier configured with a parent_source must return
        // the non-delegate answer when no delegation record is present.
        let source = MemoryParentSource::new();
        let verifier = verifier_with_source(now, Arc::new(source));
        let out = verifier.verify(&root_bytes).expect("verify root");
        assert!(out.delegation_chain.is_empty());
        assert_eq!(out.delegation_depth, 0);
    }

    #[test]
    fn ancestor_signature_failure_surfaces_from_recursion() {
        // The parent envelope in the source is signed by a principal
        // the verifier does not trust. FC-0007 §Signature inheritance
        // says the whole chain fails when any ancestor fails
        // admission — the verifier surfaces the ancestor's own error
        // variant (NoTrustedSignature), not a delegation-specific
        // wrapper, because "delegation never contributes a novel
        // error class" (FC-0007 §Trust model summary).
        let now = 1_800_000_000;
        let hostile = Principal::did_web("evil.example.com");

        let root_manifest = minimal_manifest(now - 200, Some(now + 3600), None, vec![]);
        let root_bytes = build_envelope(&root_manifest, &BTreeMap::new(), hostile);
        let root_id = cookie_id_of(&root_bytes);

        // The delegate is signed by the trusted principal but names a
        // parent whose signer we do not trust.
        let delegate_manifest = delegate_manifest(root_id, now - 100, Some(now + 1800), vec![]);
        let delegate_bytes = build_envelope(
            &delegate_manifest,
            &BTreeMap::new(),
            trusted_signer_principal(),
        );

        let mut source = MemoryParentSource::new();
        source.insert(root_bytes.clone());
        let verifier = verifier_with_source(now, Arc::new(source));
        match verifier.verify(&delegate_bytes).unwrap_err() {
            VerifierError::NoTrustedSignature { total } => assert_eq!(total, 1),
            other => {
                panic!("expected NoTrustedSignature from ancestor, got {other:?}")
            }
        }
    }

    #[test]
    fn crypto_verified_delegate_chain_end_to_end() {
        // Same trust policy end-to-end (`trusted_signer_key` with a
        // real Ed25519 public key), same signer at every hop.
        // Confirms the delegation walk composes correctly with the
        // crypto-verification path: ancestors are re-verified under
        // the identical key policy.
        use fc_signer_software::Ed25519Signer;

        let now = 1_800_000_000;
        let principal = Principal::did_web("crypto.example.com");
        let signer = Ed25519Signer::from_seed([0x22; 32], principal.clone());

        // Root cookie.
        let root = minimal_manifest(now - 200, Some(now + 3600), None, vec![]);
        let root_bytes = fc_issuer::issue(&root, &BTreeMap::new(), &signer).expect("root issue");
        let root_id = cookie_id_of(&root_bytes);

        // Delegate cookie.
        let delegate = delegate_manifest(root_id, now - 100, Some(now + 1800), vec![]);
        let delegate_bytes =
            fc_issuer::issue(&delegate, &BTreeMap::new(), &signer).expect("delegate issue");

        let mut source = MemoryParentSource::new();
        source.insert(root_bytes.clone());

        let verifier = Verifier::builder()
            .trusted_signer_key(principal, signer.public_key())
            .parent_source(Arc::new(source))
            .now(now)
            .build()
            .unwrap();
        let out = verifier
            .verify(&delegate_bytes)
            .expect("crypto-verified chain must succeed");

        assert_eq!(out.delegation_chain, vec![root_id]);
        assert_eq!(out.delegation_depth, 1);
        // Verified signature was recorded for the delegate itself;
        // ancestors' verified_signatures live in their (dropped)
        // Verification and are not surfaced here.
        assert_eq!(out.verified_signatures, vec![0]);
    }

    #[test]
    fn expires_widening_check_skipped_when_parent_omits_expires() {
        // FC-0007 timing says the aggregate is bounded by whichever
        // cookie names a bound. A parent without `expires` cannot be
        // widened — the child's own `expires` is authoritative and
        // the check must not fire.
        let now = 1_800_000_000;
        let root = minimal_manifest(now - 200, None, None, vec![]);
        let root_bytes = build_envelope(&root, &BTreeMap::new(), trusted_signer_principal());
        let root_id = cookie_id_of(&root_bytes);

        // Child sets an expires — parent leaves it open. No widening.
        let delegate_manifest = delegate_manifest(root_id, now - 100, Some(now + 3600), vec![]);
        let delegate_bytes = build_envelope(
            &delegate_manifest,
            &BTreeMap::new(),
            trusted_signer_principal(),
        );

        let mut source = MemoryParentSource::new();
        source.insert(root_bytes.clone());
        let verifier = verifier_with_source(now, Arc::new(source));
        verifier
            .verify(&delegate_bytes)
            .expect("open-parent-expires must accept a bounded child");
    }

    // ── FC-0021 PrincipalResolverRegistry integration ─────────────
    //
    // These tests exercise the
    // `VerifierBuilder::with_principal_resolver_registry` path.
    // Envelopes are signed by a real Ed25519 key whose principal is a
    // `did:key` value; the verifier is configured only with the
    // resolver registry (no `trusted_signer` / `trusted_signer_key`),
    // so verification must succeed via the resolver path or fail with
    // a resolver-specific error.

    use fc_principal_resolver::{
        DidKeyResolver, PrincipalResolver, PrincipalResolverRegistry, ResolveError,
        ResolveMetadata, ResolvedPrincipal,
    };

    /// Base58btc-encode `input` using the Bitcoin alphabet. Small
    /// hand-rolled encoder so this test module does not need `bs58`
    /// as a dev-dep. Matches the decoder shipped by
    /// `fc-principal-resolver`.
    fn base58btc_encode(input: &[u8]) -> String {
        const ALPHABET: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
        let leading_zeros = input.iter().take_while(|&&b| b == 0).count();
        let mut digits: Vec<u8> = Vec::new();
        for &byte in input {
            let mut carry = byte as u32;
            for d in digits.iter_mut() {
                let v = (*d as u32) * 256 + carry;
                *d = (v % 58) as u8;
                carry = v / 58;
            }
            while carry > 0 {
                digits.push((carry % 58) as u8);
                carry /= 58;
            }
        }
        let mut out = String::with_capacity(leading_zeros + digits.len());
        for _ in 0..leading_zeros {
            out.push('1');
        }
        for d in digits.iter().rev() {
            out.push(ALPHABET[*d as usize] as char);
        }
        out
    }

    /// Build the FC-0021 `did:key` string for a raw Ed25519 public
    /// key: `z` + base58btc(0xed 0x01 || raw).
    fn did_key_from_ed25519(raw: &[u8; 32]) -> String {
        let mut payload = vec![0xed, 0x01];
        payload.extend_from_slice(raw);
        format!("z{}", base58btc_encode(&payload))
    }

    #[test]
    fn resolver_registry_verifies_did_key_signature() {
        // A signer whose principal is `did:key:z6Mk…` derived from
        // its own public key. The verifier is configured only with a
        // resolver registry containing `DidKeyResolver` — no
        // trusted_signer / trusted_signer_key at all. Verification
        // must succeed via the resolver path.
        let now = 1_800_000_000;
        let signing_seed = ED25519_SEED_TEST_A;
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&signing_seed);
        let pubkey_bytes: [u8; 32] = signing_key.verifying_key().to_bytes();
        let did_key_value = did_key_from_ed25519(&pubkey_bytes);
        let principal = Principal::did_key(&did_key_value);

        let manifest = minimal_manifest(now - 100, Some(now + 3600), None, vec![]);
        let signer = Ed25519TestSigner::new(principal.clone(), signing_seed);
        let bytes = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");

        let mut registry = PrincipalResolverRegistry::new();
        registry
            .register(Arc::new(DidKeyResolver::new()))
            .expect("first registration");

        let verifier = Verifier::builder()
            .with_principal_resolver_registry(Arc::new(registry))
            .now(now)
            .build()
            .expect("builder");
        let out = verifier
            .verify(&bytes)
            .expect("resolver-only trust path must succeed");

        assert_eq!(out.trusted_signers, vec![0]);
        assert_eq!(out.verified_signatures, vec![0]);
    }

    #[test]
    fn resolver_registry_reports_unknown_signer_on_resolver_error() {
        // A `did:web` signer, verifier configured with only an
        // `OpaqueResolver`-shaped resolver whose `resolve` always
        // errors. Because there are no trusted_signer_key entries,
        // the resolver fallback fires, errors, and surfaces
        // UnknownSigner.
        let now = 1_800_000_000;
        // Custom resolver that owns the `did:web` scheme but always
        // errors — mirrors what a resolver would do when its
        // network transport failed.
        struct FailingResolver;
        impl PrincipalResolver for FailingResolver {
            fn scheme(&self) -> &str {
                "did:web"
            }
            fn resolve(&self, _v: &str) -> Result<ResolvedPrincipal, ResolveError> {
                Err(ResolveError::NetworkError("stub failure".to_string()))
            }
        }

        let manifest = minimal_manifest(now - 100, Some(now + 3600), None, vec![]);
        let signer_principal = Principal::did_web("test.example.com");
        let signer = Ed25519TestSigner::new(signer_principal.clone(), ED25519_SEED_TEST_A);
        let bytes = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");

        let mut registry = PrincipalResolverRegistry::new();
        registry
            .register(Arc::new(FailingResolver))
            .expect("register failing resolver");

        let verifier = Verifier::builder()
            .with_principal_resolver_registry(Arc::new(registry))
            .now(now)
            .build()
            .expect("builder");
        match verifier.verify(&bytes) {
            Err(VerifierError::UnknownSigner { principal, cause }) => {
                assert_eq!(principal, signer_principal);
                assert!(
                    cause.contains("stub failure"),
                    "expected cause to include resolver message, got: {cause}",
                );
            }
            Err(other) => panic!("expected UnknownSigner, got {other:?}"),
            Ok(_) => panic!("verification unexpectedly succeeded"),
        }
    }

    #[test]
    fn resolver_registry_leaves_pinned_key_path_intact() {
        // If a caller pins a key for the entry's principal, the
        // pinned key wins even when a resolver is also configured.
        // Attach a resolver whose returned key would NOT verify; the
        // pinned (correct) key must still cause verification to
        // succeed. Guards against a future refactor that
        // accidentally lets the resolver override the pinned path.
        let now = 1_800_000_000;
        let signer_principal = crypto_signer();
        let signer = Ed25519TestSigner::new(signer_principal.clone(), ED25519_SEED_TEST_A);
        let manifest = minimal_manifest(now - 100, Some(now + 3600), None, vec![]);
        let bytes = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");

        // Resolver that owns `did:web` and returns a wrong key —
        // any signature check against it would fail. We register it
        // to prove it is NOT consulted for a principal that has a
        // pinned key.
        struct WrongKeyResolver;
        impl PrincipalResolver for WrongKeyResolver {
            fn scheme(&self) -> &str {
                "did:web"
            }
            fn resolve(&self, _v: &str) -> Result<ResolvedPrincipal, ResolveError> {
                Ok(ResolvedPrincipal {
                    principal: Principal::did_web("wrong"),
                    key: PublicKey::Ed25519([0xff; 32]),
                    metadata: ResolveMetadata {
                        source_scheme: "did:web".to_string(),
                        fingerprint: None,
                        not_before: None,
                        not_after: None,
                    },
                })
            }
        }
        let mut registry = PrincipalResolverRegistry::new();
        registry
            .register(Arc::new(WrongKeyResolver))
            .expect("register");

        let verifier = Verifier::builder()
            .trusted_signer_key(
                signer_principal.clone(),
                PublicKey::Ed25519(signer.verifying_key_bytes()),
            )
            .with_principal_resolver_registry(Arc::new(registry))
            .now(now)
            .build()
            .expect("builder");
        let out = verifier
            .verify(&bytes)
            .expect("pinned key must win over the resolver");
        assert_eq!(out.trusted_signers, vec![0]);
        assert_eq!(out.verified_signatures, vec![0]);
    }

    #[test]
    fn resolver_registry_no_signer_returns_no_verified_when_scheme_unknown() {
        // Resolver registry contains an unrelated scheme; the signer
        // is `did:web`. The lookup returns None (not an error), so
        // verification falls through to `NoVerifiedSignature`, NOT
        // `UnknownSigner`.
        struct UnrelatedSchemeStub;
        impl PrincipalResolver for UnrelatedSchemeStub {
            fn scheme(&self) -> &str {
                "unrelated"
            }
            fn resolve(&self, _v: &str) -> Result<ResolvedPrincipal, ResolveError> {
                Err(ResolveError::UnsupportedScheme("stub".into()))
            }
        }

        let now = 1_800_000_000;
        let manifest = minimal_manifest(now - 100, Some(now + 3600), None, vec![]);
        let signer =
            Ed25519TestSigner::new(Principal::did_web("test.example.com"), ED25519_SEED_TEST_A);
        let bytes = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");

        let mut registry = PrincipalResolverRegistry::new();
        registry
            .register(Arc::new(UnrelatedSchemeStub))
            .expect("register");

        let verifier = Verifier::builder()
            .with_principal_resolver_registry(Arc::new(registry))
            .now(now)
            .build()
            .expect("builder");
        match verifier.verify(&bytes) {
            Err(VerifierError::NoVerifiedSignature { .. }) => {}
            Err(other) => panic!("expected NoVerifiedSignature, got {other:?}"),
            Ok(_) => panic!("verification unexpectedly succeeded"),
        }
    }

    // FC-0006 ChainMetadata surfacing is now covered by the wave-25
    // retrofits under `tests/chain_metadata_shared_helpers.rs`, which
    // exercise the same properties via `fc_testing::MockPrincipalResolver`
    // and `PrincipalResolverRegistryBuilder`.

    // ── FC-0031 §6 security-model bindings ────────────────────────

    fn dummy_model_id(seed: u8) -> ModelId {
        ModelId([seed; security_model_core::MODEL_ID_LEN])
    }

    /// Sibling of [`minimal_manifest`] that lets the caller set
    /// `security_model_id`. Kept local to this section so the
    /// broader test harness stays untouched.
    fn minimal_manifest_with_model(
        issued: i64,
        expires: Option<i64>,
        security_model_id: Option<ModelId>,
    ) -> Manifest {
        let mut m = minimal_manifest(issued, expires, None, Vec::new());
        m.security_model_id = security_model_id;
        m
    }

    fn delegate_manifest_with_model(
        parent_id: [u8; 32],
        issued: i64,
        expires: Option<i64>,
        security_model_id: Option<ModelId>,
    ) -> Manifest {
        let mut m = delegate_manifest(parent_id, issued, expires, Vec::new());
        m.security_model_id = security_model_id;
        m
    }

    #[test]
    fn verification_surfaces_security_model_id_accessor() {
        let now = 1_800_000_000;
        let model = dummy_model_id(0x77);
        let manifest = minimal_manifest_with_model(now - 100, Some(now + 3600), Some(model));
        let bytes = build_envelope(&manifest, &BTreeMap::new(), trusted_signer_principal());

        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .build()
            .unwrap();
        let out = verifier.verify(&bytes).expect("verify");
        assert_eq!(out.security_model_id(), Some(model));
    }

    #[test]
    fn require_security_model_matches_ok() {
        let now = 1_800_000_000;
        let model = dummy_model_id(0x88);
        let manifest = minimal_manifest_with_model(now - 100, Some(now + 3600), Some(model));
        let bytes = build_envelope(&manifest, &BTreeMap::new(), trusted_signer_principal());
        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .build()
            .unwrap();
        let out = verifier.verify(&bytes).expect("verify");
        out.require_security_model(model).expect("model matches");
    }

    #[test]
    fn require_security_model_rejects_absent_id() {
        let now = 1_800_000_000;
        let manifest = minimal_manifest_with_model(now - 100, Some(now + 3600), None);
        let bytes = build_envelope(&manifest, &BTreeMap::new(), trusted_signer_principal());
        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .build()
            .unwrap();
        let out = verifier.verify(&bytes).expect("verify");
        let err = out
            .require_security_model(dummy_model_id(0xaa))
            .expect_err("<absent> should not satisfy a required model");
        match err {
            VerifierError::ExpectedSecurityModel { actual, .. } => {
                assert_eq!(actual, "<absent>");
            }
            other => panic!("expected ExpectedSecurityModel, got {other:?}"),
        }
    }

    #[test]
    fn require_security_model_rejects_wrong_id() {
        let now = 1_800_000_000;
        let manifest =
            minimal_manifest_with_model(now - 100, Some(now + 3600), Some(dummy_model_id(0xbb)));
        let bytes = build_envelope(&manifest, &BTreeMap::new(), trusted_signer_principal());
        let verifier = Verifier::builder()
            .trusted_signer(trusted_signer_principal())
            .now(now)
            .build()
            .unwrap();
        let out = verifier.verify(&bytes).expect("verify");
        let err = out
            .require_security_model(dummy_model_id(0xcc))
            .expect_err("mismatch must be rejected");
        assert!(matches!(err, VerifierError::ExpectedSecurityModel { .. }));
    }

    #[test]
    fn chain_rejected_when_delegate_and_parent_model_ids_differ() {
        // Chain integrity — a delegate carrying a *different* model id
        // than its parent must be rejected at verify time, even
        // though nothing else about the two levels conflicts.
        let now = 1_800_000_000;
        let parent_model = dummy_model_id(0x11);
        let child_model = dummy_model_id(0x22);

        let root_manifest =
            minimal_manifest_with_model(now - 200, Some(now + 3600), Some(parent_model));
        let root_bytes =
            build_envelope(&root_manifest, &BTreeMap::new(), trusted_signer_principal());
        let root_id = cookie_id_of(&root_bytes);

        let delegate_manifest =
            delegate_manifest_with_model(root_id, now - 100, Some(now + 1800), Some(child_model));
        let delegate_bytes = build_envelope(
            &delegate_manifest,
            &BTreeMap::new(),
            trusted_signer_principal(),
        );

        let mut source = MemoryParentSource::new();
        source.insert(root_bytes);
        let verifier = verifier_with_source(now, Arc::new(source));
        let err = verifier
            .verify(&delegate_bytes)
            .expect_err("mismatched chain model must be rejected");
        assert!(
            matches!(err, VerifierError::ChainSecurityModelMismatch { .. }),
            "expected ChainSecurityModelMismatch, got {err:?}"
        );
    }

    #[test]
    fn chain_accepts_matching_model_ids_across_delegation() {
        let now = 1_800_000_000;
        let model = dummy_model_id(0x33);

        let root_manifest = minimal_manifest_with_model(now - 200, Some(now + 3600), Some(model));
        let root_bytes =
            build_envelope(&root_manifest, &BTreeMap::new(), trusted_signer_principal());
        let root_id = cookie_id_of(&root_bytes);

        let delegate_manifest =
            delegate_manifest_with_model(root_id, now - 100, Some(now + 1800), Some(model));
        let delegate_bytes = build_envelope(
            &delegate_manifest,
            &BTreeMap::new(),
            trusted_signer_principal(),
        );

        let mut source = MemoryParentSource::new();
        source.insert(root_bytes);
        let verifier = verifier_with_source(now, Arc::new(source));
        let out = verifier.verify(&delegate_bytes).expect("verify delegate");
        assert_eq!(out.security_model_id(), Some(model));
    }

    #[test]
    fn chain_accepts_inherited_model_when_delegate_omits_id() {
        // parent Some / child None is a legitimate inheritance shape
        // — the issuer test suite already exercises the rewrite; the
        // verify-time contract is that this composition is not
        // itself a chain error.
        let now = 1_800_000_000;
        let model = dummy_model_id(0x44);

        let root_manifest = minimal_manifest_with_model(now - 200, Some(now + 3600), Some(model));
        let root_bytes =
            build_envelope(&root_manifest, &BTreeMap::new(), trusted_signer_principal());
        let root_id = cookie_id_of(&root_bytes);

        let delegate_manifest =
            delegate_manifest_with_model(root_id, now - 100, Some(now + 1800), None);
        let delegate_bytes = build_envelope(
            &delegate_manifest,
            &BTreeMap::new(),
            trusted_signer_principal(),
        );

        let mut source = MemoryParentSource::new();
        source.insert(root_bytes);
        let verifier = verifier_with_source(now, Arc::new(source));
        let _ = verifier.verify(&delegate_bytes).expect("verify delegate");
    }
}
