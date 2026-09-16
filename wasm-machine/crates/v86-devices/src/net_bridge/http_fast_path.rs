//! wasi:http fast-path for guest plaintext HTTP traffic.
//!
//! When the guest opens a TCP connection to port 80 and the accumulated
//! bytes look like an HTTP/1.x request, the gateway can short-circuit
//! the full smoltcp → wasip3/wasip2 streaming proxy path and call
//! `wasi:http/outgoing-handler` directly.  This saves per-byte smoltcp
//! bookkeeping, avoids the per-chunk `block_on` loop, and issues a
//! single HTTP call instead of proxying raw TCP.
//!
//! ## Detection
//!
//! `detect` returns `Some(HttpRequest)` when:
//!   * The request starts with a recognised HTTP method word
//!     (GET / POST / HEAD / PUT / DELETE / OPTIONS / PATCH).
//!   * The request-line contains ` HTTP/1.` (HTTP/1.0 or HTTP/1.1).
//!   * The header block is terminated by `\r\n\r\n`.
//!
//! Any other byte sequence returns `None`, causing the gateway to fall
//! through to the normal streaming proxy.
//!
//! ## Execution
//!
//! `execute` reconstructs the full URL from the `Host:` header and the
//! request path, then calls `wstd::http::Client` inside a single
//! `block_on`.  The response is serialised as HTTP/1.1 with
//! `Content-Length` and `Connection: close` so the guest stack sees a
//! well-formed response without needing chunked transfer coding.
//!
//! Only compiled on `wasm32` — the non-wasm stub returns `None` so
//! unit tests on the host target compile and pass without wstd.
//!
//! ## Opt-out
//!
//! Set `V86_TCP_HTTP_FAST_PATH=0` to disable and route all port-80
//! traffic through the normal streaming proxy.

/// A minimal parsed HTTP/1.x request, sufficient to reconstruct the
/// upstream URL and forward headers.
#[derive(Debug)]
pub struct HttpRequest {
    pub method: String,
    /// Request path + query (e.g. `/index.html?foo=1`).
    pub path: String,
    /// `Host:` header value (e.g. `example.com` or `example.com:80`).
    pub host: String,
    /// All request headers as raw `Name: value` pairs (excludes the
    /// request-line and the trailing `\r\n\r\n`).
    pub headers: Vec<(String, String)>,
    /// Request body bytes (everything after `\r\n\r\n`).
    pub body: Vec<u8>,
}

/// Attempt to parse `bytes` as a complete HTTP/1.x request.
///
/// Returns `None` if:
/// - the bytes don't start with a recognised HTTP method, or
/// - the header block is not yet terminated (request incomplete), or
/// - any mandatory field (request-line, Host header) is missing.
pub fn detect(bytes: &[u8]) -> Option<HttpRequest> {
    // Fast reject: method check.
    const METHODS: &[&[u8]] = &[
        b"GET ", b"POST ", b"HEAD ", b"PUT ", b"DELETE ", b"OPTIONS ", b"PATCH ",
    ];
    if !METHODS.iter().any(|m| bytes.starts_with(m)) {
        return None;
    }

    // Locate the header/body split.
    let split_pos = bytes.windows(4).position(|w| w == b"\r\n\r\n")?;
    let header_block = &bytes[..split_pos];
    let body = bytes[split_pos + 4..].to_vec();

    // Parse request-line.
    let header_text = std::str::from_utf8(header_block).ok()?;
    let mut lines = header_text.lines();
    let request_line = lines.next()?;

    // `GET /path HTTP/1.1`
    if !request_line.contains(" HTTP/1.") {
        return None;
    }
    let mut parts = request_line.splitn(3, ' ');
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    // parts.next() is the HTTP version — we don't need it.

    // Parse headers into (name, value) pairs.
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut host = String::new();
    for line in lines {
        let (name, value) = line.split_once(':')?;
        let name = name.trim().to_string();
        let value = value.trim().to_string();
        if name.eq_ignore_ascii_case("Host") {
            host = value.clone();
        }
        headers.push((name, value));
    }

    if host.is_empty() {
        return None; // HTTP/1.1 requires Host; without it we can't build the URL.
    }

    Some(HttpRequest { method, path, host, headers, body })
}

/// Build the upstream URL from the parsed request.
///
/// Strips the port suffix from `Host` when it is `:80`, so the URL
/// reads `http://example.com/path` rather than
/// `http://example.com:80/path`.
pub fn request_url(req: &HttpRequest) -> String {
    let host = if let Some(h) = req.host.strip_suffix(":80") { h } else { &req.host };
    format!("http://{}{}", host, req.path)
}

/// Execute the HTTP fast-path: issue the request via
/// `wasi:http/outgoing-handler` and serialise the response as HTTP/1.1
/// bytes ready to feed into smoltcp's send buffer.
///
/// Returns `None` on any error — the caller should fall through to the
/// normal streaming proxy.
pub fn execute(req: &HttpRequest) -> Option<Vec<u8>> {
    #[cfg(target_arch = "wasm32")]
    {
        execute_wasm(req)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = req;
        None
    }
}

#[cfg(target_arch = "wasm32")]
fn execute_wasm(req: &HttpRequest) -> Option<Vec<u8>> {
    use wstd::http::{Body, BodyExt, Client, Method, Request};

    let url = request_url(req);
    eprintln!("tcp-gw: HTTP fast-path {} {}", req.method, url);

    let method = match req.method.as_str() {
        "GET" => Method::GET,
        "POST" => Method::POST,
        "HEAD" => Method::HEAD,
        "PUT" => Method::PUT,
        "DELETE" => Method::DELETE,
        "OPTIONS" => Method::OPTIONS,
        "PATCH" => Method::PATCH,
        other => {
            eprintln!("tcp-gw: HTTP fast-path unsupported method {}", other);
            return None;
        }
    };

    let uri: wstd::http::Uri = match url.parse() {
        Ok(u) => u,
        Err(e) => {
            eprintln!("tcp-gw: HTTP fast-path URI parse error: {}", e);
            return None;
        }
    };

    let body_bytes = req.body.clone();
    let result = wstd::runtime::block_on(async move {
        let client = Client::new();
        let mut builder = Request::builder().method(method).uri(uri);
        // Forward request headers, skipping hop-by-hop headers.
        for (name, value) in &req.headers {
            let nl = name.to_ascii_lowercase();
            if nl == "host"
                || nl == "connection"
                || nl == "proxy-connection"
                || nl == "keep-alive"
                || nl == "transfer-encoding"
            {
                continue;
            }
            builder = builder.header(name.as_str(), value.as_str());
        }
        let body = if body_bytes.is_empty() {
            Body::empty()
        } else {
            Body::from(body_bytes)
        };
        let http_req = builder
            .body(body)
            .map_err(|e| format!("build request: {e}"))?;

        let resp = client
            .send(http_req)
            .await
            .map_err(|e| format!("send: {e}"))?;

        let status = resp.status();
        let status_code = status.as_u16();
        let reason = status.canonical_reason().unwrap_or("Unknown");

        // Capture response headers before consuming the body.
        let mut resp_headers: Vec<(String, String)> = Vec::new();
        for (name, value) in resp.headers() {
            let n = name.as_str().to_string();
            let v = value.to_str().unwrap_or("").to_string();
            // Drop hop-by-hop headers; we'll add our own Connection/Content-Length.
            let nl = n.to_ascii_lowercase();
            if nl == "connection"
                || nl == "transfer-encoding"
                || nl == "keep-alive"
                || nl == "proxy-connection"
            {
                continue;
            }
            resp_headers.push((n, v));
        }

        let body = resp
            .into_body()
            .into_boxed_body()
            .collect()
            .await
            .map_err(|e| format!("collect body: {e}"))?;
        let body_bytes = body.to_bytes().to_vec();

        Ok::<_, String>((status_code, reason.to_string(), resp_headers, body_bytes))
    });

    match result {
        Ok((status_code, reason, resp_headers, body)) => {
            let response = serialise_response(status_code, &reason, &resp_headers, &body);
            eprintln!(
                "tcp-gw: HTTP fast-path {} → {} ({} bytes)",
                url,
                status_code,
                response.len()
            );
            Some(response)
        }
        Err(e) => {
            eprintln!("tcp-gw: HTTP fast-path error: {}", e);
            None
        }
    }
}

/// Serialise an HTTP/1.1 response as bytes.
///
/// Always uses `Connection: close` and an explicit `Content-Length`
/// so the guest TCP stack knows where the response ends without
/// needing chunked transfer coding or connection reuse.
pub fn serialise_response(
    status_code: u16,
    reason: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(128 + headers.len() * 32 + body.len());
    // Status line.
    out.extend_from_slice(
        format!("HTTP/1.1 {} {}\r\n", status_code, reason).as_bytes(),
    );
    // Forward response headers (already stripped of hop-by-hop).
    for (name, value) in headers {
        out.extend_from_slice(format!("{}: {}\r\n", name, value).as_bytes());
    }
    // Mandatory headers we control.
    out.extend_from_slice(
        format!("Content-Length: {}\r\n", body.len()).as_bytes(),
    );
    out.extend_from_slice(b"Connection: close\r\n");
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(body);
    out
}

// ---- Tests -----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_rejects_non_http() {
        assert!(detect(b"\x16\x03\x01hello").is_none()); // TLS ClientHello
        assert!(detect(b"CONNECT example.com:443 HTTP/1.1\r\n").is_none()); // CONNECT not in list
        assert!(detect(b"").is_none());
    }

    #[test]
    fn detect_rejects_incomplete_headers() {
        // Has a valid method but no \r\n\r\n yet.
        assert!(detect(b"GET /index.html HTTP/1.1\r\nHost: example.com\r\n").is_none());
    }

    #[test]
    fn detect_parses_get_request() {
        let raw = b"GET /index.html HTTP/1.1\r\nHost: example.com\r\nAccept: */*\r\n\r\n";
        let req = detect(raw).expect("should parse");
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/index.html");
        assert_eq!(req.host, "example.com");
        assert_eq!(req.body, b"");
        assert!(req.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("Accept")));
    }

    #[test]
    fn detect_parses_post_with_body() {
        let raw =
            b"POST /submit HTTP/1.1\r\nHost: api.example.com\r\nContent-Length: 5\r\n\r\nhello";
        let req = detect(raw).expect("should parse");
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/submit");
        assert_eq!(req.body, b"hello");
    }

    #[test]
    fn detect_requires_host_header() {
        let raw = b"GET /path HTTP/1.1\r\nAccept: */*\r\n\r\n";
        assert!(detect(raw).is_none());
    }

    #[test]
    fn detect_rejects_non_http1_version() {
        // HTTP/2 framing starts differently anyway, but guard the parser.
        let raw = b"GET /path HTTP/2\r\nHost: example.com\r\n\r\n";
        assert!(detect(raw).is_none());
    }

    #[test]
    fn request_url_strips_port_80() {
        let req = HttpRequest {
            method: "GET".into(),
            path: "/foo".into(),
            host: "example.com:80".into(),
            headers: vec![],
            body: vec![],
        };
        assert_eq!(request_url(&req), "http://example.com/foo");
    }

    #[test]
    fn request_url_keeps_non_80_port() {
        let req = HttpRequest {
            method: "GET".into(),
            path: "/".into(),
            host: "example.com:8080".into(),
            headers: vec![],
            body: vec![],
        };
        assert_eq!(request_url(&req), "http://example.com:8080/");
    }

    #[test]
    fn serialise_response_produces_valid_http() {
        let headers = vec![
            ("Content-Type".to_string(), "text/plain".to_string()),
        ];
        let body = b"hello world";
        let out = serialise_response(200, "OK", &headers, body);
        let s = std::str::from_utf8(&out).unwrap();
        assert!(s.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(s.contains("Content-Type: text/plain\r\n"));
        assert!(s.contains(&format!("Content-Length: {}\r\n", body.len())));
        assert!(s.contains("Connection: close\r\n"));
        assert!(s.ends_with("hello world"));
    }

    #[test]
    fn serialise_response_empty_body() {
        let out = serialise_response(204, "No Content", &[], b"");
        let s = std::str::from_utf8(&out).unwrap();
        assert!(s.contains("Content-Length: 0\r\n"));
        assert!(s.ends_with("\r\n\r\n"));
    }
}
