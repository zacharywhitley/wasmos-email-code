//! Mount-time capability check.
//!
//! Phase 3 enrichment lands in two steps: this commit grows the
//! [`CapabilityGrant`] so audience, expiry, and per-projection scope
//! ride alongside the display id, and switches the [`DenialReason`]
//! surface to a structured enum so audit sinks and the SDK can
//! pattern-match without parsing strings. A follow-up commit
//! introduces a realistic checker (`ParameterSchemaChecker`) that
//! actually refuses along those axes; the runtime's own enforcement
//! of the grant fields lands in a third commit. `AllowAll` stays
//! trivially permissive throughout the enrichment.
//!
//! See D-013 in `docs/decisions.md` for the mount-time check contract.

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
/// grant's fields on top of the checker's decision (see D-013): the
/// checker mints a grant and walks away; the runtime is the sole
/// authority that re-inspects the grant on every authorised operation.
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
