//! FC-0031 Phase 9 — async-approval registry seam.
//!
//! `IssuanceRule::Approval { id }` names an approval workflow the
//! model expects the runtime to consult. FC-0029 / FC-0030 provide
//! the pending-request + human-response infrastructure that
//! actually resolves those workflows; this module provides the
//! seam a Phase 5 evaluator uses to reach them.
//!
//! The registry is deliberately synchronous — evaluators today
//! don't drive async workflows, they consult *the current state*
//! of an approval. A `Pending` state maps to `Decision::Deny` in
//! [`RegistryHooks::evaluate_approval`], so a caller can safely
//! evaluate a rule set carrying pending approvals, get a Deny,
//! and re-evaluate after the workflow resolves.

use std::collections::BTreeMap;

use crate::IssuanceContext;

/// The runtime state of an approval workflow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovalDecision {
    /// The approval has resolved to yes.
    Approved,
    /// The approval has resolved to no.
    Denied,
    /// The approval workflow is still open.
    Pending,
    /// The approval window elapsed without a decision.
    Expired,
    /// The registry has no record of this approval.
    Unknown,
}

/// The abstract seam for consulting approval workflows.
///
/// A real backend layers over FC-0029's
/// `AuthorizationRequestManager` plus FC-0030's response transports;
/// the in-tree [`MemoryApprovalRegistry`] serves fixtures.
pub trait ApprovalRegistry {
    /// Look up the current decision for `id`. `context` is the
    /// [`IssuanceContext`] the evaluator is walking — a backend
    /// that keys approvals by principal + resource uses it to
    /// disambiguate. Backends that key by id alone can ignore it.
    ///
    /// # Errors
    ///
    /// - [`ApprovalError::Backend`] wraps a transport / storage
    ///   failure. `Unknown` (as a decision) is NOT an error — it's
    ///   how backends surface "I have no record of this id."
    fn decide(
        &self,
        id: &str,
        context: &IssuanceContext<'_>,
    ) -> Result<ApprovalDecision, ApprovalError>;
}

/// Errors surfaced by [`ApprovalRegistry`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ApprovalError {
    /// Transport / storage failure while consulting the workflow
    /// state.
    #[error("approval backend error: {0}")]
    Backend(String),
}

/// An in-memory [`ApprovalRegistry`] for tests, fixtures, and demos.
#[derive(Clone, Debug, Default)]
pub struct MemoryApprovalRegistry {
    entries: BTreeMap<String, ApprovalDecision>,
}

impl MemoryApprovalRegistry {
    /// Empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the decision for `id`.
    pub fn set(&mut self, id: impl Into<String>, decision: ApprovalDecision) -> &mut Self {
        self.entries.insert(id.into(), decision);
        self
    }

    /// Number of registered approvals.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True iff no approvals are registered.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl ApprovalRegistry for MemoryApprovalRegistry {
    fn decide(
        &self,
        id: &str,
        _context: &IssuanceContext<'_>,
    ) -> Result<ApprovalDecision, ApprovalError> {
        Ok(self
            .entries
            .get(id)
            .cloned()
            .unwrap_or(ApprovalDecision::Unknown))
    }
}

/// A degenerate [`ApprovalRegistry`] that reports every approval as
/// `Unknown`. Pair with a real predicate registry when a rule set
/// does not reference approvals.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoApprovals;

impl ApprovalRegistry for NoApprovals {
    fn decide(
        &self,
        _id: &str,
        _context: &IssuanceContext<'_>,
    ) -> Result<ApprovalDecision, ApprovalError> {
        Ok(ApprovalDecision::Unknown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        eval::{evaluate, Decision, EvalError},
        predicate::{NoPredicates, RegistryHooks},
        AttributeValue, IdentityContext, PrincipalRef,
    };
    use security_model_core::{
        compile, CapabilityDef, CompiledModel, IssuanceRule, ModelSource, PrincipalType,
        SecurityModel,
    };
    use std::collections::BTreeMap;

    fn build_model() -> CompiledModel {
        let src = ModelSource {
            model: SecurityModel {
                namespace: "test:ns".into(),
                version: "1.0.0".into(),
                principals: vec![PrincipalType {
                    name: "user".into(),
                }],
                attributes: Vec::new(),
                relationships: Vec::new(),
                resources: Vec::new(),
                capabilities: vec![CapabilityDef {
                    operation: "wasi:demo/service.call@1.0.0".into(),
                    resource_parameter: None,
                }],
            },
        };
        compile(&src).expect("compile")
    }

    fn alice_ctx() -> IdentityContext {
        IdentityContext {
            principal: PrincipalRef::new("user", "alice"),
            attributes: BTreeMap::new(),
            relationships: Vec::new(),
        }
    }

    #[test]
    fn approved_maps_to_allow() {
        let mut reg = MemoryApprovalRegistry::new();
        reg.set("sec-team-review", ApprovalDecision::Approved);
        let hooks = RegistryHooks::new(&NoPredicates, &reg);
        let model = build_model();
        let ctx = IssuanceContext::new(&model, alice_ctx(), 0);
        let rule = IssuanceRule::Approval {
            id: "sec-team-review".into(),
        };
        assert_eq!(evaluate(&rule, &ctx, &hooks).unwrap(), Decision::Allow);
    }

    #[test]
    fn denied_maps_to_deny() {
        let mut reg = MemoryApprovalRegistry::new();
        reg.set("sec-team-review", ApprovalDecision::Denied);
        let hooks = RegistryHooks::new(&NoPredicates, &reg);
        let model = build_model();
        let ctx = IssuanceContext::new(&model, alice_ctx(), 0);
        let rule = IssuanceRule::Approval {
            id: "sec-team-review".into(),
        };
        assert_eq!(evaluate(&rule, &ctx, &hooks).unwrap(), Decision::Deny);
    }

    #[test]
    fn pending_maps_to_deny() {
        // A pending approval must NOT allow — the workflow hasn't
        // resolved yet. Callers who need "retry when resolved"
        // semantics do so by re-evaluating the rule later; this
        // module never blocks.
        let mut reg = MemoryApprovalRegistry::new();
        reg.set("sec-team-review", ApprovalDecision::Pending);
        let hooks = RegistryHooks::new(&NoPredicates, &reg);
        let model = build_model();
        let ctx = IssuanceContext::new(&model, alice_ctx(), 0);
        let rule = IssuanceRule::Approval {
            id: "sec-team-review".into(),
        };
        assert_eq!(evaluate(&rule, &ctx, &hooks).unwrap(), Decision::Deny);
    }

    #[test]
    fn expired_maps_to_deny() {
        let mut reg = MemoryApprovalRegistry::new();
        reg.set("sec-team-review", ApprovalDecision::Expired);
        let hooks = RegistryHooks::new(&NoPredicates, &reg);
        let model = build_model();
        let ctx = IssuanceContext::new(&model, alice_ctx(), 0);
        let rule = IssuanceRule::Approval {
            id: "sec-team-review".into(),
        };
        assert_eq!(evaluate(&rule, &ctx, &hooks).unwrap(), Decision::Deny);
    }

    #[test]
    fn unknown_maps_to_deny_without_erroring() {
        // Unknown is not a backend error — the backend simply has no
        // record of the workflow. Evaluator surfaces Deny.
        let reg = MemoryApprovalRegistry::new();
        let hooks = RegistryHooks::new(&NoPredicates, &reg);
        let model = build_model();
        let ctx = IssuanceContext::new(&model, alice_ctx(), 0);
        let rule = IssuanceRule::Approval {
            id: "not-there".into(),
        };
        assert_eq!(evaluate(&rule, &ctx, &hooks).unwrap(), Decision::Deny);
    }

    #[test]
    fn approval_backend_error_bubbles_up() {
        // A backend that reports a transport failure MUST surface
        // as EvalError::NoApprovalHook rather than being coerced to
        // Deny — the caller cannot know whether to retry.
        struct FailingBackend;
        impl ApprovalRegistry for FailingBackend {
            fn decide(
                &self,
                _: &str,
                _: &IssuanceContext<'_>,
            ) -> Result<ApprovalDecision, ApprovalError> {
                Err(ApprovalError::Backend("kv-store down".into()))
            }
        }
        let hooks = RegistryHooks::new(&NoPredicates, &FailingBackend);
        let model = build_model();
        let ctx = IssuanceContext::new(&model, alice_ctx(), 0);
        let rule = IssuanceRule::Approval {
            id: "any".into(),
        };
        let err = evaluate(&rule, &ctx, &hooks).unwrap_err();
        assert!(matches!(err, EvalError::NoApprovalHook(_)));
    }
}
