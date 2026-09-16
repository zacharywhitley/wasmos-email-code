//! FC-0031 Phase 5 — issuance-rule evaluator.
//!
//! Consumes an [`IssuanceRule`] (AST from [`security_model_core`]) and
//! an [`IssuanceContext`] and returns a decision. The evaluator
//! implements exactly the six primitives Phase 5 lists — `all`,
//! `any`, `not`, attribute comparison, relationship, and the opaque
//! `predicate` / `approval` handles that require external hooks.
//!
//! Predicate and Approval evaluations fail with an explicit "no
//! hook" error unless the caller supplies a [`RuleHooks`] value that
//! knows how to answer them. This keeps the seam explicit — a caller
//! that has not yet plumbed Phase 6 or Phase 9 cannot accidentally
//! ship rules that silently allow or deny.

use security_model_core::{CompareOp, IssuanceRule, RuleLiteral};

use crate::{AttributeValue, IssuanceContext};

/// The evaluator's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Decision {
    /// The rule evaluated to `true` — the caller MAY issue.
    Allow,
    /// The rule evaluated to `false` — the caller MUST NOT issue on
    /// the strength of this rule alone.
    Deny,
}

impl Decision {
    /// Boolean projection for internal composition.
    #[inline]
    fn as_bool(self) -> bool {
        matches!(self, Decision::Allow)
    }

    /// Lift a `bool` into a [`Decision`].
    #[inline]
    fn from_bool(b: bool) -> Self {
        if b {
            Decision::Allow
        } else {
            Decision::Deny
        }
    }
}

/// External hooks for evaluating [`IssuanceRule::Predicate`] and
/// [`IssuanceRule::Approval`] nodes. Phase 6 fills in `predicate`
/// with a Wasm predicate registry; Phase 9 fills in `approval`
/// with the pending-request infrastructure.
///
/// A rule that references either kind of hook without a hook wired
/// up surfaces as [`EvalError::NoPredicateHook`] or
/// [`EvalError::NoApprovalHook`].
pub trait RuleHooks {
    /// Resolve a predicate id → decision. `context` is the same
    /// [`IssuanceContext`] the evaluator is walking, so the
    /// predicate has full access to identity + model + `now` +
    /// resource.
    fn evaluate_predicate(
        &self,
        id: &str,
        context: &IssuanceContext<'_>,
    ) -> Result<Decision, EvalError>;

    /// Resolve an approval id → decision. Analogue of
    /// [`Self::evaluate_predicate`] for Phase 9's async-approval
    /// hook. A pending approval that has NOT yet resolved SHOULD be
    /// surfaced as `Deny` (the caller can retry later); a resolved
    /// approval surfaces as `Allow` or `Deny` per the approval's
    /// outcome.
    fn evaluate_approval(
        &self,
        id: &str,
        context: &IssuanceContext<'_>,
    ) -> Result<Decision, EvalError>;
}

/// The default hooks that fail every predicate/approval reference.
/// Useful when a caller is exercising a rule set that ONLY uses
/// `all`/`any`/`not`/`attribute`/`relationship` primitives and does
/// not need to plumb Phases 6 / 9 yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoHooks;

impl RuleHooks for NoHooks {
    fn evaluate_predicate(
        &self,
        id: &str,
        _: &IssuanceContext<'_>,
    ) -> Result<Decision, EvalError> {
        Err(EvalError::NoPredicateHook(id.to_string()))
    }
    fn evaluate_approval(
        &self,
        id: &str,
        _: &IssuanceContext<'_>,
    ) -> Result<Decision, EvalError> {
        Err(EvalError::NoApprovalHook(id.to_string()))
    }
}

/// Evaluate `rule` against `context`, using `hooks` for predicate
/// and approval nodes. See [`NoHooks`] for the "phases 6/9 not yet
/// wired" convenience.
pub fn evaluate(
    rule: &IssuanceRule,
    context: &IssuanceContext<'_>,
    hooks: &impl RuleHooks,
) -> Result<Decision, EvalError> {
    match rule {
        IssuanceRule::All { children } => {
            for child in children {
                if !evaluate(child, context, hooks)?.as_bool() {
                    return Ok(Decision::Deny);
                }
            }
            Ok(Decision::Allow)
        }
        IssuanceRule::Any { children } => {
            for child in children {
                if evaluate(child, context, hooks)?.as_bool() {
                    return Ok(Decision::Allow);
                }
            }
            // Empty `any` denies — the disjunction over an empty set
            // is false. Callers that want unconditional allow can
            // use `all { }`.
            Ok(Decision::Deny)
        }
        IssuanceRule::Not { rule } => {
            let inner = evaluate(rule, context, hooks)?;
            Ok(Decision::from_bool(!inner.as_bool()))
        }
        IssuanceRule::Attribute {
            attribute,
            op,
            value,
        } => evaluate_attribute(context, attribute, *op, value),
        IssuanceRule::Relationship { name, to } => Ok(Decision::from_bool(
            context.identity.has_relationship_to(name, to),
        )),
        IssuanceRule::Predicate { id } => hooks.evaluate_predicate(id, context),
        IssuanceRule::Approval { id } => hooks.evaluate_approval(id, context),
    }
}

fn evaluate_attribute(
    context: &IssuanceContext<'_>,
    attribute: &str,
    op: CompareOp,
    value: &RuleLiteral,
) -> Result<Decision, EvalError> {
    let resolved = match context.identity.attribute(attribute) {
        // "known but unset" or "not in the identity context at all"
        // both surface as "does not compare" — the rule denies.
        // A rule that wants "attribute is defined AND matches X"
        // is `attribute foo = X`; a rule that wants "attribute foo
        // is defined at all" grows a dedicated `Exists` variant if
        // ever needed (deferred per Phase 5 guidance).
        None | Some(AttributeValue::Absent) => return Ok(Decision::Deny),
        Some(v) => v,
    };
    // Type discipline: attribute value type MUST match literal type.
    if let Some(actual_ty) = resolved.ty() {
        if actual_ty != value.ty() {
            return Err(EvalError::AttributeTypeMismatch {
                attribute: attribute.to_string(),
                expected: format!("{:?}", value.ty()),
                actual: format!("{:?}", actual_ty),
            });
        }
    }

    let outcome = match (resolved, value) {
        (AttributeValue::Bool(a), RuleLiteral::Bool(b)) => match op {
            CompareOp::Eq => a == b,
            CompareOp::Ne => a != b,
            _ => return Err(unordered(attribute, op)),
        },
        (AttributeValue::String(a), RuleLiteral::String(b)) => cmp_ord(a.as_str(), b.as_str(), op),
        (AttributeValue::U64(a), RuleLiteral::U64(b)) => cmp_ord(a, b, op),
        (AttributeValue::S64(a), RuleLiteral::S64(b)) => cmp_ord(a, b, op),
        (AttributeValue::Datetime(a), RuleLiteral::Datetime(b)) => {
            // Lexicographic on RFC-3339 strings preserves temporal
            // order for well-formed values.
            cmp_ord(a.as_str(), b.as_str(), op)
        }
        _ => {
            // Type validation above should have caught this; if we
            // still reach here, the value shape doesn't line up
            // with any comparable pairing.
            return Err(EvalError::AttributeTypeMismatch {
                attribute: attribute.to_string(),
                expected: format!("{:?}", value.ty()),
                actual: format!("{:?}", resolved.ty()),
            });
        }
    };
    Ok(Decision::from_bool(outcome))
}

fn cmp_ord<T: PartialOrd + PartialEq>(a: T, b: T, op: CompareOp) -> bool {
    match op {
        CompareOp::Eq => a == b,
        CompareOp::Ne => a != b,
        CompareOp::Lt => a < b,
        CompareOp::Le => a <= b,
        CompareOp::Gt => a > b,
        CompareOp::Ge => a >= b,
    }
}

fn unordered(attribute: &str, op: CompareOp) -> EvalError {
    EvalError::UnorderedComparison {
        attribute: attribute.to_string(),
        op,
    }
}

/// Errors surfaced by [`evaluate`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum EvalError {
    /// An [`IssuanceRule::Attribute`] rule compared incompatible
    /// types.
    #[error(
        "attribute `{attribute}` has type {actual}, rule literal is {expected}"
    )]
    AttributeTypeMismatch {
        /// Attribute name.
        attribute: String,
        /// Literal type (formatted from [`RuleLiteral::ty`]).
        expected: String,
        /// Value type resolved from the identity context.
        actual: String,
    },
    /// An ordering comparison (`<`, `<=`, `>`, `>=`) was applied to
    /// a boolean attribute. Bools support only `Eq`/`Ne`.
    #[error("attribute `{attribute}` is a boolean — comparison {op:?} is not defined")]
    UnorderedComparison {
        /// Attribute name.
        attribute: String,
        /// The offending operator.
        op: CompareOp,
    },
    /// An [`IssuanceRule::Predicate`] node was reached with no
    /// predicate hook wired up.
    #[error("no predicate hook for id `{0}` (Phase 6 not wired)")]
    NoPredicateHook(String),
    /// An [`IssuanceRule::Approval`] node was reached with no
    /// approval hook wired up.
    #[error("no approval hook for id `{0}` (Phase 9 not wired)")]
    NoApprovalHook(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IdentityContext, PrincipalRef, RelationshipEdge};
    use security_model_core::{
        compile, AttributeDef, AttributeType, CapabilityDef, CompiledModel, ModelSource,
        PrincipalType, RelationshipDef, SecurityModel,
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
                    AttributeDef {
                        principal: "user".into(),
                        name: "email".into(),
                        ty: AttributeType::String,
                    },
                    AttributeDef {
                        principal: "user".into(),
                        name: "onboarded_at".into(),
                        ty: AttributeType::Datetime,
                    },
                ],
                relationships: vec![RelationshipDef {
                    name: "member-of".into(),
                    from: "user".into(),
                    to: "user".into(),
                }],
                resources: Vec::new(),
                capabilities: vec![CapabilityDef {
                    operation: "tegmentum:git/repository.read@1.0.0".into(),
                    resource_parameter: None,
                }],
            },
        };
        compile(&src).expect("compile")
    }

    fn alice_ctx() -> IdentityContext {
        let mut attributes = BTreeMap::new();
        attributes.insert("verified".into(), AttributeValue::Bool(true));
        attributes.insert("age".into(), AttributeValue::U64(30));
        attributes.insert(
            "email".into(),
            AttributeValue::String("alice@tegmentum".into()),
        );
        attributes.insert(
            "onboarded_at".into(),
            AttributeValue::Datetime("2025-01-15T00:00:00Z".into()),
        );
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

    fn context<'m>(model: &'m CompiledModel) -> IssuanceContext<'m> {
        IssuanceContext::new(model, alice_ctx(), 1_800_000_000)
    }

    // ── attribute comparisons ──────────────────────────────────

    #[test]
    fn attribute_bool_eq_allows_on_match() {
        let model = build_model();
        let ctx = context(&model);
        let rule = IssuanceRule::attr_eq("verified", RuleLiteral::Bool(true));
        assert_eq!(evaluate(&rule, &ctx, &NoHooks).unwrap(), Decision::Allow);
    }

    #[test]
    fn attribute_bool_eq_denies_on_mismatch() {
        let model = build_model();
        let ctx = context(&model);
        let rule = IssuanceRule::attr_eq("verified", RuleLiteral::Bool(false));
        assert_eq!(evaluate(&rule, &ctx, &NoHooks).unwrap(), Decision::Deny);
    }

    #[test]
    fn attribute_absent_denies_without_erroring() {
        // Absent value on the identity context should surface as
        // Deny, not as a type error. See the evaluator comment on
        // why the "exists" variant is deferred.
        let model = build_model();
        let mut ctx = context(&model);
        ctx.identity
            .attributes
            .insert("verified".into(), AttributeValue::Absent);
        let rule = IssuanceRule::attr_eq("verified", RuleLiteral::Bool(true));
        assert_eq!(evaluate(&rule, &ctx, &NoHooks).unwrap(), Decision::Deny);
    }

    #[test]
    fn attribute_missing_denies_without_erroring() {
        let model = build_model();
        let mut ctx = context(&model);
        ctx.identity.attributes.remove("verified");
        let rule = IssuanceRule::attr_eq("verified", RuleLiteral::Bool(true));
        assert_eq!(evaluate(&rule, &ctx, &NoHooks).unwrap(), Decision::Deny);
    }

    #[test]
    fn attribute_u64_ge_orders_numerically() {
        let model = build_model();
        let ctx = context(&model);
        let rule = IssuanceRule::Attribute {
            attribute: "age".into(),
            op: CompareOp::Ge,
            value: RuleLiteral::U64(18),
        };
        assert_eq!(evaluate(&rule, &ctx, &NoHooks).unwrap(), Decision::Allow);
    }

    #[test]
    fn attribute_datetime_lt_uses_string_ordering() {
        // RFC-3339 lexicographic ordering — earlier date < later
        // date holds for well-formed values.
        let model = build_model();
        let ctx = context(&model);
        let rule = IssuanceRule::Attribute {
            attribute: "onboarded_at".into(),
            op: CompareOp::Lt,
            value: RuleLiteral::Datetime("2026-01-01T00:00:00Z".into()),
        };
        assert_eq!(evaluate(&rule, &ctx, &NoHooks).unwrap(), Decision::Allow);
    }

    #[test]
    fn attribute_type_mismatch_is_error() {
        // `verified` is Bool; comparing against a String literal
        // is a type-mismatch, not a Deny.
        let model = build_model();
        let ctx = context(&model);
        let rule = IssuanceRule::attr_eq("verified", RuleLiteral::String("true".into()));
        let err = evaluate(&rule, &ctx, &NoHooks).unwrap_err();
        assert!(matches!(err, EvalError::AttributeTypeMismatch { .. }));
    }

    #[test]
    fn attribute_bool_ordering_is_error() {
        let model = build_model();
        let ctx = context(&model);
        let rule = IssuanceRule::Attribute {
            attribute: "verified".into(),
            op: CompareOp::Lt,
            value: RuleLiteral::Bool(true),
        };
        let err = evaluate(&rule, &ctx, &NoHooks).unwrap_err();
        assert!(matches!(err, EvalError::UnorderedComparison { .. }));
    }

    // ── relationship ────────────────────────────────────────────

    #[test]
    fn relationship_present_allows() {
        let model = build_model();
        let ctx = context(&model);
        let rule = IssuanceRule::Relationship {
            name: "member-of".into(),
            to: "user:tegmentum".into(),
        };
        assert_eq!(evaluate(&rule, &ctx, &NoHooks).unwrap(), Decision::Allow);
    }

    #[test]
    fn relationship_absent_denies() {
        let model = build_model();
        let ctx = context(&model);
        let rule = IssuanceRule::Relationship {
            name: "member-of".into(),
            to: "user:someone-else".into(),
        };
        assert_eq!(evaluate(&rule, &ctx, &NoHooks).unwrap(), Decision::Deny);
    }

    // ── combinators ────────────────────────────────────────────

    #[test]
    fn all_denies_on_first_deny_and_short_circuits() {
        let model = build_model();
        let ctx = context(&model);
        // Second child is a predicate that would fail with NoHooks
        // — the short-circuit on the first Deny means we never
        // reach it.
        let rule = IssuanceRule::All {
            children: vec![
                IssuanceRule::attr_eq("verified", RuleLiteral::Bool(false)),
                IssuanceRule::Predicate { id: "trap".into() },
            ],
        };
        assert_eq!(evaluate(&rule, &ctx, &NoHooks).unwrap(), Decision::Deny);
    }

    #[test]
    fn all_allows_when_every_child_allows() {
        let model = build_model();
        let ctx = context(&model);
        let rule = IssuanceRule::All {
            children: vec![
                IssuanceRule::attr_eq("verified", RuleLiteral::Bool(true)),
                IssuanceRule::Relationship {
                    name: "member-of".into(),
                    to: "user:tegmentum".into(),
                },
            ],
        };
        assert_eq!(evaluate(&rule, &ctx, &NoHooks).unwrap(), Decision::Allow);
    }

    #[test]
    fn any_allows_on_first_allow_and_short_circuits() {
        let model = build_model();
        let ctx = context(&model);
        let rule = IssuanceRule::Any {
            children: vec![
                IssuanceRule::attr_eq("verified", RuleLiteral::Bool(true)),
                IssuanceRule::Predicate { id: "trap".into() },
            ],
        };
        assert_eq!(evaluate(&rule, &ctx, &NoHooks).unwrap(), Decision::Allow);
    }

    #[test]
    fn any_denies_when_every_child_denies() {
        let model = build_model();
        let ctx = context(&model);
        let rule = IssuanceRule::Any {
            children: vec![
                IssuanceRule::attr_eq("verified", RuleLiteral::Bool(false)),
                IssuanceRule::Relationship {
                    name: "member-of".into(),
                    to: "user:eve".into(),
                },
            ],
        };
        assert_eq!(evaluate(&rule, &ctx, &NoHooks).unwrap(), Decision::Deny);
    }

    #[test]
    fn any_empty_children_denies() {
        let model = build_model();
        let ctx = context(&model);
        let rule = IssuanceRule::Any { children: vec![] };
        assert_eq!(evaluate(&rule, &ctx, &NoHooks).unwrap(), Decision::Deny);
    }

    #[test]
    fn all_empty_children_allows() {
        let model = build_model();
        let ctx = context(&model);
        let rule = IssuanceRule::All { children: vec![] };
        assert_eq!(evaluate(&rule, &ctx, &NoHooks).unwrap(), Decision::Allow);
    }

    #[test]
    fn not_flips_decision() {
        let model = build_model();
        let ctx = context(&model);
        let inner = IssuanceRule::attr_eq("verified", RuleLiteral::Bool(false));
        let rule = inner.not();
        assert_eq!(evaluate(&rule, &ctx, &NoHooks).unwrap(), Decision::Allow);
    }

    // ── predicate / approval hooks ─────────────────────────────

    struct FixedHook {
        allow_predicates: bool,
        allow_approvals: bool,
    }

    impl RuleHooks for FixedHook {
        fn evaluate_predicate(
            &self,
            _: &str,
            _: &IssuanceContext<'_>,
        ) -> Result<Decision, EvalError> {
            Ok(if self.allow_predicates {
                Decision::Allow
            } else {
                Decision::Deny
            })
        }
        fn evaluate_approval(
            &self,
            _: &str,
            _: &IssuanceContext<'_>,
        ) -> Result<Decision, EvalError> {
            Ok(if self.allow_approvals {
                Decision::Allow
            } else {
                Decision::Deny
            })
        }
    }

    #[test]
    fn predicate_no_hook_errors() {
        let model = build_model();
        let ctx = context(&model);
        let rule = IssuanceRule::Predicate {
            id: "risk-score".into(),
        };
        let err = evaluate(&rule, &ctx, &NoHooks).unwrap_err();
        assert!(matches!(err, EvalError::NoPredicateHook(_)));
    }

    #[test]
    fn approval_no_hook_errors() {
        let model = build_model();
        let ctx = context(&model);
        let rule = IssuanceRule::Approval {
            id: "sec-team".into(),
        };
        let err = evaluate(&rule, &ctx, &NoHooks).unwrap_err();
        assert!(matches!(err, EvalError::NoApprovalHook(_)));
    }

    #[test]
    fn predicate_hook_wired_flows_through() {
        let model = build_model();
        let ctx = context(&model);
        let hooks = FixedHook {
            allow_predicates: true,
            allow_approvals: false,
        };
        let rule = IssuanceRule::Predicate {
            id: "risk-score".into(),
        };
        assert_eq!(evaluate(&rule, &ctx, &hooks).unwrap(), Decision::Allow);
    }

    #[test]
    fn approval_hook_wired_flows_through() {
        let model = build_model();
        let ctx = context(&model);
        let hooks = FixedHook {
            allow_predicates: false,
            allow_approvals: true,
        };
        let rule = IssuanceRule::Approval {
            id: "sec-team".into(),
        };
        assert_eq!(evaluate(&rule, &ctx, &hooks).unwrap(), Decision::Allow);
    }

    #[test]
    fn composed_rule_end_to_end() {
        // A realistic composite rule combining every primitive:
        //   all(
        //     verified == true,
        //     age >= 18,
        //     member-of(user:tegmentum),
        //     any(
        //       email == "alice@tegmentum",
        //       predicate("risk-score"),
        //     )
        //   )
        let model = build_model();
        let ctx = context(&model);
        let hooks = FixedHook {
            allow_predicates: false, // wouldn't matter, any short-circuits
            allow_approvals: false,
        };
        let rule = IssuanceRule::All {
            children: vec![
                IssuanceRule::attr_eq("verified", RuleLiteral::Bool(true)),
                IssuanceRule::Attribute {
                    attribute: "age".into(),
                    op: CompareOp::Ge,
                    value: RuleLiteral::U64(18),
                },
                IssuanceRule::Relationship {
                    name: "member-of".into(),
                    to: "user:tegmentum".into(),
                },
                IssuanceRule::Any {
                    children: vec![
                        IssuanceRule::attr_eq(
                            "email",
                            RuleLiteral::String("alice@tegmentum".into()),
                        ),
                        IssuanceRule::Predicate {
                            id: "risk-score".into(),
                        },
                    ],
                },
            ],
        };
        assert_eq!(evaluate(&rule, &ctx, &hooks).unwrap(), Decision::Allow);
    }
}
