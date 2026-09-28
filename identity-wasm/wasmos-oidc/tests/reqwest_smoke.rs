//! Slice D.a smoke test — `ReqwestHttpClient` really transports a
//! GET across a real TCP loopback socket, hitting a tokio-served
//! mock endpoint.
//!
//! The whole file is `#[cfg(feature = "reqwest")]`-gated: without the
//! feature the test target compiles empty, so
//! `cargo test --workspace` (no features) doesn't fail on the missing
//! `ReqwestHttpClient` symbol.

#![cfg(feature = "reqwest")]

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use wasmos_oidc::{HttpClient, ReqwestHttpClient};

/// Fixed, well-formed discovery document. Bytes are echoed verbatim
/// by the mock server so the test's body-equality assertion is
/// tight.
const DISCOVERY_BODY: &str = concat!(
    "{",
    "\"issuer\":\"https://mock.example.test\",",
    "\"token_endpoint\":\"https://mock.example.test/oauth/token\",",
    "\"jwks_uri\":\"https://mock.example.test/.well-known/jwks.json\",",
    "\"response_types_supported\":[\"code\"],",
    "\"grant_types_supported\":[\"client_credentials\"],",
    "\"id_token_signing_alg_values_supported\":[\"EdDSA\"]",
    "}"
);

/// Bind an ephemeral TCP listener, spawn a one-shot handler that
/// serves the fixed discovery body over raw HTTP/1.1, then use
/// `ReqwestHttpClient` to fetch it. Assert status + body verbatim.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reqwest_client_transports_body_and_status() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");

    let server = tokio::spawn(async move {
        let (mut socket, _peer) = listener.accept().await.expect("accept");
        // Drain the request headers up to the first \r\n\r\n boundary.
        let mut acc = Vec::with_capacity(512);
        let mut buf = [0u8; 512];
        loop {
            let n = socket.read(&mut buf).await.expect("read");
            if n == 0 {
                break;
            }
            acc.extend_from_slice(&buf[..n]);
            if acc.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            DISCOVERY_BODY.len(),
            DISCOVERY_BODY
        );
        socket
            .write_all(response.as_bytes())
            .await
            .expect("write response");
        socket.flush().await.expect("flush");
        // Let the OS observe the peer closed cleanly.
        let _ = socket.shutdown().await;
    });

    let client = ReqwestHttpClient::with_timeout(Duration::from_secs(2));
    let url = format!("http://{addr}/.well-known/openid-configuration");
    let resp = client.get(&url).await.expect("http get");
    assert_eq!(resp.status, 200);
    assert_eq!(
        std::str::from_utf8(&resp.body).expect("utf8"),
        DISCOVERY_BODY
    );

    server.await.expect("server task");
}
