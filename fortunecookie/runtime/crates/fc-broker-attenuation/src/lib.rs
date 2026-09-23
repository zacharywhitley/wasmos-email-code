//! FortuneCookie broker-mediated attenuation.
//!
//! Normative references:
//!
//! * FC-0003 — Manifest Schema (delegation records, cookie identity).
//! * FC-0007 — Attenuation by Composition.
//! * FC-0009 — Capability Grant Model (interface + constraint vocabulary).
//! * FC-0010 — Runtime Capability Broker (dynamic acquisition seam).
//! * FC-0011 — Constraint keys and narrowing predicates (`operations`,
//!   `root`, ...).
//! * `wit/broker/attenuation-broker.wit` — the first-draft WIT this
//!   crate implements.
//!
//! # What this crate does
//!
//! [`AttenuationBroker::attenuate`] takes:
//!
//! 1. `parent_envelope` — the raw bytes of a signed `.fc` cookie that
//!    *carries* a grant surface (typically encoded in the manifest's
//!    `metadata` under [`GRANT_METADATA_KEY`] — see the `broker-cookie`
//!    and `attenuation-cookie` examples for a walk-through).
//! 2. `additional_constraints` — the caller's requested narrowing. A
//!    [`Constraint::ListStringValue`] under key [`OPERATIONS_KEY`]
//!    narrows the operations set; every other constraint is applied by
//!    key against the parent's constraint list.
//! 3. `scope_hint` — advisory hint at the child cookie's intended
//!    audience. Every strategy in this crate signs; the hint is
//!    threaded through so audit callers can surface it later. See
//!    [`ScopeHint`] and the docstring of the WIT variant.
//!
//! and produces the raw bytes of a signed child cookie. The child:
//!
//! * carries a [`fc_manifest::DelegationRecord`] naming the parent by
//!   cookie id (SHA-256 of the canonical manifest, FC-0003 § Cookie
//!   identity);
//! * carries a narrowed [`GrantSpec`] in metadata, i.e. the parent's
//!   grant intersected with the caller's request;
//! * has `expires = min(parent.expires, request.expires)` (or the
//!   parent's `expires` when the caller does not pin one);
//! * is signed with the [`fc_issuer::Signer`] the broker was constructed
//!   with.
//!
//! # Monotone attenuation
//!
//! The broker MUST verify monotone attenuation before signing anything.
//! The per-kind FC-0011 narrowing predicates live in `fc-constraints`
//! and are shared with `fc-broker-fs`; this crate consumes them via
//! [`fc_constraints::constraint_narrows`] and adds the grant-level
//! invariants that are specific to attenuation:
//!
//! * `child.operations ⊆ parent.operations` — operations are string
//!   lists compared as sets;
//! * `child.expires ≤ parent.expires` — checked when both sides pin;
//! * every additional constraint the caller supplies either
//!   * narrows an existing parent constraint under
//!     [`fc_constraints::constraint_narrows`], or
//!   * adds a new constraint absent from the parent (always a
//!     narrowing);
//! * child MUST NOT introduce interfaces the parent lacks — for the
//!   first-draft single-grant surface this reduces to a canonical
//!   interface-identity check.
//!
//! Constraint narrowing predicates (shared with `fc-broker-fs` via
//! `fc-constraints`):
//!
//! | Kind             | Narrowing rule                                                                 |
//! |------------------|--------------------------------------------------------------------------------|
//! | `string-value`   | key `root` — child is a lexical subpath of parent; otherwise child == parent.  |
//! | `list-string-value` | child list ⊆ parent list (set inclusion).                                    |
//! | `integer-value`  | child ≤ parent (interpreted as a "maximum-of" cap).                            |
//! | `boolean-value`  | child == parent, OR parent = true AND child = false (only tightening allowed). |
//! | `bytes-value`    | child == parent (opaque tokens can only be preserved, not narrowed).           |
//!
//! # Scope hints
//!
//! Every [`ScopeHint`] value produces a *signed* child cookie in this
//! draft. The `InGraph` and `SameHost` values may support
//! composition-only strategies in a future revision — the WIT calls
//! that out explicitly — but for now the broker cryptographically
//! commits the child, and the hint is recorded on the child manifest's
//! metadata for downstream audit.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::LazyLock;

use fc_artifact::Envelope;
use fc_broker::{Constraint, InterfaceId};
use fc_broker_registry::Broker;
use fc_constraints::{constraint_narrows, list_string_value_subset, NarrowingError};
use fc_evidence_bound::{EvidenceBounds, Revision, RevisionComparator, SourceId};

// Re-export the FC-0033 primitives a caller needs to construct a
// [`GrantSpec`] or drive [`AttenuationBroker::attenuate_with_bounds`],
// so downstream crates that only need to name these types don't
// also have to depend on `fc-evidence-bound` directly.
pub use fc_evidence_bound::{
    EvidenceBounds as EvidenceBoundsSet, Revision as EvidenceRevision,
    RevisionComparator as EvidenceRevisionComparator, RevisionOrder as EvidenceRevisionOrder,
    SourceId as EvidenceSourceId,
};
use fc_issuer::{IssuerError, Signer, SignerError};
use fc_manifest::{
    DelegationRecord, Manifest, ManifestError, MetadataValue, Principal, MANIFEST_VERSION,
};
use fc_signature::SignatureTable;
use fc_verify::{Verifier, VerifierError};
use thiserror::Error;

// ---------------------------------------------------------------------------
// Well-known metadata / constraint keys
// ---------------------------------------------------------------------------

/// Metadata key under which a cookie carries its declared [`GrantSpec`]
/// (the interface, resource, operations, and per-key constraints its
/// authorize component would emit at runtime).
///
/// FC-0007 § Attenuation by Composition names attenuation as a first-
/// class delegation move but leaves the exact encoding of the grant
/// surface to individual runtimes. This crate's first-draft convention
/// is to serialise the grant into the manifest metadata under this key
/// so [`AttenuationBroker`] can find it without executing the
/// authorize component.
pub const GRANT_METADATA_KEY: &str = "fc.attenuation.grant";

/// Metadata key under which the child cookie records the scope hint it
/// was minted for (see [`ScopeHint`]). Purely advisory — verifiers do
/// not condition policy on this field.
pub const SCOPE_HINT_METADATA_KEY: &str = "fc.attenuation.scope-hint";

/// Nested metadata key inside a [`GRANT_METADATA_KEY`] map where a
/// grant carries its FC-0033 [`EvidenceBounds`] set (§12). Bounds
/// are per-source lower revisions the grant requires satisfying
/// evidence to dominate; delegation composes monotonically under
/// [`fc_evidence_bound::EvidenceBounds::compose`] (§13,
/// §25 Invariant 3).
///
/// Pre-FC-0033 grants have no such key; the decoder returns
/// [`EvidenceBounds::empty`] in that case so legacy metadata
/// bytes round-trip unchanged.
pub const EVIDENCE_BOUNDS_METADATA_KEY: &str = "evidence-bounds";

/// Canonical WIT interface this broker materialises.
///
/// Mirrors the `package fortunecookie:broker@0.1.0` /
/// `interface attenuation-broker` pair declared in
/// `wit/broker/attenuation-broker.wit`. Kept as a string constant so the
/// [`Broker`] impl and the WIT surface stay pinned to the same identity.
pub const ATTENUATION_BROKER_INTERFACE: &str = "fortunecookie:broker/attenuation-broker@0.1.0";

/// Structured [`InterfaceId`] view of [`ATTENUATION_BROKER_INTERFACE`].
///
/// Cached in a [`LazyLock`] so [`Broker::interface_id`] can hand out a
/// `&'static InterfaceId` without allocating per call. The canonical
/// rendering MUST equal [`ATTENUATION_BROKER_INTERFACE`] — asserted by
/// this crate's unit tests.
static ATTENUATION_BROKER_INTERFACE_ID: LazyLock<InterfaceId> =
    LazyLock::new(|| InterfaceId::new("fortunecookie", "broker", "attenuation-broker", "0.1.0"));

/// Reserved constraint key that, when it appears in
/// `additional_constraints` as a [`Constraint::ListStringValue`],
/// narrows the child's operations set to the given list.
///
/// The operations set is otherwise not a `Constraint` — this pseudo-
/// constraint is a first-draft encoding that lets the caller thread
/// FC-0011 operations narrowing through the single WIT
/// `list<constraint>` argument. A follow-on revision may promote
/// operations to a top-level argument on `attenuate`.
pub const OPERATIONS_KEY: &str = "operations";

/// Constraint key for the FS anchor directory. Re-exported from
/// [`fc_constraints::ROOT_KEY`] so this crate and the filesystem broker
/// share one source of truth for the FC-0011 root key.
pub const ROOT_KEY: &str = fc_constraints::ROOT_KEY;

// ---------------------------------------------------------------------------
// GrantSpec
// ---------------------------------------------------------------------------

/// A description of the grant surface a cookie declares at rest.
///
/// This is the pre-provenance shape a parent cookie encodes in metadata
/// so that [`AttenuationBroker`] can narrow it without executing the
/// authorize component. It carries the same four "what does this grant
/// authorise" facets as [`fc_broker::RequestedGrant`]: interface,
/// resource class, operations, and typed constraints, plus an optional
/// expiry.
///
/// The absence of a [`fc_broker::GrantProvenance`] field is
/// deliberate — provenance is host-stamped at grant materialisation
/// time (FC-0010) and not carried in the pre-provenance metadata that
/// this crate reads and writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantSpec {
    /// Canonical WIT interface identity, e.g.
    /// `wasi:filesystem/types@0.2.6`.
    pub interface: InterfaceId,
    /// Optional resource class (`"descriptor"` for the filesystem
    /// broker; `None` when the interface has a single implicit
    /// resource).
    pub resource: Option<String>,
    /// The operations authorised, in FC-0011 wire form (`"read"`,
    /// `"stat"`, …).
    pub operations: Vec<String>,
    /// The constraints narrowing the grant, in the same variant shape
    /// as [`fc_broker::Constraint`].
    pub constraints: Vec<Constraint>,
    /// Optional grant-level expiry (POSIX seconds). When set,
    /// `AttenuationBroker` caps the child's expiry at
    /// `min(child.expires_at, parent.expires_at)`.
    pub expires_at: Option<i64>,
    /// Optional FC-0029 §33 request-binding stamped onto grants that
    /// originated from hash-bound issuance. When present, the grant
    /// is pinned to a specific operation hash + policy version — the
    /// attenuator MUST reject narrowing that would allow a different
    /// operation past the binding.
    ///
    /// Absent on synchronous grants that don't bind to a deferred-
    /// authorization request. Additive via `#[serde(default)]` in
    /// the metadata codec so pre-FC-0029 GrantSpec bytes round-trip
    /// unchanged.
    pub capability_binding: Option<fc_authz_request::RequestBinding>,
    /// FC-0033 §12 evidence-bounds set — the per-source lower
    /// revisions the grant requires attribute-resolution evidence
    /// to dominate. Attenuation composes these monotonically
    /// (§13, §25 Invariant 3): a child may add or strengthen
    /// bounds, but never weaken an inherited one.
    ///
    /// Default is [`EvidenceBounds::empty`] so pre-FC-0033 grants
    /// (whose manifest metadata carries no
    /// [`EVIDENCE_BOUNDS_METADATA_KEY`] entry) round-trip
    /// unchanged.
    pub evidence_bounds: EvidenceBounds,
}

impl GrantSpec {
    /// Encode this grant into the manifest metadata shape used by
    /// [`GRANT_METADATA_KEY`].
    pub fn to_metadata(&self) -> MetadataValue {
        let mut m: BTreeMap<String, MetadataValue> = BTreeMap::new();
        m.insert(
            "interface".into(),
            MetadataValue::Text(self.interface.canonical()),
        );
        if let Some(r) = &self.resource {
            m.insert("resource".into(), MetadataValue::Text(r.clone()));
        }
        m.insert(
            "operations".into(),
            MetadataValue::Array(
                self.operations
                    .iter()
                    .map(|op| MetadataValue::Text(op.clone()))
                    .collect(),
            ),
        );
        m.insert(
            "constraints".into(),
            MetadataValue::Array(
                self.constraints
                    .iter()
                    .map(constraint_to_metadata)
                    .collect(),
            ),
        );
        if let Some(e) = self.expires_at {
            m.insert("expires-at".into(), MetadataValue::Int(e as i128));
        }
        if !self.evidence_bounds.is_empty() {
            m.insert(
                EVIDENCE_BOUNDS_METADATA_KEY.into(),
                encode_evidence_bounds(&self.evidence_bounds),
            );
        }
        MetadataValue::Map(m)
    }

    /// Decode a grant from the manifest metadata shape used by
    /// [`GRANT_METADATA_KEY`]. Returns `None` when the value is not a
    /// map, or when a required field is missing or malformed.
    pub fn from_metadata(value: &MetadataValue) -> Option<Self> {
        let m = match value {
            MetadataValue::Map(m) => m,
            _ => return None,
        };
        let interface_str = match m.get("interface") {
            Some(MetadataValue::Text(s)) => s,
            _ => return None,
        };
        let interface = parse_interface(interface_str)?;
        let resource = match m.get("resource") {
            Some(MetadataValue::Text(s)) => Some(s.clone()),
            _ => None,
        };
        let operations = match m.get("operations") {
            Some(MetadataValue::Array(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    match it {
                        MetadataValue::Text(s) => out.push(s.clone()),
                        _ => return None,
                    }
                }
                out
            }
            _ => Vec::new(),
        };
        let constraints = match m.get("constraints") {
            Some(MetadataValue::Array(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(constraint_from_metadata(it)?);
                }
                out
            }
            _ => Vec::new(),
        };
        let expires_at = match m.get("expires-at") {
            Some(MetadataValue::Int(i)) => {
                // Silently drop out-of-range values — this is a
                // convenience decoder, not a schema check.
                i64::try_from(*i).ok()
            }
            _ => None,
        };
        // FC-0033 §12: evidence-bounds. Pre-FC-0033 metadata has
        // no such key, decoded as the empty bound set. Malformed
        // bound bytes decode as empty as well — the metadata codec
        // is deliberately lenient (a schema check is the writer's
        // problem, not the decoder's).
        let evidence_bounds = m
            .get(EVIDENCE_BOUNDS_METADATA_KEY)
            .and_then(decode_evidence_bounds)
            .unwrap_or_else(EvidenceBounds::empty);
        Some(GrantSpec {
            interface,
            resource,
            operations,
            constraints,
            expires_at,
            // GRANT metadata predates FC-0029 hash-bound issuance;
            // legacy bytes contain no capability_binding field. New
            // grants that carry one write it via a separate
            // metadata key; this decoder leaves it None for now
            // and callers stamp it on afterward if applicable.
            capability_binding: None,
            evidence_bounds,
        })
    }

    /// Look the grant up in a [`Manifest`]'s metadata under
    /// [`GRANT_METADATA_KEY`], returning `None` when the key is absent
    /// or the value is malformed.
    pub fn from_manifest(manifest: &Manifest) -> Option<Self> {
        Self::from_metadata(manifest.metadata.get(GRANT_METADATA_KEY)?)
    }
}

fn parse_interface(s: &str) -> Option<InterfaceId> {
    // `namespace:package/interface@version`
    let (ns_pkg, iface_ver) = s.split_once('/')?;
    let (namespace, package) = ns_pkg.split_once(':')?;
    let (interface, version) = iface_ver.split_once('@')?;
    Some(InterfaceId::new(namespace, package, interface, version))
}

fn constraint_to_metadata(c: &Constraint) -> MetadataValue {
    let (kind, key, value) = match c {
        Constraint::StringValue(k, v) => ("string-value", k, MetadataValue::Text(v.clone())),
        Constraint::BytesValue(k, v) => ("bytes-value", k, MetadataValue::Bytes(v.clone())),
        Constraint::IntegerValue(k, v) => ("integer-value", k, MetadataValue::Int(*v as i128)),
        Constraint::BooleanValue(k, v) => ("boolean-value", k, MetadataValue::Bool(*v)),
        Constraint::ListStringValue(k, v) => (
            "list-string-value",
            k,
            MetadataValue::Array(v.iter().map(|s| MetadataValue::Text(s.clone())).collect()),
        ),
    };
    let mut m: BTreeMap<String, MetadataValue> = BTreeMap::new();
    m.insert("kind".into(), MetadataValue::Text(kind.into()));
    m.insert("key".into(), MetadataValue::Text(key.clone()));
    m.insert("value".into(), value);
    MetadataValue::Map(m)
}

/// Encode an [`EvidenceBounds`] set into the manifest metadata
/// wire shape used under [`EVIDENCE_BOUNDS_METADATA_KEY`].
///
/// The shape is a `MetadataValue::Array` of per-bound
/// `MetadataValue::Map`s, each carrying the source id and opaque
/// token bytes verbatim:
///
/// ```text
/// [
///   { "source-namespace": "tegmentum:iam",
///     "source-name":      "member",
///     "token":            <opaque bytes> },
///   ...
/// ]
/// ```
///
/// The token bytes are opaque to this crate (FC-0033 §10); we
/// only round-trip them.
fn encode_evidence_bounds(bounds: &EvidenceBounds) -> MetadataValue {
    let items: Vec<MetadataValue> = bounds
        .iter()
        .map(|rev| {
            let mut m: BTreeMap<String, MetadataValue> = BTreeMap::new();
            m.insert(
                "source-namespace".into(),
                MetadataValue::Text(rev.source.namespace.clone()),
            );
            m.insert(
                "source-name".into(),
                MetadataValue::Text(rev.source.name.clone()),
            );
            m.insert("token".into(), MetadataValue::Bytes(rev.token.clone()));
            MetadataValue::Map(m)
        })
        .collect();
    MetadataValue::Array(items)
}

/// Decode an [`EvidenceBounds`] set from the wire shape produced
/// by [`encode_evidence_bounds`]. Returns `None` when the value
/// is not an array, or when any entry is malformed — callers
/// upgrade `None` to `EvidenceBounds::empty` so pre-FC-0033
/// grants keep decoding.
///
/// The decoder does **not** consult a `RevisionComparator`. Two
/// bounds within the same source that dominate each other under
/// some comparator will be preserved verbatim; the compose-time
/// enforcement (§13) is where the comparator lives.
fn decode_evidence_bounds(value: &MetadataValue) -> Option<EvidenceBounds> {
    let arr = match value {
        MetadataValue::Array(a) => a,
        _ => return None,
    };
    // A comparator that never claims to compare succeeds here —
    // we're deserialising previously-composed bounds. If two
    // byte-identical entries snuck in (which the writer would
    // never emit), `EvidenceBounds::insert` collapses them via
    // its byte-identity fast path; anything non-identical
    // survives because Incomparable never drops a bound (§25
    // Invariant 4).
    struct NoopComparator;
    impl RevisionComparator for NoopComparator {
        fn compare(
            &self,
            _: &SourceId,
            _: &[u8],
            _: &[u8],
        ) -> fc_evidence_bound::RevisionOrder {
            fc_evidence_bound::RevisionOrder::Incomparable
        }
    }
    let mut out = EvidenceBounds::empty();
    for entry in arr {
        let map = match entry {
            MetadataValue::Map(m) => m,
            _ => return None,
        };
        let ns = match map.get("source-namespace") {
            Some(MetadataValue::Text(s)) => s.clone(),
            _ => return None,
        };
        let name = match map.get("source-name") {
            Some(MetadataValue::Text(s)) => s.clone(),
            _ => return None,
        };
        let token = match map.get("token") {
            Some(MetadataValue::Bytes(b)) => b.clone(),
            _ => return None,
        };
        out.insert(
            Revision::new(SourceId::new(ns, name), token),
            &NoopComparator,
        );
    }
    Some(out)
}

fn constraint_from_metadata(value: &MetadataValue) -> Option<Constraint> {
    let m = match value {
        MetadataValue::Map(m) => m,
        _ => return None,
    };
    let kind = match m.get("kind") {
        Some(MetadataValue::Text(s)) => s.as_str(),
        _ => return None,
    };
    let key = match m.get("key") {
        Some(MetadataValue::Text(s)) => s.clone(),
        _ => return None,
    };
    let value = m.get("value")?;
    match (kind, value) {
        ("string-value", MetadataValue::Text(s)) => Some(Constraint::StringValue(key, s.clone())),
        ("bytes-value", MetadataValue::Bytes(b)) => Some(Constraint::BytesValue(key, b.clone())),
        ("integer-value", MetadataValue::Int(i)) => {
            Some(Constraint::IntegerValue(key, i64::try_from(*i).ok()?))
        }
        ("boolean-value", MetadataValue::Bool(b)) => Some(Constraint::BooleanValue(key, *b)),
        ("list-string-value", MetadataValue::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                match it {
                    MetadataValue::Text(s) => out.push(s.clone()),
                    _ => return None,
                }
            }
            Some(Constraint::ListStringValue(key, out))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// ScopeHint
// ---------------------------------------------------------------------------

/// The advisory scope hint the caller supplies to [`AttenuationBroker::attenuate`].
///
/// Mirrors `scope-hint` in `wit/broker/attenuation-broker.wit`. The
/// broker registry picks a signing strategy for each hint; every
/// strategy in this crate signs cryptographically, and the hint is
/// recorded in the child cookie's metadata for audit callers to
/// consult.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScopeHint {
    /// The child cookie stays inside one wasm execution graph. A
    /// future revision may support composition-only signing for this
    /// hint; today the broker still cryptographically signs, so the
    /// hint is purely advisory.
    InGraph,
    /// Sibling cell on the same host. Same signing story as
    /// [`Self::InGraph`] today.
    SameHost,
    /// Sibling cell on a different host. Always signed.
    CrossHost,
    /// Cookie will be stored, transported, or used out of band.
    /// Always signed.
    Offline,
}

impl ScopeHint {
    /// Render the scope hint as its WIT wire name.
    pub fn as_wire(self) -> &'static str {
        match self {
            Self::InGraph => "in-graph",
            Self::SameHost => "same-host",
            Self::CrossHost => "cross-host",
            Self::Offline => "offline",
        }
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Errors surfaced by [`AttenuationBroker::attenuate`].
///
/// Every variant corresponds to one class of
/// `attenuation-error` in the WIT interface; the mapping is preserved
/// so the wasmtime binding can lower Rust errors to the WIT variant
/// without a second discriminator.
#[derive(Debug, Error)]
pub enum AttenuationError {
    /// The parent envelope failed to verify (signature, timing,
    /// framing, ...). Includes the underlying [`VerifierError`]'s
    /// display form so an operator can grep logs.
    #[error("parent verify failed: {0}")]
    ParentVerifyFailed(String),

    /// The parent manifest did not carry a well-formed
    /// [`GrantSpec`] in its metadata under [`GRANT_METADATA_KEY`].
    /// Attenuation cannot narrow what it cannot see.
    #[error("parent has no grant surface: {0}")]
    ParentHasNoGrant(&'static str),

    /// The proposed attenuation would grant more than the parent in a
    /// way this crate synthesises from broker-level state — e.g. the
    /// operations set widens, or attenuation touches a key the shared
    /// [`fc_constraints`] narrowing predicate does not model. Carries
    /// a human-readable message assembled by the broker.
    ///
    /// Failures that come out of the shared `fc_constraints` predicate
    /// (a single parent/child constraint pair that widens) surface as
    /// [`AttenuationError::NonMonotoneConstraint`] instead so callers
    /// can pattern-match on the typed [`NarrowingError`] variant.
    #[error("non-monotone attenuation: {0}")]
    NonMonotone(String),

    /// A single parent/child [`Constraint`] pair fails the FC-0011
    /// narrowing predicate. Wraps the typed [`NarrowingError`] from
    /// `fc_constraints` so callers can match on the specific widening
    /// (root escape, integer widening, boolean widening, ...) without
    /// re-parsing a stringified message. The `Display` impl delegates
    /// to the wrapped error, so callers that stringify continue to get
    /// the same operator-legible message as before.
    #[error(transparent)]
    NonMonotoneConstraint(NarrowingError),
    /// FC-0029 §33: the parent grant carries a hash-bound
    /// `capability_binding`, and the requested narrowing would
    /// change the effective operation set past that binding.
    /// Hash-bound capabilities pin to a specific operation hash;
    /// widening or shifting the operation set invalidates the
    /// binding, so the attenuator refuses.
    #[error(
        "hash-bound narrowing refused: parent is bound to operation \
         with hash {parent_hash:?}, child would allow a different \
         operation set"
    )]
    HashBoundNarrowing {
        /// The parent's bound operation hash. Kept for structured
        /// error inspection.
        parent_hash: fc_authz_request::OperationHash,
    },

    /// The parent has already expired at [`Verifier`]'s configured
    /// `now`.
    #[error("parent expired at {expires} (now {now})")]
    Expired {
        /// The parent grant's declared `expires_at`.
        expires: i64,
        /// The verifier's `now`.
        now: i64,
    },

    /// The signer refused to sign the child manifest.
    #[error("sign failed: {0}")]
    SignFailed(String),

    /// The requested scope is not serviceable by this broker
    /// configuration. Present as a placeholder so the WIT
    /// `strategy-unavailable(scope-hint)` case has a landing type; this
    /// crate never emits it because every strategy signs.
    #[error("wrong scope: {0}")]
    WrongScope(&'static str),

    /// Opaque internal error (encoding failure, manifest schema
    /// violation while assembling the child, ...). The string is
    /// advisory only — do not condition policy on it.
    #[error("broker internal: {0}")]
    BrokerInternal(String),
}

impl From<VerifierError> for AttenuationError {
    fn from(e: VerifierError) -> Self {
        AttenuationError::ParentVerifyFailed(e.to_string())
    }
}

impl From<IssuerError> for AttenuationError {
    fn from(e: IssuerError) -> Self {
        match e {
            IssuerError::Signer(SignerError::Backend(msg)) => AttenuationError::SignFailed(msg),
            other => AttenuationError::BrokerInternal(other.to_string()),
        }
    }
}

impl From<ManifestError> for AttenuationError {
    fn from(e: ManifestError) -> Self {
        AttenuationError::BrokerInternal(e.to_string())
    }
}

impl From<fc_artifact::ArtifactError> for AttenuationError {
    fn from(e: fc_artifact::ArtifactError) -> Self {
        AttenuationError::BrokerInternal(e.to_string())
    }
}

impl From<fc_signature::SignatureError> for AttenuationError {
    fn from(e: fc_signature::SignatureError) -> Self {
        AttenuationError::BrokerInternal(e.to_string())
    }
}

impl From<NarrowingError> for AttenuationError {
    fn from(e: NarrowingError) -> Self {
        // Every FC-0011 narrowing rejection is a monotone-attenuation
        // failure at this level; keep the typed `NarrowingError` on the
        // variant so operators (and downstream matchers) can inspect the
        // per-kind detail — root escape, integer widening, byte diff,
        // etc. — without re-parsing a stringified message. The variant's
        // `Display` delegates to `NarrowingError`, so backwards-
        // compatible stringifying callers still see the same message.
        AttenuationError::NonMonotoneConstraint(e)
    }
}

// ---------------------------------------------------------------------------
// AttenuationBroker
// ---------------------------------------------------------------------------

/// A broker that mints attenuated child cookies from a parent.
///
/// See the crate-level docs for the shape of the pipeline. Every
/// [`AttenuationBroker`] carries a preconfigured [`Verifier`] for the
/// parent (so the caller controls trust policy, clock, and skew) and a
/// [`Signer`] for the child (so the caller controls key material).
///
/// The broker is `Send + Sync` when its `Signer` is `Send + Sync`,
/// which is the case for every software-backed signer in
/// `fc-signer-software`.
pub struct AttenuationBroker {
    verifier: Verifier,
    signer: Box<dyn Signer + Send + Sync>,
    child_issuer: Principal,
    now: i64,
}

impl std::fmt::Debug for AttenuationBroker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttenuationBroker")
            .field("verifier", &self.verifier)
            .field("signer", &"<dyn Signer>")
            .field("child_issuer", &self.child_issuer)
            .field("now", &self.now)
            .finish()
    }
}

impl AttenuationBroker {
    /// Construct a new broker.
    ///
    /// * `verifier` — the parent-verification policy. Its `now` is
    ///   reused as the broker's wall clock for expiry checks and for
    ///   stamping `issued` on the child manifest.
    /// * `signer` — the [`Signer`] the child cookie is signed with.
    /// * `child_issuer` — the [`Principal`] written into the child
    ///   manifest's `issuer` field. Distinct from the signer principal
    ///   for the same reasons FC-0003 § Signers vs issuers spells out.
    /// * `now` — the wall-clock time used both to stamp the child's
    ///   `issued` and to compare against the parent's expiry. Must
    ///   equal the `now` the verifier was built with — passed
    ///   separately here because [`Verifier`] does not expose its
    ///   configured clock.
    pub fn new(
        verifier: Verifier,
        signer: Box<dyn Signer + Send + Sync>,
        child_issuer: Principal,
        now: i64,
    ) -> Self {
        Self {
            verifier,
            signer,
            child_issuer,
            now,
        }
    }

    /// Attenuate `parent_envelope` under `additional_constraints` and
    /// return the raw bytes of a signed child cookie.
    ///
    /// See the crate-level docs for the full pipeline; the short
    /// version:
    ///
    /// 1. Parse envelope framing and verify the parent under the
    ///    injected [`Verifier`].
    /// 2. Extract the parent's [`GrantSpec`] from
    ///    `manifest.metadata[fc.attenuation.grant]`.
    /// 3. Compute the child grant by narrowing the parent grant under
    ///    every entry in `additional_constraints` — an entry with key
    ///    [`OPERATIONS_KEY`] and kind `ListStringValue` narrows the
    ///    operations set; every other entry narrows a same-key parent
    ///    constraint under [`fc_constraints::constraint_narrows`], or is
    ///    appended when the parent has no such key.
    /// 4. Enforce every FC-0011 monotone-attenuation invariant. Any
    ///    violation is [`AttenuationError::NonMonotone`].
    /// 5. Build the child manifest — same components as the parent
    ///    (empty component set today; this is a metadata-only
    ///    attenuation), narrowed grant in metadata, delegation record
    ///    referencing the parent's cookie id, and `expires =
    ///    min(parent, requested)`.
    /// 6. Sign the child manifest with the injected [`Signer`] and
    ///    return its `.fc` envelope bytes.
    pub fn attenuate(
        &self,
        parent_envelope: &[u8],
        additional_constraints: &[Constraint],
        scope_hint: ScopeHint,
    ) -> Result<Vec<u8>, AttenuationError> {
        // Delegate to the bounds-aware entry point with an empty
        // additional set. `EvidenceBounds::compose` is defined so
        // that composing with an empty right-hand side is
        // identity — the parent's bounds pass through untouched —
        // and no `RevisionComparator` is ever consulted along
        // that path. `NoopComparator` therefore serves fine as
        // the stand-in.
        struct NoopComparator;
        impl RevisionComparator for NoopComparator {
            fn compare(
                &self,
                _: &SourceId,
                _: &[u8],
                _: &[u8],
            ) -> fc_evidence_bound::RevisionOrder {
                fc_evidence_bound::RevisionOrder::Incomparable
            }
        }
        self.attenuate_with_bounds(
            parent_envelope,
            additional_constraints,
            &EvidenceBounds::empty(),
            &NoopComparator,
            scope_hint,
        )
    }

    /// Attenuate `parent_envelope` and simultaneously strengthen
    /// its FC-0033 evidence bounds with `additional_bounds`.
    ///
    /// Composition rules (FC-0033 §13, §25 Invariant 3):
    ///
    /// - The child inherits the parent's bounds set verbatim.
    /// - Each entry of `additional_bounds` is joined into the
    ///   inherited set under
    ///   [`fc_evidence_bound::EvidenceBounds::compose`], which
    ///   uses `comparator` to decide domination:
    ///     * a strictly stronger new bound REPLACES the inherited
    ///       one (strengthens);
    ///     * a strictly weaker new bound is DROPPED (never
    ///       weakens);
    ///     * an incomparable new bound COEXISTS alongside the
    ///       inherited one (§25 Invariant 4 — fail-closed under
    ///       ambiguity).
    ///
    /// The composed set is what the child cookie carries. Because
    /// `compose` is the join in the bound lattice, the resulting
    /// child bounds ALWAYS dominate the parent's — attenuation
    /// through this method is monotonic by construction.
    ///
    /// Passing an empty `additional_bounds` slice is equivalent to
    /// [`Self::attenuate`] and is guaranteed not to consult
    /// `comparator`.
    pub fn attenuate_with_bounds(
        &self,
        parent_envelope: &[u8],
        additional_constraints: &[Constraint],
        additional_bounds: &EvidenceBounds,
        comparator: &dyn RevisionComparator,
        scope_hint: ScopeHint,
    ) -> Result<Vec<u8>, AttenuationError> {
        // 1. Parse + verify parent.
        let verification = self.verifier.verify(parent_envelope)?;
        let parent_manifest = &verification.manifest;

        // 2. Extract parent grant spec.
        let parent_grant =
            GrantSpec::from_manifest(parent_manifest).ok_or(AttenuationError::ParentHasNoGrant(
                "parent manifest has no fc.attenuation.grant metadata",
            ))?;

        // 2b. Timing: the grant's own expiry might already be past.
        if let Some(expires) = parent_grant.expires_at {
            if self.now >= expires {
                return Err(AttenuationError::Expired {
                    expires,
                    now: self.now,
                });
            }
        }

        // 3. Compute the child grant — inherits parent bounds.
        let mut child_grant = narrow_grant(&parent_grant, additional_constraints)?;

        // 3b. FC-0033 §13 + §25 Invariant 3 — compose evidence
        //     bounds. `compose` is the monotonic join; the result
        //     dominates both the parent's inherited set and the
        //     caller's requested additions, and no code path here
        //     can weaken an inherited bound.
        if !additional_bounds.is_empty() {
            child_grant.evidence_bounds =
                EvidenceBounds::compose(&child_grant.evidence_bounds, additional_bounds, comparator);
        }

        // 4. Interface + operations subset check happens inside
        //    `narrow_grant`; nothing left to re-verify here.

        // 5. Build the child manifest.
        let cookie_id_of_parent = verification.cookie_id;
        let delegation = DelegationRecord {
            parent: cookie_id_of_parent,
            via: Vec::new(),
            // Depth = parent's declared depth + 1 (or 1 for a root
            // parent). Mirrors `fc_issuer::delegation_record_from_parent`
            // — but that helper re-parses the envelope; we already have
            // the parsed manifest.
            depth: Some(
                parent_manifest
                    .delegation
                    .as_ref()
                    .and_then(|d| d.depth)
                    .unwrap_or(0)
                    + 1,
            ),
        };

        let mut metadata: BTreeMap<String, MetadataValue> = BTreeMap::new();
        metadata.insert(GRANT_METADATA_KEY.into(), child_grant.to_metadata());
        metadata.insert(
            SCOPE_HINT_METADATA_KEY.into(),
            MetadataValue::Text(scope_hint.as_wire().into()),
        );

        let child_manifest = Manifest {
            version: MANIFEST_VERSION,
            issuer: self.child_issuer.clone(),
            issued: self.now,
            not_before: None,
            expires: child_grant.expires_at,
            nonce: None,
            components: Vec::new(),
            graph: None,
            delegation: Some(delegation),
            metadata,
            delegation_constraints: std::collections::BTreeMap::new(),
            // FC-0025 — broker attenuation flow does not yet emit
            // static_grants; child cookies produced here take the
            // dynamic-authorize path.
            static_grants: None,
            security_model_id: None,
        };

        // 6. Sign with issue_delegate, which enforces the
        //    delegation.parent == parent-cookie-id invariant for us.
        let bytes = fc_issuer::issue_delegate(
            parent_envelope,
            &child_manifest,
            &BTreeMap::new(),
            self.signer.as_ref(),
        )?;

        // Round-trip the envelope through fc_artifact to confirm we
        // produced canonical bytes. This is a defensive invariant —
        // `fc_issuer::issue_delegate` writes canonical CBOR by
        // construction, but re-parsing here catches any future
        // schema drift in fc-manifest that would silently produce
        // non-canonical bytes.
        let env = Envelope::parse(&bytes)?;
        let _ = SignatureTable::parse(&env.cose_sign_bytes)?;

        Ok(bytes)
    }
}

// ---------------------------------------------------------------------------
// Broker trait impl (fc-broker-registry)
// ---------------------------------------------------------------------------

/// Implement [`Broker`] so an [`AttenuationBroker`] can be registered in
/// a [`fc_broker_registry::BrokerRegistry`] against the FortuneCookie
/// `fortunecookie:broker/attenuation-broker@0.1.0` interface declared in
/// `wit/broker/attenuation-broker.wit`.
///
/// The trait is a marker for registry lookup — the concrete
/// [`AttenuationBroker::attenuate`] entry point still lives on the
/// inherent impl above.
impl Broker for AttenuationBroker {
    fn interface_id(&self) -> &InterfaceId {
        &ATTENUATION_BROKER_INTERFACE_ID
    }
}

// ---------------------------------------------------------------------------
// Narrowing helpers
// ---------------------------------------------------------------------------

/// Given a parent [`GrantSpec`] and the caller's additional
/// constraints, produce the child grant or an
/// [`AttenuationError::NonMonotone`] describing the violation.
///
/// This is the FC-0011 narrowing predicate applied at the grant-set
/// level:
///
/// * a `ListStringValue` under key [`OPERATIONS_KEY`] narrows the
///   operations set (child ⊆ parent);
/// * every other additional constraint either narrows the parent's
///   same-key constraint under [`fc_constraints::constraint_narrows`],
///   or is appended when the parent has no such key (adding a new
///   constraint is always a narrowing).
///
/// The child grant inherits interface, resource, and `expires_at` from
/// the parent unless narrowed here. In this first-draft implementation
/// `additional_constraints` cannot change the interface or resource —
/// those are structural in FC-0011 and pass through unchanged.
fn narrow_grant(
    parent: &GrantSpec,
    additional_constraints: &[Constraint],
) -> Result<GrantSpec, AttenuationError> {
    // FC-0029 §33: hash-bound-narrowing check. When the parent grant
    // originated from a hash-bound issuance, its capability is
    // pinned to a specific operation hash. Any attenuation that
    // would shift the operation set — including an ops-override to
    // a subset that no longer includes the bound operation, or a
    // constraint change that would exclude the bound argument set
    // — is refused. In the strictest reading of §33 we refuse ANY
    // narrowing when a binding is present, because the binding is
    // an OPERATION-level commitment: the delegated child would
    // present a different effective operation to the broker.
    if let Some(binding) = &parent.capability_binding {
        // The rejection is unconditional on the presence of an
        // additional constraint set. A hash-bound capability is
        // meant to be used AS-IS at its bound operation; delegating
        // through attenuation would misrepresent the binding to
        // any downstream broker. Callers should re-issue instead of
        // attenuate for hash-bound capabilities.
        if !additional_constraints.is_empty() {
            return Err(AttenuationError::HashBoundNarrowing {
                parent_hash: binding.operation_hash.clone(),
            });
        }
    }

    // Separate the operations-override from the other constraints.
    let mut child_operations = parent.operations.clone();
    let mut child_constraints = parent.constraints.clone();

    for c in additional_constraints {
        if let (OPERATIONS_KEY, Constraint::ListStringValue(_, requested_ops)) = (c.key(), c) {
            // Operations subset check. Operations aren't a
            // `Constraint`, but they use the same set-inclusion
            // predicate as `list-string-value`, so we route through the
            // shared helper.
            if !list_string_value_subset(&parent.operations, requested_ops) {
                let extra: Vec<&String> = requested_ops
                    .iter()
                    .filter(|op| !parent.operations.contains(op))
                    .collect();
                return Err(AttenuationError::NonMonotone(format!(
                    "operations widen: parent has {:?}, child adds {:?}",
                    parent.operations, extra,
                )));
            }
            child_operations = requested_ops.clone();
            continue;
        }

        // Non-operations key — narrow the same-key parent constraint,
        // or append when parent has no such key.
        match find_by_key_mut(&mut child_constraints, c.key()) {
            Some(existing) => {
                constraint_narrows(existing, c).map_err(AttenuationError::from)?;
                *existing = c.clone();
            }
            None => {
                // Adding a constraint absent from the parent is always
                // a narrowing.
                child_constraints.push(c.clone());
            }
        }
    }

    Ok(GrantSpec {
        interface: parent.interface.clone(),
        resource: parent.resource.clone(),
        operations: child_operations,
        constraints: child_constraints,
        expires_at: parent.expires_at,
        // Preserve the parent's hash-bound binding. If the parent
        // was hash-bound to a specific operation, the child inherits
        // that same binding. The narrowing-rejection check above
        // guards against any change that would push the child past
        // the bound operation.
        capability_binding: parent.capability_binding.clone(),
        // FC-0033 §25 Invariant 3: attenuation is monotonic. A
        // child that does not supply additional evidence bounds
        // inherits the parent's set verbatim — never fewer, never
        // weaker. `AttenuationBroker::attenuate_with_bounds`
        // routes additional bounds through
        // [`fc_evidence_bound::EvidenceBounds::compose`], which
        // is the join operation and cannot weaken by construction.
        evidence_bounds: parent.evidence_bounds.clone(),
    })
}

fn find_by_key_mut<'a>(cs: &'a mut [Constraint], key: &str) -> Option<&'a mut Constraint> {
    cs.iter_mut().find(|c| c.key() == key)
}

/// Return `true` iff `child` is a subset of `parent` (order-agnostic).
///
/// FC-0011 § Operations: operations are a *set*, not a list — the wire
/// order carries no meaning, so subset check is the right predicate.
/// This is a thin wrapper around
/// [`fc_constraints::list_string_value_subset`] kept for source
/// compatibility with callers that already know operations aren't a
/// `Constraint`.
pub fn operations_subset_of(child: &[String], parent: &[String]) -> bool {
    list_string_value_subset(parent, child)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;

    use fc_broker::COOKIE_ID_LEN;
    use fc_manifest::ComponentRole;
    use fc_signer_software::Ed25519Signer;
    use fc_testing::ManifestBuilder;
    use fc_verify::{MemoryParentSource, Verifier};

    // ── Fixture helpers ────────────────────────────────────────────────

    fn iface_fs() -> InterfaceId {
        InterfaceId::new("wasi", "filesystem", "types", "0.2.6")
    }

    const PARENT_SIGNER_SEED: [u8; 32] = [0xAA; 32];
    const CHILD_SIGNER_SEED: [u8; 32] = [0xBB; 32];
    const NOW: i64 = 1_800_000_000;
    const YEAR_2100: i64 = 4_102_444_800;

    fn parent_grant() -> GrantSpec {
        GrantSpec {
            interface: iface_fs(),
            resource: Some("descriptor".into()),
            operations: vec!["read".into(), "stat".into(), "list".into()],
            constraints: vec![
                Constraint::StringValue(ROOT_KEY.into(), "/allowed".into()),
                Constraint::IntegerValue("max-open-descriptors".into(), 4),
                Constraint::BooleanValue("follow-symlinks".into(), false),
            ],
            expires_at: Some(YEAR_2100),
            capability_binding: None,
            evidence_bounds: EvidenceBounds::empty(),
        }
    }

    fn make_parent(
        parent_signer: &Ed25519Signer,
        parent_grant: &GrantSpec,
        issuer: Principal,
    ) -> Vec<u8> {
        let manifest = ManifestBuilder::new(issuer)
            .issued(0)
            .expires(YEAR_2100)
            .embed(
                "scope",
                ComponentRole::Verify,
                b"parent-scope-marker".to_vec(),
            )
            .verify_order(vec!["scope".into()])
            .metadata(GRANT_METADATA_KEY, parent_grant.to_metadata())
            .build();
        let mut bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
        bag.insert(
            fc_artifact::component_id(b"parent-scope-marker"),
            b"parent-scope-marker".to_vec(),
        );
        fc_issuer::issue(&manifest, &bag, parent_signer).expect("parent issue")
    }

    fn make_broker(
        parent_signer: &Ed25519Signer,
        parent_signer_principal: Principal,
        child_signer_principal: Principal,
        parent_envelope: Vec<u8>,
    ) -> AttenuationBroker {
        let child_signer =
            Ed25519Signer::from_seed(CHILD_SIGNER_SEED, child_signer_principal.clone());
        let mut source = MemoryParentSource::new();
        source.insert(parent_envelope);
        let verifier = Verifier::builder()
            .trusted_signer_key(parent_signer_principal, parent_signer.public_key())
            .parent_source(Arc::new(source))
            .now(NOW)
            .build()
            .expect("verifier build");
        AttenuationBroker::new(
            verifier,
            Box::new(child_signer),
            child_signer_principal,
            NOW,
        )
    }

    fn attenuate_and_recover_child_grant(
        broker: &AttenuationBroker,
        parent_envelope: &[u8],
        additional_constraints: &[Constraint],
    ) -> Result<(Vec<u8>, GrantSpec, [u8; COOKIE_ID_LEN]), AttenuationError> {
        let bytes =
            broker.attenuate(parent_envelope, additional_constraints, ScopeHint::SameHost)?;
        let env = Envelope::parse(&bytes).expect("child envelope parses");
        let table = SignatureTable::parse(&env.cose_sign_bytes).expect("child COSE parses");
        let manifest = Manifest::parse_canonical(&table.payload).expect("child manifest");
        let grant = GrantSpec::from_manifest(&manifest).expect("child grant");
        let delegation = manifest.delegation.expect("delegation record");
        Ok((bytes, grant, delegation.parent))
    }

    // ── Basic grant-spec encode/decode round-trip ─────────────────────

    #[test]
    fn grant_spec_metadata_roundtrip() {
        let g = parent_grant();
        let value = g.to_metadata();
        let back = GrantSpec::from_metadata(&value).expect("decode");
        assert_eq!(g, back);
    }

    // ── Narrowing predicates (no crypto) ──────────────────────────────

    #[test]
    fn ops_subset_check() {
        let parent: Vec<String> = vec!["read".into(), "stat".into(), "list".into()];
        assert!(operations_subset_of(&["read".into()], &parent));
        assert!(operations_subset_of(
            &["stat".into(), "read".into()],
            &parent
        ));
        assert!(!operations_subset_of(&["write".into()], &parent));
        assert!(!operations_subset_of(
            &["read".into(), "write".into()],
            &parent,
        ));
    }

    #[test]
    fn subpath_check_via_shared_predicate() {
        // The subpath check now lives in `fc-constraints`; re-run the
        // legacy assertions through the shared predicate to prove the
        // attenuation crate sees the exact same behaviour.
        assert!(fc_constraints::root_path_is_subpath("/a", "/a/b"));
        assert!(fc_constraints::root_path_is_subpath("/a/", "/a/b"));
        assert!(fc_constraints::root_path_is_subpath("/a", "/a"));
        assert!(!fc_constraints::root_path_is_subpath("/a/b", "/a"));
        assert!(!fc_constraints::root_path_is_subpath("/a", "/other"));
        // Prefix that is not a subpath boundary.
        assert!(!fc_constraints::root_path_is_subpath("/a", "/ab"));
    }

    #[test]
    fn constraint_narrowing_dispatches_through_shared_crate() {
        // String root — subpath narrows.
        let parent = Constraint::StringValue(ROOT_KEY.into(), "/allowed".into());
        let child = Constraint::StringValue(ROOT_KEY.into(), "/allowed/sub".into());
        assert!(fc_constraints::constraint_narrows(&parent, &child).is_ok());
        let widen = Constraint::StringValue(ROOT_KEY.into(), "/other".into());
        assert!(matches!(
            fc_constraints::constraint_narrows(&parent, &widen),
            Err(fc_constraints::NarrowingError::RootEscape { .. })
        ));

        // Integer — max cap.
        let p = Constraint::IntegerValue("max-open-descriptors".into(), 4);
        let c = Constraint::IntegerValue("max-open-descriptors".into(), 2);
        assert!(fc_constraints::constraint_narrows(&p, &c).is_ok());
        let w = Constraint::IntegerValue("max-open-descriptors".into(), 5);
        assert!(matches!(
            fc_constraints::constraint_narrows(&p, &w),
            Err(fc_constraints::NarrowingError::IntegerWidens { .. })
        ));

        // Boolean — parent=false is the tightest bound.
        let p = Constraint::BooleanValue("follow-symlinks".into(), false);
        let c = Constraint::BooleanValue("follow-symlinks".into(), false);
        assert!(fc_constraints::constraint_narrows(&p, &c).is_ok());
        let w = Constraint::BooleanValue("follow-symlinks".into(), true);
        assert!(matches!(
            fc_constraints::constraint_narrows(&p, &w),
            Err(fc_constraints::NarrowingError::BooleanWidens { .. })
        ));

        // List-string subset.
        let p = Constraint::ListStringValue(
            "hosts".into(),
            vec!["a.example.com".into(), "b.example.com".into()],
        );
        let c = Constraint::ListStringValue("hosts".into(), vec!["a.example.com".into()]);
        assert!(fc_constraints::constraint_narrows(&p, &c).is_ok());
        let w = Constraint::ListStringValue("hosts".into(), vec!["c.example.com".into()]);
        assert!(matches!(
            fc_constraints::constraint_narrows(&p, &w),
            Err(fc_constraints::NarrowingError::ListStringWidens { .. })
        ));

        // Bytes — must be exact.
        let p = Constraint::BytesValue("token".into(), vec![1, 2, 3]);
        let c = Constraint::BytesValue("token".into(), vec![1, 2, 3]);
        assert!(fc_constraints::constraint_narrows(&p, &c).is_ok());
        let w = Constraint::BytesValue("token".into(), vec![9]);
        assert!(matches!(
            fc_constraints::constraint_narrows(&p, &w),
            Err(fc_constraints::NarrowingError::BytesDiffer { .. })
        ));

        // Kind mismatch is always a widening.
        let p = Constraint::StringValue(ROOT_KEY.into(), "/allowed".into());
        let c = Constraint::BooleanValue(ROOT_KEY.into(), true);
        assert!(matches!(
            fc_constraints::constraint_narrows(&p, &c),
            Err(fc_constraints::NarrowingError::TagMismatch { .. })
        ));
    }

    // ── End-to-end: narrow, sign, and recover the child grant ─────────

    #[test]
    fn attenuate_narrows_operations_and_root() {
        let parent_signer_principal = Principal::did_web("parent.signer.example.com");
        let child_signer_principal = Principal::did_web("child.signer.example.com");
        let parent_signer =
            Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
        let parent_env = make_parent(
            &parent_signer,
            &parent_grant(),
            Principal::did_web("parent.issuer.example.com"),
        );
        let broker = make_broker(
            &parent_signer,
            parent_signer_principal,
            child_signer_principal,
            parent_env.clone(),
        );

        let requested = vec![
            Constraint::StringValue(ROOT_KEY.into(), "/allowed/sub".into()),
            Constraint::ListStringValue(OPERATIONS_KEY.into(), vec!["read".into()]),
        ];
        let (bytes, child, parent_id) =
            attenuate_and_recover_child_grant(&broker, &parent_env, &requested)
                .expect("attenuate ok");
        assert!(!bytes.is_empty());
        assert_eq!(child.operations, vec!["read".to_string()]);
        // Root was narrowed.
        let root = child
            .constraints
            .iter()
            .find(|c| c.key() == ROOT_KEY)
            .unwrap();
        match root {
            Constraint::StringValue(_, v) => assert_eq!(v, "/allowed/sub"),
            other => panic!("expected string root, got {other:?}"),
        }
        // Parent id round-trips.
        let parent_manifest_env = Envelope::parse(&parent_env).unwrap();
        let parent_table = SignatureTable::parse(&parent_manifest_env.cose_sign_bytes).unwrap();
        let parent_manifest = Manifest::parse_canonical(&parent_table.payload).unwrap();
        assert_eq!(parent_id, parent_manifest.cookie_id());
    }

    #[test]
    fn attenuate_rejects_widening_operations() {
        let parent_signer_principal = Principal::did_web("parent.signer.example.com");
        let child_signer_principal = Principal::did_web("child.signer.example.com");
        let parent_signer =
            Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
        let parent_env = make_parent(
            &parent_signer,
            &parent_grant(),
            Principal::did_web("parent.issuer.example.com"),
        );
        let broker = make_broker(
            &parent_signer,
            parent_signer_principal,
            child_signer_principal,
            parent_env.clone(),
        );

        let requested = vec![Constraint::ListStringValue(
            OPERATIONS_KEY.into(),
            vec!["read".into(), "write".into()],
        )];
        let err = broker
            .attenuate(&parent_env, &requested, ScopeHint::SameHost)
            .expect_err("widening must be rejected");
        assert!(
            matches!(err, AttenuationError::NonMonotone(_)),
            "expected NonMonotone, got {err:?}",
        );
    }

    #[test]
    fn attenuate_rejects_widening_root() {
        let parent_signer_principal = Principal::did_web("parent.signer.example.com");
        let child_signer_principal = Principal::did_web("child.signer.example.com");
        let parent_signer =
            Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
        let parent_env = make_parent(
            &parent_signer,
            &parent_grant(),
            Principal::did_web("parent.issuer.example.com"),
        );
        let broker = make_broker(
            &parent_signer,
            parent_signer_principal,
            child_signer_principal,
            parent_env.clone(),
        );

        let requested = vec![Constraint::StringValue(ROOT_KEY.into(), "/other".into())];
        let err = broker
            .attenuate(&parent_env, &requested, ScopeHint::SameHost)
            .expect_err("widening root must be rejected");
        // Root escape flows through `constraint_narrows`, which returns
        // `NarrowingError::RootEscape`; the `From` impl now routes that
        // into the structured `NonMonotoneConstraint` variant so the
        // typed narrowing detail is preserved for callers.
        match err {
            AttenuationError::NonMonotoneConstraint(
                fc_constraints::NarrowingError::RootEscape { parent, child },
            ) => {
                assert_eq!(parent, "/allowed");
                assert_eq!(child, "/other");
            }
            other => panic!("expected NonMonotoneConstraint(RootEscape), got {other:?}"),
        }
    }

    #[test]
    fn from_narrowing_error_routes_into_non_monotone_constraint() {
        // Round-trip guard: the `From<NarrowingError>` impl must wrap
        // the typed error rather than lossy-stringify it. This locks the
        // structured-variant contract described in the type-level docs.
        let src = NarrowingError::IntegerWidens {
            key: "max-open-descriptors".into(),
            parent: 4,
            child: 5,
        };
        let err: AttenuationError = src.clone().into();
        match err {
            AttenuationError::NonMonotoneConstraint(inner) => assert_eq!(inner, src),
            other => panic!("expected NonMonotoneConstraint, got {other:?}"),
        }
    }

    #[test]
    fn non_monotone_constraint_display_delegates_to_narrowing_error() {
        // `Display` on `NonMonotoneConstraint` must be exactly the
        // wrapped `NarrowingError`'s `Display` — no wrapper text — so
        // pre-split callers that stringified the error keep the same
        // operator message.
        let inner = NarrowingError::RootEscape {
            parent: "/allowed".into(),
            child: "/other".into(),
        };
        let err = AttenuationError::NonMonotoneConstraint(inner.clone());
        assert_eq!(err.to_string(), inner.to_string());
    }

    #[test]
    fn attenuate_rejects_parent_verify_failure() {
        // Corrupt the parent envelope: flipping a bit in the signature
        // bytes yields NoVerifiedSignature under the keyed-trust
        // pipeline.
        let parent_signer_principal = Principal::did_web("parent.signer.example.com");
        let child_signer_principal = Principal::did_web("child.signer.example.com");
        let parent_signer =
            Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
        let parent_env = make_parent(
            &parent_signer,
            &parent_grant(),
            Principal::did_web("parent.issuer.example.com"),
        );
        let mut corrupted = parent_env.clone();
        // Flip the final byte — that lives in the COSE signature blob
        // and will not verify.
        let last = corrupted.len() - 1;
        corrupted[last] ^= 0x01;
        let broker = make_broker(
            &parent_signer,
            parent_signer_principal,
            child_signer_principal,
            parent_env,
        );
        let err = broker
            .attenuate(&corrupted, &[], ScopeHint::SameHost)
            .expect_err("bad parent must fail verify");
        assert!(
            matches!(
                err,
                AttenuationError::ParentVerifyFailed(_) | AttenuationError::BrokerInternal(_)
            ),
            "expected ParentVerifyFailed/BrokerInternal, got {err:?}",
        );
    }

    #[test]
    fn attenuate_rejects_parent_without_grant() {
        // Same setup as the happy path, but the parent manifest has no
        // fc.attenuation.grant metadata — attenuation cannot narrow
        // what it cannot see.
        let parent_signer_principal = Principal::did_web("parent.signer.example.com");
        let child_signer_principal = Principal::did_web("child.signer.example.com");
        let parent_signer =
            Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
        let parent_manifest = ManifestBuilder::new(Principal::did_web("parent.issuer.example.com"))
            .issued(0)
            .expires(YEAR_2100)
            .embed("scope", ComponentRole::Verify, b"no-grant".to_vec())
            .verify_order(vec!["scope".into()])
            .build();
        let mut bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
        bag.insert(fc_artifact::component_id(b"no-grant"), b"no-grant".to_vec());
        let parent_env = fc_issuer::issue(&parent_manifest, &bag, &parent_signer).expect("issue");
        let broker = make_broker(
            &parent_signer,
            parent_signer_principal,
            child_signer_principal,
            parent_env.clone(),
        );
        let err = broker
            .attenuate(&parent_env, &[], ScopeHint::SameHost)
            .expect_err("no grant must fail");
        assert!(
            matches!(err, AttenuationError::ParentHasNoGrant(_)),
            "expected ParentHasNoGrant, got {err:?}",
        );
    }

    #[test]
    fn attenuated_child_is_verifiable() {
        // The child cookie must round-trip through fc_verify when the
        // parent is registered in a MemoryParentSource and both signer
        // keys are configured on the verifier. This confirms the child
        // envelope is well-formed end-to-end.
        let parent_signer_principal = Principal::did_web("parent.signer.example.com");
        let child_signer_principal = Principal::did_web("child.signer.example.com");
        let parent_signer =
            Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
        let child_signer =
            Ed25519Signer::from_seed(CHILD_SIGNER_SEED, child_signer_principal.clone());
        let parent_env = make_parent(
            &parent_signer,
            &parent_grant(),
            Principal::did_web("parent.issuer.example.com"),
        );

        let mut source = MemoryParentSource::new();
        source.insert(parent_env.clone());
        let verifier = Verifier::builder()
            .trusted_signer_key(parent_signer_principal.clone(), parent_signer.public_key())
            .parent_source(Arc::new(source))
            .now(NOW)
            .build()
            .expect("verifier");

        let broker = AttenuationBroker::new(
            verifier,
            Box::new(Ed25519Signer::from_seed(
                CHILD_SIGNER_SEED,
                child_signer_principal.clone(),
            )),
            child_signer_principal.clone(),
            NOW,
        );

        let requested = vec![Constraint::ListStringValue(
            OPERATIONS_KEY.into(),
            vec!["read".into()],
        )];
        let child_bytes = broker
            .attenuate(&parent_env, &requested, ScopeHint::Offline)
            .expect("attenuate");

        // Now verify the child under a fresh verifier that trusts both
        // signers.
        let mut source2 = MemoryParentSource::new();
        source2.insert(parent_env);
        let verifier2 = Verifier::builder()
            .trusted_signer_key(parent_signer_principal, parent_signer.public_key())
            .trusted_signer_key(child_signer_principal, child_signer.public_key())
            .parent_source(Arc::new(source2))
            .now(NOW)
            .build()
            .expect("verifier2");
        let verification = verifier2
            .verify(&child_bytes)
            .expect("child must verify end-to-end");
        assert_eq!(verification.delegation_depth, 1);
        // The scope hint we passed in is recorded on the child.
        let scope = verification
            .manifest
            .metadata
            .get(SCOPE_HINT_METADATA_KEY)
            .expect("scope hint in metadata");
        match scope {
            MetadataValue::Text(s) => assert_eq!(s, "offline"),
            other => panic!("expected text, got {other:?}"),
        }
    }

    // ── Broker trait impl ─────────────────────────────────────────────

    #[test]
    fn broker_interface_id_matches_attenuation_interface_constant() {
        // Assemble a real AttenuationBroker (the same fixture used above)
        // and confirm the Broker::interface_id it exposes round-trips
        // through `canonical()` back to ATTENUATION_BROKER_INTERFACE —
        // the canonical string keying used by
        // `fc_broker_registry::BrokerRegistry`.
        let parent_signer_principal = Principal::did_web("parent.signer.example.com");
        let child_signer_principal = Principal::did_web("child.signer.example.com");
        let parent_signer =
            Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
        let parent_env = make_parent(
            &parent_signer,
            &parent_grant(),
            Principal::did_web("parent.issuer.example.com"),
        );
        let broker = make_broker(
            &parent_signer,
            parent_signer_principal,
            child_signer_principal,
            parent_env,
        );
        let iface: &InterfaceId = <AttenuationBroker as Broker>::interface_id(&broker);
        assert_eq!(iface.canonical(), ATTENUATION_BROKER_INTERFACE);
        assert_eq!(
            iface,
            &InterfaceId::new("fortunecookie", "broker", "attenuation-broker", "0.1.0"),
        );
    }

    // FC-0029 §33 hash-bound-narrowing rejection.
    #[test]
    fn narrow_grant_refuses_when_parent_is_hash_bound() {
        use fc_authz_request::{OperationHash, RequestBinding, RequestId};

        let mut parent = parent_grant();
        parent.capability_binding = Some(RequestBinding {
            request_id: RequestId("R-42".into()),
            operation_hash: OperationHash(vec![0xAB; 32]),
            policy_version: 7,
        });
        let additional = vec![Constraint::IntegerValue(
            "max-open-descriptors".into(),
            2,
        )];
        let err = narrow_grant(&parent, &additional)
            .expect_err("hash-bound parent refuses narrowing");
        match err {
            AttenuationError::HashBoundNarrowing { parent_hash } => {
                assert_eq!(parent_hash, OperationHash(vec![0xAB; 32]));
            }
            other => panic!("expected HashBoundNarrowing, got {other:?}"),
        }
    }

    // Empty additional-constraint set is a no-op; hash-bound
    // parents can still round-trip identity narrowing.
    #[test]
    fn narrow_grant_identity_ok_even_when_hash_bound() {
        use fc_authz_request::{OperationHash, RequestBinding, RequestId};

        let mut parent = parent_grant();
        parent.capability_binding = Some(RequestBinding {
            request_id: RequestId("R-42".into()),
            operation_hash: OperationHash(vec![0xAB; 32]),
            policy_version: 7,
        });
        let child = narrow_grant(&parent, &[]).expect("identity narrowing ok");
        assert_eq!(child.capability_binding, parent.capability_binding);
        assert_eq!(child.operations, parent.operations);
    }

    // ── FC-0033 Slice 4 — evidence-bound attenuation ──────────────

    /// Big-endian u64 tokens, totally ordered under one specific
    /// source id. Reused from the FC-0033 Slice-1/2 test kit.
    struct NumericComparator {
        source: SourceId,
    }
    impl RevisionComparator for NumericComparator {
        fn compare(
            &self,
            source: &SourceId,
            a: &[u8],
            b: &[u8],
        ) -> fc_evidence_bound::RevisionOrder {
            if source != &self.source {
                return fc_evidence_bound::RevisionOrder::Incomparable;
            }
            fn to_u64(bytes: &[u8]) -> Option<u64> {
                if bytes.len() != 8 {
                    return None;
                }
                let mut buf = [0u8; 8];
                buf.copy_from_slice(bytes);
                Some(u64::from_be_bytes(buf))
            }
            match (to_u64(a), to_u64(b)) {
                (Some(x), Some(y)) if x < y => fc_evidence_bound::RevisionOrder::Before,
                (Some(x), Some(y)) if x > y => fc_evidence_bound::RevisionOrder::After,
                (Some(_), Some(_)) => fc_evidence_bound::RevisionOrder::Equal,
                _ => fc_evidence_bound::RevisionOrder::Incomparable,
            }
        }
    }

    fn iam_source() -> SourceId {
        SourceId::new("tegmentum:iam", "member")
    }
    fn rs_source() -> SourceId {
        SourceId::new("resource-store", "owner")
    }
    fn rev(source: SourceId, n: u64) -> Revision {
        Revision::new(source, n.to_be_bytes().to_vec())
    }

    #[test]
    fn grantspec_evidence_bounds_metadata_round_trip() {
        // Encode → decode preserves both source and opaque token
        // bytes verbatim (§10, §25 Invariant 6).
        let cmp = NumericComparator { source: iam_source() };
        let mut spec = parent_grant();
        spec.evidence_bounds = EvidenceBounds::from_iter_with(
            [rev(iam_source(), 120), rev(rs_source(), 7)],
            &cmp,
        );
        let meta = spec.to_metadata();
        let decoded =
            GrantSpec::from_metadata(&meta).expect("round-trip decode of GrantSpec");
        assert_eq!(decoded.evidence_bounds.len(), 2);
        // Both original bounds must be present, unchanged.
        let original: std::collections::HashSet<_> = spec.evidence_bounds.iter().collect();
        let round_trip: std::collections::HashSet<_> = decoded.evidence_bounds.iter().collect();
        assert_eq!(original, round_trip);
    }

    #[test]
    fn grantspec_pre_fc0033_metadata_decodes_with_empty_bounds() {
        // A metadata map with no `evidence-bounds` key (i.e. a
        // pre-FC-0033 GrantSpec) MUST decode with the empty bound
        // set. This is the additive-compat guarantee: legacy
        // cookies keep working.
        let mut m: BTreeMap<String, MetadataValue> = BTreeMap::new();
        m.insert("interface".into(), MetadataValue::Text(iface_fs().canonical()));
        m.insert("resource".into(), MetadataValue::Text("descriptor".into()));
        m.insert(
            "operations".into(),
            MetadataValue::Array(vec![MetadataValue::Text("read".into())]),
        );
        m.insert("constraints".into(), MetadataValue::Array(Vec::new()));
        // NO evidence-bounds entry — this is the legacy shape.
        let decoded =
            GrantSpec::from_metadata(&MetadataValue::Map(m)).expect("legacy decode");
        assert!(decoded.evidence_bounds.is_empty());
    }

    #[test]
    fn empty_bounds_are_not_written_to_metadata_wire_bytes() {
        // The encoder skips the key when the set is empty — this
        // is what makes the wire form backward-compat.
        let spec = parent_grant();
        let meta = spec.to_metadata();
        let map = match meta {
            MetadataValue::Map(m) => m,
            _ => panic!("expected map"),
        };
        assert!(
            !map.contains_key(EVIDENCE_BOUNDS_METADATA_KEY),
            "empty bound sets MUST NOT emit an evidence-bounds key"
        );
    }

    #[test]
    fn attenuate_with_bounds_strengthens_when_child_dominates() {
        // §13 + §25 Invariant 3: parent has iam@100, child
        // supplies iam@120. Result MUST have iam@120.
        let cmp = NumericComparator { source: iam_source() };
        let parent_bounds =
            EvidenceBounds::from_iter_with([rev(iam_source(), 100)], &cmp);
        let child_extra =
            EvidenceBounds::from_iter_with([rev(iam_source(), 120)], &cmp);
        let composed =
            EvidenceBounds::compose(&parent_bounds, &child_extra, &cmp);
        assert_eq!(composed.len(), 1);
        assert_eq!(composed.iter().next().unwrap(), &rev(iam_source(), 120));
    }

    #[test]
    fn attenuate_with_bounds_never_weakens_when_child_would_weaken() {
        // §25 Invariant 3: parent has iam@200, child asks for
        // iam@80. Result MUST still carry iam@200 — the weaker
        // request is dropped by the composition primitive.
        let cmp = NumericComparator { source: iam_source() };
        let parent_bounds =
            EvidenceBounds::from_iter_with([rev(iam_source(), 200)], &cmp);
        let child_extra =
            EvidenceBounds::from_iter_with([rev(iam_source(), 80)], &cmp);
        let composed =
            EvidenceBounds::compose(&parent_bounds, &child_extra, &cmp);
        assert_eq!(composed.len(), 1);
        assert_eq!(composed.iter().next().unwrap(), &rev(iam_source(), 200));
    }

    #[test]
    fn attenuate_with_bounds_keeps_cross_source_bounds_side_by_side() {
        // §25 Invariant 2: cross-source bounds never merge. A
        // child adding a bound on a distinct source must coexist
        // with the parent's inherited bound.
        let cmp = NumericComparator { source: iam_source() };
        let parent_bounds =
            EvidenceBounds::from_iter_with([rev(iam_source(), 100)], &cmp);
        let child_extra =
            EvidenceBounds::from_iter_with([rev(rs_source(), 5)], &cmp);
        let composed =
            EvidenceBounds::compose(&parent_bounds, &child_extra, &cmp);
        assert_eq!(composed.len(), 2);
    }

    #[test]
    fn narrow_grant_inherits_parent_evidence_bounds_by_default() {
        // Without an additional_bounds arg (the classic
        // `attenuate` path), the child grant carries the
        // parent's bounds verbatim.
        let cmp = NumericComparator { source: iam_source() };
        let mut parent = parent_grant();
        parent.evidence_bounds = EvidenceBounds::from_iter_with(
            [rev(iam_source(), 100), rev(rs_source(), 5)],
            &cmp,
        );
        let child = narrow_grant(&parent, &[]).expect("identity narrowing ok");
        let original: std::collections::HashSet<_> = parent.evidence_bounds.iter().collect();
        let inherited: std::collections::HashSet<_> = child.evidence_bounds.iter().collect();
        assert_eq!(original, inherited);
    }

    #[test]
    fn attenuate_with_empty_bounds_matches_plain_attenuate_shape() {
        // Passing an empty `additional_bounds` slice is documented
        // to be equivalent to `attenuate`; validate that the
        // composed bounds equal the parent's (identity).
        let cmp = NumericComparator { source: iam_source() };
        let mut parent = parent_grant();
        parent.evidence_bounds =
            EvidenceBounds::from_iter_with([rev(iam_source(), 100)], &cmp);
        // A no-op call to compose (empty right-hand side) never
        // touches the comparator — verify by passing a comparator
        // that would panic if invoked.
        struct PanickyComparator;
        impl RevisionComparator for PanickyComparator {
            fn compare(
                &self,
                _: &SourceId,
                _: &[u8],
                _: &[u8],
            ) -> fc_evidence_bound::RevisionOrder {
                panic!("comparator invoked for a no-op compose");
            }
        }
        let composed = EvidenceBounds::compose(
            &parent.evidence_bounds,
            &EvidenceBounds::empty(),
            &PanickyComparator,
        );
        assert_eq!(composed, parent.evidence_bounds);
    }
}
