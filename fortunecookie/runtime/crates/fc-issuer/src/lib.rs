//! FortuneCookie envelope issuer.
//!
//! Normative references:
//!
//! * FC-0002 (Artifact Format) — envelope framing, canonical CBOR,
//!   external AAD.
//! * FC-0006 (Signature and Evidence Model) — `Sig_structure`, the
//!   protected-header fields `alg` / `kid` / `fc.signer`, and the
//!   registered COSE algorithms.
//! * FC-0003 (Manifest Schema) — the manifest layout consumed here.
//!
//! This crate provides the *producer* half of the two-stage
//! sign / verify pipeline: [`issue`] takes a manifest, a bag of
//! embedded component bytes, and a pluggable [`Signer`], and returns
//! a fully-formed `.fc` envelope.
//!
//! It is the mirror of `fc-artifact` (framing) plus `fc-signature`
//! (parsing) — together those three crates round-trip an envelope.
//!
//! ## Sig_structure construction
//!
//! Per RFC 9052 §4.4 the to-be-signed bytes are:
//!
//! ```text
//! Sig_structure = [
//!     "Signature",
//!     body_protected,   ; COSE_Sign protected header (empty here)
//!     sign_protected,   ; per-signature protected header
//!     external_aad,     ; 5-byte envelope header per FC-0002
//!     payload,          ; canonical CBOR manifest
//! ]
//! ```
//!
//! Both `body_protected` and `sign_protected` are the `bstr` wrappers
//! that RFC 9052 §3 uses for protected headers. `body_protected` is
//! empty (no COSE_Sign-level protected fields defined by
//! FortuneCookie), which per RFC 9052 §3 encodes as the empty byte
//! string `h''`.
//!
//! The `external_aad` is the constant returned by
//! [`fc_artifact::external_aad`] for the target envelope version. This
//! binds every signature to the file-type magic and envelope-version
//! byte, so a well-signed manifest cannot be re-served under a
//! different envelope version (see FC-0002 §External AAD).
//!
//! ## Embedded-bag consistency
//!
//! [`issue`] validates that:
//!
//! 1. every bag entry's key equals `SHA-256(value)` (mirrors the
//!    check `fc_artifact::Envelope::parse` performs on read); and
//! 2. every manifest declaration with `source: embedded` has a
//!    corresponding entry in the bag.
//!
//! It does not require the bag to be *exactly* the set of embedded
//! declarations — extra entries are permitted so long as they hash
//! correctly, which keeps the door open for content-addressed staging
//! caches.

#![deny(missing_docs)]

use std::collections::BTreeMap;

use ciborium::Value as CborValue;
use coset::{
    iana, CoseSignBuilder, CoseSignature, CoseSignatureBuilder, HeaderBuilder, Label,
    TaggedCborSerializable,
};
use sha2::{Digest, Sha256};
use thiserror::Error;

use fc_artifact::{component_id, external_aad, Envelope, ENVELOPE_VERSION_1};
use fc_manifest::{ComponentSource, Constraint, DelegationRecord, InterfaceId, Manifest};
use fc_signature::{Algorithm, SignatureTable, SIGNER_LABEL};
use security_model_core::ModelId;

// Re-export the two upstream types the [`Signer`] trait signature
// mentions so callers can pull everything they need from this crate
// without also depending on `fc_signature` / `fc_manifest` directly.
pub use fc_manifest::Principal;

/// A pluggable signature backend.
///
/// `fc-issuer` deliberately does not know how to sign — it only knows
/// how to assemble the byte string that must be signed (per RFC 9052
/// §4.4). Callers implement this trait against whatever key backend
/// they use: an in-memory Ed25519 key for tests, a PKCS#11 module for
/// production, a KMS RPC client, etc.
pub trait Signer {
    /// The COSE algorithm this signer uses. Written to the `alg`
    /// protected header (FC-0006 § Registered algorithms).
    fn algorithm(&self) -> Algorithm;

    /// The `kid` protected header value. Return an empty vector to
    /// omit the `kid` header entirely — FC-0006 leaves `kid` optional
    /// at the protocol level.
    fn kid(&self) -> Vec<u8>;

    /// The signer principal, written to the `fc.signer` protected
    /// header as `{ "type": …, "value": … }` per FC-0006 §Signer
    /// identification.
    ///
    /// This is the *signer* principal — see FC-0006 §Signer
    /// identification for how it may differ from the manifest issuer.
    fn signer_principal(&self) -> Principal;

    /// Produce a raw signature over `message`. `message` is the
    /// canonical CBOR encoding of the RFC 9052 §4.4 `Sig_structure`.
    /// Implementations MUST NOT re-hash or re-frame `message` — the
    /// COSE algorithm registration already specifies which hash the
    /// signature uses internally.
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, SignerError>;

    /// Additional protected-header entries (label → CBOR value) to
    /// attach to this signature's protected header before the
    /// `Sig_structure` is assembled. Defaults to `Vec::new()` — no
    /// extra headers.
    ///
    /// Signers that want to stamp FC-0006 evidence into the protected
    /// header return them here — for example an `x5chain` chain at
    /// `Label::Int(33)` or a Rekor inclusion proof at
    /// `Label::Int(-65537)`. Entries are added in the order returned,
    /// after `alg`, `kid`, and `fc.signer`. They are covered by the
    /// signature: a signer that needs to know its own signature bytes
    /// before assembling evidence must use a two-phase flow (e.g.
    /// sign the canonical manifest bytes with the same ephemeral key,
    /// submit to Rekor, embed the returned proof) so the evidence is
    /// stable at the moment [`Signer::sign`] is called.
    ///
    /// Labels chosen here MUST NOT collide with the header fields
    /// FC-0006 already reserves for the reference implementation
    /// (`alg`, `kid`, `fc.signer`, `fc.issued-at`). The issuer does
    /// not deduplicate; a collision would land two entries under the
    /// same label and coset would reject the resulting header.
    fn additional_protected_headers(&self) -> Vec<(Label, ciborium::value::Value)> {
        Vec::new()
    }
}

/// A signature-backend failure surfaced through [`Signer::sign`].
#[derive(Debug, Error)]
pub enum SignerError {
    /// Opaque backend-level error. The wrapped string is written
    /// verbatim into the outer [`IssuerError::Signer`] display.
    #[error("signer backend: {0}")]
    Backend(String),
}

/// Errors surfaced by [`issue`].
#[derive(Debug, Error)]
pub enum IssuerError {
    /// The manifest could not be encoded to canonical CBOR (e.g. an
    /// out-of-range nonce, or an unsupported schema version).
    #[error("manifest encoding: {0}")]
    Manifest(#[from] fc_manifest::ManifestError),

    /// The pluggable signer refused to sign — see [`SignerError`].
    #[error("signer error: {0}")]
    Signer(#[from] SignerError),

    /// The COSE library refused to serialise the assembled
    /// `COSE_Sign_Tagged` structure. This is treated as an internal
    /// error — every field is constructed by this crate, so any
    /// failure indicates a coset invariant we misuse.
    #[error("COSE assembly: {0}")]
    Cose(String),

    /// The final envelope failed framing (e.g. a bag-integrity
    /// invariant `fc_artifact::Envelope::write` refuses). This is
    /// treated as an internal error by construction.
    #[error("artifact: {0}")]
    Artifact(#[from] fc_artifact::ArtifactError),

    /// A bag entry was keyed under a byte string that is not the
    /// SHA-256 of its value. `declared` is the offending bag key
    /// (hex); `actual` is what the bytes actually hash to.
    #[error("embedded-component id mismatch: manifest declared {declared}, bag key {actual}")]
    ComponentIdMismatch {
        /// The offending bag key (hex).
        declared: String,
        /// The SHA-256 of the bag value (hex).
        actual: String,
    },

    /// The manifest declared a component with `source: embedded`, but
    /// no entry with the declared id appeared in the bag.
    #[error("missing embedded bytes for declared component {0}")]
    MissingEmbeddedComponent(String),

    /// [`issue_delegate`] was handed a `delegate_manifest` whose
    /// `delegation` field was `None`. Delegate manifests MUST carry a
    /// [`DelegationRecord`] naming the parent cookie id.
    #[error("delegation record missing (a delegate manifest must carry Some(DelegationRecord))")]
    MissingDelegationRecord,

    /// The `delegation.parent` cookie id declared by
    /// `delegate_manifest` did not match the cookie id computed from
    /// `parent_envelope`'s embedded manifest.
    #[error("delegation.parent does not match parent envelope's cookie id")]
    DelegationParentMismatch,

    /// `delegation.depth` on a delegate manifest was zero (or otherwise
    /// less than one). Every delegate cookie has depth `>= 1` — a root
    /// cookie has no delegation record at all. Depth is optional in the
    /// manifest schema, so this variant only fires when a caller
    /// explicitly sets `depth: Some(0)`.
    #[error("delegation.depth must be >= 1, got {0}")]
    DelegationDepthTooLow(u64),

    /// The `parent_envelope` bytes handed to [`issue_delegate`] or
    /// [`delegation_record_from_parent`] were not a well-formed `.fc`
    /// envelope. Wraps the [`fc_artifact::ArtifactError`] verbatim.
    #[error("parent envelope framing: {0}")]
    ParentEnvelope(fc_artifact::ArtifactError),

    /// The `parent_envelope`'s inner `COSE_Sign` blob could not be
    /// parsed as a FortuneCookie signature table. Wraps the
    /// [`fc_signature::SignatureError`] verbatim.
    #[error("parent envelope signature table: {0}")]
    ParentSignature(fc_signature::SignatureError),

    /// The signed payload inside `parent_envelope` did not canonically
    /// parse as an FC-0003 manifest. Wraps the underlying
    /// [`fc_manifest::ManifestError`] verbatim.
    #[error("parent envelope manifest: {0}")]
    ParentManifest(fc_manifest::ManifestError),

    /// FC-0031 §6 — the delegate manifest declared a
    /// `security_model_id` that differs from the parent's. A delegate
    /// MUST be grounded in the same compiled security model as its
    /// parent; changing models would silently redefine the
    /// vocabulary the parent's grants were interpreted against.
    #[error(
        "delegate security_model_id `{child}` differs from parent's `{parent}`"
    )]
    DelegationSecurityModelMismatch {
        /// The child manifest's declared model id (hex).
        child: String,
        /// The parent envelope's declared model id (hex).
        parent: String,
    },

    /// A child-supplied `delegation_constraints` entry widens the
    /// parent's for the same `(interface_id, key)`. FC-0009 forbids
    /// widening across a delegation boundary; the diagnostic names
    /// the interface, key, and the widening detail (kind-specific).
    #[error("delegation constraint widens: interface `{interface}`, key `{key}` — {detail}")]
    DelegationConstraintWidens {
        /// Canonical WIT reference (`namespace:package/interface@version`).
        interface: String,
        /// The constraint key (FC-0011 vocabulary).
        key: String,
        /// Kind-specific widening detail suitable for operator logs.
        detail: String,
    },

    /// A child-supplied `delegation_constraints` entry declared a
    /// constraint kind different from the parent's for the same
    /// `(interface_id, key)`. FC-0011 treats a kind change on the same
    /// key as a schema violation, so this is surfaced separately.
    #[error(
        "delegation constraint kind mismatch: interface `{interface}`, key `{key}`, parent kind `{parent_kind}`, child kind `{child_kind}`"
    )]
    DelegationConstraintKindMismatch {
        /// Canonical WIT reference (`namespace:package/interface@version`).
        interface: String,
        /// The constraint key (FC-0011 vocabulary).
        key: String,
        /// The parent's variant tag (`"string-value"`, `"bytes-value"`, ...).
        parent_kind: &'static str,
        /// The child's variant tag.
        child_kind: &'static str,
    },
}

/// Assemble a signed `.fc` envelope from `manifest`, an embedded-
/// component `bag`, and a [`Signer`].
///
/// # Steps
///
/// 1. The manifest is encoded to canonical CBOR via
///    [`Manifest::write`].
/// 2. Every bag entry is checked against its SHA-256 key. Every
///    manifest declaration with `source: embedded` is checked for the
///    presence of a matching bag entry. Failures return
///    [`IssuerError::ComponentIdMismatch`] or
///    [`IssuerError::MissingEmbeddedComponent`].
/// 3. A COSE_Sign protected header (empty) and per-signature
///    protected header (`alg`, optional `kid`, `fc.signer`) are
///    built.
/// 4. The RFC 9052 §4.4 `Sig_structure` is constructed, using
///    [`fc_artifact::external_aad`] for the version-`0x01` envelope
///    as `external_aad`. Its canonical CBOR bytes are handed to
///    `signer.sign`.
/// 5. The resulting COSE_Sign_Tagged bytes are wrapped in an
///    [`Envelope`] and serialised.
///
/// The returned byte string is a well-formed `.fc` envelope
/// (`fc_artifact::Envelope::parse` will accept it).
///
/// # Examples
///
/// ```no_run
/// use std::collections::BTreeMap;
/// use fc_manifest::{Manifest, Principal, MANIFEST_VERSION};
///
/// # struct MySigner;
/// # impl fc_issuer::Signer for MySigner {
/// #     fn algorithm(&self) -> fc_signature::Algorithm { fc_signature::Algorithm::EdDSA }
/// #     fn kid(&self) -> Vec<u8> { vec![] }
/// #     fn signer_principal(&self) -> Principal { Principal::did_web("me") }
/// #     fn sign(&self, _: &[u8]) -> Result<Vec<u8>, fc_issuer::SignerError> { Ok(vec![]) }
/// # }
/// let manifest = Manifest {
///     version: MANIFEST_VERSION,
///     issuer: Principal::did_web("auth.example.com"),
///     issued: 1_789_430_400,
///     not_before: None,
///     expires: None,
///     nonce: None,
///     components: vec![],
///     graph: None,
///     delegation: None,
///     metadata: Default::default(),
///     delegation_constraints: Default::default(),
///     static_grants: None,
///     security_model_id: None,
/// };
/// let bytes = fc_issuer::issue(&manifest, &BTreeMap::new(), &MySigner).unwrap();
/// assert!(fc_artifact::Envelope::parse(&bytes).is_ok());
/// ```
pub fn issue(
    manifest: &Manifest,
    embedded_components: &BTreeMap<[u8; 32], Vec<u8>>,
    signer: &dyn Signer,
) -> Result<Vec<u8>, IssuerError> {
    // 1. Encode the manifest as canonical CBOR — the COSE payload.
    let manifest_bytes = manifest.write()?;

    // 2. Bag consistency.
    check_embedded_bag(manifest, embedded_components)?;

    // 3. Build the per-signature protected header. The COSE_Sign-
    //    level (body) protected header is left empty — FortuneCookie
    //    defines no envelope-level headers.
    let mut hb = HeaderBuilder::new().algorithm(alg_to_iana(signer.algorithm()));
    let kid = signer.kid();
    if !kid.is_empty() {
        hb = hb.key_id(kid);
    }
    hb = hb.text_value(
        SIGNER_LABEL.to_string(),
        principal_to_cbor(&signer.signer_principal()),
    );
    for (label, value) in signer.additional_protected_headers() {
        hb = match label {
            Label::Int(n) => hb.value(n, value),
            Label::Text(t) => hb.text_value(t, value),
        };
    }
    let sig_entry: CoseSignature = CoseSignatureBuilder::new().protected(hb.build()).build();

    // 4. Build the COSE_Sign with the payload attached, then have
    //    coset construct the RFC 9052 §4.4 Sig_structure and hand it
    //    to the signer. `try_add_created_signature` is coset's
    //    contract-preserving path — the closure sees exactly the
    //    canonical Sig_structure bytes.
    let aad = external_aad(ENVELOPE_VERSION_1);
    let signed = CoseSignBuilder::new()
        .payload(manifest_bytes)
        .try_add_created_signature::<_, SignerError>(sig_entry, &aad, |tbs| signer.sign(tbs))?
        .build();

    let cose_sign_bytes = signed
        .to_tagged_vec()
        .map_err(|e| IssuerError::Cose(e.to_string()))?;

    // 5. Wrap the COSE bytes with the component bag into an envelope
    //    and emit its canonical bytes.
    let mut bag: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    for (key, value) in embedded_components {
        bag.insert(key.to_vec(), value.clone());
    }
    let envelope = Envelope {
        version: ENVELOPE_VERSION_1,
        cose_sign_bytes,
        component_bag: bag,
    };
    Ok(envelope.write()?)
}

/// Information extracted from a parent `.fc` envelope: its 32-byte
/// cookie id, the depth its own `delegation` record declared (or
/// `None` for a root cookie), and the parent's own delegation
/// narrowing constraints — those need to survive into the child so a
/// verifier walking the chain sees the intersected constraint set
/// (FC-0009 §Narrowing constraints).
struct ParentCookieInfo {
    cookie_id: [u8; 32],
    depth: Option<u64>,
    delegation_constraints: BTreeMap<InterfaceId, Vec<Constraint>>,
    /// FC-0031 §6: the parent's declared security model id, so a
    /// delegate that omits its own id can inherit and one that
    /// declares a different id can be rejected before the child is
    /// signed.
    security_model_id: Option<ModelId>,
}

/// Parse a parent `.fc` envelope and extract the two facts a delegator
/// needs about it: the parent's cookie id, and its own delegation
/// depth (if any).
///
/// Mirrors the head of `fc-verify`'s verification pipeline (frame the
/// envelope, parse the signature table, canonically-parse the manifest)
/// but **skips the crypto step**. Callers using this function are
/// issuers signing their own delegate cookies; they know the parent
/// envelope they are attenuating and do not need to re-verify its
/// signatures. Verifiers, in contrast, MUST re-verify every parent
/// signature — that path is fc-verify's job.
fn parent_cookie_info(parent_envelope: &[u8]) -> Result<ParentCookieInfo, IssuerError> {
    // 1. Frame the envelope. We attach parent-envelope errors under
    //    `ParentEnvelope` rather than `Artifact` so a caller can tell
    //    a *parent* framing failure apart from a bug in this crate's
    //    own envelope writer.
    let envelope = Envelope::parse(parent_envelope).map_err(IssuerError::ParentEnvelope)?;
    // 2. Parse the signature table. The signed payload IS the canonical
    //    manifest bytes — the exact bytes the parent signature covers,
    //    and the exact bytes we hash for the parent's cookie id.
    let table =
        SignatureTable::parse(&envelope.cose_sign_bytes).map_err(IssuerError::ParentSignature)?;
    // 3. Canonically-parse the manifest. `parse_canonical` is the right
    //    parser here — the parent's cookie id is the SHA-256 of the
    //    exact wire bytes, and if the parent envelope was crafted with
    //    a non-canonical manifest we want that surfaced as a hard
    //    failure rather than silently accepting a mismatched id.
    let manifest = fc_manifest::Manifest::parse_canonical(&table.payload)
        .map_err(IssuerError::ParentManifest)?;
    // 4. cookie_id = SHA-256(canonical manifest bytes). Equivalent to
    //    `manifest.cookie_id()` because `parse_canonical` succeeded,
    //    computed inline here so we do not re-encode.
    let cookie_id: [u8; 32] = {
        let mut h = Sha256::new();
        h.update(&table.payload);
        h.finalize().into()
    };
    let depth = manifest.delegation.as_ref().and_then(|d| d.depth);
    Ok(ParentCookieInfo {
        cookie_id,
        depth,
        delegation_constraints: manifest.delegation_constraints,
        security_model_id: manifest.security_model_id,
    })
}

/// Build a [`DelegationRecord`] naming `parent_envelope`'s cookie id
/// and picking a sensible `depth`.
///
/// The chosen depth is:
///
/// * `1` if the parent envelope is not itself a delegate (i.e. its
///   manifest has no `delegation` record, or the record omits `depth`).
/// * `parent_depth + 1` otherwise, so `depth` names the total length of
///   the ancestry chain *including this cookie*.
///
/// The returned record has an empty `via` list. Runtimes are free to
/// reconstruct the ancestry by walking parents (see FC-0007 §Delegation
/// encoding); a delegator that wants to bake the whole chain into the
/// record can post-fill `via` before signing.
///
/// # Examples
///
/// ```no_run
/// # fn demo(parent_envelope: &[u8]) -> Result<(), fc_issuer::IssuerError> {
/// let record = fc_issuer::delegation_record_from_parent(parent_envelope)?;
/// assert_eq!(record.depth, Some(1));
/// # Ok(()) }
/// ```
pub fn delegation_record_from_parent(
    parent_envelope: &[u8],
) -> Result<DelegationRecord, IssuerError> {
    let info = parent_cookie_info(parent_envelope)?;
    let child_depth = info.depth.map(|d| d + 1).unwrap_or(1);
    Ok(DelegationRecord {
        parent: info.cookie_id,
        via: Vec::new(),
        depth: Some(child_depth),
    })
}

/// Assemble a signed delegate `.fc` envelope from a *delegate*
/// manifest, an embedded-component bag, and a [`Signer`].
///
/// This is the sibling of [`issue`] for cookies that attenuate an
/// existing (parent) cookie. Structurally the two calls produce the
/// same wire format — a `COSE_Sign_Tagged` payload plus a
/// component-bag, framed with the FC-0002 5-byte header. The
/// difference is that [`issue_delegate`] additionally enforces the
/// FC-0007 delegation-encoding invariants:
///
/// 1. The `delegate_manifest`'s `delegation` field MUST be
///    `Some(DelegationRecord)`. A `None` here is
///    [`IssuerError::MissingDelegationRecord`].
/// 2. `delegation.parent` MUST equal the SHA-256 of the manifest
///    embedded in `parent_envelope` (i.e. the parent's cookie id).
///    A mismatch is [`IssuerError::DelegationParentMismatch`].
/// 3. `delegation.depth`, when set, MUST be `>= 1`. Depth `0` denotes
///    a root cookie and root cookies do not carry a delegation record;
///    a zero depth on a delegate is
///    [`IssuerError::DelegationDepthTooLow`].
///
/// # What this function does NOT enforce
///
/// * It does NOT verify the parent envelope's signatures. Issuers are
///   trusted to know their own parent, and re-verifying it here would
///   force every delegator to also hold the parent's trust root. Real
///   chain verification is fc-verify's job (currently a future
///   enhancement — see the crate-level docs).
/// * It does NOT enforce attenuation. FC-0007 requires the delegate
///   to attenuate — never widen — the parent's grants; that check is
///   also fc-verify's territory. This function only produces a signed
///   envelope whose delegation record structurally names the parent.
///
/// The signer, `embedded_components`, and remaining manifest fields
/// flow through to [`issue`] with the same semantics as a root cookie.
pub fn issue_delegate(
    parent_envelope: &[u8],
    delegate_manifest: &Manifest,
    embedded_components: &BTreeMap<[u8; 32], Vec<u8>>,
    signer: &dyn Signer,
) -> Result<Vec<u8>, IssuerError> {
    // 1. The delegate manifest MUST carry a delegation record.
    let delegation = delegate_manifest
        .delegation
        .as_ref()
        .ok_or(IssuerError::MissingDelegationRecord)?;

    // 2. Depth, when set, MUST be >= 1. Depth is optional in the
    //    manifest schema, so we skip this arm when the delegator did
    //    not pin a depth.
    if let Some(depth) = delegation.depth {
        if depth < 1 {
            return Err(IssuerError::DelegationDepthTooLow(depth));
        }
    }

    // 3. parent field MUST match the parent's cookie id.
    let parent_info = parent_cookie_info(parent_envelope)?;
    if delegation.parent != parent_info.cookie_id {
        return Err(IssuerError::DelegationParentMismatch);
    }

    // 4. Narrowing constraints intersection (FC-0009 §Narrowing
    //    constraints). The child manifest carries whatever the
    //    delegator wants to *add*; combine that with the parent's set
    //    so the on-wire delegate manifest reflects the effective
    //    (intersected) constraint set. Every child constraint MUST
    //    narrow — never widen — the parent's for the same
    //    (interface_id, key).
    let merged = intersect_delegation_constraints(
        &parent_info.delegation_constraints,
        &delegate_manifest.delegation_constraints,
    )?;

    // FC-0031 §6 — security-model-id inheritance + mismatch check.
    // Semantics:
    //   parent None,  child None   → keep None (pre-FC-0031 chain)
    //   parent None,  child Some   → allow (child upgraded to grounded model)
    //   parent Some,  child None   → inherit parent's id
    //   parent Some,  child Some   → require equal; mismatch is rejected
    let inherited_model_id = match (
        parent_info.security_model_id,
        delegate_manifest.security_model_id,
    ) {
        (Some(p), Some(c)) if p != c => {
            return Err(IssuerError::DelegationSecurityModelMismatch {
                child: c.to_string(),
                parent: p.to_string(),
            });
        }
        (Some(p), None) => Some(p),
        (_, other) => other,
    };

    // If merge added constraints beyond what the caller provided,
    // clone the manifest and splice the merged set in before signing.
    // Skip the clone when there is nothing to do (no parent
    // constraints and no child constraints → merged is empty).
    let needs_constraint_rewrite = merged != delegate_manifest.delegation_constraints;
    let needs_model_id_rewrite = inherited_model_id != delegate_manifest.security_model_id;
    let signed_manifest;
    let manifest_ref: &Manifest = if !needs_constraint_rewrite && !needs_model_id_rewrite {
        // Common fast path — no change needed.
        delegate_manifest
    } else {
        let mut cloned = delegate_manifest.clone();
        cloned.delegation_constraints = merged;
        cloned.security_model_id = inherited_model_id;
        signed_manifest = cloned;
        &signed_manifest
    };

    // 5. All structural invariants satisfied — delegate to `issue` for
    //    the actual signing / envelope construction. Every other check
    //    (embedded-bag integrity, per-signature protected header, RFC
    //    9052 §4.4 Sig_structure derivation) is shared with root
    //    issuance.
    issue(manifest_ref, embedded_components, signer)
}

/// Intersect a parent's [`Manifest::delegation_constraints`] with a
/// child's proposed additions, returning the merged set or a widening
/// error.
///
/// Semantics (FC-0009 §Narrowing constraints):
///
/// - For every interface present in `parent`, `child`, or both, the
///   result carries a `Vec<Constraint>` combining both sources.
/// - For a `(interface, key)` pair present in **both**, the child's
///   value MUST narrow the parent's per the FC-0011 predicate for the
///   variant; the merged value is the child's (already narrower).
/// - For a `(interface, key)` pair present in **only one**, the
///   corresponding source's constraint is inherited unchanged — a
///   parent-only constraint stays in force, a child-only constraint
///   narrows an otherwise-unbounded dimension.
///
/// Widenings produce [`IssuerError::DelegationConstraintWidens`]. The
/// per-kind predicates are dispatched through
/// [`fc_constraints::constraint_narrows`] after mapping each
/// `fc_manifest::Constraint` to the broker-side variant via
/// `impl From<&fc_manifest::Constraint> for fc_broker::Constraint`; the
/// resulting `NarrowingError` is translated back into the issuer error
/// surface by [`constraint_narrows_or_err`].
fn intersect_delegation_constraints(
    parent: &BTreeMap<InterfaceId, Vec<Constraint>>,
    child: &BTreeMap<InterfaceId, Vec<Constraint>>,
) -> Result<BTreeMap<InterfaceId, Vec<Constraint>>, IssuerError> {
    let mut merged: BTreeMap<InterfaceId, Vec<Constraint>> = BTreeMap::new();
    // Iterate over the union of interface ids.
    let mut all_ifaces: std::collections::BTreeSet<&InterfaceId> =
        std::collections::BTreeSet::new();
    all_ifaces.extend(parent.keys());
    all_ifaces.extend(child.keys());

    for iface in all_ifaces {
        let empty: Vec<Constraint> = Vec::new();
        let parent_list = parent.get(iface).unwrap_or(&empty);
        let child_list = child.get(iface).unwrap_or(&empty);

        // Index by constraint key for O(1) lookup.
        let child_by_key: BTreeMap<&str, &Constraint> =
            child_list.iter().map(|c| (c.key(), c)).collect();

        let mut interface_merged: Vec<Constraint> = Vec::new();

        // For each parent constraint, decide whether the child
        // overrides it (must narrow) or the parent's value carries
        // over unchanged.
        for pc in parent_list {
            match child_by_key.get(pc.key()) {
                Some(cc) => {
                    // Both parent and child cover this key. The child's
                    // value must narrow the parent's.
                    constraint_narrows_or_err(iface, pc, cc)?;
                    interface_merged.push((*cc).clone());
                }
                None => interface_merged.push(pc.clone()),
            }
        }

        // Then add any child-only constraints (keys the parent did not
        // set). A child-only constraint is by definition narrowing —
        // the parent had no bound.
        let parent_keys: std::collections::BTreeSet<&str> =
            parent_list.iter().map(|c| c.key()).collect();
        for cc in child_list {
            if !parent_keys.contains(cc.key()) {
                interface_merged.push(cc.clone());
            }
        }

        merged.insert(iface.clone(), interface_merged);
    }

    Ok(merged)
}

/// Prove that `child` is a valid FC-0011 narrowing of `parent`, or
/// return the appropriate [`IssuerError`] variant.
///
/// The predicate table lives in `fc-constraints` — one implementation
/// shared across every crate that needs to prove monotone attenuation
/// (brokers via [`fc_constraints::constraint_narrows`] over
/// [`fc_broker::Constraint`], and this crate via the manifest→broker
/// [`From`] impl in `fc-broker`).
///
/// The dispatcher returns [`fc_constraints::NarrowingError`]; this
/// wrapper translates it back to the issuer's public error surface so
/// the widening / kind-mismatch variants stay stable.
fn constraint_narrows_or_err(
    iface: &InterfaceId,
    parent: &Constraint,
    child: &Constraint,
) -> Result<(), IssuerError> {
    let parent_bk = fc_broker::Constraint::from(parent);
    let child_bk = fc_broker::Constraint::from(child);
    fc_constraints::constraint_narrows(&parent_bk, &child_bk)
        .map_err(|err| narrowing_error_to_issuer(iface, child.key(), err))
}

/// Translate a [`fc_constraints::NarrowingError`] into the corresponding
/// [`IssuerError`] variant. `child_key` is the constraint's key on the
/// manifest side (used for `RootEscape`, which does not carry the key).
fn narrowing_error_to_issuer(
    iface: &InterfaceId,
    child_key: &str,
    err: fc_constraints::NarrowingError,
) -> IssuerError {
    use fc_constraints::NarrowingError as NE;
    let interface = iface.canonical();
    let (key, detail) = match err {
        NE::TagMismatch { key, expected, got } => {
            return IssuerError::DelegationConstraintKindMismatch {
                interface,
                key,
                parent_kind: expected,
                child_kind: got,
            };
        }
        NE::RootEscape { parent, child } => (
            child_key.to_string(),
            format!("root path `{child}` escapes parent anchor `{parent}`"),
        ),
        NE::StringWidens { key, parent, child } => (
            key,
            format!("string-value widens: parent = `{parent}`, child = `{child}`"),
        ),
        NE::BytesDiffer { key } => (key, "bytes-value differs from parent".to_string()),
        NE::IntegerWidens { key, parent, child } => (
            key,
            format!("integer-value widens: parent cap = {parent}, child cap = {child}"),
        ),
        NE::BooleanWidens { key } => (
            key,
            "boolean-value widens (parent=false, child=true)".to_string(),
        ),
        NE::ListStringWidens { key, added } => (
            key,
            format!("list-string-value adds {added:?} not in parent"),
        ),
    };
    IssuerError::DelegationConstraintWidens {
        interface,
        key,
        detail,
    }
}

/// Enforce the two directional invariants between the manifest and
/// the embedded-component bag.
fn check_embedded_bag(
    manifest: &Manifest,
    bag: &BTreeMap<[u8; 32], Vec<u8>>,
) -> Result<(), IssuerError> {
    // (a) every bag entry hashes to its key.
    for (key, bytes) in bag {
        let computed = component_id(bytes);
        if computed != *key {
            return Err(IssuerError::ComponentIdMismatch {
                declared: hex(key),
                actual: hex(&computed),
            });
        }
    }
    // (b) every declared-embedded manifest component is present.
    for comp in &manifest.components {
        if matches!(comp.source, ComponentSource::Embedded) && !bag.contains_key(&comp.id) {
            return Err(IssuerError::MissingEmbeddedComponent(hex(&comp.id)));
        }
    }
    Ok(())
}

fn alg_to_iana(alg: Algorithm) -> iana::Algorithm {
    match alg {
        Algorithm::EdDSA => iana::Algorithm::EdDSA,
        Algorithm::ES256 => iana::Algorithm::ES256,
        Algorithm::ES384 => iana::Algorithm::ES384,
        Algorithm::PS256 => iana::Algorithm::PS256,
    }
}

/// Encode a signer principal to the `fc.signer` header value: a
/// two-entry CBOR map `{ "type": …, "value": … }`.
///
/// The map is emitted in `type` → `value` insertion order. FC-0006's
/// parser (see `fc-signature`) matches by key rather than by
/// position, so on-wire order does not affect verifier behaviour.
fn principal_to_cbor(p: &Principal) -> CborValue {
    // FC-0021: `Principal` is an open `(scheme, value)` tuple; the wire
    // shape is unchanged from FC-0003 (`{"type": scheme, "value":
    // value}`), so we hand the two struct fields straight to CBOR.
    CborValue::Map(vec![
        (
            CborValue::Text("type".into()),
            CborValue::Text(p.scheme.clone()),
        ),
        (
            CborValue::Text("value".into()),
            CborValue::Text(p.value.clone()),
        ),
    ])
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

// ═════════════════════════════════════════════════════════════════════
// FC-0029 §32 CapabilityEnvelope
// ═════════════════════════════════════════════════════════════════════
//
// A CapabilityEnvelope is the FC-0029 Phase 3 answer to "how does an
// issuer publish a hash-bound capability so an invoker can validate
// it independently of the `AuthorizationRequestManager` process that
// minted it?". The manager's `AuthorizationOutcome::Allowed` today
// carries a bare `fc_authz_request::CapabilityReference`; wrapping
// that in a signed COSE_Sign1-style blob lets the invoker check the
// signer principal + issuance metadata without touching the
// manager's store.
//
// Wire form: canonical CBOR of a 4-tuple
//   [
//     CAPABILITY_ENVELOPE_VERSION_1,      // u8
//     principal_to_cbor(issuer),          // {"type":…,"value":…}
//     issued_at,                          // i64 POSIX seconds
//     capability,                         // ciborium::into_writer(cap)
//   ]
// wrapped in a COSE_Sign with a single signature using the same
// Signer trait fc-issuer's .fc envelope path uses. The external AAD
// is `b"fc-authz-cap-envelope\x01"` — distinct from
// `fc-envelope\x01` so a signer key legitimately holding both roles
// cannot have a signature over one interpretation replayed as the
// other.

/// FC-0029 §32 capability-envelope wire-format version. Bump when
/// the tuple shape below changes; verifiers reject unknown values.
pub const CAPABILITY_ENVELOPE_VERSION_1: u8 = 1;

/// External-AAD prefix for the CapabilityEnvelope's COSE
/// signature. Distinct from the `.fc` envelope's prefix so a
/// signer holding both roles can't have a signature over one
/// interpretation replayed as the other.
const CAP_ENVELOPE_AAD_PREFIX: &[u8] = b"fc-authz-cap-envelope\x01";

/// FC-0029 §32 — wrap a [`CapabilityReference`] in a COSE_Sign
/// blob so the invoker can validate it independently of the
/// [`fc_authz_manager::AuthorizationRequestManager`] process that
/// minted the capability.
///
/// The caller invokes this from a policy engine (or from
/// `AuthorizationRequestManager` in a follow-on wiring pass) when
/// the terminal transition to `Allowed` needs to publish the
/// capability across a trust boundary. Local callers who fully
/// trust the manager can continue to hand around the bare
/// `CapabilityReference`; this envelope is the transport /
/// audit-trail shape.
///
/// # Errors
///
/// - [`IssuerError::Cose`] if the CBOR / COSE assembly fails.
/// - [`IssuerError::Signer`] if the signer's `sign` returns an
///   error.
pub fn issue_capability_envelope(
    capability: &fc_authz_request::CapabilityReference,
    issuer: &Principal,
    issued: i64,
    signer: &dyn Signer,
) -> Result<Vec<u8>, IssuerError> {
    // 1. Canonicalise the payload — a 4-tuple that carries the
    //    version, issuer, issued time, and the capability itself.
    let payload = capability_envelope_payload(capability, issuer, issued)?;

    // 2. Build the per-signature protected header — same shape as
    //    the .fc envelope's path, so a signer that stamps
    //    additional evidence (x5chain, Rekor, …) into
    //    `additional_protected_headers` works here identically.
    let mut hb = HeaderBuilder::new().algorithm(alg_to_iana(signer.algorithm()));
    let kid = signer.kid();
    if !kid.is_empty() {
        hb = hb.key_id(kid);
    }
    hb = hb.text_value(
        SIGNER_LABEL.to_string(),
        principal_to_cbor(&signer.signer_principal()),
    );
    for (label, value) in signer.additional_protected_headers() {
        hb = match label {
            Label::Int(n) => hb.value(n, value),
            Label::Text(t) => hb.text_value(t, value),
        };
    }
    let sig_entry: CoseSignature = CoseSignatureBuilder::new().protected(hb.build()).build();

    // 3. Assemble the COSE_Sign. External AAD is distinct from the
    //    .fc envelope's so a signer holding both roles can't have
    //    a signature over one blob replayed as the other.
    let aad = CAP_ENVELOPE_AAD_PREFIX.to_vec();
    let signed = CoseSignBuilder::new()
        .payload(payload)
        .try_add_created_signature::<_, SignerError>(sig_entry, &aad, |tbs| signer.sign(tbs))?
        .build();

    signed
        .to_tagged_vec()
        .map_err(|e| IssuerError::Cose(e.to_string()))
}

/// Canonical CBOR encoding of the CapabilityEnvelope's plaintext
/// payload — the 4-tuple that carries the version, issuer,
/// issued time, and the wrapped [`CapabilityReference`]. Exposed
/// so downstream verifier crates can reconstruct + hash the same
/// bytes without depending on `ciborium` directly.
pub fn capability_envelope_payload(
    capability: &fc_authz_request::CapabilityReference,
    issuer: &Principal,
    issued: i64,
) -> Result<Vec<u8>, IssuerError> {
    // Serialise the CapabilityReference via serde into a CBOR
    // value, then re-embed in the outer tuple. This keeps the
    // shape versioned with `CAPABILITY_ENVELOPE_VERSION_1` above
    // (bump when the tuple layout changes) and lets the
    // CapabilityReference itself grow via its own
    // `#[serde(default)]` fields without breaking the envelope.
    let cap_value: CborValue = {
        let mut buf: Vec<u8> = Vec::new();
        ciborium::ser::into_writer(capability, &mut buf)
            .map_err(|e| IssuerError::Cose(format!("cap serialise: {e}")))?;
        ciborium::de::from_reader(buf.as_slice())
            .map_err(|e| IssuerError::Cose(format!("cap → value: {e}")))?
    };
    let tuple = CborValue::Array(vec![
        CborValue::Integer(CAPABILITY_ENVELOPE_VERSION_1.into()),
        principal_to_cbor(issuer),
        CborValue::Integer(issued.into()),
        cap_value,
    ]);
    let mut out = Vec::new();
    ciborium::ser::into_writer(&tuple, &mut out)
        .map_err(|e| IssuerError::Cose(format!("envelope encode: {e}")))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::RefCell;

    use fc_manifest::{ComponentDecl, ComponentRole, ComponentSource, MANIFEST_VERSION};
    use fc_signature::{Principal as SigPrincipal, SignatureTable};
    use sha2::{Digest, Sha256};

    /// A minimal deterministic Signer for tests. `sign` returns
    /// SHA-256 of the message, and captures every message it was
    /// asked to sign so the test can inspect the exact
    /// `Sig_structure` bytes.
    struct StubSigner {
        kid: Vec<u8>,
        principal: Principal,
        /// Every message passed to `sign`.
        seen: RefCell<Vec<Vec<u8>>>,
    }

    impl StubSigner {
        fn new() -> Self {
            Self {
                kid: b"stub-kid".to_vec(), // fixed 8 bytes
                principal: Principal::did_web("test.example.com"),
                seen: RefCell::new(Vec::new()),
            }
        }
    }

    impl Signer for StubSigner {
        fn algorithm(&self) -> Algorithm {
            Algorithm::EdDSA
        }
        fn kid(&self) -> Vec<u8> {
            self.kid.clone()
        }
        fn signer_principal(&self) -> Principal {
            self.principal.clone()
        }
        fn sign(&self, message: &[u8]) -> Result<Vec<u8>, SignerError> {
            self.seen.borrow_mut().push(message.to_vec());
            let mut h = Sha256::new();
            h.update(message);
            Ok(h.finalize().to_vec())
        }
    }

    fn minimal_manifest(components: Vec<ComponentDecl>) -> Manifest {
        Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("auth.example.com"),
            issued: 1_789_430_400,
            not_before: None,
            expires: None,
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

    fn embedded_component(name: &str, bytes: &[u8]) -> (ComponentDecl, Vec<u8>) {
        let id = component_id(bytes);
        let decl = ComponentDecl {
            id,
            name: name.into(),
            role: ComponentRole::Verify,
            source: ComponentSource::Embedded,
            imports: vec![],
            provides: vec![],
            consumes: vec![],
            config: BTreeMap::new(),
        };
        (decl, bytes.to_vec())
    }

    #[test]
    fn empty_manifest_roundtrips_via_envelope_and_signature() {
        let manifest = minimal_manifest(vec![]);
        let signer = StubSigner::new();

        let bytes = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");

        // Envelope framing round-trip.
        let env = Envelope::parse(&bytes).expect("envelope parses");
        assert_eq!(env.version, ENVELOPE_VERSION_1);
        assert!(env.component_bag.is_empty());

        // Signature table round-trip: exactly one signer, EdDSA,
        // matching kid + principal.
        let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose parses");
        assert_eq!(table.entries.len(), 1);
        let entry = &table.entries[0];
        assert_eq!(entry.algorithm, Algorithm::EdDSA);
        assert_eq!(entry.kid.as_deref(), Some(b"stub-kid".as_slice()));
        assert_eq!(
            entry.signer,
            SigPrincipal::DidWeb("test.example.com".into())
        );
        // The COSE payload IS the canonical manifest bytes.
        assert_eq!(table.payload, manifest.write().unwrap());
    }

    #[test]
    fn single_embedded_component_is_carried_in_bag() {
        let (decl, bytes) = embedded_component("policy", b"component-bytes");
        let id = decl.id;
        let manifest = minimal_manifest(vec![decl]);
        let mut bag = BTreeMap::new();
        bag.insert(id, bytes.clone());

        let signer = StubSigner::new();
        let envelope_bytes = issue(&manifest, &bag, &signer).expect("issue");

        let env = Envelope::parse(&envelope_bytes).expect("parse");
        assert_eq!(env.component_bag.len(), 1);
        let stored = env
            .component_bag
            .get(id.as_slice())
            .expect("component in bag");
        assert_eq!(stored, &bytes);
    }

    #[test]
    fn component_id_mismatch_is_caught() {
        // Manifest is fine (declares "correct" bytes' hash), but the
        // bag we hand issue() has a key that doesn't hash to its
        // bytes. This is the "wrong key over given bytes" mismatch.
        let (decl, bytes) = embedded_component("policy", b"correct-bytes");
        let manifest = minimal_manifest(vec![decl]);
        let wrong_key = component_id(b"different-bytes");
        let mut bag = BTreeMap::new();
        bag.insert(wrong_key, bytes.clone());

        let signer = StubSigner::new();
        match issue(&manifest, &bag, &signer) {
            Err(IssuerError::ComponentIdMismatch { .. }) => {}
            other => panic!("expected ComponentIdMismatch, got {:?}", other),
        }
    }

    #[test]
    fn missing_embedded_component_is_caught() {
        // Manifest declares a component with source=embedded, but the
        // bag is empty.
        let (decl, _bytes) = embedded_component("policy", b"needed-bytes");
        let manifest = minimal_manifest(vec![decl]);
        let bag = BTreeMap::new();

        let signer = StubSigner::new();
        match issue(&manifest, &bag, &signer) {
            Err(IssuerError::MissingEmbeddedComponent(_)) => {}
            other => panic!("expected MissingEmbeddedComponent, got {:?}", other),
        }
    }

    #[test]
    fn external_aad_is_the_envelope_v1_constant() {
        // Sig_structure per RFC 9052 §4.4 is
        //   ["Signature", body_protected, sign_protected, external_aad, payload]
        // so index 3 is the external AAD. Confirm the issuer used the
        // exact FC-0002 constant.
        let manifest = minimal_manifest(vec![]);
        let signer = StubSigner::new();

        let _ = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");

        let seen = signer.seen.borrow();
        assert_eq!(seen.len(), 1, "signer.sign called exactly once");
        let sig_structure_bytes = &seen[0];

        // Decode the Sig_structure back into a ciborium Value and
        // inspect element 3.
        let value: ciborium::Value =
            ciborium::de::from_reader(sig_structure_bytes.as_slice()).expect("cbor decode");
        let arr = match value {
            ciborium::Value::Array(a) => a,
            other => panic!("expected Sig_structure to be an array, got {:?}", other),
        };
        assert_eq!(arr.len(), 5, "Sig_structure has 5 elements");
        // Element 0: context string "Signature".
        assert_eq!(arr[0], ciborium::Value::Text("Signature".into()));
        // Element 3: external_aad — must equal
        // fc_artifact::external_aad(ENVELOPE_VERSION_1).
        let aad = match &arr[3] {
            ciborium::Value::Bytes(b) => b.clone(),
            other => panic!("expected external_aad to be a byte string, got {:?}", other),
        };
        assert_eq!(aad, external_aad(ENVELOPE_VERSION_1).to_vec());
        // Element 4: payload — must equal the canonical manifest.
        let payload = match &arr[4] {
            ciborium::Value::Bytes(b) => b.clone(),
            other => panic!("expected payload to be a byte string, got {:?}", other),
        };
        assert_eq!(payload, manifest.write().unwrap());
    }

    #[test]
    fn signer_backend_error_propagates_as_signer_error() {
        struct FailingSigner;
        impl Signer for FailingSigner {
            fn algorithm(&self) -> Algorithm {
                Algorithm::EdDSA
            }
            fn kid(&self) -> Vec<u8> {
                vec![]
            }
            fn signer_principal(&self) -> Principal {
                Principal::did_web("f.example.com")
            }
            fn sign(&self, _message: &[u8]) -> Result<Vec<u8>, SignerError> {
                Err(SignerError::Backend("nope".into()))
            }
        }

        let manifest = minimal_manifest(vec![]);
        let err = issue(&manifest, &BTreeMap::new(), &FailingSigner).unwrap_err();
        assert!(matches!(err, IssuerError::Signer(SignerError::Backend(_))));
    }

    #[test]
    fn empty_kid_omits_kid_header() {
        // A signer that returns an empty kid must not attach one — a
        // legitimate absent-kid case per FC-0006 (kid is optional).
        struct NoKid;
        impl Signer for NoKid {
            fn algorithm(&self) -> Algorithm {
                Algorithm::EdDSA
            }
            fn kid(&self) -> Vec<u8> {
                vec![]
            }
            fn signer_principal(&self) -> Principal {
                Principal::did_key("z6MkExample")
            }
            fn sign(&self, message: &[u8]) -> Result<Vec<u8>, SignerError> {
                Ok(message.to_vec())
            }
        }

        let manifest = minimal_manifest(vec![]);
        let bytes = issue(&manifest, &BTreeMap::new(), &NoKid).expect("issue");
        let env = Envelope::parse(&bytes).expect("envelope");
        let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose");
        assert_eq!(table.entries.len(), 1);
        assert!(table.entries[0].kid.is_none());
    }

    #[test]
    fn every_algorithm_maps_to_its_iana_id() {
        // The IANA integer id per RFC 9053 for each accepted
        // algorithm — pin the mapping so a coset rename would fail
        // here rather than at runtime.
        assert_eq!(alg_to_iana(Algorithm::EdDSA), iana::Algorithm::EdDSA);
        assert_eq!(alg_to_iana(Algorithm::ES256), iana::Algorithm::ES256);
        assert_eq!(alg_to_iana(Algorithm::ES384), iana::Algorithm::ES384);
        assert_eq!(alg_to_iana(Algorithm::PS256), iana::Algorithm::PS256);
    }

    #[test]
    fn principal_encoding_shapes_the_fc_signer_map() {
        // Round-trip every principal variant through
        // principal_to_cbor and confirm the corresponding parser in
        // fc-signature recovers the same discriminant + value.
        for (input, expected) in [
            (
                Principal::did_web("a.example.com"),
                SigPrincipal::DidWeb("a.example.com".into()),
            ),
            (
                Principal::did_key("z6MkY"),
                SigPrincipal::DidKey("z6MkY".into()),
            ),
            (
                Principal::spiffe("spiffe://example.com/x"),
                SigPrincipal::Spiffe("spiffe://example.com/x".into()),
            ),
            (
                Principal::opaque("legacy"),
                SigPrincipal::Opaque("legacy".into()),
            ),
        ] {
            struct P(Principal);
            impl Signer for P {
                fn algorithm(&self) -> Algorithm {
                    Algorithm::EdDSA
                }
                fn kid(&self) -> Vec<u8> {
                    vec![]
                }
                fn signer_principal(&self) -> Principal {
                    self.0.clone()
                }
                fn sign(&self, m: &[u8]) -> Result<Vec<u8>, SignerError> {
                    Ok(m.to_vec())
                }
            }
            let manifest = minimal_manifest(vec![]);
            let bytes = issue(&manifest, &BTreeMap::new(), &P(input)).unwrap();
            let env = Envelope::parse(&bytes).unwrap();
            let table = SignatureTable::parse(&env.cose_sign_bytes).unwrap();
            assert_eq!(table.entries[0].signer, expected);
        }
    }

    // ── Delegation issuance ────────────────────────────────────────────

    /// Build and sign a root parent envelope with `parent_issuer` as the
    /// manifest issuer principal. Returns the envelope bytes plus the
    /// parent's cookie id.
    fn make_parent_envelope(parent_issuer: Principal) -> (Vec<u8>, [u8; 32]) {
        make_parent_envelope_with_model(parent_issuer, None)
    }

    /// Build a signed root parent envelope declaring a specific
    /// `security_model_id`. Sibling of [`make_parent_envelope`] used
    /// by the FC-0031 §6 inheritance tests.
    fn make_parent_envelope_with_model(
        parent_issuer: Principal,
        security_model_id: Option<ModelId>,
    ) -> (Vec<u8>, [u8; 32]) {
        let manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer: parent_issuer,
            issued: 1_789_430_400,
            not_before: None,
            expires: None,
            nonce: None,
            components: vec![],
            graph: None,
            delegation: None,
            metadata: BTreeMap::new(),
            delegation_constraints: BTreeMap::new(),
            static_grants: None,
            security_model_id,
        };
        let cookie_id = manifest.cookie_id();
        let signer = StubSigner::new();
        let bytes = issue(&manifest, &BTreeMap::new(), &signer).expect("issue parent");
        (bytes, cookie_id)
    }

    #[test]
    fn issue_delegate_produces_a_valid_signed_envelope() {
        // Build a root parent, then a delegate that references it.
        // Verify the delegate round-trips through fc_artifact and
        // fc_signature, and that its manifest.delegation.parent matches
        // the parent's cookie id.
        let (parent_bytes, parent_id) =
            make_parent_envelope(Principal::did_web("parent.example.com"));

        let delegation = delegation_record_from_parent(&parent_bytes)
            .expect("compute delegation record from parent");
        assert_eq!(delegation.parent, parent_id);
        assert_eq!(delegation.depth, Some(1));

        let delegate_manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("delegate.example.com"),
            issued: 1_789_430_500,
            not_before: None,
            expires: None,
            nonce: None,
            components: vec![],
            graph: None,
            delegation: Some(delegation),
            metadata: BTreeMap::new(),
            delegation_constraints: BTreeMap::new(),
            static_grants: None,
            security_model_id: None,
        };
        let signer = StubSigner::new();
        let delegate_bytes =
            issue_delegate(&parent_bytes, &delegate_manifest, &BTreeMap::new(), &signer)
                .expect("issue delegate");

        // Framing round-trip.
        let env = Envelope::parse(&delegate_bytes).expect("delegate envelope parses");
        assert_eq!(env.version, ENVELOPE_VERSION_1);

        // Signature-table round-trip.
        let table = SignatureTable::parse(&env.cose_sign_bytes).expect("delegate COSE parses");
        assert_eq!(table.entries.len(), 1);

        // Round-tripped manifest carries the delegation record we set,
        // and its parent equals the parent's cookie id.
        let round =
            fc_manifest::Manifest::parse_canonical(&table.payload).expect("delegate manifest");
        let record = round.delegation.expect("delegate manifest has delegation");
        assert_eq!(record.parent, parent_id);
        assert_eq!(record.depth, Some(1));
    }

    #[test]
    fn issue_delegate_without_delegation_record_rejects() {
        // The delegate manifest has no `delegation` field — that MUST be
        // rejected with MissingDelegationRecord.
        let (parent_bytes, _parent_id) =
            make_parent_envelope(Principal::did_web("parent.example.com"));

        let delegate_manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("delegate.example.com"),
            issued: 1_789_430_500,
            not_before: None,
            expires: None,
            nonce: None,
            components: vec![],
            graph: None,
            delegation: None,
            metadata: BTreeMap::new(),
            delegation_constraints: BTreeMap::new(),
            static_grants: None,
            security_model_id: None,
        };
        let signer = StubSigner::new();
        let err = issue_delegate(&parent_bytes, &delegate_manifest, &BTreeMap::new(), &signer)
            .unwrap_err();
        assert!(
            matches!(err, IssuerError::MissingDelegationRecord),
            "expected MissingDelegationRecord, got {err:?}"
        );
    }

    #[test]
    fn issue_delegate_with_wrong_parent_id_rejects() {
        // The delegate manifest names some cookie id that is NOT the
        // parent envelope's cookie id — must be rejected with
        // DelegationParentMismatch.
        let (parent_bytes, _parent_id) =
            make_parent_envelope(Principal::did_web("parent.example.com"));

        let delegate_manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("delegate.example.com"),
            issued: 1_789_430_500,
            not_before: None,
            expires: None,
            nonce: None,
            components: vec![],
            graph: None,
            delegation: Some(fc_manifest::DelegationRecord {
                parent: [0u8; 32], // deliberately wrong
                via: vec![],
                depth: Some(1),
            }),
            metadata: BTreeMap::new(),
            delegation_constraints: BTreeMap::new(),
            static_grants: None,
            security_model_id: None,
        };
        let signer = StubSigner::new();
        let err = issue_delegate(&parent_bytes, &delegate_manifest, &BTreeMap::new(), &signer)
            .unwrap_err();
        assert!(
            matches!(err, IssuerError::DelegationParentMismatch),
            "expected DelegationParentMismatch, got {err:?}"
        );
    }

    #[test]
    fn issue_delegate_with_zero_depth_rejects() {
        // depth: Some(0) on a delegate is a schema violation — the root
        // cookie has depth 0 conceptually but expresses that by omitting
        // the delegation record entirely.
        let (parent_bytes, parent_id) =
            make_parent_envelope(Principal::did_web("parent.example.com"));

        let delegate_manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("delegate.example.com"),
            issued: 1_789_430_500,
            not_before: None,
            expires: None,
            nonce: None,
            components: vec![],
            graph: None,
            delegation: Some(fc_manifest::DelegationRecord {
                parent: parent_id,
                via: vec![],
                depth: Some(0),
            }),
            metadata: BTreeMap::new(),
            delegation_constraints: BTreeMap::new(),
            static_grants: None,
            security_model_id: None,
        };
        let signer = StubSigner::new();
        let err = issue_delegate(&parent_bytes, &delegate_manifest, &BTreeMap::new(), &signer)
            .unwrap_err();
        assert!(
            matches!(err, IssuerError::DelegationDepthTooLow(0)),
            "expected DelegationDepthTooLow(0), got {err:?}"
        );
    }

    #[test]
    fn delegation_record_from_parent_computes_depth_correctly() {
        // A non-delegate parent has no `delegation` record, so the
        // child depth is 1.
        let (parent_bytes, parent_id) =
            make_parent_envelope(Principal::did_web("parent.example.com"));

        let record =
            delegation_record_from_parent(&parent_bytes).expect("delegation_record_from_parent");
        assert_eq!(record.parent, parent_id);
        assert_eq!(record.depth, Some(1));
        assert!(record.via.is_empty());
    }

    #[test]
    fn delegation_record_from_parent_rejects_bad_bytes() {
        // Feeding random garbage must surface as ParentEnvelope (not,
        // e.g., a panic).
        let garbage = b"not a fc envelope";
        let err = delegation_record_from_parent(garbage).unwrap_err();
        assert!(
            matches!(err, IssuerError::ParentEnvelope(_)),
            "expected ParentEnvelope, got {err:?}"
        );
    }

    #[test]
    fn two_level_chain_computes_depth_two() {
        // Build parent (depth=None), delegate A of parent (depth=1),
        // then delegate B of A. Because A's manifest carries
        // delegation.depth=1, `delegation_record_from_parent(A)` must
        // return a record with depth=2. Then the final B envelope must
        // preserve depth=2 through the round-trip.
        let (parent_bytes, parent_id) =
            make_parent_envelope(Principal::did_web("parent.example.com"));

        // Delegate A.
        let a_record =
            delegation_record_from_parent(&parent_bytes).expect("record for A from parent");
        assert_eq!(a_record.parent, parent_id);
        assert_eq!(a_record.depth, Some(1));

        let a_manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("a.example.com"),
            issued: 1_789_430_500,
            not_before: None,
            expires: None,
            nonce: None,
            components: vec![],
            graph: None,
            delegation: Some(a_record),
            metadata: BTreeMap::new(),
            delegation_constraints: BTreeMap::new(),
            static_grants: None,
            security_model_id: None,
        };
        let signer = StubSigner::new();
        let a_bytes =
            issue_delegate(&parent_bytes, &a_manifest, &BTreeMap::new(), &signer).expect("issue A");

        // Cookie id of A is the SHA-256 of its canonical manifest.
        let a_id = a_manifest.cookie_id();

        // Delegate B of A — the whole point is that
        // delegation_record_from_parent(A) computes depth = 1 + 1 = 2.
        let b_record = delegation_record_from_parent(&a_bytes).expect("record for B from A");
        assert_eq!(b_record.parent, a_id);
        assert_eq!(b_record.depth, Some(2));

        let b_manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("b.example.com"),
            issued: 1_789_430_600,
            not_before: None,
            expires: None,
            nonce: None,
            components: vec![],
            graph: None,
            delegation: Some(b_record),
            metadata: BTreeMap::new(),
            delegation_constraints: BTreeMap::new(),
            static_grants: None,
            security_model_id: None,
        };
        let b_bytes =
            issue_delegate(&a_bytes, &b_manifest, &BTreeMap::new(), &signer).expect("issue B");

        // Round-trip B and confirm depth=2 survived encoding.
        let env = Envelope::parse(&b_bytes).expect("B envelope parses");
        let table = SignatureTable::parse(&env.cose_sign_bytes).expect("B COSE parses");
        let round = fc_manifest::Manifest::parse_canonical(&table.payload).expect("B manifest");
        let record = round.delegation.expect("B carries delegation");
        assert_eq!(record.parent, a_id);
        assert_eq!(record.depth, Some(2));
    }

    #[test]
    fn issue_delegate_widening_root_path_surfaces_delegation_constraint_widens() {
        // Wave-13 wire test: verify that the manifest-side predicate
        // dispatch actually routes through fc_constraints. Parent pins
        // `root = /allowed`; child asks for `root = /other` — a
        // sibling, not a subpath. fc_constraints reports a
        // NarrowingError::RootEscape, and the issuer must translate it
        // to IssuerError::DelegationConstraintWidens (the public
        // surface the wave-13 IssuerError variants stabilised).
        let iface = fc_manifest::InterfaceId::new("wasi", "filesystem", "types", "0.2.6");

        // Build a parent envelope that already carries the anchor
        // constraint so `intersect_delegation_constraints` sees the
        // parent bound.
        let signer = StubSigner::new();
        let mut parent_constraints: BTreeMap<InterfaceId, Vec<Constraint>> = BTreeMap::new();
        parent_constraints.insert(
            iface.clone(),
            vec![Constraint::StringValue("root".into(), "/allowed".into())],
        );
        let parent_manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("parent.example.com"),
            issued: 1_789_430_400,
            not_before: None,
            expires: None,
            nonce: None,
            components: vec![],
            graph: None,
            delegation: None,
            metadata: BTreeMap::new(),
            delegation_constraints: parent_constraints,
            static_grants: None,
            security_model_id: None,
        };
        let parent_id = parent_manifest.cookie_id();
        let parent_bytes =
            issue(&parent_manifest, &BTreeMap::new(), &signer).expect("issue parent");

        // Child requests `root = /other` — an entirely different
        // anchor; the fc_constraints subpath predicate must reject it.
        let mut child_constraints: BTreeMap<InterfaceId, Vec<Constraint>> = BTreeMap::new();
        child_constraints.insert(
            iface.clone(),
            vec![Constraint::StringValue("root".into(), "/other".into())],
        );
        let child_manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("delegate.example.com"),
            issued: 1_789_430_500,
            not_before: None,
            expires: None,
            nonce: None,
            components: vec![],
            graph: None,
            delegation: Some(DelegationRecord {
                parent: parent_id,
                via: vec![],
                depth: Some(1),
            }),
            metadata: BTreeMap::new(),
            delegation_constraints: child_constraints,
            static_grants: None,
            security_model_id: None,
        };

        let err = issue_delegate(&parent_bytes, &child_manifest, &BTreeMap::new(), &signer)
            .expect_err("delegation widening must be rejected");
        match err {
            IssuerError::DelegationConstraintWidens {
                interface,
                key,
                detail,
            } => {
                assert_eq!(interface, iface.canonical());
                assert_eq!(key, "root");
                // Message came from fc_constraints via the wrapper
                // (RootEscape → widens detail). Detail should mention
                // both anchors so operators can debug the rejection.
                assert!(
                    detail.contains("/allowed") && detail.contains("/other"),
                    "detail should mention both anchor paths, got {detail:?}"
                );
            }
            other => panic!("expected DelegationConstraintWidens, got {other:?}"),
        }
    }

    #[test]
    fn issue_delegate_kind_mismatch_surfaces_delegation_constraint_kind_mismatch() {
        // Parent's constraint on `follow-symlinks` is a boolean; child
        // supplies the same key as a string. fc_constraints reports
        // NarrowingError::TagMismatch, and the issuer maps that to
        // DelegationConstraintKindMismatch — the other wave-13 error
        // this refactor must preserve.
        let iface = fc_manifest::InterfaceId::new("wasi", "filesystem", "types", "0.2.6");

        let signer = StubSigner::new();
        let mut parent_constraints: BTreeMap<InterfaceId, Vec<Constraint>> = BTreeMap::new();
        parent_constraints.insert(
            iface.clone(),
            vec![Constraint::BooleanValue("follow-symlinks".into(), false)],
        );
        let parent_manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("parent.example.com"),
            issued: 1_789_430_400,
            not_before: None,
            expires: None,
            nonce: None,
            components: vec![],
            graph: None,
            delegation: None,
            metadata: BTreeMap::new(),
            delegation_constraints: parent_constraints,
            static_grants: None,
            security_model_id: None,
        };
        let parent_id = parent_manifest.cookie_id();
        let parent_bytes =
            issue(&parent_manifest, &BTreeMap::new(), &signer).expect("issue parent");

        let mut child_constraints: BTreeMap<InterfaceId, Vec<Constraint>> = BTreeMap::new();
        child_constraints.insert(
            iface.clone(),
            vec![Constraint::StringValue(
                "follow-symlinks".into(),
                "never".into(),
            )],
        );
        let child_manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("delegate.example.com"),
            issued: 1_789_430_500,
            not_before: None,
            expires: None,
            nonce: None,
            components: vec![],
            graph: None,
            delegation: Some(DelegationRecord {
                parent: parent_id,
                via: vec![],
                depth: Some(1),
            }),
            metadata: BTreeMap::new(),
            delegation_constraints: child_constraints,
            static_grants: None,
            security_model_id: None,
        };

        let err = issue_delegate(&parent_bytes, &child_manifest, &BTreeMap::new(), &signer)
            .expect_err("delegation kind mismatch must be rejected");
        match err {
            IssuerError::DelegationConstraintKindMismatch {
                interface,
                key,
                parent_kind,
                child_kind,
            } => {
                assert_eq!(interface, iface.canonical());
                assert_eq!(key, "follow-symlinks");
                assert_eq!(parent_kind, "boolean-value");
                assert_eq!(child_kind, "string-value");
            }
            other => panic!("expected DelegationConstraintKindMismatch, got {other:?}"),
        }
    }

    #[test]
    fn additional_protected_headers_default_is_empty() {
        // A signer that does not override the default carries no
        // evidence — the round-tripped signature entry has no
        // `EvidenceEntry` items and its protected header only holds
        // the standard fields (alg, kid, fc.signer).
        let manifest = minimal_manifest(vec![]);
        let signer = StubSigner::new();
        let bytes = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");
        let env = Envelope::parse(&bytes).expect("envelope parses");
        let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose parses");
        assert_eq!(table.entries.len(), 1);
        assert!(
            table.entries[0].evidence.is_empty(),
            "default additional_protected_headers must not attach evidence, got {:?}",
            table.entries[0].evidence
        );
    }

    #[test]
    fn additional_protected_headers_land_in_signature_evidence() {
        // Signer that stamps an `x5chain` entry via the default-impl
        // extension point. The reference parser surfaces label 33 as
        // an `EvidenceEntry { kind: "x5chain", data: <cbor bytes> }`.
        struct SignerWithX5Chain {
            inner: StubSigner,
            x5chain_cbor: ciborium::value::Value,
        }

        impl Signer for SignerWithX5Chain {
            fn algorithm(&self) -> Algorithm {
                self.inner.algorithm()
            }
            fn kid(&self) -> Vec<u8> {
                self.inner.kid()
            }
            fn signer_principal(&self) -> Principal {
                self.inner.signer_principal()
            }
            fn sign(&self, message: &[u8]) -> Result<Vec<u8>, SignerError> {
                self.inner.sign(message)
            }
            fn additional_protected_headers(&self) -> Vec<(Label, ciborium::value::Value)> {
                vec![(
                    Label::Int(fc_signature::HEADER_LABEL_X5CHAIN),
                    self.x5chain_cbor.clone(),
                )]
            }
        }

        // An x5chain payload is a CBOR array of DER-encoded certs. We
        // don't care what's inside for this test — only that the exact
        // bytes we planted round-trip through the evidence surface.
        let x5chain_cbor = ciborium::value::Value::Array(vec![
            ciborium::value::Value::Bytes(vec![0xDE, 0xAD, 0xBE, 0xEF]),
            ciborium::value::Value::Bytes(vec![0xCA, 0xFE, 0xBA, 0xBE]),
        ]);

        let signer = SignerWithX5Chain {
            inner: StubSigner::new(),
            x5chain_cbor: x5chain_cbor.clone(),
        };

        let manifest = minimal_manifest(vec![]);
        let bytes = issue(&manifest, &BTreeMap::new(), &signer).expect("issue");
        let env = Envelope::parse(&bytes).expect("envelope parses");
        let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose parses");

        assert_eq!(table.entries.len(), 1);
        let entry = &table.entries[0];
        assert_eq!(entry.evidence.len(), 1);
        assert_eq!(entry.evidence[0].kind, fc_signature::EVIDENCE_KIND_X5CHAIN);

        // The parser stores the CBOR-encoded value bytes verbatim.
        // Decoding them must reproduce the exact `Value` we planted —
        // no wrapping, no re-encoding drift.
        let decoded: ciborium::value::Value =
            ciborium::de::from_reader(entry.evidence[0].data.as_slice())
                .expect("decode x5chain payload");
        assert_eq!(decoded, x5chain_cbor);
    }

    #[test]
    fn additional_protected_headers_are_covered_by_signature() {
        // Because additional headers land in the protected header,
        // they enter the RFC 9052 §4.4 `Sig_structure` at element 2
        // (sign_protected). Two signers that differ only in what
        // `additional_protected_headers` returns MUST see different
        // messages passed to `sign` — proof the extension point is
        // signature-covered, not advisory-only.
        struct SignerWithHeader {
            inner: StubSigner,
            label: i64,
            value: ciborium::value::Value,
        }
        impl Signer for SignerWithHeader {
            fn algorithm(&self) -> Algorithm {
                self.inner.algorithm()
            }
            fn kid(&self) -> Vec<u8> {
                self.inner.kid()
            }
            fn signer_principal(&self) -> Principal {
                self.inner.signer_principal()
            }
            fn sign(&self, message: &[u8]) -> Result<Vec<u8>, SignerError> {
                self.inner.sign(message)
            }
            fn additional_protected_headers(&self) -> Vec<(Label, ciborium::value::Value)> {
                vec![(Label::Int(self.label), self.value.clone())]
            }
        }

        let manifest = minimal_manifest(vec![]);

        let bare = StubSigner::new();
        let _ = issue(&manifest, &BTreeMap::new(), &bare).expect("issue bare");
        let bare_msg = bare.seen.borrow()[0].clone();

        let stamped = SignerWithHeader {
            inner: StubSigner::new(),
            label: fc_signature::HEADER_LABEL_X5CHAIN,
            value: ciborium::value::Value::Bytes(b"anything".to_vec()),
        };
        let _ = issue(&manifest, &BTreeMap::new(), &stamped).expect("issue stamped");
        let stamped_msg = stamped.inner.seen.borrow()[0].clone();

        assert_ne!(
            bare_msg, stamped_msg,
            "protected-header extras must change the signed Sig_structure"
        );
    }

    // ── FC-0031 §6 model-id inheritance / mismatch ──────────────────

    fn dummy_model_id(seed: u8) -> ModelId {
        ModelId([seed; security_model_core::MODEL_ID_LEN])
    }

    fn delegate_manifest_with_model(
        parent_bytes: &[u8],
        security_model_id: Option<ModelId>,
    ) -> Manifest {
        let delegation = delegation_record_from_parent(parent_bytes)
            .expect("compute delegation record from parent");
        Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("delegate.example.com"),
            issued: 1_789_430_500,
            not_before: None,
            expires: None,
            nonce: None,
            components: vec![],
            graph: None,
            delegation: Some(delegation),
            metadata: BTreeMap::new(),
            delegation_constraints: BTreeMap::new(),
            static_grants: None,
            security_model_id,
        }
    }

    #[test]
    fn delegate_inherits_parent_security_model_id_when_child_is_none() {
        // FC-0031 §6: a delegate that omits its own security_model_id
        // inherits the parent's. The signed delegate manifest carries
        // the inherited id, ensuring a verifier that walks the chain
        // sees a consistent model binding without every level having
        // to restate it.
        let model = dummy_model_id(0x11);
        let (parent_bytes, _) = make_parent_envelope_with_model(
            Principal::did_web("parent.example.com"),
            Some(model),
        );
        let delegate = delegate_manifest_with_model(&parent_bytes, None);

        let signer = StubSigner::new();
        let bytes = issue_delegate(&parent_bytes, &delegate, &BTreeMap::new(), &signer)
            .expect("issue delegate");

        let env = Envelope::parse(&bytes).expect("envelope");
        let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose");
        let round = fc_manifest::Manifest::parse_canonical(&table.payload).expect("manifest");
        assert_eq!(
            round.security_model_id,
            Some(model),
            "delegate should inherit parent's model id"
        );
    }

    #[test]
    fn delegate_rejects_mismatched_security_model_id() {
        // FC-0031 §6: a delegate declaring a *different* model than
        // its parent is a hard error at issuance time. Rebinding to a
        // new vocabulary must be done at a root, not silently across
        // a delegation.
        let parent_model = dummy_model_id(0x11);
        let child_model = dummy_model_id(0x22);
        let (parent_bytes, _) = make_parent_envelope_with_model(
            Principal::did_web("parent.example.com"),
            Some(parent_model),
        );
        let delegate = delegate_manifest_with_model(&parent_bytes, Some(child_model));

        let signer = StubSigner::new();
        let err = issue_delegate(&parent_bytes, &delegate, &BTreeMap::new(), &signer)
            .expect_err("model-id mismatch must be rejected");
        assert!(
            matches!(
                err,
                IssuerError::DelegationSecurityModelMismatch { .. }
            ),
            "expected DelegationSecurityModelMismatch, got {err:?}"
        );
    }

    #[test]
    fn delegate_may_upgrade_from_unbound_parent() {
        // Pre-FC-0031 parents carry `security_model_id: None`. A
        // delegate that ships an FC-0031 binding above such a parent
        // is permitted (the child self-elects into the grounded
        // model; nothing was declared to be inconsistent with).
        let (parent_bytes, _) = make_parent_envelope_with_model(
            Principal::did_web("parent.example.com"),
            None,
        );
        let child_model = dummy_model_id(0x33);
        let delegate = delegate_manifest_with_model(&parent_bytes, Some(child_model));

        let signer = StubSigner::new();
        let bytes = issue_delegate(&parent_bytes, &delegate, &BTreeMap::new(), &signer)
            .expect("upgrade permitted");

        let env = Envelope::parse(&bytes).expect("envelope");
        let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose");
        let round = fc_manifest::Manifest::parse_canonical(&table.payload).expect("manifest");
        assert_eq!(round.security_model_id, Some(child_model));
    }

    #[test]
    fn delegate_matching_parent_model_id_is_ok_and_unchanged() {
        // parent Some(x), child Some(x) is the ground case — accepted
        // without rewriting; the signed delegate manifest keeps the
        // exact id the caller supplied.
        let model = dummy_model_id(0x44);
        let (parent_bytes, _) = make_parent_envelope_with_model(
            Principal::did_web("parent.example.com"),
            Some(model),
        );
        let delegate = delegate_manifest_with_model(&parent_bytes, Some(model));

        let signer = StubSigner::new();
        let bytes = issue_delegate(&parent_bytes, &delegate, &BTreeMap::new(), &signer)
            .expect("matching model ok");
        let env = Envelope::parse(&bytes).expect("envelope");
        let table = SignatureTable::parse(&env.cose_sign_bytes).expect("cose");
        let round = fc_manifest::Manifest::parse_canonical(&table.payload).expect("manifest");
        assert_eq!(round.security_model_id, Some(model));
    }

    // ── FC-0029 §32 CapabilityEnvelope ──────────────────────────

    fn sample_capability() -> fc_authz_request::CapabilityReference {
        fc_authz_request::CapabilityReference {
            id: "cap-FC-1".into(),
            operation_hash: fc_authz_request::OperationHash(vec![0xAB; 32]),
            policy_version: 3,
            scope: fc_authz_request::Scope::OneShot,
            use_count: fc_authz_request::UseCount::OneShot,
            expires_at: Some(1_800_000_000),
        }
    }

    #[test]
    fn capability_envelope_payload_is_deterministic() {
        let cap = sample_capability();
        let issuer = Principal::did_web("auth.example.com");
        let a = capability_envelope_payload(&cap, &issuer, 1_700_000_000).unwrap();
        let b = capability_envelope_payload(&cap, &issuer, 1_700_000_000).unwrap();
        assert_eq!(a, b, "same input → same canonical CBOR");
        assert!(!a.is_empty());
    }

    #[test]
    fn capability_envelope_payload_starts_with_version_tag() {
        let payload = capability_envelope_payload(
            &sample_capability(),
            &Principal::did_web("auth.example.com"),
            1_700_000_000,
        )
        .unwrap();
        let value: CborValue = ciborium::de::from_reader(payload.as_slice()).unwrap();
        match &value {
            CborValue::Array(items) => {
                assert_eq!(items.len(), 4, "envelope is a 4-tuple");
                // First entry is the version byte.
                match &items[0] {
                    CborValue::Integer(i) => {
                        let v: i128 = (*i).into();
                        assert_eq!(v, CAPABILITY_ENVELOPE_VERSION_1 as i128);
                    }
                    other => panic!("version slot must be an integer, got {other:?}"),
                }
            }
            other => panic!("payload MUST decode to a CBOR array, got {other:?}"),
        }
    }

    #[test]
    fn issue_capability_envelope_produces_cose_sign_bytes_that_parse() {
        let signer = StubSigner::new();
        let bytes = issue_capability_envelope(
            &sample_capability(),
            &Principal::did_web("auth.example.com"),
            1_700_000_000,
            &signer,
        )
        .expect("issue_capability_envelope");
        // The output is a tagged COSE_Sign — coset parses it and
        // recovers the payload equal to capability_envelope_payload.
        let cose = coset::CoseSign::from_tagged_slice(&bytes)
            .expect("coset parses the envelope bytes");
        let payload = cose.payload.expect("COSE_Sign carries a payload");
        let expected = capability_envelope_payload(
            &sample_capability(),
            &Principal::did_web("auth.example.com"),
            1_700_000_000,
        )
        .unwrap();
        assert_eq!(
            payload, expected,
            "COSE_Sign payload MUST equal capability_envelope_payload output"
        );
        // Exactly one signature — the one from our stub signer.
        assert_eq!(cose.signatures.len(), 1);
    }

    #[test]
    fn issue_capability_envelope_rejects_signer_failures() {
        struct FailingSigner;
        impl Signer for FailingSigner {
            fn algorithm(&self) -> Algorithm {
                Algorithm::EdDSA
            }
            fn kid(&self) -> Vec<u8> {
                Vec::new()
            }
            fn signer_principal(&self) -> Principal {
                Principal::did_web("fail.example.com")
            }
            fn sign(&self, _: &[u8]) -> Result<Vec<u8>, SignerError> {
                Err(SignerError::Backend("nope".into()))
            }
        }
        let err = issue_capability_envelope(
            &sample_capability(),
            &Principal::did_web("auth.example.com"),
            1_700_000_000,
            &FailingSigner,
        )
        .unwrap_err();
        assert!(
            matches!(err, IssuerError::Signer(_)),
            "signer failure MUST bubble up as IssuerError::Signer, got {err:?}"
        );
    }
}
