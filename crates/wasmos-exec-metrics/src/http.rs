//! Minimal `/metrics` HTTP endpoint for a prometheus scrape.
//!
//! Hand-rolled HTTP/1.1 on `tokio::net::TcpListener` — the scrape
//! protocol is a single GET request-line + headers + body, well
//! within trivial-handler scope. Keeps the crate's dep surface
//! limited to `tokio` as advertised in `Cargo.toml`.
//!
//! Only `GET /metrics` is answered with the exposition text; every
//! other request returns 404. No TLS (operator terminates TLS at
//! the ingress + ACLs scrape sources to a known set — same posture
//! as every other prom exporter).
//!
//! The server runs until `shutdown` fires or the listener drops.

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use crate::Metrics;

/// Serve `/metrics` on `addr` until `shutdown` fires. Returns the
/// bound local address (handy when the caller passed `:0` for an
/// ephemeral port) + a shutdown trigger.
///
/// # Example
///
/// ```ignore
/// let m = std::sync::Arc::new(wasmos_exec_metrics::Metrics::new());
/// let (addr, shutdown) = wasmos_exec_metrics::http::bind_metrics(
///     m.clone(),
///     "127.0.0.1:0".parse().unwrap(),
/// ).await.unwrap();
/// // ... scrape http://addr/metrics ...
/// let _ = shutdown.send(());
/// ```
pub async fn bind_metrics(
    metrics: Arc<Metrics>,
    addr: SocketAddr,
) -> std::io::Result<(SocketAddr, oneshot::Sender<()>)> {
    let listener = TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                accept = listener.accept() => {
                    match accept {
                        Ok((stream, _)) => {
                            let m = metrics.clone();
                            tokio::spawn(async move {
                                if let Err(e) = handle(m, stream).await {
                                    tracing::debug!(error = %e, "metrics scrape handler error");
                                }
                            });
                        }
                        Err(e) => {
                            tracing::debug!(error = %e, "metrics listener accept error");
                            break;
                        }
                    }
                }
            }
        }
    });

    Ok((bound, shutdown_tx))
}

/// Fire-and-forget convenience: bind + hand back only the local addr.
/// For callers that want the serve task to live for the process
/// lifetime (shutdown-on-drop).
pub async fn serve_metrics(
    metrics: Arc<Metrics>,
    addr: SocketAddr,
) -> std::io::Result<SocketAddr> {
    let (bound, shutdown) = bind_metrics(metrics, addr).await?;
    // Leak the shutdown — the caller intentionally wants a
    // process-lifetime serve. Dropping would kill the loop.
    std::mem::forget(shutdown);
    Ok(bound)
}

async fn handle(
    metrics: Arc<Metrics>,
    mut stream: tokio::net::TcpStream,
) -> std::io::Result<()> {
    // Read the request headers. Scrapes send a tiny GET + a handful
    // of headers; cap at 8 KiB and refuse larger (defensive).
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if buf.len() > 8 * 1024 {
            let _ = write_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                b"request too large\n",
            )
            .await;
            return Ok(());
        }
    }

    // Only parse the request line; headers aren't needed for a GET.
    let request_line = buf
        .split(|&b| b == b'\n')
        .next()
        .map(|l| String::from_utf8_lossy(l).trim_end_matches('\r').to_string())
        .unwrap_or_default();

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    if method != "GET" {
        return write_response(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            b"method not allowed\n",
        )
        .await;
    }

    if path != "/metrics" {
        return write_response(
            &mut stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            b"not found\n",
        )
        .await;
    }

    let body = metrics.encode_prometheus().await;
    // Prometheus text exposition content-type (version 0.0.4 is the
    // widely-adopted baseline).
    write_response(
        &mut stream,
        "200 OK",
        "text/plain; version=0.0.4; charset=utf-8",
        body.as_bytes(),
    )
    .await
}

async fn write_response(
    stream: &mut tokio::net::TcpStream,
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
    use crate::NativeLabels;

    async fn scrape(addr: SocketAddr) -> String {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut buf = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut s, &mut buf)
            .await
            .unwrap();
        String::from_utf8(buf).unwrap()
    }

    #[tokio::test]
    async fn metrics_endpoint_returns_recorded_counters() {
        let m = Arc::new(Metrics::new());
        let labels = NativeLabels {
            provider: "mxc-bubblewrap".into(),
            backend: "bubblewrap".into(),
            workload_class: "cargo-build".into(),
        };
        m.record_native_job(&labels, "succeeded");
        m.record_native_job(&labels, "failed");

        let (addr, shutdown) = bind_metrics(m, "127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let body = scrape(addr).await;

        assert!(body.starts_with("HTTP/1.1 200 OK\r\n"), "body: {body}");
        assert!(body.contains("Content-Type: text/plain; version=0.0.4"));
        assert!(body.contains(
            r#"native_execution_jobs_total{provider="mxc-bubblewrap",backend="bubblewrap",workload_class="cargo-build",outcome="succeeded"} 1"#
        ));
        assert!(body.contains(
            r#"native_execution_jobs_total{provider="mxc-bubblewrap",backend="bubblewrap",workload_class="cargo-build",outcome="failed"} 1"#
        ));

        let _ = shutdown.send(());
    }

    #[tokio::test]
    async fn unknown_path_returns_404() {
        let m = Arc::new(Metrics::new());
        let (addr, shutdown) = bind_metrics(m, "127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET /other HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut buf = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut s, &mut buf)
            .await
            .unwrap();
        let body = String::from_utf8(buf).unwrap();
        assert!(body.starts_with("HTTP/1.1 404 Not Found\r\n"), "body: {body}");
        let _ = shutdown.send(());
    }

    #[tokio::test]
    async fn post_method_rejected() {
        let m = Arc::new(Metrics::new());
        let (addr, shutdown) = bind_metrics(m, "127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(b"POST /metrics HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        let mut buf = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut s, &mut buf)
            .await
            .unwrap();
        let body = String::from_utf8(buf).unwrap();
        assert!(
            body.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"),
            "body: {body}"
        );
        let _ = shutdown.send(());
    }
}
