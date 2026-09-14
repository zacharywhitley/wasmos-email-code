//! `wasmos registry serve` — post-pivot service registry.
//!
//! Boots an in-process [`wasmos_registry::Registry`] with a single
//! `http-server` service registered, plus a JSON control-plane HTTP
//! server (using our own [`crate::serve::run_accept_loop`] would be
//! circular — the control plane is plain hyper). Endpoints:
//!
//!   * `GET /services`                             list registered services
//!   * `GET /services/http-server/listeners`       list active listeners
//!   * `POST /services/http-server/listeners`      body `{"port":N, "handler"?:"<js>"}` → spawn
//!   * `DELETE /services/http-server/listeners/<id>`  stop a listener
//!
//! Each spawned listener is a wasi:http/proxy-hosted TCP listener
//! (identical to `wasmos http serve`) — the registry service is a
//! *lifecycle* manager, not a different HTTP path.
//!
//! # `--dev-inline-js` (DEVELOPER PREVIEW)
//!
//! When the CLI is launched with `--dev-inline-js`, the POST body may
//! carry a `handler` field containing JavaScript source. The listener
//! that spawns dispatches every request to that JS handler in-process
//! via [`rquickjs`] (an embedded QuickJS runtime) — bypassing wasmtime,
//! bypassing the wasi:http/proxy component entirely.
//!
//! This is the Phase-0 interim path from round-5. It exists so
//! developers can iterate on JS handlers without a ComponentizeJS build
//! step. It is NOT production-safe: no per-session state, no migration,
//! no capability isolation, no sandbox around the guest beyond what
//! QuickJS itself gives you (which is not a security boundary — a
//! trap crashes the worker thread; runaway loops peg a CPU). The real
//! path is Phase 1: a per-handler ComponentizeJS component cached and
//! spawned as a normal wasi:http/proxy component. Phase 1 is deferred.
//!
//! Without `--dev-inline-js`, a `handler` field in the POST body is
//! rejected with 400 — the flag has to be opted into explicitly at
//! process start, so a shared/production registry can't be tricked into
//! executing JS by a client that happens to POST the field.
//!
//! # `--js-componentize` (PRODUCTION PATH — round-6 Phase 1)
//!
//! When the CLI is launched with `--js-componentize`, the POST body's
//! `handler` field is compiled into a real `wasi:http/proxy` component
//! by [`jco componentize`] (which drives ComponentizeJS internally),
//! cached in-process by a BLAKE3 hash of the source, and reused across
//! listeners. The spawned listener is bound to that
//! [`crate::serve::ProxyRuntime`] and runs through the exact same
//! `wasi:http` accept loop as `wasmos http serve` — same per-request
//! store, same guest isolation, same capability model as an
//! axum-produced component.
//!
//! Both `--dev-inline-js` and `--js-componentize` may be set at once;
//! when both are set, `--js-componentize` wins and a one-shot INFO log
//! records that fact. This lets an operator flip the production path on
//! without having to first strip the dev flag from a systemd unit.
//!
//! [`jco componentize`]: https://github.com/bytecodealliance/jco

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use anyhow::{Context, Result};
use clap::Args as ClapArgs;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tracing::{error, info, warn};
use wasmos_registry::{Registry, Service};
use wasmtime_wasi_http::io::TokioIo;

use crate::serve::{run_accept_loop, ProxyRuntime};

type ControlBody = http_body_util::combinators::BoxBody<hyper::body::Bytes, hyper::Error>;

#[derive(ClapArgs, Debug, Clone)]
pub struct Args {
    /// Path to a wasi:http/proxy component that the registered
    /// `http-server` service will spawn listeners for.
    pub component: PathBuf,

    /// Address:port for the JSON control plane.
    #[arg(long, default_value = "127.0.0.1:9000")]
    pub control: SocketAddr,

    /// Maximum concurrent connections per spawned listener.
    #[arg(long, default_value_t = 1000)]
    pub max_connections: u32,

    /// Accept JS handler source via `POST /services/http-server/listeners`
    /// `handler` field. Handlers run in-process via [`rquickjs`] — no
    /// per-session state, no migration, no capability isolation. DEVELOPMENT
    /// ONLY. Without this flag, a POST body carrying `handler` is rejected
    /// with 400.
    #[arg(long, default_value_t = false)]
    pub dev_inline_js: bool,

    /// Accept JS handler source via `POST /services/http-server/listeners`
    /// `handler` field and componentize each source into a real
    /// `wasi:http/proxy` component (via `jco componentize`), cached by
    /// BLAKE3 of the source and reused across listeners. This is the
    /// production Phase-1 path — the spawned listener is bound to a
    /// [`ProxyRuntime`] just like `wasmos http serve` and enjoys the
    /// same per-request store, guest isolation, and capability
    /// guarantees as an axum-produced component. Requires `jco` (from
    /// `@bytecodealliance/jco`) available on `PATH`. When both this and
    /// `--dev-inline-js` are set, this flag wins.
    #[arg(long, default_value_t = false)]
    pub js_componentize: bool,
}

pub fn run(args: Args) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("building tokio runtime")?;
    rt.block_on(async_main(args))
}

async fn async_main(args: Args) -> Result<()> {
    let runtime = Arc::new(ProxyRuntime::load(&args.component)?);
    let http_service = Arc::new(HttpServerService::new(
        runtime.clone(),
        args.component.clone(),
        args.max_connections,
        args.dev_inline_js,
        args.js_componentize,
    ));

    let registry = Arc::new(Registry::new());
    registry.register(http_service.clone());

    let control_listener = TcpListener::bind(args.control)
        .await
        .map_err(|e| anyhow::anyhow!("binding control {}: {}", args.control, e))?;
    let local = control_listener.local_addr().unwrap_or(args.control);
    info!(
        control = %local,
        component = %args.component.display(),
        "wasmos registry serve"
    );
    if args.js_componentize && args.dev_inline_js {
        info!(
            "--js-componentize and --dev-inline-js both set; --js-componentize wins \
             (posted `handler` bodies compile to real wasi:http/proxy components)."
        );
    } else if args.js_componentize {
        info!(
            "--js-componentize enabled — posted JS handlers compile to \
             wasi:http/proxy components via `jco componentize` and are cached \
             by source hash."
        );
    } else if args.dev_inline_js {
        info!(
            "WARNING: --dev-inline-js enabled — posted JS handlers will run \
             in-process without the guarantees a wasmos component provides."
        );
    }

    let mut sigint = Box::pin(tokio::signal::ctrl_c());

    loop {
        tokio::select! {
            _ = &mut sigint => {
                info!("received ctrl-c, stopping control plane and all listeners");
                http_service.stop_all().await;
                return Ok(());
            }
            accepted = control_listener.accept() => {
                let (socket, peer) = match accepted {
                    Ok(x) => x,
                    Err(e) => { error!(error = %e, "control accept failed"); continue; }
                };
                let registry = registry.clone();
                let http = http_service.clone();
                tokio::spawn(async move {
                    let io = TokioIo::new(socket);
                    let svc = service_fn(move |req| {
                        let registry = registry.clone();
                        let http = http.clone();
                        async move { dispatch(req, registry, http).await }
                    });
                    if let Err(e) = http1::Builder::new()
                        .keep_alive(true)
                        .serve_connection(io, svc)
                        .await
                    {
                        warn!(%peer, error = %e, "control connection failed");
                    }
                });
            }
        }
    }
}

// ---------------------------------------------------------------------
// HttpServerService — the registered service that spawns HTTP listeners.
// ---------------------------------------------------------------------

pub struct HttpServerService {
    runtime: Arc<ProxyRuntime>,
    component_path: PathBuf,
    max_connections: u32,
    /// Snapshot of `Args::dev_inline_js` from CLI startup — enables (or
    /// forbids) the `handler` field on POST.
    dev_inline_js: bool,
    /// Snapshot of `Args::js_componentize` — when set, `handler` bodies
    /// are compiled to real `wasi:http/proxy` components (Phase 1). Wins
    /// over `dev_inline_js` when both are enabled.
    js_componentize: bool,
    listeners: StdMutex<HashMap<String, ListenerRecord>>,
    next_id: AtomicU64,
    /// Componentize cache — keyed by BLAKE3 of the user-visible source
    /// (before wrapping). Populated by [`Self::listen_componentized_js`]
    /// on cache miss; every subsequent listener for the same source
    /// clones the cached [`Arc<ProxyRuntime>`]. Never partially inserted
    /// — a componentize/load failure returns before the cache is touched.
    handler_cache: StdMutex<HashMap<[u8; 32], Arc<ProxyRuntime>>>,
}

struct ListenerRecord {
    port: u16,
    stop_tx: oneshot::Sender<()>,
}

impl HttpServerService {
    fn new(
        runtime: Arc<ProxyRuntime>,
        component_path: PathBuf,
        max_connections: u32,
        dev_inline_js: bool,
        js_componentize: bool,
    ) -> Self {
        Self {
            runtime,
            component_path,
            max_connections,
            dev_inline_js,
            js_componentize,
            listeners: StdMutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            handler_cache: StdMutex::new(HashMap::new()),
        }
    }

    async fn listen(&self, port: u16) -> Result<(String, SocketAddr)> {
        let bind: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        let tcp = TcpListener::bind(bind)
            .await
            .map_err(|e| anyhow::anyhow!("binding {}: {}", bind, e))?;
        let bound = tcp.local_addr().unwrap_or(bind);
        let id = format!("l{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let (stop_tx, stop_rx) = oneshot::channel();
        let runtime = self.runtime.clone();
        let max_conn = self.max_connections;
        let id_for_task = id.clone();
        tokio::spawn(async move {
            info!(id = %id_for_task, %bound, "listener spawned");
            let cancel = async move {
                let _ = stop_rx.await;
            };
            if let Err(e) = run_accept_loop(runtime, tcp, max_conn, cancel).await {
                warn!(id = %id_for_task, error = %e, "listener errored");
            }
            info!(id = %id_for_task, "listener stopped");
        });
        self.listeners.lock().unwrap().insert(
            id.clone(),
            ListenerRecord {
                port: bound.port(),
                stop_tx,
            },
        );
        Ok((id, bound))
    }

    /// Spawn a JS-backed listener. The user source is compiled once on
    /// the worker thread; per-request calls run on that thread via a
    /// channel. Compilation errors surface synchronously so the POST can
    /// return 400 rather than 201 with a broken listener.
    async fn listen_js(&self, port: u16, source: String) -> Result<(String, SocketAddr)> {
        let bind: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        let tcp = TcpListener::bind(bind)
            .await
            .map_err(|e| anyhow::anyhow!("binding {}: {}", bind, e))?;
        let bound = tcp.local_addr().unwrap_or(bind);
        let handler = Arc::new(js::JsHandler::spawn(source)?);
        let id = format!("l{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let (stop_tx, stop_rx) = oneshot::channel();
        let id_for_task = id.clone();
        tokio::spawn(async move {
            info!(id = %id_for_task, %bound, "js listener spawned (dev-inline-js)");
            let cancel = async move {
                let _ = stop_rx.await;
            };
            if let Err(e) = run_js_accept_loop(handler, tcp, cancel).await {
                warn!(id = %id_for_task, error = %e, "js listener errored");
            }
            info!(id = %id_for_task, "js listener stopped");
        });
        self.listeners.lock().unwrap().insert(
            id.clone(),
            ListenerRecord {
                port: bound.port(),
                stop_tx,
            },
        );
        Ok((id, bound))
    }

    /// Spawn a listener whose HTTP handler is a `wasi:http/proxy`
    /// component produced by `jco componentize` from the posted JS
    /// source. Second and subsequent POSTs with the same `source` hit
    /// the in-memory cache instead of paying the ~seconds-long
    /// componentize cost.
    ///
    /// The compile step runs inside [`tokio::task::spawn_blocking`]
    /// because the componentize path invokes an external `jco` process
    /// and writes to a temp dir — both of which would block a tokio
    /// worker if driven inline.
    async fn listen_componentized_js(
        &self,
        port: u16,
        source: String,
    ) -> std::result::Result<(String, SocketAddr), ComponentizeError> {
        // Hash first so we can log-and-return without spawn_blocking on
        // the cache-hit fast path.
        let hash = componentize::hash_source(&source);
        // Bind the cache lookup to a scope so the MutexGuard drops
        // before we hit an `await` — a guard held across await points
        // is `!Send` and would break `tokio::spawn`.
        let cached = self.handler_cache.lock().unwrap().get(&hash).cloned();
        if let Some(rt) = cached {
            let hash_hex = hex_short(&hash);
            info!(source_hash = %hash_hex, "js-componentize cache HIT");
            return self.spawn_listener_bound_to(port, rt).await;
        }

        info!(
            source_len = source.len(),
            "js-componentize cache MISS — compiling handler with jco (~seconds)"
        );

        let compile_result = tokio::task::spawn_blocking(move || {
            componentize::compile_source_to_component(source)
        })
        .await
        .map_err(|e| ComponentizeError::Tool(format!("compile task panicked: {e}")))?;
        let wasm_bytes = compile_result?;

        // Load the produced wasm. Doing this on the tokio thread is
        // fine — wasmtime's `Component::from_binary` is CPU work but
        // measurably faster than the componentize step and doesn't need
        // I/O.
        let runtime = componentize::load_runtime_from_bytes(&wasm_bytes)?;
        let runtime = Arc::new(runtime);

        // Only insert into the cache AFTER a successful load. A
        // half-broken entry would strand later POSTs behind a hit that
        // could never spawn.
        self.handler_cache
            .lock()
            .unwrap()
            .insert(hash, runtime.clone());
        let hash_hex = hex_short(&hash);
        info!(source_hash = %hash_hex, "js-componentize cached new runtime");

        self.spawn_listener_bound_to(port, runtime).await
    }

    /// Bind the TCP socket and spawn the accept loop against a caller-
    /// provided runtime — extracted so `listen_componentized_js` can
    /// share it between cache hits and cache misses.
    async fn spawn_listener_bound_to(
        &self,
        port: u16,
        runtime: Arc<ProxyRuntime>,
    ) -> std::result::Result<(String, SocketAddr), ComponentizeError> {
        let bind: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        let tcp = TcpListener::bind(bind)
            .await
            .map_err(|e| ComponentizeError::Bind(format!("binding {bind}: {e}")))?;
        let bound = tcp.local_addr().unwrap_or(bind);
        let id = format!("l{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let (stop_tx, stop_rx) = oneshot::channel();
        let max_conn = self.max_connections;
        let id_for_task = id.clone();
        tokio::spawn(async move {
            info!(id = %id_for_task, %bound, "componentized-js listener spawned");
            let cancel = async move {
                let _ = stop_rx.await;
            };
            if let Err(e) = run_accept_loop(runtime, tcp, max_conn, cancel).await {
                warn!(id = %id_for_task, error = %e, "componentized-js listener errored");
            }
            info!(id = %id_for_task, "componentized-js listener stopped");
        });
        self.listeners.lock().unwrap().insert(
            id.clone(),
            ListenerRecord {
                port: bound.port(),
                stop_tx,
            },
        );
        Ok((id, bound))
    }

    async fn stop(&self, id: &str) -> bool {
        let rec = self.listeners.lock().unwrap().remove(id);
        match rec {
            Some(r) => {
                let _ = r.stop_tx.send(());
                true
            }
            None => false,
        }
    }

    async fn stop_all(&self) {
        let all: Vec<_> = self.listeners.lock().unwrap().drain().collect();
        for (_, rec) in all {
            let _ = rec.stop_tx.send(());
        }
    }

    fn snapshot(&self) -> Vec<(String, u16)> {
        self.listeners
            .lock()
            .unwrap()
            .iter()
            .map(|(id, r)| (id.clone(), r.port))
            .collect()
    }
}

impl Service for HttpServerService {
    fn name(&self) -> &str {
        "http-server"
    }

    fn describe(&self) -> Value {
        let listeners: Vec<Value> = self
            .snapshot()
            .into_iter()
            .map(|(id, port)| json!({ "id": id, "port": port }))
            .collect();
        json!({
            "name": "http-server",
            "component": self.component_path.display().to_string(),
            "listeners": listeners,
        })
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

// ---------------------------------------------------------------------
// Control-plane dispatch — plain hyper + JSON.
// ---------------------------------------------------------------------

async fn dispatch(
    req: Request<Incoming>,
    registry: Arc<Registry>,
    http: Arc<HttpServerService>,
) -> Result<Response<ControlBody>, hyper::Error> {
    let path = req.uri().path().to_string();
    let method = req.method().clone();

    // Body-taking routes read the body up front.
    let body_bytes = match (&method, path.as_str()) {
        (&Method::POST, _) => req
            .into_body()
            .collect()
            .await
            .map(|c| c.to_bytes())
            .unwrap_or_default(),
        _ => Default::default(),
    };

    let resp = match (method.clone(), path.as_str()) {
        (Method::GET, "/") => json_response(
            StatusCode::OK,
            json!({
                "wasmos": "registry",
                "endpoints": [
                    "GET /services",
                    "GET /services/http-server/listeners",
                    "POST /services/http-server/listeners {\"port\":N, \"handler\"?:\"<js>\"}",
                    "DELETE /services/http-server/listeners/<id>",
                ]
            }),
        ),
        (Method::GET, "/services") => {
            json_response(StatusCode::OK, json!({ "services": registry.list() }))
        }
        (Method::GET, "/services/http-server/listeners") => {
            let listeners: Vec<Value> = http
                .snapshot()
                .into_iter()
                .map(|(id, port)| json!({ "id": id, "port": port }))
                .collect();
            json_response(StatusCode::OK, json!({ "listeners": listeners }))
        }
        (Method::POST, "/services/http-server/listeners") => {
            let parsed = serde_json::from_slice::<Value>(&body_bytes).ok();
            let port = parsed
                .as_ref()
                .and_then(|v| v.get("port").and_then(|p| p.as_u64()))
                .unwrap_or(0) as u16;
            let handler_src = parsed
                .as_ref()
                .and_then(|v| v.get("handler").and_then(|h| h.as_str().map(str::to_owned)));

            match handler_src {
                Some(_) if !http.dev_inline_js && !http.js_componentize => json_response(
                    StatusCode::BAD_REQUEST,
                    json!({
                        "error": "handler field disabled; start with --js-componentize \
                                  (production) or --dev-inline-js (developer preview)"
                    }),
                ),
                Some(src) if http.js_componentize => {
                    // `--js-componentize` wins over `--dev-inline-js` when both
                    // are set — see the startup INFO log in `async_main`.
                    match http.listen_componentized_js(port, src).await {
                        Ok((id, addr)) => json_response(
                            StatusCode::CREATED,
                            json!({ "id": id, "port": addr.port() }),
                        ),
                        Err(ComponentizeError::Bind(msg)) => json_response(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            json!({ "error": msg }),
                        ),
                        Err(ComponentizeError::Load(msg)) => json_response(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            json!({ "error": format!("loading componentized wasm: {msg}") }),
                        ),
                        Err(ComponentizeError::Tool(msg)) => json_response(
                            StatusCode::BAD_REQUEST,
                            json!({ "error": format!("jco componentize failed: {msg}") }),
                        ),
                    }
                }
                Some(src) => match http.listen_js(port, src).await {
                    Ok((id, addr)) => json_response(
                        StatusCode::CREATED,
                        json!({ "id": id, "port": addr.port() }),
                    ),
                    Err(e) => json_response(
                        StatusCode::BAD_REQUEST,
                        json!({ "error": format!("{e:#}") }),
                    ),
                },
                None => match http.listen(port).await {
                    Ok((id, addr)) => json_response(
                        StatusCode::CREATED,
                        json!({ "id": id, "port": addr.port() }),
                    ),
                    Err(e) => json_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({ "error": format!("{e:#}") }),
                    ),
                },
            }
        }
        (Method::DELETE, p) if p.starts_with("/services/http-server/listeners/") => {
            let id = &p["/services/http-server/listeners/".len()..];
            if http.stop(id).await {
                Response::builder()
                    .status(StatusCode::NO_CONTENT)
                    .body(empty_body())
                    .unwrap()
            } else {
                json_response(
                    StatusCode::NOT_FOUND,
                    json!({ "error": "listener not found", "id": id }),
                )
            }
        }
        _ => json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "not found", "method": method.as_str(), "path": path }),
        ),
    };
    Ok(resp)
}

fn json_response(status: StatusCode, value: Value) -> Response<ControlBody> {
    let body = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    let bytes = hyper::body::Bytes::from(body);
    let boxed = Full::new(bytes).map_err(|never| match never {}).boxed();
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(boxed)
        .unwrap()
}

fn empty_body() -> ControlBody {
    Full::new(hyper::body::Bytes::new())
        .map_err(|never| match never {})
        .boxed()
}

// ---------------------------------------------------------------------
// --dev-inline-js path: hyper accept loop that dispatches to a JS
// handler running on a dedicated OS thread per listener.
//
// A JS-backed listener owns:
//   * a hyper accept loop on the bound TCP socket, and
//   * a `js::JsHandler` — one QuickJS runtime + context sitting on its
//     own thread, addressed via a Send `mpsc::Sender`.
//
// Per accepted connection we serve hyper `http1` in the tokio runtime
// as usual; the service_fn per request marshals the hyper::Request to
// a plain payload, hands it to the JS thread, awaits a plain response
// payload, and marshals it back to `hyper::Response`.
// ---------------------------------------------------------------------

use std::future::Future;

async fn run_js_accept_loop(
    handler: Arc<js::JsHandler>,
    listener: TcpListener,
    cancel: impl Future<Output = ()>,
) -> Result<()> {
    let mut cancel = Box::pin(cancel);
    loop {
        tokio::select! {
            _ = &mut cancel => return Ok(()),
            accepted = listener.accept() => {
                let (socket, peer) = match accepted {
                    Ok(x) => x,
                    Err(e) => { error!(error = %e, "js accept failed"); continue; }
                };
                let handler = handler.clone();
                tokio::spawn(async move {
                    let io = TokioIo::new(socket);
                    let svc = service_fn(move |req| {
                        let handler = handler.clone();
                        async move { js_dispatch(handler, req).await }
                    });
                    if let Err(e) = http1::Builder::new()
                        .keep_alive(true)
                        .serve_connection(io, svc)
                        .await
                    {
                        warn!(%peer, error = %e, "js listener connection failed");
                    }
                });
            }
        }
    }
}

async fn js_dispatch(
    handler: Arc<js::JsHandler>,
    req: Request<Incoming>,
) -> Result<Response<ControlBody>, hyper::Error> {
    let payload = match marshal_request(req).await {
        Ok(p) => p,
        Err(e) => return Ok(js_error_response(400, format!("request read: {e}"))),
    };
    match handler.call(payload).await {
        Ok(resp) => Ok(marshal_response(resp)),
        Err(e) => Ok(js_error_response(500, e)),
    }
}

/// Consume a `hyper::Request`, buffer its body, and produce the plain
/// payload the JS side sees on `req`. Body is exposed lossily as UTF-8
/// via [`String::from_utf8_lossy`] — binary bodies aren't a first-class
/// dev-preview feature, and QuickJS strings are UTF-16 internally so
/// there's no clean 1:1 bytes surface anyway.
///
/// Generic over the body type so tests can drive it with `Full<Bytes>`
/// (the concrete `hyper::body::Incoming` type has no public constructor).
async fn marshal_request<B>(req: Request<B>) -> Result<js::RequestPayload>
where
    B: hyper::body::Body,
    B::Error: std::fmt::Display,
{
    let (parts, body) = req.into_parts();
    let body_bytes = body
        .collect()
        .await
        .map(|c| c.to_bytes())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(js::RequestPayload {
        method: parts.method.as_str().to_string(),
        url: parts
            .uri
            .path_and_query()
            .map(|p| p.as_str().to_string())
            .unwrap_or_else(|| parts.uri.path().to_string()),
        headers: parts
            .headers
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
            .collect(),
        body_text: String::from_utf8_lossy(&body_bytes).into_owned(),
    })
}

/// Build the hyper response from the plain payload the JS side
/// returned. Pure function — takes/returns owned data with no
/// references into the JS runtime, so callers on the tokio side never
/// touch a `!Send` handle.
fn marshal_response(payload: js::ResponsePayload) -> Response<ControlBody> {
    let mut builder = Response::builder().status(StatusCode::from_u16(payload.status).unwrap_or(StatusCode::OK));
    let mut saw_content_type = false;
    for (k, v) in &payload.headers {
        if k.eq_ignore_ascii_case("content-type") {
            saw_content_type = true;
        }
        builder = builder.header(k.as_str(), v.as_str());
    }
    if !saw_content_type {
        builder = builder.header("content-type", "text/plain; charset=utf-8");
    }
    let bytes = hyper::body::Bytes::from(payload.body);
    let boxed = Full::new(bytes).map_err(|never| match never {}).boxed();
    builder.body(boxed).unwrap()
}

fn js_error_response(status: u16, msg: String) -> Response<ControlBody> {
    let bytes = hyper::body::Bytes::from(msg);
    let boxed = Full::new(bytes).map_err(|never| match never {}).boxed();
    Response::builder()
        .status(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR))
        .header("content-type", "text/plain; charset=utf-8")
        .body(boxed)
        .unwrap()
}

// ---------------------------------------------------------------------
// JS handler worker — QuickJS runtime + context pinned to one OS thread,
// addressed via an mpsc channel so the hyper side (which is Send) can
// keep awaiting responses.
// ---------------------------------------------------------------------

mod js {
    use std::sync::mpsc;
    use std::thread;

    use anyhow::{anyhow, Result};
    use rquickjs::{Context, Function, Object, Runtime, Value};

    /// Plain-data version of a hyper::Request. Constructed on the tokio
    /// side, sent to the JS worker thread, becomes the `req` object the
    /// user's JS sees.
    #[derive(Debug, Clone, PartialEq)]
    pub struct RequestPayload {
        pub method: String,
        pub url: String,
        pub headers: Vec<(String, String)>,
        pub body_text: String,
    }

    /// Plain-data version of a hyper::Response. The JS worker converts
    /// whatever the user's handler returned into this and the tokio
    /// side rebuilds a hyper::Response from it.
    #[derive(Debug, Clone, PartialEq)]
    pub struct ResponsePayload {
        pub status: u16,
        pub headers: Vec<(String, String)>,
        pub body: String,
    }

    /// Send'able handle over an mpsc channel to the dedicated JS worker
    /// thread. Cloning is intentionally not implemented — a listener
    /// owns exactly one, wrapped in an `Arc` by the caller.
    pub struct JsHandler {
        tx: mpsc::Sender<Job>,
    }

    struct Job {
        payload: RequestPayload,
        reply: tokio::sync::oneshot::Sender<Result<ResponsePayload, String>>,
    }

    impl JsHandler {
        /// Boot a worker thread, compile the user source once, and
        /// return a Send handle. Compilation errors are surfaced
        /// synchronously so a POST that carries a bad handler can
        /// respond 400 before the listener starts accepting.
        pub fn spawn(source: String) -> Result<Self> {
            let (tx, rx) = mpsc::channel::<Job>();
            let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
            thread::Builder::new()
                .name("wasmos-js-handler".into())
                .spawn(move || run_worker(source, rx, ready_tx))
                .map_err(|e| anyhow!("spawning js worker thread: {e}"))?;
            match ready_rx.recv() {
                Ok(Ok(())) => Ok(Self { tx }),
                Ok(Err(e)) => Err(anyhow!("compiling handler: {e}")),
                Err(_) => Err(anyhow!("js worker died before signaling ready")),
            }
        }

        /// Send a request over the channel and await the JS side's
        /// answer. Errors flatten to a `String` — the caller turns them
        /// into a 500-shaped hyper response.
        pub async fn call(&self, payload: RequestPayload) -> Result<ResponsePayload, String> {
            let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
            self.tx
                .send(Job {
                    payload,
                    reply: reply_tx,
                })
                .map_err(|_| "js worker channel closed".to_string())?;
            match reply_rx.await {
                Ok(res) => res,
                Err(_) => Err("js worker dropped the reply channel".to_string()),
            }
        }
    }

    fn run_worker(
        source: String,
        rx: mpsc::Receiver<Job>,
        ready_tx: mpsc::Sender<Result<(), String>>,
    ) {
        let rt = match Runtime::new() {
            Ok(r) => r,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("Runtime::new: {e}")));
                return;
            }
        };
        let ctx = match Context::full(&rt) {
            Ok(c) => c,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("Context::full: {e}")));
                return;
            }
        };
        let normalized = normalize_source(&source);
        let compile_result: Result<(), String> = ctx.with(|ctx_inner| {
            match ctx_inner.eval::<Value, _>(normalized.as_str()) {
                Ok(v) => {
                    if !v.is_function() {
                        return Err("handler source did not evaluate to a function".to_string());
                    }
                    ctx_inner
                        .globals()
                        .set("__wasmos_handler", v)
                        .map_err(|e| format!("stashing handler: {e}"))
                }
                Err(e) => Err(format!("eval: {e}")),
            }
        });
        if let Err(e) = compile_result {
            let _ = ready_tx.send(Err(e));
            return;
        }
        let _ = ready_tx.send(Ok(()));

        while let Ok(job) = rx.recv() {
            let out = ctx.with(|ctx_inner| dispatch_once(&ctx_inner, job.payload));
            let _ = job.reply.send(out);
        }
    }

    /// Turn user source into a JS expression that yields a function.
    /// Round-5 spec:
    ///   * source starts with `(` or `function` → wrap in
    ///     `(req) => (USER_SOURCE)(req)` (a thin arrow that forwards
    ///     to the user's function-shaped expression).
    ///   * otherwise → treat it as a function body:
    ///     `(function handle(req) { USER_SOURCE })`.
    pub(super) fn normalize_source(src: &str) -> String {
        let trimmed = src.trim();
        if trimmed.starts_with('(') || trimmed.starts_with("function") {
            format!("(req) => ({trimmed})(req)")
        } else {
            format!("(function handle(req) {{ {trimmed} }})")
        }
    }

    fn dispatch_once(
        ctx: &rquickjs::Ctx<'_>,
        payload: RequestPayload,
    ) -> Result<ResponsePayload, String> {
        let req_obj = build_request_object(ctx, &payload)
            .map_err(|e| format!("building req object: {e}"))?;
        let handler: Function = ctx
            .globals()
            .get("__wasmos_handler")
            .map_err(|e| format!("fetching handler: {e}"))?;
        let ret: Value = handler
            .call((req_obj,))
            .map_err(|e| format!("calling handler: {e}"))?;
        marshal_return_value(ctx, ret)
    }

    pub(super) fn build_request_object<'js>(
        ctx: &rquickjs::Ctx<'js>,
        payload: &RequestPayload,
    ) -> rquickjs::Result<Object<'js>> {
        let obj = Object::new(ctx.clone())?;
        obj.set("method", payload.method.as_str())?;
        obj.set("url", payload.url.as_str())?;
        let hdrs = Object::new(ctx.clone())?;
        for (k, v) in &payload.headers {
            hdrs.set(k.as_str(), v.as_str())?;
        }
        obj.set("headers", hdrs)?;
        obj.set("bodyText", payload.body_text.as_str())?;
        Ok(obj)
    }

    pub(super) fn marshal_return_value<'js>(
        _ctx: &rquickjs::Ctx<'js>,
        val: Value<'js>,
    ) -> Result<ResponsePayload, String> {
        if let Some(s) = val.as_string() {
            let body = s.to_string().map_err(|e| format!("string body: {e}"))?;
            return Ok(ResponsePayload {
                status: 200,
                headers: Vec::new(),
                body,
            });
        }
        if let Some(obj) = val.as_object() {
            let status: u16 = match obj.get::<_, Value>("status") {
                Ok(v) if v.is_number() => v.as_int().unwrap_or(200) as u16,
                _ => 200,
            };
            let mut headers: Vec<(String, String)> = Vec::new();
            if let Ok(hv) = obj.get::<_, Value>("headers") {
                if let Some(h) = hv.as_object() {
                    // `Object::props::<String, String>` is a lazy iterator
                    // over own enumerable string-keyed props; each item is
                    // a `Result<(K,V)>`. We collect what parses and drop
                    // entries whose values aren't string-coercible — the
                    // dev-preview isn't the place to be strict.
                    for kv in h.props::<String, String>() {
                        if let Ok((k, v)) = kv {
                            headers.push((k, v));
                        }
                    }
                }
            }
            let body: String = match obj.get::<_, Value>("body") {
                Ok(v) if v.is_string() => v
                    .as_string()
                    .unwrap()
                    .to_string()
                    .map_err(|e| format!("body string: {e}"))?,
                Ok(v) if v.is_undefined() || v.is_null() => String::new(),
                Ok(v) => {
                    // Non-string body → coerce via JSON.stringify equivalent
                    // (rquickjs doesn't expose that directly on Value; fall
                    // back to the JS-side ToString).
                    v.as_number()
                        .map(|n| n.to_string())
                        .or_else(|| v.as_bool().map(|b| b.to_string()))
                        .unwrap_or_default()
                }
                _ => String::new(),
            };
            return Ok(ResponsePayload {
                status,
                headers,
                body,
            });
        }
        Err(format!(
            "handler returned unsupported type: {}",
            js_type_label(&val)
        ))
    }

    fn js_type_label(v: &Value) -> &'static str {
        if v.is_undefined() {
            "undefined"
        } else if v.is_null() {
            "null"
        } else if v.is_bool() {
            "boolean"
        } else if v.is_number() {
            "number"
        } else if v.is_string() {
            "string"
        } else if v.is_array() {
            "array"
        } else if v.is_object() {
            "object"
        } else if v.is_function() {
            "function"
        } else {
            "unknown"
        }
    }
}

// ---------------------------------------------------------------------
// --js-componentize path: source-hash → jco componentize → ProxyRuntime.
//
// Everything here is called from `HttpServerService::listen_componentized_js`.
// The design points:
//
//   * Source hash keys the cache. Same source → same wasm → same runtime.
//     No timestamp, no listener id, no path — we WANT two POSTs with the
//     same handler bytes to share a compiled component.
//
//   * The user JS can be either a full ComponentizeJS module (contains an
//     `addEventListener("fetch", ...)` call) or a bare handler expression
//     `(req) => resp`. In the second case we wrap it in a `fetch` handler
//     that marshals the WHATWG Request/Response types over to the plain
//     `req/resp` shape the --dev-inline-js path uses, so the two paths
//     are consistent from a user's point of view.
//
//   * The wit tree lives under `crates/cli/wit/deps/` (data files, not
//     Rust source) — bundled with `include_str!` so nothing at runtime
//     depends on cargo cache or system paths. Materialized to a temp dir
//     once per process (`OnceLock`) since jco reads from the filesystem.
// ---------------------------------------------------------------------

/// Failure modes for the componentize path. Kept typed so the HTTP
/// dispatcher can map each variant to a distinct status code without
/// squinting at error strings.
#[derive(Debug)]
pub enum ComponentizeError {
    /// The `jco componentize` invocation itself failed — a missing tool,
    /// a JS syntax error, or an internal ComponentizeJS failure. Body
    /// carries the tool's stderr. Mapped to 400.
    Tool(String),
    /// The produced wasm failed to load into wasmtime. This is a bug in
    /// our componentize pipeline (or wildly wrong host state), never
    /// user error. Mapped to 500.
    Load(String),
    /// TCP bind failed — port in use, permission denied, etc. Mapped to
    /// 500.
    Bind(String),
}

impl std::fmt::Display for ComponentizeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tool(m) => write!(f, "tool: {m}"),
            Self::Load(m) => write!(f, "load: {m}"),
            Self::Bind(m) => write!(f, "bind: {m}"),
        }
    }
}
impl std::error::Error for ComponentizeError {}

/// Human-friendly BLAKE3 prefix for structured logs — first 6 bytes.
/// Full 32 bytes in a log line would just be visual noise.
fn hex_short(hash: &[u8; 32]) -> String {
    let mut s = String::with_capacity(12);
    for b in &hash[..6] {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
    }
    s
}

pub(super) mod componentize {
    //! Everything the `--js-componentize` path needs: hash the source,
    //! wrap it into a fetch handler if it isn't already one, invoke
    //! `jco componentize`, and load the resulting wasm as a
    //! [`ProxyRuntime`]. The wit tree is bundled via `include_str!`.

    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::OnceLock;

    use anyhow::{anyhow, Result};
    use wasmtime::component::{Component, Linker};
    use wasmtime::{Config, Engine};

    use super::ComponentizeError;
    use crate::serve::{Ctx, ProxyRuntime};

    /// BLAKE3 of the RAW user source — the key we cache under. We hash
    /// before any wrapping so an equal-string POST always hits the same
    /// cache slot regardless of internal wrapping decisions.
    pub fn hash_source(src: &str) -> [u8; 32] {
        *blake3::hash(src.as_bytes()).as_bytes()
    }

    /// Decide whether a chunk of user JS is already a ComponentizeJS-
    /// shaped fetch handler. The rule (deliberately lightweight —
    /// ComponentizeJS itself does the real check on the AST): if the
    /// source contains `addEventListener` as an identifier-like token,
    /// treat it as already-wrapped; otherwise wrap. Users who genuinely
    /// want an unwrapped handler that happens to contain the substring
    /// can always name their variables differently or start their file
    /// with a `// wrapped\n` comment (the wrap function checks for
    /// `addEventListener(`, which requires the actual call syntax).
    pub fn looks_like_full_module(src: &str) -> bool {
        // Match the call form specifically to avoid false positives on a
        // string constant `"addEventListener"`. This is a heuristic, not
        // a parser — we're happy to false-positive on genuinely intended
        // handler literals; the failure mode is "user got told their
        // handler was already wrapped".
        src.contains("addEventListener(\"fetch\"")
            || src.contains("addEventListener('fetch'")
    }

    /// Wrap a bare `(req) => resp` (or `function handle(req) { ... }`)
    /// into a full ComponentizeJS fetch handler module. The wrapper
    /// marshals the WHATWG `Request` into a plain object with the same
    /// shape the `--dev-inline-js` path uses (`method`, `url`,
    /// `headers`, `bodyText`), calls the user's handler, and shapes the
    /// return back into a `Response`.
    ///
    /// Consistent shape between the two paths matters — a user should
    /// be able to write `(req) => "hi " + req.method` once and have it
    /// work in both.
    pub fn wrap_if_needed(src: &str) -> String {
        if looks_like_full_module(src) {
            return src.to_string();
        }
        // The user's source is either an expression that evaluates to a
        // function (`(req) => ...`, `function (req) { ... }`) or a
        // function body. Mirroring the rquickjs path in `js::normalize_source`.
        let trimmed = src.trim();
        let handler_expr = if trimmed.starts_with('(') || trimmed.starts_with("function") {
            format!("({trimmed})")
        } else {
            format!("(function handle(req) {{ {trimmed} }})")
        };
        format!(
            "addEventListener(\"fetch\", (event) => {{\n  \
                event.respondWith((async () => {{\n    \
                    const __handler = {handler_expr};\n    \
                    const __u = new URL(event.request.url);\n    \
                    const __req = {{\n      \
                        method: event.request.method,\n      \
                        url: __u.pathname + (__u.search || \"\"),\n      \
                        headers: {{}},\n      \
                        bodyText: await event.request.text().catch(() => \"\"),\n    \
                    }};\n    \
                    for (const [k, v] of event.request.headers) __req.headers[k] = v;\n    \
                    const __r = await Promise.resolve(__handler(__req));\n    \
                    if (typeof __r === \"string\") {{\n      \
                        return new Response(__r, {{ headers: {{ \"content-type\": \"text/plain; charset=utf-8\" }} }});\n    \
                    }}\n    \
                    if (__r && typeof __r === \"object\") {{\n      \
                        return new Response(__r.body || \"\", {{\n        \
                            status: __r.status || 200,\n        \
                            headers: __r.headers || {{}},\n      \
                        }});\n    \
                    }}\n    \
                    return new Response(String(__r));\n  \
                }})());\n\
            }});\n"
        )
    }

    /// Run the full pipeline: wrap if needed, write source + wit to a
    /// temp dir, invoke `jco componentize`, and return the resulting
    /// wasm bytes. Blocks — call from `spawn_blocking`.
    pub fn compile_source_to_component(
        source: String,
    ) -> std::result::Result<Vec<u8>, ComponentizeError> {
        let wrapped = wrap_if_needed(&source);
        let wit_dir = ensure_wit_dir()
            .map_err(|e| ComponentizeError::Tool(format!("materializing wit dir: {e}")))?;
        let work_dir = tempdir_for_this_compile()
            .map_err(|e| ComponentizeError::Tool(format!("creating work dir: {e}")))?;
        let js_path = work_dir.join("handler.js");
        std::fs::write(&js_path, wrapped.as_bytes())
            .map_err(|e| ComponentizeError::Tool(format!("writing handler.js: {e}")))?;
        let out_path = work_dir.join("out.wasm");

        let output = Command::new("jco")
            .arg("componentize")
            .arg(&js_path)
            .arg("--wit")
            .arg(wit_dir)
            .arg("--world-name")
            .arg(WORLD_NAME)
            .arg("-o")
            .arg(&out_path)
            .output()
            .map_err(|e| {
                ComponentizeError::Tool(format!(
                    "spawning `jco componentize`: {e} \
                     (install with `npm i -g @bytecodealliance/jco`)"
                ))
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            // jco writes progress to stdout; the actual error usually lands
            // on stderr. Include both so the user sees the full context.
            let msg = if stderr.trim().is_empty() {
                stdout
            } else {
                stderr
            };
            return Err(ComponentizeError::Tool(msg.trim().to_string()));
        }

        let bytes = std::fs::read(&out_path)
            .map_err(|e| ComponentizeError::Tool(format!("reading out.wasm: {e}")))?;
        // Best-effort cleanup — a failure here isn't fatal, we've already
        // read the artifact.
        let _ = std::fs::remove_dir_all(work_dir);
        Ok(bytes)
    }

    /// Build a `ProxyRuntime` from in-memory wasm bytes. Mirrors the
    /// shape of `ProxyRuntime::load` (see `crate::serve::ProxyRuntime`)
    /// but takes bytes so we don't have to keep the temp file around.
    pub fn load_runtime_from_bytes(
        bytes: &[u8],
    ) -> std::result::Result<ProxyRuntime, ComponentizeError> {
        let mut cfg = Config::new();
        cfg.wasm_component_model(true);
        let engine = std::sync::Arc::new(
            Engine::new(&cfg).map_err(|e| ComponentizeError::Load(format!("engine: {e}")))?,
        );
        let component = Component::from_binary(engine.as_ref(), bytes)
            .map_err(|e| ComponentizeError::Load(format!("component: {e}")))?;
        let mut linker: Linker<Ctx> = Linker::new(engine.as_ref());
        wasmtime_wasi::p2::add_to_linker_async(&mut linker)
            .map_err(|e| ComponentizeError::Load(format!("wasi linker: {e}")))?;
        wasmtime_wasi_http::p2::add_only_http_to_linker_async(&mut linker)
            .map_err(|e| ComponentizeError::Load(format!("wasi-http linker: {e}")))?;
        Ok(ProxyRuntime {
            engine,
            component: std::sync::Arc::new(component),
            linker: std::sync::Arc::new(linker),
        })
    }

    // -----------------------------------------------------------------
    // wit tree bundling.
    //
    // jco componentize reads wit from a directory. We ship the exact
    // set of wasi-preview2 files ComponentizeJS needs (wasi:io,
    // wasi:clocks, wasi:cli, wasi:random, wasi:http) plus a tiny world
    // file that pulls in `wasi:http/proxy`. All 22 wit files are bundled
    // via `include_str!` from `crates/cli/wit/deps/*`, so a stripped-
    // down deployment (or a fresh checkout without `cargo build` state)
    // still has everything it needs.
    // -----------------------------------------------------------------

    /// jco `--world-name` value. Kept as a constant so tests can assert
    /// on it without duplicating the string.
    pub const WORLD_NAME: &str = "handler";

    /// The world file we materialize alongside the deps. Names the
    /// package `local:handler` and includes `wasi:http/proxy@0.2.3` so
    /// the componentize output has an `wasi:http/incoming-handler`
    /// export — exactly what `wasmtime_wasi_http::p2::bindings::Proxy`
    /// wants to see.
    const WORLD_WIT: &str = "package local:handler;\n\nworld handler {\n    include wasi:http/proxy@0.2.3;\n}\n";

    /// Each element is `(relative_path_from_wit_root, contents)`. The
    /// relative path preserves the `deps/<package>/<iface>.wit` shape jco
    /// (via wit-parser) expects.
    const WIT_FILES: &[(&str, &str)] = &[
        ("deps/http/handler.wit", include_str!("../wit/deps/http/handler.wit")),
        ("deps/http/proxy.wit", include_str!("../wit/deps/http/proxy.wit")),
        ("deps/http/types.wit", include_str!("../wit/deps/http/types.wit")),
        ("deps/io/error.wit", include_str!("../wit/deps/io/error.wit")),
        ("deps/io/poll.wit", include_str!("../wit/deps/io/poll.wit")),
        ("deps/io/streams.wit", include_str!("../wit/deps/io/streams.wit")),
        ("deps/io/world.wit", include_str!("../wit/deps/io/world.wit")),
        ("deps/clocks/monotonic-clock.wit", include_str!("../wit/deps/clocks/monotonic-clock.wit")),
        ("deps/clocks/timezone.wit", include_str!("../wit/deps/clocks/timezone.wit")),
        ("deps/clocks/wall-clock.wit", include_str!("../wit/deps/clocks/wall-clock.wit")),
        ("deps/clocks/world.wit", include_str!("../wit/deps/clocks/world.wit")),
        ("deps/cli/command.wit", include_str!("../wit/deps/cli/command.wit")),
        ("deps/cli/environment.wit", include_str!("../wit/deps/cli/environment.wit")),
        ("deps/cli/exit.wit", include_str!("../wit/deps/cli/exit.wit")),
        ("deps/cli/imports.wit", include_str!("../wit/deps/cli/imports.wit")),
        ("deps/cli/run.wit", include_str!("../wit/deps/cli/run.wit")),
        ("deps/cli/stdio.wit", include_str!("../wit/deps/cli/stdio.wit")),
        ("deps/cli/terminal.wit", include_str!("../wit/deps/cli/terminal.wit")),
        ("deps/random/insecure-seed.wit", include_str!("../wit/deps/random/insecure-seed.wit")),
        ("deps/random/insecure.wit", include_str!("../wit/deps/random/insecure.wit")),
        ("deps/random/random.wit", include_str!("../wit/deps/random/random.wit")),
        ("deps/random/world.wit", include_str!("../wit/deps/random/world.wit")),
        // filesystem + sockets: pulled in transitively by `wasi:cli/imports`
        // (`include wasi:filesystem/imports@0.2.3`) which the proxy world
        // pulls via `wasi:cli/{stdout,stderr,stdin}`. Not bundling them
        // makes `jco componentize` refuse to resolve the package graph
        // even though the runtime never actually uses these interfaces —
        // wit-parser walks the whole tree before deciding what a world
        // actually needs.
        ("deps/filesystem/preopens.wit", include_str!("../wit/deps/filesystem/preopens.wit")),
        ("deps/filesystem/types.wit", include_str!("../wit/deps/filesystem/types.wit")),
        ("deps/filesystem/world.wit", include_str!("../wit/deps/filesystem/world.wit")),
        ("deps/sockets/instance-network.wit", include_str!("../wit/deps/sockets/instance-network.wit")),
        ("deps/sockets/ip-name-lookup.wit", include_str!("../wit/deps/sockets/ip-name-lookup.wit")),
        ("deps/sockets/network.wit", include_str!("../wit/deps/sockets/network.wit")),
        ("deps/sockets/tcp-create-socket.wit", include_str!("../wit/deps/sockets/tcp-create-socket.wit")),
        ("deps/sockets/tcp.wit", include_str!("../wit/deps/sockets/tcp.wit")),
        ("deps/sockets/udp-create-socket.wit", include_str!("../wit/deps/sockets/udp-create-socket.wit")),
        ("deps/sockets/udp.wit", include_str!("../wit/deps/sockets/udp.wit")),
        ("deps/sockets/world.wit", include_str!("../wit/deps/sockets/world.wit")),
    ];

    /// Materialize the bundled wit tree into a stable per-process
    /// directory (memoized in a `OnceLock`) and return its path. jco is
    /// happy to read the same tree across every invocation, so we pay
    /// this once per process.
    fn ensure_wit_dir() -> Result<PathBuf> {
        static ONCE: OnceLock<PathBuf> = OnceLock::new();
        if let Some(p) = ONCE.get() {
            return Ok(p.clone());
        }
        let base = std::env::temp_dir().join(format!(
            "wasmos-jscz-wit-{}",
            std::process::id()
        ));
        materialize_wit_tree(&base)?;
        // In the unlikely event of a race with another thread, only the
        // first `set` wins; the loser's dir is harmless and gets cleaned
        // up on next process start (temp dir).
        let _ = ONCE.set(base.clone());
        Ok(ONCE.get().cloned().unwrap_or(base))
    }

    /// Write the world file + every bundled wit dep into `base`. Split
    /// out so tests can exercise it against an ephemeral tempdir.
    pub(super) fn materialize_wit_tree(base: &Path) -> Result<()> {
        std::fs::create_dir_all(base).map_err(|e| anyhow!("mkdir {}: {e}", base.display()))?;
        let world = base.join("handler-world.wit");
        std::fs::write(&world, WORLD_WIT.as_bytes())
            .map_err(|e| anyhow!("writing world file: {e}"))?;
        for (rel, content) in WIT_FILES {
            let full = base.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| anyhow!("mkdir {}: {e}", parent.display()))?;
            }
            std::fs::write(&full, content.as_bytes())
                .map_err(|e| anyhow!("writing {}: {e}", full.display()))?;
        }
        Ok(())
    }

    /// Fresh temp dir for the current compile. Kept separate from
    /// `ensure_wit_dir` so parallel compiles don't collide on the JS
    /// source path — each POST gets its own subdir.
    fn tempdir_for_this_compile() -> Result<PathBuf> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "wasmos-jscz-src-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).map_err(|e| anyhow!("mkdir {}: {e}", dir.display()))?;
        Ok(dir)
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    /// Wrap `Args` in a top-level `Parser` so we can exercise the exact
    /// clap plumbing `wasmos registry serve` uses at runtime — mirrors
    /// the shape in `main.rs` without depending on it.
    #[derive(Parser, Debug)]
    struct TestCli {
        #[command(flatten)]
        args: Args,
    }

    #[test]
    fn args_dev_inline_js_defaults_false() {
        // Only the required positional `component` is passed → the flag
        // must default to false, mirroring `#[arg(default_value_t = false)]`.
        let cli = TestCli::try_parse_from(["wasmos", "some-component.wasm"])
            .expect("parses with just the positional component");
        assert!(!cli.args.dev_inline_js);
    }

    #[test]
    fn args_dev_inline_js_flips_when_flag_present() {
        // Regression guard: the clap attr shape (`default_value_t = false`
        // + no `action`) has to keep behaving as a boolean toggle.
        let cli =
            TestCli::try_parse_from(["wasmos", "some-component.wasm", "--dev-inline-js"])
                .expect("parses with the flag");
        assert!(cli.args.dev_inline_js);
    }

    #[test]
    fn args_js_componentize_defaults_false() {
        // Mirror of `args_dev_inline_js_defaults_false` for the new flag.
        // Same rationale: opt-in only, never accidentally live in the
        // registered service just because someone added the field to the
        // struct.
        let cli = TestCli::try_parse_from(["wasmos", "some-component.wasm"])
            .expect("parses with just the positional component");
        assert!(!cli.args.js_componentize);
    }

    #[test]
    fn args_both_js_flags_can_coexist() {
        // The task spec requires both flags to be settable at the same
        // time (with `--js-componentize` winning at request time — that
        // priority is a runtime choice in `dispatch`, not a clap
        // conflict). If clap ever grows `conflicts_with`, this test
        // fails and forces us to un-break the ergonomics.
        let cli = TestCli::try_parse_from([
            "wasmos",
            "some-component.wasm",
            "--dev-inline-js",
            "--js-componentize",
        ])
        .expect("parses with both flags");
        assert!(cli.args.dev_inline_js);
        assert!(cli.args.js_componentize);
    }

    // ---- --js-componentize path: hashing, wrapping, wit bundling ------

    #[test]
    fn componentize_source_hash_is_stable_across_calls() {
        // Cache keys must be a pure function of the source bytes — if
        // this ever regresses, the "second POST hits cache" behavior
        // silently breaks. Also assert two DIFFERENT sources hash to
        // different keys (guards against the trivial "return [0;32]"
        // implementation regression).
        let a = "(req) => 'hi ' + req.url";
        let a2 = "(req) => 'hi ' + req.url";
        let b = "(req) => 'bye ' + req.url";
        assert_eq!(componentize::hash_source(a), componentize::hash_source(a2));
        assert_ne!(componentize::hash_source(a), componentize::hash_source(b));
    }

    #[test]
    fn componentize_wrap_detects_addeventlistener_and_leaves_it_alone() {
        // If the source already looks like a full ComponentizeJS fetch
        // handler, wrapping would double-add the listener and jco would
        // emit a broken component. This is the only place the "already
        // wrapped" detection lives — a regression here means every
        // full-module POST breaks silently.
        let already = "addEventListener(\"fetch\", (e) => e.respondWith(new Response('hi')));";
        assert_eq!(
            componentize::wrap_if_needed(already),
            already,
            "full-module source should pass through unchanged"
        );
        let single_quoted = "addEventListener('fetch', (e) => e.respondWith(new Response('hi')));";
        assert_eq!(componentize::wrap_if_needed(single_quoted), single_quoted);
    }

    #[test]
    fn componentize_wrap_lifts_arrow_expression_into_fetch_handler() {
        // A bare `(req) => resp` must come out as valid syntax that
        // installs a fetch listener. We can't easily execute the output
        // in a unit test (no StarlingMonkey here), but we can assert
        // the structural properties.
        let user = "(req) => 'hi ' + req.url";
        let wrapped = componentize::wrap_if_needed(user);
        assert!(
            wrapped.contains("addEventListener(\"fetch\""),
            "wrapper installs a fetch listener: {wrapped}"
        );
        assert!(
            wrapped.contains("event.respondWith"),
            "wrapper calls respondWith: {wrapped}"
        );
        // The user's source has to appear verbatim inside the wrapper
        // (as the handler expression) — otherwise the wrapping is a lie.
        assert!(wrapped.contains(user), "user source is embedded: {wrapped}");
        assert!(
            !componentize::looks_like_full_module(user),
            "unwrapped source must not be misdetected as already-wrapped"
        );
        assert!(
            componentize::looks_like_full_module(&wrapped),
            "wrapper output must satisfy the same detector on re-check"
        );
    }

    #[test]
    fn componentize_wit_tree_materializes_into_a_readable_directory() {
        // Guards the `include_str!` bundling: if a wit file gets dropped
        // from the array or renamed at source, this fails at test time
        // instead of at first POST. Uses an ephemeral tempdir so the
        // process-wide `OnceLock` in `ensure_wit_dir` isn't touched.
        let dir = std::env::temp_dir().join(format!(
            "wasmos-jscz-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        ));
        componentize::materialize_wit_tree(&dir).expect("materializes cleanly");
        assert!(dir.join("handler-world.wit").is_file());
        assert!(dir.join("deps/http/proxy.wit").is_file());
        assert!(dir.join("deps/io/streams.wit").is_file());
        assert!(dir.join("deps/cli/stdio.wit").is_file());
        assert!(dir.join("deps/random/random.wit").is_file());
        assert!(dir.join("deps/clocks/monotonic-clock.wit").is_file());
        // Confirm the world file names the world jco is asked to build.
        let world = std::fs::read_to_string(dir.join("handler-world.wit")).unwrap();
        assert!(world.contains(&format!("world {}", componentize::WORLD_NAME)));
        // Best-effort cleanup.
        let _ = std::fs::remove_dir_all(dir);
    }

    // ---- marshalling: hyper::Request → JS-side plain payload -----------

    #[tokio::test]
    async fn marshal_request_populates_method_url_headers_and_body() {
        let req = hyper::Request::builder()
            .method("POST")
            .uri("/foo?bar=1")
            .header("host", "example.com")
            .header("x-custom", "yes")
            .body(hyper_body_from("payload-bytes"))
            .expect("valid test request");
        let payload = marshal_request(req).await.expect("marshals cleanly");
        assert_eq!(payload.method, "POST");
        assert_eq!(payload.url, "/foo?bar=1");
        // Header order isn't guaranteed — assert set membership.
        let by_key: std::collections::HashMap<_, _> =
            payload.headers.iter().cloned().collect();
        assert_eq!(by_key.get("host").map(String::as_str), Some("example.com"));
        assert_eq!(by_key.get("x-custom").map(String::as_str), Some("yes"));
        assert_eq!(payload.body_text, "payload-bytes");
    }

    // ---- marshalling: JS-side plain payload → hyper::Response ----------

    #[test]
    fn marshal_response_string_return_defaults_to_200_text_plain() {
        // The "user returned a bare string" shape from the JS handler is
        // upstream-normalized in `js::marshal_return_value`; here we
        // exercise the tokio-side conversion of that normalized payload.
        let payload = js::ResponsePayload {
            status: 200,
            headers: Vec::new(),
            body: "hello".into(),
        };
        let resp = marshal_response(payload);
        assert_eq!(resp.status(), StatusCode::OK);
        let ct = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        assert_eq!(ct, "text/plain; charset=utf-8");
        // Body — collect the boxed body to bytes and assert.
        let body_bytes = futures_block_on_body(resp.into_body());
        assert_eq!(&body_bytes[..], b"hello");
    }

    #[test]
    fn marshal_response_object_return_honors_status_headers_body() {
        let payload = js::ResponsePayload {
            status: 201,
            headers: vec![
                ("content-type".into(), "application/json".into()),
                ("x-foo".into(), "bar".into()),
            ],
            body: "{\"ok\":true}".into(),
        };
        let resp = marshal_response(payload);
        assert_eq!(resp.status(), StatusCode::CREATED);
        let ct = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        assert_eq!(ct, "application/json"); // user-supplied wins
        let xf = resp
            .headers()
            .get("x-foo")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        assert_eq!(xf, "bar");
        let body_bytes = futures_block_on_body(resp.into_body());
        assert_eq!(&body_bytes[..], br#"{"ok":true}"#);
    }

    // ---- JS-side unit checks: normalize_source + return-value marshalling.
    //
    // These run QuickJS in-process on the test thread; they're cheap and
    // stay well inside the ~seconds budget for `cargo test`.

    #[test]
    fn js_string_return_lands_as_200_text_body() {
        let rt = rquickjs::Runtime::new().unwrap();
        let ctx = rquickjs::Context::full(&rt).unwrap();
        ctx.with(|ctx| {
            let src = js::normalize_source("(req) => 'hi ' + req.method");
            let f: rquickjs::Function = ctx.eval(src.as_str()).unwrap();
            let payload = js::RequestPayload {
                method: "GET".into(),
                url: "/x".into(),
                headers: vec![],
                body_text: String::new(),
            };
            let req = js::build_request_object(&ctx, &payload).unwrap();
            let ret: rquickjs::Value = f.call((req,)).unwrap();
            let out = js::marshal_return_value(&ctx, ret).expect("string return");
            assert_eq!(out.status, 200);
            assert_eq!(out.body, "hi GET");
            assert!(out.headers.is_empty());
        });
    }

    #[test]
    fn js_object_return_lands_as_status_headers_body() {
        let rt = rquickjs::Runtime::new().unwrap();
        let ctx = rquickjs::Context::full(&rt).unwrap();
        ctx.with(|ctx| {
            let src = js::normalize_source(
                "(req) => ({ status: 202, headers: { 'x-foo': 'bar' }, body: 'ack' })",
            );
            let f: rquickjs::Function = ctx.eval(src.as_str()).unwrap();
            let payload = js::RequestPayload {
                method: "POST".into(),
                url: "/x".into(),
                headers: vec![],
                body_text: String::new(),
            };
            let req = js::build_request_object(&ctx, &payload).unwrap();
            let ret: rquickjs::Value = f.call((req,)).unwrap();
            let out = js::marshal_return_value(&ctx, ret).expect("object return");
            assert_eq!(out.status, 202);
            assert_eq!(out.body, "ack");
            let by_key: std::collections::HashMap<_, _> =
                out.headers.iter().cloned().collect();
            assert_eq!(by_key.get("x-foo").map(String::as_str), Some("bar"));
        });
    }

    // ---- helpers -------------------------------------------------------

    /// Small stand-in body type for tests — we can't construct a
    /// `hyper::body::Incoming` from outside the crate, and
    /// `marshal_request` doesn't need one: it's generic over any
    /// `hyper::body::Body`. `Full<Bytes>` satisfies the bound and yields
    /// the exact same collected bytes.
    fn hyper_body_from(s: &str) -> http_body_util::Full<hyper::body::Bytes> {
        http_body_util::Full::new(hyper::body::Bytes::from(s.to_owned()))
    }

    // Tiny blocking helpers — we don't want to pull in `futures` just for
    // tests; `tokio` gives us a current-thread runtime we can build ad-hoc.
    fn futures_block_on<F: std::future::Future>(f: F) -> F::Output {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("current-thread runtime");
        rt.block_on(f)
    }

    fn futures_block_on_body(body: ControlBody) -> hyper::body::Bytes {
        futures_block_on(async move { body.collect().await.unwrap().to_bytes() })
    }
}
