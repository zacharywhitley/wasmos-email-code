//! ADR-0025 §Rollout §S8 loopback roundtrip smoke test — proves the
//! two-Noise composition (iroh QUIC + boringtun WireGuard) actually
//! establishes end-to-end and carries a real payload.
//!
//! Two `iroh::Endpoint`s on the `Minimal` preset bind on loopback and
//! share a `MemoryLookup` address-lookup service so the dialer can
//! resolve the responder's `EndpointId` to its bound sockets without
//! any DERP contact. The responder task:
//!
//! 1. `endpoint.accept().await` — awaits an incoming ALPN'd
//!    connection.
//! 2. Drives boringtun as the WireGuard responder side of the
//!    Noise-IK handshake — receives the init datagram, produces the
//!    response, sends it back.
//! 3. Loops: receives an encrypted data packet, decapsulates it, and
//!    echoes the payload verbatim by encapsulating it back through
//!    the same tunnel.
//!
//! The dialer uses `WireguardOverIrohTransportProvider::dial` (the
//! ordinary public API) to open the connection, sends a payload,
//! `recv()`s the echo, and asserts equality. If this test passes,
//! both handshakes composed correctly and the shim-framed byte-
//! stream round-trip works over iroh QUIC datagrams.
//!
//! Marked `#[ignore]` because it binds two live iroh endpoints on
//! loopback (~10ms setup) and drives a real WG handshake (~5ms) —
//! a bit heavy for a default `cargo test` walk. Run explicitly:
//! `cargo test --test roundtrip -- --ignored`.

use std::{sync::Arc, time::Duration};

use boringtun::x25519;
use iroh::{address_lookup::memory::MemoryLookup, endpoint::presets, Endpoint};
use wasmos_transport_trait::{Connection, TransportProvider};
use wasmos_transport_wireguard_iroh::{
    WireguardOverIrohPeer, WireguardOverIrohTransportProvider, WG_OVER_IROH_ALPN,
};

/// Spawn a tokio task that runs the crate's own reusable accept
/// helper ([`WireguardOverIrohTransportProvider::accept_next`]) and
/// echoes each received payload back through the same connection.
/// This is what an N-peer symmetric substrate does at bootstrap —
/// see the method's doc-comment for the pattern.
///
/// Previously this test inlined a 90-LOC boringtun responder loop.
/// That loop moved into the crate as `accept_wg_session` +
/// `accept_next`, so this helper is now a thin wrapper that only
/// carries the test-specific echo policy.
fn spawn_echo_responder(provider: Arc<WireguardOverIrohTransportProvider>) {
    tokio::spawn(async move {
        loop {
            match provider.accept_next().await {
                None => {
                    eprintln!("responder: endpoint closed");
                    return;
                }
                Some(Err(e)) => {
                    eprintln!("responder: accept_next failed: {e}");
                    continue;
                }
                Some(Ok((peer_id, conn))) => {
                    eprintln!(
                        "responder: accepted from {}",
                        peer_id.to_z32()
                    );
                    // Per-connection echo: pull one payload, send it
                    // back verbatim. Test-scoped — production
                    // consumers spawn a per-connection worker that
                    // stays in `recv` for the connection's life.
                    tokio::spawn(async move {
                        match conn.recv().await {
                            Ok(payload) => {
                                eprintln!(
                                    "responder: recv {} bytes; echoing",
                                    payload.len()
                                );
                                match conn.send(&payload).await {
                                    Ok(()) => eprintln!("responder: echo sent"),
                                    Err(e) => {
                                        eprintln!("responder: echo send failed: {e}")
                                    }
                                }
                            }
                            Err(e) => eprintln!("responder: recv failed: {e}"),
                        }
                        // Hold `conn` briefly so its iroh handle does
                        // not close until the initiator has had time
                        // to `recv` the echo.
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        drop(conn);
                    });
                }
            }
        }
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "spins two real iroh endpoints on loopback; run via `cargo test --test roundtrip -- --ignored`"]
async fn wg_over_iroh_dial_and_recv_roundtrips_bytes() {
    // Deterministic WG key material — reproducible across runs.
    let responder_wg_priv = x25519::StaticSecret::from([0xAAu8; 32]);
    let responder_wg_pub = x25519::PublicKey::from(&responder_wg_priv);
    let dialer_wg_priv = x25519::StaticSecret::from([0xBBu8; 32]);
    let dialer_wg_pub = x25519::PublicKey::from(&dialer_wg_priv);

    // Shared in-memory address lookup so both endpoints can resolve
    // each other's `EndpointId` → `EndpointAddr` without DERP.
    let lookup = MemoryLookup::new();

    let responder_ep = Endpoint::builder(presets::Minimal)
        .alpns(vec![WG_OVER_IROH_ALPN.to_vec()])
        .address_lookup(lookup.clone())
        .bind()
        .await
        .expect("responder bind");
    let dialer_ep = Endpoint::builder(presets::Minimal)
        .alpns(vec![WG_OVER_IROH_ALPN.to_vec()])
        .address_lookup(lookup.clone())
        .bind()
        .await
        .expect("dialer bind");

    // Publish responder's addr into the shared lookup so the dialer's
    // `Endpoint::connect(responder_id, ...)` resolves.
    lookup.add_endpoint_info(responder_ep.addr());

    let responder_id = responder_ep.id();
    let dialer_id = dialer_ep.id();

    // Provider on the responder side — owns its endpoint + WG key
    // and knows the dialer's WG public key so the reusable
    // `accept_next` helper can drive the responder-side handshake.
    let responder_provider = Arc::new(WireguardOverIrohTransportProvider::new(
        responder_ep,
        responder_wg_priv,
    ));
    responder_provider.add_peer(WireguardOverIrohPeer {
        endpoint_id: dialer_id,
        public_key: dialer_wg_pub,
        allowed_ips: vec![],
    });
    spawn_echo_responder(responder_provider);

    // Small delay so accept() is armed before connect().
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Provider on the dialer side.
    let provider = Arc::new(WireguardOverIrohTransportProvider::new(
        dialer_ep,
        dialer_wg_priv,
    ));
    provider.add_peer(WireguardOverIrohPeer {
        endpoint_id: responder_id,
        public_key: responder_wg_pub,
        allowed_ips: vec![],
    });

    let uri = format!("wg-over-iroh://{}", responder_id.to_z32());
    let dial_result = tokio::time::timeout(
        Duration::from_secs(15),
        provider.dial(&uri, "wasmos/echo/1"),
    )
    .await
    .expect("dial should not exceed 15s");
    let connection = match dial_result {
        Some(Ok(c)) => c,
        Some(Err(e)) => panic!("dial returned Err: {e:?}"),
        None => panic!("dial returned None (registry fall-through) — URI parse regression"),
    };

    // Send a payload; expect the same bytes back via the echo path.
    let payload = b"hello from wg-over-iroh".to_vec();
    connection
        .send(&payload)
        .await
        .expect("send should succeed after handshake");
    let echoed = tokio::time::timeout(Duration::from_secs(10), connection.recv())
        .await
        .expect("recv should not exceed 10s")
        .expect("recv should not error");
    assert_eq!(
        echoed, payload,
        "echoed payload must match sent bytes; got {} bytes back",
        echoed.len()
    );

    connection.close().await;
}
