//! Per-`Store` host state.
//!
//! Because the `wasmos:ui/types` import interface has no functions,
//! the host state is (currently) just the capability grant we carry
//! along for audit and diagnostics. Phase 3+ will add resource tables
//! for any host-owned resource types the WIT surface eventually gains.

use crate::capability::CapabilityGrant;

pub struct HostState {
    grant: CapabilityGrant,
}

impl HostState {
    #[must_use]
    pub fn new(grant: CapabilityGrant) -> Self {
        Self { grant }
    }

    #[must_use]
    pub fn grant(&self) -> &CapabilityGrant {
        &self.grant
    }
}
