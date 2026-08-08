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

use boringtun::{
    noise::{Tunn, TunnResult},
    x25519,
};
use bytes::Bytes;
use iroh::{address_lookup::memory::MemoryLookup, endpoint::presets, Endpoint};
use wasmos_runtime::host_network::TransportProvider;
use wasmos_transport_wireguard_iroh::{
    WireguardOverIrohPeer, WireguardOverIrohTransportProvider, WG_OVER_IROH_ALPN,
};

/// Boringtun buffer size — same value the provider uses for handshake
/// + data-frame encrypt/decrypt. WG data-frame overhead is 32 bytes;
/// 4KB is comfortable headroom.
const BUF_BYTES: usize = 4096;

/// Spawn a tokio task that acts as a WG-over-iroh responder + payload
/// echo. Accepts one connection, drives the WG responder handshake to
/// completion, then loops decapsulating incoming data packets and
/// echoing them back through the same tunnel.
fn spawn_echo_responder(
    endpoint: Endpoint,
    static_private: x25519::StaticSecret,
    peer_public: x25519::PublicKey,
) {
    tokio::spawn(async move {
        // Accept ONE connection (test-scoped). A production accept
        // loop would loop and spawn per-connection tasks.
        let Some(incoming) = endpoint.accept().await else {
            eprintln!("responder: endpoint closed before accept");
            return;
        };
        let connection = match incoming.await {
            Ok(c) => c,
            Err(e) => {
                eprintln!("responder: incoming await failed: {e}");
                return;
            }
        };

        // Boringtun responder — same `Tunn::new` constructor as the
        // initiator; boringtun infers role from the message it
        // receives (Handshake Init → responder path).
        let mut tunn = Tunn::new(static_private, peer_public, None, None, 1, None);
        let mut out_buf = vec![0u8; BUF_BYTES];

        loop {
            let datagram = match connection.read_datagram().await {
                Ok(d) => d,
                Err(_) => return, // Connection closed.
            };
            let action = tunn.decapsulate(None, &datagram, &mut out_buf);
            match action {
                TunnResult::WriteToNetwork(reply) => {
                    let bytes = Bytes::copy_from_slice(reply);
                    if connection.send_datagram(bytes).is_err() {
                        return;
                    }
                    // Boringtun may have queued further work; drain by
                    // feeding an empty decapsulate.
                    loop {
                        let mut drain_buf = vec![0u8; BUF_BYTES];
                        match tunn.decapsulate(None, &[], &mut drain_buf) {
                            TunnResult::WriteToNetwork(more) => {
                                let more_bytes = Bytes::copy_from_slice(more);
                                if connection.send_datagram(more_bytes).is_err() {
                                    return;
                                }
                            }
                            _ => break,
                        }
                    }
                }
                TunnResult::WriteToTunnelV4(payload, _)
                | TunnResult::WriteToTunnelV6(payload, _) => {
                    // Echo: strip the sender's 20-byte internal-shim
                    // IPv4 header, re-wrap with our own 20-byte
                    // header (same shape), encapsulate, send.
                    if payload.len() < 20 {
                        continue;
                    }
                    let inner = &payload[20..];
                    let mut framed = vec![0u8; 20 + inner.len()];
                    // Match the provider's synthetic IPv4 header shape
                    // exactly — see `write_ipv4_header` in the crate
                    // for the field layout.
                    framed[0] = 0x45;
                    let total_len = (20 + inner.len()) as u16;
                    framed[2..4].copy_from_slice(&total_len.to_be_bytes());
                    framed[8] = 64; // TTL
                    framed[9] = 99; // WASMOS_BYTESTREAM_IP_PROTOCOL
                    framed[20..].copy_from_slice(inner);

                    let mut cipher = vec![0u8; BUF_BYTES];
                    if let TunnResult::WriteToNetwork(bytes) = tunn.encapsulate(&framed, &mut cipher) {
                        let bytes_out = Bytes::copy_from_slice(bytes);
                        if connection.send_datagram(bytes_out).is_err() {
                            return;
                        }
                    }
                }
                TunnResult::Done | TunnResult::Err(_) => continue,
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

    // Start the echo responder.
    spawn_echo_responder(responder_ep, responder_wg_priv, dialer_wg_pub);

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
