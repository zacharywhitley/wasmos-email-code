//! FC-0030 last-mile end-to-end tests.
//!
//! Each test wires the full stack in one tokio process:
//!
//! ```text
//!   MemoryAuthorizationStore
//!   + MemoryContactRegistry(principal:zach → socket)
//!   + HumanResolver + HumanResponseService
//!   + AuthorizationRequestManager
//!   + CliDaemon
//! ```
//!
//! The daemon binds the Unix socket the CLI adapter's
//! `CliTransport::Local` transport writes into. `manager.authorize()`
//! kicks the resolver, which delivers the sanitized `CliDelivery`
//! JSON line onto the socket. The daemon's `serve_once` reads it,
//! prompts on the test-supplied output pipe (asserted for §8.1
//! sanitisation), reads a keystroke from the test-supplied input
//! pipe, and drives the manager toward Allowed or Denied.
//!
//! The three cases cover the FC-0030 §2.1 delivery-vs-authorization
//! split:
//!
//! 1. `a` — allow → manager transitions to Allowed.
//! 2. `d` — deny → manager transitions to Denied via the store.
//! 3. Socket closed without a decision → manager stays Waiting
//!    (delivery ≠ authorization).

#![cfg(unix)]

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use fc_authz_manager::{AuthorizationRequestManager, AuthorizeInput};
use fc_authz_request::{
    OperationHash, RequestState, Requirement, RequirementId,
};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};
use fc_cli_daemon::{bind_socket, CliDaemon, Decision};
use fc_contact_adapter_cli::{CliContactEndpoint, CliTransport};
use fc_contact_registry::{
    ContactEndpointRef, ContactRegistry, MemoryContactRegistry,
};
use fc_delivery_strategy::DeliveryStrategy;
use fc_human_contact::ContactEndpoint;
use fc_human_response::HumanResponseService;
use fc_resolver::{Resolver, ResolverRegistry};
use fc_resolver_human::{EndpointFactory, HumanResolver};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    let c = Arc::new(AtomicI64::new(100));
    Arc::new(move || c.fetch_add(1, Ordering::SeqCst))
}

fn cli_endpoint(socket_path: &std::path::Path) -> ContactEndpointRef {
    ContactEndpointRef {
        transport: "cli".into(),
        address: socket_path.display().to_string().into_bytes(),
        label: Some("workstation".into()),
    }
}

/// Wired-up daemon + collaborators handed to each test.
///
/// The listener is bound eagerly (before authorize()) so there is no
/// race between the adapter's connect and the daemon's accept.
struct Harness {
    manager: Arc<AuthorizationRequestManager>,
    daemon: CliDaemon,
    listener: UnixListener,
    _tmpdir: tempfile::TempDir,
}

/// Wire the full FC-0030 stack. `caller` is the principal name the
/// daemon submits `respond` under; the registry seeds one CLI
/// endpoint against that caller so the resolver dispatches to the
/// bound socket.
fn build_harness(caller: &str) -> Harness {
    let tmpdir = tempfile::tempdir().expect("tempdir");
    let socket_path = tmpdir.path().join("fc-listen.sock");

    let store: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::new());
    let mut cr = MemoryContactRegistry::new();
    cr.register_endpoint(caller, cli_endpoint(&socket_path));
    let registry: Arc<dyn ContactRegistry> = Arc::new(cr);

    let response_service = HumanResponseService::new(Arc::clone(&registry));

    // Endpoint factory: produces a `CliTransport::Local` adapter that
    // writes to the same socket the daemon just bound.
    let socket_for_factory = socket_path.clone();
    let factory: EndpointFactory = Arc::new(move |transport, _principal| {
        if transport == "cli" {
            Some(Box::new(CliContactEndpoint::with_transport_and_clock(
                CliTransport::local(socket_for_factory.clone()),
                "workstation-cli",
                ticking_clock(),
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

    let manager = Arc::new(AuthorizationRequestManager::new(
        Arc::clone(&store),
        resolvers,
        ticking_clock(),
    ));
    response_service.attach_manager(Arc::clone(&manager));

    let daemon = CliDaemon::new(response_service, Arc::clone(&manager), caller)
        .with_clock(ticking_clock());

    // Bind the socket BEFORE the test triggers authorize() so the
    // adapter's connect never races the daemon's bind.
    let listener = bind_socket(&socket_path).expect("bind socket");

    Harness {
        manager,
        daemon,
        listener,
        _tmpdir: tmpdir,
    }
}

/// Build a single-requirement AuthorizeInput targeting `principal:<caller>`.
fn requirement_targeting(caller: &str) -> Requirement {
    Requirement {
        id: RequirementId::new("R1"),
        resolver_kind: "human".into(),
        attribute: "human.confirmed".into(),
        details: Some("please confirm the dangerous action".into()),
        satisfied: None,
        provenance: None,
        target_principal: Some(format!("principal:{caller}")),
    }
}

/// Drive the daemon with an in-memory user-input channel that
/// supplies `keystroke` + newline.
///
/// Runs the daemon's `serve_once` and the authorize() call
/// concurrently, so the resolver's socket write finds the listener
/// already accepting.
async fn drive_daemon_with_key(
    harness: &Harness,
    keystroke: u8,
) -> (Option<Decision>, Vec<u8>, fc_authz_request::RequestId) {
    let (mut input_writer, input_reader) = tokio::io::duplex(64);
    let (output_writer, mut output_reader) = tokio::io::duplex(1024);

    // Preload the keystroke so `read_first_key` finds it immediately
    // after the prompt renders. Newline is intentional — the daemon
    // discards leading whitespace on the next iteration.
    input_writer
        .write_all(&[keystroke, b'\n'])
        .await
        .expect("preload keystroke");

    let manager = Arc::clone(&harness.manager);
    let requirement = requirement_targeting("zach");

    // The `HumanResolver::resolve` bridge runs the async delivery
    // pipeline through a synchronous busy-wait `block_on` inside the
    // manager's sync `authorize` call (see the crate-level doc on
    // `fc-resolver-human`). On a single-threaded runtime that would
    // starve the daemon's `accept()`; we run it on
    // `spawn_blocking` so the tokio reactor keeps servicing the
    // adapter's UnixStream I/O while the manager busy-waits.
    let authorize_handle = tokio::task::spawn_blocking(move || {
        manager
            .authorize(AuthorizeInput {
                operation_hash: OperationHash(b"test:human-review".to_vec()),
                requirements: vec![requirement],
                audit_context: None,
                capability_policy: None,
            })
            .expect("authorize")
    });

    // Bind the daemon to the harness's listener on the current task.
    // The listener is already bound (harness setup); the adapter
    // spawned above will connect once the resolver's dispatch reaches
    // the delivery step, and this accept() will pair with it.
    let decision = harness
        .daemon
        .serve_once(&harness.listener, input_reader, output_writer)
        .await
        .expect("serve_once ok");

    let (request_id, _outcome) = authorize_handle.await.expect("authorize join");

    // Drain whatever the daemon wrote to the output pipe. The writer
    // half was dropped when serve_once returned, so read_to_end sees
    // EOF once the buffered bytes are drained.
    let mut prompt = Vec::new();
    let _ = output_reader.read_to_end(&mut prompt).await;

    (decision, prompt, request_id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn allow_transitions_request_to_allowed() {
    let harness = build_harness("zach");
    let (decision, prompt, request_id) =
        drive_daemon_with_key(&harness, b'a').await;

    assert_eq!(decision, Some(Decision::Allow));

    // FC-0030 §8.1 — the rendered prompt shows only sanitized fields.
    let text = String::from_utf8_lossy(&prompt);
    assert!(
        text.contains(&format!("Authorization request FC-{request_id}")),
        "prompt missing request id: {text:?}",
    );
    assert!(text.contains("human.confirmed"), "prompt missing action-class: {text:?}");
    assert!(text.contains("[a]llow"), "prompt missing menu: {text:?}");
    assert!(
        !text.contains("please confirm the dangerous action"),
        "prompt body leaked into rendering: {text:?}",
    );

    // Manager reached Allowed.
    let snapshot = harness.manager.get(&request_id).expect("get");
    assert_eq!(snapshot.state, RequestState::Allowed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deny_transitions_request_to_denied() {
    let harness = build_harness("zach");
    let (decision, _prompt, request_id) =
        drive_daemon_with_key(&harness, b'd').await;

    assert_eq!(decision, Some(Decision::Deny));

    let snapshot = harness.manager.get(&request_id).expect("get");
    assert_eq!(snapshot.state, RequestState::Denied);
    match snapshot.outcome {
        Some(fc_authz_request::AuthorizationOutcome::Denied(ref d)) => {
            assert_eq!(d.code, "fc.authz.human-refused");
        }
        other => panic!("expected Denied outcome, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skip_after_delivery_leaves_request_waiting() {
    // FC-0030 §2.1: delivery is not authorization. The delivery
    // succeeded — the daemon read the sanitized `CliDelivery` line
    // off the socket and rendered the prompt — but the human picked
    // `skip` instead of `allow`/`deny`. The request MUST stay
    // Waiting; the durable queue (§2.3) remains the fallback so the
    // human can respond later via another channel.
    let harness = build_harness("zach");
    let (decision, _prompt, request_id) =
        drive_daemon_with_key(&harness, b's').await;
    assert_eq!(decision, Some(Decision::Skip));

    let snapshot = harness.manager.get(&request_id).expect("get");
    assert_eq!(
        snapshot.state,
        RequestState::Waiting,
        "delivery is not authorization — request must stay Waiting on skip",
    );
    // The store's outcome is still absent because no terminal
    // transition ran.
    assert!(
        snapshot.outcome.is_none(),
        "skip must not write an outcome, got {:?}",
        snapshot.outcome,
    );
}
