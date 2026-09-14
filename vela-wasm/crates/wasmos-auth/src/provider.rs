//! [`RuntimeAuth`] trait + [`DevProvider`] reference implementation.
//!
//! The trait is the Rust-side counterpart to the
//! `wasmos:auth/authorization-provider` WIT interface. Every real
//! provider — the Phase-1 dev provider here, the Phase-2
//! `@vela/authz-fortunecookie` bridge, any custom enterprise-policy
//! provider — implements this contract.
//!
//! # DevProvider semantics
//!
//! Per D-016 and `docs/vela-fortunecookie-integration.md`, the in-process
//! `@vela/authz-dev` provider is *permissive by default*: any request
//! that doesn't match a caller-configured policy rule returns
//! `Effect::Allow` with a `dev-default-allow` policy tag. Optional
//! caller-supplied rules — a [`PolicyMap`] mapping `(action, resource)`
//! to `Effect` — layer on developer-safety-net denials.
//!
//! This mirrors the JS-side `@vela/authz-dev` package's semantics so a
//! wasm-component developer working entirely in JS gets the same
//! defaults a Rust axum handler sees.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;

use crate::types::{
    AuthorizationDecision, AuthorizationError, AuthorizationRequest, Authority,
    DelegationConstraints, Effect, Restriction,
};

/// Rust-side counterpart to `wasmos:auth/authorization-provider`.
///
/// - [`Self::authorize`] mirrors the WIT `authorize(request)` function.
///   Returns [`AuthorizationDecision`] (allow/deny + policy id + reason
///   + obligations + optional derived grant) or an
///   [`AuthorizationError`] when the provider cannot decide (unknown
///   principal, unknown resource, malformed request, provider outage).
/// - [`Self::derive`] mirrors the WIT `derive(authority, restriction)`
///   function. Mints a narrower grant from `authority` under
///   `restriction`. The provider MUST verify every present field of
///   `restriction` is a proper narrowing of the source before issuing.
///
/// The trait is `async` because the FortuneCookie / OIDC / Citadel
/// providers all drive I/O (revocation lookups, upstream policy calls);
/// the dev provider trivially satisfies the async signature.
#[async_trait]
pub trait RuntimeAuth: Send + Sync {
    /// Decide whether `request.principal` may perform `request.action`
    /// on `request.resource` in the given `request.context`. Returns a
    /// full decision (including the identifying policy, reason,
    /// obligations, and any derived grant) or an error when a decision
    /// could not be reached.
    async fn authorize(
        &self,
        request: AuthorizationRequest,
    ) -> Result<AuthorizationDecision, AuthorizationError>;

    /// Mint a narrower grant from `authority` under `restriction`. The
    /// derived grant carries the source's `subject` and `issuer`
    /// unchanged; its `delegation_constraints.max_depth` is the source's
    /// minus one (if the source's was `Some`).
    async fn derive(
        &self,
        authority: Authority,
        restriction: Restriction,
    ) -> Result<Authority, AuthorizationError>;
}

/// Shareable handle over a boxed [`RuntimeAuth`] implementation. The
/// session middleware / `require!` macro / route handlers all hold
/// this shape so a runtime can install a provider once and swap
/// implementations at boot without touching the handler surface.
pub type SharedAuth = Arc<dyn RuntimeAuth>;

/// A developer-configured policy rule. Keyed on `(action, resource)`
/// exact match. `deny` rules take precedence over `allow` rules at the
/// same key (see [`DevProvider::authorize`]).
#[derive(Debug, Clone, Default)]
pub struct PolicyMap {
    rules: HashMap<(Arc<str>, Arc<str>), Effect>,
}

impl PolicyMap {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an explicit allow / deny rule for `(action, resource)`. If
    /// a rule already exists at the same key, the last-writer wins.
    /// Chaining-style so tests can build the map inline.
    #[must_use]
    pub fn with_rule(
        mut self,
        action: impl Into<Arc<str>>,
        resource: impl Into<Arc<str>>,
        effect: Effect,
    ) -> Self {
        self.rules.insert((action.into(), resource.into()), effect);
        self
    }

    /// Look up the rule for `(action, resource)`. `None` = no rule; the
    /// dev provider's permissive default applies.
    #[must_use]
    pub fn lookup(&self, action: &str, resource: &str) -> Option<Effect> {
        self.rules
            .iter()
            .find_map(|((a, r), e)| (a.as_ref() == action && r.as_ref() == resource).then_some(*e))
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }
}

/// In-process `@vela/authz-dev`-equivalent provider.
///
/// Permissive-by-default per D-016 and
/// `docs/vela-fortunecookie-integration.md`. Developer-safety-net
/// denials via an optional [`PolicyMap`]. Not appropriate for
/// production use — the WIT `authority` doc-comment notes providers
/// SHOULD refuse to issue non-expiring / audience-unbound grants
/// outside the dev provider, and this one does neither.
///
/// The permissive default matches the sibling `AllowAll` capability
/// checker in `wasmos-ui-runtime-core::capability` — the two are
/// deliberately paired so a developer running a Phase-1 app sees
/// consistent allow-by-default semantics at both the mount-time (D-013)
/// and the route/component/state/data (D-015) boundaries.
#[derive(Debug, Clone, Default)]
pub struct DevProvider {
    policy: PolicyMap,
}

impl DevProvider {
    /// Build a fresh dev provider — no explicit rules, permissive.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Install a caller-supplied policy map. Chaining-style.
    #[must_use]
    pub fn with_policy(mut self, policy: PolicyMap) -> Self {
        self.policy = policy;
        self
    }
}

#[async_trait]
impl RuntimeAuth for DevProvider {
    async fn authorize(
        &self,
        request: AuthorizationRequest,
    ) -> Result<AuthorizationDecision, AuthorizationError> {
        match self.policy.lookup(&request.action, &request.resource) {
            Some(Effect::Deny) => Ok(AuthorizationDecision::deny(
                "dev-policy-deny",
                format!(
                    "developer policy denied action {:?} on resource {:?}",
                    request.action, request.resource
                ),
            )),
            Some(Effect::Allow) => Ok(AuthorizationDecision::allow(
                "dev-policy-allow",
                format!(
                    "developer policy allowed action {:?} on resource {:?}",
                    request.action, request.resource
                ),
            )),
            None => Ok(AuthorizationDecision::allow(
                "dev-default-allow",
                "no policy rule matched; dev provider is permissive by default",
            )),
        }
    }

    async fn derive(
        &self,
        authority: Authority,
        restriction: Restriction,
    ) -> Result<Authority, AuthorizationError> {
        derive_impl(&authority, &restriction)
    }
}

/// Public wrapper around [`derive_impl`] so downstream providers
/// (`wasmos-policy::PolicyProvider`, future `@vela/authz-fortunecookie`
/// wiring) can honor the same delegation-constraint contract without
/// re-implementing it. Kept as a thin re-export so the internal impl
/// stays crate-private.
pub fn derive_impl_public(
    authority: &Authority,
    restriction: &Restriction,
) -> Result<Authority, AuthorizationError> {
    derive_impl(authority, restriction)
}

/// Shared `derive` logic: enforces the delegation-constraint
/// contract from the WIT doc-comment (delegable flag, depth,
/// audience allow-list, `attenuation-only`, tighter expiry). Kept
/// public-in-crate so tests can drive it directly without going
/// through the async trait.
pub(crate) fn derive_impl(
    authority: &Authority,
    restriction: &Restriction,
) -> Result<Authority, AuthorizationError> {
    let dc = &authority.delegation_constraints;
    if !dc.delegable {
        return Err(AuthorizationError::DelegationRefused(
            "source grant's delegation_constraints.delegable is false".into(),
        ));
    }
    if matches!(dc.max_depth, Some(0)) {
        return Err(AuthorizationError::DelegationRefused(
            "source grant's delegation_constraints.max_depth is 0".into(),
        ));
    }
    // Expiry must be at or before the source's own expires_at and any
    // delegation-constraint max.
    if let Some(new_exp) = restriction.expires_at {
        if let Some(src_exp) = authority.expires_at {
            if new_exp > src_exp {
                return Err(AuthorizationError::DelegationRefused(
                    "restriction.expires_at exceeds source.expires_at".into(),
                ));
            }
        }
        if let Some(max_exp) = dc.max_expires_at {
            if new_exp > max_exp {
                return Err(AuthorizationError::DelegationRefused(
                    "restriction.expires_at exceeds delegation_constraints.max_expires_at".into(),
                ));
            }
        }
    }
    // Audience must be in the source's allowed_audiences if set.
    if let (Some(aud), Some(allow)) = (
        restriction.audience.as_ref(),
        dc.allowed_audiences.as_ref(),
    ) {
        if !allow.iter().any(|a| a.as_ref() == aud.as_ref()) {
            return Err(AuthorizationError::DelegationRefused(
                "restriction.audience not in delegation_constraints.allowed_audiences".into(),
            ));
        }
    }
    // Under attenuation_only, every present field must strictly narrow
    // (i.e. differ from the source).
    if dc.attenuation_only {
        let same_as_source = restriction.resource.as_ref().is_none_or(|r| r.as_ref() == authority.resource.as_ref())
            && restriction.operation.as_ref().is_none_or(|o| o.as_ref() == authority.operation.as_ref())
            && restriction.scope.as_ref().is_none_or(|s| {
                authority.scope.as_ref().is_some_and(|src| src.as_ref() == s.as_ref())
            });
        // Under attenuation_only the derived grant must be a proper
        // subset — at least one field has to actually narrow.
        let no_effective_narrowing = restriction.resource.is_none()
            && restriction.operation.is_none()
            && restriction.scope.is_none()
            && restriction.expires_at.is_none()
            && restriction.audience.is_none()
            && restriction.additional_caveats.is_empty();
        if same_as_source && no_effective_narrowing {
            return Err(AuthorizationError::DelegationRefused(
                "attenuation_only requires a strictly narrower grant".into(),
            ));
        }
    }

    let mut derived = authority.clone();
    if let Some(r) = restriction.resource.as_ref() {
        derived.resource = r.clone();
    }
    if let Some(o) = restriction.operation.as_ref() {
        derived.operation = o.clone();
    }
    if restriction.scope.is_some() {
        derived.scope = restriction.scope.clone();
    }
    if let Some(exp) = restriction.expires_at {
        derived.expires_at = Some(exp);
    }
    if restriction.audience.is_some() {
        derived.audience = restriction.audience.clone();
    }
    // Layer additional caveats on top of the source's.
    derived.caveats.extend(restriction.additional_caveats.iter().cloned());
    // Decrement depth if capped.
    if let Some(d) = derived.delegation_constraints.max_depth {
        derived.delegation_constraints.max_depth = Some(d.saturating_sub(1));
    }
    Ok(derived)
}

/// Convenience adapter: build an [`Authority`] from D-013's mount-time
/// [`wasmos_ui_runtime_core::capability::CapabilityGrant`]-equivalent
/// fields. Not a direct `From` impl to keep this crate free of a hard
/// dep on `wasmos-ui-runtime-core`; the caller passes the relevant
/// fields.
///
/// Per D-016 §"Consequences": `CapabilityGrant` is a proper subset of
/// the FortuneCookie grant shape — this converter shows the field
/// mapping.
#[must_use]
pub fn authority_from_capability_grant(
    id: &str,
    audience: &str,
    expires_at_ms: Option<u64>,
    projection_scope: &[Arc<str>],
) -> Authority {
    // `projection_scope` is a list; the WIT `scope` field is a single
    // string. When multiple projections are allowed we join with `,`
    // — the dev provider treats the whole string opaquely. When it's a
    // single entry, `scope` reads like the D-013 mount-time surface
    // expects.
    let scope = match projection_scope {
        [] => None,
        [one] => Some(one.clone()),
        many => Some(Arc::<str>::from(
            many.iter().map(std::convert::AsRef::as_ref).collect::<Vec<_>>().join(","),
        )),
    };
    Authority {
        subject: Arc::from(audience),
        resource: Arc::from(id),
        operation: Arc::from("mount"),
        scope,
        expires_at: expires_at_ms,
        delegation_constraints: DelegationConstraints::permissive(),
        issuer: Arc::from("d013:mount-time"),
        audience: Some(Arc::from(audience)),
        revocation_id: Arc::from(id),
        provenance: Some(Arc::from("wasmos-ui-runtime-core::CapabilityGrant")),
        caveats: Vec::new(),
    }
}
