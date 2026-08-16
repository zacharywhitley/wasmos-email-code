//! ADR-0025 end-to-end integration example.
//!
//! Wires the whole `wasmos:host/network` stack the way a real
//! embedder does:
//!
//! - [`IrohTransportProvider`] registered on a
//!   [`TransportRegistry`].
//! - [`CapabilityAuthority`] pre-seeded with a
//!   `wasmos:host-network/connect` grant + a matching
//!   `wasmos:host-network/send` grant so the S3-extension send
//!   gate authorises the first byte-stream verb. (No recv grant
//!   is seeded — the responder never sends a reply on this
//!   example, so no `recv` is ever called; adding the grant would
//!   just be noise.)
//! - [`AuditSink`] that records every emission into an
//!   `Arc<Mutex<Vec<AuditEvent>>>` so we can print them at the end.
//! - [`HostState`] with all three attached via
//!   [`HostState::with_host_network`], plus an ambient
//!   [`InvocationScope`] derived from the caller principal.
//!
//! Then drives the guest-visible surface:
//!
//! 1. `connect((peer, "echo/1"))` — matches the seeded connect
//!    grant → audit records `wasmos.host.network.connect Success`.
//! 2. Two consecutive `send` calls on the connection — the first
//!    seeds the send-cache and emits `wasmos.host.network.send
//!    Success` exactly once; the second is a cache-hit and emits
//!    nothing (per ADR-0025 §Consequences S3 extension audit-
//!    frequency policy).
//! 3. `connect((peer, "wrong-protocol/1"))` — grant match fails →
//!    returns [`NetworkError::Unauthorized`] and audit records
//!    `wasmos.host.network.connect Denied` (before the transport
//!    registry is even consulted).
//!
//! The transport side uses two iroh endpoints on loopback (real
//! UDP; no external DERP), same shape as `tests/roundtrip.rs`.
//! The example prints the audit records at the end so an operator
//! can see exactly what the audit sink observed.
//!
//! # Run
//!
//! ```text
//! cd crates/wasmos-transport-iroh
//! cargo run --example end_to_end
//! ```
//!
//! Native-only — the same target gate the S2 smoke test uses.

#![cfg(not(target_family = "wasm"))]
// HostState is marked `#[deprecated]` for external callers per the
// migration note on its docstring, but it IS the legitimate embedder
// API for driving the wasmtime linker directly. Silence for the
// example rather than scatter `#[allow]` at every callsite.
#![allow(deprecated)]

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use iroh::{address_lookup::MemoryLookup, endpoint::presets, Endpoint};
use wasmos_audit::{AuditEvent, AuditId, AuditSink};
use wasmos_capability_authority::{
    CapabilityAuthority, CapabilityId, Constraint, GenesisPolicy, Grant, GrantStore, Principal,
    PrincipalKind, SqliteGrantStore, CAP_NETWORK_CONNECT, CAP_NETWORK_SEND,
    NETWORK_CONNECT_IDENTITY_KEY, NETWORK_CONNECT_PROTOCOL_KEY,
};
use wasmos_runtime::host_invocation::InvocationScope;
use wasmos_runtime::host_network::{network_wit, HostNetworkCtx, NetworkError, TransportRegistry};
use wasmos_runtime::internal::HostState;
use wasmos_transport_iroh::IrohTransportProvider;
use wasmtime::component::Resource;

// The iroh provider uses the `protocol` arg on `connect` verbatim
// as the ALPN. The responder registers exactly this ALPN so the
// example's grant-scoped `connect(_, "echo/1")` reaches a live
// peer + generates a Success audit record (rather than a Failure
// on ALPN mismatch).
const PROTOCOL_ALPN: &[u8] = b"echo/1";
const CALLER_COMPONENT_ID: &str = "example:end-to-end/cart";

/// Audit sink backed by an `Arc<Mutex<Vec<_>>>` so the example can
/// pull the recorded events out at the end.
#[derive(Clone, Debug, Default)]
struct RecordingSink {
    events: Arc<Mutex<Vec<AuditEvent>>>,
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

/// Seed a `CapabilityAuthority` (sqlite-in-memory) with a connect
/// grant AND a matching send grant so the S3-extension send gate on
/// the first byte-stream verb passes for the permitted-connect call
/// site downstream. Both grants scope to the same `(identity,
/// protocol)` pair — the reuse of `NETWORK_CONNECT_IDENTITY_KEY` /
/// `NETWORK_CONNECT_PROTOCOL_KEY` under a distinct capability id is
/// exactly the shape ADR-0025 §Consequences (S3 extension) documents.
fn authority_with_grants(
    principal: Principal,
    identity: &str,
    protocol: &str,
) -> Arc<CapabilityAuthority> {
    let store: Arc<dyn GrantStore> = Arc::new(
        SqliteGrantStore::open_in_memory().expect("open sqlite in-mem grant store"),
    );
    let make = |cap: &str| Grant {
        grant_id: uuid::Uuid::now_v7(),
        principal: principal.clone(),
        capability: CapabilityId::new(cap).expect("valid capability id"),
        constraints: vec![
            Constraint::new(NETWORK_CONNECT_IDENTITY_KEY, serde_json::json!(identity)),
            Constraint::new(NETWORK_CONNECT_PROTOCOL_KEY, serde_json::json!(protocol)),
        ],
        expires_at: None,
        granted_by: Principal::service("wasmos-runtime"),
        granted_at: 1,
        revoked_at: None,
        provenance: None,
    };
    store.put(&make(CAP_NETWORK_CONNECT)).expect("seed connect grant");
    store.put(&make(CAP_NETWORK_SEND)).expect("seed send grant");
    Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None).expect("open authority"),
    )
}

/// Spin up a background iroh peer that accepts one bidirectional
/// stream on `PROTOCOL_ALPN`, drains it, and closes cleanly. Returns
/// the peer's endpoint id (which is what the caller's cap-string
/// resolves to) plus the join handle so the example can await
/// clean shutdown.
async fn spawn_responder(
    disco: MemoryLookup,
) -> (String, tokio::task::JoinHandle<()>) {
    let peer = Endpoint::builder(presets::Minimal)
        .address_lookup(disco.clone())
        .alpns(vec![PROTOCOL_ALPN.to_vec()])
        .bind()
        .await
        .expect("bind responder endpoint");
    disco.add_endpoint_info(peer.addr());
    let peer_id = peer.id().to_string();

    let handle = tokio::spawn(async move {
        // Accept one connection; drain any inbound bytes; drop.
        if let Some(incoming) = peer.accept().await {
            if let Ok(conn) = incoming.await {
                if let Ok((_send, mut recv)) = conn.accept_bi().await {
                    let mut buf = [0u8; 128];
                    let _ = recv.read(&mut buf).await;
                    drop(conn);
                }
            }
        }
        peer.close().await;
    });

    (peer_id, handle)
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let disco = MemoryLookup::new();

    // Responder side — the peer the example dials.
    let (responder_id, responder_task) = spawn_responder(disco.clone()).await;
    let identity = format!("iroh://{responder_id}");

    // Caller-side iroh endpoint feeds the provider.
    let caller = Endpoint::builder(presets::Minimal)
        .address_lookup(disco.clone())
        .bind()
        .await
        .expect("bind caller endpoint");
    disco.add_endpoint_info(caller.addr());
    let provider = Arc::new(IrohTransportProvider::new(caller));

    // Registry + authority + audit sink — the three seams
    // HostNetworkCtx accepts. Note: the authority is seeded with a
    // grant scoped to (component, exact-identity, "echo/1"). The
    // wildcard match tests are in the authority's own unit + integration
    // tests; this example uses a literal grant to keep the audit output
    // easy to eyeball.
    let registry = TransportRegistry::new();
    registry.register(provider);

    let caller_principal =
        Principal::new(PrincipalKind::Component, CALLER_COMPONENT_ID.to_string());
    let authority = authority_with_grants(caller_principal.clone(), &identity, "echo/1");

    let audit = Arc::new(RecordingSink::default());

    let ctx = HostNetworkCtx::with_registry(registry)
        .with_authority(authority)
        .with_audit(audit.clone() as Arc<dyn AuditSink>);

    // Build the HostState the way a real embedder does, and bind
    // the ambient invocation scope so `connect` derives the caller
    // principal from `scope.producer`.
    let mut state = HostState::new().with_host_network(ctx);
    state.bind_invocation_scope(InvocationScope::new(
        CALLER_COMPONENT_ID,
        "iid-example",
        None,
        format!("default:audit:{CALLER_COMPONENT_ID}"),
    ));

    // ── Call 1: matching grant → Success + audit accepted ──
    println!("→ connect({identity}, \"echo/1\")");
    let permitted = tokio::time::timeout(
        Duration::from_secs(15),
        <HostState as network_wit::Host>::connect(&mut state, identity.clone(), "echo/1".into()),
    )
    .await
    .expect("connect timed out");
    let permitted_conn = match permitted {
        Ok(resource) => {
            println!("  ✓ connect returned Ok (resource handle held)");
            Some(resource)
        }
        Err(e) => {
            println!("  ✗ connect failed unexpectedly: {e:?}");
            None
        }
    };

    // ── S3-extension send-gate roundtrip ──
    // Two consecutive sends on the permitted connection. The first
    // seeds the send-cache and emits one `wasmos.host.network.send
    // Success` audit; the second is a cache-hit and emits nothing
    // (ADR-0025 §Consequences S3 extension audit-frequency policy).
    if let Some(conn) = permitted_conn {
        for (i, payload) in [b"ping-1".as_slice(), b"ping-2".as_slice()].iter().enumerate() {
            println!("→ send #{i} ({} bytes)", payload.len());
            // The `connection` resource is not `Copy` — clone the
            // handle across the two calls so both borrows stay
            // live; wasmtime's Resource is a numeric handle, cheap
            // to clone.
            let handle = Resource::new_own(conn.rep());
            let outcome = tokio::time::timeout(
                Duration::from_secs(15),
                <HostState as network_wit::HostConnection>::send(&mut state, handle, payload.to_vec()),
            )
            .await
            .expect("send timed out");
            match outcome {
                Ok(()) => println!("  ✓ send #{i} returned Ok"),
                Err(e) => println!("  ✗ send #{i} unexpectedly failed: {e:?}"),
            }
        }
        // Tear down the permitted connection so the responder task
        // sees a clean close and exits its accept-drain-drop loop.
        <HostState as network_wit::HostConnection>::close(&mut state, conn).await;
    }

    // ── Call 2: wrong protocol → Unauthorized + audit denied ──
    println!("→ connect({identity}, \"wrong-protocol/1\")");
    let denied = <HostState as network_wit::Host>::connect(
        &mut state,
        identity.clone(),
        "wrong-protocol/1".into(),
    )
    .await;
    match &denied {
        Err(NetworkError::Unauthorized) => println!("  ✓ connect returned Unauthorized (expected)"),
        Err(other) => println!("  ✗ connect returned unexpected error: {other:?}"),
        Ok(_) => println!("  ✗ connect unexpectedly succeeded"),
    }

    // ── Print what the audit sink observed ──
    println!("\nAudit records emitted ({} total):", audit.events().len());
    for (i, event) in audit.events().iter().enumerate() {
        println!(
            "  {i}. kind={} action={} outcome={:?} subject={:?} resource={:?}",
            event.kind, event.action, event.outcome, event.subject, event.resource,
        );
        for field in &event.fields {
            println!("       {} = {}", field.key, field.value);
        }
    }

    // Tear down cleanly. The responder task exits once its accept
    // + drain + drop finishes; give it a short budget in case the
    // permitted connection is still tearing down.
    let _ = tokio::time::timeout(Duration::from_secs(5), responder_task).await;
}
