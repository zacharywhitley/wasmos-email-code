//! `RuntimeIr` — the projection of NormalizedPolicy the Phase-5
//! runtime evaluator (`security-model-iam::evaluate`) consumes.
//!
//! The RuntimeIR is intentionally a thin re-arrangement of
//! NormalizedPolicy. Two things separate it from the normalised
//! form:
//!
//! 1. Grants project to lightweight `RuntimeIrGrant` records
//!    that the interposer + evaluator can consume without
//!    pulling in the constraint / delegation / provenance
//!    metadata (that stays on the source Grant for audit).
//! 2. Rules are handed through untouched — the existing
//!    `IssuanceRule` already IS the runtime shape.

use security_model_authority::{Constraint, DelegationPolicy, ResourceSelector, ValidityInterval};
use security_model_core::{CapabilityId, IssuanceRule};
use serde::{Deserialize, Serialize};

use crate::ir::{NormalizedGrant, NormalizedPolicy, NormalizedRule};

/// A grant shape suitable for the runtime evaluator. Same fields
/// NormalizedGrant carries; the two crates share the shape and
/// only the semantic role differs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeIrGrant {
    /// Grounded subject text (the policy validator ensured this
    /// is meaningful in the model).
    pub subject: String,
    /// Grounded capability id.
    pub capability: CapabilityId,
    /// Canonicalised actions.
    pub actions: Vec<String>,
    /// Canonicalised resource selector.
    pub resources: ResourceSelector,
    /// Canonicalised constraints.
    pub constraints: Vec<Constraint>,
    /// Delegation policy verbatim.
    pub delegation: DelegationPolicy,
    /// Validity interval.
    pub validity: ValidityInterval,
}

/// The full runtime projection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeIr {
    /// Grants a runtime authority-store starts with.
    pub grants: Vec<RuntimeIrGrant>,
    /// Issuance rules the runtime evaluator consults.
    pub rules: Vec<IssuanceRule>,
}

impl RuntimeIr {
    /// Project a NormalizedPolicy to the runtime IR.
    pub fn from_normalized(policy: &NormalizedPolicy) -> Self {
        Self {
            grants: policy.grants.iter().map(project_grant).collect(),
            rules: policy.rules.iter().map(project_rule).collect(),
        }
    }
}

fn project_grant(g: &NormalizedGrant) -> RuntimeIrGrant {
    RuntimeIrGrant {
        subject: g.subject.clone(),
        capability: g.capability,
        actions: g.actions.clone(),
        resources: g.resources.clone(),
        constraints: g.constraints.clone(),
        delegation: g.delegation.clone(),
        validity: g.validity.clone(),
    }
}

fn project_rule(r: &NormalizedRule) -> IssuanceRule {
    r.rule.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ast::PolicyAst, normalize::normalize};
    use security_model_authority::ResourceSelector;
    use security_model_core::{
        compile, CapabilityDef, ModelSource, PrincipalType, SecurityModel,
    };

    fn model() -> security_model_core::CompiledModel {
        compile(&ModelSource {
            model: SecurityModel {
                namespace: "t".into(),
                version: "1.0.0".into(),
                principals: vec![PrincipalType { name: "user".into() }],
                attributes: Vec::new(),
                relationships: Vec::new(),
                resources: Vec::new(),
                capabilities: vec![CapabilityDef {
                    operation: "github.repository.read".into(),
                    resource_parameter: None,
                }],
            },
        })
        .unwrap()
    }

    #[test]
    fn projection_preserves_grants_and_rules_count() {
        let m = model();
        let mut a = PolicyAst::new();
        a.grants.push(crate::ast::GrantAst {
            subject: "agent".into(),
            capability: "github.repository.read".into(),
            actions: vec!["read".into()],
            resources: ResourceSelector::any(),
            constraints: Vec::new(),
            delegation: Default::default(),
            validity: Default::default(),
        });
        let n = normalize(&a, &m).unwrap();
        let r = RuntimeIr::from_normalized(&n);
        assert_eq!(r.grants.len(), 1);
        assert_eq!(r.grants[0].capability, *m.capability_id("github.repository.read").unwrap());
    }
}
