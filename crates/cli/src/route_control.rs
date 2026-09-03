//! Route-control plane for `wasmos http serve --routes ... --route-control`.
//!
//! A second hyper HTTP/1 listener whose sole job is to mutate the live
//! [`SharedRouteTable`](crate::router::SharedRouteTable) that the app
//! listener resolves against. Every mutating request takes a brief
//! write lock; the dispatch path only ever takes a read lock and drops
//! it before entering wasmtime (see `serve::ProxyDispatch::handle_inner`).
//!
//! # Wire shape
//!
//! All bodies are JSON. Errors return `{ "error": "..." }` with:
//!   * `400` for malformed input / validation failure
//!   * `404` for unknown component-name / route-index
//!   * `409` for "would leave the table inconsistent" (e.g. removing a
//!     component still referenced by a route or the default)
//!
//! ## Endpoints
//!
//!   * `GET  /router`                    → full snapshot, same shape as
//!                                         [`RouteTable::snapshot`]
//!   * `GET  /router/components`         → `{ "components": [...] }`
//!   * `POST /router/components`         → body `{ "name":"...", "path":"..." }`;
//!                                         relative paths resolve against
//!                                         the `--routes` file's dir. 201 on
//!                                         success, 409 on duplicate name,
//!                                         400 on load failure.
//!   * `DEL  /router/components/<name>`  → 204 on success, 404 if unknown,
//!                                         409 if still referenced.
//!   * `GET  /router/routes`             → `{ "routes": [...] }` with each
//!                                         entry carrying its `index` and
//!                                         `priority`.
//!   * `POST /router/routes`             → body `{ "match":"prefix|host|host+prefix|glob",
//!                                                 "prefix"?:"...", "host"?:"...",
//!                                                 "pattern"?:"...", "priority"?:0,
//!                                                 "method"?:"GET|POST|...|*",
//!                                                 "target":"..." }`; validates the
//!                                         target and required fields. 201 with
//!                                         the assigned `index` on success.
//!                                         `priority` defaults to `0`; tiebreak
//!                                         order is `(priority DESC, pattern-length
//!                                         DESC)`. `method` defaults to `"*"`
//!                                         (any method); a specific method is a
//!                                         hard filter — a POST-pinned route
//!                                         simply never matches a GET request.
//!   * `DEL  /router/routes/<index>`     → 204 on success, 404 if index OOR.
//!   * `PUT  /router/default`            → body `{ "target": null | "<name>" }`;
//!                                         200 on success, 404/400 as needed.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tracing::{error, info, warn};
use wasmtime::Engine;
use wasmtime_wasi_http::io::TokioIo;

use crate::router::{
    parse_method_field, MatchPredicate, Route, RouteKind, SharedRouteTable,
};

type ControlBody = http_body_util::combinators::BoxBody<hyper::body::Bytes, hyper::Error>;

/// Shared context handed to every request handler on the control
/// plane. Cheap to clone — every field is either `Arc`-wrapped or
/// already an owned `PathBuf`.
#[derive(Clone)]
struct ControlCtx {
    table: SharedRouteTable,
    engine: Arc<Engine>,
    /// Directory holding the `--routes` file — the base against which
    /// POST-supplied relative `path` values resolve. Mirrors the file-
    /// parse behavior in `RouteTable::from_config`.
    base_dir: PathBuf,
}

/// Bind `addr` and serve the JSON control plane forever. Structured
/// intentionally like [`crate::metrics::serve_metrics`] — same hyper
/// http1 + service_fn shape, same per-connection tokio::spawn, same
/// bind-error surfacing pattern.
pub async fn serve(
    addr: SocketAddr,
    table: SharedRouteTable,
    engine: Arc<Engine>,
    base_dir: PathBuf,
) -> Result<()> {
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding route-control listener {addr}"))?;
    let local = listener.local_addr().unwrap_or(addr);
    info!(%local, "wasmos route-control listening");
    let ctx = ControlCtx {
        table,
        engine,
        base_dir,
    };
    loop {
        let (socket, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                error!(error = %e, "route-control accept failed");
                continue;
            }
        };
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let io = TokioIo::new(socket);
            let svc = service_fn(move |req| {
                let ctx = ctx.clone();
                async move { dispatch(req, ctx).await }
            });
            if let Err(e) = http1::Builder::new()
                .keep_alive(true)
                .serve_connection(io, svc)
                .await
            {
                warn!(%peer, error = %e, "route-control connection failed");
            }
        });
    }
}

async fn dispatch(
    req: Request<Incoming>,
    ctx: ControlCtx,
) -> Result<Response<ControlBody>, hyper::Error> {
    let method = req.method().clone();
    let path = req.uri().path().to_string();

    // Buffer body up-front only when the route consumes one — GET/DELETE
    // pass an empty slice through the same match arms below.
    let body_bytes: Bytes = match method {
        Method::POST | Method::PUT | Method::PATCH => match req.into_body().collect().await {
            Ok(c) => c.to_bytes(),
            Err(e) => {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    json!({ "error": format!("reading request body: {e}") }),
                ));
            }
        },
        _ => Bytes::new(),
    };

    let resp = match (method.clone(), path.as_str()) {
        (Method::GET, "/") | (Method::GET, "/router") => get_router(&ctx),
        (Method::GET, "/router/components") => get_components(&ctx),
        (Method::POST, "/router/components") => post_component(&ctx, &body_bytes),
        (Method::DELETE, p) if p.starts_with("/router/components/") => {
            let name = &p["/router/components/".len()..];
            delete_component(&ctx, name)
        }
        (Method::GET, "/router/routes") => get_routes(&ctx),
        (Method::POST, "/router/routes") => post_route(&ctx, &body_bytes),
        (Method::DELETE, p) if p.starts_with("/router/routes/") => {
            let raw = &p["/router/routes/".len()..];
            delete_route(&ctx, raw)
        }
        (Method::PUT, "/router/default") => put_default(&ctx, &body_bytes),
        _ => json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "not found", "method": method.as_str(), "path": path }),
        ),
    };
    Ok(resp)
}

// ---------------------------------------------------------------------
// Handlers — one per (method, path). All are sync + take a read/write
// lock via the shared table; none of them yield across a lock guard.
// ---------------------------------------------------------------------

fn get_router(ctx: &ControlCtx) -> Response<ControlBody> {
    let snap = match ctx.table.read() {
        Ok(g) => g.snapshot(),
        Err(_) => return poisoned_response(),
    };
    json_response(StatusCode::OK, snap)
}

fn get_components(ctx: &ControlCtx) -> Response<ControlBody> {
    let snap = match ctx.table.read() {
        Ok(g) => g.snapshot(),
        Err(_) => return poisoned_response(),
    };
    json_response(
        StatusCode::OK,
        json!({ "components": snap["components"].clone() }),
    )
}

fn get_routes(ctx: &ControlCtx) -> Response<ControlBody> {
    let snap = match ctx.table.read() {
        Ok(g) => g.snapshot(),
        Err(_) => return poisoned_response(),
    };
    json_response(StatusCode::OK, json!({ "routes": snap["routes"].clone() }))
}

fn post_component(ctx: &ControlCtx, body: &[u8]) -> Response<ControlBody> {
    #[derive(Deserialize)]
    struct Body {
        name: String,
        path: String,
        /// Which world the component exports. `#[serde(default)]` so a
        /// pre-duplex client omitting `kind` still gets the previous
        /// `RouteKind::Proxy` behavior — same defaulting rule as
        /// `priority` and `method`. Same enum, same
        /// `#[serde(rename_all = "lowercase")]` so `"proxy"`/`"duplex"`
        /// are the only accepted spellings.
        #[serde(default)]
        kind: RouteKind,
    }
    let parsed: Body = match serde_json::from_slice(body) {
        Ok(b) => b,
        Err(e) => return bad_request(format!("invalid JSON body: {e}")),
    };
    if parsed.name.is_empty() {
        return bad_request("component `name` must be non-empty".into());
    }
    if parsed.path.is_empty() {
        return bad_request("component `path` must be non-empty".into());
    }
    let raw = PathBuf::from(&parsed.path);
    let resolved: PathBuf = if raw.is_absolute() {
        raw
    } else {
        ctx.base_dir.join(&raw)
    };
    let mut guard = match ctx.table.write() {
        Ok(g) => g,
        Err(_) => return poisoned_response(),
    };
    match guard.add_component(
        parsed.name.clone(),
        resolved.clone(),
        parsed.kind,
        &ctx.engine,
    ) {
        Ok(()) => json_response(
            StatusCode::CREATED,
            json!({
                "name": parsed.name,
                "path": resolved.display().to_string(),
                "kind": parsed.kind.as_str(),
            }),
        ),
        Err(e) => {
            let msg = format!("{e:#}");
            // "already exists" is a conflict; everything else is a
            // load/compile failure that maps cleanly to 400 (the client's
            // supplied `path` was wrong).
            let status = if msg.contains("already exists") {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_REQUEST
            };
            json_response(status, json!({ "error": msg }))
        }
    }
}

fn delete_component(ctx: &ControlCtx, name: &str) -> Response<ControlBody> {
    if name.is_empty() {
        return bad_request("component name path segment is required".into());
    }
    let mut guard = match ctx.table.write() {
        Ok(g) => g,
        Err(_) => return poisoned_response(),
    };
    match guard.remove_component(name) {
        Ok(()) => Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(empty_body())
            .expect("valid response"),
        Err(e) => {
            let msg = format!("{e:#}");
            let status = if msg.contains("not found") {
                StatusCode::NOT_FOUND
            } else {
                // "still referenced" / "still the default" — the client
                // needs to remove those refs first, hence CONFLICT.
                StatusCode::CONFLICT
            };
            json_response(status, json!({ "error": msg }))
        }
    }
}

fn post_route(ctx: &ControlCtx, body: &[u8]) -> Response<ControlBody> {
    #[derive(Deserialize)]
    struct Body {
        #[serde(rename = "match")]
        match_: String,
        #[serde(default)]
        prefix: Option<String>,
        #[serde(default)]
        host: Option<String>,
        #[serde(default)]
        pattern: Option<String>,
        /// Tiebreak priority — omitted means `0`, so pre-priority
        /// clients keep their exact wire and behavior.
        #[serde(default)]
        priority: i32,
        /// Optional HTTP method filter. `None` / `"*"` both mean
        /// "any method" — the pre-method wire behavior. Any other
        /// value must parse as a valid HTTP method token
        /// (`GET`, `POST`, `PATCH`, …); garbage returns 400.
        #[serde(default)]
        method: Option<String>,
        /// Which world the target component exports. `#[serde(default)]`
        /// so a pre-duplex client omitting `kind` still lands on
        /// `RouteKind::Proxy`. Must match the target component's own
        /// kind — `add_route` rejects a mismatch with 400.
        #[serde(default)]
        kind: RouteKind,
        target: String,
    }
    let b: Body = match serde_json::from_slice(body) {
        Ok(b) => b,
        Err(e) => return bad_request(format!("invalid JSON body: {e}")),
    };
    if b.target.is_empty() {
        return bad_request("route `target` must be non-empty".into());
    }
    let predicate = match b.match_.as_str() {
        "prefix" => match b.prefix {
            Some(p) if !p.is_empty() => MatchPredicate::PathPrefix(p),
            _ => return bad_request("prefix route requires non-empty `prefix`".into()),
        },
        "host" => match b.host {
            Some(h) if !h.is_empty() => MatchPredicate::Host(h),
            _ => return bad_request("host route requires non-empty `host`".into()),
        },
        "host+prefix" => match (b.host, b.prefix) {
            (Some(h), Some(p)) if !h.is_empty() && !p.is_empty() => {
                MatchPredicate::HostAndPrefix { host: h, prefix: p }
            }
            _ => {
                return bad_request(
                    "host+prefix route requires non-empty `host` AND `prefix`".into(),
                )
            }
        },
        "glob" => match b.pattern {
            Some(p) if !p.is_empty() => match globset::Glob::new(&p) {
                Ok(g) => MatchPredicate::Glob {
                    pattern: p,
                    matcher: g.compile_matcher(),
                },
                Err(e) => {
                    return bad_request(format!("invalid glob pattern {p:?}: {e}"));
                }
            },
            _ => return bad_request("glob route requires non-empty `pattern`".into()),
        },
        other => {
            return bad_request(format!(
                "unknown `match` kind {other:?} (expected \"prefix\", \"host\", \"host+prefix\", or \"glob\")"
            ));
        }
    };
    let method = match parse_method_field(b.method.as_deref()) {
        Ok(m) => m,
        Err(e) => return bad_request(format!("{e:#}")),
    };
    let route = Route {
        predicate,
        target: b.target,
        priority: b.priority,
        method,
        kind: b.kind,
    };
    let mut guard = match ctx.table.write() {
        Ok(g) => g,
        Err(_) => return poisoned_response(),
    };
    match guard.add_route(route) {
        Ok(()) => {
            let index = guard.routes.len() - 1;
            let snap = guard.snapshot();
            // `snapshot()` already renders the new route with its index —
            // pull that one entry out so the client sees the exact wire
            // shape it just created.
            let entry = snap["routes"]
                .as_array()
                .and_then(|arr| arr.get(index))
                .cloned()
                .unwrap_or(Value::Null);
            json_response(StatusCode::CREATED, json!({ "index": index, "route": entry }))
        }
        Err(e) => bad_request(format!("{e:#}")),
    }
}

fn delete_route(ctx: &ControlCtx, raw_index: &str) -> Response<ControlBody> {
    let index: usize = match raw_index.parse() {
        Ok(n) => n,
        Err(_) => return bad_request(format!("route index {raw_index:?} is not an integer")),
    };
    let mut guard = match ctx.table.write() {
        Ok(g) => g,
        Err(_) => return poisoned_response(),
    };
    match guard.remove_route(index) {
        Ok(_removed) => Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(empty_body())
            .expect("valid response"),
        Err(e) => json_response(StatusCode::NOT_FOUND, json!({ "error": format!("{e:#}") })),
    }
}

fn put_default(ctx: &ControlCtx, body: &[u8]) -> Response<ControlBody> {
    #[derive(Deserialize)]
    struct Body {
        // Explicit `Option<String>` so `{ "target": null }` deserializes
        // to `None` (clearing the default) rather than a missing-field
        // error. A body without `target` at all is treated the same as
        // `null` — the intent is unambiguous.
        #[serde(default)]
        target: Option<String>,
    }
    let b: Body = match serde_json::from_slice(body) {
        Ok(b) => b,
        Err(e) => return bad_request(format!("invalid JSON body: {e}")),
    };
    let mut guard = match ctx.table.write() {
        Ok(g) => g,
        Err(_) => return poisoned_response(),
    };
    match guard.set_default(b.target.clone()) {
        Ok(()) => json_response(StatusCode::OK, json!({ "default": b.target })),
        Err(e) => {
            let msg = format!("{e:#}");
            // Unknown component name → 404 (the client referenced
            // something we don't have); other errors fall back to 400.
            let status = if msg.contains("not a registered component") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            json_response(status, json!({ "error": msg }))
        }
    }
}

// ---------------------------------------------------------------------
// Response helpers — same shape as registry.rs / metrics.rs so a reader
// reviewing all three sees identical scaffolding.
// ---------------------------------------------------------------------

fn json_response(status: StatusCode, value: Value) -> Response<ControlBody> {
    let body = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    let bytes = hyper::body::Bytes::from(body);
    let boxed = Full::new(bytes).map_err(|never| match never {}).boxed();
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(boxed)
        .expect("valid response")
}

fn empty_body() -> ControlBody {
    Full::new(hyper::body::Bytes::new())
        .map_err(|never| match never {})
        .boxed()
}

fn bad_request(msg: String) -> Response<ControlBody> {
    json_response(StatusCode::BAD_REQUEST, json!({ "error": msg }))
}

fn poisoned_response() -> Response<ControlBody> {
    // A panicked mutator poisons the RwLock — surface that as a 500 so
    // the operator sees a real error rather than a silent hang. We
    // don't attempt recovery: the whole listener is in an inconsistent
    // state and a restart is warranted.
    json_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({ "error": "route table lock poisoned" }),
    )
}

#[cfg(test)]
mod tests {
    //! Handler-level tests for the control-plane's `POST /router/routes`
    //! + `GET /router/routes` round-trip. We drive the handlers directly
    //! (no TCP listener) — enough to exercise JSON parsing, predicate
    //! construction, and the snapshot shape without the ceremony of
    //! spinning up a full hyper server.
    //!
    //! Like the router unit tests, we need real `Arc<ProxyRuntime>`
    //! components in the table for `add_route` to accept a target — so
    //! the tests early-return if the wasm fixture has not been built.
    //! That keeps `cargo test -p wasmos-cli` green on a fresh checkout.
    use super::*;
    use crate::router::RouteTable;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::RwLock;

    /// Locate an already-built wasi:http/proxy component in the
    /// workspace target dir. Duplicated from `router::tests` — the two
    /// modules live in the same crate but Rust's #[cfg(test)] scoping
    /// makes it cleaner to repeat this two-branch lookup than to hoist
    /// it into a shared module used only by tests.
    fn wasm_fixture() -> Option<PathBuf> {
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)?;
        for rel in [
            "target/wasm32-wasip2/release/wasmos-spike-case2a.wasm",
            "target/wasm32-wasip2/release/wasmos-app-axum.wasm",
        ] {
            let p = workspace_root.join(rel);
            if p.exists() {
                return Some(p);
            }
        }
        None
    }

    fn test_engine() -> Arc<Engine> {
        let mut cfg = wasmtime::Config::new();
        cfg.wasm_component_model(true);
        Arc::new(Engine::new(&cfg).expect("build test engine"))
    }

    async fn body_bytes(resp: Response<ControlBody>) -> Vec<u8> {
        resp.into_body()
            .collect()
            .await
            .expect("collect body")
            .to_bytes()
            .to_vec()
    }

    /// POST a glob route with a non-default priority; GET the routes
    /// list; assert `match`, `pattern`, and `priority` all round-trip
    /// through the wire.
    #[tokio::test]
    async fn post_glob_route_with_priority_roundtrips_through_get() {
        let Some(wasm) = wasm_fixture() else { return };
        let engine = test_engine();
        let mut table = RouteTable {
            components: HashMap::new(),
            component_paths: HashMap::new(),
            routes: vec![],
            default: None,
        };
        table
            .add_component("api".into(), wasm.clone(), RouteKind::Proxy, &engine)
            .expect("component loads");
        let ctx = ControlCtx {
            table: Arc::new(RwLock::new(table)),
            engine,
            base_dir: PathBuf::from("."),
        };

        // POST /router/routes with a glob + priority.
        let body = br#"{"match":"glob","pattern":"/foo/*","priority":5,"target":"api"}"#;
        let resp = post_route(&ctx, body);
        assert_eq!(resp.status(), StatusCode::CREATED, "POST must succeed");
        let post_json: Value = serde_json::from_slice(&body_bytes(resp).await)
            .expect("POST response is JSON");
        // The created route entry is echoed back on success.
        assert_eq!(post_json["index"], json!(0));
        assert_eq!(post_json["route"]["match"], json!("glob"));
        assert_eq!(post_json["route"]["pattern"], json!("/foo/*"));
        assert_eq!(post_json["route"]["priority"], json!(5));
        assert_eq!(post_json["route"]["target"], json!("api"));

        // GET /router/routes — same three fields must appear on the
        // list-view entry too.
        let resp = get_routes(&ctx);
        assert_eq!(resp.status(), StatusCode::OK);
        let list: Value = serde_json::from_slice(&body_bytes(resp).await)
            .expect("GET response is JSON");
        let row = &list["routes"][0];
        assert_eq!(row["match"], json!("glob"));
        assert_eq!(row["pattern"], json!("/foo/*"));
        assert_eq!(row["priority"], json!(5));
        assert_eq!(row["target"], json!("api"));
        assert_eq!(row["index"], json!(0));
    }

    /// A POST with `method` set to a non-wildcard value must
    /// round-trip through the snapshot, and an invalid method token
    /// must be rejected with 400 (never silently accepted, never
    /// treated as a wildcard).
    #[tokio::test]
    async fn post_route_with_method_roundtrips_and_rejects_invalid() {
        let Some(wasm) = wasm_fixture() else { return };
        let engine = test_engine();
        let mut table = RouteTable {
            components: HashMap::new(),
            component_paths: HashMap::new(),
            routes: vec![],
            default: None,
        };
        table
            .add_component("api".into(), wasm.clone(), RouteKind::Proxy, &engine)
            .unwrap();
        let ctx = ControlCtx {
            table: Arc::new(RwLock::new(table)),
            engine,
            base_dir: PathBuf::from("."),
        };

        // Happy path — POST a POST-only route and verify it lands.
        let body = br#"{"match":"prefix","prefix":"/api/","method":"POST","target":"api"}"#;
        let resp = post_route(&ctx, body);
        assert_eq!(resp.status(), StatusCode::CREATED);
        let post_json: Value =
            serde_json::from_slice(&body_bytes(resp).await).expect("POST response is JSON");
        assert_eq!(post_json["route"]["method"], json!("POST"));

        // GET listing shows the same method string.
        let resp = get_routes(&ctx);
        let list: Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
        assert_eq!(list["routes"][0]["method"], json!("POST"));

        // Invalid method token — a space is not a valid HTTP method
        // character, so the parse must fail with 400.
        let body = br#"{"match":"prefix","prefix":"/x/","method":"bad method","target":"api"}"#;
        let resp = post_route(&ctx, body);
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "invalid method must return 400"
        );
        let err_json: Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
        assert!(
            err_json["error"]
                .as_str()
                .unwrap_or("")
                .contains("invalid HTTP method"),
            "error body should name the failure: {err_json}",
        );
    }

    /// A POST with no `method` key must succeed and render as `"*"` on
    /// the way back out — that's the pure-superset guarantee for
    /// pre-method clients.
    #[tokio::test]
    async fn post_route_without_method_defaults_to_wildcard() {
        let Some(wasm) = wasm_fixture() else { return };
        let engine = test_engine();
        let mut table = RouteTable {
            components: HashMap::new(),
            component_paths: HashMap::new(),
            routes: vec![],
            default: None,
        };
        table
            .add_component("api".into(), wasm.clone(), RouteKind::Proxy, &engine)
            .unwrap();
        let ctx = ControlCtx {
            table: Arc::new(RwLock::new(table)),
            engine,
            base_dir: PathBuf::from("."),
        };

        // No `method` key — pre-method wire shape.
        let body = br#"{"match":"prefix","prefix":"/api/","target":"api"}"#;
        let resp = post_route(&ctx, body);
        assert_eq!(resp.status(), StatusCode::CREATED);

        let resp = get_routes(&ctx);
        let list: Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
        assert_eq!(list["routes"][0]["method"], json!("*"));
    }

    /// A POST without `priority` must still succeed and land on `0` —
    /// pre-priority clients keep working without change.
    #[tokio::test]
    async fn post_route_without_priority_defaults_to_zero() {
        let Some(wasm) = wasm_fixture() else { return };
        let engine = test_engine();
        let mut table = RouteTable {
            components: HashMap::new(),
            component_paths: HashMap::new(),
            routes: vec![],
            default: None,
        };
        table
            .add_component("api".into(), wasm.clone(), RouteKind::Proxy, &engine)
            .unwrap();
        let ctx = ControlCtx {
            table: Arc::new(RwLock::new(table)),
            engine,
            base_dir: PathBuf::from("."),
        };

        // No `priority` key at all — the pre-priority wire shape.
        let body = br#"{"match":"prefix","prefix":"/api/","target":"api"}"#;
        let resp = post_route(&ctx, body);
        assert_eq!(resp.status(), StatusCode::CREATED);

        let resp = get_routes(&ctx);
        let list: Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
        assert_eq!(list["routes"][0]["priority"], json!(0));
    }

    /// A POST without `kind` must default to `"proxy"` on the way
    /// back out — same pure-superset guarantee we make for `method`
    /// and `priority`.
    #[tokio::test]
    async fn post_route_without_kind_defaults_to_proxy() {
        let Some(wasm) = wasm_fixture() else { return };
        let engine = test_engine();
        let mut table = RouteTable {
            components: HashMap::new(),
            component_paths: HashMap::new(),
            routes: vec![],
            default: None,
        };
        table
            .add_component("api".into(), wasm.clone(), RouteKind::Proxy, &engine)
            .unwrap();
        let ctx = ControlCtx {
            table: Arc::new(RwLock::new(table)),
            engine,
            base_dir: PathBuf::from("."),
        };
        let body = br#"{"match":"prefix","prefix":"/api/","target":"api"}"#;
        let resp = post_route(&ctx, body);
        assert_eq!(resp.status(), StatusCode::CREATED);
        let created: Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
        assert_eq!(created["route"]["kind"], json!("proxy"));

        // GET shows kind on every entry.
        let resp = get_routes(&ctx);
        let list: Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
        assert_eq!(list["routes"][0]["kind"], json!("proxy"));

        // Snapshot's components-list also carries kind.
        let resp = get_router(&ctx);
        let snap: Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
        assert_eq!(snap["components"][0]["kind"], json!("proxy"));
    }

    /// A POST that declares `kind = "duplex"` targeting a proxy
    /// component must fail with a clear 400 — the same mismatch
    /// guard the TOML loader has, exercised through the wire.
    #[tokio::test]
    async fn post_route_kind_mismatch_rejects_with_400() {
        let Some(wasm) = wasm_fixture() else { return };
        let engine = test_engine();
        let mut table = RouteTable {
            components: HashMap::new(),
            component_paths: HashMap::new(),
            routes: vec![],
            default: None,
        };
        table
            .add_component("api".into(), wasm.clone(), RouteKind::Proxy, &engine)
            .unwrap();
        let ctx = ControlCtx {
            table: Arc::new(RwLock::new(table)),
            engine,
            base_dir: PathBuf::from("."),
        };
        let body =
            br#"{"match":"prefix","prefix":"/api/","kind":"duplex","target":"api"}"#;
        let resp = post_route(&ctx, body);
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "kind mismatch must return 400"
        );
        let err: Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
        let msg = err["error"].as_str().unwrap_or("");
        assert!(
            msg.contains("kind") && msg.contains("must match"),
            "error body should name the mismatch: {err}",
        );
    }
}

