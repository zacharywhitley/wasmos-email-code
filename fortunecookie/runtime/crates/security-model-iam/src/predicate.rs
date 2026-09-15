//! FC-0031 Phase 6 — Wasm-predicate contract + reference executor.
//!
//! # Layers
//!
//! - [`security_model_core::PredicateSpec`] carries the content-
//!   addressed identity, import declaration, and signature of a
//!   predicate. It is model source, not runtime.
//! - [`PredicateRegistry`] is the abstract seam a real Wasm-runtime
//!   adapter (Phase 6b — `security-model-predicate-wasmos`) will
//!   implement. Every call takes the same
//!   [`PredicateInput`] view onto an [`IssuanceContext`] so the
//!   runtime marshalling stays uniform.
//! - [`ReferenceRegistry`] is a pure-Rust closure-backed
//!   implementation. Its purpose is to close the Phase 5 → Phase 6
//!   loop for tests and demos WITHOUT hauling wasmtime into this
//!   layer.
//! - [`RegistryHooks`] adapts a `PredicateRegistry` (and, later, an
//!   [`crate::ApprovalRegistry`]) into [`crate::RuleHooks`] so the
//!   Phase 5 evaluator can dispatch predicate rules without knowing
//!   whether a Wasm runtime is present.
//!
//! # Predicate WIT (informative)
//!
//! The Wasm-backed executor speaks the following WIT shape, kept
//! here as reference so authoring tools and adapters can stay in
//! sync:
//!
//! ```text
//! package security-model:predicate@0.1.0;
//!
//! interface predicate {
//!     variant decision { allow, deny }
//!     record principal-ref { principal-type: string, id: string }
//!     variant attribute-value {
//!         bool(bool),
//!         string(string),
//!         u64(u64),
//!         s64(s64),
//!         datetime(string),
//!         bytes(list<u8>),
//!         principal(principal-ref),
//!         resource(string),
//!         absent,
//!     }
//!     record attribute-pair { name: string, value: attribute-value }
//!     record relationship-edge { name: string, from: string, to: string }
//!     record context {
//!         principal: principal-ref,
//!         attributes: list<attribute-pair>,
//!         relationships: list<relationship-edge>,
//!         now: s64,
//!         resource: option<string>,
//!     }
//!     evaluate: func(ctx: context) -> decision;
//! }
//!
//! world predicate-world {
//!     export predicate;
//! }
//! ```
//!
//! Real runtimes MUST reject a component whose actual imports are
//! not a subset of [`PredicateSpec::imports`] — that is the
//! FC-0031 §Phase 6 `import declaration` guarantee. The pure-Rust
//! reference executor has no imports to check and simply invokes
//! the closure.

use std::collections::BTreeMap;
use std::sync::Arc;

use security_model_core::PredicateSpec;

use crate::eval::{Decision, EvalError, RuleHooks};
use crate::{ApprovalDecision, ApprovalRegistry, IssuanceContext};

// ─── PredicateInput ─────────────────────────────────────────────────

/// The view onto an [`IssuanceContext`] a predicate sees. Kept as a
/// borrow of the context (not a clone) so the reference executor
/// never allocates; a Wasm-backed executor lowers this into the
/// `context` record on the WIT wire.
#[derive(Clone, Copy, Debug)]
pub struct PredicateInput<'a, 'm> {
    /// The [`IssuanceContext`] the rule evaluator is walking.
    pub context: &'a IssuanceContext<'m>,
}

// ─── Registry trait ─────────────────────────────────────────────────

/// The abstract predicate registry.
///
/// `resolve(id)` returns an owned clone of the declared
/// [`PredicateSpec`] for `id`, so a caller can inspect a
/// predicate's imports / signature without executing it. The owned
/// return keeps backends that store specs behind synchronisation
/// (a Mutex-guarded registry, a remote lookup) as honest
/// implementations without a leaked-reference workaround.
/// `evaluate(id, input)` runs the predicate and returns the
/// [`Decision`].
///
/// Both operations are fallible — a runtime backend may report
/// missing bytes, a content-hash mismatch, an unsigned spec in
/// production mode, or a component-model trap. The
/// [`PredicateError`] variants are exhaustive on the failure modes
/// FC-0031 §Phase 6 flags.
pub trait PredicateRegistry {
    /// Return an owned clone of the declared spec for `id`, or
    /// `Err(NotFound)`.
    fn resolve(&self, id: &str) -> Result<PredicateSpec, PredicateError>;

    /// Evaluate the predicate at `id` against `input`.
    fn evaluate(
        &self,
        id: &str,
        input: PredicateInput<'_, '_>,
    ) -> Result<Decision, PredicateError>;
}

/// Errors surfaced by [`PredicateRegistry`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PredicateError {
    /// The registry has no record of the id.
    #[error("predicate not found: {0}")]
    NotFound(String),
    /// A production registry rejected an unsigned spec.
    #[error("predicate `{0}` is unsigned; production registries reject unsigned specs")]
    UnsignedInProductionMode(String),
    /// The bytes the runtime fetched did not hash to the declared
    /// [`PredicateSpec::content_hash`].
    #[error("predicate `{id}` content hash mismatch: expected {expected}, got {actual}")]
    ContentHashMismatch {
        /// The offending predicate id.
        id: String,
        /// Declared hex hash.
        expected: String,
        /// Computed hex hash.
        actual: String,
    },
    /// The Wasm component's actual imports exceed
    /// [`PredicateSpec::imports`]. Never fires for the pure-Rust
    /// reference executor.
    #[error("predicate `{id}` imports {undeclared:?} but spec permits only {declared:?}")]
    ImportsExceedDeclaration {
        /// Predicate id.
        id: String,
        /// Imports the component actually references.
        undeclared: Vec<String>,
        /// The spec's declared import surface.
        declared: Vec<String>,
    },
    /// Runtime-level failure — component trap, out-of-fuel, malformed
    /// return value, missing export, …
    #[error("predicate `{id}` runtime failure: {reason}")]
    RuntimeFailure {
        /// Predicate id.
        id: String,
        /// Human-readable description.
        reason: String,
    },
}

// ─── Reference registry ─────────────────────────────────────────────

/// Type alias for the closure a [`ReferenceRegistry`] backs a
/// predicate with. Signature matches the WIT shape one-to-one so
/// swapping the reference impl for a Wasm-backed executor is a
/// pure-refactor: the closure moves behind a wasmos-runtime-api
/// call, the input marshalling identical.
pub type PredicateFn = Arc<
    dyn Fn(PredicateInput<'_, '_>) -> Result<Decision, PredicateError> + Send + Sync,
>;

/// An in-tree pure-Rust [`PredicateRegistry`]. Every predicate is a
/// closure. Intended for tests, fixtures, and rule-authoring
/// smoke tests; NOT for production, where the Wasm-backed executor
/// is authoritative.
#[derive(Clone, Default)]
pub struct ReferenceRegistry {
    entries: BTreeMap<String, ReferenceEntry>,
    /// When `true`, reject predicates whose spec is unsigned. Mirrors
    /// the "production mode" contract a real registry enforces —
    /// tests can flip this to exercise the error path.
    strict_signature: bool,
}

#[derive(Clone)]
struct ReferenceEntry {
    spec: PredicateSpec,
    closure: PredicateFn,
}

impl std::fmt::Debug for ReferenceEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReferenceEntry")
            .field("spec", &self.spec)
            .field("closure", &"<closure>")
            .finish()
    }
}

impl std::fmt::Debug for ReferenceRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReferenceRegistry")
            .field("entries", &self.entries)
            .field("strict_signature", &self.strict_signature)
            .finish()
    }
}

impl ReferenceRegistry {
    /// Empty registry, permissive signature mode (unsigned specs
    /// accepted).
    pub fn new() -> Self {
        Self::default()
    }

    /// Enable / disable strict signature mode. When enabled, calls
    /// on unsigned predicates return
    /// [`PredicateError::UnsignedInProductionMode`].
    pub fn with_strict_signature(mut self, strict: bool) -> Self {
        self.strict_signature = strict;
        self
    }

    /// Register a predicate under its `spec.id`. Replaces any
    /// prior registration with the same id. The registry does NOT
    /// verify that `closure` respects `spec.imports` — that
    /// invariant is a Wasm-side concern the reference impl cannot
    /// meaningfully enforce.
    pub fn register(&mut self, spec: PredicateSpec, closure: PredicateFn) {
        let id = spec.id.clone();
        self.entries.insert(id, ReferenceEntry { spec, closure });
    }

    /// Number of registered predicates.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True iff no predicates are registered.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl PredicateRegistry for ReferenceRegistry {
    fn resolve(&self, id: &str) -> Result<PredicateSpec, PredicateError> {
        self.entries
            .get(id)
            .map(|e| e.spec.clone())
            .ok_or_else(|| PredicateError::NotFound(id.to_string()))
    }

    fn evaluate(
        &self,
        id: &str,
        input: PredicateInput<'_, '_>,
    ) -> Result<Decision, PredicateError> {
        let entry = self
            .entries
            .get(id)
            .ok_or_else(|| PredicateError::NotFound(id.to_string()))?;
        if self.strict_signature && !entry.spec.is_signed() {
            return Err(PredicateError::UnsignedInProductionMode(id.to_string()));
        }
        (entry.closure)(input)
    }
}

// ─── RuleHooks adapter ──────────────────────────────────────────────

/// [`RuleHooks`] wired to a [`PredicateRegistry`] and, optionally, an
/// [`ApprovalRegistry`]. Callers construct this once per
/// evaluation and pass it to [`crate::evaluate`].
///
/// A caller that has only one registry can use [`NoApprovals`] /
/// [`NoPredicates`] to make the other seam an explicit "not wired"
/// error at rule-evaluation time. This matches the Phase 5 default
/// of failing loudly rather than silently allowing / denying.
pub struct RegistryHooks<'r, P, A> {
    /// The predicate backend.
    pub predicates: &'r P,
    /// The approval backend.
    pub approvals: &'r A,
}

impl<'r, P, A> RegistryHooks<'r, P, A> {
    /// Bundle a predicate registry with an approval registry.
    pub fn new(predicates: &'r P, approvals: &'r A) -> Self {
        Self {
            predicates,
            approvals,
        }
    }
}

impl<'r, P: PredicateRegistry, A: ApprovalRegistry> RuleHooks for RegistryHooks<'r, P, A> {
    fn evaluate_predicate(
        &self,
        id: &str,
        context: &IssuanceContext<'_>,
    ) -> Result<Decision, EvalError> {
        self.predicates
            .evaluate(id, PredicateInput { context })
            .map_err(|e| EvalError::NoPredicateHook(format!("{id}: {e}")))
    }

    fn evaluate_approval(
        &self,
        id: &str,
        context: &IssuanceContext<'_>,
    ) -> Result<Decision, EvalError> {
        match self.approvals.decide(id, context) {
            Ok(ApprovalDecision::Approved) => Ok(Decision::Allow),
            Ok(ApprovalDecision::Denied) => Ok(Decision::Deny),
            // Pending / Expired / Unknown all map to Deny at
            // rule-evaluation time — the caller can retry a
            // pending approval by re-evaluating later.
            Ok(_) => Ok(Decision::Deny),
            Err(e) => Err(EvalError::NoApprovalHook(format!("{id}: {e}"))),
        }
    }
}

/// A degenerate [`PredicateRegistry`] that fails every call with
/// [`PredicateError::NotFound`]. Pair with a real
/// [`ApprovalRegistry`] via [`RegistryHooks`] when a rule set does
/// not itself reference any predicates.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoPredicates;

impl PredicateRegistry for NoPredicates {
    fn resolve(&self, id: &str) -> Result<PredicateSpec, PredicateError> {
        Err(PredicateError::NotFound(id.to_string()))
    }
    fn evaluate(
        &self,
        id: &str,
        _: PredicateInput<'_, '_>,
    ) -> Result<Decision, PredicateError> {
        Err(PredicateError::NotFound(id.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AttributeValue, IdentityContext, NoApprovals, PrincipalRef, RelationshipEdge,
    };
    use security_model_core::{
        compile, AttributeDef, AttributeType, CapabilityDef, CompiledModel, IssuanceRule,
        ModelSource, PredicateContentHash, PrincipalType, RelationshipDef, RuleLiteral,
        SecurityModel,
    };
    use std::collections::BTreeMap;

    fn build_model() -> CompiledModel {
        let src = ModelSource {
            model: SecurityModel {
                namespace: "test:ns".into(),
                version: "1.0.0".into(),
                principals: vec![PrincipalType { name: "user".into() }],
                attributes: vec![AttributeDef {
                    principal: "user".into(),
                    name: "risk_score".into(),
                    ty: AttributeType::U64,
                }],
                relationships: vec![RelationshipDef {
                    name: "member-of".into(),
                    from: "user".into(),
                    to: "user".into(),
                }],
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
        let mut attributes = BTreeMap::new();
        attributes.insert("risk_score".into(), AttributeValue::U64(30));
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

    fn spec(id: &str, signed: bool) -> PredicateSpec {
        use security_model_core::PredicateSignature;
        PredicateSpec {
            id: id.into(),
            content_hash: PredicateContentHash([0x11; 32]),
            imports: Vec::new(),
            signature: if signed {
                Some(PredicateSignature {
                    algorithm: "EdDSA".into(),
                    signer: "did:web:signer".into(),
                    signature: vec![0xaa; 64],
                })
            } else {
                None
            },
        }
    }

    #[test]
    fn reference_registry_resolves_and_evaluates() {
        let mut reg = ReferenceRegistry::new();
        reg.register(
            spec("risk-under-50", false),
            Arc::new(|input| {
                let score = match input.context.identity.attribute("risk_score") {
                    Some(AttributeValue::U64(n)) => *n,
                    _ => return Ok(Decision::Deny),
                };
                Ok(if score < 50 {
                    Decision::Allow
                } else {
                    Decision::Deny
                })
            }),
        );
        let model = build_model();
        let ctx = IssuanceContext::new(&model, alice_ctx(), 0);
        assert_eq!(
            reg.evaluate("risk-under-50", PredicateInput { context: &ctx })
                .unwrap(),
            Decision::Allow
        );

        // Resolution surface exposes the spec so callers can inspect
        // imports / signature without running the predicate.
        let s = reg.resolve("risk-under-50").unwrap();
        assert_eq!(s.id, "risk-under-50");
        assert!(s.imports.is_empty());
        assert!(!s.is_signed());
    }

    #[test]
    fn reference_registry_reports_not_found() {
        let reg = ReferenceRegistry::new();
        let model = build_model();
        let ctx = IssuanceContext::new(&model, alice_ctx(), 0);
        assert_eq!(
            reg.evaluate("nope", PredicateInput { context: &ctx })
                .unwrap_err(),
            PredicateError::NotFound("nope".into())
        );
    }

    #[test]
    fn strict_signature_mode_rejects_unsigned_specs() {
        let mut reg = ReferenceRegistry::new().with_strict_signature(true);
        reg.register(spec("unsigned", false), Arc::new(|_| Ok(Decision::Allow)));
        let model = build_model();
        let ctx = IssuanceContext::new(&model, alice_ctx(), 0);
        let err = reg
            .evaluate("unsigned", PredicateInput { context: &ctx })
            .unwrap_err();
        assert!(matches!(err, PredicateError::UnsignedInProductionMode(_)));
    }

    #[test]
    fn strict_signature_accepts_signed_specs() {
        let mut reg = ReferenceRegistry::new().with_strict_signature(true);
        reg.register(spec("signed", true), Arc::new(|_| Ok(Decision::Allow)));
        let model = build_model();
        let ctx = IssuanceContext::new(&model, alice_ctx(), 0);
        assert_eq!(
            reg.evaluate("signed", PredicateInput { context: &ctx })
                .unwrap(),
            Decision::Allow
        );
    }

    #[test]
    fn registry_hooks_wires_predicate_rule_end_to_end() {
        // Composes Phase 5's evaluator with a real registry: a rule
        // that combines a native attribute compare with a Wasm
        // predicate. Proves the seams line up.
        use crate::evaluate;
        let mut reg = ReferenceRegistry::new();
        reg.register(
            spec("member-of-tegmentum", false),
            Arc::new(|input| {
                Ok(
                    if input
                        .context
                        .identity
                        .has_relationship_to("member-of", "user:tegmentum")
                    {
                        Decision::Allow
                    } else {
                        Decision::Deny
                    },
                )
            }),
        );
        let hooks = RegistryHooks::new(&reg, &NoApprovals);

        let rule = IssuanceRule::All {
            children: vec![
                IssuanceRule::Attribute {
                    attribute: "risk_score".into(),
                    op: security_model_core::CompareOp::Lt,
                    value: RuleLiteral::U64(50),
                },
                IssuanceRule::Predicate {
                    id: "member-of-tegmentum".into(),
                },
            ],
        };
        let model = build_model();
        let ctx = IssuanceContext::new(&model, alice_ctx(), 0);
        assert_eq!(evaluate(&rule, &ctx, &hooks).unwrap(), Decision::Allow);
    }

    #[test]
    fn registry_hooks_surfaces_missing_predicate_as_hook_error() {
        use crate::evaluate;
        let reg = ReferenceRegistry::new();
        let hooks = RegistryHooks::new(&reg, &NoApprovals);
        let rule = IssuanceRule::Predicate {
            id: "not-there".into(),
        };
        let model = build_model();
        let ctx = IssuanceContext::new(&model, alice_ctx(), 0);
        let err = evaluate(&rule, &ctx, &hooks).unwrap_err();
        assert!(matches!(err, EvalError::NoPredicateHook(_)));
    }
}
