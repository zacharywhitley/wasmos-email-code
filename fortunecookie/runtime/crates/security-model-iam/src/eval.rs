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
///
/// FC-0033 §15 enriches the earlier Boolean-only prototype with an
/// explicit `Indeterminate` outcome — the evaluator could not
/// determine `true` or `false` under the required evidence
/// constraints. This crate remains the FC-0031 substrate; the
/// `Indeterminate` case is defined here without pulling
/// FortuneCookie (or `fc-evidence-bound`) in, so the
/// architectural rule in `Cargo.toml` still holds. A higher layer
/// (fc-authz-manager, or a bridge crate added by FC-0033 Slice 5)
/// maps `fc_evidence_bound::UnavailableReason` values into
/// [`IndeterminateReason::EvidenceUnavailable`].
///
/// # FC-0033 §25 Invariant 7
///
/// > Indeterminate never becomes implicit allow.
///
/// The compat surface below preserves that invariant by
/// mapping both `Deny` and `Indeterminate` to `false`, and
/// treating `Indeterminate` distinctly from `Deny` for every
/// downstream code path that pattern-matches on the decision.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Decision {
    /// The rule evaluated to `true` — the caller MAY issue.
    Allow,
    /// The rule evaluated to `false` — the caller MUST NOT issue on
    /// the strength of this rule alone.
    Deny,
    /// The evaluator could not establish whether the rule
    /// evaluates true or false under the required evidence
    /// constraints (FC-0033 §15). MUST be treated as fail-closed
    /// for access control (§25 Invariant 7) — the compat
    /// projection maps it to `false` — but distinguishable from
    /// `Deny` so orchestration (FC-0029) can choose whether to
    /// wait, retry, escalate, or fail.
    ///
    /// # Wire form
    ///
    /// Serialized under serde's default externally-tagged shape so
    /// the pre-FC-0033 bare-string wire form for `Allow` /
    /// `Deny` (`"allow"` / `"deny"`) is preserved. The new
    /// variant appears as
    /// `{"indeterminate": {"reason": {...}}}` in JSON.
    Indeterminate {
        /// Structured reason so the caller can drive different
        /// transport / retry responses (§24).
        reason: IndeterminateReason,
    },
}

/// Why the evaluator returned [`Decision::Indeterminate`]
/// (FC-0033 §15).
///
/// Kept structurally parallel to
/// `fc_evidence_bound::UnavailableReason` without importing that
/// crate. A bridge in a higher layer (see the crate-level docs
/// on [`Decision`]) translates.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IndeterminateReason {
    /// Evidence required by the rule was unavailable — the
    /// freshness bound could not be satisfied, the source was
    /// unreachable, or the source could not honour the
    /// requested consistency mode. `source` is the opaque
    /// `namespace:name` identifier the resolver expected;
    /// `detail` is a short human-readable diagnosis;
    /// `observed_revision` is the source's current position as
    /// opaque bytes when the source disclosed it (FC-0033 §16).
    EvidenceUnavailable {
        /// Opaque `namespace:name` string of the evidence source
        /// that could not answer. Not compared or parsed by this
        /// crate; only forwarded to logs / audit / orchestration.
        source: String,
        /// One-line diagnosis of the freshness/availability
        /// failure.
        detail: String,
        /// Source-side consistency position observed at the time
        /// of the failure, as opaque bytes. `None` when the
        /// source declines to disclose.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        observed_revision: Option<Vec<u8>>,
    },
    /// An internal evaluation error — for example, a predicate
    /// hook whose backend threw. Distinguished from
    /// `EvidenceUnavailable` so an operator can tell "evidence
    /// wasn't fresh enough" from "our evaluator broke."
    EvaluationError {
        /// Short human-readable diagnosis.
        detail: String,
    },
}

impl Decision {
    /// The FC-0033 §27 compatibility surface: `true` iff the
    /// decision is `Allow`. Both `Deny` and `Indeterminate` map
    /// to `false` — §25 Invariant 7 means an
    /// `Indeterminate` outcome MUST fail closed here.
    #[inline]
    pub fn is_allow(&self) -> bool {
        matches!(self, Decision::Allow)
    }

    /// `true` iff the decision is `Deny`. Useful when a caller
    /// needs to distinguish an *explicit* denial from an
    /// `Indeterminate` outcome that should trigger a wait / retry
    /// path.
    #[inline]
    pub fn is_deny(&self) -> bool {
        matches!(self, Decision::Deny)
    }

    /// `true` iff the decision is `Indeterminate`.
    #[inline]
    pub fn is_indeterminate(&self) -> bool {
        matches!(self, Decision::Indeterminate { .. })
    }

    /// The FC-0033 §27 Boolean-facing compat projection. Alias
    /// of [`Self::is_allow`] — provided so the old internal
    /// `as_bool` callsites within this crate stay readable.
    #[inline]
    pub fn as_bool(&self) -> bool {
        self.is_allow()
    }

    /// Lift a `bool` into a two-valued [`Decision`]. Never
    /// produces `Indeterminate` — used only by evaluation paths
    /// that have already resolved every mutable input.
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
///
/// # Kleene three-valued semantics (FC-0033 §15)
///
/// FC-0033 §15 extends the earlier Boolean evaluator with an
/// `Indeterminate` outcome. Combinators follow Kleene's strong
/// three-valued logic:
///
/// | rule        | rule semantics                                         |
/// |-------------|--------------------------------------------------------|
/// | `all`       | `Deny` wins (short-circuit). Otherwise, any `Indeterminate` yields `Indeterminate`; else `Allow`. |
/// | `any`       | `Allow` wins (short-circuit). Otherwise, any `Indeterminate` yields `Indeterminate`; else `Deny`. |
/// | `not(x)`    | `Allow ↔ Deny`; `not(Indeterminate) = Indeterminate` (§25 Invariant 7). |
///
/// The "definite" outcome always wins over the "unknown" one —
/// so a rule with a broken evidence source can still be denied
/// by an unrelated `Deny` sibling, and a rule with a broken
/// evidence source can still be allowed by an unrelated `Allow`
/// sibling. This preserves policy semantics under partial
/// evidence availability.
pub fn evaluate(
    rule: &IssuanceRule,
    context: &IssuanceContext<'_>,
    hooks: &impl RuleHooks,
) -> Result<Decision, EvalError> {
    match rule {
        IssuanceRule::All { children } => {
            let mut pending_indeterminate: Option<IndeterminateReason> = None;
            for child in children {
                match evaluate(child, context, hooks)? {
                    Decision::Deny => return Ok(Decision::Deny),
                    Decision::Indeterminate { reason } => {
                        // Remember the FIRST reason so callers can
                        // point at the child that started it; keep
                        // scanning in case a later child produces a
                        // Deny (which would win under Kleene).
                        if pending_indeterminate.is_none() {
                            pending_indeterminate = Some(reason);
                        }
                    }
                    Decision::Allow => { /* keep scanning */ }
                }
            }
            match pending_indeterminate {
                Some(reason) => Ok(Decision::Indeterminate { reason }),
                None => Ok(Decision::Allow),
            }
        }
        IssuanceRule::Any { children } => {
            let mut pending_indeterminate: Option<IndeterminateReason> = None;
            for child in children {
                match evaluate(child, context, hooks)? {
                    Decision::Allow => return Ok(Decision::Allow),
                    Decision::Indeterminate { reason } => {
                        if pending_indeterminate.is_none() {
                            pending_indeterminate = Some(reason);
                        }
                    }
                    Decision::Deny => { /* keep scanning */ }
                }
            }
            match pending_indeterminate {
                // Empty `any` denies — the disjunction over an
                // empty set is false. Callers that want
                // unconditional allow can use `all { }`.
                Some(reason) => Ok(Decision::Indeterminate { reason }),
                None => Ok(Decision::Deny),
            }
        }
        IssuanceRule::Not { rule } => {
            let inner = evaluate(rule, context, hooks)?;
            Ok(match inner {
                Decision::Allow => Decision::Deny,
                Decision::Deny => Decision::Allow,
                // §25 Invariant 7: not(unknown) = unknown; the
                // evaluator MUST NOT collapse the reason. If we
                // flipped Indeterminate to Allow here we would
                // effectively let a missing evidence source
                // permit access — the exact failure mode the
                // invariant forbids.
                Decision::Indeterminate { reason } => Decision::Indeterminate { reason },
            })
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

    // ── FC-0033 Slice 3: Kleene 3-valued logic + compat surface ─

    /// A hook that returns a pre-programmed Decision for every
    /// predicate/approval — including `Indeterminate` — so the
    /// combinator tests can drive Kleene inputs deterministically.
    struct KleeneHook {
        pred: Decision,
        appr: Decision,
    }
    impl RuleHooks for KleeneHook {
        fn evaluate_predicate(
            &self,
            _: &str,
            _: &IssuanceContext<'_>,
        ) -> Result<Decision, EvalError> {
            Ok(self.pred.clone())
        }
        fn evaluate_approval(
            &self,
            _: &str,
            _: &IssuanceContext<'_>,
        ) -> Result<Decision, EvalError> {
            Ok(self.appr.clone())
        }
    }

    fn indeterminate(source: &str, detail: &str) -> Decision {
        Decision::Indeterminate {
            reason: IndeterminateReason::EvidenceUnavailable {
                source: source.to_string(),
                detail: detail.to_string(),
                observed_revision: None,
            },
        }
    }

    fn pred(id: &str) -> IssuanceRule {
        IssuanceRule::Predicate { id: id.to_string() }
    }

    // ── compat surface (§27) ────────────────────────────────────

    #[test]
    fn is_allow_is_true_only_for_allow() {
        assert!(Decision::Allow.is_allow());
        assert!(!Decision::Deny.is_allow());
        assert!(!indeterminate("s", "d").is_allow());
    }

    #[test]
    fn is_deny_is_true_only_for_deny() {
        assert!(!Decision::Allow.is_deny());
        assert!(Decision::Deny.is_deny());
        // §25 Invariant 7: an indeterminate outcome MUST NOT
        // be indistinguishable from an explicit deny.
        assert!(!indeterminate("s", "d").is_deny());
    }

    #[test]
    fn is_indeterminate_is_true_only_for_indeterminate() {
        assert!(!Decision::Allow.is_indeterminate());
        assert!(!Decision::Deny.is_indeterminate());
        assert!(indeterminate("s", "d").is_indeterminate());
    }

    #[test]
    fn as_bool_is_the_slice_3_compat_projection() {
        // FC-0033 §27: both Deny and Indeterminate map to false
        // at the Boolean-facing compat surface.
        assert!(Decision::Allow.as_bool());
        assert!(!Decision::Deny.as_bool());
        assert!(!indeterminate("s", "d").as_bool());
    }

    // ── Kleene: `not` ───────────────────────────────────────────

    #[test]
    fn not_indeterminate_is_indeterminate_invariant_7() {
        // §25 Invariant 7: indeterminate never becomes implicit
        // allow. `not(Indeterminate) = Indeterminate` — flipping
        // an unknown MUST NOT produce allow.
        let model = build_model();
        let ctx = context(&model);
        let ind = indeterminate("tegmentum:iam", "stale");
        let hooks = KleeneHook {
            pred: ind.clone(),
            appr: Decision::Deny,
        };
        let rule = pred("risk-score").not();
        let out = evaluate(&rule, &ctx, &hooks).unwrap();
        assert!(
            out.is_indeterminate(),
            "invariant 7 violated: not(Indeterminate) produced {:?}",
            out
        );
    }

    // ── Kleene: `all` (conjunction) ─────────────────────────────

    #[test]
    fn all_with_definite_deny_beats_indeterminate_sibling() {
        // §15: Deny wins over Indeterminate in a conjunction —
        // the "definite" outcome dominates. This is Kleene's
        // "definite outcome wins" property; it also gives the
        // valuable operational property that a broken evidence
        // source can still be denied by an unrelated policy
        // failure.
        let model = build_model();
        let ctx = context(&model);
        let ind = indeterminate("tegmentum:iam", "stale");
        let hooks = KleeneHook {
            pred: ind,
            appr: Decision::Deny,
        };
        let rule = IssuanceRule::All {
            children: vec![
                pred("risk-score"),
                IssuanceRule::Approval {
                    id: "sec-team".into(),
                },
            ],
        };
        assert_eq!(evaluate(&rule, &ctx, &hooks).unwrap(), Decision::Deny);
    }

    #[test]
    fn all_with_only_allow_and_indeterminate_is_indeterminate() {
        // No Deny sibling → the pending Indeterminate wins, MUST
        // NOT become Allow (§25 Invariant 7).
        let model = build_model();
        let ctx = context(&model);
        let ind = indeterminate("tegmentum:iam", "stale");
        let hooks = KleeneHook {
            pred: ind.clone(),
            appr: Decision::Allow,
        };
        let rule = IssuanceRule::All {
            children: vec![
                IssuanceRule::attr_eq("verified", RuleLiteral::Bool(true)),
                pred("risk-score"),
                IssuanceRule::Approval {
                    id: "sec-team".into(),
                },
            ],
        };
        assert!(evaluate(&rule, &ctx, &hooks).unwrap().is_indeterminate());
    }

    #[test]
    fn all_all_allow_is_allow() {
        let model = build_model();
        let ctx = context(&model);
        let hooks = KleeneHook {
            pred: Decision::Allow,
            appr: Decision::Allow,
        };
        let rule = IssuanceRule::All {
            children: vec![
                IssuanceRule::attr_eq("verified", RuleLiteral::Bool(true)),
                pred("risk-score"),
            ],
        };
        assert_eq!(evaluate(&rule, &ctx, &hooks).unwrap(), Decision::Allow);
    }

    // ── Kleene: `any` (disjunction) ─────────────────────────────

    #[test]
    fn any_with_definite_allow_beats_indeterminate_sibling() {
        // §15 mirror of the `all` case: Allow wins over
        // Indeterminate in a disjunction.
        let model = build_model();
        let ctx = context(&model);
        let ind = indeterminate("tegmentum:iam", "stale");
        let hooks = KleeneHook {
            pred: ind,
            appr: Decision::Allow,
        };
        let rule = IssuanceRule::Any {
            children: vec![
                pred("risk-score"),
                IssuanceRule::Approval {
                    id: "sec-team".into(),
                },
            ],
        };
        assert_eq!(evaluate(&rule, &ctx, &hooks).unwrap(), Decision::Allow);
    }

    #[test]
    fn any_with_only_deny_and_indeterminate_is_indeterminate() {
        // No Allow sibling → the pending Indeterminate wins.
        // MUST NOT collapse to Allow.
        let model = build_model();
        let ctx = context(&model);
        let ind = indeterminate("tegmentum:iam", "stale");
        let hooks = KleeneHook {
            pred: ind,
            appr: Decision::Deny,
        };
        let rule = IssuanceRule::Any {
            children: vec![
                pred("risk-score"),
                IssuanceRule::Approval {
                    id: "sec-team".into(),
                },
            ],
        };
        assert!(evaluate(&rule, &ctx, &hooks).unwrap().is_indeterminate());
    }

    #[test]
    fn any_all_deny_is_deny() {
        let model = build_model();
        let ctx = context(&model);
        let hooks = KleeneHook {
            pred: Decision::Deny,
            appr: Decision::Deny,
        };
        let rule = IssuanceRule::Any {
            children: vec![
                pred("risk-score"),
                IssuanceRule::Approval {
                    id: "sec-team".into(),
                },
            ],
        };
        assert_eq!(evaluate(&rule, &ctx, &hooks).unwrap(), Decision::Deny);
    }

    // ── Reason preservation ─────────────────────────────────────

    #[test]
    fn all_preserves_first_indeterminate_reason() {
        // The reason from the first Indeterminate child MUST
        // survive to the combinator's result so orchestration
        // (FC-0029) can back off intelligently on the actual
        // failing source.
        let model = build_model();
        let ctx = context(&model);
        let ind = indeterminate("tegmentum:iam", "stale-at-revision-497");
        let hooks = KleeneHook {
            pred: ind,
            appr: Decision::Allow,
        };
        let rule = IssuanceRule::All {
            children: vec![
                pred("risk-score"),
                IssuanceRule::Approval {
                    id: "sec-team".into(),
                },
            ],
        };
        match evaluate(&rule, &ctx, &hooks).unwrap() {
            Decision::Indeterminate { reason } => match reason {
                IndeterminateReason::EvidenceUnavailable { source, detail, .. } => {
                    assert_eq!(source, "tegmentum:iam");
                    assert!(detail.contains("stale-at-revision-497"));
                }
                other => panic!("expected EvidenceUnavailable, got {other:?}"),
            },
            other => panic!("expected Indeterminate, got {other:?}"),
        }
    }

    #[test]
    fn empty_all_still_allows_and_empty_any_still_denies() {
        // Pre-FC-0033 vacuous-truth semantics must not shift
        // just because Indeterminate now exists.
        let model = build_model();
        let ctx = context(&model);
        assert_eq!(
            evaluate(
                &IssuanceRule::All { children: vec![] },
                &ctx,
                &NoHooks
            )
            .unwrap(),
            Decision::Allow,
        );
        assert_eq!(
            evaluate(
                &IssuanceRule::Any { children: vec![] },
                &ctx,
                &NoHooks
            )
            .unwrap(),
            Decision::Deny,
        );
    }

    // ── Wire form (backward compat) ─────────────────────────────

    #[test]
    fn allow_and_deny_serialize_as_bare_strings_unchanged() {
        // FC-0033 §15 must not shift the pre-FC-0033 wire form
        // for the existing cases — downstream consumers assert
        // on `"allow"` / `"deny"` bare strings.
        assert_eq!(
            serde_json::to_value(&Decision::Allow).unwrap(),
            serde_json::json!("allow")
        );
        assert_eq!(
            serde_json::to_value(&Decision::Deny).unwrap(),
            serde_json::json!("deny")
        );
    }

    #[test]
    fn allow_and_deny_deserialize_from_bare_strings_unchanged() {
        let a: Decision = serde_json::from_value(serde_json::json!("allow")).unwrap();
        let d: Decision = serde_json::from_value(serde_json::json!("deny")).unwrap();
        assert_eq!(a, Decision::Allow);
        assert_eq!(d, Decision::Deny);
    }
}
