//! FC-0030 host-side response dispatcher.
//!
//! Normative references:
//!
//! * FC-0030 §4.2 — the `human-response` WIT surface this crate
//!   implements host-side: `get-challenge` fetches the typed prompt,
//!   `respond` submits an authenticated response.
//! * FC-0030 §5 — bootstrap. Before returning a challenge or
//!   accepting a response, this crate verifies the caller principal
//!   is in the request's eligible-responders set. In MVP the
//!   eligibility set is a single principal or a role reference the
//!   registry expands (`fc-contact-registry::PrincipalReference`).
//! * FC-0030 §8.2 — response-channel authentication. This crate
//!   assumes the transport has already authenticated the caller; the
//!   `caller` argument on every method is the authenticated principal
//!   identity the transport supplies. Unauthenticated callers must
//!   never reach these methods.
//! * FC-0030 §8.5 — response replay. The underlying store's single-
//!   shot requirement satisfaction (FC-0029 §46 via
//!   `MemoryAuthorizationStore::submit_value`) is the primary
//!   defence; this crate additionally maps a replay attempt into an
//!   idempotent "already-satisfied" result so a UI retry does not
//!   surface as an error to the human.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use thiserror::Error;

use fc_audit::{AuditEvent, EventKind};
use fc_authz_manager::{AuthorizationRequestManager, ManagerError};
use fc_authz_request::{
    AuthorizationOutcome, RequestState, RequirementId, SatisfiedValue,
};
#[cfg(test)]
use fc_authz_request::RequestId;
use fc_authz_store::StoreError;
use fc_contact_registry::{ContactRegistry, PrincipalReference, RegistryError};
use fc_human_contact::{Challenge, ChallengeId, Response};

/// Errors the response service surfaces.
///
/// Kept as a small enum so a WIT layer (FC-0030 §4.2's
/// `response-error`) can map 1-to-1 into a variant without a lossy
/// re-encoding.
#[derive(Debug, Error)]
pub enum ResponseError {
    /// Caller is not in the request's eligible-responders set (§5,
    /// §8.2). Returned for both `get_challenge` and `respond` when
    /// the authenticated principal cannot answer the challenge.
    #[error("caller {caller:?} is not authorized to answer challenge {challenge_id}")]
    NotAuthorized {
        /// Authenticated principal the caller claimed.
        caller: String,
        /// Challenge id the caller tried to interact with.
        challenge_id: ChallengeId,
    },
    /// No challenge with this id is registered. Returned when
    /// `get_challenge` or `respond` names an unknown challenge —
    /// either a stale link, a fabricated id, or a challenge that
    /// expired and was garbage-collected.
    #[error("no such challenge: {0}")]
    ChallengeNotFound(ChallengeId),
    /// Caller-supplied response body does not match the challenge
    /// schema — missing required values, unsupported types, etc.
    /// MVP surfaces this on empty `Response.values`; richer schemas
    /// land alongside FC-0029 §19 typed fields.
    #[error("response invalid: {0}")]
    ResponseInvalid(String),
    /// Underlying manager surfaced an error the service could not
    /// map to a more specific variant.
    #[error(transparent)]
    Manager(#[from] ManagerError),
    /// Store error surfaced during eligibility lookup.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// Registry error while resolving eligible responders.
    #[error(transparent)]
    Registry(#[from] RegistryError),
}

/// FC-0030 §4.2 — what the WIT surface's `response-result` maps to.
///
/// Carries the reevaluation outcome (FC-0029 §21) so a UI can update
/// without a second round-trip; a replayed response returns the same
/// outcome that already sat on the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseResult {
    /// Post-reevaluation outcome the manager reports.
    pub outcome: AuthorizationOutcome,
    /// True when this call transitioned the request; false when the
    /// request had already reached the outcome (a replay).
    /// FC-0030 §8.5 makes replays idempotent, and this flag lets a
    /// caller distinguish "you just approved this" from "already
    /// approved by an earlier call".
    pub was_replay: bool,
}

/// Metadata the service stores about a registered challenge.
///
/// Not part of the wire vocabulary — kept private to the service so
/// challenge lookup + eligibility check share the same source of
/// truth. Populated by [`HumanResponseService::register_challenge`]
/// (the resolver calls this after creating a request); consumed by
/// [`HumanResponseService::get_challenge`] +
/// [`HumanResponseService::respond`].
#[derive(Debug, Clone)]
struct RegisteredChallenge {
    /// The typed challenge callers fetch through `get_challenge`.
    challenge: Challenge,
    /// The requirement this challenge satisfies. `respond` reads it
    /// to know which requirement to submit values against.
    requirement_id: RequirementId,
    /// The principal-reference the request restricts responses to.
    /// `None` means "any authenticated caller" (used only in tests;
    /// production requests always name a target).
    target: Option<PrincipalReference>,
    /// Resolver kind stamp for the manager's `submit_fact`
    /// provenance. Defaults to `"human"` per FC-0030's resolver
    /// class; overridable when a test uses another kind.
    resolver_kind: String,
}

/// FC-0030 §4.2 — host-side response endpoint.
///
/// Cloneable — the internal state is behind `Arc`s so multiple
/// callers (a WIT host binding, a CLI, an admin surface) can share
/// the same registration without gymnastics.
///
/// # Late-bound manager
///
/// A real deployment wires:
/// - manager → resolver → response_service → back to manager
///
/// which is a construction cycle. To avoid it, the service stores an
/// `Arc<Mutex<Option<Arc<Manager>>>>` and exposes
/// [`attach_manager`](Self::attach_manager). Callers construct the
/// service first, pass it into the resolver (which only needs to
/// call [`register_challenge`]), build the manager with that
/// resolver, then call `attach_manager` to complete the wiring. A
/// `respond` before `attach_manager` surfaces
/// [`ResponseError::ResponseInvalid`] with a clear message rather
/// than panicking.
#[derive(Clone)]
pub struct HumanResponseService {
    manager: Arc<Mutex<Option<Arc<AuthorizationRequestManager>>>>,
    registry: Arc<dyn ContactRegistry>,
    /// challenge id → registered challenge state. `BTreeMap` for
    /// deterministic iteration in diagnostic dumps.
    challenges: Arc<Mutex<BTreeMap<ChallengeId, RegisteredChallenge>>>,
}

impl HumanResponseService {
    /// Construct a service with `registry` and no manager attached.
    /// Call [`attach_manager`](Self::attach_manager) after the
    /// manager exists to complete wiring. `respond` before
    /// attach surfaces a friendly error, not a panic.
    pub fn new(registry: Arc<dyn ContactRegistry>) -> Self {
        Self {
            manager: Arc::new(Mutex::new(None)),
            registry,
            challenges: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    /// Convenience: construct with the manager already attached.
    /// Only usable when the caller has broken the wiring cycle some
    /// other way (e.g. an admin-only service that never registers
    /// challenges from a resolver).
    pub fn with_manager(
        manager: Arc<AuthorizationRequestManager>,
        registry: Arc<dyn ContactRegistry>,
    ) -> Self {
        let s = Self::new(registry);
        s.attach_manager(manager);
        s
    }

    /// Attach the manager. Idempotent overwrite — a second call
    /// swaps the manager, which is what the deployment builder
    /// wants when it constructs the manager after the service.
    pub fn attach_manager(&self, manager: Arc<AuthorizationRequestManager>) {
        *self
            .manager
            .lock()
            .expect("HumanResponseService manager mutex poisoned") = Some(manager);
    }

    /// Read the attached manager or surface a specific error. Used
    /// by `respond`; `register_challenge` and `get_challenge` do
    /// not need the manager and stay working before attach.
    fn manager(&self) -> Result<Arc<AuthorizationRequestManager>, ResponseError> {
        self.manager
            .lock()
            .expect("HumanResponseService manager mutex poisoned")
            .clone()
            .ok_or_else(|| {
                ResponseError::ResponseInvalid(
                    "HumanResponseService.respond called before attach_manager".into(),
                )
            })
    }

    /// Public accessor for the attached manager. Returns `None`
    /// before [`Self::attach_manager`]. The resolver crate reads
    /// this to reach the manager's audit sink and per-request
    /// audit context.
    pub fn manager_handle(&self) -> Option<Arc<AuthorizationRequestManager>> {
        self.manager
            .lock()
            .expect("HumanResponseService manager mutex poisoned")
            .clone()
    }

    /// Register a challenge so a caller can later fetch or respond
    /// to it. Called by the resolver (or the acceptance test)
    /// immediately after `manager.authorize` returns a
    /// [`AuthorizationOutcome::Waiting`] outcome.
    ///
    /// `resolver_kind` is the kind the response's provenance stamps
    /// (`"human"` for the standard flow; tests may pass
    /// `"deterministic"` to reuse fixtures).
    pub fn register_challenge(
        &self,
        challenge: Challenge,
        requirement_id: RequirementId,
        target: Option<PrincipalReference>,
        resolver_kind: impl Into<String>,
    ) {
        self.challenges
            .lock()
            .expect("HumanResponseService challenges mutex poisoned")
            .insert(
                challenge.id.clone(),
                RegisteredChallenge {
                    challenge,
                    requirement_id,
                    target,
                    resolver_kind: resolver_kind.into(),
                },
            );
    }

    /// FC-0030 §4.2 — fetch the typed challenge if the caller is
    /// eligible. The service authenticates the caller upstream (the
    /// transport passes an already-verified principal); this method
    /// only enforces the eligible-responders check.
    pub fn get_challenge(
        &self,
        caller: &str,
        id: &ChallengeId,
    ) -> Result<Challenge, ResponseError> {
        let registered = self.lookup(id)?;
        self.check_eligibility(caller, &registered, id)?;
        Ok(registered.challenge)
    }

    /// FC-0030 §4.2 — submit an authenticated response. Runs the
    /// FC-0029 §26 authenticate → validate → persist → satisfy →
    /// reevaluate sequence via the underlying manager.
    ///
    /// On replay (same challenge id after the request already
    /// transitioned), returns the previously computed outcome with
    /// `was_replay = true` per FC-0030 §8.5.
    pub fn respond(
        &self,
        caller: &str,
        response: Response,
    ) -> Result<ResponseResult, ResponseError> {
        let registered = self.lookup(&response.challenge_id)?;
        self.check_eligibility(caller, &registered, &response.challenge_id)?;
        if response.values.is_empty() {
            return Err(ResponseError::ResponseInvalid(
                "response.values must not be empty".into(),
            ));
        }
        // MVP: consume the first value in the response. FC-0029 §19
        // typed-field flows will fan a multi-field response across
        // multiple submit_facts; for the boolean-confirm case the
        // acceptance test drives, one value is enough.
        let value: SatisfiedValue = response.values[0].value.clone();

        // Replay guard: if the request has already transitioned, do
        // not re-submit — return the resting outcome with was_replay
        // = true. This keeps a UI retry idempotent per FC-0030 §8.5.
        let manager = self.manager()?;
        let request_id = registered.challenge.request_id.clone();
        // FC-0029 §23/§24 — emit `response-received` before we look
        // at the request state so an audit consumer sees the
        // authenticated arrival even on the replay path.
        self.emit_response_received(
            &manager,
            &request_id,
            &registered.challenge.id,
            &value,
        );
        let snapshot = manager.get(&request_id)?;
        if snapshot.state.is_terminal() {
            let outcome = snapshot.outcome.clone().ok_or_else(|| {
                ResponseError::ResponseInvalid(format!(
                    "terminal request {request_id} carries no outcome — store invariant violated"
                ))
            })?;
            return Ok(ResponseResult {
                outcome,
                was_replay: true,
            });
        }

        // Handle the case where the requirement is already satisfied
        // but the request has not yet transitioned (e.g. multi-
        // requirement request, only some satisfied). Replay against
        // an already-satisfied requirement returns the current
        // waiting outcome without re-submitting — the store's
        // single-shot invariant would otherwise reject it as an
        // IllegalTransition.
        if let Some(req) = snapshot
            .requirements
            .iter()
            .find(|r| r.id == registered.requirement_id)
        {
            if req.satisfied.is_some() {
                // Present the current outcome to the caller as a
                // replay. The state must still be Waiting (we
                // checked terminality above), so build a Waiting
                // outcome from the snapshot.
                debug_assert_eq!(snapshot.state, RequestState::Waiting);
                let outcome = AuthorizationOutcome::Waiting(fc_authz_request::WaitingState {
                    request_id: snapshot.id.clone(),
                    requirements: snapshot.requirements.clone(),
                });
                return Ok(ResponseResult {
                    outcome,
                    was_replay: true,
                });
            }
        }

        let outcome = manager.submit_fact(
            &request_id,
            &registered.requirement_id,
            value,
            &registered.resolver_kind,
        )?;
        Ok(ResponseResult {
            outcome,
            was_replay: false,
        })
    }

    /// Look up a registered challenge or surface ChallengeNotFound.
    fn lookup(&self, id: &ChallengeId) -> Result<RegisteredChallenge, ResponseError> {
        self.challenges
            .lock()
            .expect("HumanResponseService challenges mutex poisoned")
            .get(id)
            .cloned()
            .ok_or_else(|| ResponseError::ChallengeNotFound(id.clone()))
    }

    /// Cross-post an FC-0030 response acceptance into the runtime
    /// audit stream when the manager has an audit sink + per-request
    /// context wired. Silent no-op otherwise.
    fn emit_response_received(
        &self,
        manager: &Arc<AuthorizationRequestManager>,
        request_id: &fc_authz_request::RequestId,
        challenge_id: &fc_human_contact::ChallengeId,
        value: &SatisfiedValue,
    ) {
        let Some(sink) = manager.audit_sink() else {
            return;
        };
        let Some(ctx) = manager.audit_context(request_id) else {
            return;
        };
        let outcome = match value {
            SatisfiedValue::Boolean(true) => "allow",
            SatisfiedValue::Boolean(false) => "deny",
            _ => "submitted",
        };
        let event = AuditEvent {
            kind: EventKind::ResponseReceived,
            at: 0,
            cookie_id: ctx.cookie_id,
            instance: ctx.instance.clone(),
            interface: ctx.interface.clone(),
            grant: None,
            details: format!(
                "request-id={request_id} challenge-id={challenge_id} outcome={outcome}"
            ),
        };
        sink.emit(&event);
    }

    /// Enforce the eligibility rule from FC-0030 §5.
    fn check_eligibility(
        &self,
        caller: &str,
        registered: &RegisteredChallenge,
        challenge_id: &ChallengeId,
    ) -> Result<(), ResponseError> {
        let Some(target) = &registered.target else {
            // No target set → any authenticated caller is eligible.
            // Only tests use this shape.
            return Ok(());
        };
        let eligible = self.registry.resolve_eligible(target)?;
        if eligible.iter().any(|p| p == caller) {
            Ok(())
        } else {
            Err(ResponseError::NotAuthorized {
                caller: caller.to_owned(),
                challenge_id: challenge_id.clone(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use fc_authz_request::{OperationHash, Requirement};
    use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};
    use fc_contact_registry::{ContactEndpointRef, MemoryContactRegistry};
    use fc_resolver::ResolverRegistry;
    use fc_resolver_test::DeterministicResolver;

    fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
        use std::sync::atomic::{AtomicI64, Ordering};
        let c = Arc::new(AtomicI64::new(100));
        Arc::new(move || c.fetch_add(1, Ordering::SeqCst))
    }

    fn cli_endpoint() -> ContactEndpointRef {
        ContactEndpointRef {
            transport: "cli".into(),
            address: b"opaque".to_vec(),
            label: Some("test".into()),
        }
    }

    fn build_service_with_pending_challenge()
        -> (Arc<AuthorizationRequestManager>, HumanResponseService, RequestId, ChallengeId)
    {
        let mut cr = MemoryContactRegistry::new();
        cr.register_endpoint("zach", cli_endpoint());
        let registry: Arc<dyn ContactRegistry> = Arc::new(cr);
        let store: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::new());
        let mut resolvers = ResolverRegistry::new();
        resolvers.register(Arc::new(DeterministicResolver::new()));
        let manager = Arc::new(AuthorizationRequestManager::new(
            store,
            resolvers,
            ticking_clock(),
        ));

        // Create a Waiting request the challenge points at.
        let requirement = Requirement {
            id: RequirementId::new("R1"),
            resolver_kind: "deterministic".into(),
            attribute: "human.confirmed".into(),
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: Some("principal:zach".into()),
        };
        let (request_id, outcome) = manager
            .authorize(fc_authz_manager::AuthorizeInput {
                operation_hash: OperationHash(b"test:human-review".to_vec()),
                requirements: vec![requirement],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize");
        assert!(matches!(outcome, AuthorizationOutcome::Waiting(_)));

        let challenge = Challenge {
            id: ChallengeId::new("HC-1"),
            request_id: request_id.clone(),
            action_class: "test.human-review".into(),
            prompt: Some("please confirm".into()),
            expires_at: i64::MAX,
        };
        let service = HumanResponseService::with_manager(Arc::clone(&manager), registry);
        service.register_challenge(
            challenge.clone(),
            RequirementId::new("R1"),
            Some(PrincipalReference::Principal("zach".into())),
            "deterministic",
        );
        (manager, service, request_id, ChallengeId::new("HC-1"))
    }

    #[test]
    fn get_challenge_rejects_wrong_caller() {
        let (_manager, service, _req, cid) = build_service_with_pending_challenge();
        let err = service.get_challenge("mallory", &cid).unwrap_err();
        assert!(matches!(err, ResponseError::NotAuthorized { .. }));
    }

    #[test]
    fn get_challenge_returns_typed_body_to_eligible_caller() {
        let (_manager, service, _req, cid) = build_service_with_pending_challenge();
        let c = service.get_challenge("zach", &cid).expect("eligible");
        assert_eq!(c.id, cid);
        assert_eq!(c.action_class, "test.human-review");
    }

    #[test]
    fn get_challenge_unknown_id_returns_not_found() {
        let (_manager, service, _req, _cid) = build_service_with_pending_challenge();
        let err = service.get_challenge("zach", &ChallengeId::new("missing")).unwrap_err();
        assert!(matches!(err, ResponseError::ChallengeNotFound(_)));
    }

    #[test]
    fn respond_from_eligible_caller_transitions_to_allowed() {
        let (manager, service, request_id, cid) = build_service_with_pending_challenge();
        let response = Response {
            challenge_id: cid.clone(),
            nonce: vec![0xab],
            values: vec![fc_human_contact::ResponseField {
                key: "human.confirmed".into(),
                value: SatisfiedValue::Boolean(true),
            }],
        };
        let result = service.respond("zach", response).expect("respond ok");
        assert!(!result.was_replay);
        assert!(matches!(result.outcome, AuthorizationOutcome::Allowed(_)));
        let snapshot = manager.get(&request_id).unwrap();
        assert_eq!(snapshot.state, RequestState::Allowed);
    }

    #[test]
    fn respond_replay_is_idempotent_after_terminal_transition() {
        let (manager, service, request_id, cid) = build_service_with_pending_challenge();
        let response = Response {
            challenge_id: cid.clone(),
            nonce: vec![0xab],
            values: vec![fc_human_contact::ResponseField {
                key: "human.confirmed".into(),
                value: SatisfiedValue::Boolean(true),
            }],
        };
        let first = service.respond("zach", response.clone()).expect("first ok");
        assert!(!first.was_replay);
        assert!(matches!(first.outcome, AuthorizationOutcome::Allowed(_)));

        // Second call — replay after terminal transition. Must NOT
        // error (single-shot store guard) and must NOT re-submit.
        let second = service.respond("zach", response).expect("replay ok");
        assert!(second.was_replay);
        assert_eq!(second.outcome, first.outcome);
        assert_eq!(manager.get(&request_id).unwrap().state, RequestState::Allowed);
    }

    #[test]
    fn respond_wrong_caller_rejected() {
        let (_manager, service, _req, cid) = build_service_with_pending_challenge();
        let response = Response {
            challenge_id: cid,
            nonce: vec![0xab],
            values: vec![fc_human_contact::ResponseField {
                key: "human.confirmed".into(),
                value: SatisfiedValue::Boolean(true),
            }],
        };
        let err = service.respond("mallory", response).unwrap_err();
        assert!(matches!(err, ResponseError::NotAuthorized { .. }));
    }

    #[test]
    fn respond_empty_values_rejected() {
        let (_manager, service, _req, cid) = build_service_with_pending_challenge();
        let response = Response {
            challenge_id: cid,
            nonce: vec![0xab],
            values: vec![],
        };
        let err = service.respond("zach", response).unwrap_err();
        assert!(matches!(err, ResponseError::ResponseInvalid(_)));
    }
}
