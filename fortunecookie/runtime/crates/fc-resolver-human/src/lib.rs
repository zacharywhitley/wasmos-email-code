//! FC-0030 [`HumanResolver`] — `fc-resolver::Resolver` implementation
//! that delivers a challenge via the FC-0030 §6 strategy stack and
//! reports [`ResolutionStatus::Pending`], per FC-0030 §2.1's rule
//! that delivery success does not imply authorization success.
//!
//! Normative references:
//!
//! * FC-0030 §2.1 — delivery ≠ authorization. `resolve()` always
//!   returns [`ResolutionStatus::Pending`] on a successful delivery
//!   dispatch; a satisfied requirement only appears when
//!   `fc-human-response::HumanResponseService::respond` runs
//!   downstream.
//! * FC-0030 §2.3 — persistence is authoritative, contact is
//!   best-effort. Delivery failures (Unreachable, Rejected) do NOT
//!   fail the requirement — the request stays Waiting and the human
//!   can still respond later via the durable queue
//!   (`list-human-work(principal)`, Phase 3+).
//! * FC-0030 §6 — dispatch pipeline. The resolver:
//!   1. Reads `Requirement.target_principal` (added to fc-authz-request
//!      alongside FC-0030) to pick the eligible-responders reference.
//!   2. Calls [`ContactRegistry::resolve_eligible`] to expand roles
//!      into concrete principals.
//!   3. For each principal, calls [`ContactRegistry::list_endpoints`]
//!      to enumerate their transports.
//!   4. Constructs [`Challenge`] payloads (sanitized per §8.1) and
//!      dispatches through [`fc_delivery_strategy::deliver_via_strategy`].
//!   5. Registers the challenge with the shared
//!      [`HumanResponseService`] so a downstream `respond` call can
//!      look it up.
//! * FC-0029 §35 — resolver-kind slug. The resolver registers as
//!   `"human"`; a manager whose registry omits it surfaces
//!   `ManagerError::MissingResolver` (a configuration bug, not a
//!   waitable condition).
//!
//! # Why the resolver blocks on the async dispatch
//!
//! `fc_resolver::Resolver::resolve` is sync (MVP scope). The
//! delivery pipeline (`fc_delivery_strategy::deliver_via_strategy`)
//! is async so it composes with future WASI 0.3 concrete adapters.
//! To bridge, MVP runs the future to completion on a tiny in-process
//! executor identical to the one the sibling crates' tests use. The
//! reference `fc-contact-adapter-cli` delivery is O(1) and in-
//! memory so this is fine; a future async-native manager (Phase 2+)
//! will expose an async `resolve` that skips the block.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use fc_audit::{AuditEvent, EventKind};
use fc_authz_request::{RequestId, Requirement, RequirementId};
use fc_contact_registry::{ContactRegistry, PrincipalReference};
use fc_delivery_strategy::{deliver_via_strategy, DeliveryStrategy};
use fc_human_contact::{Challenge, ChallengeId, ContactEndpoint};
use fc_human_response::HumanResponseService;
use fc_resolver::{ResolutionStatus, Resolver, RetryPolicy};

/// Factory that produces a [`ContactEndpoint`] for a specific
/// `(principal, transport)` pair. The HumanResolver owns one of
/// these so a deployment can wire in whichever adapters (CLI,
/// WebPush, Slack) are relevant without the resolver crate
/// depending on every adapter.
///
/// Given a transport identifier ("cli", "webpush", ...) and a
/// principal, returns a boxed endpoint the strategy dispatcher
/// invokes. Returns `None` when the deployment has no adapter for
/// that transport.
pub type EndpointFactory =
    Arc<dyn Fn(&str, &str) -> Option<Box<dyn ContactEndpoint>> + Send + Sync>;

/// FC-0030 [`HumanResolver`].
///
/// Every field is `Arc`/`Clone`-cheap so the resolver can be
/// registered under multiple managers (Phase 2+ will exercise this).
#[derive(Clone)]
pub struct HumanResolver {
    /// Where the resolver looks up eligible responders + their
    /// transports.
    registry: Arc<dyn ContactRegistry>,
    /// Bridge from `(transport, principal)` to a concrete adapter.
    endpoint_factory: EndpointFactory,
    /// Delivery strategy the resolver dispatches with. Set once at
    /// construction; policy-driven per-request overrides land in
    /// Phase 3 alongside the WIT surface.
    strategy: DeliveryStrategy,
    /// Response endpoint the resolver registers each fresh challenge
    /// against. `respond`ing later looks the challenge up here.
    response_service: HumanResponseService,
    /// Monotonic clock for challenge-id + timestamp stamping.
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Internal counter for stable challenge ids
    /// (`HC-<request_id>-<n>`). Wrapped in a mutex because
    /// `Resolver::resolve` takes `&self`.
    challenge_counter: Arc<Mutex<u64>>,
    /// How far in the future a challenge is willing to accept a
    /// response. Seconds after `now()`. MVP default is one hour.
    challenge_ttl_seconds: i64,
}

impl HumanResolver {
    /// Construct a resolver with the given collaborators.
    ///
    /// * `registry` — [`ContactRegistry`] used for `resolve_eligible`
    ///   + `list_endpoints`.
    /// * `endpoint_factory` — produces adapter instances on demand.
    ///   Passing a closure keeps the resolver crate independent of
    ///   any specific adapter dependency.
    /// * `strategy` — [`DeliveryStrategy`] applied per requirement.
    /// * `response_service` — shared with the host-side responder so
    ///   registered challenges are discoverable.
    /// * `now` — POSIX-epoch-seconds clock. Injectable for tests.
    pub fn new(
        registry: Arc<dyn ContactRegistry>,
        endpoint_factory: EndpointFactory,
        strategy: DeliveryStrategy,
        response_service: HumanResponseService,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            registry,
            endpoint_factory,
            strategy,
            response_service,
            now,
            challenge_counter: Arc::new(Mutex::new(0)),
            challenge_ttl_seconds: 3600,
        }
    }

    /// Override the default one-hour challenge TTL. Callers can set
    /// this to `i64::MAX` in tests that don't want expiry to
    /// interfere.
    pub fn with_challenge_ttl(mut self, seconds: i64) -> Self {
        self.challenge_ttl_seconds = seconds;
        self
    }

    /// Assemble a [`Challenge`] for a requirement.
    ///
    /// Note the FC-0030 §8.1 constraint: `Challenge` carries only
    /// the sanitized minimum; no secret capability, no full policy
    /// context.
    fn build_challenge(&self, request_id: &RequestId, requirement: &Requirement) -> Challenge {
        let now = (self.now)();
        let mut counter = self
            .challenge_counter
            .lock()
            .expect("HumanResolver counter mutex poisoned");
        *counter += 1;
        let n = *counter;
        Challenge {
            id: ChallengeId::new(format!("HC-{}-{}", request_id, n)),
            request_id: request_id.clone(),
            action_class: requirement.attribute.clone(),
            prompt: requirement.details.clone(),
            expires_at: now.saturating_add(self.challenge_ttl_seconds),
        }
    }

    /// Cross-post an FC-0029 §23/§24 `challenge-created` event into
    /// the runtime audit stream. Reaches the manager via the shared
    /// [`HumanResponseService`] handle so the resolver need not hold
    /// its own manager `Arc` (which would form a construction cycle
    /// with the manager).
    ///
    /// Silent no-op when the manager is not attached, has no sink,
    /// or the caller did not supply an audit context.
    fn emit_challenge_created(
        &self,
        request_id: &RequestId,
        challenge_id: &ChallengeId,
        transport: &str,
    ) {
        let Some(manager) = self.response_service.manager_handle() else {
            return;
        };
        let Some(sink) = manager.audit_sink() else {
            return;
        };
        let Some(ctx) = manager.audit_context(request_id) else {
            return;
        };
        let event = AuditEvent {
            kind: EventKind::ChallengeCreated,
            at: (self.now)(),
            cookie_id: ctx.cookie_id,
            instance: ctx.instance.clone(),
            interface: ctx.interface.clone(),
            grant: None,
            details: format!(
                "request-id={request_id} challenge-id={challenge_id} transport={transport}"
            ),
        };
        sink.emit(&event);
    }

    /// Enumerate delivery endpoints for a principal via the
    /// registry, then wire them through the endpoint factory to
    /// produce concrete adapter instances. Silently drops
    /// transports the deployment has no adapter for — a partial
    /// endpoint list still lets the strategy dispatch what it can.
    fn endpoints_for(&self, principal: &str) -> Vec<Box<dyn ContactEndpoint>> {
        let list = match self.registry.list_endpoints(principal) {
            Ok(l) => l,
            Err(_) => return Vec::new(),
        };
        list.iter()
            .filter_map(|ep| (self.endpoint_factory)(&ep.transport, principal))
            .collect()
    }
}

impl Resolver for HumanResolver {
    fn kind(&self) -> &str {
        "human"
    }

    fn retry_policy(&self) -> RetryPolicy {
        // FC-0029 §36 — Signal retry semantics: the human's
        // authenticated response wakes the manager, not a periodic
        // retry loop. A wall-clock timeout is handled separately
        // via `Requirement.expires_at` in Phase 3+.
        RetryPolicy::Signal
    }

    fn resolve(
        &self,
        request_id: &RequestId,
        requirement: &Requirement,
    ) -> ResolutionStatus {
        // ─── 1. Parse the requirement's eligible-responders ref ───
        //
        // The requirement stringly references either
        // `principal:<id>` or `role:<id>`. FC-0029's
        // `Requirement.target_principal` field is optional so a
        // legacy resolver (or a caller who forgot to set it) fails
        // fast rather than silently dispatching to nobody.
        let target_str = match requirement.target_principal.as_ref() {
            Some(s) => s,
            None => {
                return ResolutionStatus::Failed {
                    reason: "requirement has no target_principal — HumanResolver requires one"
                        .into(),
                };
            }
        };
        let target = match PrincipalReference::parse(target_str) {
            Some(r) => r,
            None => {
                return ResolutionStatus::Failed {
                    reason: format!("cannot parse target_principal {target_str:?}"),
                };
            }
        };

        // ─── 2. Expand role → principals via registry ───
        let principals = match self.registry.resolve_eligible(&target) {
            Ok(list) => list,
            Err(e) => {
                return ResolutionStatus::Failed {
                    reason: format!("registry resolve_eligible failed: {e}"),
                };
            }
        };
        if principals.is_empty() {
            return ResolutionStatus::Failed {
                reason: format!("no eligible responders for {target_str}"),
            };
        }

        // ─── 3. Build the sanitized challenge + register it ───
        let challenge = self.build_challenge(request_id, requirement);
        self.response_service.register_challenge(
            challenge.clone(),
            requirement.id.clone(),
            Some(target.clone()),
            "human",
        );

        // ─── 4. Dispatch delivery to every eligible principal ───
        //
        // Delivery outcomes are best-effort — a total delivery
        // failure still returns Pending, because the durable queue
        // (FC-0030 §2.3) is the fallback the human uses. Only a
        // configuration-shaped failure (no endpoints resolvable at
        // all) surfaces as Failed.
        let mut any_endpoint_seen = false;
        for principal in &principals {
            let endpoints = self.endpoints_for(principal);
            if endpoints.is_empty() {
                continue;
            }
            any_endpoint_seen = true;
            // FC-0029 §23/§24 — audit-post one `challenge-created`
            // event per (principal, transport) dispatch.
            for endpoint in &endpoints {
                self.emit_challenge_created(
                    request_id,
                    &challenge.id,
                    endpoint.transport_id(),
                );
            }
            let _outcome = block_on(deliver_via_strategy(&self.strategy, &endpoints, &challenge));
            // Ignore per-endpoint results — best-effort per §2.3.
        }
        if !any_endpoint_seen {
            // Registry surfaces principals but the deployment has no
            // adapter matching any of their transports. This IS a
            // configuration bug — every eligible responder is
            // literally unreachable — and surfacing it as Failed
            // beats sitting Waiting forever.
            return ResolutionStatus::Failed {
                reason: format!(
                    "no configured transport adapter for any eligible responder for {target_str}"
                ),
            };
        }

        // ─── 5. Always Pending on successful dispatch ───
        //
        // FC-0030 §2.1: delivery success ≠ authorization success.
        // The `RequirementId` is unused here because the manager
        // knows which requirement it dispatched; kept as a
        // signature-side no-op to acknowledge the value.
        let _ = RequirementId::new(requirement.id.as_str());
        ResolutionStatus::Pending
    }
}

/// Minimal single-thread executor — same shape the vocab crates use
/// in their tests. Enables the sync `Resolver::resolve` to await the
/// async delivery pipeline without pulling in a specific runtime.
/// The pipeline is fast (in-memory) in MVP.
fn block_on<F: Future>(f: F) -> F::Output {
    struct Noop;
    impl Wake for Noop {
        fn wake(self: Arc<Self>) {}
    }
    let waker = Waker::from(Arc::new(Noop));
    let mut cx = Context::from_waker(&waker);
    let mut f = Pin::from(Box::new(f));
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicI64, Ordering};

    use fc_authz_manager::{AuthorizationRequestManager, AuthorizeInput};
    use fc_authz_request::{
        AuthorizationOutcome, OperationHash, Requirement, RequirementId,
    };
    use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};
    use fc_contact_adapter_cli::{CliContactEndpoint, CliNotification};
    use fc_contact_registry::{ContactEndpointRef, MemoryContactRegistry};
    use fc_resolver::ResolverRegistry;

    fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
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

    #[test]
    fn resolve_dispatches_challenge_and_returns_pending() {
        // Registry: principal:zach with one CLI endpoint.
        let mut cr = MemoryContactRegistry::new();
        cr.register_endpoint("zach", cli_endpoint());
        let registry: Arc<dyn ContactRegistry> = Arc::new(cr);

        // Manager backed by an in-memory store.
        let store: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::new());
        let mut resolvers = ResolverRegistry::new();

        // Endpoint factory produces a CLI adapter for the "cli"
        // transport, backed by a shared sink so we can inspect
        // delivered notifications.
        let sink: Arc<Mutex<Vec<CliNotification>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_for_factory = Arc::clone(&sink);
        let factory: EndpointFactory = Arc::new(move |transport, _principal| {
            if transport == "cli" {
                Some(Box::new(CliContactEndpoint::new(
                    Arc::clone(&sink_for_factory),
                    "workstation-cli",
                )) as Box<dyn ContactEndpoint>)
            } else {
                None
            }
        });

        // Response service — the HumanResolver registers challenges
        // against it. Late-attach the manager after we build it.
        let response_service = HumanResponseService::new(Arc::clone(&registry));

        let resolver = Arc::new(
            HumanResolver::new(
                Arc::clone(&registry),
                factory,
                DeliveryStrategy::PrimaryOnly,
                response_service.clone(),
                ticking_clock(),
            )
            .with_challenge_ttl(i64::MAX),
        );
        resolvers.register(resolver.clone() as Arc<dyn Resolver>);

        let manager = Arc::new(AuthorizationRequestManager::new(
            store,
            resolvers,
            ticking_clock(),
        ));
        response_service.attach_manager(Arc::clone(&manager));

        let requirement = Requirement {
            id: RequirementId::new("R1"),
            resolver_kind: "human".into(),
            attribute: "test.confirm".into(),
            details: Some("please confirm".into()),
            satisfied: None,
            provenance: None,
            target_principal: Some("principal:zach".into()),
        };

        let (request_id, outcome) = manager
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"op".to_vec()),
                requirements: vec![requirement],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize");
        assert!(matches!(outcome, AuthorizationOutcome::Waiting(_)));

        // Delivery sink received exactly one notification.
        let captured = sink.lock().unwrap();
        assert_eq!(captured.len(), 1);
        assert_eq!(captured[0].request_id, request_id);
        assert_eq!(captured[0].action_class, "test.confirm");
    }

    #[test]
    fn resolve_without_target_principal_fails_fast() {
        // A requirement with resolver_kind=human but no target
        // reaches the resolver — surface Failed so the manager
        // terminally denies (not Wait forever).
        let cr = MemoryContactRegistry::new();
        let registry: Arc<dyn ContactRegistry> = Arc::new(cr);
        let response_service = HumanResponseService::new(Arc::clone(&registry));
        let factory: EndpointFactory = Arc::new(|_, _| None);
        let resolver = HumanResolver::new(
            Arc::clone(&registry),
            factory,
            DeliveryStrategy::PrimaryOnly,
            response_service,
            ticking_clock(),
        );
        let requirement = Requirement {
            id: RequirementId::new("R1"),
            resolver_kind: "human".into(),
            attribute: "x".into(),
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: None,
        };
        let status = resolver.resolve(&RequestId::new("FC-1"), &requirement);
        assert!(matches!(status, ResolutionStatus::Failed { .. }));
    }

    #[test]
    fn resolve_with_no_transport_adapter_fails_fast() {
        // Registry has an endpoint but the factory returns None
        // (deployment has no adapter for this transport).
        let mut cr = MemoryContactRegistry::new();
        cr.register_endpoint("zach", cli_endpoint());
        let registry: Arc<dyn ContactRegistry> = Arc::new(cr);
        let response_service = HumanResponseService::new(Arc::clone(&registry));
        let factory: EndpointFactory = Arc::new(|_, _| None);
        let resolver = HumanResolver::new(
            Arc::clone(&registry),
            factory,
            DeliveryStrategy::PrimaryOnly,
            response_service,
            ticking_clock(),
        );
        let requirement = Requirement {
            id: RequirementId::new("R1"),
            resolver_kind: "human".into(),
            attribute: "x".into(),
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: Some("principal:zach".into()),
        };
        let status = resolver.resolve(&RequestId::new("FC-1"), &requirement);
        assert!(matches!(status, ResolutionStatus::Failed { .. }));
    }

}
