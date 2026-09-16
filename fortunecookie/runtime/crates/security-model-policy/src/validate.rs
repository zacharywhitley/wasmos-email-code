//! Structural + model-grounded validation. Runs after parse,
//! before normalisation.

use security_model_authority::ValidityInterval;
use security_model_core::{CompiledModel, IssuanceRule, RuleLiteral};

use crate::ast::PolicyAst;

/// Optional context a caller supplies to run the deeper
/// model-grounded checks. Without a model, only structural
/// checks run.
#[derive(Clone, Copy, Debug)]
pub struct ValidatorContext<'m> {
    /// The compiled security model to ground against.
    pub model: &'m CompiledModel,
}

/// Errors surfaced by [`PolicyAst::validate`] /
/// [`PolicyAst::validate_against_model`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ValidationError {
    /// Two rules share an id.
    #[error("duplicate rule id `{0}`")]
    DuplicateRuleId(String),
    /// A grant declared an operation string the compiled model
    /// doesn't know about.
    #[error("grant references unknown capability `{0}`")]
    UnknownCapability(String),
    /// A rule referenced an attribute name the model doesn't
    /// declare on any principal category.
    #[error("rule `{rule_id}` references unknown attribute `{attribute}`")]
    UnknownAttribute {
        /// The rule id.
        rule_id: String,
        /// The offending attribute name.
        attribute: String,
    },
    /// A rule referenced a relationship the model doesn't
    /// declare.
    #[error("rule `{rule_id}` references unknown relationship `{relationship}`")]
    UnknownRelationship {
        /// The rule id.
        rule_id: String,
        /// The offending relationship name.
        relationship: String,
    },
    /// A grant carried an invalid validity interval.
    #[error("grant validity interval invalid: {0}")]
    Validity(String),
}

impl PolicyAst {
    /// Structural validation — checks that don't need a compiled
    /// model. Catches duplicate rule ids and syntactically bad
    /// validity intervals.
    pub fn validate(&self) -> Result<(), ValidationError> {
        // Rule id uniqueness.
        let mut seen: std::collections::BTreeSet<&str> = Default::default();
        for r in &self.rules {
            if !seen.insert(r.id.as_str()) {
                return Err(ValidationError::DuplicateRuleId(r.id.clone()));
            }
        }
        // Validity interval structural check.
        for g in &self.grants {
            check_validity(&g.validity)?;
        }
        Ok(())
    }

    /// Model-grounded validation — every check `validate` runs,
    /// plus:
    ///
    /// - every grant's `capability` string MUST resolve to a
    ///   [`CapabilityId`] through the compiled model.
    /// - every `IssuanceRule::Attribute` referenced attribute
    ///   MUST be declared on some principal category in the
    ///   model.
    /// - every `IssuanceRule::Relationship` referenced name MUST
    ///   be a declared relationship in the model.
    pub fn validate_against_model(&self, ctx: ValidatorContext<'_>) -> Result<(), ValidationError> {
        self.validate()?;
        for g in &self.grants {
            if ctx.model.capability_id(&g.capability).is_none() {
                return Err(ValidationError::UnknownCapability(g.capability.clone()));
            }
        }
        for r in &self.rules {
            walk_rule(&r.id, &r.rule, ctx.model)?;
        }
        Ok(())
    }
}

fn check_validity(v: &ValidityInterval) -> Result<(), ValidationError> {
    v.validate().map_err(|e| ValidationError::Validity(e.to_string()))
}

fn walk_rule(rule_id: &str, r: &IssuanceRule, model: &CompiledModel) -> Result<(), ValidationError> {
    match r {
        IssuanceRule::All { children } | IssuanceRule::Any { children } => {
            for c in children {
                walk_rule(rule_id, c, model)?;
            }
            Ok(())
        }
        IssuanceRule::Not { rule } => walk_rule(rule_id, rule, model),
        IssuanceRule::Attribute { attribute, value, .. } => {
            // Attribute must exist on SOME principal category.
            let found = model
                .source
                .attributes
                .iter()
                .any(|a| &a.name == attribute);
            if !found {
                return Err(ValidationError::UnknownAttribute {
                    rule_id: rule_id.to_string(),
                    attribute: attribute.clone(),
                });
            }
            // Type-match is deferred to eval time — the model may
            // declare the attribute on multiple categories with
            // different types. Suppress the `value` binding to
            // avoid unused-var warnings.
            let _ = value;
            let _: &RuleLiteral = value;
            Ok(())
        }
        IssuanceRule::Relationship { name, .. } => {
            if !model
                .source
                .relationships
                .iter()
                .any(|rr| &rr.name == name)
            {
                return Err(ValidationError::UnknownRelationship {
                    rule_id: rule_id.to_string(),
                    relationship: name.clone(),
                });
            }
            Ok(())
        }
        // Predicate and Approval are opaque handles — validated
        // only when a caller wires up the corresponding registry.
        IssuanceRule::Predicate { .. } | IssuanceRule::Approval { .. } => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{GrantAst, PolicyAst, RuleAst};
    use security_model_core::{
        compile, AttributeDef, AttributeType, CapabilityDef, ModelSource, PrincipalType,
        RelationshipDef, SecurityModel,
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
                capabilities: vec![CapabilityDef {
                    operation: "github.repository.read".into(),
                    resource_parameter: None,
                }],
            },
        })
        .unwrap()
    }

    #[test]
    fn duplicate_rule_id_is_rejected() {
        let mut p = PolicyAst::new();
        p.rules.push(RuleAst {
            id: "a".into(),
            description: None,
            rule: IssuanceRule::All { children: vec![] },
        });
        p.rules.push(RuleAst {
            id: "a".into(),
            description: None,
            rule: IssuanceRule::All { children: vec![] },
        });
        assert!(matches!(p.validate(), Err(ValidationError::DuplicateRuleId(_))));
    }

    #[test]
    fn model_grounded_check_rejects_unknown_capability() {
        let model = build_model();
        let mut p = PolicyAst::new();
        p.grants.push(GrantAst {
            subject: "agent".into(),
            capability: "unknown.op".into(),
            actions: vec!["read".into()],
            resources: security_model_authority::ResourceSelector::any(),
            constraints: Vec::new(),
            delegation: Default::default(),
            validity: Default::default(),
        });
        assert!(matches!(
            p.validate_against_model(ValidatorContext { model: &model }),
            Err(ValidationError::UnknownCapability(_))
        ));
    }

    #[test]
    fn model_grounded_check_accepts_known_capability() {
        let model = build_model();
        let mut p = PolicyAst::new();
        p.grants.push(GrantAst {
            subject: "agent".into(),
            capability: "github.repository.read".into(),
            actions: vec!["read".into()],
            resources: security_model_authority::ResourceSelector::any(),
            constraints: Vec::new(),
            delegation: Default::default(),
            validity: Default::default(),
        });
        p.validate_against_model(ValidatorContext { model: &model }).unwrap();
    }

    #[test]
    fn attribute_rule_rejected_when_attr_unknown() {
        let model = build_model();
        let mut p = PolicyAst::new();
        p.rules.push(RuleAst {
            id: "r1".into(),
            description: None,
            rule: IssuanceRule::attr_eq("unknown-attr", RuleLiteral::Bool(true)),
        });
        assert!(matches!(
            p.validate_against_model(ValidatorContext { model: &model }),
            Err(ValidationError::UnknownAttribute { .. })
        ));
    }

    #[test]
    fn relationship_rule_rejected_when_unknown() {
        let model = build_model();
        let mut p = PolicyAst::new();
        p.rules.push(RuleAst {
            id: "r1".into(),
            description: None,
            rule: IssuanceRule::Relationship {
                name: "acts-for".into(),
                to: "user:x".into(),
            },
        });
        assert!(matches!(
            p.validate_against_model(ValidatorContext { model: &model }),
            Err(ValidationError::UnknownRelationship { .. })
        ));
    }
}
