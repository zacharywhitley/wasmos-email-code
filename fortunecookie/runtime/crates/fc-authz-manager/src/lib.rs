//! FC-0029 authorization-request manager (Phase 0 MVP).
//!
//! Normative references:
//!
//! * FC-0029 §3.4 — resolvers as peers; the manager routes
//!   requirements to resolvers via
//!   [`fc_resolver::ResolverRegistry`].
//! * FC-0029 §7 — durable request lifecycle the manager
//!   orchestrates.
//! * FC-0029 §10 — [`AuthorizationOutcome`] surface returned from
//!   [`AuthorizationRequestManager::authorize`].
//! * FC-0029 §17 — state machine the manager enforces via the
//!   store.
//! * FC-0029 §62 — the manager is the seam between the store (durable
//!   truth) and any live subscribers (Phase 2+).
//! * FC-0029 §75 — restart-and-recover semantics MVP proves via the
//!   store's serialise/deserialise path.
//!
//! # What this crate provides
//!
//! * [`AuthorizationRequestManager`] — the orchestrator. Wraps a
//!   store handle and a resolver registry. Every state transition
//!   goes through the store; every fact goes through a resolver.
//! * [`AuthorizeInput`] — the caller's request payload. Kept as a
//!   struct so future fields (delegation chain, principal hints, ...)
//!   can be added additively.
//! * [`ManagerError`] — the error taxonomy.
//!
//! # What this crate deliberately does NOT do (MVP scope)
//!
//! * No wake registry / futures / streams — Phase 2.
//! * No CLI / stream ergonomics — Phase 2+.
//! * No Continuity-backed store — Phase 4.
//! * No human resolver plumbing (the manager does not distinguish
//!   resolver kinds; it just dispatches through the registry).
//! * No capability derivation — MVP returns a stub
//!   [`fc_authz_request::CapabilityReference`] whose `id` is the
//!   request id.
//!
//! # The MVP evaluation flow
//!
//! ```text
//!   caller ──authorize(input)──► manager
//!                                   │
//!                    (creates request in store)
//!                                   │
//!                    (for each requirement, resolver.resolve)
//!                                   │
//!                    ├── all Success ──► store.set_state(Allowed) ──► Allowed(cap_ref)
//!                    │
//!                    ├── any Failed ───► store.set_state(Denied)  ──► Denied(reason)
//!                    │
//!                    └── any Pending ──► leave in Waiting; return Waiting(state)
//!                                                                     │
//!   caller ──submit_fact(req_id, requirement_id, value)──► manager
//!                                   │
//!                    (store.submit_value + reevaluate)
//!                                   │
//!                    (as above — Allowed / Denied / Waiting)
//! ```

use std::sync::Arc;

use thiserror::Error;

use fc_authz_request::{
    AuthorizationOutcome, CapabilityReference, Denial, OperationHash, Provenance, RequestId,
    RequestSnapshot, RequestState, Requirement, RequirementId, SatisfiedValue, WaitingState,
};
use fc_authz_store::{AuthorizationStore, StoreError};
use fc_resolver::{RegistryError, ResolutionStatus, ResolverRegistry};

/// FC-0029 §62 orchestrator.
///
/// Cloneable — the underlying store handle is an `Arc` and the
/// resolver registry is a `Clone`-cheap `BTreeMap`. Multiple manager
/// instances backed by the same store observe the same durable
/// state, which is the property Phase 4 (Continuity) needs.
#[derive(Clone)]
pub struct AuthorizationRequestManager {
    store: Arc<dyn AuthorizationStore>,
    resolvers: ResolverRegistry,
    /// Injectable clock — tests pin `now` for determinism.
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl AuthorizationRequestManager {
    /// Construct a manager backed by `store` with `resolvers`.
    ///
    /// The `now` closure lets tests inject a monotonic clock and
    /// production callers wire in a real one. FC-0029 §60 leaves
    /// the clock source to the runtime — `SystemTime::now()` is
    /// the obvious default but keeping it injectable makes the
    /// acceptance test deterministic.
    pub fn new(
        store: Arc<dyn AuthorizationStore>,
        resolvers: ResolverRegistry,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            store,
            resolvers,
            now,
        }
    }

    /// Attempt to authorize `input`. Creates a durable request in
    /// the store, dispatches requirements to resolvers, and
    /// returns the terminal or waiting outcome.
    pub fn authorize(
        &self,
        input: AuthorizeInput,
    ) -> Result<(RequestId, AuthorizationOutcome), ManagerError> {
        let now = (self.now)();
        let id = self.store.create(
            input.operation_hash.clone(),
            input.requirements.clone(),
            now,
        )?;
        let outcome = self.evaluate(&id, &input.operation_hash)?;
        Ok((id, outcome))
    }

    /// Read the current snapshot for `request_id`. Thin passthrough
    /// to the store — kept on the manager so callers do not need a
    /// store handle.
    pub fn get(&self, request_id: &RequestId) -> Result<RequestSnapshot, ManagerError> {
        Ok(self.store.get(request_id)?)
    }

    /// Manually submit a satisfied value for a specific requirement
    /// and reevaluate. Used by the acceptance test to model the
    /// "resolver satisfies out-of-band" path; the resolver itself
    /// calls this in production when a Pending resolution
    /// completes.
    pub fn submit_fact(
        &self,
        request_id: &RequestId,
        requirement_id: &RequirementId,
        value: SatisfiedValue,
        resolver_kind: &str,
    ) -> Result<AuthorizationOutcome, ManagerError> {
        let now = (self.now)();
        let provenance = Provenance {
            resolver_kind: resolver_kind.to_owned(),
            authenticated_principal: None,
            at: now,
        };
        self.store
            .submit_value(request_id, requirement_id, value, provenance, now)?;
        // Look up the operation_hash from the snapshot — the manager
        // does not carry per-request state, only what the store
        // persists.
        let snapshot = self.store.get(request_id)?;
        self.evaluate(request_id, &snapshot.operation_hash)
    }

    /// Internal: dispatch requirements to resolvers, apply
    /// synchronous Success results, and transition the request
    /// terminal-ward when possible.
    fn evaluate(
        &self,
        request_id: &RequestId,
        operation_hash: &OperationHash,
    ) -> Result<AuthorizationOutcome, ManagerError> {
        let now = (self.now)();
        let snapshot = self.store.get(request_id)?;

        // Dispatch unresolved requirements to their resolvers.
        // Failed resolvers short-circuit to a definitive Deny;
        // Success resolvers apply their value into the store.
        // Pending resolvers leave the requirement unsatisfied.
        for req in &snapshot.requirements {
            if req.satisfied.is_some() {
                continue;
            }
            let resolver = self.resolvers.get(&req.resolver_kind).map_err(|e| {
                // A missing resolver kind is a configuration bug,
                // not a waitable condition — surface it as a
                // definitive Deny (FC-0029 §35).
                ManagerError::MissingResolver(e)
            })?;
            match resolver.resolve(request_id, req) {
                ResolutionStatus::Success(value) => {
                    let provenance = Provenance {
                        resolver_kind: req.resolver_kind.clone(),
                        authenticated_principal: None,
                        at: now,
                    };
                    self.store
                        .submit_value(request_id, &req.id, value, provenance, now)?;
                }
                ResolutionStatus::Pending => {
                    // Leave the requirement unsatisfied; the
                    // manager will wait for
                    // `AuthorizationRequestManager::submit_fact`.
                }
                ResolutionStatus::Failed { reason } => {
                    let denial = Denial {
                        code: "fc.authz.resolver-failed".into(),
                        message: format!(
                            "resolver {} refused requirement {}: {}",
                            req.resolver_kind, req.id, reason
                        ),
                    };
                    self.store.set_state(
                        request_id,
                        RequestState::Denied,
                        Some(AuthorizationOutcome::Denied(denial.clone())),
                        now,
                    )?;
                    return Ok(AuthorizationOutcome::Denied(denial));
                }
            }
        }

        // Re-read: the loop above may have mutated satisfaction
        // state via submit_value. `all_satisfied` decides the
        // transition.
        let snapshot = self.store.get(request_id)?;
        let all_satisfied = snapshot.requirements.iter().all(|r| r.satisfied.is_some());
        if all_satisfied {
            // MVP capability derivation: use the request id as the
            // stub cap id. Phase 3 replaces this with a signed
            // capability envelope carrying operation_hash +
            // policy_version.
            let cap = CapabilityReference {
                id: format!("cap-{}", snapshot.id),
                operation_hash: operation_hash.clone(),
                ..Default::default()
            };
            let outcome = AuthorizationOutcome::Allowed(cap.clone());
            self.store
                .set_state(request_id, RequestState::Allowed, Some(outcome.clone()), now)?;
            Ok(outcome)
        } else {
            Ok(AuthorizationOutcome::Waiting(WaitingState {
                request_id: snapshot.id.clone(),
                requirements: snapshot.requirements.clone(),
            }))
        }
    }

    /// Test-oriented accessor: the store handle behind this manager.
    /// Lets a caller (e.g. the restart test) serialise the store
    /// directly without a bespoke persistence hook.
    pub fn store(&self) -> Arc<dyn AuthorizationStore> {
        Arc::clone(&self.store)
    }
}

/// The caller's authorization request. Grows additively — Phase 1+
/// will add `delegation_chain`, `principal`, `policy_version_pin`,
/// etc. MVP is the two-field minimum the acceptance test needs.
#[derive(Clone, Debug)]
pub struct AuthorizeInput {
    /// The operation being authorized. Bound to any derived
    /// capability per FC-0029 §30.
    pub operation_hash: OperationHash,
    /// Requirements the policy determined must be satisfied. In
    /// production these come from a `verify` component's `Wait`
    /// output; the MVP acceptance test supplies them directly.
    pub requirements: Vec<Requirement>,
}

/// Errors the manager surfaces. Wraps the store + registry errors
/// so callers can pattern-match without three imports.
#[derive(Debug, Error)]
pub enum ManagerError {
    /// A store operation failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// A requirement referenced a resolver kind not in the manager's
    /// registry. Treated as a runtime-configuration bug (not a
    /// waitable condition) per FC-0029 §35.
    #[error("policy asked for a resolver kind the runtime does not serve: {0}")]
    MissingResolver(RegistryError),
}

// Sanity check: ManagerError implements PartialEq where feasible.
// StoreError is PartialEq; RegistryError is PartialEq; we can add
// this manually when a test needs it — the acceptance test compares
// via `matches!` for now.
