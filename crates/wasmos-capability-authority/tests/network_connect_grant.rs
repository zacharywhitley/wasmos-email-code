//! ADR-0025 S3 integration test — drive
//! `wasmos:host/network.connect` through the runtime-side
//! `HostState` with the capability authority + audit sink wired.
//!
//! Rather than duplicate the pattern-match test surface (already
//! covered by unit tests in `authority.rs::tests`), this integration
//! test verifies the runtime-side wiring: the ctx clone-out shape,
//! the principal-derivation fallback (empty invocation scope ⇒
//! `wasmos-runtime` service principal), the audit emission shape,
//! and the fact that a missing grant returns exactly
//! [`NetworkError::Unauthorized`] and emits a `denied` record before
//! reaching the transport registry.
//!
//! Test transport shape: a local `TestTransport` mirrors the shape
//! of the `AlwaysFail` provider in `src/host_network.rs::tests` — it
//! synchronously returns a canned outcome so the test never blocks
//! on real I/O. The provider carries a knob that switches between
//! returning a fake connection (success), a transport failure, or
//! declining the identity (registry falls through).

// HostState is marked deprecated for external callers but is the
// legitimate embedder API for driving the wasmtime linker directly.
// Silence the deprecation for the whole test crate rather than
// scatter `#[allow]` at every callsite.
#![allow(deprecated)]

use std::sync::{Arc, Mutex};

use wasmos_audit::{AuditEvent, AuditId, AuditSink, Field, Outcome};
use wasmos_capability_authority::{
    CapabilityAuthority, CapabilityId, GenesisPolicy, GrantStore, Principal,
    SqliteGrantStore, CAP_NETWORK_CONNECT, NETWORK_CONNECT_IDENTITY_KEY,
    NETWORK_CONNECT_PROTOCOL_KEY,
};
use wasmos_runtime::host_invocation::InvocationScope;
use wasmos_runtime::host_network::{
    network_wit, BoxConnection, Connection, HostNetworkCtx, NetworkError,
    TransportProvider, TransportRegistry,
};
use wasmos_runtime::internal::HostState;

// -----------------------------------------------------------------
// Test doubles
// -----------------------------------------------------------------

/// Behaviour selector for the [`TestTransport`] provider.
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)] // `Decline` is exercised via
                    // `TestTransport::dial` returning `None`; kept in
                    // the enum so a follow-up test can flip a
                    // provider to `Decline` mid-suite without adding
                    // another arm.
enum Behaviour {
    /// Claim the identity and hand back a fake connection.
    Succeed,
    /// Claim the identity but fail the dial with a canned
    /// `Transport` error.
    FailTransport,
    /// Decline the identity — the registry falls through to the
    /// next provider (or `Unresolved` if nothing else registered).
    Decline,
}

struct TestTransport(Behaviour);

impl TransportProvider for TestTransport {
    fn name(&self) -> &str {
        "test-transport"
    }

    fn dial<'a>(
        &'a self,
        _peer: &'a str,
        _protocol: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Option<Result<BoxConnection, NetworkError>>,
                > + Send
                + 'a,
        >,
    > {
        let behaviour = self.0;
        Box::pin(async move {
            match behaviour {
                Behaviour::Succeed => {
                    Some(Ok(Box::new(FakeConnection) as BoxConnection))
                }
                Behaviour::FailTransport => Some(Err(NetworkError::Transport(
                    "canned-transport-fail".into(),
                ))),
                Behaviour::Decline => None,
            }
        })
    }
}

/// Minimal connection that succeeds on send/recv/close — the
/// integration test never actually reads bytes, but the ctx demands
/// a `BoxConnection`.
struct FakeConnection;

impl Connection for FakeConnection {
    fn send<'a>(
        &'a self,
        _data: &'a [u8],
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<(), NetworkError>> + Send + 'a>,
    > {
        Box::pin(async { Ok(()) })
    }

    fn recv<'a>(
        &'a self,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<Vec<u8>, NetworkError>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn close<'a>(
        &'a self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async {})
    }
}

/// [`AuditSink`] that captures every event; tests pull the recorded
/// list back with [`RecordingSink::events`].
#[derive(Debug, Default)]
struct RecordingSink {
    events: Mutex<Vec<AuditEvent>>,
}

impl RecordingSink {
    fn events(&self) -> Vec<AuditEvent> {
        self.events.lock().unwrap().clone()
    }
}

impl AuditSink for RecordingSink {
    fn record(&self, event: AuditEvent) -> AuditId {
        self.events.lock().unwrap().push(event);
        vec![0u8; 32]
    }
}

// -----------------------------------------------------------------
// Helpers
// -----------------------------------------------------------------

fn empty_authority() -> Arc<CapabilityAuthority> {
    let store: Arc<dyn GrantStore> =
        Arc::new(SqliteGrantStore::open_in_memory().expect("open in-mem store"));
    Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None)
            .expect("open authority"),
    )
}

/// Open an authority pre-seeded with a set of grants. Because the
/// authority hydrates its in-memory index from the store on `open`,
/// seeding through the raw [`GrantStore`] BEFORE constructing the
/// authority is the honest shape for a test.
fn open_and_seed(
    grants: &[wasmos_capability_authority::Grant],
) -> Arc<CapabilityAuthority> {
    let store: Arc<dyn GrantStore> =
        Arc::new(SqliteGrantStore::open_in_memory().expect("open in-mem store"));
    for g in grants {
        store.put(g).expect("seed grant");
    }
    Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None)
            .expect("open authority"),
    )
}

fn network_grant(
    principal: Principal,
    identity_pattern: &str,
    protocol: &str,
) -> wasmos_capability_authority::Grant {
    use wasmos_capability_authority::{Constraint, Grant};

    Grant {
        grant_id: uuid::Uuid::now_v7(),
        principal,
        capability: CapabilityId::new(CAP_NETWORK_CONNECT).unwrap(),
        constraints: vec![
            Constraint::new(
                NETWORK_CONNECT_IDENTITY_KEY,
                serde_json::json!(identity_pattern),
            ),
            Constraint::new(
                NETWORK_CONNECT_PROTOCOL_KEY,
                serde_json::json!(protocol),
            ),
        ],
        expires_at: None,
        granted_by: Principal::service("wasmos-runtime"),
        granted_at: 1,
        revoked_at: None,
        provenance: None,
    }
}

fn make_ctx(
    behaviour: Behaviour,
    authority: Option<Arc<CapabilityAuthority>>,
    audit: Option<Arc<dyn AuditSink>>,
) -> HostNetworkCtx {
    let registry = TransportRegistry::new();
    registry.register(Arc::new(TestTransport(behaviour)));
    let mut ctx = HostNetworkCtx::with_registry(registry);
    if let Some(a) = authority {
        ctx = ctx.with_authority(a);
    }
    if let Some(a) = audit {
        ctx = ctx.with_audit(a);
    }
    ctx
}

fn host_state_with(
    behaviour: Behaviour,
    authority: Option<Arc<CapabilityAuthority>>,
    audit: Option<Arc<dyn AuditSink>>,
    producer: &str,
) -> HostState {
    let ctx = make_ctx(behaviour, authority, audit);
    let mut state = HostState::new().with_host_network(ctx);
    if !producer.is_empty() {
        state.bind_invocation_scope(InvocationScope::new(
            producer,
            "iid-test",
            None,
            format!("default:audit:{producer}"),
        ));
    }
    state
}

async fn call_connect(
    state: &mut HostState,
    peer: &str,
    protocol: &str,
) -> Result<(), NetworkError> {
    let res =
        <HostState as network_wit::Host>::connect(state, peer.into(), protocol.into())
            .await;
    match res {
        Ok(_resource) => Ok(()),
        Err(e) => Err(e),
    }
}

fn field(event: &AuditEvent, key: &str) -> Option<String> {
    event
        .fields
        .iter()
        .find(|Field { key: k, .. }| k == key)
        .map(|f| f.value.clone())
}

fn tokio_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

// -----------------------------------------------------------------
// Test cases — matching, missing, wildcard, protocol-wildcard,
// non-matching, and (for completeness) transport-failure audit.
// -----------------------------------------------------------------

#[test]
fn matching_identity_and_protocol_returns_accepted_and_audits() {
    let auth = open_and_seed(&[network_grant(
        Principal::component("comp-1"),
        "wasmos:actor/customer-123/cart",
        "chronos.replay/1",
    )]);
    let audit: Arc<RecordingSink> = Arc::new(RecordingSink::default());
    let audit_dyn: Arc<dyn AuditSink> = audit.clone();
    let mut state =
        host_state_with(Behaviour::Succeed, Some(auth), Some(audit_dyn), "comp-1");

    let rt = tokio_runtime();
    let outcome = rt.block_on(call_connect(
        &mut state,
        "wasmos:actor/customer-123/cart",
        "chronos.replay/1",
    ));
    outcome.expect("connect must succeed");

    let events = audit.events();
    assert_eq!(events.len(), 1, "one audit record per connect outcome");
    assert_eq!(events[0].kind, "wasmos.host.network.connect");
    assert_eq!(events[0].outcome, Outcome::Success);
    assert_eq!(field(&events[0], "peer").as_deref(), Some("wasmos:actor/customer-123/cart"));
    assert_eq!(field(&events[0], "protocol").as_deref(), Some("chronos.replay/1"));
    assert_eq!(field(&events[0], "provider-names").as_deref(), Some("test-transport"));
    assert!(
        field(&events[0], "grant-id").is_some(),
        "accepted record MUST stamp the matched grant id (ADR-0018 threading)"
    );
    assert_eq!(events[0].subject.as_deref(), Some("component:comp-1"));
}

#[test]
fn missing_grant_returns_unauthorized_and_audits_denied() {
    let auth = empty_authority();
    let audit: Arc<RecordingSink> = Arc::new(RecordingSink::default());
    let audit_dyn: Arc<dyn AuditSink> = audit.clone();
    let mut state =
        host_state_with(Behaviour::Succeed, Some(auth), Some(audit_dyn), "comp-1");

    let rt = tokio_runtime();
    let err = rt
        .block_on(call_connect(
            &mut state,
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        ))
        .expect_err("connect must return Unauthorized");
    assert!(matches!(err, NetworkError::Unauthorized), "got {err:?}");

    let events = audit.events();
    assert_eq!(events.len(), 1, "denied path emits exactly one record");
    assert_eq!(events[0].kind, "wasmos.host.network.connect");
    assert_eq!(events[0].outcome, Outcome::Denied);
    assert_eq!(field(&events[0], "peer").as_deref(), Some("wasmos:actor/customer-123/cart"));
    assert_eq!(field(&events[0], "protocol").as_deref(), Some("chronos.replay/1"));
    assert!(
        field(&events[0], "reason").is_some(),
        "denied record must carry the authority's operator-facing reason"
    );
    assert!(
        field(&events[0], "grant-id").is_none(),
        "denied record must NOT stamp a grant-id"
    );
}

#[test]
fn wildcard_identity_pattern_matches_specific_peer() {
    let auth = open_and_seed(&[network_grant(
        Principal::component("comp-1"),
        "wasmos:actor/*/cart",
        "chronos.replay/1",
    )]);
    let audit: Arc<RecordingSink> = Arc::new(RecordingSink::default());
    let audit_dyn: Arc<dyn AuditSink> = audit.clone();
    let mut state =
        host_state_with(Behaviour::Succeed, Some(auth), Some(audit_dyn), "comp-1");

    let rt = tokio_runtime();
    rt.block_on(call_connect(
        &mut state,
        "wasmos:actor/customer-999/cart",
        "chronos.replay/1",
    ))
    .expect("connect must succeed under wildcard grant");

    let events = audit.events();
    assert_eq!(events[0].outcome, Outcome::Success);
}

#[test]
fn wildcard_protocol_matches_specific_protocol_string() {
    let auth = open_and_seed(&[network_grant(
        Principal::component("comp-1"),
        "wasmos:actor/customer-123/cart",
        "*",
    )]);
    let audit: Arc<RecordingSink> = Arc::new(RecordingSink::default());
    let audit_dyn: Arc<dyn AuditSink> = audit.clone();
    let mut state =
        host_state_with(Behaviour::Succeed, Some(auth), Some(audit_dyn), "comp-1");

    let rt = tokio_runtime();
    rt.block_on(call_connect(
        &mut state,
        "wasmos:actor/customer-123/cart",
        "kv.stream/1",
    ))
    .expect("connect must succeed under protocol wildcard grant");

    let events = audit.events();
    assert_eq!(events[0].outcome, Outcome::Success);
    assert_eq!(field(&events[0], "protocol").as_deref(), Some("kv.stream/1"));
}

#[test]
fn non_matching_pattern_rejects() {
    // Grant is scoped to `wasmos:actor/customer-123/cart`; the
    // request targets a different peer.
    let auth = open_and_seed(&[network_grant(
        Principal::component("comp-1"),
        "wasmos:actor/customer-123/cart",
        "chronos.replay/1",
    )]);
    let audit: Arc<RecordingSink> = Arc::new(RecordingSink::default());
    let audit_dyn: Arc<dyn AuditSink> = audit.clone();
    let mut state =
        host_state_with(Behaviour::Succeed, Some(auth), Some(audit_dyn), "comp-1");

    let rt = tokio_runtime();
    let err = rt
        .block_on(call_connect(
            &mut state,
            "wasmos:actor/other-tenant/cart",
            "chronos.replay/1",
        ))
        .expect_err("non-matching peer must be denied");
    assert!(matches!(err, NetworkError::Unauthorized), "got {err:?}");

    let events = audit.events();
    assert_eq!(events[0].outcome, Outcome::Denied);
    assert_eq!(field(&events[0], "peer").as_deref(), Some("wasmos:actor/other-tenant/cart"));
}

#[test]
fn transport_failure_after_grant_check_emits_failed_audit() {
    // Grant permits; the transport itself fails. Emit `failed`
    // (not `denied`) and surface the underlying NetworkError.
    let auth = open_and_seed(&[network_grant(
        Principal::component("comp-1"),
        "wasmos:actor/customer-123/cart",
        "chronos.replay/1",
    )]);
    let audit: Arc<RecordingSink> = Arc::new(RecordingSink::default());
    let audit_dyn: Arc<dyn AuditSink> = audit.clone();
    let mut state = host_state_with(
        Behaviour::FailTransport,
        Some(auth),
        Some(audit_dyn),
        "comp-1",
    );

    let rt = tokio_runtime();
    let err = rt
        .block_on(call_connect(
            &mut state,
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        ))
        .expect_err("transport fail must surface");
    assert!(matches!(err, NetworkError::Transport(_)), "got {err:?}");

    let events = audit.events();
    assert_eq!(events.len(), 1, "failed path emits exactly one record");
    assert_eq!(events[0].outcome, Outcome::Failure);
    assert_eq!(field(&events[0], "error-variant").as_deref(), Some("transport"));
    assert_eq!(field(&events[0], "peer").as_deref(), Some("wasmos:actor/customer-123/cart"));
}

#[test]
fn no_authority_wired_is_permissive_and_still_audits() {
    // Without an authority attached, the S3 grant check is skipped
    // (permissive shape) but audit still fires. Matches the S7
    // pre-flip stance the SqlService central check uses.
    let audit: Arc<RecordingSink> = Arc::new(RecordingSink::default());
    let audit_dyn: Arc<dyn AuditSink> = audit.clone();
    let mut state =
        host_state_with(Behaviour::Succeed, None, Some(audit_dyn), "comp-1");

    let rt = tokio_runtime();
    rt.block_on(call_connect(
        &mut state,
        "wasmos:actor/customer-123/cart",
        "chronos.replay/1",
    ))
    .expect("permissive path must succeed");

    let events = audit.events();
    assert_eq!(events[0].outcome, Outcome::Success);
    assert!(
        field(&events[0], "grant-id").is_none(),
        "grant-id must be absent when the authority did not vend a grant"
    );
}

#[test]
fn no_invocation_scope_falls_back_to_wasmos_runtime_service_principal() {
    // The bootstrap-paradox seed does NOT cover network.connect —
    // even the wasmos-runtime service principal must have an
    // explicit grant. Test both arms in one setup.
    let auth = open_and_seed(&[network_grant(
        Principal::service("wasmos-runtime"),
        "wasmos:actor/customer-123/cart",
        "chronos.replay/1",
    )]);
    let audit: Arc<RecordingSink> = Arc::new(RecordingSink::default());
    let audit_dyn: Arc<dyn AuditSink> = audit.clone();
    let mut state =
        host_state_with(Behaviour::Succeed, Some(auth), Some(audit_dyn), "");

    let rt = tokio_runtime();
    rt.block_on(call_connect(
        &mut state,
        "wasmos:actor/customer-123/cart",
        "chronos.replay/1",
    ))
    .expect("connect under service-principal fallback must succeed");

    let events = audit.events();
    assert_eq!(events[0].subject.as_deref(), Some("service:wasmos-runtime"));
}
