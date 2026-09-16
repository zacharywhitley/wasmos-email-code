//! Normalisation — turns a validated [`PolicyAst`] into a
//! [`NormalizedPolicy`] with deterministic ordering + content-
//! addressed [`PolicyId`].

use security_model_core::CompiledModel;

use crate::{
    ast::PolicyAst,
    ir::{
        derive_normalized_grant_id, NormalizedGrant, NormalizedPolicy, NormalizedRule, PolicyId,
    },
    validate::{ValidationError, ValidatorContext},
};

/// Errors surfaced by [`normalize`].
#[derive(Debug, thiserror::Error)]
pub enum NormalizeError {
    /// The AST failed validation (structural or model-grounded).
    #[error("validation: {0}")]
    Validation(#[from] ValidationError),
}

/// Normalise `ast` against `model`. Runs
/// [`PolicyAst::validate_against_model`], then canonicalises
/// every grant + rule + metadata entry, then stamps the
/// content-addressed [`PolicyId`].
pub fn normalize(ast: &PolicyAst, model: &CompiledModel) -> Result<NormalizedPolicy, NormalizeError> {
    ast.validate_against_model(ValidatorContext { model })?;

    // Grants: ground capability + canonicalise sub-shapes,
    // stamp per-grant id, sort by id.
    let mut grants: Vec<NormalizedGrant> = ast
        .grants
        .iter()
        .map(|g| {
            let capability = *model
                .capability_id(&g.capability)
                .expect("validated against model");
            let mut actions: Vec<String> = g.actions.clone();
            actions.sort();
            actions.dedup();
            let resources = g.resources.canonicalize();
            // Constraints: normalise + dedup by key.
            let mut cs: Vec<security_model_authority::Constraint> = Vec::new();
            let mut seen: std::collections::BTreeSet<String> = Default::default();
            for c in &g.constraints {
                let key = c.key().0;
                if seen.insert(key) {
                    cs.push(c.normalize());
                }
            }
            cs.sort_by(|a, b| a.key().cmp(&b.key()));
            let mut ng = NormalizedGrant {
                id: PolicyId([0u8; 32]),
                subject: g.subject.clone(),
                capability,
                actions,
                resources,
                constraints: cs,
                delegation: g.delegation.clone(),
                validity: g.validity.clone(),
            };
            ng.id = derive_normalized_grant_id(&ng);
            ng
        })
        .collect();
    grants.sort_by_key(|g| g.id);
    grants.dedup_by_key(|g| g.id);

    // Rules: sort by id (uniqueness already checked in validation).
    let mut rules: Vec<NormalizedRule> = ast
        .rules
        .iter()
        .map(|r| NormalizedRule {
            id: r.id.clone(),
            rule: r.rule.clone(),
        })
        .collect();
    rules.sort_by(|a, b| a.id.cmp(&b.id));

    let mut policy = NormalizedPolicy {
        version: ast.version,
        id: PolicyId([0u8; 32]),
        grants,
        rules,
        metadata: ast.metadata.clone(),
    };
    policy.id = NormalizedPolicy::derive_id(&policy);
    Ok(policy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{GrantAst, RuleAst};
    use security_model_authority::ResourceSelector;
    use security_model_core::{
        compile, AttributeDef, AttributeType, CapabilityDef, IssuanceRule, ModelSource,
        PrincipalType, RelationshipDef, RuleLiteral, SecurityModel,
    };

    fn build_model() -> CompiledModel {
        compile(&ModelSource {
            model: SecurityModel {
                namespace: "t".into(),
                version: "1.0.0".into(),
                principals: vec![PrincipalType { name: "user".into() }],
                attributes: vec![AttributeDef {
                    principal: "user".into(),
                    name: "verified".into(),
                    ty: AttributeType::Bool,
                }],
                relationships: vec![RelationshipDef {
                    name: "member-of".into(),
                    from: "user".into(),
                    to: "user".into(),
                }],
                resources: Vec::new(),
                capabilities: vec![
                    CapabilityDef {
                        operation: "github.repository.read".into(),
                        resource_parameter: None,
                    },
                    CapabilityDef {
                        operation: "github.repository.write".into(),
                        resource_parameter: None,
                    },
                ],
            },
        })
        .unwrap()
    }

    fn grant_ast(cap: &str) -> GrantAst {
        GrantAst {
            subject: "agent".into(),
            capability: cap.into(),
            actions: vec!["read".into(), "write".into(), "read".into()],
            resources: ResourceSelector::any(),
            constraints: Vec::new(),
            delegation: Default::default(),
            validity: Default::default(),
        }
    }

    #[test]
    fn normalize_dedups_and_sorts_actions() {
        let m = build_model();
        let mut ast = PolicyAst::new();
        ast.grants.push(grant_ast("github.repository.read"));
        let n = normalize(&ast, &m).unwrap();
        assert_eq!(n.grants.len(), 1);
        assert_eq!(n.grants[0].actions, vec!["read".to_string(), "write".to_string()]);
    }

    #[test]
    fn normalize_is_deterministic_regardless_of_authoring_order() {
        let m = build_model();
        let mut a = PolicyAst::new();
        a.grants.push(grant_ast("github.repository.read"));
        a.grants.push(grant_ast("github.repository.write"));
        let mut b = PolicyAst::new();
        b.grants.push(grant_ast("github.repository.write"));
        b.grants.push(grant_ast("github.repository.read"));
        let na = normalize(&a, &m).unwrap();
        let nb = normalize(&b, &m).unwrap();
        assert_eq!(na.id, nb.id);
    }

    #[test]
    fn normalize_sorts_rules_by_id() {
        let m = build_model();
        let mut ast = PolicyAst::new();
        ast.rules.push(RuleAst {
            id: "z".into(),
            description: None,
            rule: IssuanceRule::attr_eq("verified", RuleLiteral::Bool(true)),
        });
        ast.rules.push(RuleAst {
            id: "a".into(),
            description: None,
            rule: IssuanceRule::attr_eq("verified", RuleLiteral::Bool(false)),
        });
        let n = normalize(&ast, &m).unwrap();
        assert_eq!(n.rules[0].id, "a");
        assert_eq!(n.rules[1].id, "z");
    }

    #[test]
    fn normalize_fails_on_unknown_capability() {
        let m = build_model();
        let mut ast = PolicyAst::new();
        ast.grants.push(grant_ast("does.not.exist"));
        assert!(matches!(normalize(&ast, &m), Err(NormalizeError::Validation(_))));
    }

    #[test]
    fn policy_id_changes_when_content_changes() {
        let m = build_model();
        let mut a = PolicyAst::new();
        a.grants.push(grant_ast("github.repository.read"));
        let mut b = a.clone();
        b.grants.push(grant_ast("github.repository.write"));
        let na = normalize(&a, &m).unwrap();
        let nb = normalize(&b, &m).unwrap();
        assert_ne!(na.id, nb.id);
    }
}
