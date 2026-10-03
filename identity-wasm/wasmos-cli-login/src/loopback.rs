//! Loopback redirect listener — a single-shot HTTP/1.1 server
//! that accepts exactly one OIDC-callback request.
//!
//! Design §D5 scope hard-bounded:
//!
//! - one listener, one connection, one request, one terminal outcome
//! - only `GET /callback?... HTTP/1.1` recognized
//! - strict byte / query-param / timeout bounds
//! - 127.0.0.1-only bind (never 0.0.0.0)
//! - callback consumed exactly once; any second connection is dropped
//!
//! The parser deliberately does NOT accept chunking, bodies,
//! keep-alive, routing, or path dispatch. If any of those are ever
//! wanted, D5 has failed and this file is the wrong place to extend.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::timeout;
use url::Url;
use wasmos_oidc::{parse_redirect_callback, RedirectCallback, RedirectResponseError};

use crate::error::LoginError;

/// Protocol byte bounds — enforced in the parser.
const MAX_REQUEST_LINE_BYTES: usize = 8 * 1024;
const MAX_TOTAL_REQUEST_BYTES: usize = 16 * 1024;
const MAX_QUERY_PARAMS: usize = 32;

/// Per-connection read timeout. The outer login-flow timeout
/// bounds the whole dance; this one protects against a client
/// that opens a TCP connection then stalls.
const PER_CONN_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Minimal single-request HTML response body. Best-effort self-close.
///
/// Content-Length is computed from this body's actual length rather
/// than hardcoded — a hardcoded 180 drifted to 202 bytes and Safari
/// surfaced "cannot parse response" at the loopback callback (Cobalt
/// Campaign IX Slice 4 walk 2026-10-03). Keep the headers synthesised
/// from the body so they can never disagree.
const RESPONSE_BODY: &[u8] = b"<!doctype html><html><head><meta charset=\"utf-8\"><title>Signed in</title></head>\
<body><p>You can close this tab.</p>\
<script>setTimeout(function(){try{window.close()}catch(e){}},0)</script></body></html>";

fn response_bytes() -> Vec<u8> {
    let headers = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Connection: close\r\n\
         Content-Length: {}\r\n\
         \r\n",
        RESPONSE_BODY.len()
    );
    let mut out = Vec::with_capacity(headers.len() + RESPONSE_BODY.len());
    out.extend_from_slice(headers.as_bytes());
    out.extend_from_slice(RESPONSE_BODY);
    out
}

/// A bound loopback listener. The listener is tied to the local
/// port Tokio allocated; [`LoopbackListener::redirect_uri`] exposes
/// it so the caller can embed it in the authorization request.
///
/// Drop this listener and the OS releases the port.
pub(crate) struct LoopbackListener {
    listener: TcpListener,
    local_addr: SocketAddr,
}

impl LoopbackListener {
    /// Bind on `127.0.0.1:preferred_port`. `preferred_port = 0`
    /// requests an ephemeral port (recommended per RFC 8252 §7.3).
    pub(crate) async fn bind(preferred_port: u16) -> Result<Self, LoginError> {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), preferred_port);
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|e| LoginError::Bind(format!("{addr}: {e}")))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| LoginError::Bind(format!("local_addr: {e}")))?;
        Ok(Self {
            listener,
            local_addr,
        })
    }

    /// The redirect URI to hand to the OAuth client — always
    /// `http://127.0.0.1:<port>/callback`.
    pub(crate) fn redirect_uri(&self) -> String {
        format!("http://{}/callback", self.local_addr)
    }

    /// The bound local address.
    pub(crate) fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Wait up to `overall_timeout` for exactly one valid callback.
    /// Returns the parsed `RedirectCallback` (code + state) OR an
    /// error reflecting the first terminal condition.
    ///
    /// Semantics:
    /// - accept(1) blocks until the browser hits the loopback;
    ///   timeout surfaces as [`LoginError::Timeout`].
    /// - the first accepted connection is parsed; a well-formed
    ///   OIDC-callback `GET` is returned.
    /// - any second concurrent connection is immediately dropped
    ///   WITHOUT a response — the listener binds a single-shot
    ///   outcome.
    /// - after the single valid callback the listener is torn down
    ///   on drop; a replayed browser hit lands on a closed socket
    ///   (OS-level connection refused).
    pub(crate) async fn accept_one_callback(
        &self,
        overall_timeout: Duration,
    ) -> Result<RedirectCallback, LoginError> {
        let (mut stream, _peer) = timeout(overall_timeout, self.listener.accept())
            .await
            .map_err(|_| LoginError::Timeout(overall_timeout))?
            .map_err(|e| LoginError::Bind(format!("accept: {e}")))?;

        // Read bounded request bytes with the per-connection
        // read timeout.
        let mut buf = Vec::<u8>::with_capacity(1024);
        let read_fut = async {
            let mut tmp = [0u8; 1024];
            while buf.len() < MAX_TOTAL_REQUEST_BYTES {
                let n = stream
                    .read(&mut tmp)
                    .await
                    .map_err(|e| LoginError::Http(format!("read callback: {e}")))?;
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                // End-of-headers = CRLFCRLF. We only need the
                // request line + headers; GET callback has no body.
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Ok::<(), LoginError>(())
        };
        timeout(PER_CONN_READ_TIMEOUT, read_fut)
            .await
            .map_err(|_| LoginError::Timeout(PER_CONN_READ_TIMEOUT))??;

        if buf.len() > MAX_TOTAL_REQUEST_BYTES {
            return Err(LoginError::MalformedCallback(format!(
                "request too large (>{} bytes)",
                MAX_TOTAL_REQUEST_BYTES
            )));
        }

        // Parse out the request line → path+query.
        let path_and_query = parse_request_line(&buf)?;
        let callback = parse_callback_url(&path_and_query, self.local_addr.port())?;

        // Best-effort reply. If the write fails the dance already
        // succeeded protocol-wise — the user just doesn't see the
        // "you can close this tab" page.
        let _ = stream.write_all(&response_bytes()).await;
        let _ = stream.shutdown().await;

        Ok(callback)
    }
}

/// Extract `path?query` from an HTTP/1.1 request line.
/// Rejects anything that isn't a bounded `GET` on `/callback`.
fn parse_request_line(buf: &[u8]) -> Result<String, LoginError> {
    // Request-line ends at first CRLF.
    let eol = buf
        .windows(2)
        .position(|w| w == b"\r\n")
        .ok_or_else(|| LoginError::MalformedCallback("no CRLF after request line".into()))?;
    if eol > MAX_REQUEST_LINE_BYTES {
        return Err(LoginError::MalformedCallback(format!(
            "request line too long (>{} bytes)",
            MAX_REQUEST_LINE_BYTES
        )));
    }
    let line = std::str::from_utf8(&buf[..eol])
        .map_err(|_| LoginError::MalformedCallback("request line not UTF-8".into()))?;
    // Expect exactly "GET <path-and-query> HTTP/1.1" or /1.0.
    let mut parts = line.split(' ');
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("");
    if parts.next().is_some() {
        return Err(LoginError::MalformedCallback(
            "request line has extra tokens".into(),
        ));
    }
    if method != "GET" {
        return Err(LoginError::MalformedCallback(format!(
            "method `{method}` not allowed on loopback redirect listener"
        )));
    }
    if !(version == "HTTP/1.1" || version == "HTTP/1.0") {
        return Err(LoginError::MalformedCallback(format!(
            "HTTP version `{version}` not supported"
        )));
    }
    Ok(path.to_owned())
}

/// Parse the HTTP request's path-and-query against our one
/// recognised route (`/callback`), returning the OIDC callback
/// payload. All adversarial callback cases funnel through here —
/// their mapping to error variants is explicit so the e2e tests
/// can assert on them.
fn parse_callback_url(
    path_and_query: &str,
    local_port: u16,
) -> Result<RedirectCallback, LoginError> {
    // We require the request to target /callback. favicon.ico and
    // other noise (and probes) are rejected.
    let (path, query) = match path_and_query.split_once('?') {
        Some((p, q)) => (p, q),
        None => (path_and_query, ""),
    };
    if path != "/callback" {
        return Err(LoginError::MalformedCallback(format!(
            "unexpected path `{path}` on loopback redirect listener"
        )));
    }
    // Bound on the number of query params + total query length.
    if query.len() > 8 * 1024 {
        return Err(LoginError::MalformedCallback("query too long".into()));
    }
    let pairs: Vec<_> = query.split('&').filter(|s| !s.is_empty()).collect();
    if pairs.len() > MAX_QUERY_PARAMS {
        return Err(LoginError::MalformedCallback(format!(
            "too many query params (>{})",
            MAX_QUERY_PARAMS
        )));
    }

    // Build the absolute URL `wasmos-oidc::parse_redirect_callback`
    // expects, then delegate the OIDC-shape parsing to the shared
    // crate (code / state / error / error_description extraction).
    let absolute = format!("http://127.0.0.1:{local_port}{path_and_query}");
    let url = Url::parse(&absolute)
        .map_err(|e| LoginError::MalformedCallback(format!("url: {e}")))?;

    match parse_redirect_callback(&url) {
        Ok(cb) => Ok(cb),
        Err(RedirectResponseError::OAuthError(e)) => {
            // Preserve the AS's `error=` + optional description.
            let msg = match e.error_description {
                Some(d) => format!("{}: {}", e.error, d),
                None => e.error.clone(),
            };
            Err(LoginError::AsError(msg))
        }
        Err(RedirectResponseError::MissingCode) => {
            Err(LoginError::MalformedCallback(
                "callback missing both `code` and `error`".into(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_line_parses_simple_get() {
        let buf = b"GET /callback?code=abc&state=xyz HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
        let path = parse_request_line(buf).unwrap();
        assert_eq!(path, "/callback?code=abc&state=xyz");
    }

    #[test]
    fn request_line_rejects_post() {
        let buf = b"POST /callback HTTP/1.1\r\n\r\n";
        let err = parse_request_line(buf).unwrap_err();
        assert!(matches!(err, LoginError::MalformedCallback(_)), "{err:?}");
    }

    #[test]
    fn request_line_rejects_unknown_version() {
        let buf = b"GET /callback HTTP/2\r\n\r\n";
        let err = parse_request_line(buf).unwrap_err();
        assert!(matches!(err, LoginError::MalformedCallback(_)), "{err:?}");
    }

    #[test]
    fn callback_url_parses_code_and_state() {
        let cb = parse_callback_url("/callback?code=abc&state=xyz", 12345).unwrap();
        assert_eq!(cb.code, "abc");
        assert_eq!(cb.state.as_deref(), Some("xyz"));
    }

    #[test]
    fn callback_url_surfaces_as_error_variant() {
        let err =
            parse_callback_url("/callback?error=access_denied&state=xyz", 12345).unwrap_err();
        match err {
            LoginError::AsError(m) => assert!(m.contains("access_denied"), "{m}"),
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn callback_url_rejects_missing_both_code_and_error() {
        let err = parse_callback_url("/callback?state=xyz", 12345).unwrap_err();
        assert!(matches!(err, LoginError::MalformedCallback(_)), "{err:?}");
    }

    #[test]
    fn callback_url_rejects_unexpected_path() {
        let err = parse_callback_url("/favicon.ico", 12345).unwrap_err();
        assert!(matches!(err, LoginError::MalformedCallback(_)), "{err:?}");
    }

    #[test]
    fn callback_url_rejects_oversized_query() {
        let big = "a=".to_string() + &"x".repeat(9000);
        let err =
            parse_callback_url(&format!("/callback?{big}"), 12345).unwrap_err();
        assert!(matches!(err, LoginError::MalformedCallback(_)), "{err:?}");
    }

    #[test]
    fn callback_url_rejects_too_many_params() {
        // Build a query with 33 params.
        let mut q = String::new();
        for i in 0..33 {
            if i > 0 {
                q.push('&');
            }
            q.push_str(&format!("k{i}=v{i}"));
        }
        let err =
            parse_callback_url(&format!("/callback?{q}"), 12345).unwrap_err();
        assert!(matches!(err, LoginError::MalformedCallback(_)), "{err:?}");
    }
}
