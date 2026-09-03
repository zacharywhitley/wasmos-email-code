//! WasmOS reverse-proxy component.
//!
//! Forwards every incoming request to a configurable upstream. Reads
//! its configuration from guest env vars — the "application" is
//! literally three host flags:
//!
//! - `--env WASMOS_PROXY_UPSTREAM=http://host:port` (required),
//! - `--env WASMOS_PROXY_STRIP_PREFIX=/api` (optional),
//! - `--allow-outbound host:port` (recommended, otherwise every
//!   outbound is allowed and the host WARNs at startup).
//!
//! The component owns no network access on its own. The host's
//! wasi:http/outgoing-handler binding (linked via wasmtime-wasi-http's
//! `add_only_http_to_linker_async`) is the only outbound path; the
//! host's `MinimalHooks::send_request` is the only place the
//! allow-list is enforced.
//!
//! Not in scope for round 11 (deferred):
//! - retries / connection pooling / request coalescing (host handles).
//! - `X-Forwarded-For` peer-IP injection (peer IP isn't cleanly
//!   exposed inside a wasi:http/proxy guest; skip and revisit if
//!   round 12 needs it).
//! - HTTP/2 upstream negotiation (wasi:http hides the wire version).
//!
//! Build: `cargo build --release -p wasmos-app-proxy --target wasm32-wasip2`
//! Run recipe: see `demos/reverse-proxy/README.md`.

use axum::body::Body as AxumBody;
use axum::extract::Request as AxumRequest;
use axum::http::{HeaderMap, HeaderName, Response as AxumResponse, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::Router;

use wstd::http::body::Body as WstdBody;
use wstd::http::Client;

// The two env vars this component reads. Named `WASMOS_PROXY_*` to
// mark them clearly as component-specific config (not a wasi:cli or
// wasi:http convention). Missing `WASMOS_PROXY_UPSTREAM` is a soft
// error — every request returns a diagnostic 503 rather than the
// component panicking at instantiation. Rationale: a 503 with the
// name of the missing var in the body is discoverable via any curl
// against the running server, while a panic would show up only in
// the host's error log — worse operator UX for a config typo.
const ENV_UPSTREAM: &str = "WASMOS_PROXY_UPSTREAM";
const ENV_STRIP_PREFIX: &str = "WASMOS_PROXY_STRIP_PREFIX";

#[wstd_axum::http_server]
fn main() -> Router {
    // One fallback handler catches every path. Router's routing
    // machinery isn't doing any work here — the interesting logic is
    // upstream resolution + header/body forwarding. Going through
    // axum keeps the component shape identical to app-axum and
    // app-static so the three flavors share one "server component"
    // mental model.
    Router::new().fallback(proxy_handler)
}

/// Single request handler — reads upstream + prefix from env, builds
/// an outgoing URI, forwards headers/method/body via `wstd::http::Client`,
/// returns the upstream response verbatim (minus hop-by-hop headers).
async fn proxy_handler(req: AxumRequest) -> AxumResponse<AxumBody> {
    // Config load per-request. Cheap (`std::env::var` is a synchronous
    // wasi:cli/environment call the host serves from a table already
    // sitting in the ambient Store). Doing it here rather than caching
    // in a `once_cell` keeps the config path simple and gives the
    // clean diagnostic below when `WASMOS_PROXY_UPSTREAM` is missing.
    let upstream = match std::env::var(ENV_UPSTREAM) {
        Ok(s) if !s.is_empty() => s,
        _ => {
            return plain_response(
                StatusCode::SERVICE_UNAVAILABLE,
                format!(
                    "wasmos-app-proxy: env var {ENV_UPSTREAM} is not set. \
                     Launch the host with `--env {ENV_UPSTREAM}=http://host:port` \
                     (and `--allow-outbound host:port` to keep the host locked down).\n"
                ),
            );
        }
    };
    let strip_prefix = std::env::var(ENV_STRIP_PREFIX).ok().filter(|s| !s.is_empty());

    // Parse the upstream base URI. Rejecting a malformed base up
    // front — rather than letting it fail deep inside `Client::send`
    // — gives the operator a targeted 502 with the offending value.
    let base = match upstream.parse::<Uri>() {
        Ok(u) => u,
        Err(e) => {
            return plain_response(
                StatusCode::BAD_GATEWAY,
                format!(
                    "wasmos-app-proxy: {ENV_UPSTREAM}={upstream:?} is not a valid URI: {e}\n"
                ),
            );
        }
    };

    // Split the incoming request. We need `parts` for method / URI /
    // headers, and `body` to stream through into the outgoing body.
    let (parts, body) = req.into_parts();

    // Apply the optional prefix strip to the incoming path. If the
    // configured prefix is set and the incoming path doesn't carry
    // it, that's a 404 — the operator asked to only forward /$prefix
    // traffic, and this request isn't that.
    let incoming_pq = parts
        .uri
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| "/".to_string());
    let forwarded_pq = match strip_prefix.as_deref() {
        None => incoming_pq,
        Some(prefix) => match strip_path_prefix(&incoming_pq, prefix) {
            Some(s) => s,
            None => {
                return plain_response(
                    StatusCode::NOT_FOUND,
                    format!(
                        "wasmos-app-proxy: path {incoming_pq:?} does not start with strip-prefix {prefix:?}\n"
                    ),
                );
            }
        },
    };

    // Build the outbound URI by joining `base.scheme://base.authority`
    // with the (possibly-stripped) path+query. `base` may or may not
    // carry a trailing-slash-only path; we discard `base.path_and_query`
    // and use the incoming request's path+query verbatim (post-strip).
    let outbound_uri = match build_outbound_uri(&base, &forwarded_pq) {
        Ok(u) => u,
        Err(e) => {
            return plain_response(
                StatusCode::BAD_GATEWAY,
                format!("wasmos-app-proxy: building outbound URI: {e}\n"),
            );
        }
    };

    // Convert the incoming axum body into a wstd body without buffering.
    // `Body::from_http_body` wraps any `http_body::Body` impl (which
    // axum::body::Body is) as an outgoing wstd body — the runtime
    // forwards frames straight into the wasi:http outgoing-body
    // stream. No `body.collect().await` in this component; end-to-end
    // streaming is the round-11 target.
    let out_body = WstdBody::from_http_body(body);

    // Build the outbound request. We forward method verbatim,
    // headers minus hop-by-hop, and set Host = upstream authority
    // per RFC 7230.
    let mut builder = wstd::http::Request::builder()
        .method(parts.method.clone())
        .uri(outbound_uri.clone());
    // `headers_mut` returns None only if a preceding builder call
    // errored (invalid method / URI); both were freshly synthesized
    // above so this is unreachable on the happy path.
    //
    // NOTE: we intentionally do NOT set the `Host` header here.
    // `wasi:http/outgoing-handler` derives the authority from the
    // outgoing request's URI (set via `set_authority` inside wstd's
    // `try_into_outgoing`) and lists `host` in its default forbidden
    // headers — a manual `Host:` injection is rejected with
    // `wasi rejected header host: …`. The upstream sees the correct
    // Host regardless because the URI's authority IS the upstream.
    if let Some(hm) = builder.headers_mut() {
        copy_forwarded_headers(&parts.headers, hm);
    }
    let out_req = match builder.body(out_body) {
        Ok(r) => r,
        Err(e) => {
            return plain_response(
                StatusCode::BAD_GATEWAY,
                format!("wasmos-app-proxy: building outbound request: {e}\n"),
            );
        }
    };

    // Send. Errors surface as 502 — the CLI-supplied allow-list
    // denial arrives here as an `Err`, as does an upstream DNS
    // failure, connect refused, TLS handshake failure, etc.
    let client = Client::new();
    let upstream_resp = match client.send(out_req).await {
        Ok(r) => r,
        Err(e) => {
            return plain_response(
                StatusCode::BAD_GATEWAY,
                format!("wasmos-app-proxy: upstream request failed: {e}\n"),
            );
        }
    };

    // Build the axum response from the upstream response — status,
    // hop-by-hop-filtered headers, body-as-stream.
    let (upstream_parts, upstream_body) = upstream_resp.into_parts();
    let axum_body = AxumBody::new(upstream_body.into_boxed_body());
    let mut builder = AxumResponse::builder().status(upstream_parts.status);
    if let Some(hm) = builder.headers_mut() {
        copy_forwarded_headers(&upstream_parts.headers, hm);
    }
    builder
        .body(axum_body)
        .unwrap_or_else(|e| {
            plain_response(
                StatusCode::BAD_GATEWAY,
                format!("wasmos-app-proxy: building response: {e}\n"),
            )
        })
}

/// Build a `Uri` = `<base.scheme>://<base.authority><path_and_query>`.
///
/// Fails with a caller-facing message if the base lacks an authority
/// (a base like `example.com` alone parses to a scheme-less,
/// authority-less URI — nothing to route to). A missing scheme
/// defaults to `http` — matches curl's convention for `--proxy
/// host:port` so a bare `WASMOS_PROXY_UPSTREAM=127.0.0.1:9200`
/// works. Everything else surfaces as a stringified `http::Error`.
fn build_outbound_uri(base: &Uri, path_and_query: &str) -> Result<Uri, String> {
    let scheme = base
        .scheme()
        .cloned()
        .unwrap_or_else(|| http::uri::Scheme::HTTP);
    let authority = base
        .authority()
        .cloned()
        .ok_or_else(|| format!("upstream {base:?} is missing an authority (host[:port])"))?;
    Uri::builder()
        .scheme(scheme)
        .authority(authority)
        .path_and_query(path_and_query)
        .build()
        .map_err(|e| format!("{e}"))
}

/// Copy headers from `src` into `dst`, skipping the hop-by-hop set per
/// RFC 7230 §6.1 and anything named in the source's `Connection`
/// header.
///
/// A pure function so the unit tests can exercise it without a wasi
/// runtime; the guest-time call sites (request and response) both use
/// this helper so the filter is symmetric in both directions.
fn copy_forwarded_headers(src: &HeaderMap, dst: &mut HeaderMap) {
    // Names to strip on every request/response. The RFC 7230 §6.1
    // hop-by-hop list, plus `host` — `wasi:http/outgoing-handler`
    // sources Host from the outgoing request's URI authority and
    // includes `host` in its default forbidden-headers set, so
    // forwarding it verbatim (with either the client's original
    // Host or a manually-computed upstream Host) is rejected with a
    // `wasi rejected header host: …` error. Stripping it here makes
    // that impossible.
    const HOP_BY_HOP: &[&str] = &[
        "connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailers",
        "transfer-encoding",
        "upgrade",
        "host",
    ];

    // First, collect the extra hop-by-hop names named by the source's
    // Connection header. Per RFC, any token in Connection: is itself
    // a hop-by-hop header for this connection and must be stripped.
    let mut extra_hop: Vec<HeaderName> = Vec::new();
    if let Some(conn) = src.get("connection") {
        if let Ok(s) = conn.to_str() {
            for tok in s.split(',') {
                let tok = tok.trim();
                if tok.is_empty() {
                    continue;
                }
                if let Ok(name) = HeaderName::from_bytes(tok.as_bytes()) {
                    extra_hop.push(name);
                }
            }
        }
    }

    for (name, value) in src.iter() {
        let name_str = name.as_str();
        if HOP_BY_HOP.iter().any(|h| h.eq_ignore_ascii_case(name_str)) {
            continue;
        }
        if extra_hop.iter().any(|h| h == name) {
            continue;
        }
        // `append` keeps multi-valued headers intact (Set-Cookie is
        // the classic case). `insert` would collapse repeats — wrong
        // shape for a proxy.
        dst.append(name.clone(), value.clone());
    }
}

/// Strip `prefix` from the front of `path_and_query`, returning
/// `Some(remaining)` if the prefix matched or `None` if not.
///
/// Behavior:
///
/// - `strip_path_prefix("/api/users?x=1", "/api")` → `Some("/users?x=1")`.
/// - `strip_path_prefix("/api", "/api")` → `Some("/")` (prefix
///   exactly matches; leave a leading `/`).
/// - `strip_path_prefix("/apiv2/users", "/api")` → `None` (prefix
///   match must be at a `/` or end-of-path boundary — a bare
///   `starts_with` would over-match).
/// - `strip_path_prefix("/users", "/api")` → `None`.
///
/// The `?query` portion of the input is preserved on the returned
/// tail; the prefix is understood as a path-only string.
fn strip_path_prefix(path_and_query: &str, prefix: &str) -> Option<String> {
    // Split path from query so the prefix match only inspects the
    // path portion. Query re-attaches unchanged.
    let (path, query) = match path_and_query.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path_and_query, None),
    };
    // Normalize the prefix to strip a trailing `/` (except for the
    // "root" prefix `/` itself — but that's a no-op configuration and
    // we don't need to special-case it here since the caller filters
    // out empty prefixes). Normalization makes the "boundary must be
    // `/` or end-of-path" check work symmetrically for `/api` and
    // `/api/`; without it, prefix `/api/` would over-strip and
    // produce `users` instead of `/users`.
    let normalized = prefix.strip_suffix('/').unwrap_or(prefix);
    let rest = path.strip_prefix(normalized)?;
    // Enforce boundary: the char right after the prefix must be `/`
    // or end-of-string. Rejects `/api` matching `/apiv2`.
    if !rest.is_empty() && !rest.starts_with('/') {
        return None;
    }
    // `rest` is either empty (exact match — forward `/`) or begins
    // with `/` (which is the valid origin-form path). No manual
    // slash-prefixing needed once normalization has been applied.
    let new_path = if rest.is_empty() { "/" } else { rest };
    Some(match query {
        Some(q) => format!("{new_path}?{q}"),
        None => new_path.to_string(),
    })
}

/// Small helper — plain-text response with the given status + body.
/// Used for the "config missing" and "upstream failed" paths so the
/// operator gets a diagnostic message on stdout via curl.
fn plain_response(status: StatusCode, body: String) -> AxumResponse<AxumBody> {
    (
        status,
        [("content-type", "text/plain; charset=utf-8")],
        body,
    )
        .into_response()
}

// ---------------------------------------------------------------------
// Unit tests — pure functions only. Filesystem/network tests aren't
// feasible in `cargo test` on the host (no wasi:http host to serve
// the outbound leg); those live in `demos/reverse-proxy/smoke.sh`.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    // -- strip_path_prefix ---------------------------------------------

    #[test]
    fn strip_prefix_happy_path() {
        assert_eq!(
            strip_path_prefix("/api/users", "/api").as_deref(),
            Some("/users")
        );
    }

    #[test]
    fn strip_prefix_preserves_query_string() {
        // Query survives verbatim on the tail; the prefix inspection
        // only looks at the path portion.
        assert_eq!(
            strip_path_prefix("/api/users?limit=10", "/api").as_deref(),
            Some("/users?limit=10")
        );
    }

    #[test]
    fn strip_prefix_exact_match_returns_root() {
        // Incoming path is exactly the prefix — the tail is empty, so
        // we forward `/`. Otherwise we'd send an empty path to the
        // upstream, which most HTTP servers reject.
        assert_eq!(strip_path_prefix("/api", "/api").as_deref(), Some("/"));
    }

    #[test]
    fn strip_prefix_exact_match_with_query_returns_root_with_query() {
        assert_eq!(
            strip_path_prefix("/api?x=1", "/api").as_deref(),
            Some("/?x=1")
        );
    }

    #[test]
    fn strip_prefix_no_match_returns_none() {
        assert!(strip_path_prefix("/users", "/api").is_none());
    }

    #[test]
    fn strip_prefix_prefix_boundary_enforced() {
        // `/apiv2` shares the first 4 bytes with `/api` but has a
        // different path segment — must NOT match, or we'd
        // over-forward.
        assert!(strip_path_prefix("/apiv2/users", "/api").is_none());
    }

    #[test]
    fn strip_prefix_trailing_slash_prefix_ok() {
        // A trailing-slash prefix is treated literally — `/api/` on
        // `/api/users` matches and leaves `users` (which we then
        // re-prefix with `/`).
        assert_eq!(
            strip_path_prefix("/api/users", "/api/").as_deref(),
            Some("/users")
        );
    }

    // -- copy_forwarded_headers ----------------------------------------

    fn map(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.append(
                HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        m
    }

    fn to_pairs(m: &HeaderMap) -> Vec<(String, String)> {
        m.iter()
            .map(|(n, v)| (n.as_str().to_string(), v.to_str().unwrap().to_string()))
            .collect()
    }

    #[test]
    fn hop_by_hop_headers_stripped() {
        // The RFC 7230 hop-by-hop set must NOT survive the proxy hop;
        // preserving Connection or TE would leak the client's
        // connection-level intent into the upstream conversation.
        // `host` is included in the strip set too — wasi:http
        // reconstructs it from the outgoing URI authority and
        // rejects a manually-set `Host` with a forbidden-header
        // error.
        let src = map(&[
            ("connection", "close"),
            ("keep-alive", "timeout=5"),
            ("proxy-authenticate", "Basic"),
            ("proxy-authorization", "Bearer xyz"),
            ("te", "trailers"),
            ("trailers", "Expires"),
            ("transfer-encoding", "chunked"),
            ("upgrade", "websocket"),
            ("host", "example.com"),
            ("x-custom", "keep-me"),
        ]);
        let mut dst = HeaderMap::new();
        copy_forwarded_headers(&src, &mut dst);
        let out = to_pairs(&dst);
        // Only the non-hop-by-hop header survives.
        assert_eq!(out, vec![("x-custom".into(), "keep-me".into())]);
    }

    #[test]
    fn connection_header_names_stripped() {
        // Per RFC 7230, any token named in `Connection:` is itself a
        // hop-by-hop header — the proxy must strip it from the
        // forwarded set even though it isn't in the standard list.
        let src = map(&[
            ("connection", "close, x-request-scoped"),
            ("x-request-scoped", "should-strip"),
            ("x-keep", "keep-me"),
        ]);
        let mut dst = HeaderMap::new();
        copy_forwarded_headers(&src, &mut dst);
        let out = to_pairs(&dst);
        // Neither `connection` (standard hop-by-hop) nor
        // `x-request-scoped` (named in Connection:) survives; only
        // `x-keep` passes through.
        assert_eq!(out, vec![("x-keep".into(), "keep-me".into())]);
    }

    #[test]
    fn regular_headers_preserved() {
        // Straight pass-through case. Multiple values on the same
        // header name must NOT collapse — a Set-Cookie: A + Set-Cookie:
        // B pair goes out as two headers, not one comma-joined value.
        let src = map(&[
            ("content-type", "application/json"),
            ("x-request-id", "abc"),
            ("set-cookie", "a=1"),
            ("set-cookie", "b=2"),
        ]);
        let mut dst = HeaderMap::new();
        copy_forwarded_headers(&src, &mut dst);
        let out = to_pairs(&dst);
        assert!(out.contains(&("content-type".into(), "application/json".into())));
        assert!(out.contains(&("x-request-id".into(), "abc".into())));
        assert!(out.contains(&("set-cookie".into(), "a=1".into())));
        assert!(out.contains(&("set-cookie".into(), "b=2".into())));
        assert_eq!(out.len(), 4);
    }

    #[test]
    fn connection_header_case_insensitive() {
        // Header names are canonicalized to lowercase inside HeaderMap,
        // but the value we split ("KeepMe") is user-controlled; the
        // HeaderName parser lowercases it, then matches. Pin the
        // behavior so a mixed-case Connection value still strips.
        let src = map(&[
            ("connection", "KeepMe"),
            ("keepme", "should-strip"),
            ("survive", "yes"),
        ]);
        let mut dst = HeaderMap::new();
        copy_forwarded_headers(&src, &mut dst);
        let out = to_pairs(&dst);
        assert_eq!(out, vec![("survive".into(), "yes".into())]);
    }

    #[test]
    fn empty_source_yields_empty_dest() {
        let mut dst = HeaderMap::new();
        copy_forwarded_headers(&HeaderMap::new(), &mut dst);
        assert!(dst.is_empty());
    }
}
