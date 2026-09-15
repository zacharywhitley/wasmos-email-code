//! FC-0031 Phase 9 bridge — [`security_model_iam::ApprovalRegistry`]
//! implemented over `fc-authz-manager`'s pending-request store.
//!
//! # Layer diagram
//!
//! ```text
//! IssuanceRule::Approval { id }
//!         |
//!         v  (via RuleHooks::evaluate_approval)
//! ApprovalRegistry trait                            ← security-model-iam
//!         |
//!         v  (impl)
//! FcAuthzApprovalRegistry (this crate)
//!         |
//!         +-- ApprovalIdResolver  → RequestId
//!         v
//! AuthorizationRequestManager::get                  ← fc-authz-manager
//!         |
//!         v
//! RequestState → ApprovalDecision
//! ```
//!
//! # Id resolution
//!
//! An [`IssuanceRule::Approval`] carries a *symbolic* id like
//! `"sec-team-review"`. The [`ApprovalIdResolver`] seam maps that
//! symbol to a specific [`fc_authz_request::RequestId`] in the
//! manager. Two common shapes:
//!
//! - [`StaticApprovalIdMap`] — flat `symbol → RequestId` table.
//!   Appropriate when the operator maintains the mapping and every
//!   invocation of `"sec-team-review"` looks up the same
//!   authorization request.
//! - Custom [`ApprovalIdResolver`] impl — call-context-aware. Use
//!   this when a symbol combined with the calling principal and/or
//!   resource resolves to a different request (per-principal
//!   approvals, per-resource review, …). The
//!   [`security_model_iam::IssuanceContext`] borrowed on `resolve`
//!   gives the impl everything it needs.
//!
//! # State mapping
//!
//! | Manager state           | ApprovalDecision |
//! |-------------------------|------------------|
//! | `RequestState::Waiting` | `Pending`        |
//! | `RequestState::Allowed` | `Approved`       |
//! | `RequestState::Denied`  | `Denied`         |
//! | `RequestState::Expired` | `Expired`        |
//! | `RequestState::Cancelled` | `Denied`       |
//!
//! Cancelled maps to `Denied` because the workflow will not resolve
//! as approved — an evaluator that gets a `Denied` back stops
//! considering the approval branch. A caller who needs a distinct
//! "cancelled" outcome downstream can add an [`ApprovalOverride`]
//! callback (below); the raw manager surface is still available
//! via [`FcAuthzApprovalRegistry::manager`].

#![deny(missing_docs)]

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use fc_authz_manager::{AuthorizationRequestManager, ManagerError};
use fc_authz_request::{AuthzRequestError, RequestId, RequestState};
use security_model_iam::{
    approval::{ApprovalDecision, ApprovalError, ApprovalRegistry},
    IssuanceContext,
};
use thiserror::Error;

// ─── Id resolution seam ─────────────────────────────────────────────

/// The seam that maps a symbolic approval id to a specific
/// [`RequestId`] in the manager's store.
pub trait ApprovalIdResolver: Send + Sync {
    /// Return the [`RequestId`] for `symbolic_id` under `context`,
    /// or an [`ApprovalIdError`] when the symbolic id is not
    /// mapped for this context.
    fn resolve(
        &self,
        symbolic_id: &str,
        context: &IssuanceContext<'_>,
    ) -> Result<RequestId, ApprovalIdError>;
}

/// Errors surfaced by [`ApprovalIdResolver`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ApprovalIdError {
    /// The symbolic id has no mapping in this resolver.
    #[error("no approval workflow mapped for id `{0}`")]
    NotMapped(String),
    /// The resolver's own backend failed (network, storage, …).
    #[error("approval-id resolver backend: {0}")]
    Backend(String),
}

/// A concurrent map-backed [`ApprovalIdResolver`]. Populate with
/// [`Self::insert`]; every entry maps a symbolic id 1:1 to a
/// [`RequestId`] regardless of context. Suitable when the
/// symbolic id space is operator-managed (e.g. one approval
/// workflow per `sec-team-review` label, seeded at deployment).
#[derive(Debug, Default, Clone)]
pub struct StaticApprovalIdMap {
    entries: Arc<RwLock<BTreeMap<String, RequestId>>>,
}

impl StaticApprovalIdMap {
    /// Empty map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace the mapping for `symbolic_id`.
    pub fn insert(&self, symbolic_id: impl Into<String>, request_id: RequestId) {
        let mut guard = self
            .entries
            .write()
            .expect("StaticApprovalIdMap RwLock never poisoned");
        guard.insert(symbolic_id.into(), request_id);
    }

    /// Number of mapped ids.
    pub fn len(&self) -> usize {
        self.entries
            .read()
            .expect("StaticApprovalIdMap RwLock never poisoned")
            .len()
    }

    /// True iff the map has no entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl ApprovalIdResolver for StaticApprovalIdMap {
    fn resolve(
        &self,
        symbolic_id: &str,
        _context: &IssuanceContext<'_>,
    ) -> Result<RequestId, ApprovalIdError> {
        let guard = self
            .entries
            .read()
            .expect("StaticApprovalIdMap RwLock never poisoned");
        guard
            .get(symbolic_id)
            .cloned()
            .ok_or_else(|| ApprovalIdError::NotMapped(symbolic_id.to_string()))
    }
}

// ─── State mapping ──────────────────────────────────────────────────

/// Optional caller-supplied override for the default state
/// mapping. Return `Some(decision)` to override; `None` to fall
/// through to the default.
///
/// Handy for callers who want, e.g., to treat `Cancelled` as
/// `Expired` for audit-purposes, or to override an
/// `Approved`/`Denied` with a policy-driven veto without touching
/// the underlying request. Runs BEFORE the default mapping — a
/// caller MAY promote a Pending to Approved to short-circuit
/// evaluation in a test harness.
pub type ApprovalOverride =
    Arc<dyn Fn(&str, RequestState) -> Option<ApprovalDecision> + Send + Sync>;

fn default_state_mapping(state: RequestState) -> ApprovalDecision {
    match state {
        RequestState::Waiting => ApprovalDecision::Pending,
        RequestState::Allowed => ApprovalDecision::Approved,
        RequestState::Denied => ApprovalDecision::Denied,
        RequestState::Expired => ApprovalDecision::Expired,
        RequestState::Cancelled => ApprovalDecision::Denied,
    }
}

// ─── The registry itself ────────────────────────────────────────────

/// The [`ApprovalRegistry`] adapter.
pub struct FcAuthzApprovalRegistry<R: ApprovalIdResolver> {
    manager: Arc<AuthorizationRequestManager>,
    resolver: R,
    override_fn: Option<ApprovalOverride>,
}

impl<R: ApprovalIdResolver> FcAuthzApprovalRegistry<R> {
    /// Construct an adapter over `manager` and `resolver`. The
    /// override callback defaults to `None` (use the built-in
    /// state mapping); set via [`Self::with_override`].
    pub fn new(manager: Arc<AuthorizationRequestManager>, resolver: R) -> Self {
        Self {
            manager,
            resolver,
            override_fn: None,
        }
    }

    /// Attach a state-mapping override.
    pub fn with_override(mut self, ov: ApprovalOverride) -> Self {
        self.override_fn = Some(ov);
        self
    }

    /// Read-only access to the underlying manager. Useful when a
    /// caller needs to trigger a resolver refresh, cancel a
    /// request, or fetch the full snapshot for a diagnostics
    /// path.
    pub fn manager(&self) -> &AuthorizationRequestManager {
        &self.manager
    }
}

impl<R: ApprovalIdResolver> ApprovalRegistry for FcAuthzApprovalRegistry<R> {
    fn decide(
        &self,
        id: &str,
        context: &IssuanceContext<'_>,
    ) -> Result<ApprovalDecision, ApprovalError> {
        // Symbolic id → concrete request id.
        let request_id = match self.resolver.resolve(id, context) {
            Ok(rid) => rid,
            // Unmapped is not a backend failure — the registry has
            // no record of this workflow, which is exactly what
            // `ApprovalDecision::Unknown` was designed to signal.
            // RegistryHooks maps Unknown → Deny at evaluation time.
            Err(ApprovalIdError::NotMapped(_)) => return Ok(ApprovalDecision::Unknown),
            Err(ApprovalIdError::Backend(msg)) => {
                return Err(ApprovalError::Backend(msg));
            }
        };
        // Fetch snapshot.
        let snapshot = match self.manager.get(&request_id) {
            Ok(s) => s,
            Err(ManagerError::Store(fc_authz_store::StoreError::Request(
                AuthzRequestError::NotFound(_),
            ))) => {
                // A store lookup that surfaces NotFound reads as
                // Unknown for the same reason as the resolver's
                // NotMapped path — the workflow doesn't exist as
                // far as this registry is concerned. Every other
                // error variant is a real backend failure.
                return Ok(ApprovalDecision::Unknown);
            }
            Err(other) => return Err(ApprovalError::Backend(other.to_string())),
        };
        // Optional override.
        if let Some(ov) = &self.override_fn {
            if let Some(decision) = ov(id, snapshot.state) {
                return Ok(decision);
            }
        }
        // Default mapping.
        Ok(default_state_mapping(snapshot.state))
    }
}

#[cfg(test)]
mod tests;
