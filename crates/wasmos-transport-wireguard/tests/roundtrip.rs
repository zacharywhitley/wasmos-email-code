//! Smoke test — ADR-0025 §Rollout S6, definition-of-done.
//!
//! Spins up two `WireguardTransportProvider`s in the same process,
//! each registers the other as a peer, one dials the other by cap-
//! string `wireguard://<base64-pubkey>`, and both sides drive the
//! boringtun handshake to completion. Asserts a byte roundtrip
//! through the runtime-side `Connection` trait using the §Framing
//! shim documented in the crate README (synthetic IPv4 header
//! wrapping the caller's payload).
//!
//! Marked `#[ignore]` by default so the workspace test walk does not
//! require loopback UDP. Run explicitly with:
//!
//! ```text
//! cd crates/wasmos-transport-wireguard
//! cargo test --test roundtrip -- --ignored --nocapture
//! ```
//!
//! # Why the responder side uses raw boringtun
//!
//! The `TransportProvider::dial` surface is initiator-shaped: it
//! reaches out to a peer whose endpoint we already know. The
//! responder side (accepting an incoming handshake init and driving
//! it through to a live tunnel) is not part of the S6 surface — a
//! follow-up sub-slice adds a `WireguardTransportProvider::listen`
//! shape once the runtime-side `wasmos:host/network` grows an
//! `accept()` verb. The smoke test therefore stands up the responder
//! side by driving `boringtun::noise::Tunn` directly against a raw
//! `tokio::net::UdpSocket`; every step it takes mirrors what the
//! follow-up `listen()` would do internally.

use std::{net::Ipv4Addr, sync::Arc, time::Duration};

use boringtun::{
    noise::{Tunn, TunnResult},
    x25519,
};
use tokio::{net::UdpSocket, time};
use wasmos_runtime::host_network::TransportProvider;
use wasmos_transport_wireguard::{
    base64_pubkey, WireguardPeer, WireguardTransportProvider,
    WIREGUARD_URI_SCHEME_WITH_SLASHES,
};

/// End-to-end: client dials server by `wireguard://<base64-pubkey>`,
/// server accepts the handshake + echoes one message, client asserts
/// the roundtrip and tears down cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "binds two real UDP sockets on loopback; run via `cargo test --test roundtrip -- --ignored`"]
async fn dial_by_identity_roundtrips_bytes() {
    // Two static private keys — one per side. Fixed bytes so a
    // failure in the wire-level noise math is reproducible.
    let server_secret = x25519::StaticSecret::from([0xAAu8; 32]);
    let server_pubkey = x25519::PublicKey::from(&server_secret);

    let client_secret = x25519::StaticSecret::from([0x55u8; 32]);
    let client_pubkey = x25519::PublicKey::from(&client_secret);

    // Server side — raw boringtun over a UDP socket (see file
    // docstring for why we don't use the provider surface here).
    let server_socket = UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("bind server socket");
    let server_addr = server_socket.local_addr().expect("server local_addr");

    // Client-side provider registers the server as a peer.
    let client_provider = Arc::new(WireguardTransportProvider::new(client_secret));
    client_provider.add_peer(WireguardPeer {
        public_key: server_pubkey,
        endpoint: server_addr,
        allowed_ips: vec![],
    });

    // Spawn the responder task: waits for a handshake init from
    // *any* source, drives it through boringtun, then loops on
    // decapsulate + echo.
    let server_task = tokio::spawn(async move {
        // Responder-role Tunn: our-side static private + client's
        // static public. The index low byte is orthogonal on the
        // responder side.
        let mut tunn = Tunn::new(server_secret, client_pubkey, None, None, 1, None);
        let mut recv_buf = vec![0u8; 4096];
        let mut out_buf = vec![0u8; 4096];

        // Wait for the handshake init.
        let (n, client_addr) = server_socket
            .recv_from(&mut recv_buf)
            .await
            .expect("server recv handshake init");

        // Feed it to boringtun → get the handshake response back.
        let response_len = match tunn.decapsulate(
            Some(client_addr.ip()),
            &recv_buf[..n],
            &mut out_buf,
        ) {
            TunnResult::WriteToNetwork(reply) => reply.len(),
            other => panic!("server handshake init decapsulate: {other:?}"),
        };
        server_socket
            .send_to(&out_buf[..response_len], client_addr)
            .await
            .expect("server send handshake response");

        // Now loop: receive one encrypted data packet from the
        // client, echo the decrypted app-bytes back through the
        // tunnel, then exit.
        //
        // We use the same synthetic-IPv4 framing the client's
        // `Connection::send` uses (documented in the crate README's
        // §Framing) so the responder emits a byte-stream the
        // client's `Connection::recv` can parse.
        loop {
            let (n, from) = server_socket
                .recv_from(&mut recv_buf)
                .await
                .expect("server recv data");
            if from != client_addr {
                continue;
            }
            match tunn.decapsulate(Some(from.ip()), &recv_buf[..n], &mut out_buf) {
                TunnResult::WriteToTunnelV4(payload, _)
                | TunnResult::WriteToTunnelV6(payload, _) => {
                    // Strip the client's 20-byte IPv4 header shim.
                    assert!(payload.len() >= 20, "payload shorter than IPv4 header");
                    let app_bytes = payload[20..].to_vec();

                    // Wrap the echo in the same synthetic header and
                    // encapsulate it back to the client.
                    let mut framed = vec![0u8; 20 + app_bytes.len()];
                    write_ipv4_header(&mut framed[..20], app_bytes.len());
                    framed[20..].copy_from_slice(&app_bytes);

                    let mut echo_ct = vec![0u8; 4096];
                    let echo_len = match tunn.encapsulate(&framed, &mut echo_ct) {
                        TunnResult::WriteToNetwork(b) => b.len(),
                        other => panic!("server encapsulate echo: {other:?}"),
                    };
                    server_socket
                        .send_to(&echo_ct[..echo_len], client_addr)
                        .await
                        .expect("server send echo");
                    return;
                }
                TunnResult::WriteToNetwork(reply) => {
                    // Post-handshake keepalive from the client — reply
                    // if boringtun asks us to, then keep waiting.
                    let reply = reply.to_vec();
                    server_socket
                        .send_to(&reply, from)
                        .await
                        .expect("server send keepalive reply");
                    continue;
                }
                TunnResult::Done => continue,
                TunnResult::Err(e) => panic!("server decapsulate: {e:?}"),
            }
        }
    });

    // Client side — build the cap-string identity from the server's
    // pubkey and dial via the provider.
    let identity = format!(
        "{WIREGUARD_URI_SCHEME_WITH_SLASHES}{}",
        base64_pubkey(&server_pubkey)
    );

    let dial = client_provider
        .dial(&identity, "roundtrip/0")
        .await
        .expect("provider declined the identity")
        .expect("provider dial failed");

    let payload: &[u8] = b"ADR-0025 S6 lives";
    dial.send(payload).await.expect("dial.send");

    let received = time::timeout(Duration::from_secs(15), dial.recv())
        .await
        .expect("recv timed out")
        .expect("dial.recv");
    assert_eq!(&received, payload, "roundtrip payload mismatch");

    dial.close().await;

    // Server task should complete after it echoes exactly one
    // payload; surface any panics inside the accept side.
    time::timeout(Duration::from_secs(15), server_task)
        .await
        .expect("server task timed out")
        .expect("server task panicked");
}

/// Local copy of the crate's private `write_ipv4_header` — the
/// responder side of the smoke test needs to emit the same framing
/// the client-side `Connection::send` uses. Kept minimal (no
/// checksum, no options) because boringtun's parser only reads
/// version + total-length + src-IP fields.
fn write_ipv4_header(dst: &mut [u8], payload_len: usize) {
    let total_len = u16::try_from(20 + payload_len).expect("payload fits in u16");
    dst[0] = 0x45; // Version=4, IHL=5
    dst[1] = 0;
    dst[2..4].copy_from_slice(&total_len.to_be_bytes());
    dst[4..6].copy_from_slice(&0u16.to_be_bytes());
    dst[6..8].copy_from_slice(&0u16.to_be_bytes());
    dst[8] = 64;
    dst[9] = 99;
    dst[10..12].copy_from_slice(&0u16.to_be_bytes());
    let zero = Ipv4Addr::UNSPECIFIED;
    dst[12..16].copy_from_slice(&zero.octets());
    dst[16..20].copy_from_slice(&zero.octets());
}

