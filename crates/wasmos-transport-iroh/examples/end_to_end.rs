//! ADR-0025 end-to-end integration example.
//!
//! Wires the whole `wasmos:host/network` stack the way a real
//! embedder does:
//!
//! - [`IrohTransportProvider`] registered on a
//!   [`TransportRegistry`].
//! - [`CapabilityAuthority`] pre-seeded with a
//!   `wasmos:host-network/connect` grant matching one specific
//!   caller principal + peer + protocol.
//! - [`AuditSink`] that records every emission into an
//!   `Arc<Mutex<Vec<AuditEvent>>>` so we can print them at the end.
//! - [`HostState`] with all three attached via
//!   [`HostState::with_host_network`], plus an ambient
//!   [`InvocationScope`] derived from the caller principal.
//!
//! Then calls [`network_wit::Host::connect`] on the `HostState`
//! twice:
//!
//! 1. First with `(peer, "echo/1")` — matches the seeded grant →
//!    audit records `wasmos.host.network.connect Success`.
//! 2. Second with `(peer, "wrong-protocol/1")` — grant match fails
//!    → returns [`NetworkError::Unauthorized`] and audit records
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
    PrincipalKind, SqliteGrantStore, CAP_NETWORK_CONNECT, NETWORK_CONNECT_IDENTITY_KEY,
    NETWORK_CONNECT_PROTOCOL_KEY,
};
use wasmos_runtime::host_invocation::InvocationScope;
use wasmos_runtime::host_network::{network_wit, HostNetworkCtx, NetworkError, TransportRegistry};
use wasmos_runtime::HostState;
use wasmos_transport_iroh::IrohTransportProvider;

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

/// Seed a `CapabilityAuthority` (sqlite-in-memory) with exactly one
/// grant: `principal` may connect to `identity` on `protocol`.
fn authority_with_grant(
    principal: Principal,
    identity: &str,
    protocol: &str,
) -> Arc<CapabilityAuthority> {
    let store: Arc<dyn GrantStore> = Arc::new(
        SqliteGrantStore::open_in_memory().expect("open sqlite in-mem grant store"),
    );
    let grant = Grant {
        grant_id: uuid::Uuid::now_v7(),
        principal,
        capability: CapabilityId::new(CAP_NETWORK_CONNECT).expect("valid capability id"),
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
    store.put(&grant).expect("seed grant");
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
    let authority = authority_with_grant(caller_principal.clone(), &identity, "echo/1");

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
    match &permitted {
        Ok(_resource) => println!("  ✓ connect returned Ok (resource handle held)"),
        Err(e) => println!("  ✗ connect failed unexpectedly: {e:?}"),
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
