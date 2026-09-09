//! `WasiHttpHooks` implementation that filters outbound HTTP
//! against a portable allowlist.
//!
//! Owned by `AdapterHostState` (so its lifetime matches the
//! store) and returned from `WasiHttpView::http()` as
//! `hooks: &mut self.http_hooks`. When
//! `AllowlistHooks::allowlist` is `None`, every request passes
//! through unchanged — mirroring the default hooks behaviour
//! wasmtime-wasi-http ships. When `Some(list)`, `send_request`
//! consults the list and returns `Error::HttpRequestDenied`
//! for any request whose `(scheme, host, port)` triple is not
//! present, before opening a socket.
//!
//! Companion to `wasmos_runtime_api::HttpAllowlist` and
//! `ExecutionContext::http_allowlist`. THWSP consumes this via
//! its N2 network-level enforcement path (see ADR-0003 in
//! tegmentum-health-wasm-security).

use std::future::Future;

use http::Request;
use wasmos_runtime_api::{HttpAllowlist, HttpAllowlistScheme};
use wasmtime_wasi_http::{Error, RequestOptions, Result as HttpResult, WasiBody, WasiHttpHooks};

/// Hooks impl that gates outbound HTTP on an allowlist.
///
/// `allowlist: None` — pass-through. Every request delegates
/// to `wasmtime_wasi_http::default_send_request`.
/// `allowlist: Some(list)` — reject anything not in `list`.
#[derive(Debug, Default)]
pub(crate) struct AllowlistHooks {
    pub(crate) allowlist: Option<HttpAllowlist>,
}

impl AllowlistHooks {
    #[must_use]
    pub(crate) fn new(allowlist: Option<HttpAllowlist>) -> Self {
        Self { allowlist }
    }

    fn is_permitted(&self, request: &Request<WasiBody>) -> bool {
        // No allowlist = pass everything (default behaviour).
        let Some(list) = &self.allowlist else {
            return true;
        };
        let uri = request.uri();
        let scheme = match uri.scheme_str() {
            Some("http") => HttpAllowlistScheme::Http,
            Some("https") => HttpAllowlistScheme::Https,
            _ => return false,
        };
        let host = match uri.host() {
            Some(h) => h,
            None => return false,
        };
        list.allows(scheme, host, uri.port_u16())
    }
}

impl WasiHttpHooks for AllowlistHooks {
    fn send_request(
        &mut self,
        request: Request<WasiBody>,
        options: Option<RequestOptions>,
        _fut: Box<dyn Future<Output = Result<(), Error>> + Send>,
    ) -> Box<
        dyn Future<
                Output = HttpResult<(
                    http::Response<WasiBody>,
                    Box<dyn Future<Output = Result<(), Error>> + Send>,
                )>,
            > + Send,
    > {
        if !self.is_permitted(&request) {
            // Deny before opening any socket. HttpRequestDenied
            // is the closest error variant wasmtime-wasi-http
            // ships for "the embedder refused this request";
            // guests see it as a wasi:http error code.
            return Box::new(async move { Err(Error::HttpRequestDenied) });
        }
        // Pass-through: delegate to the default sender exactly
        // as the crate's built-in impl does.
        Box::new(async move {
            use http_body_util::BodyExt;
            let (res, io) =
                wasmtime_wasi_http::default_send_request(request, options).await?;
            Ok((
                res.map(BodyExt::boxed_unsync),
                Box::new(io) as Box<dyn Future<Output = _> + Send>,
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_runtime_api::HttpHost;

    fn empty_body() -> WasiBody {
        use http_body_util::{BodyExt, Empty};
        Empty::<bytes::Bytes>::new().map_err(|_| unreachable!()).boxed_unsync()
    }

    fn req(uri: &str) -> Request<WasiBody> {
        Request::builder()
            .uri(uri)
            .body(empty_body())
            .unwrap()
    }

    #[test]
    fn pass_through_when_no_allowlist() {
        let hooks = AllowlistHooks::new(None);
        assert!(hooks.is_permitted(&req("https://any.example/path")));
    }

    #[test]
    fn deny_all_when_empty_allowlist() {
        let hooks = AllowlistHooks::new(Some(HttpAllowlist::deny_all()));
        assert!(!hooks.is_permitted(&req("https://any.example/path")));
    }

    #[test]
    fn allow_specific_host() {
        let list = HttpAllowlist::deny_all().with_host(HttpHost {
            scheme: HttpAllowlistScheme::Https,
            host: "terminology.example".to_string(),
            port: None,
        });
        let hooks = AllowlistHooks::new(Some(list));
        assert!(hooks.is_permitted(&req("https://terminology.example/foo")));
        assert!(!hooks.is_permitted(&req("https://evil.example/x")));
        // Scheme mismatch: HTTPS-only entry rejects HTTP.
        assert!(!hooks.is_permitted(&req("http://terminology.example/foo")));
    }

    #[test]
    fn port_pinning_when_specified() {
        let list = HttpAllowlist::deny_all().with_host(HttpHost {
            scheme: HttpAllowlistScheme::Https,
            host: "api.example".to_string(),
            port: Some(8443),
        });
        let hooks = AllowlistHooks::new(Some(list));
        assert!(hooks.is_permitted(&req("https://api.example:8443/x")));
        assert!(!hooks.is_permitted(&req("https://api.example:443/x")));
    }

    #[test]
    fn hostname_is_case_insensitive() {
        let list = HttpAllowlist::deny_all().with_host(HttpHost {
            scheme: HttpAllowlistScheme::Https,
            host: "Terminology.EXAMPLE".to_string(),
            port: None,
        });
        let hooks = AllowlistHooks::new(Some(list));
        assert!(hooks.is_permitted(&req("https://terminology.example/foo")));
    }
}
