//! FC-0031 Phase 8 — WIT-boundary interposition (pure decision
//! core).
//!
//! The FC-0031 §Phase 8 promise is:
//!
//! > calling an interface requires possessing authority for that
//! > interface.
//!
//! Realising that promise inside WasmOS requires two things: the
//! runtime plumbing (intercept a component call, hand the details
//! to a policy layer, honour its verdict) and the policy layer
//! itself (given the WIT call and the caller's authority, decide
//! allow/deny). This crate is the *policy layer* — a pure-Rust
//! decision core with no wasmtime dep. The plumbing lands in a
//! future `security-model-interposer-wasmos` adapter that layers
//! over `wasmos-runtime-api` per ADR-0029.
//!
//! # Split
//!
//! - [`InterceptionRequest`] carries what the runtime saw at the
//!   boundary: the caller principal, the WIT operation string, and
//!   the optional resource id extracted from the call parameters
//!   (per the model's [`security_model_core::CapabilityDef::resource_parameter`]).
//! - [`Interposer`] is the abstract seam. `ModelInterposer` is the
//!   in-tree impl that:
//!     1. resolves the WIT operation → [`CapabilityId`] via the
//!        compiled model,
//!     2. looks up the caller's [`AuthoritySet`] via an injected
//!        [`AuthorityLookup`],
//!     3. runs [`security_model_iam::verify_attenuation`] between
//!        the caller's authority and a single-grant "requested"
//!        authority.
//!
//! # Non-goals
//!
//! - No token parsing. Callers land a caller-principal → authority
//!   mapping in an [`AuthorityLookup`] — how the mapping was
//!   materialised (fc-verify, a cached broker, a static config) is
//!   the caller's concern.
//! - No FC-0011 typed constraint check. That's fc-broker's job;
//!   this crate reasons about capability presence + resource
//!   narrowing only. The two layers compose: an interposer allow
//!   is a *necessary* condition for a boundary call to proceed;
//!   the FC-0011 constraint predicates then run to check any
//!   attached constraints.

#![deny(missing_docs)]

use security_model_core::{CapabilityId, CompiledModel};
use security_model_iam::{
    verify_attenuation, AttenuationError, AttenuationSummary, AuthorityGrant, AuthoritySet,
    PrincipalRef,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

// ─── Interception request / decision ────────────────────────────────

/// What the runtime saw at a WIT boundary.
///
/// The `operation` field is the canonical WIT-operation string in
/// `namespace:package/interface.method@version` form — the same
/// key `CompiledModel::capability_id` accepts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterceptionRequest {
    /// The calling principal.
    pub caller: PrincipalRef,
    /// Canonical WIT operation string.
    pub operation: String,
    /// The resource identifier extracted from the WIT call
    /// parameters, when the operation is resource-scoped. `None`
    /// for interface-wide operations or when the runtime cannot
    /// extract a resource id.
    pub resource: Option<String>,
}

/// The interposer's verdict.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InterceptionDecision {
    /// The call may proceed. Carries the exact
    /// [`AttenuationSummary`] the underlying attenuation check
    /// produced so an audit log can record which parent grant
    /// authorised the invocation.
    Allow(AttenuationSummary),
    /// The call is denied. Carries the [`DenyReason`] a caller
    /// surfaces in the boundary error.
    Deny(DenyReason),
}

impl InterceptionDecision {
    /// True iff the decision is [`InterceptionDecision::Allow`].
    pub fn is_allow(&self) -> bool {
        matches!(self, InterceptionDecision::Allow(_))
    }

    /// True iff the decision is [`InterceptionDecision::Deny`].
    pub fn is_deny(&self) -> bool {
        matches!(self, InterceptionDecision::Deny(_))
    }
}

/// Why an interception was denied. Kept fine-grained so a caller
/// surfacing a WasmOS-boundary error can distinguish "no such
/// operation in the model" (a schema problem) from "caller has no
/// authority" (an authorisation problem).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DenyReason {
    /// The WIT operation isn't in the model's capability vocabulary.
    /// The caller — even with a maximally-permissive authority set
    /// — cannot invoke an operation the model does not know about.
    UnknownCapability {
        /// The offending operation string.
        operation: String,
    },
    /// The [`AuthorityLookup`] had no [`AuthoritySet`] for the
    /// caller. Semantically equivalent to "the caller carries no
    /// FortuneCookie" or "no cookie in the caller's chain granted
    /// this vocabulary."
    NoAuthority {
        /// The caller principal render.
        caller: String,
    },
    /// The caller HAS an [`AuthoritySet`] but it does not cover
    /// the requested capability / resource. Wraps the underlying
    /// [`AttenuationError`] for audit-trail granularity.
    Attenuation {
        /// The failure the attenuation checker produced.
        error: String,
    },
    /// The [`AuthorityLookup`] itself failed to answer — network
    /// error, storage failure, ...
    LookupFailure {
        /// The backend's diagnostic verbatim.
        detail: String,
    },
}

impl DenyReason {
    /// A short one-liner suitable for the WasmOS-boundary error
    /// message.
    pub fn summary(&self) -> String {
        match self {
            DenyReason::UnknownCapability { operation } => {
                format!("operation `{operation}` is not in the security model")
            }
            DenyReason::NoAuthority { caller } => {
                format!("caller `{caller}` has no authority set")
            }
            DenyReason::Attenuation { error } => {
                format!("attenuation refused: {error}")
            }
            DenyReason::LookupFailure { detail } => {
                format!("authority lookup failure: {detail}")
            }
        }
    }
}

// ─── Authority lookup seam ──────────────────────────────────────────

/// The abstract seam for "give me every capability this caller
/// currently holds." The interposer NEVER parses tokens; it asks
/// this trait, which is typically backed by an fc-verify session
/// or a broker-side cache.
pub trait AuthorityLookup {
    /// Return the [`AuthoritySet`] for `caller`. `None` means "no
    /// cookies for this caller." An [`AuthorityLookupError`]
    /// distinguishes "backend failed" from "caller is genuinely
    /// authority-less."
    fn lookup(
        &self,
        caller: &PrincipalRef,
    ) -> Result<Option<AuthoritySet>, AuthorityLookupError>;
}

/// Errors surfaced by [`AuthorityLookup`].
#[derive(Debug, Error)]
pub enum AuthorityLookupError {
    /// Transport / storage failure.
    #[error("authority lookup: {0}")]
    Backend(String),
}

/// An in-tree map-backed [`AuthorityLookup`]. Populate with
/// [`MemoryAuthorityLookup::insert`]; the map is authoritative —
/// a missing entry is `Ok(None)`.
#[derive(Debug, Default, Clone)]
pub struct MemoryAuthorityLookup {
    entries: std::collections::BTreeMap<PrincipalRef, AuthoritySet>,
}

impl MemoryAuthorityLookup {
    /// Empty lookup.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace the authority set for one caller.
    pub fn insert(&mut self, caller: PrincipalRef, set: AuthoritySet) -> Option<AuthoritySet> {
        self.entries.insert(caller, set)
    }
}

impl AuthorityLookup for MemoryAuthorityLookup {
    fn lookup(
        &self,
        caller: &PrincipalRef,
    ) -> Result<Option<AuthoritySet>, AuthorityLookupError> {
        Ok(self.entries.get(caller).cloned())
    }
}

// ─── FC-0032 generation-backed AuthorityLookup (feature-gated) ──────

#[cfg(feature = "fc0032-generation")]
mod fc0032_bridge {
    //! [`GenerationAuthorityLookup`] — FC-0031's [`AuthorityLookup`]
    //! backed by FC-0032's [`security_model_generation::GenerationStore`].
    //!
    //! On every `lookup(caller)`, reads the current live
    //! generation from the store, filters its grants by whether
    //! the grant's `PrincipalSelector` applies to `caller`, then
    //! projects the filtered rich `AuthoritySet` to the iam
    //! boundary shape via
    //! `security_model_authority::projection::project_to_iam`.
    //!
    //! Semantics of subject matching:
    //!
    //! - `PrincipalSelector::Component { name }` matches
    //!   `caller.principal_type == "component" && caller.id == name`.
    //! - `PrincipalSelector::AllOfType { principal_type }` matches
    //!   `caller.principal_type == principal_type`.
    //! - `PrincipalSelector::Principal { id: PrincipalId }` matches
    //!   when the interposer's compiled model resolves `caller` to
    //!   the same [`PrincipalId`]. Without a model, this variant
    //!   never matches (a conservative default — grants targeting
    //!   a specific principal by content-addressed id can't be
    //!   evaluated without the model that minted the id).
    use std::sync::Arc;

    use security_model_authority::{
        grant::PrincipalSelector, projection::project_to_iam, AuthoritySet as RichAuthoritySet,
    };
    use security_model_core::CompiledModel;
    use security_model_generation::GenerationStore;
    use security_model_iam::{AuthoritySet as IamAuthoritySet, PrincipalRef};

    use super::{AuthorityLookup, AuthorityLookupError};

    /// [`AuthorityLookup`] over the current live generation.
    pub struct GenerationAuthorityLookup {
        store: Arc<dyn GenerationStore>,
        model: Option<Arc<CompiledModel>>,
    }

    impl std::fmt::Debug for GenerationAuthorityLookup {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("GenerationAuthorityLookup")
                .field("has_model", &self.model.is_some())
                .finish()
        }
    }

    impl GenerationAuthorityLookup {
        /// Construct a bridge without a compiled model. Grants
        /// with `PrincipalSelector::Principal` never match; other
        /// selectors work as usual.
        pub fn new(store: Arc<dyn GenerationStore>) -> Self {
            Self { store, model: None }
        }

        /// Construct a bridge with a compiled model so
        /// `PrincipalSelector::Principal` grants can be evaluated
        /// against callers whose PrincipalRef resolves to a
        /// declared PrincipalId in the model.
        pub fn with_model(store: Arc<dyn GenerationStore>, model: Arc<CompiledModel>) -> Self {
            Self {
                store,
                model: Some(model),
            }
        }

        fn selector_matches(&self, selector: &PrincipalSelector, caller: &PrincipalRef) -> bool {
            match selector {
                PrincipalSelector::Component { name } => {
                    caller.principal_type == "component" && caller.id == *name
                }
                PrincipalSelector::AllOfType { principal_type } => {
                    caller.principal_type == *principal_type
                }
                PrincipalSelector::Principal { id } => {
                    // In the compiled model, `PrincipalId` is a
                    // content-hash of the principal *type name* —
                    // so a grant targeting `Principal { id }`
                    // applies to every caller whose declared
                    // principal_type maps to that same id.
                    match &self.model {
                        Some(model) => model
                            .principal_id(&caller.principal_type)
                            .map(|resolved| *resolved == *id)
                            .unwrap_or(false),
                        None => false,
                    }
                }
            }
        }
    }

    impl AuthorityLookup for GenerationAuthorityLookup {
        fn lookup(
            &self,
            caller: &PrincipalRef,
        ) -> Result<Option<IamAuthoritySet>, AuthorityLookupError> {
            let generation = self.store.current();
            let filtered: RichAuthoritySet = RichAuthoritySet::from_iter_canonical(
                generation
                    .authority
                    .iter()
                    .filter(|g| self.selector_matches(&g.subject, caller))
                    .cloned(),
            );
            if filtered.is_empty() {
                return Ok(None);
            }
            let projected = project_to_iam(&filtered).map_err(|e| {
                AuthorityLookupError::Backend(format!("projection: {e}"))
            })?;
            Ok(Some(projected))
        }
    }
}

#[cfg(feature = "fc0032-generation")]
pub use fc0032_bridge::GenerationAuthorityLookup;

// ─── Interposer trait + ModelInterposer impl ─────────────────────────

/// The abstract interposer seam. Real WIT-boundary adapters
/// implement this and hand every intercepted call to
/// [`Interposer::check`].
pub trait Interposer {
    /// Decide whether `request` may proceed.
    fn check(&self, request: &InterceptionRequest) -> InterceptionDecision;
}

/// The in-tree pure-Rust interposer: composes a
/// [`CompiledModel`] with an [`AuthorityLookup`] and runs the
/// FC-0031 §Phase 8 check.
///
/// The check does exactly three things per §Phase 8:
///
/// 1. Resolve the WIT operation → [`CapabilityId`] via the model.
///    Missing → [`DenyReason::UnknownCapability`].
/// 2. Look up the caller's [`AuthoritySet`]. Missing / empty →
///    [`DenyReason::NoAuthority`].
/// 3. Run [`verify_attenuation`] between the caller's set and a
///    single-grant "requested" set. Failure →
///    [`DenyReason::Attenuation`].
pub struct ModelInterposer<'m, L> {
    /// The compiled model that defines the vocabulary.
    pub model: &'m CompiledModel,
    /// The authority lookup backend.
    pub lookup: &'m L,
}

impl<'m, L> ModelInterposer<'m, L> {
    /// Construct an interposer over `model` and `lookup`.
    pub fn new(model: &'m CompiledModel, lookup: &'m L) -> Self {
        Self { model, lookup }
    }
}

impl<'m, L: AuthorityLookup> Interposer for ModelInterposer<'m, L> {
    fn check(&self, request: &InterceptionRequest) -> InterceptionDecision {
        // (1) Ground the WIT operation.
        let cap: CapabilityId = match self.model.capability_id(&request.operation) {
            Some(id) => *id,
            None => {
                return InterceptionDecision::Deny(DenyReason::UnknownCapability {
                    operation: request.operation.clone(),
                });
            }
        };

        // (2) Look up the caller's authority.
        let caller_authority = match self.lookup.lookup(&request.caller) {
            Ok(Some(set)) if !set.is_empty() => set,
            Ok(_) => {
                return InterceptionDecision::Deny(DenyReason::NoAuthority {
                    caller: request.caller.to_string(),
                });
            }
            Err(e) => {
                return InterceptionDecision::Deny(DenyReason::LookupFailure {
                    detail: e.to_string(),
                });
            }
        };

        // (3) Attenuate the requested grant against the caller's
        // set. The requested grant is a single-element set — a
        // maximally-narrow specialisation of the operation the
        // WIT call actually invoked.
        let requested = AuthoritySet::from_grants([AuthorityGrant {
            capability: cap,
            resource: request.resource.clone(),
        }]);
        match verify_attenuation(self.model, &caller_authority, &requested) {
            Ok(summary) => InterceptionDecision::Allow(summary),
            Err(err) => InterceptionDecision::Deny(DenyReason::Attenuation {
                error: match err {
                    AttenuationError::UnknownCapability(_) => {
                        // Caller referenced a capability the model
                        // does not have — treat identically to
                        // (1)'s UnknownCapability, but through
                        // the attenuation-error variant so audit
                        // logs still see it as an attenuation
                        // event rather than a schema pre-check.
                        format!("unknown capability id in caller's set: {err}")
                    }
                    AttenuationError::CapabilityNotInParent(_) => {
                        format!(
                            "caller has no grant for `{}`: {err}",
                            request.operation
                        )
                    }
                    AttenuationError::ResourceWidens { .. } => err.to_string(),
                },
            }),
        }
    }
}

#[cfg(all(test, feature = "fc0032-generation"))]
mod fc0032_bridge_tests {
    use super::*;
    use std::sync::Arc;

    use security_model_authority::{
        action::ActionSet, grant::{GrantBuilder, PrincipalSelector},
        provenance::{Provenance, ProvenanceOrigin},
        resource::{ResourcePattern, ResourceSelector},
        validity::ValidityInterval, AuthoritySet as RichAuthoritySet, DelegationPolicy,
    };
    use security_model_core::{CapabilityId, ENTITY_ID_LEN};
    use security_model_generation::{GenerationStore, MemoryGenerationStore};
    use security_model_iam::PrincipalRef;

    fn cap(seed: u8) -> CapabilityId {
        CapabilityId([seed; ENTITY_ID_LEN])
    }

    fn read_grant_for_component(name: &str, seed: u8) -> security_model_authority::Grant {
        GrantBuilder::new()
            .subject(PrincipalSelector::Component { name: name.into() })
            .capability(cap(seed))
            .actions(ActionSet::from_iter_impl(["read"]))
            .resources(ResourceSelector::single(ResourcePattern::exact("x")))
            .delegation(DelegationPolicy::forbidden())
            .validity(ValidityInterval::open())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot { machine_id: "m".into() },
                0,
            ))
            .build()
            .unwrap()
    }

    fn read_grant_all_of_type(ty: &str, seed: u8) -> security_model_authority::Grant {
        GrantBuilder::new()
            .subject(PrincipalSelector::AllOfType { principal_type: ty.into() })
            .capability(cap(seed))
            .actions(ActionSet::from_iter_impl(["read"]))
            .resources(ResourceSelector::single(ResourcePattern::exact("y")))
            .delegation(DelegationPolicy::forbidden())
            .validity(ValidityInterval::open())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot { machine_id: "m".into() },
                0,
            ))
            .build()
            .unwrap()
    }

    fn commit_generation(store: &MemoryGenerationStore, grants: Vec<security_model_authority::Grant>) {
        let authority = RichAuthoritySet::from_iter_canonical(grants);
        let id = store.propose(authority, None, 0).unwrap();
        store
            .record_verification(
                id,
                security_model_generation::VerificationStatus::Verified {
                    verification_hash: "test".into(),
                },
            )
            .unwrap();
        store.commit(id).unwrap();
    }

    #[test]
    fn lookup_returns_none_when_no_grant_matches_caller() {
        let store = Arc::new(MemoryGenerationStore::new()) as Arc<dyn GenerationStore>;
        // Empty generation → lookup returns None.
        let lookup = GenerationAuthorityLookup::new(store);
        let caller = PrincipalRef::new("component", "agent");
        assert!(lookup.lookup(&caller).unwrap().is_none());
    }

    #[test]
    fn lookup_matches_component_selector_by_name() {
        let store = MemoryGenerationStore::new();
        commit_generation(&store, vec![read_grant_for_component("agent", 0x11)]);
        let arc: Arc<dyn GenerationStore> = Arc::new(store);
        let lookup = GenerationAuthorityLookup::new(arc);
        let caller = PrincipalRef::new("component", "agent");
        let set = lookup.lookup(&caller).unwrap().expect("some");
        // Projection lands exactly one iam grant for the resource "x".
        assert_eq!(set.grants.len(), 1);
    }

    #[test]
    fn lookup_skips_component_grant_for_wrong_component() {
        let store = MemoryGenerationStore::new();
        commit_generation(&store, vec![read_grant_for_component("agent", 0x11)]);
        let arc: Arc<dyn GenerationStore> = Arc::new(store);
        let lookup = GenerationAuthorityLookup::new(arc);
        let caller = PrincipalRef::new("component", "other-agent");
        assert!(lookup.lookup(&caller).unwrap().is_none());
    }

    #[test]
    fn lookup_matches_all_of_type_selector() {
        let store = MemoryGenerationStore::new();
        commit_generation(&store, vec![read_grant_all_of_type("user", 0x22)]);
        let arc: Arc<dyn GenerationStore> = Arc::new(store);
        let lookup = GenerationAuthorityLookup::new(arc);
        let caller = PrincipalRef::new("user", "alice");
        let set = lookup.lookup(&caller).unwrap().expect("some");
        assert_eq!(set.grants.len(), 1);
    }

    #[test]
    fn lookup_skips_all_of_type_grant_for_wrong_type() {
        let store = MemoryGenerationStore::new();
        commit_generation(&store, vec![read_grant_all_of_type("user", 0x22)]);
        let arc: Arc<dyn GenerationStore> = Arc::new(store);
        let lookup = GenerationAuthorityLookup::new(arc);
        let caller = PrincipalRef::new("service", "s1");
        assert!(lookup.lookup(&caller).unwrap().is_none());
    }

    #[test]
    fn lookup_returns_only_grants_matching_the_caller() {
        // Two grants: one for the caller, one for a different component.
        // Only the caller's grant should appear in the projected iam
        // AuthoritySet — the interposer must never see other callers'
        // authority.
        let store = MemoryGenerationStore::new();
        commit_generation(
            &store,
            vec![
                read_grant_for_component("agent", 0x11),
                read_grant_for_component("other", 0x22),
            ],
        );
        let arc: Arc<dyn GenerationStore> = Arc::new(store);
        let lookup = GenerationAuthorityLookup::new(arc);
        let caller = PrincipalRef::new("component", "agent");
        let set = lookup.lookup(&caller).unwrap().expect("some");
        assert_eq!(set.grants.len(), 1);
        assert_eq!(set.grants[0].capability, cap(0x11));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use security_model_core::{
        compile, CapabilityDef, CompiledModel, ModelSource, PrincipalType, SecurityModel,
    };
    use security_model_iam::PrincipalRef;

    fn build_model() -> CompiledModel {
        use security_model_core::ResourceDef;
        let src = ModelSource {
            model: SecurityModel {
                namespace: "test:ns".into(),
                version: "1.0.0".into(),
                principals: vec![PrincipalType { name: "user".into() }],
                attributes: Vec::new(),
                relationships: Vec::new(),
                resources: vec![ResourceDef {
                    name: "path".into(),
                    wit_type: "wasi:fs/types.path".into(),
                }],
                capabilities: vec![
                    CapabilityDef {
                        operation: "wasi:fs/read@1.0.0".into(),
                        resource_parameter: Some("path".into()),
                    },
                    CapabilityDef {
                        operation: "wasi:fs/write@1.0.0".into(),
                        resource_parameter: Some("path".into()),
                    },
                ],
            },
        };
        compile(&src).expect("compile")
    }

    fn alice() -> PrincipalRef {
        PrincipalRef::new("user", "alice")
    }

    fn read_cap(model: &CompiledModel) -> CapabilityId {
        *model.capability_id("wasi:fs/read@1.0.0").unwrap()
    }

    fn write_cap(model: &CompiledModel) -> CapabilityId {
        *model.capability_id("wasi:fs/write@1.0.0").unwrap()
    }

    #[test]
    fn unknown_operation_denies_with_dedicated_reason() {
        let model = build_model();
        let lookup = MemoryAuthorityLookup::new();
        let interposer = ModelInterposer::new(&model, &lookup);
        let req = InterceptionRequest {
            caller: alice(),
            operation: "wasi:fs/format@1.0.0".into(),
            resource: None,
        };
        let d = interposer.check(&req);
        assert!(matches!(
            d,
            InterceptionDecision::Deny(DenyReason::UnknownCapability { .. })
        ));
    }

    #[test]
    fn missing_authority_set_denies() {
        let model = build_model();
        let lookup = MemoryAuthorityLookup::new(); // empty
        let interposer = ModelInterposer::new(&model, &lookup);
        let req = InterceptionRequest {
            caller: alice(),
            operation: "wasi:fs/read@1.0.0".into(),
            resource: None,
        };
        assert!(matches!(
            interposer.check(&req),
            InterceptionDecision::Deny(DenyReason::NoAuthority { .. })
        ));
    }

    #[test]
    fn unbounded_grant_allows_narrower_call() {
        // Caller holds `read` unbounded; boundary intercepts a
        // read call scoped to /etc. Allow, with an attenuation
        // summary naming the unbounded parent grant.
        let model = build_model();
        let read = read_cap(&model);
        let mut lookup = MemoryAuthorityLookup::new();
        lookup.insert(
            alice(),
            AuthoritySet::from_grants([AuthorityGrant::new(read)]),
        );
        let interposer = ModelInterposer::new(&model, &lookup);
        let req = InterceptionRequest {
            caller: alice(),
            operation: "wasi:fs/read@1.0.0".into(),
            resource: Some("/etc".into()),
        };
        match interposer.check(&req) {
            InterceptionDecision::Allow(sum) => {
                assert_eq!(sum.bindings.len(), 1);
                assert!(sum.bindings[0].parent.resource.is_none());
                assert_eq!(sum.bindings[0].child.resource.as_deref(), Some("/etc"));
            }
            other => panic!("expected Allow, got {other:?}"),
        }
    }

    #[test]
    fn scoped_only_grant_denies_widening_call() {
        // Caller only holds `read` scoped to /etc. A boundary call
        // for read /var must be denied.
        let model = build_model();
        let read = read_cap(&model);
        let mut lookup = MemoryAuthorityLookup::new();
        lookup.insert(
            alice(),
            AuthoritySet::from_grants([AuthorityGrant::resource_scoped(read, "/etc")]),
        );
        let interposer = ModelInterposer::new(&model, &lookup);
        let req = InterceptionRequest {
            caller: alice(),
            operation: "wasi:fs/read@1.0.0".into(),
            resource: Some("/var".into()),
        };
        assert!(matches!(
            interposer.check(&req),
            InterceptionDecision::Deny(DenyReason::Attenuation { .. })
        ));
    }

    #[test]
    fn caller_missing_the_specific_capability_denies() {
        // Caller only holds `read`; boundary is a `write` call.
        let model = build_model();
        let read = read_cap(&model);
        let mut lookup = MemoryAuthorityLookup::new();
        lookup.insert(
            alice(),
            AuthoritySet::from_grants([AuthorityGrant::new(read)]),
        );
        let interposer = ModelInterposer::new(&model, &lookup);
        let req = InterceptionRequest {
            caller: alice(),
            operation: "wasi:fs/write@1.0.0".into(),
            resource: None,
        };
        match interposer.check(&req) {
            InterceptionDecision::Deny(DenyReason::Attenuation { error }) => {
                assert!(error.contains("read") || error.contains("write") || error.contains("no grant"));
            }
            other => panic!("expected Attenuation deny, got {other:?}"),
        }
    }

    #[test]
    fn lookup_backend_failure_surfaces_as_deny_lookup_failure() {
        struct FailingLookup;
        impl AuthorityLookup for FailingLookup {
            fn lookup(
                &self,
                _: &PrincipalRef,
            ) -> Result<Option<AuthoritySet>, AuthorityLookupError> {
                Err(AuthorityLookupError::Backend("kv-store down".into()))
            }
        }
        let model = build_model();
        let lookup = FailingLookup;
        let interposer = ModelInterposer::new(&model, &lookup);
        let req = InterceptionRequest {
            caller: alice(),
            operation: "wasi:fs/read@1.0.0".into(),
            resource: None,
        };
        assert!(matches!(
            interposer.check(&req),
            InterceptionDecision::Deny(DenyReason::LookupFailure { .. })
        ));
    }

    #[test]
    fn deny_reason_summary_is_operator_readable() {
        let d = DenyReason::UnknownCapability {
            operation: "x/y@1".into(),
        };
        assert!(d.summary().contains("x/y@1"));

        let d = DenyReason::NoAuthority {
            caller: "user:alice".into(),
        };
        assert!(d.summary().contains("user:alice"));
    }

    #[test]
    fn empty_authority_set_denies_like_none() {
        // Populating the lookup with an empty AuthoritySet is
        // semantically equivalent to no entry at all — a caller
        // with a Vec-of-zero authority holds no capabilities.
        let model = build_model();
        let mut lookup = MemoryAuthorityLookup::new();
        lookup.insert(alice(), AuthoritySet::new());
        let interposer = ModelInterposer::new(&model, &lookup);
        let req = InterceptionRequest {
            caller: alice(),
            operation: "wasi:fs/read@1.0.0".into(),
            resource: None,
        };
        assert!(matches!(
            interposer.check(&req),
            InterceptionDecision::Deny(DenyReason::NoAuthority { .. })
        ));
    }

    #[test]
    fn write_cap_used_in_dependent_flow() {
        // Sanity: multi-capability caller with the specific one
        // asked-for allows.
        let model = build_model();
        let mut lookup = MemoryAuthorityLookup::new();
        lookup.insert(
            alice(),
            AuthoritySet::from_grants([
                AuthorityGrant::new(read_cap(&model)),
                AuthorityGrant::new(write_cap(&model)),
            ]),
        );
        let interposer = ModelInterposer::new(&model, &lookup);
        let req = InterceptionRequest {
            caller: alice(),
            operation: "wasi:fs/write@1.0.0".into(),
            resource: Some("/tmp".into()),
        };
        assert!(interposer.check(&req).is_allow());
    }
}
