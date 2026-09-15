//! `DeterministicResolver` — FC-0029 §70 Stage 2 / §75.
//!
//! A test-only resolver used to exercise the deferred-authorization
//! shape end-to-end without a human, external service, or WASI 0.3
//! async surface. The harness stages the value the resolver "will"
//! produce by calling [`DeterministicResolver::set_response`]; when
//! the manager invokes [`fc_resolver::Resolver::resolve`], the
//! resolver looks up the staged value and returns
//! [`fc_resolver::ResolutionStatus::Success`].
//!
//! # Why a resolver at all in tests?
//!
//! FC-0029 §35 defines the resolver-satisfies-requirement flow as
//! the canonical way a manager reaches the `Allowed` transition. The
//! MVP acceptance test in `fc-authz-manager` exercises the same
//! shape end-to-end — the resolver stubs out just enough of the
//! external-fact-arrival mechanism (network, human, timer) to prove
//! the transition logic. A bare "call submit_fact directly" style
//! would bypass the resolver plumbing entirely and leave the
//! integration untested.

use std::collections::HashMap;
use std::sync::Mutex;

use fc_authz_request::{RequestId, Requirement, RequirementId, SatisfiedValue};
use fc_resolver::{ResolutionStatus, Resolver, RetryPolicy};

/// A resolver whose responses are staged by the test harness.
///
/// The internal `HashMap` is keyed by `(RequestId, RequirementId)`
/// so a single resolver instance can serve multiple concurrent
/// requests during a test. Missing entries surface as
/// [`ResolutionStatus::Pending`] so a test that forgets to stage a
/// response gets a clean "waiting forever" signal instead of a
/// panic.
pub struct DeterministicResolver {
    responses: Mutex<HashMap<(RequestId, RequirementId), SatisfiedValue>>,
}

impl Default for DeterministicResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl DeterministicResolver {
    /// Empty resolver. Register it under kind `"deterministic"`.
    pub fn new() -> Self {
        Self {
            responses: Mutex::new(HashMap::new()),
        }
    }

    /// Stage the value the resolver will return for
    /// `(request_id, requirement_id)`. The manager subsequently
    /// calls [`fc_resolver::Resolver::resolve`] on the resolver;
    /// the staged value is consumed on that call (single-shot).
    ///
    /// Overwrites any previously staged value for the same key —
    /// the MVP test does not exercise pending-then-satisfied
    /// transitions.
    pub fn set_response(
        &self,
        request_id: RequestId,
        requirement_id: RequirementId,
        value: SatisfiedValue,
    ) {
        self.responses
            .lock()
            .expect("DeterministicResolver mutex poisoned")
            .insert((request_id, requirement_id), value);
    }
}

impl Resolver for DeterministicResolver {
    fn kind(&self) -> &str {
        "deterministic"
    }

    fn retry_policy(&self) -> RetryPolicy {
        // Test resolver never retries — the harness has full control
        // over resolver state and can stage the next value before
        // re-invoking manager.
        RetryPolicy::Never
    }

    fn resolve(&self, request_id: &RequestId, requirement: &Requirement) -> ResolutionStatus {
        let mut guard = self
            .responses
            .lock()
            .expect("DeterministicResolver mutex poisoned");
        match guard.remove(&(request_id.clone(), requirement.id.clone())) {
            Some(value) => ResolutionStatus::Success(value),
            None => ResolutionStatus::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req() -> Requirement {
        Requirement {
            id: RequirementId::new("R1"),
            resolver_kind: "deterministic".into(),
            attribute: "human.confirmed".into(),
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: None,
        }
    }

    #[test]
    fn returns_pending_when_no_response_staged() {
        let r = DeterministicResolver::new();
        assert_eq!(
            r.resolve(&RequestId::new("FC-1"), &req()),
            ResolutionStatus::Pending
        );
    }

    #[test]
    fn returns_success_with_staged_value() {
        let r = DeterministicResolver::new();
        r.set_response(
            RequestId::new("FC-1"),
            RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
        );
        assert_eq!(
            r.resolve(&RequestId::new("FC-1"), &req()),
            ResolutionStatus::Success(SatisfiedValue::Boolean(true))
        );
    }

    #[test]
    fn kind_matches_registry_key() {
        assert_eq!(DeterministicResolver::new().kind(), "deterministic");
    }
}
