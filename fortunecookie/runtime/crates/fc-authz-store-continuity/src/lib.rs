//! FC-0029 §45 Stage 5 — Continuity-backed [`AuthorizationStore`].
//!
//! This crate exists so downstream callers can name the type in
//! their store selection (e.g. `Arc<dyn AuthorizationStore> =
//! ContinuityAuthorizationStore::new(driver)`) without compiling in
//! the Continuity dependency graph unconditionally.
//!
//! # Feature `continuity`
//!
//! Off by default. When off, [`ContinuityAuthorizationStore`] is a
//! zero-sized struct whose only constructor panics; the
//! [`AuthorizationStore`] trait impl unconditionally returns
//! [`StoreError::Backend`] with the "requires `continuity` feature"
//! message. Standalone FortuneCookie builds compile without adding
//! `wasmos-continuity` to the workspace.
//!
//! When on (`fc-authz-store-continuity/continuity`), the crate wires
//! in the real backend. Since wasm-continuity lives in a separate
//! workspace at `wasmos/wasm-continuity/`, that flag is only
//! meaningful inside the wasmos umbrella build where the two
//! workspaces are unified via a path dep or a git dep — deferred
//! until that integration lands.

use fc_authz_request::{
    AuthorizationEvent, AuthorizationOutcome, OperationHash, Provenance, RequestId, RequestSnapshot,
    RequestState, Requirement, RequirementId, SatisfiedValue,
};
use fc_authz_store::{AuthorizationStore, StoreError};

/// Continuity-backed [`AuthorizationStore`]. See crate-level docs.
///
/// The type is intentionally opaque — construction goes through
/// [`ContinuityAuthorizationStore::new`] so a future backing
/// swap can preserve source compatibility.
pub struct ContinuityAuthorizationStore {
    // Zero-sized without the `continuity` feature; when enabled, a
    // future landing swaps in the real driver handle.
    _private: (),
}

impl ContinuityAuthorizationStore {
    /// Construct a store. Panics without the `continuity` feature
    /// enabled — FC-0029 §1 preserves "FortuneCookie usable outside
    /// WasmOS", so the default posture is a compile-time stub rather
    /// than a silent fallback to memory.
    pub fn new() -> Self {
        #[cfg(not(feature = "continuity"))]
        {
            panic!(
                "ContinuityAuthorizationStore requires the `continuity` feature. \
                 Standalone FortuneCookie builds should use \
                 `fc_authz_store::MemoryAuthorizationStore` instead; \
                 wasmos integrations enable this feature after adding \
                 `wasmos-continuity` to the workspace."
            );
        }
        #[cfg(feature = "continuity")]
        Self { _private: () }
    }
}

impl Default for ContinuityAuthorizationStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Sentinel error string surfaced when the trait impl is invoked
/// without the `continuity` feature. Kept as a constant so callers
/// can pattern-match on it if they want to distinguish "backend
/// unavailable" from other [`StoreError::Backend`] failures.
pub const FEATURE_DISABLED_MESSAGE: &str =
    "ContinuityAuthorizationStore trait impl requires the `continuity` feature";

impl AuthorizationStore for ContinuityAuthorizationStore {
    fn create(
        &self,
        _operation_hash: OperationHash,
        _requirements: Vec<Requirement>,
        _now: i64,
    ) -> Result<RequestId, StoreError> {
        #[cfg(not(feature = "continuity"))]
        {
            Err(StoreError::Backend(FEATURE_DISABLED_MESSAGE.into()))
        }
        #[cfg(feature = "continuity")]
        {
            unimplemented!("Continuity-backed create() — pending wasm-continuity integration")
        }
    }

    fn get(&self, _request_id: &RequestId) -> Result<RequestSnapshot, StoreError> {
        #[cfg(not(feature = "continuity"))]
        {
            Err(StoreError::Backend(FEATURE_DISABLED_MESSAGE.into()))
        }
        #[cfg(feature = "continuity")]
        {
            unimplemented!("Continuity-backed get() — pending wasm-continuity integration")
        }
    }

    fn submit_value(
        &self,
        _request_id: &RequestId,
        _requirement_id: &RequirementId,
        _value: SatisfiedValue,
        _provenance: Provenance,
        _now: i64,
    ) -> Result<RequestSnapshot, StoreError> {
        #[cfg(not(feature = "continuity"))]
        {
            Err(StoreError::Backend(FEATURE_DISABLED_MESSAGE.into()))
        }
        #[cfg(feature = "continuity")]
        {
            unimplemented!("Continuity-backed submit_value() — pending wasm-continuity integration")
        }
    }

    fn set_state(
        &self,
        _request_id: &RequestId,
        _new_state: RequestState,
        _outcome: Option<AuthorizationOutcome>,
        _now: i64,
    ) -> Result<RequestSnapshot, StoreError> {
        #[cfg(not(feature = "continuity"))]
        {
            Err(StoreError::Backend(FEATURE_DISABLED_MESSAGE.into()))
        }
        #[cfg(feature = "continuity")]
        {
            unimplemented!("Continuity-backed set_state() — pending wasm-continuity integration")
        }
    }

    fn events(&self, _request_id: &RequestId) -> Result<Vec<AuthorizationEvent>, StoreError> {
        #[cfg(not(feature = "continuity"))]
        {
            Err(StoreError::Backend(FEATURE_DISABLED_MESSAGE.into()))
        }
        #[cfg(feature = "continuity")]
        {
            unimplemented!("Continuity-backed events() — pending wasm-continuity integration")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "requires the `continuity` feature")]
    fn new_without_feature_panics() {
        // FC-0029 §1 posture: standalone FortuneCookie builds MUST
        // fail loudly when a caller tries to construct the
        // continuity-backed store without enabling the feature.
        let _ = ContinuityAuthorizationStore::new();
    }

    #[test]
    fn feature_disabled_message_is_exported() {
        // The constant is part of the public API so callers can
        // pattern-match `StoreError::Backend(msg)` against it —
        // sanity-check it's non-empty and mentions the feature.
        assert!(FEATURE_DISABLED_MESSAGE.contains("continuity"));
    }
}
