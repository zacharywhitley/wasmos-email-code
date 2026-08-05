//! Mount-time capability check.
//!
//! Phase 1/2 expose only the entry point — an `AllowAll` implementation
//! ships as the default. Phase 3+ will inspect component identity,
//! parameter values, and continuation descriptors before granting.
//!
//! The Phase-3 scope (checker inputs, grant enrichment, code paths that
//! grow) is tracked as a first-class roadmap entry in `PLAN.md §14.2`
//! rather than living only in these comments.

use std::sync::Arc;

use crate::bindings::exports::wasmos::ui::reactive_view::MountRequest;
use crate::error::DenialReason;

/// Opaque grant returned by a successful `check_mount`. Phase 1/2 only
/// carries a display id; Phase 3+ will bundle audience, expiry, and any
/// per-projection scope (see `PLAN.md §14.2`).
#[derive(Debug, Clone)]
pub struct CapabilityGrant {
    id: Arc<str>,
}

impl CapabilityGrant {
    #[must_use]
    pub fn new(id: impl Into<Arc<str>>) -> Self {
        Self { id: id.into() }
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }
}

/// Mount-time gate. Called once per `UiRuntime::mount` or
/// `SsrRuntime::render`. Runtime forwards the returned grant into the
/// session record (or the render actor's HostState) so subsequent
/// audit records carry it.
pub trait CapabilityChecker: Send + Sync {
    fn check_mount(&self, req: &MountRequest) -> Result<CapabilityGrant, DenialReason>;
}

/// Default checker: accepts every mount request. Convenient for the
/// counter example and for tests; NOT appropriate for production use
/// once Phase 3's policy layer lands (see `PLAN.md §14.2`).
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
