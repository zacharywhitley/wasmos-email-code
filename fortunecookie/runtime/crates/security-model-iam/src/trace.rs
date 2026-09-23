//! FC-0031 Phase 10 tooling — traced rule evaluator.
//!
//! [`evaluate`](crate::evaluate) returns just a [`Decision`]. The
//! traced twin here returns a [`Trace`] alongside — a tree of
//! [`Step`] nodes recording, for every AST node visited, the
//! decision reached and a one-line reason. Operators use this to
//! understand *why* a rule fired the way it did without reading
//! Rust source.
//!
//! # Shape
//!
//! Every [`IssuanceRule`] variant produces a matching [`StepKind`].
//! Combinators (`All`, `Any`, `Not`) carry a `children` list of
//! sub-traces; leaves (`Attribute`, `Relationship`, `Predicate`,
//! `Approval`) carry no children and a leaf-specific reason.
//! Short-circuit evaluation in `All` / `Any` is preserved — a
//! sub-trace list contains only the nodes actually visited before
//! the combinator resolved.

use serde::{Deserialize, Serialize};

use security_model_core::{CompareOp, IssuanceRule, RuleLiteral};

use crate::eval::{Decision, EvalError, RuleHooks};
use crate::IssuanceContext;

/// A tree of trace steps produced by [`evaluate_traced`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trace {
    /// The root step.
    pub root: Step,
}

/// One node in a trace tree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    /// AST kind of the node that was evaluated.
    pub kind: StepKind,
    /// The decision the evaluator reached for this node.
    pub decision: Decision,
    /// One-line human-readable reason. Distinct from `kind` so a
    /// leaf like `Attribute { verified == true }` can say
    /// "attribute verified was true" rather than the reader having
    /// to lift the operator + literal themselves.
    pub reason: String,
    /// Sub-steps for combinator nodes; empty for leaves.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Step>,
}

/// Discriminant naming which [`IssuanceRule`] variant produced
/// this step. Kept as a plain enum (not the whole AST payload) so
/// the trace is small and JSON-friendly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StepKind {
    /// `IssuanceRule::All`.
    All,
    /// `IssuanceRule::Any`.
    Any,
    /// `IssuanceRule::Not`.
    Not,
    /// `IssuanceRule::Attribute`.
    Attribute,
    /// `IssuanceRule::Relationship`.
    Relationship,
    /// `IssuanceRule::Predicate`.
    Predicate,
    /// `IssuanceRule::Approval`.
    Approval,
}

/// Evaluate `rule` against `context` (with `hooks` for predicate
/// / approval nodes) and return the resulting [`Trace`] alongside
/// the top-level [`Decision`].
///
/// Same semantics as [`crate::evaluate`] — same short-circuit,
/// same error surface. The trace preserves short-circuit
/// evidence: a combinator that resolved early lists only the
/// children the evaluator actually visited.
pub fn evaluate_traced(
    rule: &IssuanceRule,
    context: &IssuanceContext<'_>,
    hooks: &impl RuleHooks,
) -> Result<(Decision, Trace), EvalError> {
    let root = eval_step(rule, context, hooks)?;
    Ok((root.decision.clone(), Trace { root }))
}

fn eval_step(
    rule: &IssuanceRule,
    context: &IssuanceContext<'_>,
    hooks: &impl RuleHooks,
) -> Result<Step, EvalError> {
    match rule {
        IssuanceRule::All { children } => {
            let mut visited: Vec<Step> = Vec::new();
            // Track the FIRST Indeterminate reason so the traced
            // evaluator preserves Kleene's "definite outcome
            // wins" behaviour (FC-0033 §15): a later Deny
            // sibling short-circuits over an earlier Indeterminate,
            // but if no Deny appears the combinator settles on
            // Indeterminate rather than Allow (§25 Invariant 7).
            let mut pending_indeterminate: Option<super::eval::IndeterminateReason> = None;
            for child in children {
                let step = eval_step(child, context, hooks)?;
                match &step.decision {
                    Decision::Deny => {
                        visited.push(step);
                        return Ok(Step {
                            kind: StepKind::All,
                            decision: Decision::Deny,
                            reason: format!(
                                "all: short-circuit at child {} of {}",
                                visited.len(),
                                children.len()
                            ),
                            children: visited,
                        });
                    }
                    Decision::Indeterminate { reason } => {
                        if pending_indeterminate.is_none() {
                            pending_indeterminate = Some(reason.clone());
                        }
                    }
                    Decision::Allow => { /* keep scanning */ }
                }
                visited.push(step);
            }
            Ok(match pending_indeterminate {
                Some(reason) => Step {
                    kind: StepKind::All,
                    decision: Decision::Indeterminate { reason },
                    reason: format!(
                        "all: {} of {} children indeterminate (no explicit deny)",
                        visited.iter().filter(|s| s.decision.is_indeterminate()).count(),
                        visited.len()
                    ),
                    children: visited,
                },
                None => Step {
                    kind: StepKind::All,
                    decision: Decision::Allow,
                    reason: if children.is_empty() {
                        "all: no children (vacuously allow)".into()
                    } else {
                        format!(
                            "all: {} of {} children allow",
                            visited.len(),
                            children.len()
                        )
                    },
                    children: visited,
                },
            })
        }
        IssuanceRule::Any { children } => {
            let mut visited: Vec<Step> = Vec::new();
            let mut pending_indeterminate: Option<super::eval::IndeterminateReason> = None;
            for child in children {
                let step = eval_step(child, context, hooks)?;
                match &step.decision {
                    Decision::Allow => {
                        visited.push(step);
                        return Ok(Step {
                            kind: StepKind::Any,
                            decision: Decision::Allow,
                            reason: format!(
                                "any: short-circuit at child {} of {}",
                                visited.len(),
                                children.len()
                            ),
                            children: visited,
                        });
                    }
                    Decision::Indeterminate { reason } => {
                        if pending_indeterminate.is_none() {
                            pending_indeterminate = Some(reason.clone());
                        }
                    }
                    Decision::Deny => { /* keep scanning */ }
                }
                visited.push(step);
            }
            Ok(match pending_indeterminate {
                Some(reason) => Step {
                    kind: StepKind::Any,
                    decision: Decision::Indeterminate { reason },
                    reason: format!(
                        "any: {} of {} children indeterminate (no explicit allow)",
                        visited.iter().filter(|s| s.decision.is_indeterminate()).count(),
                        visited.len()
                    ),
                    children: visited,
                },
                None => Step {
                    kind: StepKind::Any,
                    decision: Decision::Deny,
                    reason: if children.is_empty() {
                        "any: no children (vacuously deny)".into()
                    } else {
                        format!("any: all {} children denied", visited.len())
                    },
                    children: visited,
                },
            })
        }
        IssuanceRule::Not { rule: inner } => {
            let child = eval_step(inner, context, hooks)?;
            // FC-0033 §25 Invariant 7: not(Indeterminate) =
            // Indeterminate. The evaluator MUST NOT collapse the
            // reason — an unknown negated is still unknown.
            let flipped = match &child.decision {
                Decision::Allow => Decision::Deny,
                Decision::Deny => Decision::Allow,
                Decision::Indeterminate { reason } => Decision::Indeterminate {
                    reason: reason.clone(),
                },
            };
            let reason = format!("not: flipped {:?} to {:?}", child.decision, flipped);
            Ok(Step {
                kind: StepKind::Not,
                decision: flipped,
                reason,
                children: vec![child],
            })
        }
        IssuanceRule::Attribute {
            attribute,
            op,
            value,
        } => {
            // We reuse the public evaluator's semantics for the
            // Decision + Err surface, and build our own reason
            // string from the resolved attribute value.
            let looked_up = context.identity.attribute(attribute);
            let (decision_result, reason) = eval_attribute_with_reason(
                context,
                attribute,
                *op,
                value,
                looked_up,
                hooks,
            );
            let decision = decision_result?;
            Ok(Step {
                kind: StepKind::Attribute,
                decision,
                reason,
                children: Vec::new(),
            })
        }
        IssuanceRule::Relationship { name, to } => {
            let matched = context.identity.has_relationship_to(name, to);
            Ok(Step {
                kind: StepKind::Relationship,
                decision: if matched {
                    Decision::Allow
                } else {
                    Decision::Deny
                },
                reason: format!(
                    "{}({}, {}) {}",
                    name,
                    context.identity.principal,
                    to,
                    if matched { "present" } else { "absent" }
                ),
                children: Vec::new(),
            })
        }
        IssuanceRule::Predicate { id } => {
            let decision = hooks.evaluate_predicate(id, context)?;
            let reason = format!("predicate `{id}` -> {decision:?}");
            Ok(Step {
                kind: StepKind::Predicate,
                decision,
                reason,
                children: Vec::new(),
            })
        }
        IssuanceRule::Approval { id } => {
            let decision = hooks.evaluate_approval(id, context)?;
            let reason = format!("approval `{id}` -> {decision:?}");
            Ok(Step {
                kind: StepKind::Approval,
                decision,
                reason,
                children: Vec::new(),
            })
        }
    }
}

/// Delegate the Attribute node's real decision + type-check logic
/// to the public [`crate::evaluate`] on a single-node sub-rule,
/// and construct our own reason string based on the resolved
/// value. Keeps the semantic surface exactly matched with the
/// untraced evaluator so a trace's leaf outcome cannot diverge.
fn eval_attribute_with_reason(
    context: &IssuanceContext<'_>,
    attribute: &str,
    op: CompareOp,
    value: &RuleLiteral,
    looked_up: Option<&crate::AttributeValue>,
    hooks: &impl RuleHooks,
) -> (Result<Decision, EvalError>, String) {
    let solo_rule = IssuanceRule::Attribute {
        attribute: attribute.to_string(),
        op,
        value: value.clone(),
    };
    let decision = crate::evaluate(&solo_rule, context, hooks);
    let reason = match looked_up {
        None => format!("attribute `{attribute}` not in identity (deny)"),
        Some(crate::AttributeValue::Absent) => {
            format!("attribute `{attribute}` known-but-absent (deny)")
        }
        Some(v) => format!(
            "attribute `{attribute}` = {v:?} {} {value:?}",
            match op {
                CompareOp::Eq => "==",
                CompareOp::Ne => "!=",
                CompareOp::Lt => "<",
                CompareOp::Le => "<=",
                CompareOp::Gt => ">",
                CompareOp::Ge => ">=",
            }
        ),
    };
    (decision, reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        eval::NoHooks, AttributeValue, IdentityContext, PrincipalRef, RelationshipEdge,
    };
    use security_model_core::{
        compile, AttributeDef, AttributeType, CapabilityDef, CompiledModel, ModelSource,
        PrincipalType, RelationshipDef, SecurityModel,
    };
    use std::collections::BTreeMap;

    fn build_model() -> CompiledModel {
        compile(&ModelSource {
            model: SecurityModel {
                namespace: "test".into(),
                version: "1.0.0".into(),
                principals: vec![PrincipalType { name: "user".into() }],
                attributes: vec![
                    AttributeDef {
                        principal: "user".into(),
                        name: "verified".into(),
                        ty: AttributeType::Bool,
                    },
                    AttributeDef {
                        principal: "user".into(),
                        name: "age".into(),
                        ty: AttributeType::U64,
                    },
                ],
                relationships: vec![RelationshipDef {
                    name: "member-of".into(),
                    from: "user".into(),
                    to: "user".into(),
                }],
                resources: Vec::new(),
                capabilities: vec![CapabilityDef {
                    operation: "test:svc/op@1".into(),
                    resource_parameter: None,
                }],
            },
        })
        .unwrap()
    }

    fn alice_ctx() -> IdentityContext {
        let mut attributes = BTreeMap::new();
        attributes.insert("verified".into(), AttributeValue::Bool(true));
        attributes.insert("age".into(), AttributeValue::U64(30));
        IdentityContext {
            principal: PrincipalRef::new("user", "alice"),
            attributes,
            relationships: vec![RelationshipEdge::new(
                "member-of",
                "user:alice",
                "user:tegmentum",
            )],
        }
    }

    fn ctx<'m>(m: &'m CompiledModel) -> IssuanceContext<'m> {
        IssuanceContext::new(m, alice_ctx(), 0)
    }

    #[test]
    fn traced_allow_records_a_leaf_step() {
        let model = build_model();
        let rule = IssuanceRule::attr_eq("verified", RuleLiteral::Bool(true));
        let (d, trace) = evaluate_traced(&rule, &ctx(&model), &NoHooks).unwrap();
        assert_eq!(d, Decision::Allow);
        assert!(matches!(trace.root.kind, StepKind::Attribute));
        assert_eq!(trace.root.decision, Decision::Allow);
        assert!(trace.root.children.is_empty());
        assert!(trace.root.reason.contains("verified"));
    }

    #[test]
    fn traced_all_short_circuits_at_first_deny() {
        // A three-child All whose first child denies must produce
        // a trace containing exactly ONE child — evidence of the
        // short-circuit.
        let model = build_model();
        let rule = IssuanceRule::All {
            children: vec![
                IssuanceRule::attr_eq("verified", RuleLiteral::Bool(false)),
                IssuanceRule::attr_eq("verified", RuleLiteral::Bool(true)),
                IssuanceRule::attr_eq("verified", RuleLiteral::Bool(true)),
            ],
        };
        let (d, trace) = evaluate_traced(&rule, &ctx(&model), &NoHooks).unwrap();
        assert_eq!(d, Decision::Deny);
        assert_eq!(trace.root.children.len(), 1, "short-circuit evidence");
        assert!(trace.root.reason.contains("short-circuit"));
    }

    #[test]
    fn traced_any_short_circuits_at_first_allow() {
        let model = build_model();
        let rule = IssuanceRule::Any {
            children: vec![
                IssuanceRule::attr_eq("verified", RuleLiteral::Bool(false)),
                IssuanceRule::attr_eq("verified", RuleLiteral::Bool(true)),
                // Reaching this predicate would fail (no hook);
                // the short-circuit means we never do.
                IssuanceRule::Predicate {
                    id: "trap".into(),
                },
            ],
        };
        let (d, trace) = evaluate_traced(&rule, &ctx(&model), &NoHooks).unwrap();
        assert_eq!(d, Decision::Allow);
        assert_eq!(trace.root.children.len(), 2);
    }

    #[test]
    fn traced_all_full_walk_when_every_child_allows() {
        let model = build_model();
        let rule = IssuanceRule::All {
            children: vec![
                IssuanceRule::attr_eq("verified", RuleLiteral::Bool(true)),
                IssuanceRule::Relationship {
                    name: "member-of".into(),
                    to: "user:tegmentum".into(),
                },
            ],
        };
        let (d, trace) = evaluate_traced(&rule, &ctx(&model), &NoHooks).unwrap();
        assert_eq!(d, Decision::Allow);
        assert_eq!(trace.root.children.len(), 2);
        assert!(matches!(trace.root.children[0].kind, StepKind::Attribute));
        assert!(matches!(
            trace.root.children[1].kind,
            StepKind::Relationship
        ));
    }

    #[test]
    fn traced_not_flips_child_decision() {
        let model = build_model();
        let rule = IssuanceRule::attr_eq("verified", RuleLiteral::Bool(false)).not();
        let (d, trace) = evaluate_traced(&rule, &ctx(&model), &NoHooks).unwrap();
        assert_eq!(d, Decision::Allow);
        assert!(matches!(trace.root.kind, StepKind::Not));
        assert_eq!(trace.root.children.len(), 1);
        assert_eq!(trace.root.children[0].decision, Decision::Deny);
    }

    #[test]
    fn traced_relationship_records_endpoints_in_reason() {
        let model = build_model();
        let rule = IssuanceRule::Relationship {
            name: "member-of".into(),
            to: "user:tegmentum".into(),
        };
        let (d, trace) = evaluate_traced(&rule, &ctx(&model), &NoHooks).unwrap();
        assert_eq!(d, Decision::Allow);
        assert!(trace.root.reason.contains("member-of"));
        assert!(trace.root.reason.contains("user:alice"));
        assert!(trace.root.reason.contains("user:tegmentum"));
    }

    #[test]
    fn traced_attribute_missing_reports_reason() {
        let model = build_model();
        let mut id = alice_ctx();
        id.attributes.remove("verified");
        let c = IssuanceContext::new(&model, id, 0);
        let rule = IssuanceRule::attr_eq("verified", RuleLiteral::Bool(true));
        let (d, trace) = evaluate_traced(&rule, &c, &NoHooks).unwrap();
        assert_eq!(d, Decision::Deny);
        assert!(trace.root.reason.contains("not in identity"));
    }

    // ── FC-0033 Slice 3: Kleene 3-valued in the traced path ────

    struct IndeterminateHook;
    impl RuleHooks for IndeterminateHook {
        fn evaluate_predicate(
            &self,
            _: &str,
            _: &IssuanceContext<'_>,
        ) -> Result<Decision, EvalError> {
            Ok(Decision::Indeterminate {
                reason: crate::eval::IndeterminateReason::EvidenceUnavailable {
                    source: "tegmentum:iam".into(),
                    detail: "stale".into(),
                    observed_revision: None,
                },
            })
        }
        fn evaluate_approval(
            &self,
            _: &str,
            _: &IssuanceContext<'_>,
        ) -> Result<Decision, EvalError> {
            Ok(Decision::Deny)
        }
    }

    #[test]
    fn traced_not_of_indeterminate_stays_indeterminate() {
        // §25 Invariant 7: not(Indeterminate) MUST NOT become
        // Allow — even in the traced evaluator whose short-circuit
        // and reason bookkeeping is separately implemented.
        let model = build_model();
        let ctx = ctx(&model);
        let rule = IssuanceRule::Predicate {
            id: "risk-score".into(),
        }
        .not();
        let (d, trace) = evaluate_traced(&rule, &ctx, &IndeterminateHook).unwrap();
        assert!(
            d.is_indeterminate(),
            "invariant 7 violated in traced eval: not(Indeterminate) produced {:?}",
            d
        );
        // The child of the Not step must also record Indeterminate
        // — otherwise a downstream reader would see "Not flipped
        // Deny→Allow" which is wrong.
        assert!(trace.root.children[0].decision.is_indeterminate());
    }

    #[test]
    fn traced_all_short_circuits_on_deny_before_indeterminate() {
        // A Deny sibling must still short-circuit even when a
        // later child would return Indeterminate — the Kleene
        // rule "definite outcome wins" survives short-circuit.
        let model = build_model();
        let ctx = ctx(&model);
        let rule = IssuanceRule::All {
            children: vec![
                IssuanceRule::attr_eq("verified", RuleLiteral::Bool(false)),
                IssuanceRule::Predicate {
                    id: "risk-score".into(),
                },
            ],
        };
        let (d, trace) = evaluate_traced(&rule, &ctx, &IndeterminateHook).unwrap();
        assert_eq!(d, Decision::Deny);
        assert_eq!(
            trace.root.children.len(),
            1,
            "trace must show the short-circuit — the predicate step MUST NOT appear"
        );
    }

    #[test]
    fn traced_all_reports_indeterminate_when_no_deny_appears() {
        // No Deny in the tree, one Indeterminate sibling → the
        // root Step must be Indeterminate (not Allow).
        let model = build_model();
        let ctx = ctx(&model);
        let rule = IssuanceRule::All {
            children: vec![
                IssuanceRule::attr_eq("verified", RuleLiteral::Bool(true)),
                IssuanceRule::Predicate {
                    id: "risk-score".into(),
                },
            ],
        };
        let (d, trace) = evaluate_traced(&rule, &ctx, &IndeterminateHook).unwrap();
        assert!(d.is_indeterminate());
        // Every child was visited — no short-circuit.
        assert_eq!(trace.root.children.len(), 2);
    }
}
