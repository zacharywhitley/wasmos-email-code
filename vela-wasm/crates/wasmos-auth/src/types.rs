//! In-process peer of the `wasmos:auth` WIT records.
//!
//! Every type here mirrors — field-for-field, variant-for-variant — the
//! shapes in `wit/deps/wasmos-auth/identity.wit` and
//! `wit/deps/wasmos-auth/authorization-provider.wit`. When the eventual
//! wasm-hosted provider lands, the host shim between this crate and the
//! WIT boundary is a mechanical field mapping; any divergence here
//! breaks that. Keep it 1:1.
//!
//! Naming: WIT kebab-case → Rust snake_case for field names; WIT
//! variants keep their WIT tag as the enum discriminant name.
//! `principal` — the WIT record — becomes [`PrincipalRecord`] in this
//! module so it doesn't collide with the axum-extractor type
//! [`super::extractor::Principal`] callers see.

use std::sync::Arc;

/// The kind of a `principal`. See `identity.wit#principal-kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrincipalKind {
    /// A human authenticated via one of the interactive flows.
    HumanUser,
    /// A background service or daemon acting on its own behalf.
    Service,
    /// A hardware device (client cert, TPM-bound key, …).
    Device,
    /// A first-class application identity.
    Application,
    /// A workload identity — a scheduled task, migrated instance, ….
    Workload,
    /// A principal acting on behalf of another via a delegated grant.
    DelegatedAgent,
}

/// One claim about a principal. See `identity.wit#principal-claim`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PrincipalClaim {
    pub uri: Arc<str>,
    pub value: Arc<str>,
}

/// An authenticated identity. See `identity.wit#principal`.
///
/// Named [`PrincipalRecord`] here so the axum-extractor type
/// [`super::extractor::Principal`] can keep the ergonomic name.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PrincipalRecord {
    /// Provider-scoped opaque identifier. Unique within `issuer`, not
    /// globally. Callers that need a globally unique key use
    /// `(issuer, id)`.
    pub id: Arc<str>,
    pub kind: PrincipalKind,
    pub issuer: Arc<str>,
    /// `None` = the flow did not request claims. `Some(vec![])` = the
    /// flow requested claims but the provider returned none. Per D-016
    /// §"Authority is separate from identity profile data".
    pub claims: Option<Vec<PrincipalClaim>>,
}

impl PrincipalRecord {
    /// Build a `PrincipalRecord` with no claims — the common case for
    /// flows that don't request identity profile data.
    #[must_use]
    pub fn new(
        id: impl Into<Arc<str>>,
        kind: PrincipalKind,
        issuer: impl Into<Arc<str>>,
    ) -> Self {
        Self {
            id: id.into(),
            kind,
            issuer: issuer.into(),
            claims: None,
        }
    }

    /// The globally-unique key for this principal — `(issuer, id)`.
    #[must_use]
    pub fn global_id(&self) -> (&str, &str) {
        (&self.issuer, &self.id)
    }
}

/// A request to authenticate. See `identity.wit#auth-request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthRequest {
    pub method: Arc<str>,
    pub payload: Vec<u8>,
}

/// Why an authentication attempt failed. See `identity.wit#auth-error`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    /// The presented credential did not verify.
    #[error("invalid credentials: {0}")]
    InvalidCredentials(String),
    /// The credential verified but names a principal the provider does
    /// not recognize.
    #[error("unknown principal: {0}")]
    UnknownPrincipal(String),
    /// The credential is well-formed and names a known principal but
    /// has expired.
    #[error("expired: {0}")]
    Expired(String),
    /// The credential was explicitly revoked. Callers MUST NOT
    /// auto-refresh — the revocation is authoritative.
    #[error("revoked: {0}")]
    Revoked(String),
    /// The method is not implemented by this provider.
    #[error("unsupported method: {0}")]
    UnsupportedMethod(String),
    /// The provider itself is unreachable. Callers may retry.
    #[error("provider unavailable: {0}")]
    ProviderUnavailable(String),
    /// The operation requires an authenticated caller and none is
    /// present.
    #[error("not authenticated")]
    NotAuthenticated,
    /// Diagnostic string. New recurring shapes SHOULD get their own
    /// variant.
    #[error("internal: {0}")]
    Internal(String),
}

// ---------------------------------------------------------------------
// authorization-provider
// ---------------------------------------------------------------------

/// Delegation constraints. See
/// `authorization-provider.wit#delegation-constraints`.
///
/// Shipped from day one even though runtime enforcement of delegation
/// lands with Citadel in Phase 3. Retrofitting delegation into a
/// capability model that never planned for it is architectural pain
/// (D-015 + D-016 closed alternatives).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DelegationConstraints {
    pub delegable: bool,
    pub attenuation_only: bool,
    pub max_depth: Option<u32>,
    pub allowed_audiences: Option<Vec<Arc<str>>>,
    pub max_expires_at: Option<u64>,
}

impl DelegationConstraints {
    /// The permissive default the dev provider stamps on grants —
    /// `delegable = true`, no depth or audience restrictions.
    #[must_use]
    pub fn permissive() -> Self {
        Self {
            delegable: true,
            attenuation_only: false,
            max_depth: None,
            allowed_audiences: None,
            max_expires_at: None,
        }
    }

    /// The closed default a production provider stamps when the caller
    /// hasn't opted into delegation — `delegable = false`.
    #[must_use]
    pub fn none() -> Self {
        Self {
            delegable: false,
            attenuation_only: true,
            max_depth: Some(0),
            allowed_audiences: None,
            max_expires_at: None,
        }
    }
}

/// One free-form caveat. See `authorization-provider.wit#caveat`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Caveat {
    pub key: Arc<str>,
    pub value: Arc<str>,
}

/// A grant of authority. See `authorization-provider.wit#authority`.
///
/// The FortuneCookie grant shape as of D-015 + D-016. Also a superset
/// of D-013's `CapabilityGrant`
/// (`crates/wasmos-ui-runtime-core/src/capability.rs`) — see the
/// `From<CapabilityGrant>`-shaped conversion in
/// [`super::provider::authority_from_capability_grant`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Authority {
    pub subject: Arc<str>,
    pub resource: Arc<str>,
    pub operation: Arc<str>,
    pub scope: Option<Arc<str>>,
    pub expires_at: Option<u64>,
    pub delegation_constraints: DelegationConstraints,
    pub issuer: Arc<str>,
    pub audience: Option<Arc<str>>,
    pub revocation_id: Arc<str>,
    pub provenance: Option<Arc<str>>,
    pub caveats: Vec<Caveat>,
}

impl Authority {
    /// Build a permissive dev-provider authority — delegable, no
    /// expiry, no caveats, anonymous audience. Not appropriate for a
    /// production provider (which SHOULD refuse to issue
    /// audience-unbound or non-expiring grants per the WIT doc).
    #[must_use]
    pub fn dev(
        subject: impl Into<Arc<str>>,
        resource: impl Into<Arc<str>>,
        operation: impl Into<Arc<str>>,
        revocation_id: impl Into<Arc<str>>,
    ) -> Self {
        Self {
            subject: subject.into(),
            resource: resource.into(),
            operation: operation.into(),
            scope: None,
            expires_at: None,
            delegation_constraints: DelegationConstraints::permissive(),
            issuer: Arc::from("vela:authz-dev"),
            audience: None,
            revocation_id: revocation_id.into(),
            provenance: None,
            caveats: Vec::new(),
        }
    }
}

/// One entry in an authorization request's `context` map. See
/// `authorization-provider.wit#context-entry`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ContextEntry {
    pub key: Arc<str>,
    pub value: Arc<str>,
}

/// A request to authorize `action` on `resource` by `principal`. See
/// `authorization-provider.wit#authorization-request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizationRequest {
    pub principal: PrincipalRecord,
    pub action: Arc<str>,
    pub resource: Arc<str>,
    pub context: Vec<ContextEntry>,
}

impl AuthorizationRequest {
    /// Build a bare request — no context. Callers that need context
    /// entries push onto `req.context` after construction.
    #[must_use]
    pub fn new(
        principal: PrincipalRecord,
        action: impl Into<Arc<str>>,
        resource: impl Into<Arc<str>>,
    ) -> Self {
        Self {
            principal,
            action: action.into(),
            resource: resource.into(),
            context: Vec::new(),
        }
    }
}

/// The two possible outcomes of an authorization decision. See
/// `authorization-provider.wit#effect`. Kept as an explicit enum
/// (rather than `Result<Allow, Deny>`) because `Deny` is a first-class
/// decision the caller records for audit — not an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effect {
    Allow,
    Deny,
}

/// One obligation attached to a decision. See
/// `authorization-provider.wit#obligation`.
///
/// Callers that receive an obligation key they do not understand MUST
/// fail closed — refuse the operation — rather than silently dropping
/// the obligation. Per D-015 §"Policy model".
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Obligation {
    pub key: Arc<str>,
    pub value: Arc<str>,
}

/// The result of an authorization decision. See
/// `authorization-provider.wit#authorization-decision`.
///
/// Explainable and auditable — carries not just `effect` but the
/// identifying `policy`, a human-readable `reason`, any `obligations`
/// the caller must honor, and (optionally) the derived `grant` the
/// caller may present downstream.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AuthorizationDecision {
    pub effect: Effect,
    pub policy: Arc<str>,
    pub reason: Arc<str>,
    pub obligations: Vec<Obligation>,
    pub grant: Option<Authority>,
}

impl AuthorizationDecision {
    /// Build a bare `allow` — no obligations, no derived grant. The
    /// dev provider uses this shape for its permissive default.
    #[must_use]
    pub fn allow(policy: impl Into<Arc<str>>, reason: impl Into<Arc<str>>) -> Self {
        Self {
            effect: Effect::Allow,
            policy: policy.into(),
            reason: reason.into(),
            obligations: Vec::new(),
            grant: None,
        }
    }

    /// Build a bare `deny` — no obligations, no grant.
    #[must_use]
    pub fn deny(policy: impl Into<Arc<str>>, reason: impl Into<Arc<str>>) -> Self {
        Self {
            effect: Effect::Deny,
            policy: policy.into(),
            reason: reason.into(),
            obligations: Vec::new(),
            grant: None,
        }
    }

    /// True iff `effect == Allow`.
    #[must_use]
    pub fn is_allow(&self) -> bool {
        matches!(self.effect, Effect::Allow)
    }
}

/// Attenuation constraints for `derive`. See
/// `authorization-provider.wit#restriction`. Each present field
/// narrows the corresponding field on the source `authority`; `None`
/// fields inherit unchanged.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Restriction {
    pub resource: Option<Arc<str>>,
    pub operation: Option<Arc<str>>,
    pub scope: Option<Arc<str>>,
    pub expires_at: Option<u64>,
    pub audience: Option<Arc<str>>,
    pub additional_caveats: Vec<Caveat>,
}

/// Why an authorization call failed to reach a decision. See
/// `authorization-provider.wit#authorization-error`. Distinct from
/// [`Effect::Deny`] — a `Deny` IS a decision; an `AuthorizationError`
/// means the provider could not decide.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthorizationError {
    #[error("unknown principal: {0}")]
    UnknownPrincipal(String),
    #[error("unknown resource: {0}")]
    UnknownResource(String),
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("delegation refused: {0}")]
    DelegationRefused(String),
    #[error("provider unavailable: {0}")]
    ProviderUnavailable(String),
    #[error("internal: {0}")]
    Internal(String),
}
