//! FC-0031 Phase 4 — TegmentumIAM integration substrate.
//!
//! The [`security_model_core`] crate answers *"what security concepts
//! exist in this application?"*. This crate answers the load-bearing
//! next question §2.2 poses:
//!
//! > "Which principal is participating, and what identity facts can be
//! > established about it?"
//!
//! # Surface
//!
//! - [`PrincipalRef`] — a typed reference to a specific principal
//!   (`user:alice`, `service:build-bot`, …).
//! - [`AttributeValue`] — a resolved attribute value shaped to match
//!   [`security_model_core::AttributeType`].
//! - [`RelationshipEdge`] — a claim like `member-of(alice, tegmentum)`.
//! - [`IdentityContext`] — the whole snapshot of "what does IAM say
//!   about this principal right now."
//! - [`IdentityResolver`] — the abstract seam. Real backends
//!   (TegmentumIAM, SPIFFE, OIDC, …) live outside this crate; the
//!   in-tree [`MemoryIdentityResolver`] is intended for tests, fixtures,
//!   and demo runs.
//! - [`IssuanceContext`] — bundles a [`CompiledModel`] with an
//!   [`IdentityContext`], a wall-clock `now`, and (optionally) the
//!   resource under consideration. Phase 5's issuance-rule evaluator
//!   consumes this shape.
//!
//! # Non-goals
//!
//! - No network I/O. Real IAM backends layer atop this crate.
//! - No policy language. Phase 5's rule AST goes on top of this crate
//!   (or [`security_model_core`], TBD); §2.2 warns that TegmentumIAM
//!   MUST NOT decide policy solely from identity.
//! - No wasmtime linkage. Predicate execution (Phase 6) lives
//!   downstream and receives the [`IssuanceContext`] evaluated so far.

#![deny(missing_docs)]

use std::collections::BTreeMap;

use security_model_core::{AttributeType, CompiledModel};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub mod approval;
pub mod delegation;
pub mod eval;
pub mod predicate;
pub mod trace;
pub use approval::{
    ApprovalDecision, ApprovalError, ApprovalRegistry, MemoryApprovalRegistry, NoApprovals,
};
pub use delegation::{
    verify_attenuation, AttenuationError, AttenuationSummary, AuthorityGrant, AuthoritySet,
    GrantBinding,
};
pub use eval::{evaluate, Decision, EvalError, IndeterminateReason, NoHooks, RuleHooks};
pub use predicate::{
    NoPredicates, PredicateError, PredicateFn, PredicateInput, PredicateRegistry,
    ReferenceRegistry, RegistryHooks,
};
pub use trace::{evaluate_traced, Step, StepKind, Trace};

// ─── Principal references ────────────────────────────────────────────

/// A typed principal reference — the on-the-wire form of "who is
/// participating" that TegmentumIAM produces and downstream layers
/// consume.
///
/// `principal_type` is the category name declared in the model
/// (`user`, `service`, `agent`, …); `id` is a stable identifier
/// scoped to that category (typically an opaque IdP subject id, an
/// email, a SPIFFE URI, …).
///
/// The pair renders as `type:id` (e.g. `user:alice`). The colon form
/// is idiomatic in the FC-0031 §2.2 examples and is what
/// [`PrincipalRef::fmt`] / [`PrincipalRef::to_string`] emit.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PrincipalRef {
    /// Principal category — MUST match a
    /// [`security_model_core::PrincipalType::name`] entry when this
    /// reference is grounded through a compiled model.
    pub principal_type: String,
    /// Identifier within that category. Opaque to this crate.
    pub id: String,
}

impl PrincipalRef {
    /// Construct a [`PrincipalRef`] from separately-supplied type + id
    /// strings. Convenience for tests and demo backends.
    pub fn new(principal_type: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            principal_type: principal_type.into(),
            id: id.into(),
        }
    }

    /// Parse a `type:id` render into a [`PrincipalRef`]. The split is
    /// at the FIRST colon, so `id` may itself contain colons (e.g.
    /// `spiffe://…`).
    ///
    /// # Errors
    ///
    /// Returns [`PrincipalParseError::MissingSeparator`] when the
    /// input has no `:`, and [`PrincipalParseError::EmptyComponent`]
    /// when either half is empty.
    pub fn parse(s: &str) -> Result<Self, PrincipalParseError> {
        match s.find(':') {
            None => Err(PrincipalParseError::MissingSeparator),
            Some(i) => {
                let (ty, rest) = s.split_at(i);
                let id = &rest[1..];
                if ty.is_empty() || id.is_empty() {
                    return Err(PrincipalParseError::EmptyComponent);
                }
                Ok(Self::new(ty, id))
            }
        }
    }
}

impl std::fmt::Display for PrincipalRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.principal_type, self.id)
    }
}

/// Errors surfaced by [`PrincipalRef::parse`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PrincipalParseError {
    /// No `:` separator in the input.
    #[error("principal reference must contain a ':' separator")]
    MissingSeparator,
    /// Either the type or the id half was empty.
    #[error("principal reference has an empty type or id")]
    EmptyComponent,
}

// ─── Attribute values ────────────────────────────────────────────────

/// A concrete attribute value produced by an
/// [`IdentityResolver`]. The variants mirror
/// [`security_model_core::AttributeType`] so a resolver's answer for
/// a given attribute definition is either a matching variant here or
/// [`AttributeValue::Absent`].
///
/// `Absent` is deliberately distinct from "no attribute value in the
/// map at all" — an IdP may know that the attribute exists on the
/// principal but currently carries no value (a nullable column, a
/// pending onboarding step). Rule evaluators need to distinguish
/// "unknown to IAM" from "known-but-null".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum AttributeValue {
    /// Boolean value.
    Bool(bool),
    /// UTF-8 string value.
    String(String),
    /// Unsigned 64-bit value.
    U64(u64),
    /// Signed 64-bit value.
    S64(i64),
    /// RFC-3339 wall-clock instant — carried as a String to keep this
    /// crate free of `chrono`/`time`; downstream rule evaluators are
    /// free to parse it however they need.
    Datetime(String),
    /// Opaque byte string.
    Bytes(Vec<u8>),
    /// Principal reference — used for attributes typed
    /// `AttributeType::Principal`.
    Principal(PrincipalRef),
    /// Resource identifier — used for attributes typed
    /// `AttributeType::Resource`. Opaque string in this layer.
    Resource(String),
    /// The IAM backend answered "the attribute is known to exist on
    /// this principal but is currently unset." See variant docs on
    /// [`AttributeValue`] for the rationale.
    Absent,
}

impl AttributeValue {
    /// Return the [`AttributeType`] this value is shaped for, or
    /// `None` when the value is [`AttributeValue::Absent`]
    /// (type-erased sentinel).
    pub fn ty(&self) -> Option<AttributeType> {
        match self {
            AttributeValue::Bool(_) => Some(AttributeType::Bool),
            AttributeValue::String(_) => Some(AttributeType::String),
            AttributeValue::U64(_) => Some(AttributeType::U64),
            AttributeValue::S64(_) => Some(AttributeType::S64),
            AttributeValue::Datetime(_) => Some(AttributeType::Datetime),
            AttributeValue::Bytes(_) => Some(AttributeType::Bytes),
            AttributeValue::Principal(_) => Some(AttributeType::Principal),
            AttributeValue::Resource(_) => Some(AttributeType::Resource),
            AttributeValue::Absent => None,
        }
    }
}

// ─── Relationship edges ─────────────────────────────────────────────

/// A single relationship claim — `<name>(<from>, <to>)`. Endpoints
/// use two `String`s rather than [`PrincipalRef`] because
/// FC-0031 §9 allows a relationship endpoint to be either a
/// principal or a resource; keeping the shape as raw text at this
/// layer lets a resolver honestly encode both cases and defers the
/// grounding check to [`IssuanceContext::validate`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RelationshipEdge {
    /// Relationship name; MUST match a
    /// [`security_model_core::RelationshipDef::name`] entry when
    /// grounded.
    pub name: String,
    /// Source endpoint (typically a `type:id` principal render).
    pub from: String,
    /// Destination endpoint.
    pub to: String,
}

impl RelationshipEdge {
    /// Build an edge from three separately-supplied strings.
    pub fn new(
        name: impl Into<String>,
        from: impl Into<String>,
        to: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            from: from.into(),
            to: to.into(),
        }
    }
}

// ─── Identity context ────────────────────────────────────────────────

/// The snapshot of "what does IAM currently claim about this
/// principal" — the [`IdentityResolver`] output.
///
/// Attributes are keyed on the attribute name only (unique per
/// principal category, per FC-0031 §8). Relationships name outgoing
/// edges from `principal`; edges terminating at `principal` from
/// elsewhere are not modelled at this layer — an evaluator that
/// needs the reverse direction fetches it through a second resolver
/// call in the reverse orientation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityContext {
    /// The principal these facts describe.
    pub principal: PrincipalRef,
    /// Resolved attribute values, keyed by attribute name.
    pub attributes: BTreeMap<String, AttributeValue>,
    /// Outgoing relationship edges from `principal`.
    pub relationships: Vec<RelationshipEdge>,
}

impl IdentityContext {
    /// Look up an attribute by name. Returns `None` when the resolver
    /// didn't populate the entry at all, or
    /// `Some(&AttributeValue::Absent)` when it was known but unset.
    pub fn attribute(&self, name: &str) -> Option<&AttributeValue> {
        self.attributes.get(name)
    }

    /// Return true iff the identity context carries a relationship
    /// with `name` terminating at `to`. Matches on the `from`
    /// endpoint being `principal`'s canonical `type:id` render.
    pub fn has_relationship_to(&self, name: &str, to: &str) -> bool {
        let self_render = self.principal.to_string();
        self.relationships
            .iter()
            .any(|e| e.name == name && e.from == self_render && e.to == to)
    }
}

// ─── Resolver seam ───────────────────────────────────────────────────

/// The abstract identity-resolver seam. Real backends
/// (TegmentumIAM, SPIFFE, OIDC, …) implement this trait; the
/// in-tree [`MemoryIdentityResolver`] serves fixtures.
///
/// A resolver's job is answering:
///
/// > Given a principal reference, produce every attribute + outgoing
/// > relationship the backend currently knows about.
///
/// The compiler layer never speaks HTTP — the resolver seam is the
/// only surface where a real backend lands.
pub trait IdentityResolver {
    /// Fetch the identity context for `principal`. Returns
    /// `Err(NotFound)` when the backend has no record of the
    /// principal at all; other errors surface as
    /// [`ResolveError::Backend`].
    fn resolve(&self, principal: &PrincipalRef) -> Result<IdentityContext, ResolveError>;
}

/// Errors surfaced by [`IdentityResolver::resolve`].
#[derive(Debug, Error)]
pub enum ResolveError {
    /// The backend has no record of the principal.
    #[error("principal not found: {0}")]
    NotFound(String),
    /// The backend failed to answer — network error, timeout,
    /// misconfiguration, …
    #[error("identity backend error: {0}")]
    Backend(String),
}

/// An in-memory [`IdentityResolver`] used by tests, fixtures, and
/// demo runs. Populate with [`MemoryIdentityResolver::insert`]; every
/// entry is a fully-formed [`IdentityContext`] the caller pre-built.
///
/// The store is authoritative — `resolve` returns
/// [`ResolveError::NotFound`] for any principal not previously
/// inserted, matching the semantics a real remote backend would
/// give.
#[derive(Debug, Default, Clone)]
pub struct MemoryIdentityResolver {
    entries: BTreeMap<PrincipalRef, IdentityContext>,
}

impl MemoryIdentityResolver {
    /// Empty resolver.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace the identity context for one principal.
    /// Returns the previous entry if there was one.
    pub fn insert(&mut self, ctx: IdentityContext) -> Option<IdentityContext> {
        let key = ctx.principal.clone();
        self.entries.insert(key, ctx)
    }

    /// Number of principals in the store.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True iff the store has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl IdentityResolver for MemoryIdentityResolver {
    fn resolve(&self, principal: &PrincipalRef) -> Result<IdentityContext, ResolveError> {
        self.entries
            .get(principal)
            .cloned()
            .ok_or_else(|| ResolveError::NotFound(principal.to_string()))
    }
}

// ─── Issuance context ────────────────────────────────────────────────

/// The bundle of facts an issuance-time decision needs (Phase 5's
/// rule evaluator, Phase 7's delegation check, and eventually
/// Phase 9's async approval hook all consume this shape).
///
/// It composes:
///
/// - the compiled model (the vocabulary),
/// - the resolved identity (the "who + what facts"),
/// - a wall-clock instant (for time-bounded rules),
/// - an optional resource ref (the "what are we deciding about").
#[derive(Clone, Debug)]
pub struct IssuanceContext<'m> {
    /// Compiled security model — vocabulary + entity ids.
    pub model: &'m CompiledModel,
    /// Resolved identity claims about `identity.principal`.
    pub identity: IdentityContext,
    /// Wall-clock seconds since the POSIX epoch. Used by
    /// time-sensitive issuance rules.
    pub now: i64,
    /// Optional resource identifier the decision is scoped to.
    /// `None` for interface-wide operations.
    pub resource: Option<String>,
}

impl<'m> IssuanceContext<'m> {
    /// Construct an [`IssuanceContext`] from its parts. The resource
    /// slot is left `None`; callers grounded on a specific resource
    /// set it via [`IssuanceContext::with_resource`].
    pub fn new(
        model: &'m CompiledModel,
        identity: IdentityContext,
        now: i64,
    ) -> Self {
        Self {
            model,
            identity,
            now,
            resource: None,
        }
    }

    /// Set the resource slot.
    pub fn with_resource(mut self, resource: impl Into<String>) -> Self {
        self.resource = Some(resource.into());
        self
    }

    /// Structural validation — check that every identity claim
    /// resolves against the compiled model.
    ///
    /// Specifically:
    ///
    /// - the principal's category is a
    ///   [`security_model_core::PrincipalType`] in the model;
    /// - every attribute name is defined for that category (or
    ///   surfaces as [`ContextValidationError::UnknownAttribute`]);
    /// - every attribute value's type (when not `Absent`) matches
    ///   the model's declared type;
    /// - every relationship edge names a known
    ///   [`security_model_core::RelationshipDef`].
    ///
    /// This is a shallow structural check — it says nothing about
    /// whether the *facts* are true, only that they're shaped
    /// correctly against the model's vocabulary.
    pub fn validate(&self) -> Result<(), ContextValidationError> {
        // Principal type must be a category in the model.
        if !self
            .model
            .source
            .principals
            .iter()
            .any(|p| p.name == self.identity.principal.principal_type)
        {
            return Err(ContextValidationError::UnknownPrincipalType(
                self.identity.principal.principal_type.clone(),
            ));
        }

        // Every attribute name must be defined for this principal
        // type, and every non-Absent value must match the declared
        // AttributeType.
        for (name, value) in &self.identity.attributes {
            let def = self.model.source.attributes.iter().find(|a| {
                a.principal == self.identity.principal.principal_type && &a.name == name
            });
            let def = match def {
                Some(d) => d,
                None => {
                    return Err(ContextValidationError::UnknownAttribute {
                        principal: self.identity.principal.principal_type.clone(),
                        attribute: name.clone(),
                    })
                }
            };
            if let Some(actual) = value.ty() {
                if actual != def.ty {
                    return Err(ContextValidationError::AttributeTypeMismatch {
                        principal: self.identity.principal.principal_type.clone(),
                        attribute: name.clone(),
                        expected: def.ty,
                        actual,
                    });
                }
            }
        }

        // Every relationship name must be a defined relationship in
        // the model.
        for edge in &self.identity.relationships {
            if !self
                .model
                .source
                .relationships
                .iter()
                .any(|r| r.name == edge.name)
            {
                return Err(ContextValidationError::UnknownRelationship(edge.name.clone()));
            }
        }
        Ok(())
    }
}

/// Errors surfaced by [`IssuanceContext::validate`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ContextValidationError {
    /// The principal's category is not declared in the model.
    #[error("unknown principal type: {0}")]
    UnknownPrincipalType(String),
    /// An attribute name in the identity context is not defined for
    /// the principal category.
    #[error("unknown attribute `{attribute}` for principal `{principal}`")]
    UnknownAttribute {
        /// Principal category the attribute was seen on.
        principal: String,
        /// The offending attribute name.
        attribute: String,
    },
    /// A resolved attribute's runtime type does not match the model.
    #[error(
        "attribute `{principal}.{attribute}` has type {actual:?}, model expected {expected:?}"
    )]
    AttributeTypeMismatch {
        /// Principal category.
        principal: String,
        /// Attribute name.
        attribute: String,
        /// Model-declared type.
        expected: AttributeType,
        /// Actual value type produced by the resolver.
        actual: AttributeType,
    },
    /// A relationship edge names an undefined relationship.
    #[error("unknown relationship: {0}")]
    UnknownRelationship(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use security_model_core::{
        compile, AttributeDef, AttributeType, CapabilityDef, ModelSource, PrincipalType,
        RelationshipDef, SecurityModel,
    };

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
                        name: "email".into(),
                        ty: AttributeType::String,
                    },
                    AttributeDef {
                        principal: "user".into(),
                        name: "verified".into(),
                        ty: AttributeType::Bool,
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

    fn alice() -> PrincipalRef {
        PrincipalRef::new("user", "alice")
    }

    fn alice_ctx() -> IdentityContext {
        let mut attributes = BTreeMap::new();
        attributes.insert(
            "email".into(),
            AttributeValue::String("alice@tegmentum".into()),
        );
        attributes.insert("verified".into(), AttributeValue::Bool(true));
        IdentityContext {
            principal: alice(),
            attributes,
            relationships: vec![RelationshipEdge::new("member-of", "user:alice", "user:bob")],
        }
    }

    // ── PrincipalRef ────────────────────────────────────────────

    #[test]
    fn principal_ref_display_renders_type_colon_id() {
        assert_eq!(alice().to_string(), "user:alice");
    }

    #[test]
    fn principal_ref_parse_round_trips_simple() {
        let p = PrincipalRef::parse("service:build-bot").unwrap();
        assert_eq!(p.principal_type, "service");
        assert_eq!(p.id, "build-bot");
    }

    #[test]
    fn principal_ref_parse_preserves_extra_colons_in_id() {
        // `spiffe://…` values contain further colons; the parse must
        // split only at the first colon.
        let p = PrincipalRef::parse("spiffe:spiffe://example.com/svc").unwrap();
        assert_eq!(p.principal_type, "spiffe");
        assert_eq!(p.id, "spiffe://example.com/svc");
    }

    #[test]
    fn principal_ref_parse_rejects_missing_separator() {
        assert_eq!(
            PrincipalRef::parse("alice"),
            Err(PrincipalParseError::MissingSeparator)
        );
    }

    #[test]
    fn principal_ref_parse_rejects_empty_components() {
        assert_eq!(
            PrincipalRef::parse(":x"),
            Err(PrincipalParseError::EmptyComponent)
        );
        assert_eq!(
            PrincipalRef::parse("user:"),
            Err(PrincipalParseError::EmptyComponent)
        );
    }

    // ── AttributeValue ──────────────────────────────────────────

    #[test]
    fn attribute_value_ty_matches_variant() {
        assert_eq!(
            AttributeValue::Bool(false).ty(),
            Some(AttributeType::Bool)
        );
        assert_eq!(
            AttributeValue::String("x".into()).ty(),
            Some(AttributeType::String)
        );
        assert_eq!(AttributeValue::Absent.ty(), None);
    }

    // ── IdentityContext ─────────────────────────────────────────

    #[test]
    fn identity_context_attribute_lookup() {
        let ctx = alice_ctx();
        assert!(matches!(
            ctx.attribute("verified"),
            Some(AttributeValue::Bool(true))
        ));
        assert!(ctx.attribute("nonexistent").is_none());
    }

    #[test]
    fn identity_context_has_relationship_to() {
        let ctx = alice_ctx();
        assert!(ctx.has_relationship_to("member-of", "user:bob"));
        assert!(!ctx.has_relationship_to("member-of", "user:eve"));
        assert!(!ctx.has_relationship_to("owns", "user:bob"));
    }

    // ── MemoryIdentityResolver ─────────────────────────────────

    #[test]
    fn memory_resolver_returns_inserted_context() {
        let mut r = MemoryIdentityResolver::new();
        assert!(r.is_empty());
        r.insert(alice_ctx());
        assert_eq!(r.len(), 1);
        let out = r.resolve(&alice()).expect("alice present");
        assert_eq!(out.principal, alice());
        assert!(matches!(
            out.attributes.get("verified"),
            Some(AttributeValue::Bool(true))
        ));
    }

    #[test]
    fn memory_resolver_missing_principal_is_not_found() {
        let r = MemoryIdentityResolver::new();
        let err = r
            .resolve(&PrincipalRef::new("user", "ghost"))
            .expect_err("nothing inserted");
        match err {
            ResolveError::NotFound(who) => assert_eq!(who, "user:ghost"),
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    // ── IssuanceContext::validate ──────────────────────────────

    #[test]
    fn validate_accepts_grounded_identity() {
        let model = build_model();
        let ctx = IssuanceContext::new(&model, alice_ctx(), 1_800_000_000);
        ctx.validate().expect("well-grounded");
    }

    #[test]
    fn validate_rejects_unknown_principal_type() {
        let model = build_model();
        let mut id = alice_ctx();
        id.principal = PrincipalRef::new("robot", "r2d2");
        let ctx = IssuanceContext::new(&model, id, 0);
        assert!(matches!(
            ctx.validate(),
            Err(ContextValidationError::UnknownPrincipalType(k)) if k == "robot"
        ));
    }

    #[test]
    fn validate_rejects_unknown_attribute() {
        let model = build_model();
        let mut id = alice_ctx();
        id.attributes
            .insert("unknown".into(), AttributeValue::Bool(true));
        let ctx = IssuanceContext::new(&model, id, 0);
        match ctx.validate() {
            Err(ContextValidationError::UnknownAttribute {
                principal,
                attribute,
            }) => {
                assert_eq!(principal, "user");
                assert_eq!(attribute, "unknown");
            }
            other => panic!("expected UnknownAttribute, got {other:?}"),
        }
    }

    #[test]
    fn validate_rejects_type_mismatch() {
        // `email` is String; feed it a Bool.
        let model = build_model();
        let mut id = alice_ctx();
        id.attributes.insert("email".into(), AttributeValue::Bool(false));
        let ctx = IssuanceContext::new(&model, id, 0);
        match ctx.validate() {
            Err(ContextValidationError::AttributeTypeMismatch {
                expected,
                actual,
                attribute,
                ..
            }) => {
                assert_eq!(expected, AttributeType::String);
                assert_eq!(actual, AttributeType::Bool);
                assert_eq!(attribute, "email");
            }
            other => panic!("expected AttributeTypeMismatch, got {other:?}"),
        }
    }

    #[test]
    fn validate_accepts_absent_regardless_of_declared_type() {
        // Absent is deliberately type-erased and validates against
        // any declared type — the "known but unset" sentinel MUST
        // NOT trigger a mismatch.
        let model = build_model();
        let mut id = alice_ctx();
        id.attributes.insert("email".into(), AttributeValue::Absent);
        let ctx = IssuanceContext::new(&model, id, 0);
        ctx.validate().expect("absent should be accepted");
    }

    #[test]
    fn validate_rejects_unknown_relationship() {
        let model = build_model();
        let mut id = alice_ctx();
        id.relationships.push(RelationshipEdge::new(
            "acts-for",
            "user:alice",
            "user:bob",
        ));
        let ctx = IssuanceContext::new(&model, id, 0);
        assert!(matches!(
            ctx.validate(),
            Err(ContextValidationError::UnknownRelationship(k)) if k == "acts-for"
        ));
    }

    #[test]
    fn issuance_context_carries_resource_when_set() {
        let model = build_model();
        let ctx = IssuanceContext::new(&model, alice_ctx(), 42).with_resource("repo:wasmos");
        assert_eq!(ctx.resource.as_deref(), Some("repo:wasmos"));
        assert_eq!(ctx.now, 42);
    }
}
