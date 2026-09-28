//! Slice F.a smoke test — `ReqwestJwtBearerEndpoint` really POSTs a
//! JWT-bearer assertion to a tokio-served mock token endpoint and
//! parses the JSON response into a Slice D [`AccessToken`].
//!
//! Same pattern as `wasmos-oidc/tests/reqwest_smoke.rs`: bind a
//! `TcpListener` on `127.0.0.1:0`, hand-write one HTTP/1.1 response,
//! assert the endpoint parsed status + body correctly.

#![cfg(feature = "reqwest")]

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use wasmos_workload_identity::{JwtBearerEndpoint, ReqwestJwtBearerEndpoint};

/// Fixed RFC 6749 §5.1 success payload the mock endpoint returns.
const TOKEN_BODY: &str = concat!(
    "{",
    "\"access_token\":\"opaque-bearer-abc123\",",
    "\"token_type\":\"Bearer\",",
    "\"expires_in\":3600,",
    "\"scope\":\"read write\"",
    "}"
);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reqwest_endpoint_exchanges_assertion_for_access_token() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");

    // One-shot server: read the full request (accept an arbitrary body
    // via Content-Length header parse), then reply with the fixed
    // token response.
    let server = tokio::spawn(async move {
        let (mut socket, _peer) = listener.accept().await.expect("accept");
        let mut acc = Vec::with_capacity(2048);
        let mut buf = [0u8; 1024];
        // Read until we see the header boundary, then drain any
        // announced Content-Length so the peer sees a clean turn.
        let mut headers_end = None;
        loop {
            let n = socket.read(&mut buf).await.expect("read");
            if n == 0 {
                break;
            }
            acc.extend_from_slice(&buf[..n]);
            if let Some(pos) = acc
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
            {
                headers_end = Some(pos + 4);
                break;
            }
        }
        // Best-effort: pull any advertised body chunk out of the
        // stream so the client's write flushes cleanly.
        if let Some(end) = headers_end {
            let headers = String::from_utf8_lossy(&acc[..end]);
            let mut content_length = 0usize;
            for line in headers.split("\r\n") {
                if let Some(rest) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    if let Ok(n) = rest.trim().parse::<usize>() {
                        content_length = n;
                    }
                }
            }
            let already = acc.len() - end;
            let remaining = content_length.saturating_sub(already);
            let mut drained = 0usize;
            while drained < remaining {
                let n = socket.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                drained += n;
            }
        }

        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            TOKEN_BODY.len(),
            TOKEN_BODY
        );
        socket
            .write_all(response.as_bytes())
            .await
            .expect("write response");
        socket.flush().await.expect("flush");
        let _ = socket.shutdown().await;
    });

    let token_endpoint = Url::parse(&format!("http://{addr}/oauth/token")).expect("url");
    let endpoint = ReqwestJwtBearerEndpoint::with_timeout(
        token_endpoint,
        Duration::from_secs(2),
    );

    // Assertion body is opaque to the endpoint (it's the caller's
    // signed JWT); the mock server accepts anything, so a stub string
    // suffices for the transport test.
    let scopes = vec!["read".to_string(), "write".to_string()];
    let token = endpoint
        .exchange(
            "stub.assertion.jwt",
            Some("cobalt-api"),
            &scopes,
        )
        .await
        .expect("exchange");

    assert_eq!(token.value.as_str(), "opaque-bearer-abc123");
    assert_eq!(token.audience.as_deref(), Some("cobalt-api"));
    assert_eq!(token.scopes, vec!["read".to_string(), "write".to_string()]);
    // expires_in = 3600 → expires_at is roughly now+3600.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let exp = token.expires_at.expect("expires_at");
    assert!(exp >= now + 3599 && exp <= now + 3601, "expected ~now+3600 (got {exp}, now {now})");

    server.await.expect("server task");
}
