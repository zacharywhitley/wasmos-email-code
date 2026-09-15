//! FC-0030 end-to-end acceptance test.
//!
//! Wires every FC-0030 MVP crate together to prove the delivery/
//! response split works as designed:
//!
//! ```text
//!   1. MemoryContactRegistry with principal "zach" + one CliContactEndpoint.
//!   2. AuthorizationRequestManager with HumanResolver registered as kind "human".
//!   3. manager.authorize(op, requires=[target=principal:zach])
//!        -> AuthorizationOutcome::Waiting
//!   4. CLI adapter sink now has exactly 1 notification:
//!        - carries request-id, no secrets, no capability, no prompt body
//!   5. HumanResponseService.respond(caller="zach", response={human.confirmed=true})
//!        -> Allowed outcome (was_replay=false)
//!   6. manager.get(request_id) -> state=Allowed
//!   7. Replay: response_service.respond(same response) -> idempotent (was_replay=true)
//!   8. Wrong caller: response_service.respond(caller="mallory", ...) -> NotAuthorized
//! ```

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use fc_audit::{AuditSink, EventKind, InterfaceId, MemorySink};
use fc_authz_manager::{AuditContext, AuthorizationRequestManager, AuthorizeInput};
use fc_authz_request::{
    AuthorizationOutcome, OperationHash, RequestState, Requirement, RequirementId, SatisfiedValue,
};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};
use fc_contact_adapter_cli::{CliContactEndpoint, CliNotification};
use fc_contact_registry::{ContactEndpointRef, ContactRegistry, MemoryContactRegistry};
use fc_delivery_strategy::DeliveryStrategy;
use fc_human_contact::{ContactEndpoint, Response, ResponseField};
use fc_human_response::{HumanResponseService, ResponseError};
use fc_resolver::{Resolver, ResolverRegistry};
use fc_resolver_human::{EndpointFactory, HumanResolver};

fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    let c = Arc::new(AtomicI64::new(100));
    Arc::new(move || c.fetch_add(1, Ordering::SeqCst))
}

fn cli_endpoint() -> ContactEndpointRef {
    ContactEndpointRef {
        transport: "cli".into(),
        address: b"opaque".to_vec(),
        label: Some("workstation".into()),
    }
}

#[test]
fn fc_0030_end_to_end_flow() {
    // ─── Wiring (cycle-broken via HumanResponseService::attach_manager) ───
    //
    // Real deployments follow the same builder order:
    //   1. store
    //   2. registry
    //   3. response_service (no manager yet)
    //   4. resolver holding a clone of response_service
    //   5. resolver_registry with resolver registered
    //   6. manager wrapping store + resolver_registry
    //   7. response_service.attach_manager(manager)
    let store: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::new());
    let mut cr = MemoryContactRegistry::new();
    cr.register_endpoint("zach", cli_endpoint());
    let registry: Arc<dyn ContactRegistry> = Arc::new(cr);
    let response_service = HumanResponseService::new(Arc::clone(&registry));

    // CLI-adapter shared sink for §8.1 negative-check assertions.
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
    let mut resolvers = ResolverRegistry::new();
    resolvers.register(resolver as Arc<dyn Resolver>);
    // FC-0029 §23/§24 audit bridge: attach a MemorySink so the
    // resolver's ChallengeCreated and the response-service's
    // ResponseReceived events can be observed end-to-end.
    let audit_sink = Arc::new(MemorySink::new());
    let manager = Arc::new(
        AuthorizationRequestManager::new(
            Arc::clone(&store),
            resolvers,
            ticking_clock(),
        )
        .with_audit_sink(audit_sink.clone() as Arc<dyn AuditSink>),
    );
    response_service.attach_manager(Arc::clone(&manager));

    // ─── Requirement targets principal:zach ───
    let requirement = Requirement {
        id: RequirementId::new("R1"),
        resolver_kind: "human".into(),
        attribute: "human.confirmed".into(),
        details: Some("please confirm the dangerous action".into()),
        satisfied: None,
        provenance: None,
        target_principal: Some("principal:zach".into()),
    };

    // ─── Authorize → Waiting ───
    let audit_ctx = AuditContext {
        cookie_id: [0u8; 32],
        interface: InterfaceId::new("fc", "authz", "request", "0.1.0"),
        instance: "e2e".into(),
    };
    let (request_id, outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: OperationHash(b"test:human-review".to_vec()),
            requirements: vec![requirement],
            audit_context: Some(audit_ctx),
            capability_policy: None,
        })
        .expect("authorize");
    assert!(
        matches!(outcome, AuthorizationOutcome::Waiting(_)),
        "expected Waiting, got {outcome:?}",
    );

    // ─── CLI sink has exactly 1 sanitized notification ───
    let challenge_id = {
        let captured = sink.lock().unwrap();
        assert_eq!(captured.len(), 1, "expected 1 delivery, got {}", captured.len());
        let n = &captured[0];
        assert_eq!(n.request_id, request_id);
        assert_eq!(n.action_class, "human.confirmed");
        assert_eq!(n.label, "workstation-cli");
        // FC-0030 §8.1 negative: MUST NOT carry prompt body, token,
        // or capability.
        let json = serde_json::to_string(n).unwrap();
        assert!(
            !json.contains("please confirm the dangerous action"),
            "prompt body leaked: {json}",
        );
        assert!(!json.to_lowercase().contains("capability"));
        assert!(!json.to_lowercase().contains("token"));
        n.challenge_id.clone()
    };

    // ─── respond(caller=zach) → Allowed ───
    let response = Response {
        challenge_id,
        nonce: vec![0xab, 0xcd],
        values: vec![ResponseField {
            key: "human.confirmed".into(),
            value: SatisfiedValue::Boolean(true),
        }],
    };
    let result = response_service
        .respond("zach", response.clone())
        .expect("respond ok");
    assert!(!result.was_replay);
    assert!(
        matches!(result.outcome, AuthorizationOutcome::Allowed(_)),
        "expected Allowed, got {:?}",
        result.outcome
    );

    // ─── manager.get(request_id) → state=Allowed ───
    let snapshot = manager.get(&request_id).expect("get");
    assert_eq!(snapshot.state, RequestState::Allowed);

    // ─── Replay: same response → idempotent (was_replay=true) ───
    let replay = response_service
        .respond("zach", response.clone())
        .expect("replay ok");
    assert!(replay.was_replay, "second call should be flagged as replay");
    assert_eq!(replay.outcome, result.outcome);
    assert_eq!(
        manager.get(&request_id).unwrap().state,
        RequestState::Allowed,
        "state must not change on replay",
    );

    // ─── Wrong caller → NotAuthorized ───
    let err = response_service.respond("mallory", response).unwrap_err();
    assert!(
        matches!(err, ResponseError::NotAuthorized { .. }),
        "expected NotAuthorized, got {err:?}",
    );

    // ─── FC-0029 §23/§24 audit bridge: ChallengeCreated +
    // ResponseReceived land in the sink ───
    let events = audit_sink.snapshot();
    let kinds: Vec<EventKind> = events.iter().map(|e| e.kind).collect();
    assert!(
        kinds.contains(&EventKind::ChallengeCreated),
        "missing ChallengeCreated in {kinds:?}",
    );
    assert!(
        kinds.contains(&EventKind::ResponseReceived),
        "missing ResponseReceived in {kinds:?}",
    );
    let challenge_event = events
        .iter()
        .find(|e| e.kind == EventKind::ChallengeCreated)
        .expect("ChallengeCreated event");
    assert!(challenge_event.details.contains(request_id.as_str()));
    assert!(challenge_event.details.contains("transport=cli"));
    let response_events: Vec<&fc_audit::AuditEvent> = events
        .iter()
        .filter(|e| e.kind == EventKind::ResponseReceived)
        .collect();
    // The initial respond fires one ResponseReceived. The replay
    // is late — by then the manager has forgotten this request's
    // audit context (terminal Allowed transition clears it), so
    // the bridge no-ops. Wrong-caller is rejected at eligibility
    // before it could ever fire.
    assert_eq!(response_events.len(), 1);
    assert!(response_events[0].details.contains("outcome=allow"));
}
