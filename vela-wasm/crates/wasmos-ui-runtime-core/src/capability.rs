//! Mount-time capability check.
//!
//! Phase 3 lands here: the checker inspects component identity, mount
//! parameters, and the continuation descriptor and produces an enriched
//! [`CapabilityGrant`] carrying audience, expiry, and per-projection
//! scope. The runtime layer honours those fields at mount and at every
//! subsequent command dispatch (`crates/wasmos-ui-runtime/src/session.rs`).
//!
//! `AllowAll` still ships as the default and stays trivially permissive
//! — every existing example and every browser test opts into the
//! default, so the enrichment is additive.
//!
//! See D-013 in `docs/decisions.md` for the mount-time check contract
//! and the follows-from relationship with D-006's instance-name
//! authority.

use std::sync::Arc;
use std::time::Instant;

use crate::bindings::exports::wasmos::ui::reactive_view::MountRequest;
use crate::error::DenialReason;

/// Opaque grant returned by a successful [`CapabilityChecker::check_mount`].
///
/// The grant carries every fact the runtime needs to enforce the
/// capability during the session — after `check_mount` returns, the
/// checker itself is out of the loop. The runtime re-inspects the
/// grant at mount ([`allows_projection`], [`is_expired`]) and at every
/// command dispatch ([`is_expired`]) so a grant whose expiry has passed
/// stops honouring commands even mid-session.
///
/// Grants are cheap to clone (every owned field is `Arc`-wrapped or a
/// copy type); the session actor holds one clone per session, the
/// runtime's `SessionRecord` holds another, and every audit event that
/// records `grant.id()` copies the id string.
///
/// [`allows_projection`]: CapabilityGrant::allows_projection
/// [`is_expired`]: CapabilityGrant::is_expired
#[derive(Debug, Clone)]
pub struct CapabilityGrant {
    id: Arc<str>,
    audience: Arc<str>,
    expires_at: Option<Instant>,
    projection_scope: Vec<Arc<str>>,
}

impl CapabilityGrant {
    /// Construct a fresh grant with the given id. Defaults to:
    /// - audience: `"anonymous"` (Phase 1/2 caller identity is not
    ///   wired through the runtime API);
    /// - expiry: `None` (never expires);
    /// - projection scope: empty (every projection allowed).
    ///
    /// Chain the `with_*` builders below to tighten each dimension.
    #[must_use]
    pub fn new(id: impl Into<Arc<str>>) -> Self {
        Self {
            id: id.into(),
            audience: Arc::from("anonymous"),
            expires_at: None,
            projection_scope: Vec::new(),
        }
    }

    /// Set the audience the grant was issued to. A Phase-3 checker
    /// inspects a caller-side auth token before it calls this — the
    /// runtime treats the audience as opaque and consults it only via
    /// [`audience`].
    ///
    /// [`audience`]: CapabilityGrant::audience
    #[must_use]
    pub fn with_audience(mut self, audience: impl Into<Arc<str>>) -> Self {
        self.audience = audience.into();
        self
    }

    /// Set the grant's absolute expiry instant. Once `Instant::now()`
    /// passes this point every mount / command dispatch on the grant
    /// is refused with `DenialReason::Expired`.
    #[must_use]
    pub fn with_expiry(mut self, at: Instant) -> Self {
        self.expires_at = Some(at);
        self
    }

    /// Restrict the projections this grant covers to the given
    /// allow-list. Empty (the default) means "all projections". A
    /// non-empty list refuses any mount whose `req.projection` is
    /// outside the list with
    /// `DenialReason::ProjectionOutOfScope`.
    #[must_use]
    pub fn with_projection_scope<I, S>(mut self, projections: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<Arc<str>>,
    {
        self.projection_scope = projections.into_iter().map(Into::into).collect();
        self
    }

    /// Display id — the shape callers see in audit records.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The audience the grant was issued to. `"anonymous"` under the
    /// Phase 1/2 default; a Phase-3 checker sets it from an inspected
    /// auth token.
    #[must_use]
    pub fn audience(&self) -> &str {
        &self.audience
    }

    /// Absolute expiry instant, if any. `None` means "never expires".
    #[must_use]
    pub fn expires_at(&self) -> Option<Instant> {
        self.expires_at
    }

    /// True iff the grant's expiry is set and lies in the past
    /// relative to `Instant::now()`. A grant with no expiry is never
    /// expired.
    #[must_use]
    pub fn is_expired(&self) -> bool {
        self.is_expired_at(Instant::now())
    }

    /// True iff the grant's expiry is set and lies at or before
    /// `now`. Available so tests can pin a synthetic clock without
    /// touching wall time.
    #[must_use]
    pub fn is_expired_at(&self, now: Instant) -> bool {
        matches!(self.expires_at, Some(exp) if exp <= now)
    }

    /// The grant's projection allow-list. Empty means "all
    /// projections allowed".
    #[must_use]
    pub fn projection_scope(&self) -> &[Arc<str>] {
        &self.projection_scope
    }

    /// True iff the given projection name is allowed by the grant.
    /// Empty scope trivially allows every projection.
    #[must_use]
    pub fn allows_projection(&self, projection: &str) -> bool {
        self.projection_scope.is_empty()
            || self
                .projection_scope
                .iter()
                .any(|p| p.as_ref() == projection)
    }
}

/// Mount-time gate. Called once per `UiRuntime::mount` /
/// `SsrRuntime::render` before the wasm component is loaded.
///
/// The checker inspects the full [`MountRequest`] — component ident,
/// projection name, mount parameters, continuation descriptor,
/// instance-name — and produces a [`CapabilityGrant`] on success or a
/// structured [`DenialReason`] on refusal. The runtime enforces the
/// grant's fields on top of the checker's decision:
///
/// - **Projection scope** — after `check_mount` returns, the runtime
///   verifies `grant.allows_projection(&req.projection)`. A checker
///   that scopes a grant to `["counter"]` will find a `terminal` mount
///   refused with `DenialReason::ProjectionOutOfScope` even though the
///   checker itself didn't say so.
/// - **Expiry** — the runtime verifies `!grant.is_expired()` at mount
///   and at every subsequent command dispatch. A checker that grants a
///   30-second window finds the session's commands rejected with
///   `code = "authority-expired"` once the window closes, without a
///   revocation channel between the checker and the session actor.
///
/// This split lets a Phase-3 checker mint a grant and hand it off; the
/// runtime is the one authority that re-inspects the grant on every
/// authorised operation. See D-013.
pub trait CapabilityChecker: Send + Sync {
    fn check_mount(&self, req: &MountRequest) -> Result<CapabilityGrant, DenialReason>;
}

/// Default checker: accepts every mount request. Convenient for the
/// counter example and for tests; NOT appropriate for production use
/// once Phase 3's policy layer is wired end-to-end. Every existing
/// browser example and the `wasmos-ui-runtime` integration tests opt
/// into this default so the enrichment stays additive.
#[derive(Debug, Default, Clone, Copy)]
pub struct AllowAll;

impl CapabilityChecker for AllowAll {
    fn check_mount(&self, req: &MountRequest) -> Result<CapabilityGrant, DenialReason> {
        Ok(CapabilityGrant::new(format!(
            "allow-all:{}:{}",
            req.component, req.projection
        )))
    }
}

/// A realistic sample checker.
///
/// Given a set of allowed parameter keys and an optional per-key
/// validator, the checker accepts mounts whose parameters are all
/// known and pass their validator; otherwise it refuses with
/// `DenialReason::UnknownParameter` or
/// `DenialReason::InvalidParameterValue`. It also gates continuation
/// descriptors — if a caller-supplied `continuation` doesn't match any
/// entry in `allowed_continuations`, the checker refuses with
/// `DenialReason::ContinuationVerificationFailed`.
///
/// The projection allow-list on the grant is passed through unchanged:
/// the runtime enforces it on top per the trait doc-comment.
///
/// Not intended as the production policy — a real Phase-3 checker
/// inspects a signed auth token, a component-identity envelope, and
/// (once Phase 4 lands) a wasmos-continuity descriptor. This is the
/// smallest realistic checker that exercises every denial path so
/// downstream code and tests have a something-that-actually-refuses to
/// point at.
pub struct ParameterSchemaChecker {
    /// Allowed parameter names. Unknown keys refuse with
    /// `DenialReason::UnknownParameter`.
    allowed_parameters: Vec<Arc<str>>,
    /// Continuation descriptors the checker accepts verbatim. Empty
    /// means "reject every continuation". `None`-continuation (fresh
    /// mount) is always allowed regardless of this list.
    allowed_continuations: Vec<Arc<str>>,
    /// Projection allow-list stamped onto every grant this checker
    /// produces. Empty means "all projections" per
    /// [`CapabilityGrant::allows_projection`].
    projection_scope: Vec<Arc<str>>,
    /// Grant's audience — stamped onto every issued grant.
    audience: Arc<str>,
    /// Grant's expiry — stamped onto every issued grant. `None` means
    /// grants never expire.
    expires_at: Option<Instant>,
    /// Optional per-key validator. Called after the key is known to
    /// be in `allowed_parameters`. Returns `Err(reason)` to reject the
    /// value with `DenialReason::InvalidParameterValue`.
    #[allow(clippy::type_complexity)]
    validator: Option<Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>>,
}

impl ParameterSchemaChecker {
    /// Start a fresh checker. Defaults: no allowed parameters (so any
    /// non-empty parameter list is refused), no allowed continuations,
    /// empty projection scope (all allowed), anonymous audience, no
    /// expiry. Chain the builders below to configure.
    #[must_use]
    pub fn new() -> Self {
        Self {
            allowed_parameters: Vec::new(),
            allowed_continuations: Vec::new(),
            projection_scope: Vec::new(),
            audience: Arc::from("anonymous"),
            expires_at: None,
            validator: None,
        }
    }

    #[must_use]
    pub fn with_allowed_parameters<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<Arc<str>>,
    {
        self.allowed_parameters = names.into_iter().map(Into::into).collect();
        self
    }

    #[must_use]
    pub fn with_allowed_continuations<I, S>(mut self, descriptors: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<Arc<str>>,
    {
        self.allowed_continuations = descriptors.into_iter().map(Into::into).collect();
        self
    }

    #[must_use]
    pub fn with_projection_scope<I, S>(mut self, projections: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<Arc<str>>,
    {
        self.projection_scope = projections.into_iter().map(Into::into).collect();
        self
    }

    #[must_use]
    pub fn with_audience(mut self, audience: impl Into<Arc<str>>) -> Self {
        self.audience = audience.into();
        self
    }

    #[must_use]
    pub fn with_expiry(mut self, at: Instant) -> Self {
        self.expires_at = Some(at);
        self
    }

    #[must_use]
    pub fn with_validator<F>(mut self, validator: F) -> Self
    where
        F: Fn(&str, &str) -> Result<(), String> + Send + Sync + 'static,
    {
        self.validator = Some(Arc::new(validator));
        self
    }
}

impl Default for ParameterSchemaChecker {
    fn default() -> Self {
        Self::new()
    }
}

impl CapabilityChecker for ParameterSchemaChecker {
    fn check_mount(&self, req: &MountRequest) -> Result<CapabilityGrant, DenialReason> {
        // Parameter-key schema check.
        for p in &req.parameters {
            let known = self
                .allowed_parameters
                .iter()
                .any(|k| k.as_ref() == p.name.as_str());
            if !known {
                return Err(DenialReason::UnknownParameter {
                    name: p.name.clone(),
                });
            }
            if let Some(v) = &self.validator {
                if let Err(reason) = v(&p.name, &p.value) {
                    return Err(DenialReason::InvalidParameterValue {
                        name: p.name.clone(),
                        reason,
                    });
                }
            }
        }

        // Continuation-descriptor gate.
        if let Some(desc) = req.continuation.as_deref() {
            let known = self
                .allowed_continuations
                .iter()
                .any(|d| d.as_ref() == desc);
            if !known {
                return Err(DenialReason::ContinuationVerificationFailed {
                    reason: format!("descriptor {desc:?} not in allow-list"),
                });
            }
        }

        let mut grant = CapabilityGrant::new(format!(
            "schema:{}:{}",
            req.component, req.projection
        ))
        .with_audience(self.audience.clone())
        .with_projection_scope(self.projection_scope.iter().cloned());
        if let Some(exp) = self.expires_at {
            grant = grant.with_expiry(exp);
        }
        Ok(grant)
    }
}

pub type SharedChecker = Arc<dyn CapabilityChecker>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn empty_scope_allows_every_projection() {
        let g = CapabilityGrant::new("g");
        assert!(g.allows_projection("counter"));
        assert!(g.allows_projection("terminal"));
    }

    #[test]
    fn non_empty_scope_gates_projection() {
        let g = CapabilityGrant::new("g")
            .with_projection_scope(vec!["counter".to_string()]);
        assert!(g.allows_projection("counter"));
        assert!(!g.allows_projection("terminal"));
    }

    #[test]
    fn expiry_gates_grant() {
        let past = Instant::now() - Duration::from_secs(1);
        let g = CapabilityGrant::new("g").with_expiry(past);
        assert!(g.is_expired());

        let future = Instant::now() + Duration::from_secs(60);
        let g = CapabilityGrant::new("g").with_expiry(future);
        assert!(!g.is_expired());
    }

    #[test]
    fn default_grant_never_expires() {
        assert!(!CapabilityGrant::new("g").is_expired());
    }
}
