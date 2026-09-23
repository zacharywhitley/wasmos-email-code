//! Reference `RuleHooks` implementation that resolves FC-0031
//! predicates through an FC-0033 [`EvidenceResolver`].
//!
//! [`EvidenceRuleHooks`] closes the "actually consume the
//! primitives" gap FC-0033 §16 leaves after the five-slice arc:
//! a rule of shape `predicate("member")` becomes a real
//! [`fc_evidence_bound::EvidenceQuery`] against a versioned
//! source, the resolver's [`Resolution`] flows back through the
//! Slice-5 bridge, and the FC-0031 evaluator gets one of:
//!
//! - `Ok(Decision::Allow)` — the resolver said the fact is true
//!   at a revision that dominates the required bound;
//! - `Ok(Decision::Deny)` — the resolver said the fact is false
//!   at a revision that dominates the required bound;
//! - `Ok(Decision::Indeterminate { reason })` — the resolver
//!   could not honour the freshness requirement; the reason
//!   carries the observed head so orchestration can back off
//!   (§16, §25 Invariant 7).
//!
//! The hook is intentionally small. Real deployments will grow
//! their own — with a fuller argument-encoder, a receipt sink, a
//! more expressive decoder — around the same skeleton.

use std::sync::Mutex;

use fc_evidence_bound::{Consistency, EvidenceQuery, Resolution, SourceId};
use fc_evidence_resolver::EvidenceResolver;
use security_model_iam::{Decision, EvalError, IndeterminateReason, IssuanceContext, RuleHooks};

use crate::{indeterminate_from_unavailable_for_source, EvidenceReceipt};

// ─── Argument encoding ──────────────────────────────────────────

/// Encodes an [`IssuanceContext`] into the opaque bytes an
/// evidence source expects as `EvidenceQuery::arguments`.
///
/// Deployments pick the argument-encoding contract with their
/// evidence source. The reference encoder [`principal_only`]
/// emits the principal render bytes (e.g. `user:alice`); a
/// deployment that queries `member(subject, project)` would
/// pair this with a per-predicate argument suffix carried in
/// the [`PredicateBinding::extra_arguments`] slot.
pub trait ArgumentEncoder: Send + Sync {
    /// Emit the argument bytes for a given predicate id + context.
    fn encode(&self, predicate_id: &str, context: &IssuanceContext<'_>) -> Vec<u8>;
}

impl<F> ArgumentEncoder for F
where
    F: Fn(&str, &IssuanceContext<'_>) -> Vec<u8> + Send + Sync,
{
    fn encode(&self, predicate_id: &str, context: &IssuanceContext<'_>) -> Vec<u8> {
        (self)(predicate_id, context)
    }
}

/// Argument encoder that emits just the principal render
/// (e.g. `user:alice`). Sufficient for one-argument predicates
/// keyed on the identity in scope; use [`with_key_value_args`]
/// when the source expects `subject=user:alice` shape.
pub fn principal_only(_predicate_id: &str, ctx: &IssuanceContext<'_>) -> Vec<u8> {
    ctx.identity.principal.to_string().into_bytes()
}

/// Argument encoder that emits `subject=<principal>[,resource=<r>]`
/// bytes — a convention many test fixtures use. When
/// [`IssuanceContext::resource`] is `None`, the `resource=`
/// segment is omitted.
pub fn with_key_value_args(_predicate_id: &str, ctx: &IssuanceContext<'_>) -> Vec<u8> {
    let mut out = format!("subject={}", ctx.identity.principal).into_bytes();
    if let Some(r) = &ctx.resource {
        out.extend_from_slice(b",resource=");
        out.extend_from_slice(r.as_bytes());
    }
    out
}

// ─── Value decoding ─────────────────────────────────────────────

/// A decoder failure — the evidence source returned bytes that
/// do not decode to a truth value the caller can act on.
///
/// This is deliberately NOT `EvalError`: FC-0033 §15 says a
/// decoder failure is an *evaluation error* (§25 Invariant 7 —
/// "unknown never becomes implicit allow"), which surfaces as
/// [`Decision::Indeterminate`] with an
/// [`IndeterminateReason::EvaluationError`] payload rather than
/// a hard error a caller might inadvertently turn into a Deny.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeError {
    /// A one-line diagnosis suitable for logs / audit.
    pub detail: String,
}

/// Decodes the evidence value bytes into a boolean truth for
/// the predicate — `true` maps to Allow, `false` to Deny.
///
/// A decoder that cannot make sense of the value returns
/// `Err(DecodeError)`; the hook translates that into
/// `Decision::Indeterminate` with an `EvaluationError` reason so
/// a decoder mishap flows through the Kleene combinators
/// exactly like a stale-evidence outcome would.
pub trait ValueDecoder: Send + Sync {
    /// Decode raw bytes into a boolean truth.
    fn decode(&self, predicate_id: &str, bytes: &[u8]) -> Result<bool, DecodeError>;
}

impl<F> ValueDecoder for F
where
    F: Fn(&str, &[u8]) -> Result<bool, DecodeError> + Send + Sync,
{
    fn decode(&self, predicate_id: &str, bytes: &[u8]) -> Result<bool, DecodeError> {
        (self)(predicate_id, bytes)
    }
}

/// Reference decoder: `b"true"` → true, `b"false"` → false,
/// anything else → [`DecodeError`]. Case-sensitive so a source
/// that emits `"True"` or `"TRUE"` surfaces as a decoder
/// failure rather than a silent mismatch.
pub fn decode_ascii_bool(
    predicate_id: &str,
    bytes: &[u8],
) -> Result<bool, DecodeError> {
    match bytes {
        b"true" => Ok(true),
        b"false" => Ok(false),
        other => Err(DecodeError {
            detail: format!(
                "predicate `{}`: decoder expected `true` or `false`, got {:?}",
                predicate_id,
                std::str::from_utf8(other).unwrap_or("<non-utf8>"),
            ),
        }),
    }
}

// ─── The hook ───────────────────────────────────────────────────

/// Configuration for a single evidence-backed predicate.
///
/// The reference bridge maps a predicate id 1-to-1 onto an
/// evidence source `name` under a shared namespace (see
/// [`EvidenceRuleHooks::new`]). Deployments that need a
/// per-predicate override (different consistency mode, extra
/// argument bytes, a distinct source) supply a
/// [`PredicateBinding`] via
/// [`EvidenceRuleHooks::bind_predicate`].
#[derive(Clone, Debug)]
pub struct PredicateBinding {
    /// Override the [`EvidenceQuery::namespace`] for this
    /// predicate. `None` uses the hook's default.
    pub namespace: Option<String>,
    /// Override the [`EvidenceQuery::name`] for this predicate.
    /// `None` uses the predicate id itself as the query name.
    pub name: Option<String>,
    /// Bytes appended to the encoded arguments — useful for
    /// naming a specific fact (e.g. `,project=project-x`).
    pub extra_arguments: Vec<u8>,
    /// Override the freshness requirement for this predicate.
    /// `None` uses the hook's default.
    pub consistency: Option<Consistency>,
}

impl Default for PredicateBinding {
    fn default() -> Self {
        Self {
            namespace: None,
            name: None,
            extra_arguments: Vec::new(),
            consistency: None,
        }
    }
}

/// Evaluates FC-0031 `IssuanceRule::Predicate` nodes by asking an
/// [`EvidenceResolver`] and translating the [`Resolution`]
/// through the Slice-5 bridge into a [`Decision`].
///
/// The hook is generic in the resolver, the argument encoder,
/// and the value decoder so a deployment picks how facts flow
/// off the wire without touching the FC-0031 evaluator.
///
/// # Optional receipt collection
///
/// When [`Self::with_receipt_sink`] is called, every successful
/// resolution appends an [`EvidenceReceipt`] into a caller-owned
/// [`Mutex<Vec<EvidenceReceipt>>`]. That gives the caller an
/// audit tail without threading a sink through every
/// [`RuleHooks::evaluate_predicate`] call site. Failed
/// resolutions are NOT receipted — an [`EvidenceReceipt`] asserts
/// something was seen, and no evidence was seen on the
/// `Unavailable` branch.
///
/// # Approvals
///
/// This hook does NOT handle FC-0031
/// `IssuanceRule::Approval` nodes; a rule that references one
/// receives the standard `EvalError::NoApprovalHook`.
/// Composing with an approval-side hook is up to the caller —
/// the shape of that composition varies by deployment.
pub struct EvidenceRuleHooks<R, A = fn(&str, &IssuanceContext<'_>) -> Vec<u8>, D = fn(&str, &[u8]) -> Result<bool, DecodeError>>
where
    R: EvidenceResolver + Send + Sync,
    A: ArgumentEncoder,
    D: ValueDecoder,
{
    resolver: R,
    default_namespace: String,
    default_consistency: Consistency,
    encoder: A,
    decoder: D,
    bindings: std::collections::HashMap<String, PredicateBinding>,
    receipts: Option<std::sync::Arc<Mutex<Vec<EvidenceReceipt>>>>,
}

impl<R> EvidenceRuleHooks<R, fn(&str, &IssuanceContext<'_>) -> Vec<u8>, fn(&str, &[u8]) -> Result<bool, DecodeError>>
where
    R: EvidenceResolver + Send + Sync,
{
    /// Construct a hook using the reference encoder
    /// ([`with_key_value_args`]) and decoder
    /// ([`decode_ascii_bool`]). Default consistency is
    /// [`Consistency::Any`]; upgrade with
    /// [`Self::with_default_consistency`].
    pub fn new(resolver: R, default_namespace: impl Into<String>) -> Self {
        Self {
            resolver,
            default_namespace: default_namespace.into(),
            default_consistency: Consistency::Any,
            encoder: with_key_value_args
                as fn(&str, &IssuanceContext<'_>) -> Vec<u8>,
            decoder: decode_ascii_bool
                as fn(&str, &[u8]) -> Result<bool, DecodeError>,
            bindings: std::collections::HashMap::new(),
            receipts: None,
        }
    }
}

impl<R, A, D> EvidenceRuleHooks<R, A, D>
where
    R: EvidenceResolver + Send + Sync,
    A: ArgumentEncoder,
    D: ValueDecoder,
{
    /// Swap the argument encoder. Type-changing builder — the
    /// return type carries the new encoder shape.
    pub fn with_encoder<A2>(self, encoder: A2) -> EvidenceRuleHooks<R, A2, D>
    where
        A2: ArgumentEncoder,
    {
        EvidenceRuleHooks {
            resolver: self.resolver,
            default_namespace: self.default_namespace,
            default_consistency: self.default_consistency,
            encoder,
            decoder: self.decoder,
            bindings: self.bindings,
            receipts: self.receipts,
        }
    }

    /// Swap the value decoder.
    pub fn with_decoder<D2>(self, decoder: D2) -> EvidenceRuleHooks<R, A, D2>
    where
        D2: ValueDecoder,
    {
        EvidenceRuleHooks {
            resolver: self.resolver,
            default_namespace: self.default_namespace,
            default_consistency: self.default_consistency,
            encoder: self.encoder,
            decoder,
            bindings: self.bindings,
            receipts: self.receipts,
        }
    }

    /// Set the default freshness requirement applied to every
    /// predicate query (unless overridden by a per-predicate
    /// [`PredicateBinding`]).
    pub fn with_default_consistency(mut self, consistency: Consistency) -> Self {
        self.default_consistency = consistency;
        self
    }

    /// Attach a per-predicate binding, overriding namespace,
    /// name, extra arguments, and/or consistency.
    pub fn bind_predicate(
        mut self,
        predicate_id: impl Into<String>,
        binding: PredicateBinding,
    ) -> Self {
        self.bindings.insert(predicate_id.into(), binding);
        self
    }

    /// Attach a receipt sink — every successful resolution
    /// appends an [`EvidenceReceipt`] into the shared
    /// [`Vec`]. The caller keeps its own clone of the [`Arc`]
    /// to drain the receipts after evaluation.
    pub fn with_receipt_sink(mut self, sink: std::sync::Arc<Mutex<Vec<EvidenceReceipt>>>) -> Self {
        self.receipts = Some(sink);
        self
    }

    fn build_query(
        &self,
        predicate_id: &str,
        context: &IssuanceContext<'_>,
    ) -> (EvidenceQuery, SourceId) {
        let binding = self.bindings.get(predicate_id);
        let namespace = binding
            .and_then(|b| b.namespace.clone())
            .unwrap_or_else(|| self.default_namespace.clone());
        let name = binding
            .and_then(|b| b.name.clone())
            .unwrap_or_else(|| predicate_id.to_string());
        let consistency = binding
            .and_then(|b| b.consistency.clone())
            .unwrap_or_else(|| self.default_consistency.clone());
        let mut arguments = self.encoder.encode(predicate_id, context);
        if let Some(b) = binding {
            arguments.extend_from_slice(&b.extra_arguments);
        }
        let source = SourceId::new(namespace.clone(), name.clone());
        let query = EvidenceQuery {
            namespace,
            name,
            arguments,
            consistency,
        };
        (query, source)
    }
}

impl<R, A, D> RuleHooks for EvidenceRuleHooks<R, A, D>
where
    R: EvidenceResolver + Send + Sync,
    A: ArgumentEncoder,
    D: ValueDecoder,
{
    fn evaluate_predicate(
        &self,
        id: &str,
        context: &IssuanceContext<'_>,
    ) -> Result<Decision, EvalError> {
        let (query, source) = self.build_query(id, context);
        match self.resolver.resolve(&query) {
            Resolution::Resolved(evidence) => {
                match self.decoder.decode(id, &evidence.value) {
                    Ok(value) => {
                        if let Some(sink) = &self.receipts {
                            let receipt =
                                EvidenceReceipt::from_resolution(&query, &evidence);
                            let mut guard =
                                sink.lock().expect("receipt sink poisoned");
                            guard.push(receipt);
                        }
                        Ok(if value {
                            Decision::Allow
                        } else {
                            Decision::Deny
                        })
                    }
                    Err(err) => {
                        // §25 Invariant 7: a decoder mishap MUST
                        // NOT become an implicit Allow or a
                        // silent Deny. Surface it as an
                        // EvaluationError-flavoured
                        // Indeterminate so it flows through the
                        // Kleene combinators exactly like any
                        // other "we could not decide" outcome.
                        Ok(Decision::Indeterminate {
                            reason: IndeterminateReason::EvaluationError {
                                detail: err.detail,
                            },
                        })
                    }
                }
            }
            Resolution::Unavailable(reason) => {
                let ir: IndeterminateReason =
                    indeterminate_from_unavailable_for_source(reason, &source);
                Ok(Decision::Indeterminate { reason: ir })
            }
        }
    }

    fn evaluate_approval(
        &self,
        id: &str,
        _context: &IssuanceContext<'_>,
    ) -> Result<Decision, EvalError> {
        // Approvals are not this bridge's concern — the caller
        // composes with an approval-side hook (usually an
        // FC-0029 human-approval registry). Signalling
        // `NoApprovalHook` here matches the default the FC-0031
        // `NoHooks` sentinel emits.
        Err(EvalError::NoApprovalHook(id.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_evidence_bound::{Evidence, Revision, RevisionOrder, RevisionComparator};
    use fc_evidence_resolver::{
        CachingResolver, EvidenceResolver as _, InMemoryEvidenceSource,
    };
    use security_model_core::{
        compile, AttributeDef, AttributeType, CapabilityDef, CompiledModel, ModelSource,
        PrincipalType, RelationshipDef, SecurityModel,
    };
    use security_model_core::IssuanceRule;
    use security_model_iam::{
        evaluate, AttributeValue, IdentityContext, PrincipalRef, RelationshipEdge,
    };
    use std::collections::BTreeMap;

    // ─── Fixtures ──────────────────────────────────────────────

    fn build_model() -> CompiledModel {
        compile(&ModelSource {
            model: SecurityModel {
                namespace: "test".into(),
                version: "1.0.0".into(),
                principals: vec![PrincipalType {
                    name: "user".into(),
                }],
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

    struct NumericComparator {
        source: SourceId,
    }
    impl RevisionComparator for NumericComparator {
        fn compare(&self, source: &SourceId, a: &[u8], b: &[u8]) -> RevisionOrder {
            if source != &self.source {
                return RevisionOrder::Incomparable;
            }
            fn to_u64(bytes: &[u8]) -> Option<u64> {
                if bytes.len() != 8 {
                    return None;
                }
                let mut buf = [0u8; 8];
                buf.copy_from_slice(bytes);
                Some(u64::from_be_bytes(buf))
            }
            match (to_u64(a), to_u64(b)) {
                (Some(x), Some(y)) if x < y => RevisionOrder::Before,
                (Some(x), Some(y)) if x > y => RevisionOrder::After,
                (Some(_), Some(_)) => RevisionOrder::Equal,
                _ => RevisionOrder::Incomparable,
            }
        }
    }

    fn iam_member() -> SourceId {
        SourceId::new("tegmentum:iam", "member")
    }
    fn rev(source: SourceId, n: u64) -> Revision {
        Revision::new(source, n.to_be_bytes().to_vec())
    }

    /// A resolver that returns a caller-programmed Resolution
    /// verbatim, used to test the decode / bridge paths in
    /// isolation from the full source.
    struct ConstResolver(Resolution);
    impl EvidenceResolver for ConstResolver {
        fn resolve(&self, _: &EvidenceQuery) -> Resolution {
            self.0.clone()
        }
    }

    // ─── Predicate evaluation ──────────────────────────────────

    #[test]
    fn predicate_resolved_true_maps_to_allow() {
        let hook = EvidenceRuleHooks::new(
            ConstResolver(Resolution::Resolved(Evidence {
                value: b"true".to_vec(),
                revision: Some(rev(iam_member(), 100)),
            })),
            "tegmentum:iam",
        );
        let model = build_model();
        let ctx = ctx(&model);
        let d = hook.evaluate_predicate("member", &ctx).unwrap();
        assert_eq!(d, Decision::Allow);
    }

    #[test]
    fn predicate_resolved_false_maps_to_deny() {
        let hook = EvidenceRuleHooks::new(
            ConstResolver(Resolution::Resolved(Evidence {
                value: b"false".to_vec(),
                revision: Some(rev(iam_member(), 100)),
            })),
            "tegmentum:iam",
        );
        let model = build_model();
        let ctx = ctx(&model);
        let d = hook.evaluate_predicate("member", &ctx).unwrap();
        assert_eq!(d, Decision::Deny);
    }

    #[test]
    fn predicate_unavailable_maps_to_indeterminate_with_bridge_reason() {
        let hook = EvidenceRuleHooks::new(
            ConstResolver(Resolution::Unavailable(
                fc_evidence_bound::UnavailableReason::SourceUnavailable,
            )),
            "tegmentum:iam",
        );
        let model = build_model();
        let ctx = ctx(&model);
        let d = hook.evaluate_predicate("member", &ctx).unwrap();
        match d {
            Decision::Indeterminate { reason } => match reason {
                IndeterminateReason::EvidenceUnavailable { source, .. } => {
                    // With no resolver-disclosed source, the
                    // caller-aware bridge stamps the hook's
                    // (namespace, id) as the source.
                    assert_eq!(source, "tegmentum:iam:member");
                }
                other => panic!("expected EvidenceUnavailable, got {other:?}"),
            },
            other => panic!("expected Indeterminate, got {other:?}"),
        }
    }

    #[test]
    fn predicate_decode_failure_maps_to_indeterminate_evaluation_error() {
        // §25 Invariant 7: a source that emits a shape the
        // decoder does not recognize MUST NOT become an
        // implicit Allow or a silent Deny. The bridge surfaces
        // it as `Decision::Indeterminate { reason:
        // EvaluationError }` so it flows through the Kleene
        // combinators exactly like a stale-evidence outcome
        // would.
        let hook = EvidenceRuleHooks::new(
            ConstResolver(Resolution::Resolved(Evidence {
                value: b"yes-please".to_vec(),
                revision: Some(rev(iam_member(), 100)),
            })),
            "tegmentum:iam",
        );
        let model = build_model();
        let ctx = ctx(&model);
        let d = hook.evaluate_predicate("member", &ctx).unwrap();
        match d {
            Decision::Indeterminate { reason } => match reason {
                IndeterminateReason::EvaluationError { detail } => {
                    assert!(detail.contains("yes-please"));
                }
                other => panic!("expected EvaluationError, got {other:?}"),
            },
            other => panic!(
                "invariant 7: decode failure MUST NOT collapse to a Decision \
                 without the Indeterminate wrapper, got {other:?}"
            ),
        }
    }

    #[test]
    fn approval_hook_returns_no_approval_hook_error() {
        let hook = EvidenceRuleHooks::new(
            ConstResolver(Resolution::Unavailable(
                fc_evidence_bound::UnavailableReason::SourceUnavailable,
            )),
            "tegmentum:iam",
        );
        let model = build_model();
        let ctx = ctx(&model);
        let err = hook.evaluate_approval("sec-team", &ctx).unwrap_err();
        assert!(matches!(err, EvalError::NoApprovalHook(_)));
    }

    // ─── Bindings ──────────────────────────────────────────────

    #[test]
    fn per_predicate_binding_overrides_name_and_consistency() {
        // Bind `sec-check` → name=`security-status`, requiring
        // AtLeast(R=100).
        let cmp = NumericComparator {
            source: SourceId::new("tegmentum:iam", "security-status"),
        };
        let src = InMemoryEvidenceSource::new(
            SourceId::new("tegmentum:iam", "security-status"),
            NumericComparator {
                source: SourceId::new("tegmentum:iam", "security-status"),
            },
        );
        src.write(
            "tegmentum:iam",
            "security-status",
            b"subject=user:alice",
            b"true".to_vec(),
            rev(
                SourceId::new("tegmentum:iam", "security-status"),
                200,
            ),
        )
        .unwrap();
        let resolver = CachingResolver::new(src, cmp);
        let hook = EvidenceRuleHooks::new(resolver, "tegmentum:iam").bind_predicate(
            "sec-check",
            PredicateBinding {
                name: Some("security-status".into()),
                consistency: Some(Consistency::AtLeast(rev(
                    SourceId::new("tegmentum:iam", "security-status"),
                    100,
                ))),
                ..Default::default()
            },
        );
        let model = build_model();
        let ctx = ctx(&model);
        assert_eq!(
            hook.evaluate_predicate("sec-check", &ctx).unwrap(),
            Decision::Allow
        );
    }

    // ─── Receipt sink ──────────────────────────────────────────

    #[test]
    fn receipt_sink_collects_receipts_from_successful_resolves_only() {
        let sink =
            std::sync::Arc::new(Mutex::new(Vec::<EvidenceReceipt>::new()));

        // Resolver: two facts, one Resolved (member) and one
        // Unavailable (device).
        struct DualResolver;
        impl EvidenceResolver for DualResolver {
            fn resolve(&self, q: &EvidenceQuery) -> Resolution {
                if q.name == "member" {
                    Resolution::Resolved(Evidence {
                        value: b"true".to_vec(),
                        revision: Some(Revision::new(
                            SourceId::new("tegmentum:iam", "member"),
                            200u64.to_be_bytes().to_vec(),
                        )),
                    })
                } else {
                    Resolution::Unavailable(
                        fc_evidence_bound::UnavailableReason::SourceUnavailable,
                    )
                }
            }
        }
        let hook = EvidenceRuleHooks::new(DualResolver, "tegmentum:iam")
            .with_receipt_sink(sink.clone());
        let model = build_model();
        let ctx = ctx(&model);

        let m = hook.evaluate_predicate("member", &ctx).unwrap();
        assert_eq!(m, Decision::Allow);
        let d = hook.evaluate_predicate("device", &ctx).unwrap();
        assert!(d.is_indeterminate());

        let receipts = sink.lock().unwrap();
        assert_eq!(receipts.len(), 1, "only the Resolved branch appends");
        assert_eq!(receipts[0].source, SourceId::new("tegmentum:iam", "member"));
    }

    // ─── End-to-end: policy composes with evidence ─────────────

    /// Slice-5 §16 promised: an unfresh source produces
    /// INDETERMINATE, orchestration polls, a fresh source
    /// produces ALLOW. This test proves the whole chain works
    /// with the real Kleene evaluator on top.
    #[test]
    fn end_to_end_stale_indeterminate_then_fresh_allow() {
        // Policy: any(pred("member"), pred("guest")). member(alice)
        // at R=1 = true, but the policy needs AtLeast(R=2).
        let cmp = NumericComparator {
            source: iam_member(),
        };
        let src = InMemoryEvidenceSource::new(
            iam_member(),
            NumericComparator {
                source: iam_member(),
            },
        );
        src.write(
            "tegmentum:iam",
            "member",
            b"subject=user:alice",
            b"true".to_vec(),
            rev(iam_member(), 1),
        )
        .unwrap();
        let resolver = CachingResolver::new(src, cmp);
        let hook = EvidenceRuleHooks::new(resolver, "tegmentum:iam")
            .with_default_consistency(Consistency::AtLeast(rev(iam_member(), 2)));

        let model = build_model();
        let ctx = ctx(&model);
        let rule = IssuanceRule::Any {
            children: vec![
                IssuanceRule::Predicate {
                    id: "member".into(),
                },
                IssuanceRule::Predicate {
                    id: "guest".into(),
                },
            ],
        };

        // Round 1: source at R=1 cannot satisfy AtLeast(R=2)
        // for either predicate → Kleene disjunction of two
        // Indeterminates = Indeterminate. §25 Invariant 7 in
        // action.
        let d1 = evaluate(&rule, &ctx, &hook).unwrap();
        assert!(
            d1.is_indeterminate(),
            "expected INDETERMINATE at R=1 (source behind), got {d1:?}"
        );
        let hint = crate::retry_hint_for_decision(&d1);
        assert_eq!(
            hint,
            Some(crate::RetryHint::PollUntilFresh),
            "orchestration SHOULD poll when the source's head is disclosed"
        );

        // Round 2: source catches up to R=2 with member=true.
        // Build a fresh source at R=2, share the previous
        // resolver's cache so this test mirrors the real
        // "resolver in front of a live source" shape.
        let src2 = InMemoryEvidenceSource::new(
            iam_member(),
            NumericComparator {
                source: iam_member(),
            },
        );
        src2.write(
            "tegmentum:iam",
            "member",
            b"subject=user:alice",
            b"true".to_vec(),
            rev(iam_member(), 1),
        )
        .unwrap();
        src2.write(
            "tegmentum:iam",
            "member",
            b"subject=user:alice",
            b"true".to_vec(),
            rev(iam_member(), 2),
        )
        .unwrap();
        let resolver2 = CachingResolver::with_cache(
            src2,
            hook.resolver.cache().clone(),
            NumericComparator {
                source: iam_member(),
            },
        );
        let hook2 = EvidenceRuleHooks::new(resolver2, "tegmentum:iam")
            .with_default_consistency(Consistency::AtLeast(rev(iam_member(), 2)));

        let d2 = evaluate(&rule, &ctx, &hook2).unwrap();
        assert_eq!(
            d2,
            Decision::Allow,
            "expected ALLOW once the source has caught up, got {d2:?}"
        );
    }
}
