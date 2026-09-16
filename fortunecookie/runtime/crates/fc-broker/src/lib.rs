//! FortuneCookie capability broker — Rust types and traits.
//!
//! Normative references:
//!
//! - FC-0009 — Capability Grant Model. Every type in this crate mirrors
//!   a WIT record or variant from `wit/authorization/grants.wit` or
//!   `wit/authorization/authorizer.wit`.
//! - FC-0010 — Runtime Capability Broker. The [`Broker`] trait is the
//!   Rust surface of the root broker interface (`wit/broker/broker.wit`).
//! - FC-0014 — WIT → Canonical CBOR mapping. Types here serialise
//!   through serde; the JSON/CBOR shape is the FC-0014 mapping applied
//!   to the mirrored WIT record.
//!
//! This crate is deliberately runtime-agnostic. It provides:
//!
//! - value types for interface identities, constraints, grants, and
//!   provenance;
//! - a [`Session`] value type that holds the effective grant set the
//!   broker has materialised for one verification;
//! - the [`Broker`] trait — the dynamic-acquisition entry point that
//!   real brokers implement;
//! - a [`NoOpBroker`] that refuses every request (useful as a placeholder
//!   in tests and CLI stubs);
//! - an [`EchoBroker`] that returns the requested grant as-is with a
//!   fabricated provenance (useful for guest-facing tests and prototypes,
//!   never for production).
//!
//! Concrete typed brokers (WASI filesystem, WASI HTTP, PKCS#11, ...)
//! and the wasmtime resource wiring for the `broker.session` and
//! `grants` interfaces are follow-on work that will build on top of
//! this crate.
//!
//! # Cross-crate positioning
//!
//! - [`fc_audit::InterfaceId`] carries the same four fields as this
//!   crate's [`InterfaceId`]. The two are kept in parallel because the
//!   audit crate is upstream of the broker crate in the dependency
//!   graph, and both crates need the type in their public surface. The
//!   [`InterfaceId::to_audit`] and [`InterfaceId::from_audit`] helpers
//!   convert between the two.
//! - [`fc_context`] provides the [`fc_context::Explanation`] type used
//!   by [`RequestError::NotAuthorized`] to explain a denial.
//! - [`fc_manifest::Principal`] is the manifest-level principal type;
//!   the broker's guest-facing [`SignerRef`] is the projection surfaced
//!   through `grants.provenance.signers` (FC-0009).

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use fc_context::Explanation;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Length of a cookie-id, in bytes (SHA-256 digest of the canonical
/// manifest per FC-0002 § Cookie identity).
pub const COOKIE_ID_LEN: usize = 32;

// ---------------------------------------------------------------------------
// InterfaceId
// ---------------------------------------------------------------------------

/// Canonical WIT identity of an interface. Mirrors the record
/// `interface-id` in `wit/authorization/grants.wit` (FC-0009).
///
/// The four fields together render as
/// `namespace:package/interface@version` — for example,
/// `wasi:filesystem/types@0.2.6` — via [`Self::canonical`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InterfaceId {
    /// The WIT namespace segment, e.g. `"wasi"`.
    pub namespace: String,
    /// The WIT package segment, e.g. `"filesystem"`.
    pub package: String,
    /// The WIT interface segment, e.g. `"types"`.
    pub interface: String,
    /// The semver-compatible interface version, e.g. `"0.2.6"`.
    pub version: String,
}

impl InterfaceId {
    /// Construct an [`InterfaceId`] from the four segments.
    ///
    /// # Examples
    ///
    /// ```
    /// use fc_broker::InterfaceId;
    /// let id = InterfaceId::new("wasi", "filesystem", "types", "0.2.6");
    /// assert_eq!(id.canonical(), "wasi:filesystem/types@0.2.6");
    /// ```
    pub fn new(
        namespace: impl Into<String>,
        package: impl Into<String>,
        interface: impl Into<String>,
        version: impl Into<String>,
    ) -> Self {
        Self {
            namespace: namespace.into(),
            package: package.into(),
            interface: interface.into(),
            version: version.into(),
        }
    }

    /// Render the interface identity as the canonical WIT reference
    /// `namespace:package/interface@version`.
    ///
    /// This is the string form used for indexing and logging. The
    /// serialised on-wire form remains the structured four-field
    /// record so downstream tooling need not parse strings.
    ///
    /// # Examples
    ///
    /// ```
    /// use fc_broker::InterfaceId;
    /// let id = InterfaceId::new("fortunecookie", "core", "types", "0.1.0");
    /// assert_eq!(id.canonical(), "fortunecookie:core/types@0.1.0");
    /// ```
    pub fn canonical(&self) -> String {
        format!(
            "{}:{}/{}@{}",
            self.namespace, self.package, self.interface, self.version
        )
    }

    /// Project this identity into the [`fc_audit::InterfaceId`] used by
    /// audit events.
    ///
    /// The two types carry the same four fields; the conversion is a
    /// pure clone.
    pub fn to_audit(&self) -> fc_audit::InterfaceId {
        fc_audit::InterfaceId::new(
            &self.namespace,
            &self.package,
            &self.interface,
            &self.version,
        )
    }

    /// Convert an [`fc_audit::InterfaceId`] into this crate's
    /// [`InterfaceId`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fc_broker::InterfaceId;
    /// let audit = fc_audit::InterfaceId::new("wasi", "http", "types", "0.2.6");
    /// let broker = InterfaceId::from_audit(&audit);
    /// assert_eq!(broker.canonical(), "wasi:http/types@0.2.6");
    /// ```
    pub fn from_audit(other: &fc_audit::InterfaceId) -> Self {
        Self::new(
            &other.namespace,
            &other.package,
            &other.interface,
            &other.version,
        )
    }
}

// ---------------------------------------------------------------------------
// Constraint
// ---------------------------------------------------------------------------

/// Typed key/value constraint attached to a grant. Mirrors the WIT
/// variant `constraint` in `wit/authorization/grants.wit` (FC-0009
/// § Grant description).
///
/// Each variant carries `(key, value)` as a tuple, matching the WIT
/// `tuple<string, X>` payload of the corresponding case. FC-0009's
/// standard constraint keys are catalogued in FC-0011.
///
/// # Wire form
///
/// Serialisation uses serde's default external tagging with
/// `rename_all = "kebab-case"`, so the wire form is
/// `{"string-value": ["key", "value"]}` — the outer key is the
/// kebab-case variant tag (matching the WIT case name) and the payload
/// is the `[key, value]` array corresponding to the WIT `tuple`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Constraint {
    /// A `(key, string)` constraint, e.g. `("fc.http.method", "GET")`.
    StringValue(String, String),
    /// A `(key, bytes)` constraint, e.g. an opaque token binding.
    BytesValue(String, Vec<u8>),
    /// A `(key, integer)` constraint, e.g. `("fc.http.max-bytes", 65_536)`.
    IntegerValue(String, i64),
    /// A `(key, boolean)` constraint, e.g. `("fc.fs.read-only", true)`.
    BooleanValue(String, bool),
    /// A `(key, list<string>)` constraint, e.g. an authority allowlist.
    ListStringValue(String, Vec<String>),
}

impl Constraint {
    /// Return the constraint key, regardless of variant.
    ///
    /// # Examples
    ///
    /// ```
    /// use fc_broker::Constraint;
    /// let c = Constraint::StringValue("fc.http.method".into(), "GET".into());
    /// assert_eq!(c.key(), "fc.http.method");
    /// ```
    pub fn key(&self) -> &str {
        match self {
            Self::StringValue(k, _)
            | Self::BytesValue(k, _)
            | Self::IntegerValue(k, _)
            | Self::BooleanValue(k, _)
            | Self::ListStringValue(k, _) => k,
        }
    }
}

/// Convert a manifest-level [`fc_manifest::Constraint`] into a broker-
/// level [`Constraint`] variant-for-variant.
///
/// The two enums have the same variant shapes (FC-0009 is the shared
/// vocabulary) but live in different crates because the manifest crate
/// is upstream of the broker crate in the dependency graph. This impl
/// lets crates that already speak in `fc_manifest::Constraint` (the
/// issuer, in particular) route through the shared
/// [`fc_constraints`](../fc_constraints/index.html) narrowing predicates
/// without duplicating the dispatcher.
///
/// The impl lives in `fc-broker` (not `fc-manifest`) because
/// `fc-broker` already depends on `fc-manifest`; putting the impl in
/// `fc-manifest` would require a reverse dependency and create a cycle.
///
/// # Examples
///
/// ```
/// use fc_broker::Constraint as BrokerConstraint;
/// use fc_manifest::Constraint as ManifestConstraint;
///
/// let m = ManifestConstraint::StringValue("root".into(), "/allowed".into());
/// let b: BrokerConstraint = (&m).into();
/// assert!(matches!(b, BrokerConstraint::StringValue(k, v) if k == "root" && v == "/allowed"));
/// ```
impl From<&fc_manifest::Constraint> for Constraint {
    fn from(value: &fc_manifest::Constraint) -> Self {
        match value {
            fc_manifest::Constraint::StringValue(k, v) => {
                Constraint::StringValue(k.clone(), v.clone())
            }
            fc_manifest::Constraint::BytesValue(k, v) => {
                Constraint::BytesValue(k.clone(), v.clone())
            }
            fc_manifest::Constraint::IntegerValue(k, v) => Constraint::IntegerValue(k.clone(), *v),
            fc_manifest::Constraint::BooleanValue(k, v) => Constraint::BooleanValue(k.clone(), *v),
            fc_manifest::Constraint::ListStringValue(k, v) => {
                Constraint::ListStringValue(k.clone(), v.clone())
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Provenance
// ---------------------------------------------------------------------------

/// Reference to a principal that signed the cookie underlying a grant.
/// Mirrors the WIT record `signer-ref` in
/// `wit/authorization/grants.wit`.
///
/// `kind` is the signer scheme (`"did:web"`, `"did:key"`, `"spiffe"`,
/// `"opaque"`); `value` is the scheme-specific identifier. The field is
/// named `kind` (not `type`) to avoid colliding with the FC-0014
/// variant discriminator and with Rust's `type` keyword.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignerRef {
    /// Signer scheme, e.g. `"did:web"` or `"spiffe"`.
    pub kind: String,
    /// Scheme-specific identifier.
    pub value: String,
}

impl SignerRef {
    /// Construct a [`SignerRef`] from the two segments.
    ///
    /// # Examples
    ///
    /// ```
    /// use fc_broker::SignerRef;
    /// let s = SignerRef::new("did:web", "auth.example.com");
    /// assert_eq!(s.kind, "did:web");
    /// assert_eq!(s.value, "auth.example.com");
    /// ```
    pub fn new(kind: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            value: value.into(),
        }
    }
}

/// Unforgeable provenance carried alongside every [`EffectiveGrant`].
/// Mirrors the WIT record `grant-provenance` in
/// `wit/authorization/grants.wit` (FC-0009).
///
/// The provenance is populated by the runtime; guests receive it via
/// `fortunecookie:authorization/grants.list()` but cannot construct or
/// mutate it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantProvenance {
    /// SHA-256 of the canonical manifest that produced this grant
    /// (FC-0003 § Cookie identity). Encoded on the wire per FC-0014
    /// as a 32-byte byte string.
    pub cookie_id: [u8; COOKIE_ID_LEN],
    /// The signers that endorsed the cookie carrying this grant.
    pub signers: Vec<SignerRef>,
    /// SHA-256 over the concatenated ancestor cookie ids
    /// (FC-0009 § Delegation-chain hash). `None` when the cookie is
    /// not a delegate; the FC-0014 mapping omits the field in that
    /// case.
    pub delegation_chain: Option<[u8; COOKIE_ID_LEN]>,
    /// POSIX time (seconds since UNIX epoch) at which the grant was
    /// issued.
    pub issued_at: i64,
}

// ---------------------------------------------------------------------------
// Grants
// ---------------------------------------------------------------------------

/// A grant description as emitted by an authorizer, before the broker
/// attaches provenance. Mirrors `requested-grant` in
/// `wit/authorization/authorizer.wit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestedGrant {
    /// SHA-256 identifying which component instance in the executing
    /// manifest the grant applies to. FC-0002 pins the shape at exactly
    /// 32 bytes; the wasmtime executor rejects any other length at the
    /// WIT boundary (`authorize.component-id`).
    pub component: [u8; COOKIE_ID_LEN],
    /// The WIT interface the grant covers.
    pub interface: InterfaceId,
    /// Optional resource class within the interface (see FC-0009
    /// § Grant resources). `None` on the wire under FC-0014's
    /// omit-when-none rule.
    pub resource: Option<String>,
    /// The operations authorised by this grant, e.g. `["read", "stat"]`.
    pub operations: Vec<String>,
    /// The constraints narrowing the grant.
    pub constraints: Vec<Constraint>,
    /// Optional POSIX-time expiry.
    pub expires_at: Option<i64>,
}

/// A grant description as materialised by the broker, carrying
/// provenance. Mirrors `effective-grant` in
/// `wit/authorization/grants.wit`.
///
/// Every field mirrors [`RequestedGrant`] except for [`Self::provenance`],
/// which the runtime attaches once the requested grant has been admitted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveGrant {
    /// The WIT interface the grant covers.
    pub interface: InterfaceId,
    /// Optional resource class within the interface.
    pub resource: Option<String>,
    /// The operations authorised by this grant.
    pub operations: Vec<String>,
    /// The constraints narrowing the grant.
    pub constraints: Vec<Constraint>,
    /// Optional POSIX-time expiry.
    pub expires_at: Option<i64>,
    /// Unforgeable provenance attached by the runtime.
    pub provenance: GrantProvenance,
    /// Optional FC-0029 §33 hash-bound capability reference. Present
    /// when the grant was issued through [`Broker::issue_hash_bound`]
    /// after a deferred authorization (`Wait → Allow`) landed; absent
    /// on synchronous grants that don't bind to a request. Additive
    /// via `#[serde(default)]` so pre-FC-0029 grant snapshots
    /// deserialize unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_ref: Option<fc_authz_request::CapabilityReference>,
}

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

/// A single verification's grant context. Mirrors the `session` WIT
/// resource in `wit/broker/broker.wit`; guests observe it as a resource
/// borrow, host code manipulates the plain value type defined here.
///
/// The session is built by the runtime once cookie evaluation and
/// authorization aggregation have completed; the [`Broker::request`]
/// implementation reads it to know which effective grants are already
/// in scope for the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// Cookie id of the FortuneCookie that produced this session.
    pub cookie_id: [u8; COOKIE_ID_LEN],
    /// Every effective grant available in this session.
    pub grants: Vec<EffectiveGrant>,
}

impl Session {
    /// Construct a new [`Session`] from a cookie id and a grant set.
    pub fn new(cookie_id: [u8; COOKIE_ID_LEN], grants: Vec<EffectiveGrant>) -> Self {
        Self { cookie_id, grants }
    }

    /// The cookie id backing this session.
    pub fn cookie_id(&self) -> [u8; COOKIE_ID_LEN] {
        self.cookie_id
    }

    /// The effective grants in this session, in the order the broker
    /// materialised them.
    pub fn grants(&self) -> &[EffectiveGrant] {
        &self.grants
    }

    /// Look up the effective grant covering `iface`, if any. Matches
    /// by canonical [`InterfaceId`] equality
    /// (`namespace:package/interface@version`).
    ///
    /// If the session carries several grants for the same interface,
    /// this returns the first — order is preserved from the input
    /// grant vector.
    ///
    /// # Examples
    ///
    /// ```
    /// use fc_broker::{
    ///     EffectiveGrant, GrantProvenance, InterfaceId, Session, SignerRef,
    /// };
    /// let iface = InterfaceId::new("wasi", "filesystem", "types", "0.2.6");
    /// let grant = EffectiveGrant {
    ///     interface: iface.clone(),
    ///     resource: None,
    ///     operations: vec!["read".into()],
    ///     constraints: vec![],
    ///     expires_at: None,
    ///     provenance: GrantProvenance {
    ///         cookie_id: [0u8; 32],
    ///         signers: vec![SignerRef::new("did:web", "auth.example.com")],
    ///         delegation_chain: None,
    ///         issued_at: 0,
    ///     },
    ///     capability_ref: None,
    /// };
    /// let session = Session::new([0u8; 32], vec![grant.clone()]);
    /// assert_eq!(session.grant_for(&iface), Some(&grant));
    ///
    /// let other = InterfaceId::new("wasi", "http", "types", "0.2.6");
    /// assert!(session.grant_for(&other).is_none());
    /// ```
    pub fn grant_for(&self, iface: &InterfaceId) -> Option<&EffectiveGrant> {
        let needle = iface.canonical();
        self.grants
            .iter()
            .find(|g| g.interface.canonical() == needle)
    }
}

// ---------------------------------------------------------------------------
// Broker trait and errors
// ---------------------------------------------------------------------------

/// Errors surfaced by [`Broker::request`]. Mirrors the WIT variant
/// `request-error` in `wit/broker/broker.wit`.
///
/// [`Self::NotAuthorized`] carries an [`Explanation`] so the runtime
/// can propagate the authorizer's structured denial (FC-0004
/// § Explanation) all the way to the caller.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RequestError {
    /// The request was refused by the cookie's active authorization
    /// graph. Carries the structured denial.
    #[error("not authorized: {}", .0.summary)]
    NotAuthorized(Explanation),
    /// The runtime does not provide this interface at all — either it
    /// is not in the runtime's advertised typed-broker set, or the
    /// runtime has been configured to disallow dynamic acquisition for
    /// this interface.
    #[error("not available")]
    NotAvailable,
    /// The requested grant is malformed (e.g., an interface identity
    /// with empty segments, or an unrecognised constraint key).
    #[error("invalid request")]
    InvalidRequest,
    /// The cookie or the specific grant expired mid-request.
    #[error("expired")]
    Expired,
    /// The broker rate-limited this request. Callers SHOULD back off
    /// and retry.
    #[error("rate limited")]
    RateLimited,
}

/// The root broker interface. Mirrors the WIT interface
/// `fortunecookie:broker/broker` (FC-0010 § Root interface).
///
/// Concrete implementations attenuate a [`RequestedGrant`] against the
/// [`Session`]'s effective grant set, delegate to a typed broker to
/// materialise the underlying WASI (or other host) resource, and emit
/// an audit event (`fc-audit`) recording the outcome.
///
/// Typed brokers (filesystem-broker, http-broker, ...) are separate
/// traits that downstream crates layer on top of this one; this crate
/// deliberately stops at the root interface so that types are
/// available to every host-side consumer without dragging in a
/// wasmtime dependency.
pub trait Broker: Send + Sync {
    /// Dynamic capability acquisition. Attenuates `req` against the
    /// grants already in `session`, returning either the materialised
    /// [`EffectiveGrant`] or a [`RequestError`] explaining the refusal.
    ///
    /// Implementations SHALL NOT widen `req` past what `session`
    /// authorises. Dynamic acquisition does not create new authority
    /// (FC-0010 § Dynamic acquisition).
    fn request(
        &self,
        session: &Session,
        req: RequestedGrant,
    ) -> Result<EffectiveGrant, RequestError>;

    /// FC-0029 §33 hash-bound issuance. Attaches a
    /// [`fc_authz_request::CapabilityReference`] to the returned
    /// [`EffectiveGrant`] carrying the operation-hash + policy-version
    /// binding derived from `binding`. Implementations that opt in
    /// override this method; the default delegates to
    /// [`Broker::request`] and then decorates the result via
    /// [`fc_authz_cap::issue_from_binding`] so every broker's issuance
    /// path stays consistent.
    ///
    /// Callers hand this a `binding` when the grant is being issued
    /// as the terminal outcome of a deferred authorization request
    /// (FC-0029 §32); the resulting `capability_ref` is what
    /// downstream verifiers check via
    /// [`fc_authz_cap::verify_binding`] before invoking the guarded
    /// operation.
    fn issue_hash_bound(
        &self,
        session: &Session,
        req: RequestedGrant,
        binding: &fc_authz_request::RequestBinding,
        cap_id: String,
        scope: fc_authz_request::Scope,
        use_count: fc_authz_request::UseCount,
        expires_at: Option<i64>,
    ) -> Result<EffectiveGrant, RequestError> {
        // Materialise the grant via the broker's dynamic path first
        // so any attenuation / audit hook the broker already runs
        // still fires. If the broker refuses the underlying request,
        // hash-bound issuance refuses too — you cannot bind to a
        // grant that would otherwise be denied.
        let mut grant = self.request(session, req)?;
        grant.capability_ref = Some(fc_authz_cap::issue_from_binding(
            binding, cap_id, scope, expires_at, use_count,
        ));
        Ok(grant)
    }
}

// ---------------------------------------------------------------------------
// NoOpBroker
// ---------------------------------------------------------------------------

/// A [`Broker`] that refuses every request with
/// [`RequestError::NotAvailable`].
///
/// Useful as a placeholder in higher-level tests, CLI stubs, and
/// runtime configurations where dynamic acquisition is disabled
/// entirely (FC-0010 § Security considerations).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoOpBroker;

impl NoOpBroker {
    /// Construct a new [`NoOpBroker`].
    pub fn new() -> Self {
        Self
    }
}

impl Broker for NoOpBroker {
    fn request(
        &self,
        _session: &Session,
        _req: RequestedGrant,
    ) -> Result<EffectiveGrant, RequestError> {
        Err(RequestError::NotAvailable)
    }
}

// ---------------------------------------------------------------------------
// EchoBroker
// ---------------------------------------------------------------------------

/// A trivial [`Broker`] that returns the requested grant as-is,
/// attaching a fixed [`GrantProvenance`].
///
/// **Not for production.** [`EchoBroker`] performs no attenuation,
/// runs no authorization check, and does not consult the [`Session`].
/// Its purpose is to let guest-facing tests and prototypes obtain a
/// materialised [`EffectiveGrant`] without wiring a real authorization
/// graph — anything higher up in the stack that needs a [`Broker`]
/// value can use this crate's provided implementations rather than
/// hand-rolling a mock.
#[derive(Debug, Clone)]
pub struct EchoBroker {
    /// The provenance attached to every [`EffectiveGrant`] this broker
    /// returns.
    pub provenance: GrantProvenance,
}

impl EchoBroker {
    /// Construct a new [`EchoBroker`] with the given fixed provenance.
    pub fn new(provenance: GrantProvenance) -> Self {
        Self { provenance }
    }
}

impl Broker for EchoBroker {
    fn request(
        &self,
        _session: &Session,
        req: RequestedGrant,
    ) -> Result<EffectiveGrant, RequestError> {
        Ok(EffectiveGrant {
            interface: req.interface,
            resource: req.resource,
            operations: req.operations,
            constraints: req.constraints,
            expires_at: req.expires_at,
            provenance: self.provenance.clone(),
            capability_ref: None,
        })
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -----------------------------------------------------------------
    // Fixtures
    // -----------------------------------------------------------------

    fn iface_fs() -> InterfaceId {
        InterfaceId::new("wasi", "filesystem", "types", "0.2.6")
    }

    fn iface_http() -> InterfaceId {
        InterfaceId::new("wasi", "http", "types", "0.2.6")
    }

    fn fixed_provenance() -> GrantProvenance {
        GrantProvenance {
            cookie_id: [7u8; COOKIE_ID_LEN],
            signers: vec![SignerRef::new("did:web", "auth.example.com")],
            delegation_chain: None,
            issued_at: 1_700_000_000,
        }
    }

    fn requested_grant_fs() -> RequestedGrant {
        RequestedGrant {
            component: [0u8; COOKIE_ID_LEN],
            interface: iface_fs(),
            resource: Some("/var/data".into()),
            operations: vec!["read".into(), "stat".into()],
            constraints: vec![
                Constraint::BooleanValue("fc.fs.read-only".into(), true),
                Constraint::IntegerValue("fc.fs.max-bytes".into(), 65_536),
            ],
            expires_at: Some(1_700_000_060),
        }
    }

    // -----------------------------------------------------------------
    // InterfaceId
    // -----------------------------------------------------------------

    #[test]
    fn interface_id_canonical_format() {
        // FC-0009 § Provenance access — `namespace:package/interface@version`.
        assert_eq!(iface_fs().canonical(), "wasi:filesystem/types@0.2.6");
        let fc = InterfaceId::new("fortunecookie", "core", "types", "0.1.0");
        assert_eq!(fc.canonical(), "fortunecookie:core/types@0.1.0");
    }

    #[test]
    fn interface_id_roundtrips_through_audit() {
        let orig = iface_fs();
        let audit = orig.to_audit();
        // fc_audit::InterfaceId::canonical formats the same way.
        assert_eq!(audit.canonical(), orig.canonical());
        let back = InterfaceId::from_audit(&audit);
        assert_eq!(back, orig);
    }

    // -----------------------------------------------------------------
    // Constraint
    // -----------------------------------------------------------------

    #[test]
    fn constraint_key_returns_key_for_every_variant() {
        let cases = [
            Constraint::StringValue("s".into(), "v".into()),
            Constraint::BytesValue("b".into(), vec![1, 2, 3]),
            Constraint::IntegerValue("i".into(), 42),
            Constraint::BooleanValue("bo".into(), true),
            Constraint::ListStringValue("ls".into(), vec!["a".into()]),
        ];
        let keys: Vec<&str> = cases.iter().map(Constraint::key).collect();
        assert_eq!(keys, vec!["s", "b", "i", "bo", "ls"]);
    }

    #[test]
    fn constraint_serde_uses_kebab_case_tags() {
        // FC-0009 § Grant description — the variant case names are
        // `string-value`, `bytes-value`, `integer-value`,
        // `boolean-value`, `list-string-value`. The wire form is
        // externally tagged so the top-level key IS the tag.
        let cases: Vec<(&str, Constraint)> = vec![
            (
                "string-value",
                Constraint::StringValue("k".into(), "v".into()),
            ),
            (
                "bytes-value",
                Constraint::BytesValue("k".into(), vec![0, 1, 2]),
            ),
            ("integer-value", Constraint::IntegerValue("k".into(), -1)),
            ("boolean-value", Constraint::BooleanValue("k".into(), false)),
            (
                "list-string-value",
                Constraint::ListStringValue("k".into(), vec!["a".into(), "b".into()]),
            ),
        ];

        for (tag, constraint) in cases {
            let json = serde_json::to_string(&constraint).expect("serialize");
            let value: serde_json::Value = serde_json::from_str(&json).expect("json value");
            let obj = value
                .as_object()
                .expect("constraint serialises as an object");
            assert_eq!(obj.len(), 1, "one top-level key = the variant tag");
            assert!(
                obj.contains_key(tag),
                "expected top-level tag {tag:?}, got {obj:?}",
            );
            let back: Constraint = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(back, constraint);
        }
    }

    // -----------------------------------------------------------------
    // Session
    // -----------------------------------------------------------------

    #[test]
    fn session_grant_for_matches_by_canonical() {
        let grant_fs = EffectiveGrant {
            interface: iface_fs(),
            resource: None,
            operations: vec!["read".into()],
            constraints: vec![],
            expires_at: None,
            provenance: fixed_provenance(),
            capability_ref: None,
        };
        let grant_http = EffectiveGrant {
            interface: iface_http(),
            resource: None,
            operations: vec!["send".into()],
            constraints: vec![],
            expires_at: None,
            provenance: fixed_provenance(),
            capability_ref: None,
        };

        let session = Session::new(
            [0u8; COOKIE_ID_LEN],
            vec![grant_fs.clone(), grant_http.clone()],
        );

        assert_eq!(session.grant_for(&iface_fs()), Some(&grant_fs));
        assert_eq!(session.grant_for(&iface_http()), Some(&grant_http));

        // A version mismatch does not match — canonical() differs.
        let stale = InterfaceId::new("wasi", "filesystem", "types", "0.2.2");
        assert!(session.grant_for(&stale).is_none());
    }

    #[test]
    fn session_grant_for_returns_none_for_missing() {
        let session = Session::new([0u8; COOKIE_ID_LEN], vec![]);
        assert!(session.grant_for(&iface_fs()).is_none());
        assert_eq!(session.cookie_id(), [0u8; COOKIE_ID_LEN]);
        assert!(session.grants().is_empty());
    }

    // -----------------------------------------------------------------
    // NoOpBroker
    // -----------------------------------------------------------------

    #[test]
    fn noop_broker_returns_not_available() {
        let broker = NoOpBroker::new();
        let session = Session::new([0u8; COOKIE_ID_LEN], vec![]);
        let err = broker
            .request(&session, requested_grant_fs())
            .expect_err("noop must refuse");
        assert!(matches!(err, RequestError::NotAvailable));
    }

    #[test]
    fn noop_broker_is_send_sync() {
        // Compile-time check that NoOpBroker satisfies the Broker
        // trait's Send + Sync bound.
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<NoOpBroker>();
    }

    // -----------------------------------------------------------------
    // EchoBroker
    // -----------------------------------------------------------------

    #[test]
    fn echo_broker_preserves_every_field() {
        let broker = EchoBroker::new(fixed_provenance());
        let session = Session::new([0u8; COOKIE_ID_LEN], vec![]);
        let req = requested_grant_fs();
        let expected_interface = req.interface.clone();
        let expected_resource = req.resource.clone();
        let expected_operations = req.operations.clone();
        let expected_constraints = req.constraints.clone();
        let expected_expires = req.expires_at;

        let grant = broker.request(&session, req).expect("echo must succeed");

        assert_eq!(grant.interface, expected_interface);
        assert_eq!(grant.resource, expected_resource);
        assert_eq!(grant.operations, expected_operations);
        assert_eq!(grant.constraints, expected_constraints);
        assert_eq!(grant.expires_at, expected_expires);
    }

    #[test]
    fn echo_broker_attaches_configured_provenance() {
        let prov = fixed_provenance();
        let broker = EchoBroker::new(prov.clone());
        let session = Session::new([0u8; COOKIE_ID_LEN], vec![]);
        let grant = broker
            .request(&session, requested_grant_fs())
            .expect("echo must succeed");
        assert_eq!(grant.provenance, prov);
    }

    #[test]
    fn echo_broker_ignores_session_content() {
        // EchoBroker is a stub — it does not check authorization.
        // Verify that behaviour explicitly so a future implementation
        // that adds attenuation cannot silently re-purpose this type.
        let broker = EchoBroker::new(fixed_provenance());
        let empty_session = Session::new([0u8; COOKIE_ID_LEN], vec![]);
        let dense_session = Session::new(
            [0u8; COOKIE_ID_LEN],
            vec![EffectiveGrant {
                interface: iface_fs(),
                resource: None,
                operations: vec!["stat".into()],
                constraints: vec![],
                expires_at: None,
                provenance: fixed_provenance(),
                capability_ref: None,
            }],
        );
        let a = broker
            .request(&empty_session, requested_grant_fs())
            .expect("ok");
        let b = broker
            .request(&dense_session, requested_grant_fs())
            .expect("ok");
        assert_eq!(a, b);
    }

    // -----------------------------------------------------------------
    // Serde round-trips
    // -----------------------------------------------------------------

    fn json_roundtrip<T>(value: &T)
    where
        T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
    {
        let json = serde_json::to_string(value).expect("serialize");
        let back: T = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(&back, value, "roundtrip through {json}");
    }

    #[test]
    fn serde_roundtrip_interface_id() {
        json_roundtrip(&iface_fs());
        json_roundtrip(&iface_http());
        json_roundtrip(&InterfaceId::new("fortunecookie", "core", "types", "0.1.0"));
    }

    #[test]
    fn serde_roundtrip_constraint_variants() {
        json_roundtrip(&Constraint::StringValue(
            "fc.http.method".into(),
            "GET".into(),
        ));
        json_roundtrip(&Constraint::BytesValue("fc.token".into(), vec![]));
        json_roundtrip(&Constraint::BytesValue(
            "fc.token".into(),
            vec![0xde, 0xad, 0xbe, 0xef],
        ));
        json_roundtrip(&Constraint::IntegerValue(
            "fc.http.max-bytes".into(),
            i64::MIN,
        ));
        json_roundtrip(&Constraint::IntegerValue(
            "fc.http.max-bytes".into(),
            i64::MAX,
        ));
        json_roundtrip(&Constraint::BooleanValue("fc.fs.read-only".into(), true));
        json_roundtrip(&Constraint::ListStringValue(
            "fc.http.authorities".into(),
            vec!["a.example.com".into(), "b.example.com".into()],
        ));
    }

    #[test]
    fn serde_roundtrip_signer_ref_and_provenance() {
        json_roundtrip(&SignerRef::new("did:web", "auth.example.com"));
        json_roundtrip(&fixed_provenance());

        // Delegation-chain populated case.
        let mut prov = fixed_provenance();
        prov.delegation_chain = Some([0xab; COOKIE_ID_LEN]);
        prov.signers.push(SignerRef::new("spiffe", "spiffe://x/y"));
        json_roundtrip(&prov);
    }

    #[test]
    fn serde_roundtrip_requested_grant() {
        json_roundtrip(&requested_grant_fs());
        json_roundtrip(&RequestedGrant {
            component: [0u8; COOKIE_ID_LEN],
            interface: iface_http(),
            resource: None,
            operations: vec![],
            constraints: vec![],
            expires_at: None,
        });
    }

    #[test]
    fn serde_roundtrip_effective_grant() {
        let grant = EffectiveGrant {
            interface: iface_fs(),
            resource: Some("/var/data".into()),
            operations: vec!["read".into()],
            constraints: vec![Constraint::BooleanValue("fc.fs.read-only".into(), true)],
            expires_at: Some(1_700_000_060),
            provenance: fixed_provenance(),
            capability_ref: None,
        };
        json_roundtrip(&grant);

        // Empty-ish effective grant.
        json_roundtrip(&EffectiveGrant {
            interface: iface_http(),
            resource: None,
            operations: vec![],
            constraints: vec![],
            expires_at: None,
            provenance: fixed_provenance(),
            capability_ref: None,
        });
    }

    #[test]
    fn serde_json_report_shape_is_stable() {
        // A canned assertion so future refactors to Constraint's wire
        // form fail loudly rather than silently reshaping the audit
        // trail.
        let report = EffectiveGrant {
            interface: iface_fs(),
            resource: None,
            operations: vec!["read".into()],
            constraints: vec![Constraint::IntegerValue("fc.fs.max-bytes".into(), 42)],
            expires_at: None,
            provenance: GrantProvenance {
                cookie_id: [0u8; COOKIE_ID_LEN],
                signers: vec![],
                delegation_chain: None,
                issued_at: 0,
            },
            capability_ref: None,
        };
        let value = serde_json::to_value(&report).expect("json value");
        // External tagging with a tuple payload:
        //   {"integer-value": ["fc.fs.max-bytes", 42]}
        let constraint = &value["constraints"][0];
        assert_eq!(
            constraint["integer-value"],
            serde_json::json!(["fc.fs.max-bytes", 42]),
        );
    }

    // FC-0029 §33 hash-bound issuance. EchoBroker inherits the
    // default `Broker::issue_hash_bound` implementation, which
    // delegates to `request` and then decorates the grant with the
    // FC-0029 CapabilityReference derived from the binding.
    #[test]
    fn issue_hash_bound_attaches_capability_ref() {
        use fc_authz_request::{Operation, RequestId, Scope, UseCount};

        let broker = EchoBroker::new(fixed_provenance());
        let session = Session::new([0u8; COOKIE_ID_LEN], vec![]);
        let req = RequestedGrant {
            component: [0u8; COOKIE_ID_LEN],
            interface: iface_fs(),
            resource: None,
            operations: vec!["read".into()],
            constraints: vec![],
            expires_at: None,
        };
        let op = Operation {
            interface: "wasi:filesystem/types@0.2.6".into(),
            method: "read".into(),
            resource: None,
            arguments: b"canonical-args".to_vec(),
        };
        let binding = fc_authz_cap::binding_for(RequestId("R-42".to_string()), &op, 7);

        let grant = broker
            .issue_hash_bound(
                &session,
                req,
                &binding,
                "CAP-42".to_string(),
                Scope::OneShot,
                UseCount::OneShot,
                None,
            )
            .expect("issuance succeeds");

        let cap = grant
            .capability_ref
            .as_ref()
            .expect("capability_ref attached");
        assert_eq!(cap.id, "CAP-42");
        assert_eq!(cap.policy_version, 7);
        // The hash MUST match a fresh derivation from the same op —
        // the binding is what downstream verifiers check.
        assert_eq!(cap.operation_hash, fc_authz_cap::derive_operation_hash(&op));
    }

    // The capability_ref field is additive: pre-FC-0029 grant
    // snapshots that omit it must still deserialize cleanly.
    #[test]
    fn effective_grant_deserializes_without_capability_ref() {
        let payload = serde_json::json!({
            "interface": {
                "namespace": "wasi",
                "package": "filesystem",
                "interface": "types",
                "version": "0.2.6",
            },
            "resource": null,
            "operations": ["read"],
            "constraints": [],
            "expires_at": null,
            "provenance": {
                "cookie_id": vec![0u8; 32],
                "signers": [],
                "delegation_chain": null,
                "issued_at": 0,
            },
        });
        let grant: EffectiveGrant =
            serde_json::from_value(payload).expect("pre-FC-0029 grant deserializes");
        assert!(grant.capability_ref.is_none());
    }
}
