//! `SolverIr` — the projection Phase 4's Z3 verifier will lower
//! to SMT. Shape-stubbed here so the Policy → NormalizedPolicy →
//! {RuntimeIR, SolverIR} split of FC-0032 §32 is real; the
//! actual SMT-encoding lands in `security-model-verifier`.
//!
//! At this phase the SolverIR is deliberately close to the
//! RuntimeIR — same grants + rules, plus a fixed
//! [`SolverIr::authority_hash`] the caller stamps on Phase 4's
//! `VerificationEvidence`. The two IRs are *separate types* so
//! Phase 4 can evolve the SolverIR (e.g. flatten conjunctions,
//! ground quantifiers, unfold rules into per-property
//! obligations) without changing the runtime evaluator's input.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use security_model_authority::{
    Constraint, DelegationPolicy, ResourceSelector, ValidityInterval,
};
use security_model_core::{CapabilityId, IssuanceRule};

use crate::ir::NormalizedPolicy;

/// A grant in the SolverIR. Same fields as RuntimeIR — Phase 4
/// diverges only when actual SMT-encoding demands it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolverIrGrant {
    /// Subject text, preserved for counterexample decoding.
    pub subject: String,
    /// Grounded capability id.
    pub capability: CapabilityId,
    /// Canonicalised actions.
    pub actions: Vec<String>,
    /// Canonicalised resource selector.
    pub resources: ResourceSelector,
    /// Canonicalised constraints.
    pub constraints: Vec<Constraint>,
    /// Delegation policy.
    pub delegation: DelegationPolicy,
    /// Validity interval.
    pub validity: ValidityInterval,
}

/// The full solver projection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolverIr {
    /// Grants as SolverIR shapes.
    pub grants: Vec<SolverIrGrant>,
    /// Issuance rules in canonical order — Phase 4 lowers each
    /// to a solver predicate.
    pub rules: Vec<IssuanceRule>,
}

impl SolverIr {
    /// Project a NormalizedPolicy to the solver IR.
    pub fn from_normalized(policy: &NormalizedPolicy) -> Self {
        Self {
            grants: policy
                .grants
                .iter()
                .map(|g| SolverIrGrant {
                    subject: g.subject.clone(),
                    capability: g.capability,
                    actions: g.actions.clone(),
                    resources: g.resources.clone(),
                    constraints: g.constraints.clone(),
                    delegation: g.delegation.clone(),
                    validity: g.validity.clone(),
                })
                .collect(),
            rules: policy.rules.iter().map(|r| r.rule.clone()).collect(),
        }
    }

    /// SHA-256 over the SolverIR's serialisation. The Phase 4
    /// verifier stamps this on the verification cache key
    /// (FC-0032 §31) so a re-solve is short-circuited when the
    /// SolverIR bytes haven't changed.
    pub fn authority_hash(&self) -> [u8; 32] {
        let bytes = serde_json::to_vec(self).expect("serializable");
        let mut h = Sha256::new();
        h.update(b"security-model-policy::SolverIr\0");
        h.update(&bytes);
        h.finalize().into()
    }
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
    fn runtime_and_solver_ir_share_grant_count() {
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
        let r = crate::RuntimeIr::from_normalized(&n);
        let s = SolverIr::from_normalized(&n);
        assert_eq!(r.grants.len(), s.grants.len());
        assert_eq!(r.rules.len(), s.rules.len());
    }

    #[test]
    fn authority_hash_is_deterministic() {
        let m = model();
        let a = PolicyAst::new();
        let n = normalize(&a, &m).unwrap();
        let s1 = SolverIr::from_normalized(&n);
        let s2 = SolverIr::from_normalized(&n);
        assert_eq!(s1.authority_hash(), s2.authority_hash());
    }
}
