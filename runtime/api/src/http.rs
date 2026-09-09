//! Portable HTTP request/response shapes for the
//! [`crate::runtime::Instance::call_wasi_http_incoming_handler`]
//! surface.
//!
//! `wasi:http/proxy` components export
//! `wasi:http/incoming-handler.handle(request, response-outparam)`
//! and receive an incoming request through resource handles that
//! the adapter builds internally. Consumers of the wasmos API just
//! want a request in and a response out — no wasmtime resource
//! tables, no `WasiHttpView` bookkeeping.
//!
//! Both bodies are plain byte vectors, buffered end-to-end. This is
//! the right shape for the DICOMweb request/response sizes the
//! current inventory serves (single-instance transfers, JSON
//! metadata, multipart-related retrieves in the tens of MB). A
//! streaming variant lands when a workload needs GB-scale bodies —
//! not yet.
//!
//! Landed for orthanc-wasm's HTTP integration tests, which were
//! bypassing wasmos and driving `wasmtime_wasi_http` directly
//! because the api trait had no HTTP-serve entry point (only
//! [`crate::runtime::Instance::call_wasi_command`]).

use std::borrow::Cow;

/// Per-instance outbound-HTTP allowlist. Adapters that wire
/// `wasi:http/outgoing-handler` install a filter on
/// `WasiHttpHooks::send_request` (or equivalent) that rejects any
/// outbound request whose `(scheme, host, port)` tuple is not in
/// [`Self::hosts`]. A miss surfaces to the guest as an HTTP
/// protocol error, before opening a socket.
///
/// See [`crate::ExecutionContext::http_allowlist`] for the
/// per-instance carrier. This type lives in `http.rs` alongside
/// the incoming-request shape so the outbound + inbound HTTP
/// surface stays co-located.
#[derive(Debug, Clone, Default)]
pub struct HttpAllowlist {
    /// Allowed destinations. Empty list = deny-all outbound
    /// (any request fails at the hook). Add via
    /// [`Self::with_host`] or construct the vec directly.
    pub hosts: Vec<HttpHost>,
}

impl HttpAllowlist {
    /// Empty (deny-all) allowlist. Grant with [`Self::with_host`].
    #[must_use]
    pub fn deny_all() -> Self {
        Self::default()
    }

    /// Append one host entry. Builder-style; returns self.
    #[must_use]
    pub fn with_host(mut self, host: HttpHost) -> Self {
        self.hosts.push(host);
        self
    }

    /// True if `(scheme, host, port)` matches any entry. Exact
    /// match — hostname is compared case-insensitively, port must
    /// match when the entry pins one.
    #[must_use]
    pub fn allows(&self, scheme: HttpAllowlistScheme, host: &str, port: Option<u16>) -> bool {
        self.hosts.iter().any(|h| {
            h.scheme == scheme
                && h.host.eq_ignore_ascii_case(host)
                && (h.port.is_none() || h.port == port)
        })
    }
}

/// One allowed HTTP destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpHost {
    /// URI scheme the request must use to match.
    pub scheme: HttpAllowlistScheme,
    /// Hostname. Compared case-insensitively. No wildcards in v1;
    /// add a `wildcards: Vec<String>` field or a matcher enum
    /// when a real deployment needs them.
    pub host: String,
    /// Port to match. `None` matches any port for the scheme.
    pub port: Option<u16>,
}

/// URI scheme for [`HttpHost`]. HTTP/HTTPS only — wasi:http itself
/// doesn't dispatch other schemes.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum HttpAllowlistScheme {
    /// Plain HTTP.
    Http,
    /// TLS-wrapped HTTP.
    Https,
}

/// Per-instance outbound-socket allowlist for raw wasi:sockets
/// authority. Adapters that wire `wasi:sockets/*` install a
/// filter on `WasiCtxBuilder::socket_addr_check` (or the
/// equivalent) that rejects any connect/bind whose
/// `SocketAddr` is not in this list.
///
/// See [`crate::ExecutionContext::socket_allowlist`] for the
/// per-instance carrier. Companion to [`HttpAllowlist`] — the
/// two cover the two axes of outbound authority (HTTP-layer
/// host filter vs raw-socket address filter). Both are `None`
/// by default (adapter default behaviour applies); operators
/// opt into filtered access per-deployment.
#[derive(Debug, Clone, Default)]
pub struct SocketAllowlist {
    /// Allowed destinations. Empty list = deny-all outbound
    /// (any connect/bind fails at the check). Add via
    /// [`Self::with_addr`] or construct the vec directly.
    pub addrs: Vec<SocketAddrSpec>,
}

impl SocketAllowlist {
    /// Empty (deny-all) allowlist.
    #[must_use]
    pub fn deny_all() -> Self {
        Self::default()
    }

    /// Append one address entry. Builder-style.
    #[must_use]
    pub fn with_addr(mut self, addr: SocketAddrSpec) -> Self {
        self.addrs.push(addr);
        self
    }

    /// True when a connect/bind to `addr` is permitted.
    /// The check compares `(ip, port)` exactly — hostnames are
    /// out of scope (wasi:sockets accepts raw IP addresses, not
    /// hostnames; DNS lookup is a separate WASI capability).
    #[must_use]
    pub fn allows(&self, addr: std::net::SocketAddr) -> bool {
        self.addrs.iter().any(|a| a.matches(&addr))
    }
}

/// One allowed socket destination. Compared exactly on
/// `(ip, port)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocketAddrSpec {
    /// IP address the guest may connect to (or bind).
    pub ip: std::net::IpAddr,
    /// Port. `None` matches any port for the IP.
    pub port: Option<u16>,
}

impl SocketAddrSpec {
    fn matches(&self, addr: &std::net::SocketAddr) -> bool {
        addr.ip() == self.ip && (self.port.is_none() || self.port == Some(addr.port()))
    }
}

/// One HTTP request to hand to a wasi:http/proxy guest via
/// [`crate::runtime::Instance::call_wasi_http_incoming_handler`].
///
/// All fields are owned (`String` / `Vec<u8>`) rather than borrowed
/// so the request survives the async boundary into the adapter
/// without lifetime gymnastics on the caller side.
#[derive(Debug, Clone)]
pub struct HttpRequest {
    /// Uppercased HTTP method verb (`"GET"`, `"POST"`, `"PUT"`,
    /// `"DELETE"`, …). Case-insensitive on ingress but the adapter
    /// normalises before dispatch.
    pub method: String,
    /// Scheme the peer used (`"http"` or `"https"`). Passed to the
    /// guest via `Scheme::Http`/`Scheme::Https`; the guest may
    /// alter routing based on it. Defaults to `"http"` if empty.
    pub scheme: String,
    /// Authority — host[:port]. `None` skips the authority header;
    /// most wasi:http proxies still work but some URI parsers
    /// object.
    pub authority: Option<String>,
    /// Path plus optional query — everything after the authority.
    /// Must start with `/`. Example: `/studies/1.2.3?limit=10`.
    pub path_with_query: String,
    /// Header list. Duplicates preserved in order — some headers
    /// are legitimately multi-valued (`Set-Cookie`, `Accept`).
    /// Values are `Vec<u8>` because HTTP headers may contain
    /// non-UTF-8 bytes per RFC 9110 §5.5.
    pub headers: Vec<(String, Vec<u8>)>,
    /// Full request body, buffered.
    pub body: Vec<u8>,
}

impl HttpRequest {
    /// Convenience constructor for the common shape: a fully-formed
    /// URI (parsed into path/authority/scheme), a method, an
    /// optional body.
    ///
    /// URIs without a scheme default to `http`; without an authority
    /// leave `authority = None`. Malformed URIs (invalid UTF-8 in
    /// the path segments, missing path) fall back to `path = "/"`.
    pub fn get(uri: impl Into<String>) -> Self {
        Self::from_uri("GET", uri, Vec::new(), Vec::new())
    }

    /// GET with headers.
    pub fn get_with_headers(uri: impl Into<String>, headers: Vec<(String, Vec<u8>)>) -> Self {
        Self::from_uri("GET", uri, headers, Vec::new())
    }

    /// Method + URI + headers + body — the full explicit form.
    pub fn from_uri(
        method: impl Into<String>,
        uri: impl Into<String>,
        headers: Vec<(String, Vec<u8>)>,
        body: Vec<u8>,
    ) -> Self {
        let uri = uri.into();
        let (scheme, authority, path_with_query) = split_uri(&uri);
        Self {
            method: method.into(),
            scheme,
            authority,
            path_with_query,
            headers,
            body,
        }
    }
}

/// Guest's HTTP response, buffered end-to-end.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    /// HTTP status code (100..=599).
    pub status: u16,
    /// Response header list. Order preserved; duplicates preserved.
    pub headers: Vec<(String, Vec<u8>)>,
    /// Full response body — collected from the guest's output
    /// stream to EOF before returning.
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// Find the FIRST header matching `name` (case-insensitive) and
    /// return its value. `None` if absent.
    pub fn header(&self, name: &str) -> Option<Cow<'_, [u8]>> {
        for (k, v) in &self.headers {
            if k.eq_ignore_ascii_case(name) {
                return Some(Cow::Borrowed(v.as_slice()));
            }
        }
        None
    }

    /// Same as [`Self::header`] but decoded as UTF-8. Returns `None`
    /// for absent or non-UTF-8 values — most protocol headers are
    /// ASCII, so lossy decode isn't warranted here.
    pub fn header_str(&self, name: &str) -> Option<&str> {
        for (k, v) in &self.headers {
            if k.eq_ignore_ascii_case(name) {
                return std::str::from_utf8(v).ok();
            }
        }
        None
    }
}

/// Split a URI into (scheme, authority, path+query). Deliberately
/// naive — the `http` crate would parse this properly but pulling
/// that in as an api-crate dep is overkill for what a portable
/// request-shape needs. All three cases handled:
///   * `http://host:port/path?q=1` → ("http", Some("host:port"), "/path?q=1")
///   * `/path?q=1`                 → ("http", None,               "/path?q=1")
///   * `host:port/path`            → ("http", Some("host:port"),  "/path")
fn split_uri(uri: &str) -> (String, Option<String>, String) {
    // Scheme prefix.
    let (scheme, rest) = if let Some(idx) = uri.find("://") {
        (uri[..idx].to_string(), &uri[idx + 3..])
    } else {
        ("http".to_string(), uri)
    };
    // Path starts at the first `/` in `rest` — or, if `rest` starts
    // with `/`, the whole `rest` is path.
    let (authority, path_with_query) = if rest.starts_with('/') {
        (None, rest.to_string())
    } else if let Some(slash_idx) = rest.find('/') {
        (
            Some(rest[..slash_idx].to_string()),
            rest[slash_idx..].to_string(),
        )
    } else {
        // No path at all — legitimate for `OPTIONS *`, unusual
        // otherwise. Default the path to "/".
        (Some(rest.to_string()), "/".to_string())
    };
    (scheme, authority, path_with_query)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_uri_full() {
        let (s, a, p) = split_uri("http://127.0.0.1:8080/studies?limit=10");
        assert_eq!(s, "http");
        assert_eq!(a.as_deref(), Some("127.0.0.1:8080"));
        assert_eq!(p, "/studies?limit=10");
    }

    #[test]
    fn split_uri_path_only() {
        let (s, a, p) = split_uri("/studies");
        assert_eq!(s, "http");
        assert!(a.is_none());
        assert_eq!(p, "/studies");
    }

    #[test]
    fn split_uri_authority_only() {
        let (s, a, p) = split_uri("example.com");
        assert_eq!(s, "http");
        assert_eq!(a.as_deref(), Some("example.com"));
        assert_eq!(p, "/");
    }

    #[test]
    fn header_case_insensitive_lookup() {
        let resp = HttpResponse {
            status: 200,
            headers: vec![("Content-Type".into(), b"application/json".to_vec())],
            body: Vec::new(),
        };
        assert_eq!(resp.header_str("content-type"), Some("application/json"));
        assert_eq!(resp.header_str("CONTENT-TYPE"), Some("application/json"));
        assert_eq!(resp.header_str("missing"), None);
    }
}
