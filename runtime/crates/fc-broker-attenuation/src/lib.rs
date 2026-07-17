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
//! This crate lands the minimum FC-0011 narrowing rules needed for the
//! filesystem-broker slice; a follow-on consolidates the predicate
//! catalogue with `fc-broker-fs` (see FC-0011 § Narrowing predicates).
//! Namely:
//!
//! * `child.operations ⊆ parent.operations` — operations are string
//!   lists compared as sets;
//! * `child.expires ≤ parent.expires` — checked when both sides pin;
//! * every additional constraint the caller supplies either
//!   * narrows an existing parent constraint under its per-key
//!     predicate ([`constraint_narrows_or_equal`]), or
//!   * adds a new constraint absent from the parent (always a
//!     narrowing);
//! * child MUST NOT introduce interfaces the parent lacks — for the
//!   first-draft single-grant surface this reduces to a canonical
//!   interface-identity check.
//!
//! Constraint narrowing predicates (implemented in [`constraint_narrows_or_equal`]):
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

use fc_artifact::Envelope;
use fc_broker::{Constraint, InterfaceId};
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

/// Constraint key for the FS anchor directory, mirrored from
/// `fc_broker_fs::CONSTRAINT_ROOT` so this crate does not have to
/// depend on the filesystem broker for a single string constant.
pub const ROOT_KEY: &str = "root";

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
    /// `wasi:filesystem/types@0.2.3`.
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
        Some(GrantSpec {
            interface,
            resource,
            operations,
            constraints,
            expires_at,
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
        ("string-value", MetadataValue::Text(s)) => {
            Some(Constraint::StringValue(key, s.clone()))
        }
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

    /// The proposed attenuation would grant more than the parent —
    /// child operations widen, expiry extends, a constraint softens,
    /// or the child names an interface the parent lacks.
    #[error("non-monotone attenuation: {0}")]
    NonMonotone(String),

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
    ///    constraint under [`constraint_narrows_or_equal`], or is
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
        // 1. Parse + verify parent.
        let verification = self.verifier.verify(parent_envelope)?;
        let parent_manifest = &verification.manifest;

        // 2. Extract parent grant spec.
        let parent_grant = GrantSpec::from_manifest(parent_manifest)
            .ok_or(AttenuationError::ParentHasNoGrant(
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

        // 3. Compute the child grant.
        let child_grant = narrow_grant(&parent_grant, additional_constraints)?;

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
            depth: Some(parent_manifest.delegation.as_ref().and_then(|d| d.depth).unwrap_or(0) + 1),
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
///   same-key constraint under [`constraint_narrows_or_equal`], or is
///   appended when the parent has no such key (adding a new constraint
///   is always a narrowing).
///
/// The child grant inherits interface, resource, and `expires_at` from
/// the parent unless narrowed here. In this first-draft implementation
/// `additional_constraints` cannot change the interface or resource —
/// those are structural in FC-0011 and pass through unchanged.
fn narrow_grant(
    parent: &GrantSpec,
    additional_constraints: &[Constraint],
) -> Result<GrantSpec, AttenuationError> {
    // Separate the operations-override from the other constraints.
    let mut child_operations = parent.operations.clone();
    let mut child_constraints = parent.constraints.clone();

    for c in additional_constraints {
        if let (OPERATIONS_KEY, Constraint::ListStringValue(_, requested_ops)) = (c.key(), c) {
            // Operations subset check.
            if !operations_subset_of(requested_ops, &parent.operations) {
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
                if !constraint_narrows_or_equal(c, existing) {
                    return Err(AttenuationError::NonMonotone(format!(
                        "constraint `{}` widens (child = {:?}, parent = {:?})",
                        c.key(),
                        c,
                        existing,
                    )));
                }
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
    })
}

fn find_by_key_mut<'a>(cs: &'a mut [Constraint], key: &str) -> Option<&'a mut Constraint> {
    cs.iter_mut().find(|c| c.key() == key)
}

/// Return `true` iff `child` is a subset of `parent` (order-agnostic).
///
/// FC-0011 § Operations: operations are a *set*, not a list — the wire
/// order carries no meaning, so subset check is the right predicate.
pub fn operations_subset_of(child: &[String], parent: &[String]) -> bool {
    child.iter().all(|c| parent.contains(c))
}

/// Return `true` iff `child` is a narrowing (or equal) of `parent`
/// under [`Constraint`]'s per-kind predicate rules.
///
/// The two constraints MUST share the same key — the caller is
/// responsible for pairing them by key before calling this function.
/// Kind mismatch is treated as a widening (returning `false`) because
/// FC-0011 forbids type-changing narrowing.
///
/// See the crate-level docs for the per-kind rules.
pub fn constraint_narrows_or_equal(child: &Constraint, parent: &Constraint) -> bool {
    // Kind mismatch — FC-0011 requires the narrowing to preserve the
    // constraint kind.
    match (child, parent) {
        (Constraint::StringValue(ck, cv), Constraint::StringValue(pk, pv)) => {
            debug_assert_eq!(ck, pk, "caller must pair by key");
            let _ = (ck, pk);
            if cv == pv {
                return true;
            }
            // Path-like keys — child must be a lexical subpath of parent.
            if is_path_key(child.key()) {
                is_subpath_of(cv, pv)
            } else {
                // Non-path string constraints can only be preserved
                // exactly. A future revision may add richer predicates
                // (e.g., regex tightening) — that's a follow-on.
                false
            }
        }
        (Constraint::BytesValue(_, cv), Constraint::BytesValue(_, pv)) => cv == pv,
        (Constraint::IntegerValue(_, cv), Constraint::IntegerValue(_, pv)) => cv <= pv,
        (Constraint::BooleanValue(_, cv), Constraint::BooleanValue(_, pv)) => {
            // Convention: `true` = permission enabled, `false` = permission
            // denied. So `false` is the tightest bound. A narrowing keeps
            // the flag or tightens it (`true → false`).
            //   parent = true  → child ∈ {true, false} narrows.
            //   parent = false → only child = false narrows.
            *pv || !*cv
        }
        (Constraint::ListStringValue(_, cv), Constraint::ListStringValue(_, pv)) => {
            cv.iter().all(|item| pv.contains(item))
        }
        _ => false,
    }
}

/// `true` if `key` is one of the FC-0011 path-typed constraint keys
/// that support subpath narrowing. Currently only `"root"` (filesystem
/// broker) qualifies; the follow-on that consolidates predicates with
/// `fc-broker-fs` will surface the full list.
fn is_path_key(key: &str) -> bool {
    key == ROOT_KEY
}

/// Lexical subpath check for the FS `root` constraint.
///
/// A trailing separator on the parent is normalised so that `/a` and
/// `/a/` are the same anchor. `child` must be `parent` or begin with
/// `parent + "/"`. Absolute vs relative is a caller concern — this
/// function does not touch the filesystem.
fn is_subpath_of(child: &str, parent: &str) -> bool {
    let child = strip_trailing_sep(child);
    let parent = strip_trailing_sep(parent);
    if child == parent {
        return true;
    }
    if let Some(rest) = child.strip_prefix(parent) {
        rest.starts_with('/')
    } else {
        false
    }
}

fn strip_trailing_sep(p: &str) -> &str {
    p.trim_end_matches('/')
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
        InterfaceId::new("wasi", "filesystem", "types", "0.2.3")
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
            .embed("scope", ComponentRole::Verify, b"parent-scope-marker".to_vec())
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
        let bytes = broker.attenuate(parent_envelope, additional_constraints, ScopeHint::SameHost)?;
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
        assert!(operations_subset_of(&["stat".into(), "read".into()], &parent));
        assert!(!operations_subset_of(&["write".into()], &parent));
        assert!(!operations_subset_of(
            &["read".into(), "write".into()],
            &parent,
        ));
    }

    #[test]
    fn subpath_check() {
        assert!(is_subpath_of("/a/b", "/a"));
        assert!(is_subpath_of("/a/b", "/a/"));
        assert!(is_subpath_of("/a", "/a"));
        assert!(!is_subpath_of("/a", "/a/b"));
        assert!(!is_subpath_of("/other", "/a"));
        // Prefix that is not a subpath boundary.
        assert!(!is_subpath_of("/ab", "/a"));
    }

    #[test]
    fn constraint_narrowing_predicates() {
        // string root — subpath narrows.
        let parent = Constraint::StringValue(ROOT_KEY.into(), "/allowed".into());
        let child = Constraint::StringValue(ROOT_KEY.into(), "/allowed/sub".into());
        assert!(constraint_narrows_or_equal(&child, &parent));
        let widen = Constraint::StringValue(ROOT_KEY.into(), "/other".into());
        assert!(!constraint_narrows_or_equal(&widen, &parent));

        // integer — max cap.
        let p = Constraint::IntegerValue("max-open-descriptors".into(), 4);
        let c = Constraint::IntegerValue("max-open-descriptors".into(), 2);
        assert!(constraint_narrows_or_equal(&c, &p));
        let w = Constraint::IntegerValue("max-open-descriptors".into(), 5);
        assert!(!constraint_narrows_or_equal(&w, &p));

        // boolean — parent=false is the tightest bound.
        let p = Constraint::BooleanValue("follow-symlinks".into(), false);
        let c = Constraint::BooleanValue("follow-symlinks".into(), false);
        assert!(constraint_narrows_or_equal(&c, &p));
        let w = Constraint::BooleanValue("follow-symlinks".into(), true);
        assert!(!constraint_narrows_or_equal(&w, &p));

        // list-string subset.
        let p = Constraint::ListStringValue(
            "hosts".into(),
            vec!["a.example.com".into(), "b.example.com".into()],
        );
        let c = Constraint::ListStringValue("hosts".into(), vec!["a.example.com".into()]);
        assert!(constraint_narrows_or_equal(&c, &p));
        let w = Constraint::ListStringValue("hosts".into(), vec!["c.example.com".into()]);
        assert!(!constraint_narrows_or_equal(&w, &p));

        // bytes — must be exact.
        let p = Constraint::BytesValue("token".into(), vec![1, 2, 3]);
        let c = Constraint::BytesValue("token".into(), vec![1, 2, 3]);
        assert!(constraint_narrows_or_equal(&c, &p));
        let w = Constraint::BytesValue("token".into(), vec![9]);
        assert!(!constraint_narrows_or_equal(&w, &p));

        // Kind mismatch is always a widening.
        let p = Constraint::StringValue(ROOT_KEY.into(), "/allowed".into());
        let c = Constraint::BooleanValue(ROOT_KEY.into(), true);
        assert!(!constraint_narrows_or_equal(&c, &p));
    }

    // ── End-to-end: narrow, sign, and recover the child grant ─────────

    #[test]
    fn attenuate_narrows_operations_and_root() {
        let parent_signer_principal =
            Principal::DidWeb("parent.signer.example.com".into());
        let child_signer_principal =
            Principal::DidWeb("child.signer.example.com".into());
        let parent_signer =
            Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
        let parent_env = make_parent(
            &parent_signer,
            &parent_grant(),
            Principal::DidWeb("parent.issuer.example.com".into()),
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
        let root = child.constraints.iter().find(|c| c.key() == ROOT_KEY).unwrap();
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
        let parent_signer_principal =
            Principal::DidWeb("parent.signer.example.com".into());
        let child_signer_principal =
            Principal::DidWeb("child.signer.example.com".into());
        let parent_signer =
            Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
        let parent_env = make_parent(
            &parent_signer,
            &parent_grant(),
            Principal::DidWeb("parent.issuer.example.com".into()),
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
        let parent_signer_principal =
            Principal::DidWeb("parent.signer.example.com".into());
        let child_signer_principal =
            Principal::DidWeb("child.signer.example.com".into());
        let parent_signer =
            Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
        let parent_env = make_parent(
            &parent_signer,
            &parent_grant(),
            Principal::DidWeb("parent.issuer.example.com".into()),
        );
        let broker = make_broker(
            &parent_signer,
            parent_signer_principal,
            child_signer_principal,
            parent_env.clone(),
        );

        let requested = vec![Constraint::StringValue(
            ROOT_KEY.into(),
            "/other".into(),
        )];
        let err = broker
            .attenuate(&parent_env, &requested, ScopeHint::SameHost)
            .expect_err("widening root must be rejected");
        assert!(
            matches!(err, AttenuationError::NonMonotone(_)),
            "expected NonMonotone, got {err:?}",
        );
    }

    #[test]
    fn attenuate_rejects_parent_verify_failure() {
        // Corrupt the parent envelope: flipping a bit in the signature
        // bytes yields NoVerifiedSignature under the keyed-trust
        // pipeline.
        let parent_signer_principal =
            Principal::DidWeb("parent.signer.example.com".into());
        let child_signer_principal =
            Principal::DidWeb("child.signer.example.com".into());
        let parent_signer =
            Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
        let parent_env = make_parent(
            &parent_signer,
            &parent_grant(),
            Principal::DidWeb("parent.issuer.example.com".into()),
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
            matches!(err, AttenuationError::ParentVerifyFailed(_) | AttenuationError::BrokerInternal(_)),
            "expected ParentVerifyFailed/BrokerInternal, got {err:?}",
        );
    }

    #[test]
    fn attenuate_rejects_parent_without_grant() {
        // Same setup as the happy path, but the parent manifest has no
        // fc.attenuation.grant metadata — attenuation cannot narrow
        // what it cannot see.
        let parent_signer_principal =
            Principal::DidWeb("parent.signer.example.com".into());
        let child_signer_principal =
            Principal::DidWeb("child.signer.example.com".into());
        let parent_signer =
            Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
        let parent_manifest = ManifestBuilder::new(Principal::DidWeb(
            "parent.issuer.example.com".into(),
        ))
        .issued(0)
        .expires(YEAR_2100)
        .embed("scope", ComponentRole::Verify, b"no-grant".to_vec())
        .verify_order(vec!["scope".into()])
        .build();
        let mut bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
        bag.insert(
            fc_artifact::component_id(b"no-grant"),
            b"no-grant".to_vec(),
        );
        let parent_env =
            fc_issuer::issue(&parent_manifest, &bag, &parent_signer).expect("issue");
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
        let parent_signer_principal =
            Principal::DidWeb("parent.signer.example.com".into());
        let child_signer_principal =
            Principal::DidWeb("child.signer.example.com".into());
        let parent_signer =
            Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
        let child_signer =
            Ed25519Signer::from_seed(CHILD_SIGNER_SEED, child_signer_principal.clone());
        let parent_env = make_parent(
            &parent_signer,
            &parent_grant(),
            Principal::DidWeb("parent.issuer.example.com".into()),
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
}
