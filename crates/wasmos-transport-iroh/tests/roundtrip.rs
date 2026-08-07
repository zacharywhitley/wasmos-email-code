//! Smoke test — ADR-0025 §Rollout S2, definition-of-done.
//!
//! Native-only: `#[cfg(not(target_family = "wasm"))]` at the file
//! head. The wasm equivalent lives at `tests/browser_roundtrip.rs`
//! (ADR-0025 §Rollout S5). The native test binds real UDP sockets
//! on loopback and drives them from a multi-thread tokio runtime —
//! neither shape has meaning on `wasm32-unknown-unknown`, and
//! iroh's `address_lookup::MemoryLookup` / `endpoint::presets::
//! Minimal` are not exported on the wasm cfg. Without this file-
//! head gate, `cargo check --target wasm32-unknown-unknown --tests`
//! trips on wasm-side compilation of the tokio + MemoryLookup
//! references.
//!
//! Spins up two iroh endpoints in the same process, shares a
//! `MemoryLookup` between them so address discovery does not hit
//! the n0 DNS / DERP mesh, has one dial the other by cap-string
//! `iroh://<endpoint-id>`, and asserts a byte roundtrip through the
//! runtime-side [`Connection`] trait.
//!
//! Marked `#[ignore]` by default so the workspace test walk does
//! not require loopback UDP. Run explicitly with:
//!
//! ```text
//! cd crates/wasmos-transport-iroh
//! cargo test --test roundtrip -- --ignored --nocapture
//! ```
//!
//! [`Connection`]: wasmos_runtime::host_network::Connection

#![cfg(not(target_family = "wasm"))]

use std::time::Duration;

use iroh::{
    address_lookup::MemoryLookup,
    endpoint::presets,
    Endpoint,
};
// `Connection`'s trait methods (`send` / `recv` / `close`) are
// callable directly on the returned `BoxConnection` — the trait
// object's vtable handles dispatch without the trait needing to be
// in scope. Only `TransportProvider::dial` requires the import.
use wasmos_runtime::host_network::TransportProvider;
use wasmos_transport_iroh::IrohTransportProvider;

const TEST_ALPN: &[u8] = b"wasmos-transport-iroh/roundtrip/0";

/// End-to-end: client dials server by `iroh://<endpoint-id>`,
/// server echoes one message, client asserts the roundtrip and
/// tears down cleanly.
///
/// Ignored by default — this test binds real UDP sockets on
/// loopback (no external network / DERP), which is fine for local
/// runs but not something CI should pay for on every workspace
/// check. Run explicitly with `--ignored`.
///
/// # Protocol shape
///
/// The client sends one payload and then reads until it has as
/// many bytes back as it sent. The server accepts one bi-stream,
/// reads one chunk, echoes it, and finishes the send half. We
/// deliberately do NOT use half-close-signals-FIN + `read_to_end`
/// on the server: the runtime-side `Connection::close` is a full
/// connection close (queues QUIC-level `CONNECTION_CLOSE`), so
/// there is no way to half-close-and-still-recv through the WIT
/// surface. A short fixed-chunk protocol keeps the smoke test
/// free of that limitation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "spins up two real iroh endpoints on loopback; run via `cargo test --test roundtrip -- --ignored`"]
async fn dial_by_identity_roundtrips_bytes() {
    // Shared address-lookup so neither endpoint needs the n0 DNS
    // service or a DERP relay to resolve the peer.
    let disco = MemoryLookup::new();

    // Server endpoint — advertises the test ALPN and accepts
    // inbound streams for it.
    let server = Endpoint::builder(presets::Minimal)
        .address_lookup(disco.clone())
        .alpns(vec![TEST_ALPN.to_vec()])
        .bind()
        .await
        .expect("bind server endpoint");

    // Client endpoint — no ALPNs needed (client only dials).
    let client = Endpoint::builder(presets::Minimal)
        .address_lookup(disco.clone())
        .bind()
        .await
        .expect("bind client endpoint");

    // Both sides seed the shared lookup so `connect(endpoint_id, alpn)`
    // resolves without hitting real DNS.
    disco.add_endpoint_info(server.addr());
    disco.add_endpoint_info(client.addr());

    let server_id = server.id();
    let payload: &[u8] = b"ADR-0025 S2 lives";

    // Spawn the server side: accept one inbound stream, read one
    // chunk, echo it, finish. Do NOT wait on `connection.closed()`
    // — the client drives the tear-down via its `close()` call and
    // we don't want the server task blocking on peer semantics the
    // smoke test isn't asserting on.
    let server_task = tokio::spawn(async move {
        let incoming = server
            .accept()
            .await
            .expect("server accept: endpoint closed early");
        let conn = incoming.await.expect("server accept: connecting failed");
        let (mut send, mut recv) = conn
            .accept_bi()
            .await
            .expect("server accept_bi");
        let mut buf = vec![0u8; 4096];
        let n = recv
            .read(&mut buf)
            .await
            .expect("server recv.read")
            .expect("server recv.read: peer finished before sending");
        send.write_all(&buf[..n])
            .await
            .expect("server write_all");
        send.finish().expect("server finish");
        // Give the peer a moment to drain the echo before dropping
        // the connection. In practice the runtime's `recv` reads it
        // out of the socket buffer well before the drop takes
        // effect, but this is belt-and-braces for the smoke test.
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(conn);
        server.close().await;
    });

    // Client side: build the provider around a plain endpoint (we
    // could have used `IrohTransportProvider::new(client)` and then
    // used its endpoint accessor to seed the disco, but the current
    // shape mirrors how a bootstrap-time embedder wires it: build
    // the endpoint however you want, then hand it in).
    let provider = IrohTransportProvider::new(client);
    let identity = format!("iroh://{server_id}");

    let dial = provider
        .dial(&identity, std::str::from_utf8(TEST_ALPN).unwrap())
        .await
        .expect("provider declined the identity")
        .expect("provider dial failed");

    dial.send(payload).await.expect("dial.send");

    // Loop on recv until we've collected the payload's worth of
    // bytes back. Chunk boundaries are provider-defined per
    // ADR-0025's WIT docstring, so we can't assume the whole
    // payload arrives in one chunk.
    let mut received: Vec<u8> = Vec::new();
    let read_all = async {
        while received.len() < payload.len() {
            match dial.recv().await {
                Ok(chunk) => received.extend_from_slice(&chunk),
                Err(_) => break,
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(15), read_all)
        .await
        .expect("recv timed out");

    assert_eq!(&received, payload, "roundtrip payload mismatch");

    // Full connection close: signals both FIN + QUIC-level
    // CONNECTION_CLOSE so the server task's `drop(conn)` sees a
    // cleanly-terminated peer.
    dial.close().await;

    // Wait for the server task to finish cleanly — surfaces any
    // panics from the accept side.
    tokio::time::timeout(Duration::from_secs(15), server_task)
        .await
        .expect("server task timed out")
        .expect("server task panicked");
}
