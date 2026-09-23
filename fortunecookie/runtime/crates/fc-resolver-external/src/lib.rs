//! FC-0029 §68 [`ExternalResolver`] — a resolver whose completion
//! is driven by an out-of-band system.
//!
//! Some FC-0029 requirements are satisfied by external systems
//! that the FortuneCookie runtime does not itself poll: a
//! webhook-driven CI signal, a callback from a business
//! workflow, a manual operator override. An [`ExternalResolver`]
//! registered under the corresponding `resolver_kind` says "yes,
//! this requirement will eventually be satisfied — wait for a
//! `submit_fact` call from the external actor" without doing any
//! work itself.
//!
//! # Semantics
//!
//! `resolve()` always returns [`ResolutionStatus::Pending`]. The
//! manager parks the request in `Waiting`; the external system
//! calls
//! [`fc_authz_manager::AuthorizationRequestManager::submit_fact`]
//! with the value that satisfies the requirement, which triggers
//! reevaluation. FC-0029 §26 idempotent-response-submission
//! makes double-fire safe when the external system's delivery
//! is at-least-once.
//!
//! Retry policy is [`RetryPolicy::Signal`] — the manager does
//! not retry on its own timer; retries are driven by whatever
//! signals the external system exposes.
//!
//! # Configurable kind
//!
//! The default kind slug is `"external"`. A deployment that
//! needs several distinct external channels (a webhook resolver
//! and a manual-override resolver, say) can register more than
//! one [`ExternalResolver`] under different slugs via
//! [`ExternalResolver::with_kind`].

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use fc_authz_request::{RequestId, Requirement};
use fc_resolver::{ResolutionStatus, Resolver, RetryPolicy};

/// The default kind slug the crate uses when constructed via
/// [`ExternalResolver::new`].
pub const DEFAULT_KIND: &str = "external";

/// A resolver whose completion is out-of-band. See the crate
/// module docs for the shape.
#[derive(Clone, Debug)]
pub struct ExternalResolver {
    kind: String,
}

impl ExternalResolver {
    /// Construct a resolver registered under [`DEFAULT_KIND`].
    pub fn new() -> Self {
        Self::with_kind(DEFAULT_KIND)
    }

    /// Construct a resolver registered under the supplied slug.
    /// A deployment can register multiple `ExternalResolver`s
    /// under distinct slugs so a policy can address them
    /// separately (`"external.webhook"`, `"external.manual"`,
    /// …).
    pub fn with_kind(kind: impl Into<String>) -> Self {
        Self { kind: kind.into() }
    }
}

impl Default for ExternalResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl Resolver for ExternalResolver {
    fn kind(&self) -> &str {
        &self.kind
    }

    fn retry_policy(&self) -> RetryPolicy {
        // FC-0029 §36 — external-driven resolvers do not retry
        // on a wall clock. The external system's signal (the
        // eventual `submit_fact` call) is the retry.
        RetryPolicy::Signal
    }

    fn resolve(
        &self,
        _request_id: &RequestId,
        _requirement: &Requirement,
    ) -> ResolutionStatus {
        // FC-0029 §68 — external resolvers never resolve
        // synchronously. The out-of-band caller invokes
        // `manager.submit_fact` with the produced value.
        ResolutionStatus::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_authz_request::{RequirementId, SatisfiedValue};

    fn any_requirement() -> Requirement {
        Requirement {
            id: RequirementId::new("R1"),
            resolver_kind: "external".into(),
            attribute: "external.webhook.approved".into(),
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: None,
        }
    }

    #[test]
    fn default_kind_is_external() {
        assert_eq!(ExternalResolver::new().kind(), DEFAULT_KIND);
        assert_eq!(ExternalResolver::default().kind(), DEFAULT_KIND);
    }

    #[test]
    fn with_kind_overrides_slug() {
        let r = ExternalResolver::with_kind("external.webhook");
        assert_eq!(r.kind(), "external.webhook");
    }

    #[test]
    fn resolve_is_always_pending() {
        let r = ExternalResolver::new();
        let req = any_requirement();
        assert_eq!(
            r.resolve(&RequestId::new("FC-1"), &req),
            ResolutionStatus::Pending
        );
    }

    #[test]
    fn resolve_ignores_requirement_shape() {
        // Whether the requirement carries details, a target
        // principal, or an already-attached (nonsense) value —
        // the external resolver is a pure Pending stub.
        let r = ExternalResolver::new();
        let mut req = any_requirement();
        req.details = Some("please approve".into());
        req.target_principal = Some("user:approver".into());
        req.satisfied = Some(SatisfiedValue::Boolean(true));
        assert_eq!(
            r.resolve(&RequestId::new("FC-1"), &req),
            ResolutionStatus::Pending
        );
    }

    #[test]
    fn retry_policy_is_signal() {
        assert_eq!(
            ExternalResolver::new().retry_policy(),
            RetryPolicy::Signal
        );
    }

    #[test]
    fn kind_is_stable_across_calls() {
        let r = ExternalResolver::with_kind("external.manual");
        assert_eq!(r.kind(), "external.manual");
        assert_eq!(r.kind(), "external.manual");
    }
}
