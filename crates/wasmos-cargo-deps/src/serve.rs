//! H-full slice 5+6 — persistent HTTP service exposing the
//! snapshot pipeline with bearer-token auth.
//!
//! Shape:
//! - `GET /health`     → 200 OK (unauthenticated; liveness probes)
//! - `POST /prepare`   → body is a Cargo.lock, returns the
//!                       parsed `DependencySnapshot` as JSON.
//!                       Bearer-token required.
//! - Every other route → 404.
//!
//! Hand-rolled HTTP/1.1 on `tokio::net::TcpListener` for the same
//! reason wasmos-exec-metrics does it: the shape is small enough
//! that a bare responder stays shorter than hyper boilerplate, and
//! operators can scrape the deps-service with any client without a
//! shared dep.
//!
//! Policy knobs on `ServePolicy`:
//! - `bearer_token`:     required for `/prepare`
//! - `max_body_bytes`:   caps the Cargo.lock size (default 1 MiB)
//! - `allow_registries`: when `Some`, every package's `source` must
//!   contain one of the listed substrings — rejects a snapshot that
//!   smuggles a third-party registry past the operator policy.
//!
//! No TLS — operators terminate at the ingress + ACL callers to a
//! known set. Same posture as the metrics scrape endpoint.

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

use crate::{snapshot_from_packages, DependencySnapshot, LockedPackage, parse_lockfile_bytes};

/// Policy knobs that govern what the service will accept.
#[derive(Debug, Clone)]
pub struct ServePolicy {
    /// Bearer token required for authenticated endpoints. Compared
    /// via constant-time equality (so request timing can't reveal
    /// per-byte matches).
    pub bearer_token: String,
    /// Max Cargo.lock body size the server will read. Keeps a
    /// malicious caller from streaming unbounded content.
    pub max_body_bytes: usize,
    /// When `Some`, every incoming package's `source` must contain
    /// one of these substrings. `None` disables the check (useful
    /// for a dev deploy against a local mirror).
    pub allow_registries: Option<Vec<String>>,
}

impl ServePolicy {
    /// Default: 1 MiB body cap + no registry allowlist. Caller MUST
    /// set a non-empty bearer token.
    pub fn new(bearer_token: impl Into<String>) -> Self {
        Self {
            bearer_token: bearer_token.into(),
            max_body_bytes: 1 * 1024 * 1024,
            allow_registries: None,
        }
    }

    pub fn with_max_body_bytes(mut self, n: usize) -> Self {
        self.max_body_bytes = n;
        self
    }

    pub fn with_allow_registries(mut self, list: Vec<String>) -> Self {
        self.allow_registries = Some(list);
        self
    }

    fn check_token(&self, header: Option<&str>) -> bool {
        let Some(h) = header else { return false };
        let Some(presented) = h.strip_prefix("Bearer ") else {
            return false;
        };
        constant_time_eq(presented.as_bytes(), self.bearer_token.as_bytes())
    }
}

/// Constant-time equality — avoids leaking match progress through
/// request-handling time.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut acc: u8 = 0;
    for i in 0..a.len() {
        acc |= a[i] ^ b[i];
    }
    acc == 0
}

/// Bind + spawn the service. Returns the bound address + a
/// shutdown-sender. Dropping the sender keeps the server running —
/// `send(())` cleanly stops it.
pub async fn bind_server(
    policy: ServePolicy,
    addr: SocketAddr,
) -> std::io::Result<(SocketAddr, oneshot::Sender<()>)> {
    assert!(
        !policy.bearer_token.is_empty(),
        "ServePolicy::bearer_token must be non-empty"
    );
    let listener = TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
    let policy = Arc::new(policy);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                accept = listener.accept() => {
                    match accept {
                        Ok((stream, _)) => {
                            let p = policy.clone();
                            tokio::spawn(async move {
                                if let Err(e) = handle(p, stream).await {
                                    tracing::debug!(error = %e, "deps-serve handler error");
                                }
                            });
                        }
                        Err(e) => {
                            tracing::debug!(error = %e, "deps-serve accept error");
                            break;
                        }
                    }
                }
            }
        }
    });

    Ok((bound, shutdown_tx))
}

async fn handle(policy: Arc<ServePolicy>, mut stream: TcpStream) -> std::io::Result<()> {
    // Read request headers (≤ 16 KiB).
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if find_header_terminator(&buf).is_some() {
            break;
        }
        if buf.len() > 16 * 1024 {
            return write_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                b"headers too large\n",
            )
            .await;
        }
    }
    let header_end = match find_header_terminator(&buf) {
        Some(i) => i + 4,
        None => {
            return write_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                b"malformed request\n",
            )
            .await;
        }
    };

    let header_text = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = header_text.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    let mut auth: Option<String> = None;
    let mut content_length: usize = 0;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim();
            let v = v.trim();
            if k.eq_ignore_ascii_case("authorization") {
                auth = Some(v.to_string());
            } else if k.eq_ignore_ascii_case("content-length") {
                content_length = v.parse().unwrap_or(0);
            }
        }
    }

    match (method, path) {
        ("GET", "/health") => {
            write_response(
                &mut stream,
                "200 OK",
                "text/plain; charset=utf-8",
                b"ok\n",
            )
            .await
        }
        ("POST", "/prepare") => {
            if !policy.check_token(auth.as_deref()) {
                return write_response(
                    &mut stream,
                    "401 Unauthorized",
                    "text/plain; charset=utf-8",
                    b"unauthorized\n",
                )
                .await;
            }
            if content_length == 0 {
                return write_response(
                    &mut stream,
                    "411 Length Required",
                    "text/plain; charset=utf-8",
                    b"Content-Length required\n",
                )
                .await;
            }
            if content_length > policy.max_body_bytes {
                return write_response(
                    &mut stream,
                    "413 Payload Too Large",
                    "text/plain; charset=utf-8",
                    b"payload exceeds max_body_bytes\n",
                )
                .await;
            }
            // Read the body: anything already after the header plus
            // whatever remains on the socket up to content_length.
            let mut body = buf[header_end..].to_vec();
            while body.len() < content_length {
                let n = stream.read(&mut tmp).await?;
                if n == 0 {
                    break;
                }
                body.extend_from_slice(&tmp[..n]);
                if body.len() > policy.max_body_bytes {
                    return write_response(
                        &mut stream,
                        "413 Payload Too Large",
                        "text/plain; charset=utf-8",
                        b"body exceeded max_body_bytes mid-stream\n",
                    )
                    .await;
                }
            }
            body.truncate(content_length);

            let packages = match parse_lockfile_bytes(&body) {
                Ok(ps) => ps,
                Err(e) => {
                    let msg = format!("lockfile parse: {e}\n");
                    return write_response(
                        &mut stream,
                        "400 Bad Request",
                        "text/plain; charset=utf-8",
                        msg.as_bytes(),
                    )
                    .await;
                }
            };

            if let Some(allow) = policy.allow_registries.as_deref() {
                if let Some(bad) = disallowed_source(&packages, allow) {
                    let msg = format!(
                        "package {}-{} source {:?} is not in the operator allow-list\n",
                        bad.name,
                        bad.version,
                        bad.source.as_deref().unwrap_or("<none>")
                    );
                    return write_response(
                        &mut stream,
                        "403 Forbidden",
                        "text/plain; charset=utf-8",
                        msg.as_bytes(),
                    )
                    .await;
                }
            }

            let snapshot: DependencySnapshot = snapshot_from_packages(packages);
            let body =
                serde_json::to_vec(&snapshot).unwrap_or_else(|_| b"{}".to_vec());
            write_response(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                &body,
            )
            .await
        }
        _ => {
            write_response(
                &mut stream,
                "404 Not Found",
                "text/plain; charset=utf-8",
                b"not found\n",
            )
            .await
        }
    }
}

fn find_header_terminator(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn disallowed_source<'a>(
    packages: &'a [LockedPackage],
    allow: &[String],
) -> Option<&'a LockedPackage> {
    for p in packages {
        let Some(src) = p.source.as_deref() else {
            continue;
        };
        if !allow.iter().any(|a| src.contains(a.as_str())) {
            return Some(p);
        }
    }
    None
}

async fn write_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn send_request(addr: SocketAddr, request: &str) -> String {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(request.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut s, &mut buf)
            .await
            .unwrap();
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn tiny_lockfile() -> &'static str {
        r#"version = 3

[[package]]
name = "a"
version = "0.1.0"
checksum = "aa"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "b"
version = "0.2.0"
checksum = "bb"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn health_endpoint_is_unauthenticated() {
        let policy = ServePolicy::new("secret-token");
        let (addr, shutdown) =
            bind_server(policy, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let resp = send_request(addr, "GET /health HTTP/1.1\r\nHost: x\r\n\r\n").await;
        assert!(resp.starts_with("HTTP/1.1 200 OK\r\n"), "{resp}");
        let _ = shutdown.send(());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prepare_requires_bearer_token() {
        let policy = ServePolicy::new("secret-token");
        let (addr, shutdown) =
            bind_server(policy, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let body = tiny_lockfile();
        let request = format!(
            "POST /prepare HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let resp = send_request(addr, &request).await;
        assert!(resp.starts_with("HTTP/1.1 401 Unauthorized\r\n"), "{resp}");
        let _ = shutdown.send(());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prepare_returns_snapshot_json_for_valid_lockfile() {
        let policy = ServePolicy::new("secret-token");
        let (addr, shutdown) =
            bind_server(policy, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let body = tiny_lockfile();
        let request = format!(
            "POST /prepare HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer secret-token\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let resp = send_request(addr, &request).await;
        assert!(resp.starts_with("HTTP/1.1 200 OK\r\n"), "{resp}");
        assert!(resp.contains("application/json"), "{resp}");
        // Response body carries the snapshot — pull it out past the
        // header terminator and parse.
        let body_start = resp.find("\r\n\r\n").unwrap() + 4;
        let snap: DependencySnapshot = serde_json::from_str(&resp[body_start..]).unwrap();
        assert_eq!(snap.packages.len(), 2);
        assert!(!snap.digest.is_empty());
        let _ = shutdown.send(());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prepare_rejects_oversized_body() {
        let policy = ServePolicy::new("secret-token").with_max_body_bytes(16);
        let (addr, shutdown) =
            bind_server(policy, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let body = tiny_lockfile(); // ~200 bytes, > 16
        let request = format!(
            "POST /prepare HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer secret-token\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let resp = send_request(addr, &request).await;
        assert!(resp.starts_with("HTTP/1.1 413 Payload Too Large\r\n"), "{resp}");
        let _ = shutdown.send(());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prepare_enforces_registry_allowlist() {
        let policy = ServePolicy::new("secret-token")
            .with_allow_registries(vec!["corporate-mirror.example".into()]);
        let (addr, shutdown) =
            bind_server(policy, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let body = tiny_lockfile(); // uses crates.io, not corporate-mirror
        let request = format!(
            "POST /prepare HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer secret-token\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let resp = send_request(addr, &request).await;
        assert!(resp.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{resp}");
        let _ = shutdown.send(());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prepare_rejects_malformed_lockfile() {
        let policy = ServePolicy::new("secret-token");
        let (addr, shutdown) =
            bind_server(policy, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let body = "this is not valid toml at all [[ x\n";
        let request = format!(
            "POST /prepare HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer secret-token\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let resp = send_request(addr, &request).await;
        assert!(resp.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{resp}");
        let _ = shutdown.send(());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unknown_path_returns_404() {
        let policy = ServePolicy::new("secret-token");
        let (addr, shutdown) =
            bind_server(policy, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let resp =
            send_request(addr, "GET /other HTTP/1.1\r\nHost: x\r\n\r\n").await;
        assert!(resp.starts_with("HTTP/1.1 404 Not Found\r\n"), "{resp}");
        let _ = shutdown.send(());
    }

    #[test]
    fn constant_time_eq_rejects_mismatched_lengths() {
        assert!(!constant_time_eq(b"a", b"ab"));
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
    }
}
