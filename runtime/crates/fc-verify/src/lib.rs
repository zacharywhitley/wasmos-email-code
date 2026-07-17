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

use std::collections::BTreeMap;
use std::sync::Arc;

use sha2::{Digest, Sha256};
use thiserror::Error;

use fc_graph::{Graph, NodeId};
use fc_manifest::{ComponentSource, Manifest, Principal};
use fc_registry::{Registry, RegistryError};
use fc_signature::{PublicKey, SignatureEntry, SignatureTable};

/// Default clock-skew tolerance applied to `issued` when no explicit
/// value is set on the [`VerifierBuilder`]. Chosen to match typical
/// NTP-loose clocks (a few minutes).
pub const DEFAULT_SKEW_SECONDS: u32 = 300;

/// A configured verifier.
///
/// Construct via [`Verifier::builder`]; every field is set through
/// [`VerifierBuilder`] and validated at [`VerifierBuilder::build`]
/// time so [`Verifier::verify`] never fails on a policy-shape error.
pub struct Verifier {
    trusted_signers: Vec<Principal>,
    trusted_signer_keys: Vec<(Principal, PublicKey)>,
    registry: Option<Arc<dyn Registry>>,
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
            .field("registry", &self.registry.as_ref().map(|_| "<dyn Registry>"))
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
    skew_seconds: Option<u32>,
    now: Option<i64>,
}

impl std::fmt::Debug for VerifierBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VerifierBuilder")
            .field("trusted_signers", &self.trusted_signers)
            .field("trusted_signer_keys", &self.trusted_signer_keys)
            .field("registry", &self.registry.as_ref().map(|_| "<dyn Registry>"))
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
}

impl Verifier {
    /// Run the FC-0005 Phases 1..5 verification prelude against
    /// `envelope_bytes`.
    ///
    /// See the crate-level docs for the exact pipeline; the short
    /// version is: parse envelope, parse signature table, canonical-
    /// parse manifest, check timing, filter by trust, build the graph,
    /// resolve component bytes.
    pub fn verify(&self, envelope_bytes: &[u8]) -> Result<Verification, VerifierError> {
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
        let mut trusted_signers: Vec<usize> = Vec::new();
        for (i, entry) in signatures.entries.iter().enumerate() {
            if self.is_trusted(entry) {
                trusted_signers.push(i);
            }
        }
        if trusted_signers.is_empty() {
            return Err(VerifierError::NoTrustedSignature {
                total: signatures.entries.len(),
            });
        }

        // 5b. Cryptographic verification. Only runs when the builder
        //     gathered at least one keyed trust entry. For each
        //     structurally-trusted entry, walk the keyed trust list
        //     and call SignatureTable::verify against every key whose
        //     principal matches. The first key that succeeds locks in
        //     the entry as verified; individual failures
        //     (VerificationFailed, AlgorithmKeyMismatch,
        //     PublicKeyParse, UnsupportedAlgorithmForVerify) are
        //     collected — not aborted — because a caller may have
        //     legitimate reasons to configure keys that don't cover
        //     every algorithm on the wire (e.g. an operator rotating
        //     from ES256 to EdDSA with both algorithms present).
        let crypto_required = !self.trusted_signer_keys.is_empty();
        let mut verified_signatures: Vec<usize> = Vec::new();
        if crypto_required {
            let external_aad = fc_artifact::external_aad(envelope.version);
            for &i in &trusted_signers {
                let entry = &signatures.entries[i];
                for (principal, key) in &self.trusted_signer_keys {
                    if !signer_matches(entry, principal) {
                        continue;
                    }
                    if signatures.verify(entry, &external_aad, key).is_ok() {
                        verified_signatures.push(i);
                        break;
                    }
                }
            }
            if verified_signatures.is_empty() {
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

        // 7. Resolve component bytes. Embedded components come from
        //    the envelope's component bag (already hash-checked by
        //    Envelope::parse); non-embedded ones go through the
        //    injected registry.
        let components = self.resolve_components(&manifest, &envelope)?;

        // 8. Graph.
        let graph = Graph::build(&manifest)?;
        let verified_graph = VerifiedGraph::from_graph(&graph);

        Ok(Verification {
            envelope,
            manifest,
            cookie_id,
            signatures,
            trusted_signers,
            verified_signatures,
            graph: verified_graph,
            components,
        })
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
                            return Err(VerifierError::Registry(
                                RegistryError::NotFound(hex(&comp.id)),
                            ));
                        }
                    }
                }
                // Non-embedded sources are FC-0008's job: hand them
                // to the registry if we have one, else surface the
                // missing dependency.
                ComponentSource::Oci(_)
                | ComponentSource::Https(_)
                | ComponentSource::Cas(_) => {
                    let Some(reg) = &self.registry else {
                        return Err(VerifierError::Registry(RegistryError::NotFound(
                            hex(&comp.id),
                        )));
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
/// [`fc_signature::Principal`]) and a policy-configured trusted
/// principal (from [`fc_manifest::Principal`]). The two enums are
/// distinct types with the same shape; this bridge is the single
/// point that keeps them in step.
fn signer_matches(entry: &SignatureEntry, trusted: &Principal) -> bool {
    use fc_signature::Principal as Sig;
    match (&entry.signer, trusted) {
        (Sig::DidWeb(a), Principal::DidWeb(b)) => a == b,
        (Sig::DidKey(a), Principal::DidKey(b)) => a == b,
        (Sig::Spiffe(a), Principal::Spiffe(b)) => a == b,
        (Sig::Opaque(a), Principal::Opaque(b)) => a == b,
        _ => false,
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
    use fc_manifest::{
        ComponentDecl, ComponentRole, ComponentSource, MANIFEST_VERSION,
    };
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
            issuer: Principal::DidWeb("auth.example.com".into()),
            issued,
            not_before,
            expires,
            nonce: None,
            components,
            graph: None,
            delegation: None,
            metadata: BTreeMap::new(),
        }
    }

    fn trusted_signer_principal() -> Principal {
        Principal::DidWeb("test.example.com".into())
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
        let bytes = build_envelope(&manifest, &BTreeMap::new(), Principal::DidWeb("evil.example.com".into()));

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
        let bytes = build_envelope(&manifest, &BTreeMap::new(), Principal::DidKey(signer_value.clone()));

        let verifier = Verifier::builder()
            .trusted_signer(Principal::DidWeb(signer_value))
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
            VerifierError::IssuedInFuture { issued, now: n, skew } => {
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
        let value: ciborium::Value =
            ciborium::de::from_reader(&canonical_payload[..]).unwrap();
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
            iana, CoseSignBuilder, CoseSignatureBuilder, HeaderBuilder,
            TaggedCborSerializable,
        };
        let (ty, val) = match &principal {
            Principal::DidWeb(s) => ("did:web", s.as_str()),
            Principal::DidKey(s) => ("did:key", s.as_str()),
            Principal::Spiffe(s) => ("spiffe", s.as_str()),
            Principal::Opaque(s) => ("opaque", s.as_str()),
        };
        let signer_map = ciborium::Value::Map(vec![
            (
                ciborium::Value::Text("type".into()),
                ciborium::Value::Text(ty.into()),
            ),
            (
                ciborium::Value::Text("value".into()),
                ciborium::Value::Text(val.into()),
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
        Principal::DidWeb("crypto.example.com".into())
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

        let a = Principal::DidWeb("structural.example.com".into());
        let b = Principal::DidWeb("crypto.example.com".into());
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

        let a = Principal::DidWeb("configured.example.com".into());
        let b = Principal::DidWeb("actual-signer.example.com".into());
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

}
