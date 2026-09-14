//! Admin HTTP surface — a tiny blocking HTTP/1.1 server that exposes
//! `GET /healthz` and `GET /metrics`.
//!
//! Kept deliberately independent of `wasm-continuity-transport-http`:
//! that crate's `HttpServer::serve_one` is single-shot per bind and
//! knows only about `/handoff`. Rather than reshape it to multiplex
//! additional routes (which would leak into the transport's public
//! API — out of scope), the runner binds a second socket and serves
//! the operational endpoints there. Prometheus scrapers and Kubernetes
//! liveness/readiness probes hit this port; source workloads hit the
//! `/handoff` port.
//!
//! Wire shape is intentionally minimal:
//!
//! * Requests are HTTP/1.1, one connection per request, `Connection:
//!   close` on every response — no keep-alive bookkeeping.
//! * Only `GET` is answered; anything else returns `405`.
//! * Only `/healthz` and `/metrics` are recognised; anything else
//!   returns `404`.
//! * Request bodies are ignored (we drain but do not parse). A malicious
//!   client sending an enormous body will be capped at
//!   `ADMIN_READ_CAP_BYTES` before the connection is dropped.
//!
//! Concurrency: one thread per accepted connection, spawned unbounded.
//! For a scrape endpoint queried every 15-60 s that is fine; if you
//! find yourself abusing this as a general-purpose control plane,
//! swap it for `hyper` and cap the pool.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

use crate::metrics::Metrics;

/// Hard cap on how many bytes we will read from an admin request — the
/// request line + headers should never exceed this. Anything larger
/// gets its connection closed. 64 KiB is comfortably above real
/// browsers/scrapers and small enough that misuse cannot exhaust a
/// worker thread.
const ADMIN_READ_CAP_BYTES: usize = 64 * 1024;

/// Bound on how long a single admin request can take end to end. Well
/// above a normal Prometheus scrape (a few ms) but low enough that a
/// slow-loris client is bounded.
const ADMIN_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Bind `addr` and serve `/healthz` + `/metrics` forever. Blocks the
/// calling thread. Any bind failure is fatal to that thread; the runner
/// spawns this on a dedicated background thread and treats an early
/// exit as a signal to log-and-continue (the handoff loop must not go
/// down just because metrics did).
pub fn serve_forever(addr: SocketAddr, metrics: &Metrics) -> std::io::Result<()> {
    let listener = TcpListener::bind(addr)?;
    eprintln!("wasm-continuity-service-runner admin endpoint listening on http://{addr}");
    loop {
        let (stream, _peer) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) => {
                // Transient accept errors — log and continue rather than
                // panic the thread. A persistent failure will spam logs
                // but that's more useful than silent death.
                eprintln!("admin accept error: {e}");
                continue;
            }
        };
        let metrics = metrics.clone();
        std::thread::spawn(move || {
            if let Err(e) = handle_connection(stream, &metrics) {
                // Client disconnected mid-response, socket error, etc.
                // Not worth surfacing unless it becomes chronic.
                let _ = e;
            }
        });
    }
}

fn handle_connection(mut stream: TcpStream, metrics: &Metrics) -> std::io::Result<()> {
    stream.set_read_timeout(Some(ADMIN_REQUEST_TIMEOUT))?;
    stream.set_write_timeout(Some(ADMIN_REQUEST_TIMEOUT))?;

    // Bound the total bytes we'll read from the request — request line
    // plus headers plus any body preamble the client sent. We do not
    // parse or care about the body itself.
    let reader = BufReader::new((&stream).take(ADMIN_READ_CAP_BYTES as u64));
    let Some((method, path)) = parse_request_line(reader) else {
        return write_response(
            &mut stream,
            400,
            "Bad Request",
            "text/plain",
            b"bad request\n",
        );
    };

    if method != "GET" {
        return write_response(
            &mut stream,
            405,
            "Method Not Allowed",
            "text/plain",
            b"method not allowed\n",
        );
    }

    // Path may include a query string — strip it before matching.
    let path_only = path.split('?').next().unwrap_or(&path);
    match path_only {
        "/healthz" => write_response(
            &mut stream,
            200,
            "OK",
            "application/json",
            b"{\"status\":\"ok\"}\n",
        ),
        "/metrics" => {
            let body = metrics.render();
            // Prometheus text exposition format, per convention 0.0.4.
            write_response(
                &mut stream,
                200,
                "OK",
                "text/plain; version=0.0.4; charset=utf-8",
                body.as_bytes(),
            )
        }
        _ => write_response(&mut stream, 404, "Not Found", "text/plain", b"not found\n"),
    }
}

/// Parse the request line and drain headers, returning `(method, path)`.
/// Returns `None` if the request line is malformed.
fn parse_request_line<R: BufRead>(mut reader: R) -> Option<(String, String)> {
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).ok()? == 0 {
        return None;
    }
    let trimmed = request_line.trim_end_matches(['\r', '\n']);
    let mut parts = trimmed.split(' ');
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    // Version is present but we do not care.
    parts.next()?;

    // Drain headers until the blank line. We don't inspect them.
    loop {
        let mut header = String::new();
        let Ok(read) = reader.read_line(&mut header) else {
            break;
        };
        if read == 0 {
            break;
        }
        if header == "\r\n" || header == "\n" {
            break;
        }
        // ADMIN_READ_CAP_BYTES bounds total bytes read via the Take
        // wrapper the caller passed in.
    }

    Some((method, path))
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpStream;
    use std::time::Duration;

    /// Bind to an ephemeral port, spawn the admin server, and return
    /// the bound address. The server thread is detached — tests are
    /// short-lived and OS reclaims sockets at exit.
    fn start_admin(metrics: Metrics) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        std::thread::spawn(move || {
            let _ = serve_forever(addr, &metrics);
        });
        // Give the bind a moment. The bind happens synchronously inside
        // serve_forever, but the thread has to schedule first.
        std::thread::sleep(Duration::from_millis(50));
        addr
    }

    fn request(addr: SocketAddr, request: &str) -> String {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut body = String::new();
        stream.read_to_string(&mut body).unwrap();
        body
    }

    #[test]
    fn healthz_returns_json_ok() {
        let addr = start_admin(Metrics::new());
        let response = request(addr, "GET /healthz HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(response.contains("Content-Type: application/json"));
        assert!(response.ends_with("{\"status\":\"ok\"}\n"));
    }

    #[test]
    fn metrics_returns_prometheus_text() {
        let metrics = Metrics::new();
        metrics.record_persisted("wl-x", 1000);
        let addr = start_admin(metrics);
        let response = request(addr, "GET /metrics HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(response.contains("Content-Type: text/plain; version=0.0.4"));
        assert!(
            response.contains(r#"wasm_continuity_envelopes_persisted_total{workload_id="wl-x"} 1"#)
        );
    }

    #[test]
    fn unknown_path_returns_404() {
        let addr = start_admin(Metrics::new());
        let response = request(addr, "GET /whatever HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(response.starts_with("HTTP/1.1 404 Not Found\r\n"));
    }

    #[test]
    fn non_get_returns_405() {
        let addr = start_admin(Metrics::new());
        let response = request(
            addr,
            "POST /healthz HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n",
        );
        assert!(response.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"));
    }

    #[test]
    fn healthz_with_query_string_still_matches() {
        let addr = start_admin(Metrics::new());
        let response = request(addr, "GET /healthz?probe=1 HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
    }
}
