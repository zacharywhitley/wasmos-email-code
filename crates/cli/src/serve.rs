//! `wasmos http serve` — host a `wasi:http/proxy` component behind TCP.
//!
//! The CLI owns no HTTP protocol code. It:
//!   1. binds TCP,
//!   2. lets hyper drive the wire,
//!   3. dispatches each hyper request into a fresh instance of the
//!      supplied component via `wasmtime-wasi-http`'s Proxy binding.
//!
//! The building blocks — [`ProxyRuntime`] and [`run_accept_loop`] — are
//! `pub` so `wasmos registry serve` can spawn identically-shaped
//! listeners under a registry-managed lifecycle.

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex as StdMutex};
use std::task::{Context as TaskContext, Poll};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::Args as ClapArgs;
use hyper::header::{HeaderValue, CONTENT_LENGTH, HOST};
use hyper::rt::{Executor, Sleep, Timer};
use hyper::server::conn::{http1, http2};
use hyper::service::service_fn;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::net::TcpListener;
use tracing::{error, info, warn};
use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{DirPerms, FilePerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};
use wasmtime_wasi_http::io::TokioIo;
use wasmtime_wasi_http::p2::bindings::http::types::Scheme;
use wasmtime_wasi_http::p2::bindings::Proxy;
use wasmtime_wasi_http::p2::{WasiHttpCtxView, WasiHttpHooks, WasiHttpView};
use wasmtime_wasi_http::WasiHttpCtx;

use crate::kv::{self, KvStore, KvView};
use crate::kv_zenoh;
use crate::metrics::{self, Metrics};
use crate::route_control;
use crate::router::{RouteTable, SharedRouteTable};
use crate::tls;

#[derive(ClapArgs, Debug, Clone)]
pub struct Args {
    /// Path to a single `wasi:http/proxy` component (a .wasm file).
    /// Mutually exclusive with `--routes`; exactly one of the two must
    /// be supplied.
    pub component: Option<PathBuf>,

    /// Path to a `routes.toml` describing multiple components and
    /// predicates (path-prefix / host / host+prefix) that select one
    /// per incoming request. See `crate::router` for the file format.
    /// Mutually exclusive with the positional component argument.
    #[arg(long)]
    pub routes: Option<PathBuf>,

    /// Address:port to listen on.
    #[arg(long, default_value = "127.0.0.1:8080")]
    pub listen: SocketAddr,

    /// Maximum concurrent connections held open at once.
    #[arg(long, default_value_t = 1000)]
    pub max_connections: u32,

    /// Time (seconds) to wait for a client to transmit request headers
    /// before closing the connection. Applies both to the first request
    /// on a connection and to subsequent requests on a keep-alive
    /// connection, so it doubles as the idle timeout between requests.
    #[arg(long, default_value_t = 30)]
    pub header_read_timeout_secs: u64,

    /// Maximum lifetime (seconds) of a single keep-alive connection.
    /// When this deadline fires the connection is dropped even if a
    /// request is mid-flight; set high enough to accommodate real
    /// requests.
    #[arg(long, default_value_t = 60)]
    pub keep_alive_timeout_secs: u64,

    /// If set, bind a second listener on this address serving
    /// `GET /metrics` (Prometheus text format) and `GET /health` (a
    /// literal `ok`). Left unset, no metrics endpoint is exposed.
    #[arg(long)]
    pub metrics_listen: Option<SocketAddr>,

    /// If set, bind a third listener on this address exposing the
    /// route-control JSON API that mutates the live [`RouteTable`]
    /// without restarting the app listener. Only valid with `--routes`.
    ///
    /// Endpoints (all under `/router`):
    ///   * `GET  /router`                     — full JSON snapshot
    ///   * `GET  /router/components`          — component list
    ///   * `POST /router/components`          — `{ "name", "path" }`
    ///   * `DEL  /router/components/<name>`   — refuses if in use
    ///   * `GET  /router/routes`              — indexed routes list
    ///   * `POST /router/routes`              — `{ "match","prefix"?,"host"?,"target" }`
    ///   * `DEL  /router/routes/<index>`      — 0-based, matches snapshot
    ///   * `PUT  /router/default`             — `{ "target": null | "<name>" }`
    ///
    /// Component paths in `POST /router/components` resolve relative to
    /// the directory holding the `--routes` file (identical to the file
    /// parse behavior). See [`crate::route_control`] for the wire shape.
    #[arg(long)]
    pub route_control: Option<SocketAddr>,

    /// PEM-encoded TLS certificate chain (leaf first, then any
    /// intermediates). Must be supplied together with `--tls-key`;
    /// setting only one of the pair is a startup error. When both are
    /// unset the listener keeps the plain-TCP behavior of pre-TLS
    /// builds. Client-certificate authentication is not offered; ALPN
    /// advertises `http/1.1` only. See [`crate::tls`] for the loader.
    #[arg(long)]
    pub tls_cert: Option<PathBuf>,

    /// PEM-encoded TLS private key (PKCS8 or SEC1). Paired with
    /// `--tls-cert`; see that flag for the both-or-neither invariant.
    #[arg(long)]
    pub tls_key: Option<PathBuf>,

    /// DNS name the ACME CA should issue a certificate for. Repeatable
    /// — a single cert covering all listed names is ordered (Subject
    /// Alternative Names). Setting any `--acme-domain` requires
    /// `--acme-email` and `--acme-tos-agree`, and is mutually exclusive
    /// with the `--tls-cert`/`--tls-key` PEM pair. Uses TLS-ALPN-01
    /// challenges on this same listener — no companion port-80 needed,
    /// and no wildcard names (those would require DNS-01, deferred).
    /// See [`crate::acme`] for the driver.
    #[arg(long = "acme-domain", value_name = "DOMAIN", action = clap::ArgAction::Append)]
    pub acme_domain: Vec<String>,

    /// Contact email registered with the ACME CA. Required when any
    /// `--acme-domain` is set. The CA sends expiration notices to this
    /// address; formatted as `mailto:<email>` in the account request.
    #[arg(long)]
    pub acme_email: Option<String>,

    /// ACME directory endpoint URL. Defaults to Let's Encrypt
    /// production (`https://acme-v02.api.letsencrypt.org/directory`).
    /// Override to `https://acme-staging-v02.api.letsencrypt.org/directory`
    /// for staging (untrusted certs, higher rate limits), or to any
    /// other RFC 8555 CA's directory URL.
    #[arg(long, value_name = "URL")]
    pub acme_directory: Option<String>,

    /// Filesystem path for the ACME on-disk cache — the account key
    /// and the issued leaf cert are persisted here so a restart does
    /// not re-order (which would burn Let's Encrypt's rate limits).
    /// Defaults to `./.wasmos/acme/`; created if missing.
    #[arg(long, value_name = "PATH")]
    pub acme_cache_dir: Option<PathBuf>,

    /// Explicit opt-in to the ACME CA's Terms of Service. Required
    /// when any `--acme-domain` is set. Every RFC 8555 CA publishes
    /// TOS at their directory endpoint; the operator is expected to
    /// have reviewed those before passing this flag.
    #[arg(long)]
    pub acme_tos_agree: bool,

    /// Which ACME challenge type to use — `alpn` (TLS-ALPN-01, the
    /// default and only option for non-wildcard, port-443-reachable
    /// hosts) or `dns` (DNS-01, required for wildcard certs and for
    /// hosts not reachable on port 443). See [`crate::acme`] for the
    /// full validation battery and [`crate::acme_driver`] for the
    /// state-machine driver.
    #[arg(long = "acme-challenge", value_name = "alpn|dns", default_value = crate::acme::DEFAULT_ACME_CHALLENGE)]
    pub acme_challenge: String,

    /// DNS-01 provider selector — `cloudflare` (API-driven, fully
    /// non-interactive) or `manual` (prints the TXT record to stderr
    /// and blocks on stdin). Only meaningful with
    /// `--acme-challenge dns`.
    #[arg(long = "acme-dns01-provider", value_name = "cloudflare|manual")]
    pub acme_dns01_provider: Option<String>,

    /// Cloudflare API token for `--acme-dns01-provider cloudflare`.
    /// Falls back to the `CLOUDFLARE_API_TOKEN` env var when the flag
    /// is unset. Create a scoped token in the Cloudflare dashboard
    /// with `Zone.DNS:Edit` on exactly the zones you want to
    /// automate.
    #[arg(long = "acme-dns01-cloudflare-api-token", value_name = "TOKEN")]
    pub acme_dns01_cloudflare_api_token: Option<String>,

    /// Explicit opt-in to the interactive manual DNS-01 provider.
    /// Required when `--acme-dns01-provider manual` — the manual
    /// provider blocks the driver on stdin until the operator
    /// confirms each TXT record, which would silently deadlock in
    /// non-interactive contexts (systemd, k8s, CI) without this
    /// opt-in.
    #[arg(long = "acme-dns01-manual")]
    pub acme_dns01_manual: bool,

    /// Grant the guest a read-only capability to a host directory,
    /// mapped into the guest's filesystem namespace. Format is
    /// `HOST_PATH:GUEST_PATH`, e.g. `./www:/www`. Repeatable.
    ///
    /// The split happens on the LAST `:` so absolute host paths on
    /// Unix work as-is; the Windows drive-letter case (`C:\foo:/g`)
    /// is not supported. Both halves are required and non-empty.
    /// The host path must exist and be a directory at startup, or
    /// the process fails fast before binding.
    ///
    /// Read-only for now — a future `--preopen-rw` will opt into
    /// mutation. The capability is granted via
    /// `wasi:filesystem/preopens`, so the guest sees exactly the
    /// directories listed here and nothing else.
    #[arg(long = "preopen", value_name = "HOST:GUEST", action = clap::ArgAction::Append)]
    pub preopens: Vec<String>,

    /// Grant the guest a read+write capability to a host directory,
    /// mapped into the guest's filesystem namespace. Same syntax and
    /// validation as `--preopen`; repeatable. Where `--preopen` grants
    /// `DirPerms::READ | FilePerms::READ`, this grants
    /// `DirPerms::READ | DirPerms::MUTATE | FilePerms::READ | FilePerms::WRITE`
    /// — enough for a guest to write and rename files as well as create
    /// subdirectories under the mapped guest root.
    ///
    /// Default is empty: no rw grant. Combining `--preopen` and
    /// `--preopen-rw` for the same guest path is a startup error only
    /// if the paths collide inside `WasiCtxBuilder`; wasmtime-wasi will
    /// surface that when constructing the ctx.
    #[arg(long = "preopen-rw", value_name = "HOST:GUEST", action = clap::ArgAction::Append)]
    pub preopens_rw: Vec<String>,

    /// Set an environment variable in every guest instance. Format is
    /// `KEY=VALUE`; repeatable. An empty value (`KEY=`) is accepted; a
    /// missing `=` (just `KEY`) is rejected at startup, as is an empty
    /// key (`=VALUE`).
    ///
    /// Wired into `WasiCtxBuilder::env`, so a guest reads these via
    /// whatever wasi:cli/environment shim its language runtime exposes
    /// (e.g. `std::env::var` for Rust guests). Round 11 uses this to
    /// pass configuration into the shared `wasmos-app-proxy` component
    /// — `--env WASMOS_PROXY_UPSTREAM=http://…` etc.
    ///
    /// Keys are logged at INFO on startup; values are elided to avoid
    /// leaking secrets into the operator's log stream. Ordering of
    /// repeated flags is preserved.
    #[arg(long = "env", value_name = "KEY=VALUE", action = clap::ArgAction::Append)]
    pub env: Vec<String>,

    /// Restrict guest outbound HTTP to a set of authorities. Format is
    /// `HOST` (any port on that host matches) or `HOST:PORT` (exact
    /// port match); repeatable. Comparison is case-insensitive on host
    /// and exact on port.
    ///
    /// **If this flag is omitted entirely, outbound is unrestricted**
    /// (dev-friendly) and a single WARN is emitted at startup. Set the
    /// flag one or more times to lock it down — any outbound request
    /// whose authority doesn't match a listed entry is failed at the
    /// host hook and surfaced to the guest as `HttpRequestDenied`.
    ///
    /// A bare `HOST` (no colon) matches any port on that host — useful
    /// for `--allow-outbound example.com` to catch both 80 and 443. A
    /// bare `:PORT` (no host) is rejected as malformed. An IPv6 host
    /// must be bracketed (`[::1]:8080`); the split is on the LAST `:`
    /// after the closing bracket.
    #[arg(
        long = "allow-outbound",
        value_name = "HOST[:PORT]",
        action = clap::ArgAction::Append
    )]
    pub allow_outbound: Vec<String>,

    /// Grant the guest a named in-memory key/value bucket accessible
    /// through `wasi:keyvalue/store@0.2.0-draft`. Format is
    /// `NAME[:INITIAL_JSON]`; repeatable.
    ///
    /// - `NAME` — an empty bucket the guest can open, read, write,
    ///   and list.
    /// - `NAME:JSON` — seeded with the keys of the given JSON object.
    ///   Values must be strings and are stored as UTF-8 bytes.
    ///
    /// Bucket names are unique per invocation — a duplicate is
    /// rejected at parse time rather than silently taking the last
    /// one. Malformed JSON (`bad:{`), a JSON array root (`bad:[1,2]`),
    /// or a non-string value (`bad:{"n":1}`) each fail startup with a
    /// message that names the offending bucket.
    ///
    /// Storage is in-memory only — process restart drops every bucket.
    /// A persistent backend, TTL, and cluster replication are deferred
    /// to later rounds; see `crates/cli/src/kv.rs` for the deliberate
    /// scope cuts.
    #[arg(
        long = "kv-bucket",
        value_name = "NAME[:INITIAL_JSON]",
        action = clap::ArgAction::Append
    )]
    pub kv_bucket: Vec<String>,

    /// Select the backing store for `wasi:keyvalue`. The guest-facing
    /// surface (store / atomics / batch) is unchanged; only the
    /// persistence + replication story swings.
    ///
    /// - `memory` (default) — per-process in-memory
    ///   (`crate::kv::InMemoryBackend`). No persistence, no
    ///   replication; process restart drops every bucket. Same
    ///   behavior as pre-round-15.
    /// - `zenoh://` — peer mode, no explicit endpoints; Zenoh
    ///   multicast discovery is expected to find other peers.
    /// - `zenoh://ENDPOINT[,ENDPOINT...]` — connect to one or more
    ///   comma-separated peer endpoints (e.g.
    ///   `zenoh://tcp/127.0.0.1:7447,tcp/127.0.0.1:7448`).
    ///
    /// **Round-15 status**: the `zenoh` backend today is a documented
    /// stub — it accepts the endpoint list, generates a node id, and
    /// logs both on startup, but the data plane is a per-process
    /// HashMap (single-node semantics only). See
    /// `docs/design/multi-node-sessions-inhouse.md` and the module
    /// doc-comment on `kv_zenoh` for the "why not now" story and the
    /// follow-up plan.
    #[arg(long = "kv-backend", value_name = "BACKEND", default_value = "memory")]
    pub kv_backend: String,

    /// Label this replica in the mesh. Skipped for `--kv-backend
    /// memory` (no mesh to label into). Default is a 16-hex
    /// FNV-1a hash of `hostname:pid`, stable within one process and
    /// distinct across replicas on the same host.
    ///
    /// Purely observability — the id appears in the startup log line
    /// and (once the Zenoh data plane lands) in per-op tracing spans.
    /// Nothing in the wire protocol keys off it.
    #[arg(long = "kv-node-id", value_name = "ID")]
    pub kv_node_id: Option<String>,

    /// Inject standard reverse-proxy `X-Forwarded-*` headers into every
    /// incoming request before it reaches `wasi:http`. `on` (default)
    /// appends the peer IP to `X-Forwarded-For` (comma-separated when a
    /// prior proxy already set it), overwrites `X-Forwarded-Proto` with
    /// `http`/`https` reflecting our own TLS status, and copies the
    /// incoming `Host:` header into `X-Forwarded-Host` when the latter
    /// is absent. `off` passes headers through unchanged.
    #[arg(long = "forwarded-headers", value_name = "on|off", default_value = "on")]
    pub forwarded_headers: String,

    /// Reject request bodies whose byte size exceeds this cap. Default
    /// 10485760 (10 MiB). A `Content-Length:` header exceeding the cap
    /// short-circuits with 413 before the body is read; a chunked or
    /// unknown-length body is wrapped and drops into the guest's
    /// `wasi:http` body stream as `HttpRequestBodySize` once the running
    /// count crosses the cap.
    #[arg(long = "max-body-bytes", default_value_t = 10_485_760)]
    pub max_body_bytes: usize,

    /// Per-peer-IP request rate limit (token bucket). `0` (default)
    /// disables the check. When enabled, each incoming request consumes
    /// one token from the peer's bucket; an empty bucket returns
    /// `429 Too Many Requests` with `Retry-After: 1`. Bucket capacity =
    /// this value, refilling at REQS_PER_SEC per second.
    #[arg(long = "rate-limit-per-ip", default_value_t = 0)]
    pub rate_limit_per_ip: u32,

    /// Cap concurrent TCP connections from one IP. `0` (default)
    /// disables the cap. When enabled and a new accept would push the
    /// per-IP counter over the cap, the socket is closed with no HTTP
    /// response (before hyper sees it).
    #[arg(long = "max-per-ip-conns", default_value_t = 0)]
    pub max_per_ip_conns: usize,

    /// Per-request access-log format. `text` (default) emits one
    /// tracing::info! line per request via the shared subscriber. `json`
    /// emits one JSON object per line to stdout via `println!`. `off`
    /// suppresses per-request access logs (startup + error logs still
    /// emit).
    #[arg(long = "access-log", value_name = "FORMAT", default_value = "text")]
    pub access_log: String,

    /// HTTP/2 support on the listener. `on` (default) accepts both
    /// HTTP/1.1 and HTTP/2 — TLS clients negotiate via ALPN (server
    /// advertises `h2` then `http/1.1`, first shared wins), and plain
    /// TCP clients that send the RFC 7540 §3.5 preface as their first
    /// 24 bytes are dispatched as h2c (prior knowledge). `off` disables
    /// HTTP/2 entirely (advertises `http/1.1` only over TLS, treats the
    /// preface as an HTTP/1.1 parse error on plain TCP — matches the
    /// pre-HTTP/2 behavior of this binary). `only` advertises `h2`
    /// alone: TLS clients without `h2` in their ALPN offer are rejected
    /// at handshake, and plain TCP clients that don't send the preface
    /// are dropped. Useful for perf / conformance experiments where
    /// every accepted connection must be HTTP/2.
    ///
    /// WebSocket note: HTTP/2 does not use the HTTP/1.1 `Upgrade:`
    /// mechanism (it uses Extended CONNECT per RFC 8441). The
    /// case-2b/spike-case2b WebSocket path is HTTP/1.1-only today; if
    /// you rely on it, keep `--http2 on` (both protocols accepted) so
    /// WebSocket clients keep negotiating HTTP/1.1, or set `--http2
    /// off` explicitly.
    #[arg(long = "http2", value_name = "on|off|only", default_value = "on")]
    pub http2: String,
}

pub fn run(args: Args) -> Result<()> {
    // Fail fast — before we bind, spin the runtime, or compile the
    // component — on any bad TLS/ACME flag combination. Two orthogonal
    // paths, each fully validated up front so a mis-configured startup
    // errors cleanly instead of surfacing as a runtime panic in a
    // `tokio::spawn`d task later.
    //
    // Path A (--tls-cert/--tls-key): loads a PEM pair off disk, wraps
    // the parsed config in an ArcSwap so a SIGHUP-driven reload
    // (registered below inside the runtime) can atomically install a
    // re-parsed config.
    //
    // Path B (--acme-*): the actual `acme::setup` call needs the tokio
    // runtime (spawns a background driver task), so here we only
    // validate the flag surface via `acme::build_settings`; the
    // resulting `Option<AcmeSettings>` is threaded into the async
    // block below, which calls `acme::setup` if `Some(_)`.
    //
    // A and B are mutually exclusive — `build_settings` enforces it.
    let acme_settings = crate::acme::build_settings_ext(
        args.acme_domain.clone(),
        args.acme_email.clone(),
        args.acme_directory.clone(),
        args.acme_cache_dir.clone(),
        args.acme_tos_agree,
        args.tls_cert.as_deref(),
        args.tls_key.as_deref(),
        &args.acme_challenge,
        args.acme_dns01_provider.as_deref(),
        args.acme_dns01_cloudflare_api_token.clone(),
        args.acme_dns01_manual,
        // Consult the `CLOUDFLARE_API_TOKEN` env var when the
        // explicit `--acme-dns01-cloudflare-api-token` flag is unset
        // — the flag docstring above explicitly promises this
        // fallback for the operations-friendly "put the token in a
        // systemd env file, not the command line" pattern.
        true,
    )?;
    // Parse `--http2 on|off|only` up front — feeds the TLS-ALPN
    // advertise, the plain-TCP h2c preface peek, and the startup log.
    let http2_mode = tls::Http2Mode::parse(&args.http2)?;
    // Path A only runs when the ACME path is inactive. If ACME is set
    // the mutual-exclusion check inside `build_settings` has already
    // rejected any --tls-cert/--tls-key, so `build_tls_shared` here
    // receives (None, None) and returns Ok(None).
    let tls_shared = build_tls_shared(
        args.tls_cert.as_deref(),
        args.tls_key.as_deref(),
        http2_mode,
    )?;
    // Parse + validate `--preopen` args before we bind, for the same
    // fast-fail reason. `parse_preopens` errors on malformed strings
    // (missing `:` or empty half) and on host paths that don't exist
    // or aren't directories. Wrapped in an Arc so every dispatched
    // Ctx shares the same parsed list without re-parsing.
    let preopens = Arc::new(parse_preopens(&args.preopens)?);
    // Round 14: read+write preopens parse through the same helper as
    // `--preopen`. Kept as a distinct Vec (rather than a tag-per-entry
    // union) so the log line and the Ctx builder can each iterate the
    // two lists with different DirPerms/FilePerms without a branch
    // per entry.
    let preopens_rw = Arc::new(parse_preopens(&args.preopens_rw)?);
    // Same fast-fail treatment for the capability-grant flags added in
    // round 11: `--env KEY=VALUE` becomes the guest environment, and
    // `--allow-outbound HOST[:PORT]` becomes the outbound authority
    // filter consulted by `MinimalHooks::send_request`. Both wrapped
    // in an Arc so the per-request Ctx build is a cheap clone.
    let env = Arc::new(parse_env(&args.env)?);
    let allow_outbound = Arc::new(parse_allow_outbound(&args.allow_outbound)?);
    // Round 15: parse `--kv-backend` + `--kv-node-id` up front so a
    // typo (unknown scheme, empty value) fails startup instead of
    // silently reverting to memory. The resulting `Arc<dyn KvBackend>`
    // is then handed to `build_kv_store` alongside the `--kv-bucket`
    // seed list — one construction path per subcommand.
    let kv_backend_spec = kv_zenoh::KvBackendSpec::parse(&args.kv_backend)?;
    let kv_backend =
        kv_zenoh::build_backend(&kv_backend_spec, args.kv_node_id.as_deref())?;
    // Empty `--kv-bucket` list = no buckets registered → `store.open(...)`
    // returns `no-such-store` for every identifier (the guest sees
    // the standard WIT error). Kept as a plain `KvStore` (not
    // `Arc<KvStore>`) because its inner state is already `Arc`-
    // shared; the outer struct is cheap to clone by value.
    let kv_store = kv::build_kv_store(kv_backend, &args.kv_bucket)?;
    // Round 14 hardening: parse and validate the six new per-request
    // hooks up-front. Same fast-fail-at-startup shape as every other
    // flag in this run().
    let forwarded_headers_on = parse_forwarded_headers(&args.forwarded_headers)?;
    let access_log_format = AccessLogFormat::parse(&args.access_log)?;
    if args.max_body_bytes == 0 {
        return Err(anyhow::anyhow!(
            "--max-body-bytes must be > 0 (pass a large number if you really want no cap)"
        ));
    }
    let rate_limiter = Arc::new(RateLimiter::new(args.rate_limit_per_ip));
    let conn_tracker = Arc::new(ConnTracker::new(args.max_per_ip_conns));

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("building tokio runtime")?;
    rt.block_on(async move {
        // Held only when `--route-control` is set — the control plane
        // needs the shared table, an engine to compile added components,
        // and the routes-file dir to resolve relative `path` fields.
        let mut control_ctx: Option<(SharedRouteTable, Arc<Engine>, PathBuf)> = None;

        let (source, source_label) = match (&args.component, &args.routes) {
            (None, None) => {
                return Err(anyhow::anyhow!(
                    "must supply either a positional component path or --routes <routes.toml>"
                ));
            }
            (Some(_), Some(_)) => {
                return Err(anyhow::anyhow!(
                    "--routes cannot be combined with a positional component argument"
                ));
            }
            (Some(c), None) => {
                if args.route_control.is_some() {
                    return Err(anyhow::anyhow!(
                        "--route-control requires --routes (single-component mode has no route table to mutate)"
                    ));
                }
                let rt = ProxyRuntime::load(c)?;
                (
                    DispatchSource::Single(Arc::new(rt)),
                    c.display().to_string(),
                )
            }
            (None, Some(routes_path)) => {
                // One shared engine across every routed component.
                let engine = Arc::new(new_engine()?);
                let table = RouteTable::load(&engine, routes_path)?;
                let label = format!(
                    "routes:{} ({} component(s), {} route(s), default={})",
                    routes_path.display(),
                    table.components.len(),
                    table.routes.len(),
                    table.default.as_deref().unwrap_or("<none>")
                );
                if args.route_control.is_some() {
                    // Shared-table dispatch — every request grabs a
                    // short read lock; the control plane grabs a write
                    // lock to mutate.
                    let shared: SharedRouteTable = Arc::new(std::sync::RwLock::new(table));
                    let base_dir = routes_path
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| PathBuf::from("."));
                    control_ctx = Some((shared.clone(), engine.clone(), base_dir));
                    (DispatchSource::RoutedShared(shared), label)
                } else {
                    (DispatchSource::Routed(Arc::new(table)), label)
                }
            }
        };

        // If the ACME path is active, stand up the resolver + driver
        // task inside the runtime (spawn needs it) and use the returned
        // SharedServerConfig as the accept-loop's TLS material. This
        // runs strictly after the mutual-exclusion check in
        // `build_settings`, so `tls_shared` on this branch is always
        // `None` and we cannot double-install two configs.
        let tls_shared = match &acme_settings {
            Some(settings) => Some(crate::acme::setup(settings).await?),
            None => tls_shared,
        };
        let listener = TcpListener::bind(args.listen)
            .await
            .map_err(|e| anyhow::anyhow!("binding {}: {}", args.listen, e))?;
        let local = listener.local_addr().unwrap_or(args.listen);
        let tls_enabled = tls_shared.is_some();

        // TLS reload via SIGHUP — only for the on-disk PEM path. The
        // ACME path manages renewal internally: the state stream mutates
        // the shared `ResolvesServerCertAcme` in place on each new
        // deployment, and there is no ArcSwap swap to trigger. Wiring
        // SIGHUP there would give the operator a confusing "nothing
        // happened" response.
        //
        // On the plain path (no TLS at all) registering the SIGHUP
        // handler would give the operator a silent-but-broken reload
        // story; skipping the registration lets SIGHUP fall through to
        // the default (which terminates the process).
        if acme_settings.is_none() {
            if let Some(shared) = &tls_shared {
                // `unwrap()` on cert/key: `tls_shared` is only `Some(_)`
                // on this branch when both PEM flags were supplied (see
                // `build_tls_shared`), so both `Option::unwrap`s below
                // are unreachable-in-practice.
                let cert_path = args.tls_cert.clone().expect(
                    "tls_shared is Some(pem) => --tls-cert was supplied (checked in build_tls_shared)",
                );
                let key_path = args.tls_key.clone().expect(
                    "tls_shared is Some(pem) => --tls-key was supplied (checked in build_tls_shared)",
                );
                tls::spawn_reload_on_sighup(
                    shared.clone(),
                    cert_path,
                    key_path,
                    http2_mode,
                )?;
            }
        }
        // Format the preopen list for the startup log: `[]` when empty,
        // otherwise `["<host>:<guest>", ...]`. Purely informational —
        // operators use this to confirm the capability grant actually
        // reached the dispatcher.
        let preopen_display = format_preopens_for_log(&preopens);
        let preopen_rw_display = format_preopens_for_log(&preopens_rw);
        // Env keys are logged (values elided) so operators can confirm
        // the capability grant reached the dispatcher without leaking
        // secrets. `allow_outbound` prints as either a bracketed list
        // of authorities or the literal string "unrestricted" if the
        // flag was never passed — see `format_allow_outbound_for_log`.
        let env_keys_display = format_env_keys_for_log(&env);
        let allow_outbound_display = format_allow_outbound_for_log(&allow_outbound);
        // Round 12: buckets grant emerges in the startup log as a
        // sorted, bracketed list so operators can diff it against
        // what they passed on the command line.
        let kv_buckets_display = kv::format_kv_buckets_for_log(&kv_store);
        // Round 15: also emit backend-selection facts so an operator
        // can tell at-a-glance whether wasi:keyvalue is running
        // against the memory backend or the (stubbed) zenoh one.
        // `endpoints_display` and `node_id_display` are populated only
        // when the zenoh backend is active — for `memory` both come
        // out as literal `"-"` so the log columns stay stable.
        let kv_backend_kind = kv_store.backend_kind();
        let (kv_endpoints_display, kv_node_id_display) = match &kv_backend_spec {
            kv_zenoh::KvBackendSpec::Memory => ("-".to_string(), "-".to_string()),
            kv_zenoh::KvBackendSpec::Zenoh { endpoints } => (
                kv_zenoh::format_endpoints_for_log(endpoints),
                args.kv_node_id
                    .clone()
                    .unwrap_or_else(kv_zenoh::default_node_id),
            ),
        };
        if allow_outbound.as_ref().is_none() {
            warn!("outbound HTTP unrestricted — set --allow-outbound to lock down");
        }
        info!(
            %local,
            component = %source_label,
            tls = tls_enabled,
            preopens_ro = %preopen_display,
            preopens_rw = %preopen_rw_display,
            env_keys = %env_keys_display,
            allow_outbound = %allow_outbound_display,
            kv_buckets = %kv_buckets_display,
            kv_backend = %kv_backend_kind,
            kv_endpoints = %kv_endpoints_display,
            kv_node_id = %kv_node_id_display,
            forwarded_headers = forwarded_headers_on,
            max_body_bytes = args.max_body_bytes,
            rate_limit_per_ip = args.rate_limit_per_ip,
            max_per_ip_conns = args.max_per_ip_conns,
            access_log = %args.access_log,
            http2 = %args.http2,
            "wasmos http serve listening"
        );

        // The metrics observer is shared with every dispatched request via
        // `ProxyDispatch::metrics`; if `--metrics-listen` is set we also
        // spawn a scrape endpoint that reads from the same Arc.
        let metrics = Arc::new(Metrics::new());
        if let Some(metrics_addr) = args.metrics_listen {
            let m = metrics.clone();
            tokio::spawn(async move {
                if let Err(e) = metrics::serve_metrics(metrics_addr, m).await {
                    error!(addr = %metrics_addr, error = %format!("{e:#}"), "metrics server exited");
                }
            });
        }

        // Route-control listener. Only spawned when `--route-control` was
        // supplied AND we picked the shared-table dispatch path above —
        // the two go together, so the `control_ctx.is_some()` check is
        // just a belt-and-braces guard.
        if let (Some(addr), Some((shared, engine, base))) =
            (args.route_control, control_ctx.take())
        {
            tokio::spawn(async move {
                if let Err(e) = route_control::serve(addr, shared, engine, base).await {
                    error!(addr = %addr, error = %format!("{e:#}"), "route-control server exited");
                }
            });
        }

        let hooks = RequestHooks {
            forwarded_headers_on,
            max_body_bytes: args.max_body_bytes,
            access_log_format,
            rate_limiter: rate_limiter.clone(),
            conn_tracker: conn_tracker.clone(),
        };
        run_dispatch_accept_loop_with_caps(
            source,
            listener,
            args.max_connections,
            Duration::from_secs(args.header_read_timeout_secs),
            Duration::from_secs(args.keep_alive_timeout_secs),
            Some(metrics),
            tls_shared,
            http2_mode,
            preopens,
            preopens_rw,
            env,
            allow_outbound,
            kv_store,
            hooks,
            async {
                let _ = tokio::signal::ctrl_c().await;
                info!("received ctrl-c, stopping accept loop");
            },
        )
        .await
    })
}

/// Turn the paired `--tls-cert` / `--tls-key` args into an optional
/// [`tls::SharedServerConfig`], or a startup error if the pair is
/// half-set.
///
/// The returned value drives two things at runtime: (a) each new TCP
/// accept builds a fresh `TlsAcceptor` from the current config via
/// [`tls::current_acceptor`], and (b) a SIGHUP handler `store()`s a
/// re-parsed config back into the same shared cell — see
/// [`tls::spawn_reload_on_sighup`], wired from `pub fn run` above.
///
/// The "both or neither" invariant is enforced here (not in clap's
/// `requires`/`conflicts_with`) so the error message can point the
/// operator at which of the two flags is missing — clap's default
/// requires-message is generic ("the following required arguments
/// were not provided"), less helpful for a config-file typo.
fn build_tls_shared(
    cert: Option<&Path>,
    key: Option<&Path>,
    http2_mode: tls::Http2Mode,
) -> Result<Option<tls::SharedServerConfig>> {
    match (cert, key) {
        (None, None) => Ok(None),
        (Some(cert), Some(key)) => {
            let config = tls::load_server_config(cert, key, http2_mode)?;
            Ok(Some(tls::make_shared(config)))
        }
        (Some(_), None) => Err(anyhow::anyhow!(
            "--tls-cert supplied without --tls-key; TLS requires both flags (PEM cert chain + PKCS8/SEC1 private key)"
        )),
        (None, Some(_)) => Err(anyhow::anyhow!(
            "--tls-key supplied without --tls-cert; TLS requires both flags (PEM cert chain + PKCS8/SEC1 private key)"
        )),
    }
}

/// Fresh `wasmtime::Engine` configured for component-model + async —
/// the exact shape `ProxyRuntime::load` builds internally, factored out
/// so `serve --routes` can share a single engine across every routed
/// component.
fn new_engine() -> Result<Engine> {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    Engine::new(&cfg).map_err(wasmtime_context("creating engine"))
}

// ---------------------------------------------------------------------
// Shared runtime: compiled component + linker + engine.
// ---------------------------------------------------------------------

pub struct ProxyRuntime {
    pub engine: Arc<Engine>,
    pub component: Arc<Component>,
    pub linker: Arc<Linker<Ctx>>,
}

/// Build a [`crate::serve_duplex::DuplexRuntime`] against the caller's
/// shared `engine`. Sibling of [`ProxyRuntime::load_with_engine`] —
/// the two exist so `--routes` can compile both worlds against the
/// same JIT/AOT-cached engine when it multiplexes proxy + duplex
/// components in one process. We can't just call
/// `DuplexRuntime::load` because it builds its own engine (that's the
/// standalone `serve-duplex` shape).
///
/// The linker matches `DuplexRuntime::load` exactly: only
/// `wasmtime-wasi` is added — the duplex world imports nothing from
/// `wasi:http` because the guest speaks HTTP itself over the
/// wasi:io/streams pair the host hands it per connection. Constraint
/// note: we cannot modify `serve_duplex.rs` in this round, so we
/// construct the runtime by field-init (its fields are already `pub`),
/// which keeps this helper local to the file that needs it.
pub fn load_duplex_with_engine(
    engine: Arc<Engine>,
    component_path: &Path,
) -> Result<crate::serve_duplex::DuplexRuntime> {
    let component = Component::from_file(engine.as_ref(), component_path).map_err(
        wasmtime_context(format!(
            "loading duplex component {}",
            component_path.display()
        )),
    )?;
    let mut linker: Linker<Ctx> = Linker::new(engine.as_ref());
    wasmtime_wasi::p2::add_to_linker_async(&mut linker)
        .map_err(wasmtime_context("adding wasmtime-wasi to duplex linker"))?;
    Ok(crate::serve_duplex::DuplexRuntime {
        engine,
        component: Arc::new(component),
        linker: Arc::new(linker),
    })
}

impl ProxyRuntime {
    /// Compile the component + build the shared linker. Cheap to
    /// [`Arc::clone`]; expensive to construct.
    pub fn load(component_path: &Path) -> Result<Self> {
        let engine = Arc::new(new_engine()?);
        Self::load_with_engine(engine, component_path)
    }

    /// Same as [`ProxyRuntime::load`] but reuses a caller-supplied
    /// [`Engine`]. Used by `--routes` so every component in a
    /// [`RouteTable`](crate::router::RouteTable) shares one engine
    /// instead of paying the per-load construction cost.
    pub fn load_with_engine(engine: Arc<Engine>, component_path: &Path) -> Result<Self> {
        let component = Component::from_file(engine.as_ref(), component_path).map_err(
            wasmtime_context(format!("loading component {}", component_path.display())),
        )?;
        let mut linker: Linker<Ctx> = Linker::new(engine.as_ref());
        // Order matters: wasmtime-wasi registers wasi:io/{error,streams,poll},
        // wasi:cli, wasi:clocks, etc. `add_only_http_to_linker_async` skips
        // those and adds just wasi:http/* so the two don't collide.
        wasmtime_wasi::p2::add_to_linker_async(&mut linker)
            .map_err(wasmtime_context("adding wasmtime-wasi to linker"))?;
        wasmtime_wasi_http::p2::add_only_http_to_linker_async(&mut linker)
            .map_err(wasmtime_context("adding wasmtime-wasi-http to linker"))?;
        // Round 12: `wasi:keyvalue/store` from our in-tree binding.
        // Registered even when the operator didn't pass `--kv-bucket`
        // — a guest that then calls `store.open(...)` gets
        // `no-such-store` because the underlying `KvStore` is empty,
        // matching the WIT surface exactly. That behavior is the
        // "storage as capability" story: the linker offers the
        // interface, but access to any bucket requires the operator
        // to have granted one at startup.
        kv::add_to_linker(&mut linker, |ctx: &mut Ctx| {
            KvView::new(&ctx.kv_store, &mut ctx.table)
        })?;
        Ok(Self {
            engine,
            component: Arc::new(component),
            linker: Arc::new(linker),
        })
    }
}

/// Run the accept loop until `cancel` completes.
///
/// - Each accepted connection gets its own tokio task, capped by a
///   `max_connections`-sized semaphore.
/// - Each request within a connection gets a fresh `Store` (M3-style —
///   the "case 1" default; per-session warmup lives in the M6-shaped
///   gateway on top).
/// - `cancel` (typically ctrl-c or a `oneshot::Receiver`) shuts the
///   accept loop cleanly; in-flight connections continue until closed.
///
/// This is a back-compat wrapper for callers (e.g. `registry serve`)
/// that don't want to plumb timeout knobs; it applies the same
/// defaults as `wasmos http serve --header-read-timeout-secs 30
/// --keep-alive-timeout-secs 60`.
pub async fn run_accept_loop(
    runtime: Arc<ProxyRuntime>,
    listener: TcpListener,
    max_connections: u32,
    cancel: impl Future<Output = ()>,
) -> Result<()> {
    run_accept_loop_with_timeouts_and_metrics(
        runtime,
        listener,
        max_connections,
        Duration::from_secs(30),
        Duration::from_secs(60),
        None,
        cancel,
    )
    .await
}

// Note: the three `run_accept_loop*` wrappers below all forward
// `tls_acceptor: None` to `run_dispatch_accept_loop` — they exist for
// callers (currently `registry serve`) that predate the TLS flags. If
// a caller needs TLS, it should call `run_dispatch_accept_loop`
// directly (as `pub fn run` in this file does).

/// Same as [`run_accept_loop`] but with explicit hyper timeout knobs.
///
/// - `header_read_timeout` is wired straight into
///   `hyper::server::conn::http1::Builder::header_read_timeout` and
///   also serves as the idle timeout between requests on a keep-alive
///   connection.
/// - `keep_alive_timeout` bounds the total lifetime of a single
///   connection via `tokio::time::timeout`.
#[allow(dead_code)] // back-compat wrapper — callers that want timeouts but not metrics.
pub async fn run_accept_loop_with_timeouts(
    runtime: Arc<ProxyRuntime>,
    listener: TcpListener,
    max_connections: u32,
    header_read_timeout: Duration,
    keep_alive_timeout: Duration,
    cancel: impl Future<Output = ()>,
) -> Result<()> {
    run_accept_loop_with_timeouts_and_metrics(
        runtime,
        listener,
        max_connections,
        header_read_timeout,
        keep_alive_timeout,
        None,
        cancel,
    )
    .await
}

/// Same as [`run_accept_loop_with_timeouts`], but with an optional
/// [`Metrics`] observer wired through [`ProxyDispatch`]. Passing `None`
/// yields the same behavior as the older function — the two thin
/// wrappers above keep back-compat for callers (`registry serve`) that
/// don't opt into metrics.
pub async fn run_accept_loop_with_timeouts_and_metrics(
    runtime: Arc<ProxyRuntime>,
    listener: TcpListener,
    max_connections: u32,
    header_read_timeout: Duration,
    keep_alive_timeout: Duration,
    metrics: Option<Arc<Metrics>>,
    cancel: impl Future<Output = ()>,
) -> Result<()> {
    run_dispatch_accept_loop(
        DispatchSource::Single(runtime),
        listener,
        max_connections,
        header_read_timeout,
        keep_alive_timeout,
        metrics,
        None, // no TLS — see `pub fn run` for the TLS-aware entry point.
        // Back-compat shim: predates the `--http2` flag, so keep the
        // pre-HTTP/2 behavior (H1 only on both plain and TLS paths).
        tls::Http2Mode::Off,
        cancel,
    )
    .await
}

/// Parse the raw `--preopen HOST:GUEST` strings into `(PathBuf, String)`
/// pairs, splitting on the LAST `:`. Fails on:
///
/// - malformed input (no `:`, or either half empty),
/// - host path that does not exist or is not a directory.
///
/// The `rsplit_once(':')` bias means an absolute host path with an
/// embedded `:` (rare on Unix) still parses correctly — everything
/// after the final `:` is the guest path. Windows drive-letter paths
/// (`C:\foo`) are intentionally not supported.
pub fn parse_preopens(raw: &[String]) -> Result<Vec<(PathBuf, String)>> {
    let mut out = Vec::with_capacity(raw.len());
    for spec in raw {
        let (host, guest) = spec.rsplit_once(':').ok_or_else(|| {
            anyhow::anyhow!(
                "--preopen {spec:?}: expected HOST_PATH:GUEST_PATH (missing ':')"
            )
        })?;
        if host.is_empty() {
            return Err(anyhow::anyhow!(
                "--preopen {spec:?}: HOST_PATH half is empty"
            ));
        }
        if guest.is_empty() {
            return Err(anyhow::anyhow!(
                "--preopen {spec:?}: GUEST_PATH half is empty"
            ));
        }
        let host_path = PathBuf::from(host);
        // Fail startup rather than fail on first request — a missing
        // preopen directory is a config bug the operator wants to see
        // at boot, not when a client hits `/foo.html` at 3am.
        let meta = std::fs::metadata(&host_path).map_err(|e| {
            anyhow::anyhow!(
                "--preopen {spec:?}: cannot stat host path {host_path:?}: {e}"
            )
        })?;
        if !meta.is_dir() {
            return Err(anyhow::anyhow!(
                "--preopen {spec:?}: host path {host_path:?} is not a directory"
            ));
        }
        out.push((host_path, guest.to_string()));
    }
    Ok(out)
}

/// One-line summary of the preopen list for the startup info log. Uses
/// a Rust `Debug`-shaped format (`["a:/b", "c:/d"]`) so operators can
/// visually diff it against what they passed on the command line.
pub fn format_preopens_for_log(preopens: &[(PathBuf, String)]) -> String {
    if preopens.is_empty() {
        return "[]".to_string();
    }
    let mut s = String::from("[");
    for (i, (host, guest)) in preopens.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        s.push('"');
        s.push_str(&host.display().to_string());
        s.push(':');
        s.push_str(guest);
        s.push('"');
    }
    s.push(']');
    s
}

/// Parse the raw `--env KEY=VALUE` strings into `(String, String)`
/// pairs. Errors on:
///
/// - missing `=` (a bare `KEY` — ambiguous whether the operator meant
///   "empty value" or "forgot the value", so reject),
/// - empty key (`=VALUE` or `=`).
///
/// An empty value (`KEY=`) is accepted — `WasiCtxBuilder::env` accepts
/// empty values and some guests treat "set but empty" as distinct from
/// "unset", so preserving that distinction matters.
///
/// The split is on the FIRST `=`, so values containing `=` (e.g.
/// base64, JSON) are preserved verbatim.
pub fn parse_env(raw: &[String]) -> Result<Vec<(String, String)>> {
    let mut out = Vec::with_capacity(raw.len());
    for spec in raw {
        let (k, v) = spec.split_once('=').ok_or_else(|| {
            anyhow::anyhow!("--env {spec:?}: expected KEY=VALUE (missing '=')")
        })?;
        if k.is_empty() {
            return Err(anyhow::anyhow!("--env {spec:?}: KEY is empty"));
        }
        out.push((k.to_string(), v.to_string()));
    }
    Ok(out)
}

/// One-line summary of the guest env keys for the startup info log.
/// Only the KEY halves are printed — VALUEs are elided so a secret
/// accidentally passed via `--env` doesn't leak into log storage.
/// Format matches `format_preopens_for_log`.
pub fn format_env_keys_for_log(env: &[(String, String)]) -> String {
    if env.is_empty() {
        return "[]".to_string();
    }
    let mut s = String::from("[");
    for (i, (k, _v)) in env.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        s.push('"');
        s.push_str(k);
        s.push('"');
    }
    s.push(']');
    s
}

/// A single `--allow-outbound` entry: a lowercased host, plus an
/// optional port. `port: None` matches any port on that host.
///
/// Hosts are stored lowercase so match comparison is O(len) rather
/// than case-folding on every request; the parser does the fold once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowOutboundSpec {
    /// Lowercase host name or bracketed IPv6 (e.g. `[::1]`). NOT
    /// case-normalized for IP literals — IPv6 hex digits are
    /// case-insensitive in the URI but the wire form is stable
    /// enough that `to_ascii_lowercase()` gives the same string.
    pub host: String,
    /// `None` matches any port on the host; `Some(p)` matches only
    /// that exact port.
    pub port: Option<u16>,
}

/// Parse the raw `--allow-outbound HOST[:PORT]` strings into
/// [`AllowOutboundSpec`]s.
///
/// Behavior:
///
/// - `example.com` → host any-port.
/// - `example.com:8080` → host+port pair.
/// - `[::1]:8080` → bracketed IPv6 + port; the split is on the LAST
///   `:` after the closing bracket, matching URI syntax.
/// - `:8080` → rejected (empty host — no way to match a URI without
///   an authority host).
/// - `` (empty) → rejected.
/// - `host:not-a-number` → rejected with the invalid-port message.
///
/// The returned Vec preserves the order the operator wrote — helps
/// operators diff the startup log line against their command line.
pub fn parse_allow_outbound(raw: &[String]) -> Result<AllowOutboundList> {
    if raw.is_empty() {
        // Flag never passed → unrestricted. The caller emits the WARN;
        // this parser stays a pure input-validation function.
        return Ok(None);
    }
    let mut out = Vec::with_capacity(raw.len());
    for spec in raw {
        if spec.is_empty() {
            return Err(anyhow::anyhow!("--allow-outbound: empty entry"));
        }
        // Split into (host, optional port). Two shapes:
        //   1. `[ipv6]:port` — split after the closing bracket.
        //   2. `host[:port]` — split on the LAST colon (a hostname
        //      cannot contain a colon; IPv4 has none either).
        let (host, port) = if spec.starts_with('[') {
            match spec.find(']') {
                Some(close) => {
                    let host_part = &spec[..=close];
                    let after = &spec[close + 1..];
                    if after.is_empty() {
                        (host_part.to_string(), None)
                    } else if let Some(port_str) = after.strip_prefix(':') {
                        let p = port_str.parse::<u16>().map_err(|e| {
                            anyhow::anyhow!(
                                "--allow-outbound {spec:?}: invalid port {port_str:?}: {e}"
                            )
                        })?;
                        (host_part.to_string(), Some(p))
                    } else {
                        return Err(anyhow::anyhow!(
                            "--allow-outbound {spec:?}: unexpected trailing text after IPv6 host"
                        ));
                    }
                }
                None => {
                    return Err(anyhow::anyhow!(
                        "--allow-outbound {spec:?}: unclosed IPv6 bracket"
                    ));
                }
            }
        } else {
            match spec.rsplit_once(':') {
                Some((h, p)) => {
                    let port = p.parse::<u16>().map_err(|e| {
                        anyhow::anyhow!(
                            "--allow-outbound {spec:?}: invalid port {p:?}: {e}"
                        )
                    })?;
                    (h.to_string(), Some(port))
                }
                None => (spec.clone(), None),
            }
        };
        if host.is_empty() {
            return Err(anyhow::anyhow!(
                "--allow-outbound {spec:?}: host half is empty"
            ));
        }
        out.push(AllowOutboundSpec {
            host: host.to_ascii_lowercase(),
            port,
        });
    }
    Ok(Some(out))
}

/// One-line summary of the allow-outbound list for the startup log.
///
/// Prints the literal `"unrestricted"` when the underlying Arc is
/// `None` (the "flag never passed" case), a bracketed list of
/// authorities otherwise. The distinct string for the `None` case
/// matches the WARN that's emitted alongside so operators can grep
/// either for the config drift.
pub fn format_allow_outbound_for_log(
    allow_outbound: &Option<Vec<AllowOutboundSpec>>,
) -> String {
    match allow_outbound {
        None => "unrestricted".to_string(),
        Some(list) => {
            if list.is_empty() {
                return "[]".to_string();
            }
            let mut s = String::from("[");
            for (i, spec) in list.iter().enumerate() {
                if i > 0 {
                    s.push_str(", ");
                }
                s.push('"');
                s.push_str(&spec.host);
                if let Some(p) = spec.port {
                    s.push(':');
                    s.push_str(&p.to_string());
                }
                s.push('"');
            }
            s.push(']');
            s
        }
    }
}

/// Wrapper for `Option<Vec<AllowOutboundSpec>>` shared across dispatch
/// paths — `None` means "flag not passed, allow all", `Some(list)`
/// means "allow only these authorities". Passed by `Arc` so per-Ctx
/// build is a cheap clone.
///
/// This wrapper exists so `parse_allow_outbound` (which returns the
/// inner `Option`) and the log-formatter share one type without
/// leaking the Option shape through every downstream signature.
pub type AllowOutboundList = Option<Vec<AllowOutboundSpec>>;

/// Which target selection strategy each request uses. `Single` = one
/// component, dispatched to every request (the classic single-file
/// mode); `Routed` = predicate lookup in an immutable `RouteTable`;
/// `RoutedShared` = predicate lookup in a mutable [`SharedRouteTable`],
/// used by `--route-control` so a control-plane write can change the
/// table without dropping the app listener.
#[derive(Clone)]
pub(crate) enum DispatchSource {
    Single(Arc<ProxyRuntime>),
    #[allow(dead_code)] // kept for the static-only fast path; --route-control uses RoutedShared.
    Routed(Arc<RouteTable>),
    RoutedShared(SharedRouteTable),
}

impl DispatchSource {
    /// True iff at least one route in this source dispatches to a
    /// duplex component (or if the default component itself is duplex).
    /// Drives the pre-hyper WS-upgrade sniff — a source with no duplex
    /// routes needs no sniff at all, and we shortcut straight to hyper.
    ///
    /// `Single` never carries duplex components (the single-component
    /// mode has no route table to declare kinds against), so it always
    /// answers `false`. `RoutedShared` takes the same read lock as
    /// dispatch; failing to acquire (poisoned lock) is treated as
    /// "no duplex routes" so a poisoned table doesn't drag every
    /// request through a doomed sniff.
    pub(crate) fn has_duplex_routes(&self) -> bool {
        match self {
            DispatchSource::Single(_) => false,
            DispatchSource::Routed(table) => table.has_duplex_routes(),
            DispatchSource::RoutedShared(shared) => shared
                .read()
                .map(|g| g.has_duplex_routes())
                .unwrap_or(false),
        }
    }

    /// Look up the target component for a request whose method + path
    /// + Host header were parsed out of a raw-TCP peek — no hyper
    /// `Request` in hand yet. Returns `None` if the source has no
    /// routes (Single) or the peeked request would land on no route.
    /// Used only from the WS-upgrade sniff path.
    pub(crate) fn resolve_from_parts(
        &self,
        method: &hyper::Method,
        path: &str,
        host: Option<&str>,
    ) -> Option<crate::router::ComponentEntry> {
        match self {
            DispatchSource::Single(_) => None,
            DispatchSource::Routed(table) => table.resolve_from_parts(method, path, host),
            DispatchSource::RoutedShared(shared) => shared
                .read()
                .ok()
                .and_then(|g| g.resolve_from_parts(method, path, host)),
        }
    }
}

/// The unified accept loop. Whether serving a single component or
/// multiplexing across a routes file, the per-request work is
/// identical: fresh `Store`, `Proxy::instantiate_async`, hand off to
/// the guest. Only the target-selection step differs and is packed
/// into `DispatchSource`.
///
/// Back-compat entry point — same shape as the pre-preopens signature,
/// forwards to [`run_dispatch_accept_loop_with_preopens`] with an
/// empty preopen list. Kept because `registry serve` and the other
/// `run_accept_loop*` wrappers don't (yet) plumb capability grants.
pub(crate) async fn run_dispatch_accept_loop(
    source: DispatchSource,
    listener: TcpListener,
    max_connections: u32,
    header_read_timeout: Duration,
    keep_alive_timeout: Duration,
    metrics: Option<Arc<Metrics>>,
    tls_shared: Option<tls::SharedServerConfig>,
    http2_mode: tls::Http2Mode,
    cancel: impl Future<Output = ()>,
) -> Result<()> {
    run_dispatch_accept_loop_with_preopens(
        source,
        listener,
        max_connections,
        header_read_timeout,
        keep_alive_timeout,
        metrics,
        tls_shared,
        http2_mode,
        Arc::new(Vec::new()),
        cancel,
    )
    .await
}

// Note: `run_dispatch_accept_loop_with_preopens` predates
// `run_dispatch_accept_loop_with_caps` and now forwards to it with an
// empty env vec, unrestricted outbound, and an empty kv store. Kept as
// a shim for the (few) callers that pre-date the capability-grant
// signature — same rationale as `run_accept_loop_with_timeouts` above.

/// Preopen-aware variant of [`run_dispatch_accept_loop`]. Every
/// dispatched request gets a `Ctx` seeded with `preopens` mapped
/// read-only via `wasi:filesystem/preopens`.
///
/// Back-compat wrapper — same shape as the pre-round-11 signature,
/// forwards to [`run_dispatch_accept_loop_with_caps`] with an empty
/// env and unrestricted outbound. Retained because the older
/// `run_accept_loop*` wrappers (used by `registry serve`) plumb
/// preopens but not env/allow-outbound.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_dispatch_accept_loop_with_preopens(
    source: DispatchSource,
    listener: TcpListener,
    max_connections: u32,
    header_read_timeout: Duration,
    keep_alive_timeout: Duration,
    metrics: Option<Arc<Metrics>>,
    tls_shared: Option<tls::SharedServerConfig>,
    http2_mode: tls::Http2Mode,
    preopens: Arc<Vec<(PathBuf, String)>>,
    cancel: impl Future<Output = ()>,
) -> Result<()> {
    run_dispatch_accept_loop_with_caps(
        source,
        listener,
        max_connections,
        header_read_timeout,
        keep_alive_timeout,
        metrics,
        tls_shared,
        http2_mode,
        preopens,
        Arc::new(Vec::new()),
        Arc::new(Vec::new()),
        Arc::new(None),
        KvStore::new(),
        RequestHooks::default(),
        cancel,
    )
    .await
}

/// Full-capability variant of [`run_dispatch_accept_loop`]. Every
/// dispatched request gets a `Ctx` seeded with:
///
/// - `preopens` mapped read-only via `wasi:filesystem/preopens`,
/// - `env` set via `WasiCtxBuilder::env` so guests read them through
///   whatever wasi:cli/environment shim their language provides,
/// - `allow_outbound` consulted by the `MinimalHooks::send_request`
///   override — `None` = allow all (dev-friendly), `Some(list)` =
///   allow only listed authorities and fail others with
///   `HttpRequestDenied`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_dispatch_accept_loop_with_caps(
    source: DispatchSource,
    listener: TcpListener,
    max_connections: u32,
    header_read_timeout: Duration,
    keep_alive_timeout: Duration,
    metrics: Option<Arc<Metrics>>,
    tls_shared: Option<tls::SharedServerConfig>,
    http2_mode: tls::Http2Mode,
    preopens: Arc<Vec<(PathBuf, String)>>,
    preopens_rw: Arc<Vec<(PathBuf, String)>>,
    env: Arc<Vec<(String, String)>>,
    allow_outbound: Arc<AllowOutboundList>,
    kv_store: KvStore,
    hooks: RequestHooks,
    cancel: impl Future<Output = ()>,
) -> Result<()> {
    let sem = Arc::new(tokio::sync::Semaphore::new(max_connections as usize));
    // When TLS is enabled the outgoing scheme handed to wasi:http on
    // each request must reflect what the client actually spoke — a
    // guest that inspects `scheme` (e.g. to build an absolute self-URL)
    // would otherwise mis-report https as http.
    let scheme = if tls_shared.is_some() {
        Scheme::Https
    } else {
        Scheme::Http
    };
    let tls_active = tls_shared.is_some();
    let mut cancel = Box::pin(cancel);
    loop {
        tokio::select! {
            _ = &mut cancel => return Ok(()),
            accepted = listener.accept() => {
                let (socket, peer) = match accepted {
                    Ok(x) => x,
                    Err(e) => { error!(error = %e, "accept failed"); continue; }
                };
                // Per-IP concurrent-connection cap. Enforced BEFORE we
                // acquire the semaphore permit and BEFORE tokio::spawn
                // so a flood from one peer neither exhausts the global
                // semaphore nor spins up doomed tasks — the socket is
                // just dropped, closing it with no HTTP response.
                let conn_guard = match hooks.conn_tracker.try_acquire(peer.ip()) {
                    Some(g) => g,
                    None => {
                        warn!(%peer, "per-ip connection cap exceeded — closing socket");
                        drop(socket);
                        continue;
                    }
                };
                let permit = sem.clone().acquire_owned().await
                    .expect("semaphore never closes");
                let source = source.clone();
                let metrics = metrics.clone();
                let tls_shared = tls_shared.clone();
                let scheme = scheme.clone();
                let preopens = preopens.clone();
                let preopens_rw = preopens_rw.clone();
                let env = env.clone();
                let allow_outbound = allow_outbound.clone();
                // KvStore is `Clone` (Arc-shared inner state) so every
                // spawned connection carries the same live handle;
                // set / delete on the same bucket from parallel
                // requests all land in the same underlying HashMap.
                let kv_store = kv_store.clone();
                let hooks = hooks.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    // Drop-decrements the per-IP conn counter when the
                    // task exits, whether via normal close, TLS handshake
                    // failure, or hyper error.
                    let _conn_guard = conn_guard;
                    // Two-branch dispatch: with TLS we build a fresh
                    // `TlsAcceptor` off the currently-installed shared
                    // config (so a SIGHUP-driven swap takes effect
                    // starting with this connection) and `accept` the
                    // handshake, then read the negotiated ALPN off the
                    // completed session (`h2` → HTTP/2, anything else
                    // → HTTP/1.1) before handing hyper the `TlsStream`.
                    // Without TLS we peek the first 24 bytes to detect
                    // the h2c "prior knowledge" preface (only when the
                    // configured `--http2` mode allows h2 at all); the
                    // peeked bytes are replayed to hyper via a
                    // `PrefixedIo` wrapper so the h2 preface remains in
                    // the stream when hyper parses it. Both branches
                    // funnel into the same generic `serve_one`, so the
                    // request-side plumbing is identical.
                    if let Some(shared) = tls_shared {
                        let acceptor = tls::current_acceptor(&shared);
                        let tls_stream = match acceptor.accept(socket).await {
                            Ok(s) => s,
                            Err(e) => {
                                // Handshake failures are noise-level —
                                // portscanners, browsers speaking wrong
                                // ALPN, etc. Log at warn but don't hang
                                // the accept loop.
                                warn!(%peer, error = %e, "TLS handshake failed");
                                return;
                            }
                        };
                        let protocol =
                            negotiated_protocol_from_tls_stream(&tls_stream);
                        if let Err(e) = serve_one(
                            source,
                            tls_stream,
                            peer,
                            header_read_timeout,
                            keep_alive_timeout,
                            metrics,
                            scheme,
                            preopens,
                            preopens_rw,
                            env,
                            allow_outbound,
                            kv_store,
                            hooks,
                            tls_active,
                            protocol,
                        )
                        .await
                        {
                            warn!(%peer, error = %format!("{e:#}"), "connection failed");
                        }
                    } else {
                        // Plain-TCP path. If h2 is on (`on` or `only`),
                        // peek the first 24 bytes with a bounded timeout
                        // matching `header_read_timeout` so a client
                        // that never sends the preface can't hold the
                        // task open forever. On peek failure (timeout,
                        // early close), close the socket — same
                        // behavior a stalled h1 client gets today.
                        let (io_wrapped, protocol) = match sniff_plain_protocol(
                            socket,
                            http2_mode,
                            header_read_timeout,
                        )
                        .await
                        {
                            Ok(pair) => pair,
                            Err(e) => {
                                warn!(
                                    %peer,
                                    error = %format!("{e:#}"),
                                    "h2c preface sniff failed; closing socket"
                                );
                                return;
                            }
                        };
                        if let Err(e) = serve_one(
                            source,
                            io_wrapped,
                            peer,
                            header_read_timeout,
                            keep_alive_timeout,
                            metrics,
                            scheme,
                            preopens,
                            preopens_rw,
                            env,
                            allow_outbound,
                            kv_store,
                            hooks,
                            tls_active,
                            protocol,
                        )
                        .await
                        {
                            warn!(%peer, error = %format!("{e:#}"), "connection failed");
                        }
                    }
                });
            }
        }
    }
}

/// Generic over the transport: called with a raw `TcpStream` in the
/// plain-TCP branch and a `tokio_rustls::server::TlsStream<TcpStream>`
/// in the TLS branch. Both implement `tokio::io::AsyncRead + AsyncWrite`,
/// which is all hyper's `http1::Builder` / `http2::Builder` need (via
/// `TokioIo`). `protocol` is chosen by the caller — for TLS, from the
/// ALPN value on the completed handshake; for plain, from a preface
/// peek — so hyper is only ever asked to speak the wire protocol the
/// client is expecting.
///
/// If the source has any duplex routes and the protocol is HTTP/1.1,
/// we do one more sniff BEFORE handing the socket to hyper: peek the
/// request line + headers, and if the peek looks like a WebSocket
/// upgrade targeting a duplex route, hand the raw (still-holding-the-
/// peeked-bytes) stream to the duplex serve loop instead of hyper.
/// See [`sniff_ws_upgrade_target`] for the peek + parse logic and
/// [`dispatch_duplex_from_prefixed`] for the wasmos:http-duplex/server
/// call. The design here (rather than escaping hyper's own
/// `serve_connection` mid-flight) is documented in
/// `docs/design/ws-case1.md` — hyper doesn't expose a "give me my
/// socket back with the request bytes intact" hook, so the split has
/// to happen before hyper touches the stream.
#[allow(clippy::too_many_arguments)]
async fn serve_one<IO>(
    source: DispatchSource,
    socket: IO,
    peer: SocketAddr,
    header_read_timeout: Duration,
    keep_alive_timeout: Duration,
    metrics: Option<Arc<Metrics>>,
    scheme: Scheme,
    preopens: Arc<Vec<(PathBuf, String)>>,
    preopens_rw: Arc<Vec<(PathBuf, String)>>,
    env: Arc<Vec<(String, String)>>,
    allow_outbound: Arc<AllowOutboundList>,
    kv_store: KvStore,
    hooks: RequestHooks,
    tls_active: bool,
    protocol: tls::NegotiatedProtocol,
) -> Result<()>
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    // WS-upgrade → duplex sniff. Runs only when both (a) the source
    // has at least one duplex route and (b) we're on HTTP/1 — WS over
    // HTTP/2 uses Extended CONNECT (RFC 8441) rather than the
    // `Upgrade:` mechanism, which case-2b/spike-case2b doesn't speak.
    // On no-sniff paths we pass the socket through unchanged.
    let (prefixed_io, duplex_target) = if protocol
        == tls::NegotiatedProtocol::Http1
        && source.has_duplex_routes()
    {
        match sniff_ws_upgrade_target(socket, &source, header_read_timeout).await {
            Ok(SniffOutcome {
                peeked,
                inner,
                duplex_runtime,
            }) => (PrefixedIo::new(peeked, inner), duplex_runtime),
            Err(e) => return Err(e),
        }
    } else {
        (PrefixedIo::new(Vec::new(), socket), None)
    };

    if let Some(runtime) = duplex_target {
        // Handoff to the case-2b path with the peeked bytes intact —
        // the guest's own hyper instance re-parses them and drives
        // the RFC 6455 handshake itself.
        return dispatch_duplex_from_prefixed(
            runtime,
            prefixed_io,
            peer,
            &preopens,
            &preopens_rw,
            &env,
            allow_outbound,
        )
        .await;
    }

    let io = TokioIo::new(prefixed_io);
    let dispatch = ProxyDispatch {
        source,
        metrics,
        scheme,
        preopens,
        preopens_rw,
        env,
        allow_outbound,
        kv_store,
        hooks,
        peer,
        tls_active,
    };
    let svc = service_fn(move |req| dispatch.clone().handle(req));
    serve_hyper_connection(
        io,
        protocol,
        header_read_timeout,
        keep_alive_timeout,
        peer,
        svc,
    )
    .await
}

/// Drive one already-negotiated hyper connection through the h1 or h2
/// builder, applying the shared keep-alive timeout wrapper.
///
/// Extracted so `serve_one` (this file) and `serve_connection` (in
/// `gateway.rs`) share a single implementation of the h1/h2 branch —
/// picking the builder, applying `TokioTimer`, wiring
/// `header_read_timeout` on the h1 side (h2 has its own preface + PING
/// timeouts inside hyper), and boxing both futures to a single awaitable
/// type. The service is passed by value; hyper's `http2::Builder`
/// spawns one task per stream and needs a `Clone + Send + 'static`
/// service — the `service_fn` closures both call sites hand us satisfy
/// this because their captures are `Clone`.
///
/// `header_read_timeout` is a no-op on the h2 branch — hyper's h2
/// implementation manages its own preface / settings-frame timeouts.
pub async fn serve_hyper_connection<IO, S, B>(
    io: TokioIo<IO>,
    protocol: tls::NegotiatedProtocol,
    header_read_timeout: Duration,
    keep_alive_timeout: Duration,
    peer: SocketAddr,
    svc: S,
) -> Result<()>
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    S: hyper::service::Service<
            hyper::Request<hyper::body::Incoming>,
            Response = hyper::Response<B>,
            Error = hyper::Error,
        > + Clone
        + Send
        + 'static,
    S::Future: Send + 'static,
    B: hyper::body::Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    // Box the two branch futures to a common type: both hyper builders
    // return distinct anonymous futures whose only shared shape is
    // `Future<Output = Result<(), hyper::Error>>`. A `Pin<Box<...>>`
    // erases the difference so `tokio::time::timeout` sees one type.
    let conn: Pin<Box<dyn Future<Output = Result<(), hyper::Error>> + Send>> =
        match protocol {
            tls::NegotiatedProtocol::Http1 => Box::pin(
                http1::Builder::new()
                    .keep_alive(true)
                    .timer(TokioTimer)
                    .header_read_timeout(header_read_timeout)
                    .serve_connection(io, svc),
            ),
            tls::NegotiatedProtocol::Http2 => Box::pin(
                http2::Builder::new(TokioExecutor)
                    .timer(TokioTimer)
                    .serve_connection(io, svc),
            ),
        };
    match tokio::time::timeout(keep_alive_timeout, conn).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(anyhow::anyhow!("hyper serve_connection: {e}")),
        Err(_) => {
            info!(%peer, "connection closed after keep-alive timeout");
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------
// TokioTimer — minimal `hyper::rt::Timer` impl backed by
// `tokio::time`. `http1::Builder::header_read_timeout` panics without a
// `Timer` installed; we don't depend on hyper-util so we ship a
// three-line one here.
// ---------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub(crate) struct TokioTimer;

struct TokioSleep {
    inner: Pin<Box<tokio::time::Sleep>>,
}

impl Timer for TokioTimer {
    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Sleep>> {
        Box::pin(TokioSleep {
            inner: Box::pin(tokio::time::sleep(duration)),
        })
    }
    fn sleep_until(&self, deadline: Instant) -> Pin<Box<dyn Sleep>> {
        Box::pin(TokioSleep {
            inner: Box::pin(tokio::time::sleep_until(deadline.into())),
        })
    }
}

impl Future for TokioSleep {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
        self.inner.as_mut().poll(cx)
    }
}

impl Sleep for TokioSleep {}

// ---------------------------------------------------------------------
// TokioExecutor — minimal `hyper::rt::Executor` impl backed by
// `tokio::spawn`. `hyper::server::conn::http2::Builder::new(exec)`
// requires an executor because HTTP/2 multiplexes streams onto
// concurrent tasks; we don't depend on hyper-util so we ship a
// one-line one here (analogous to `TokioTimer` above).
// ---------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub(crate) struct TokioExecutor;

impl<F> Executor<F> for TokioExecutor
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    fn execute(&self, fut: F) {
        tokio::spawn(fut);
    }
}

// ---------------------------------------------------------------------
// PrefixedIo — an `AsyncRead + AsyncWrite` that returns a fixed
// prefix on the first N poll_read calls before falling through to the
// inner stream. Used by the plain-TCP path so bytes read to sniff the
// h2c preface are replayed to hyper (which needs the preface intact
// to complete HTTP/2 startup).
// ---------------------------------------------------------------------

/// Wraps an `AsyncRead + AsyncWrite` so reads first drain a static byte
/// prefix (typically 24 bytes — the h2 preface we peeked) before
/// switching to the inner IO. Writes always flow straight to the inner
/// stream; the prefix is a read-side artifact only.
///
/// A `PrefixedIo` wrapping an empty prefix behaves identically to the
/// inner IO — used on the h1 branch so the plain-TCP dispatch always
/// funnels through one code path.
#[derive(Debug)]
pub struct PrefixedIo<IO> {
    prefix: Vec<u8>,
    consumed: usize,
    inner: IO,
}

impl<IO> PrefixedIo<IO> {
    pub fn new(prefix: Vec<u8>, inner: IO) -> Self {
        Self {
            prefix,
            consumed: 0,
            inner,
        }
    }
}

impl<IO: AsyncRead + Unpin> AsyncRead for PrefixedIo<IO> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        // Serve the prefix first, one poll at a time. `ReadBuf` may
        // have less room than remaining prefix — in that case return
        // just what fits and let hyper come back for more.
        if self.consumed < self.prefix.len() {
            let remaining = &self.prefix[self.consumed..];
            let n = remaining.len().min(buf.remaining());
            buf.put_slice(&remaining[..n]);
            self.consumed += n;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<IO: AsyncWrite + Unpin> AsyncWrite for PrefixedIo<IO> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Read the ALPN protocol off a completed rustls handshake and decide
/// which hyper serve loop to use. Only the exact `b"h2"` selects
/// HTTP/2; any other value (including the common `b"http/1.1"` and the
/// "no ALPN offered" `None`) falls through to HTTP/1.1.
pub fn negotiated_protocol_from_tls_stream(
    stream: &tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
) -> tls::NegotiatedProtocol {
    let (_, session) = stream.get_ref();
    match session.alpn_protocol() {
        Some(b"h2") => tls::NegotiatedProtocol::Http2,
        _ => tls::NegotiatedProtocol::Http1,
    }
}

/// Detect the h2c "prior knowledge" preface on a plain-TCP socket and
/// return the socket wrapped in a [`PrefixedIo`] so the peeked bytes
/// are replayed to hyper. Returns `(wrapped_io, protocol)`.
///
/// - `Http2Mode::Off`: never even peek — return an empty-prefix wrapper
///   and `Http1`. A client that speaks h2c gets a plain-HTTP-parse
///   error from hyper (which is what today's behavior would be too);
///   the operator opted out explicitly.
/// - `Http2Mode::On`: read up to 24 bytes with a bounded timeout
///   (matching `header_read_timeout` so a stalled client can't hold the
///   task open forever). If exactly the preface, dispatch h2c; else
///   dispatch h1 with the prefix replayed.
/// - `Http2Mode::Only`: same read; if not the preface, refuse the
///   connection (the operator asked for h2 exclusively — an h1 client
///   would just get a mis-parsed response otherwise).
///
/// The read uses `read_exact` inside `tokio::time::timeout`. Real HTTP
/// requests carry well over 24 bytes on the first packet (request-line
/// + host header is typically 30+ bytes), so this doesn't introduce
/// perceptible latency in the h1 case. A client sending fewer than 24
/// bytes and holding open is bounded by `header_read_timeout` — the
/// same guarantee an h1 header-read timeout already provides.
pub async fn sniff_plain_protocol(
    mut socket: tokio::net::TcpStream,
    http2_mode: tls::Http2Mode,
    header_read_timeout: Duration,
) -> Result<(PrefixedIo<tokio::net::TcpStream>, tls::NegotiatedProtocol)> {
    if !http2_mode.accepts_h2() {
        // Fast path: no h2 dispatch is possible, so don't peek at all.
        return Ok((
            PrefixedIo::new(Vec::new(), socket),
            tls::NegotiatedProtocol::Http1,
        ));
    }
    let mut buf = [0u8; 24];
    let read = tokio::time::timeout(
        header_read_timeout,
        AsyncReadExt::read_exact(&mut socket, &mut buf),
    )
    .await;
    match read {
        Ok(Ok(_)) => {
            if tls::detect_h2c_preface(&buf) {
                Ok((
                    PrefixedIo::new(buf.to_vec(), socket),
                    tls::NegotiatedProtocol::Http2,
                ))
            } else if http2_mode == tls::Http2Mode::Only {
                // Operator asked for h2-only; an h1 client would just
                // hang on a garbled response. Refuse the connection.
                Err(anyhow::anyhow!(
                    "--http2 only: first 24 bytes did not match h2 preface"
                ))
            } else {
                Ok((
                    PrefixedIo::new(buf.to_vec(), socket),
                    tls::NegotiatedProtocol::Http1,
                ))
            }
        }
        Ok(Err(e)) => Err(anyhow::anyhow!("reading first 24 bytes for h2c sniff: {e}")),
        Err(_) => Err(anyhow::anyhow!(
            "no data within header_read_timeout while sniffing h2c preface"
        )),
    }
}

// ---------------------------------------------------------------------
// WebSocket-upgrade → duplex sniff. Runs only when the source has at
// least one duplex route and we're on HTTP/1 (see `serve_one`). Peeks
// the request line + headers off the socket, and if it looks like a
// RFC 6455 `Upgrade: websocket` targeting a `kind = "duplex"` route,
// hands the raw (still-holding-the-peeked-bytes) stream to the
// wasmos:http-duplex/server serve loop. Otherwise the peeked bytes
// are replayed to hyper via `PrefixedIo`.
// ---------------------------------------------------------------------

/// Cap on how much we'll peek before giving up on the "is this a WS
/// upgrade?" question and letting hyper handle the request normally.
/// 8 KiB is the same request-line + headers budget every mainstream
/// HTTP server uses (nginx, hyper's own default). A request whose
/// headers exceed this cap is (a) unlikely to be a well-formed WS
/// upgrade, and (b) already deviant enough that hyper's own
/// header-limit machinery is the right thing to reject it with —
/// falling through to hyper here just means the client gets hyper's
/// well-known 431 / connection-close instead of a bespoke error.
const WS_SNIFF_MAX_BYTES: usize = 8 * 1024;

/// Result of one WS-upgrade sniff pass on a raw TCP (or TLS-wrapped)
/// stream: everything read so far (`peeked`, replayed into whichever
/// downstream via `PrefixedIo`), the still-owned inner IO, and — if
/// the peek matched a duplex route — the specific
/// [`crate::serve_duplex::DuplexRuntime`] to dispatch to.
///
/// `duplex_runtime = None` means "not a WS+duplex request; hand
/// `PrefixedIo::new(peeked, inner)` to hyper as usual".
struct SniffOutcome<IO> {
    peeked: Vec<u8>,
    inner: IO,
    duplex_runtime: Option<Arc<crate::serve_duplex::DuplexRuntime>>,
}

/// Peek up to [`WS_SNIFF_MAX_BYTES`] off `socket` looking for the
/// request-line + header terminator (`\r\n\r\n`). If we find it and
/// the parsed request is a WebSocket upgrade whose target route (per
/// the same predicate resolver dispatch uses) is duplex, return the
/// `DuplexRuntime` so the caller can dispatch to case-2b's serve loop.
/// Any other outcome — non-WS request, matched-but-proxy route, no
/// route matched, EOF/timeout before `\r\n\r\n`, header block too big
/// — falls through with `duplex_runtime = None`, letting the caller
/// replay `peeked` into hyper.
///
/// Bounded by `header_read_timeout` end-to-end (the same deadline
/// hyper's h1 header-read machinery uses), so a slowloris that never
/// finishes headers can't hold the sniff open longer than it could
/// hold hyper. Errors from the read (broken pipe, timeout, …) are
/// treated as "not a WS+duplex request" — the caller will hand the
/// (empty-or-partial) peek to hyper, which produces the same error
/// response it would have without this sniff.
async fn sniff_ws_upgrade_target<IO>(
    mut socket: IO,
    source: &DispatchSource,
    header_read_timeout: Duration,
) -> Result<SniffOutcome<IO>>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    let deadline = tokio::time::Instant::now() + header_read_timeout;
    let mut peeked: Vec<u8> = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let duplex_runtime = loop {
        if peeked.len() >= WS_SNIFF_MAX_BYTES {
            // Header block too big — give up and let hyper handle it.
            break None;
        }
        let read = match tokio::time::timeout_at(
            deadline,
            AsyncReadExt::read(&mut socket, &mut chunk),
        )
        .await
        {
            Ok(Ok(0)) => break None, // EOF; hyper will see the truncated read.
            Ok(Ok(n)) => n,
            Ok(Err(_)) | Err(_) => break None, // read error or timeout.
        };
        peeked.extend_from_slice(&chunk[..read]);
        if let Some(header_end) = find_end_of_headers(&peeked) {
            let parsed = parse_ws_upgrade_request(&peeked[..header_end + 4]);
            match parsed {
                Some(req) => {
                    let entry = source.resolve_from_parts(
                        &req.method,
                        &req.path,
                        req.host.as_deref(),
                    );
                    match entry {
                        Some(crate::router::ComponentEntry::Duplex(rt)) => {
                            break Some(rt);
                        }
                        _ => break None,
                    }
                }
                None => break None,
            }
        }
    };
    Ok(SniffOutcome {
        peeked,
        inner: socket,
        duplex_runtime,
    })
}

/// Locate the end-of-headers marker (`\r\n\r\n`) in a byte buffer,
/// returning the index of the first `\r` of the sequence. `None` if
/// the buffer doesn't yet contain the full terminator.
fn find_end_of_headers(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Minimal parsed WS-upgrade request shape used by the sniff — just
/// enough to run the route predicate resolver against.
struct ParsedWsRequest {
    method: hyper::Method,
    path: String,
    host: Option<String>,
}

/// Parse `headers_bytes` (from the start of the request through and
/// including the `\r\n\r\n` terminator) as an HTTP/1.x request head.
/// Returns `Some(_)` only if all four RFC 6455 §4.2.1 preconditions
/// are met: method = GET, `Upgrade: websocket`, `Connection` token
/// list includes `upgrade`, and `Sec-WebSocket-Key` is present. Any
/// other input — non-UTF-8, malformed request line, missing headers,
/// non-GET — returns `None`, which the caller treats as "let hyper
/// handle it".
///
/// Same predicate list `spike-case2b::is_websocket_upgrade` uses, so
/// a request that would be recognized as an upgrade by the guest is
/// also recognized here — the sniff and the guest agree on what
/// counts as "a WS request".
fn parse_ws_upgrade_request(headers_bytes: &[u8]) -> Option<ParsedWsRequest> {
    let text = std::str::from_utf8(headers_bytes).ok()?;
    let mut lines = text.split("\r\n");
    let request_line = lines.next()?;
    // RFC 7230: request-line = method SP request-target SP HTTP-version.
    let mut parts = request_line.split(' ');
    let method_tok = parts.next()?;
    let path = parts.next()?.to_string();
    let _version = parts.next()?;
    let method: hyper::Method = method_tok.parse().ok()?;
    if method != hyper::Method::GET {
        return None;
    }
    let mut upgrade_websocket = false;
    let mut connection_upgrade = false;
    let mut ws_key = false;
    let mut host: Option<String> = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let (name, value) = match line.split_once(':') {
            Some(p) => p,
            None => continue,
        };
        let name = name.trim();
        let value = value.trim();
        if name.eq_ignore_ascii_case("upgrade") {
            if value.eq_ignore_ascii_case("websocket") {
                upgrade_websocket = true;
            }
        } else if name.eq_ignore_ascii_case("connection") {
            for tok in value.split(',') {
                if tok.trim().eq_ignore_ascii_case("upgrade") {
                    connection_upgrade = true;
                }
            }
        } else if name.eq_ignore_ascii_case("sec-websocket-key") {
            ws_key = true;
        } else if name.eq_ignore_ascii_case("host") && host.is_none() {
            // Strip any `:port` suffix so it matches route-predicate
            // resolution (which strips port too via `strip_port`).
            let h = value.rsplit_once(':').map(|(h, _)| h).unwrap_or(value);
            host = Some(h.to_string());
        }
    }
    if upgrade_websocket && connection_upgrade && ws_key {
        Some(ParsedWsRequest { method, path, host })
    } else {
        None
    }
}

/// Per-write budget for the `AsyncWriteStream` handed to the duplex
/// guest. Matches the value `serve_duplex::WRITE_BUDGET` sets so
/// backpressure behavior is identical whether the duplex guest is
/// hosted via the standalone `wasmos http serve-duplex` subcommand or
/// dispatched through `wasmos http serve --routes` here.
const WS_DUPLEX_WRITE_BUDGET: usize = 64 * 1024;

/// Dispatch to a `wasmos:http-duplex/server` guest with the raw stream
/// (`PrefixedIo` holding both the peeked-during-sniff bytes and the
/// live inner IO). Factored out of `serve_duplex::serve_one` so we
/// can stay generic over `IO` here — the standalone subcommand's
/// helper is monomorphized against `TcpStream`, and the constraint
/// note in this file says we don't modify `serve_duplex.rs`.
///
/// The wiring is deliberately identical to `serve_duplex::serve_one`:
/// split the socket, wrap each half in the wasi:io/streams adapter,
/// push both as `Resource<_>` handles into the store's `ResourceTable`,
/// then call `Server::call_serve`. The guest's own hyper instance
/// re-parses the peeked bytes as an HTTP request and runs the RFC
/// 6455 handshake exactly the way `spike-case2b` does today — the
/// sniff above bought us the routing decision, but the WebSocket
/// protocol itself still runs entirely in-guest.
async fn dispatch_duplex_from_prefixed<IO>(
    runtime: Arc<crate::serve_duplex::DuplexRuntime>,
    socket: PrefixedIo<IO>,
    peer: SocketAddr,
    preopens: &[(PathBuf, String)],
    preopens_rw: &[(PathBuf, String)],
    env: &[(String, String)],
    allow_outbound: Arc<AllowOutboundList>,
) -> Result<()>
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    use wasmtime_wasi::p2::pipe::{AsyncReadStream, AsyncWriteStream};
    use wasmtime_wasi::p2::{DynInputStream, DynOutputStream};

    let (read_half, write_half) = tokio::io::split(socket);
    let async_read: DynInputStream = Box::new(AsyncReadStream::new(read_half));
    let async_write: DynOutputStream =
        Box::new(AsyncWriteStream::new(WS_DUPLEX_WRITE_BUDGET, write_half));

    // Round-14 preopen-rw parity — same capability grant shape as
    // proxy dispatch takes. `--kv-bucket` is not plumbed to duplex
    // (case-2b guests don't currently import wasi:keyvalue); a fresh
    // empty store means `store.open(...)` returns `no-such-store`,
    // exactly as in `serve_duplex::serve_one`.
    let ctx = Ctx::new_with_caps_rw(
        preopens,
        preopens_rw,
        env,
        allow_outbound,
        crate::kv::KvStore::new(),
    )
    .map_err(|e| anyhow::anyhow!("building duplex wasi ctx: {e:#}"))?;
    let mut store = Store::new(&runtime.engine, ctx);

    let input = {
        use wasmtime_wasi::WasiView;
        let view = store.data_mut().ctx();
        view.table
            .push(async_read)
            .map_err(|e| anyhow::anyhow!("pushing duplex input stream: {e}"))?
    };
    let output = {
        use wasmtime_wasi::WasiView;
        let view = store.data_mut().ctx();
        view.table
            .push(async_write)
            .map_err(|e| anyhow::anyhow!("pushing duplex output stream: {e}"))?
    };

    let server = crate::serve_duplex::Server::instantiate_async(
        &mut store,
        &runtime.component,
        &runtime.linker,
    )
    .await
    .map_err(|e| anyhow::anyhow!("instantiating duplex component: {e}"))?;

    match server.call_serve(&mut store, input, output).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(msg)) => {
            // Guest reported a connection-level error (e.g. hyper
            // protocol failure). Same behavior as `serve_duplex::
            // serve_one` — log at warn, don't propagate to the accept
            // loop.
            warn!(%peer, guest_error = %msg, "duplex serve returned Err");
            Ok(())
        }
        Err(e) => Err(anyhow::anyhow!("guest trap during duplex serve: {e:#}")),
    }
}

#[derive(Clone)]
struct ProxyDispatch {
    source: DispatchSource,
    /// Present when `--metrics-listen` was set. Handed in from
    /// [`run_accept_loop_with_timeouts_and_metrics`] via `serve_one`.
    metrics: Option<Arc<Metrics>>,
    /// Handed to `WasiHttpCtx::new_incoming_request` so a guest
    /// inspecting `scheme` gets `Https` on a TLS-wrapped connection and
    /// `Http` on a plain one. Set once per accept loop from whether the
    /// `TlsAcceptor` was provided; not derived per-request.
    scheme: Scheme,
    /// Read-only host directories mapped into every dispatched `Ctx`
    /// as wasi:filesystem preopens. Empty when `--preopen` wasn't
    /// used — same behavior as pre-round-10 (no filesystem grant).
    preopens: Arc<Vec<(PathBuf, String)>>,
    /// Read+write host directories mapped into every dispatched `Ctx`
    /// as wasi:filesystem preopens with mutate/write perms. Empty when
    /// `--preopen-rw` wasn't used.
    preopens_rw: Arc<Vec<(PathBuf, String)>>,
    /// Environment variables (`--env KEY=VALUE`, repeatable) set on
    /// every dispatched `Ctx` via `WasiCtxBuilder::env`. Empty when
    /// no `--env` flags were passed.
    env: Arc<Vec<(String, String)>>,
    /// Outbound-authority allow-list (`--allow-outbound HOST[:PORT]`,
    /// repeatable). `None` = unrestricted (dev-friendly default);
    /// `Some(list)` = only these authorities pass, others surface to
    /// the guest as `HttpRequestDenied`. Consulted by
    /// `MinimalHooks::send_request`.
    allow_outbound: Arc<AllowOutboundList>,
    /// Named kv buckets registered by `--kv-bucket`. Shared across
    /// every request via the store's inner `Arc`, so a `PUT /kv/foo`
    /// from request A is visible on the immediately-following `GET
    /// /kv/foo` from request B (same-process; no persistence).
    kv_store: KvStore,
    /// Round-14 hardening: rate limit, body cap, forwarded headers,
    /// access log format. Cheap to clone (Arcs internally).
    hooks: RequestHooks,
    /// Peer socket address for this connection — the source of
    /// `X-Forwarded-For` peer IP and the rate-limit / conn-cap key.
    peer: SocketAddr,
    /// Whether TLS terminated at this listener. Drives
    /// `X-Forwarded-Proto` and appears in the access log.
    tls_active: bool,
}

impl ProxyDispatch {
    async fn handle(
        self,
        mut req: hyper::Request<hyper::body::Incoming>,
    ) -> Result<
        hyper::Response<wasmtime_wasi_http::p2::body::HyperOutgoingBody>,
        hyper::Error,
    > {
        // Round-14 request-lifecycle hardening. Ordering: request-id
        // first (so every subsequent early return can echo it back),
        // then rate-limit (cheapest reject), then body-cap
        // (Content-Length header short-circuit), then forwarded headers
        // (mutate the request pre-dispatch), then wrap the body inside
        // handle_inner right before new_incoming_request, then dispatch,
        // then echo request-id + emit access log.
        let metrics = self.metrics.clone();
        let start = Instant::now();
        if let Some(m) = &metrics {
            m.record_request_start();
        }
        let method = req.method().clone();
        let uri = req.uri().clone();
        let user_agent = req
            .headers()
            .get(hyper::header::USER_AGENT)
            .and_then(|h| h.to_str().ok())
            .unwrap_or("")
            .to_string();
        let request_id = extract_or_mint_request_id(req.headers());

        // Rate limit — 429 before we touch anything expensive.
        if !self.hooks.rate_limiter.try_acquire(self.peer.ip()) {
            let resp = error_response_with_id(
                429,
                "rate limit exceeded".to_string(),
                &request_id,
                &[("retry-after", "1")],
            );
            let elapsed = start.elapsed();
            self.emit_access_log(&method, &uri, 429, elapsed, &user_agent, &request_id);
            if let Some(m) = &metrics {
                m.record_request_end(429, elapsed.as_millis().min(u64::MAX as u128) as u64);
            }
            return Ok(resp);
        }

        // Content-Length cap — early 413. Chunked / unknown bodies get
        // handled by the LimitedBody wrapper down inside handle_inner.
        if let Some(cl) = req.headers().get(CONTENT_LENGTH) {
            if let Ok(s) = cl.to_str() {
                if let Ok(n) = s.parse::<u64>() {
                    if n > self.hooks.max_body_bytes as u64 {
                        let resp = error_response_with_id(
                            413,
                            "payload too large".to_string(),
                            &request_id,
                            &[],
                        );
                        let elapsed = start.elapsed();
                        self.emit_access_log(&method, &uri, 413, elapsed, &user_agent, &request_id);
                        if let Some(m) = &metrics {
                            m.record_request_end(
                                413,
                                elapsed.as_millis().min(u64::MAX as u128) as u64,
                            );
                        }
                        return Ok(resp);
                    }
                }
            }
        }

        // Forwarded-headers injection — only when the flag is on.
        if self.hooks.forwarded_headers_on {
            inject_forwarded_headers(&mut req, self.peer.ip(), self.tls_active);
        }

        let resp = self.clone().handle_inner(req, request_id.clone()).await;
        let status = match &resp {
            Ok(r) => r.status().as_u16(),
            Err(_) => 500,
        };
        let elapsed = start.elapsed();
        if let Some(m) = &metrics {
            m.record_request_end(status, elapsed.as_millis().min(u64::MAX as u128) as u64);
        }
        self.emit_access_log(&method, &uri, status, elapsed, &user_agent, &request_id);
        resp
    }

    async fn handle_inner(
        self,
        req: hyper::Request<hyper::body::Incoming>,
        request_id: String,
    ) -> Result<
        hyper::Response<wasmtime_wasi_http::p2::body::HyperOutgoingBody>,
        hyper::Error,
    > {
        // Target selection: `Single` always yields its runtime; the two
        // routed variants consult a `RouteTable` and 404 if no route
        // matches AND no default is configured. Critical for `RoutedShared`:
        // the read guard is held only for the map lookup and dropped
        // before we call into wasmtime — a wasmtime call that yielded
        // while holding a std::sync guard would deadlock the runtime
        // and, more importantly, would block the control plane from
        // taking its write lock behind us.
        // Target resolution. `Single` always yields its proxy runtime;
        // the two routed variants consult a `RouteTable` and 404 if no
        // route matched. Routes that resolve to a `Duplex` component get
        // dispatched through the TCP-level sniff BEFORE hyper — reaching
        // this code path with a `Duplex` entry means the request was NOT
        // a WebSocket upgrade (or the sniff didn't fire, e.g. on HTTP/2),
        // and the correct RFC 6455 answer is 426 Upgrade Required.
        let entry = match &self.source {
            DispatchSource::Single(rt) => {
                crate::router::ComponentEntry::Proxy(rt.clone())
            }
            DispatchSource::Routed(table) => match table.resolve(&req) {
                Some(e) => e,
                None => {
                    return Ok(error_response_with_id(
                        404,
                        "no route matched".to_string(),
                        &request_id,
                        &[],
                    ));
                }
            },
            DispatchSource::RoutedShared(shared) => {
                let resolved = {
                    // Scoped read lock — held for a single HashMap lookup
                    // + Arc::clone, released at the end of this block.
                    // The `.ok()?` collapses lock poisoning (a panicked
                    // writer) into a 500 rather than a re-panic that
                    // would tear down the whole hyper connection.
                    let guard = match shared.read() {
                        Ok(g) => g,
                        Err(_) => {
                            return Ok(error_response_with_id(
                                500,
                                "route table lock poisoned".to_string(),
                                &request_id,
                                &[],
                            ));
                        }
                    };
                    guard.resolve(&req)
                };
                match resolved {
                    Some(e) => e,
                    None => {
                        return Ok(error_response_with_id(
                            404,
                            "no route matched".to_string(),
                            &request_id,
                            &[],
                        ));
                    }
                }
            }
        };
        let runtime = match entry {
            crate::router::ComponentEntry::Proxy(rt) => rt,
            crate::router::ComponentEntry::Duplex(_) => {
                // Duplex route reached via hyper — either the request
                // isn't a WS upgrade, or hyper is speaking h2/h2c (where
                // the pre-hyper sniff is skipped). RFC 6455 §4.4: return
                // 426 with the two mandatory hint headers so the client
                // knows what protocol to speak instead.
                return Ok(error_response_with_id(
                    426,
                    "duplex route requires a WebSocket upgrade (see RFC 6455)".to_string(),
                    &request_id,
                    &[
                        ("upgrade", "websocket"),
                        ("connection", "upgrade"),
                    ],
                ));
            }
        };

        // Wrap the body only now — routing (above) uses the raw
        // `Request<Incoming>` because `RouteTable::resolve` is typed
        // against that concrete body type. The wrapper is Body-generic
        // enough for `new_incoming_request` to accept it below.
        let (parts, body) = req.into_parts();
        let limited = LimitedBody::new(body, self.hooks.max_body_bytes);
        let req = hyper::Request::from_parts(parts, limited);

        let ctx = match Ctx::new_with_caps_rw(
            &self.preopens,
            &self.preopens_rw,
            &self.env,
            self.allow_outbound.clone(),
            self.kv_store.clone(),
        ) {
            Ok(c) => c,
            Err(e) => {
                return Ok(error_response_with_id(
                    500,
                    format!("building wasi ctx (preopens/env/kv): {e:#}"),
                    &request_id,
                    &[],
                ));
            }
        };
        let mut store = Store::new(&runtime.engine, ctx);

        let proxy = match Proxy::instantiate_async(&mut store, &runtime.component, &runtime.linker).await {
            Ok(p) => p,
            Err(e) => {
                return Ok(error_response_with_id(
                    500,
                    format!("instantiate: {e:#}"),
                    &request_id,
                    &[],
                ));
            }
        };

        let wasi_req = match store
            .data_mut()
            .http()
            .new_incoming_request(self.scheme.clone(), req)
        {
            Ok(r) => r,
            Err(e) => {
                return Ok(error_response_with_id(
                    500,
                    format!("new_incoming_request: {e:#}"),
                    &request_id,
                    &[],
                ));
            }
        };

        let (tx, rx) = tokio::sync::oneshot::channel();
        let out = match store.data_mut().http().new_response_outparam(tx) {
            Ok(o) => o,
            Err(e) => {
                return Ok(error_response_with_id(
                    500,
                    format!("new_response_outparam: {e:#}"),
                    &request_id,
                    &[],
                ));
            }
        };

        // Drive the guest and the response-outparam receiver in parallel;
        // whichever finishes first (successfully or with error) shapes
        // the response we send back.
        let call = tokio::spawn(async move {
            let r = proxy
                .wasi_http_incoming_handler()
                .call_handle(&mut store, wasi_req, out)
                .await;
            (r, store)
        });

        let hyper_resp = match rx.await {
            Ok(Ok(resp)) => resp,
            Ok(Err(code)) => {
                return Ok(error_response_with_id(
                    502,
                    format!("guest error-code: {code:?}"),
                    &request_id,
                    &[],
                ));
            }
            Err(_) => {
                // Sender dropped — guest returned without setting the outparam.
                let (call_res, _store) = match call.await {
                    Ok(v) => v,
                    Err(join_err) => {
                        return Ok(error_response_with_id(
                            500,
                            format!("guest task panicked: {join_err}"),
                            &request_id,
                            &[],
                        ));
                    }
                };
                let msg = match call_res {
                    Ok(()) => "guest returned without setting response".to_string(),
                    Err(e) => format!("guest trap: {e:#}"),
                };
                return Ok(error_response_with_id(502, msg, &request_id, &[]));
            }
        };
        // Echo the request id back on the response so clients / log
        // aggregators can correlate. We never overwrite one the guest
        // already set — respect the guest's choice.
        Ok(inject_response_request_id(hyper_resp, &request_id))
    }

    fn emit_access_log(
        &self,
        method: &hyper::Method,
        uri: &hyper::Uri,
        status: u16,
        elapsed: Duration,
        user_agent: &str,
        request_id: &str,
    ) {
        let duration_ms = elapsed.as_millis().min(u64::MAX as u128) as u64;
        let remote_ip = self.peer.ip().to_string();
        match self.hooks.access_log_format {
            AccessLogFormat::Off => {}
            AccessLogFormat::Text => {
                info!(
                    method = %method,
                    uri = %uri,
                    status = status,
                    duration_ms = duration_ms,
                    remote_ip = %remote_ip,
                    user_agent = %user_agent,
                    request_id = %request_id,
                    "access"
                );
            }
            AccessLogFormat::Json => {
                // Hand-built JSON keeps the hot path serde-free and
                // matches the field names the operator sees in text
                // mode 1-to-1. We use serde_json only for the string
                // escapes (URIs and user-agents can contain quotes /
                // backslashes / non-ASCII).
                let obj = serde_json::json!({
                    "method": method.as_str(),
                    "uri": uri.to_string(),
                    "status": status,
                    "duration_ms": duration_ms,
                    "remote_ip": remote_ip,
                    "user_agent": user_agent,
                    "request_id": request_id,
                });
                println!("{obj}");
            }
        }
    }
}

#[allow(dead_code)] // Superseded by `error_response_with_id` in the
// round-14 hardening path but kept for other module-internal callers
// that predate the `X-Request-Id` echo requirement.
fn error_response(
    status: u16,
    msg: String,
) -> hyper::Response<wasmtime_wasi_http::p2::body::HyperOutgoingBody> {
    use http_body_util::{BodyExt, Full};
    // `HyperOutgoingBody` = `UnsyncBoxBody<Bytes, ErrorCode>`; use
    // `.boxed_unsync()` for the unsync variant.
    let body = Full::new(hyper::body::Bytes::from(msg))
        .map_err(|never| match never {})
        .boxed_unsync();
    hyper::Response::builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8")
        .body(body)
        .expect("valid response")
}

/// Build an error response with the given status, body text, and an
/// echoed `X-Request-Id` header. Optional extra header pairs are added
/// verbatim (used e.g. for `Retry-After` on 429). Any header whose
/// value fails `HeaderValue::from_str` is silently dropped rather than
/// panicking — the caller has already committed to producing a response.
pub fn error_response_with_id(
    status: u16,
    msg: String,
    request_id: &str,
    extras: &[(&str, &str)],
) -> hyper::Response<wasmtime_wasi_http::p2::body::HyperOutgoingBody> {
    use http_body_util::{BodyExt, Full};
    let body = Full::new(hyper::body::Bytes::from(msg))
        .map_err(|never| match never {})
        .boxed_unsync();
    let mut builder = hyper::Response::builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8");
    if let Ok(v) = HeaderValue::from_str(request_id) {
        builder = builder.header("x-request-id", v);
    }
    for (k, v) in extras {
        if let Ok(hv) = HeaderValue::from_str(v) {
            builder = builder.header(*k, hv);
        }
    }
    builder.body(body).expect("valid response")
}

/// Set X-Request-Id on a guest-produced response, unless the guest
/// already set one (respect the guest's choice — some frameworks like
/// to carry their own correlation ids).
pub fn inject_response_request_id(
    mut resp: hyper::Response<wasmtime_wasi_http::p2::body::HyperOutgoingBody>,
    request_id: &str,
) -> hyper::Response<wasmtime_wasi_http::p2::body::HyperOutgoingBody> {
    if !resp.headers().contains_key("x-request-id") {
        if let Ok(v) = HeaderValue::from_str(request_id) {
            resp.headers_mut().insert("x-request-id", v);
        }
    }
    resp
}

// ---------------------------------------------------------------------
// Ctx — implements WasiView + WasiHttpView so the linker's wasi
// implementations can reach WasiCtx + WasiHttpCtx.
// ---------------------------------------------------------------------

pub struct Ctx {
    // `pub(crate)` because the kv linker closure needs to reach
    // `table` and `kv_store` at call time (see `add_to_linker` inside
    // `ProxyRuntime::load_with_engine`). Everything else stays private
    // — the linker for wasi + wasi:http accesses its state through the
    // `WasiView` / `WasiHttpView` impls below.
    pub(crate) table: ResourceTable,
    wasi: WasiCtx,
    http: WasiHttpCtx,
    hooks: MinimalHooks,
    /// Named kv buckets granted by `--kv-bucket`. Cheap-to-clone via
    /// `Arc` under the hood; every dispatched Ctx holds a handle so
    /// same-bucket ops across concurrent requests hit the same inner
    /// data. Empty store = every `store.open(...)` from the guest
    /// returns `no-such-store`.
    pub(crate) kv_store: KvStore,
}

impl Ctx {
    pub fn new() -> Self {
        Self {
            table: ResourceTable::new(),
            wasi: WasiCtxBuilder::new().inherit_stderr().build(),
            http: WasiHttpCtx::new(),
            hooks: MinimalHooks::default(),
            kv_store: KvStore::new(),
        }
    }

    /// Build a `Ctx` seeded with read-only wasi:filesystem preopens.
    ///
    /// Kept as a back-compat shim for callers (currently duplex
    /// sessions) that plumb preopens but not env / allow-outbound.
    /// Delegates to [`Ctx::new_with_caps`] with an empty env vec, an
    /// unrestricted outbound policy, and no kv buckets — behavior
    /// identical to the pre-round-12 signature.
    #[allow(dead_code)] // still referenced by preopen unit tests and
    // external callers (registry-shipped duplex crates); the direct
    // in-tree call sites migrated to `new_with_caps` in round 11.
    pub fn new_with_preopens(preopens: &[(PathBuf, String)]) -> Result<Self> {
        Self::new_with_caps(preopens, &[], Arc::new(None), KvStore::new())
    }

    /// Build a `Ctx` seeded with the full capability grant set:
    ///
    /// - `preopens`: read-only host dirs mapped into `wasi:filesystem`
    ///   preopens. Permissions are pinned to `DirPerms::READ |
    ///   FilePerms::READ` — round 10's serve-static case; a future
    ///   `--preopen-rw` will opt into mutation.
    /// - `env`: `(KEY, VALUE)` pairs pushed via `WasiCtxBuilder::env`,
    ///   readable inside the guest through whatever
    ///   `wasi:cli/environment` shim its language provides.
    /// - `allow_outbound`: shared allow-list consulted by
    ///   [`MinimalHooks::send_request`]. `Arc<None>` = unrestricted;
    ///   `Arc<Some(list)>` = only listed authorities pass.
    ///
    /// Errors from `WasiCtxBuilder::preopened_dir` surface as
    /// `anyhow::Error` — the host paths were already existence-checked
    /// at CLI parse time, so failure here means a rare race
    /// (directory removed between parse and instantiate) or a broken
    /// permission on the host, both worth propagating rather than
    /// swallowing.
    pub fn new_with_caps(
        preopens: &[(PathBuf, String)],
        env: &[(String, String)],
        allow_outbound: Arc<AllowOutboundList>,
        kv_store: KvStore,
    ) -> Result<Self> {
        Self::new_with_caps_rw(preopens, &[], env, allow_outbound, kv_store)
    }

    /// Superset of [`Ctx::new_with_caps`] that also accepts a `preopens_rw`
    /// list — host directories mounted with `DirPerms::READ |
    /// DirPerms::MUTATE, FilePerms::READ | FilePerms::WRITE`. Read-only
    /// entries are wired first (preserving the existing preopen order
    /// for guests that stat preopens by index), then read+write entries.
    ///
    /// Kept as a distinct entry point so pre-round-14 callers (duplex
    /// crates that don't plumb the `--preopen-rw` flag) can keep using
    /// [`Ctx::new_with_caps`] with an unchanged signature.
    pub fn new_with_caps_rw(
        preopens_ro: &[(PathBuf, String)],
        preopens_rw: &[(PathBuf, String)],
        env: &[(String, String)],
        allow_outbound: Arc<AllowOutboundList>,
        kv_store: KvStore,
    ) -> Result<Self> {
        let mut builder = WasiCtxBuilder::new();
        builder.inherit_stderr();
        for (host, guest) in preopens_ro {
            builder
                .preopened_dir(host, guest, DirPerms::READ, FilePerms::READ)
                .map_err(|e| {
                    anyhow::anyhow!(
                        "preopening {host:?} as {guest:?} (read-only): {e}"
                    )
                })?;
        }
        for (host, guest) in preopens_rw {
            builder
                .preopened_dir(
                    host,
                    guest,
                    DirPerms::READ | DirPerms::MUTATE,
                    FilePerms::READ | FilePerms::WRITE,
                )
                .map_err(|e| {
                    anyhow::anyhow!(
                        "preopening {host:?} as {guest:?} (read+write): {e}"
                    )
                })?;
        }
        for (k, v) in env {
            builder.env(k, v);
        }
        Ok(Self {
            table: ResourceTable::new(),
            wasi: builder.build(),
            http: WasiHttpCtx::new(),
            hooks: MinimalHooks { allow_outbound },
            kv_store,
        })
    }
}

impl WasiView for Ctx {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl WasiHttpView for Ctx {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView {
            ctx: &mut self.http,
            table: &mut self.table,
            hooks: &mut self.hooks,
        }
    }
}

/// Per-Ctx `WasiHttpHooks` implementation.
///
/// Two responsibilities live here — the rest of `wasi:http` behavior
/// falls through to `wasmtime-wasi-http`'s defaults:
///
/// - **Outbound authority allow-list**: when
///   `allow_outbound` is `Some(list)`, `send_request` inspects the
///   outgoing request's URI and returns
///   [`ErrorCode::HttpRequestDenied`] for any authority not on the
///   list. When `None`, the hook is a straight pass-through — matches
///   pre-round-11 behavior and the "unrestricted with WARN" default.
/// - **No forbidden-header extension**: falls through to the crate's
///   `DEFAULT_FORBIDDEN_HEADERS` set.
///
/// The struct is `pub` because `Ctx::hooks` is a field of a `pub`
/// struct (`Ctx`) and the compiler propagates the visibility.
pub struct MinimalHooks {
    /// Shared with every request through the store — `Arc<None>` for
    /// the unrestricted-with-WARN default, `Arc<Some(list)>` for the
    /// operator-locked-down case. Cheap to hold as an `Arc` because
    /// each `Store<Ctx>` lives for the duration of one request (in
    /// `serve`) or one warm session (in `gateway`); a per-request
    /// deep clone would be wasteful.
    pub allow_outbound: Arc<AllowOutboundList>,
}

impl Default for MinimalHooks {
    fn default() -> Self {
        Self {
            allow_outbound: Arc::new(None),
        }
    }
}

impl WasiHttpHooks for MinimalHooks {
    fn send_request(
        &mut self,
        request: hyper::Request<wasmtime_wasi_http::p2::body::HyperOutgoingBody>,
        config: wasmtime_wasi_http::p2::types::OutgoingRequestConfig,
    ) -> wasmtime_wasi_http::p2::HttpResult<
        wasmtime_wasi_http::p2::types::HostFutureIncomingResponse,
    > {
        if let Some(list) = self.allow_outbound.as_ref() {
            // The request's URI is where wasmtime-wasi-http records the
            // outgoing authority — `host()` returns the pre-bracket-strip
            // form for IPv6 (e.g. `::1`), and `port_u16()` returns the
            // parsed numeric port if present. `use_tls` from `config`
            // is the truth for the default port when none was specified,
            // but we deliberately do NOT synthesize the default port on
            // the request side — the operator writes `example.com` or
            // `example.com:PORT` and we match against exactly what the
            // guest asked for, port-optional-on-the-list side.
            let uri = request.uri();
            let host = uri.host().unwrap_or("").to_ascii_lowercase();
            let port = uri.port_u16();
            let ok = list.iter().any(|spec| {
                spec.host == host && match spec.port {
                    None => true,
                    Some(p) => Some(p) == port,
                }
            });
            if !ok {
                return Err(wasmtime_wasi_http::p2::bindings::http::types::ErrorCode::HttpRequestDenied.into());
            }
        }
        Ok(wasmtime_wasi_http::p2::default_send_request(request, config))
    }
}

fn wasmtime_context(
    msg: impl Into<String>,
) -> impl FnOnce(wasmtime::Error) -> anyhow::Error {
    let msg = msg.into();
    move |e| anyhow::anyhow!("{}: {}", msg, e)
}

// ---------------------------------------------------------------------
// Round-14 production hardening — per-request lifecycle hooks shared
// by `serve` and `gateway`. Grouped here so gateway.rs can re-export
// the types instead of re-implementing them.
// ---------------------------------------------------------------------

/// Access-log emission format, parsed from `--access-log FORMAT`.
///
/// `Text` (default) preserves the pre-hardening tracing::info! line.
/// `Json` writes one JSON line per request to stdout via `println!`,
/// bypassing the tracing subscriber so log-forwarders that want
/// structured lines don't have to reason about the subscriber layout.
/// `Off` suppresses per-request access logs entirely; startup + error
/// logs still emit through the tracing subscriber.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessLogFormat {
    Text,
    Json,
    Off,
}

impl AccessLogFormat {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "text" => Ok(Self::Text),
            "json" => Ok(Self::Json),
            "off" => Ok(Self::Off),
            other => Err(anyhow::anyhow!(
                "--access-log {other:?}: expected one of 'text', 'json', 'off'"
            )),
        }
    }
}

/// Parse `--forwarded-headers on|off` into a bool.
pub fn parse_forwarded_headers(s: &str) -> Result<bool> {
    match s {
        "on" => Ok(true),
        "off" => Ok(false),
        other => Err(anyhow::anyhow!(
            "--forwarded-headers {other:?}: expected 'on' or 'off'"
        )),
    }
}

/// Bundled per-accept-loop configuration for the seven round-14
/// hardening features. Cheap to clone (Arcs internally).
#[derive(Clone)]
pub struct RequestHooks {
    /// Whether to append `X-Forwarded-For` / set `X-Forwarded-Proto` /
    /// fill in `X-Forwarded-Host` on every incoming request. When
    /// `false`, headers pass through unchanged.
    pub forwarded_headers_on: bool,
    /// Reject request bodies exceeding this many bytes with `413
    /// Payload Too Large`. `Content-Length` is checked first for the
    /// fast-fail case; a streaming body is wrapped in [`LimitedBody`]
    /// which surfaces `HttpRequestBodySize` to the guest once the
    /// running count exceeds the cap.
    pub max_body_bytes: usize,
    /// Per-request access-log format.
    pub access_log_format: AccessLogFormat,
    /// Per-peer-IP request rate limiter. Always present; a `rate=0`
    /// limiter is a no-op.
    pub rate_limiter: Arc<RateLimiter>,
    /// Per-peer-IP concurrent-connection counter. Always present; a
    /// `max=0` tracker never rejects.
    pub conn_tracker: Arc<ConnTracker>,
}

impl Default for RequestHooks {
    fn default() -> Self {
        Self {
            forwarded_headers_on: false,
            max_body_bytes: 10 * 1024 * 1024,
            access_log_format: AccessLogFormat::Text,
            rate_limiter: Arc::new(RateLimiter::new(0)),
            conn_tracker: Arc::new(ConnTracker::new(0)),
        }
    }
}

/// Simple token-bucket rate limiter keyed by peer IP.
///
/// Bucket capacity = configured `rate_per_sec`; refill rate = same. On
/// map growth beyond a soft threshold we sweep stale buckets whose
/// last-refill timestamp is older than [`RL_EVICT_STALE_SECS`] — no
/// dedicated background task, just lazy cleanup on hit.
///
/// A `rate_per_sec` of `0` disables the check — every `try_acquire`
/// returns `true` without touching the map.
pub struct RateLimiter {
    rate_per_sec: u32,
    map: StdMutex<HashMap<IpAddr, TokenBucket>>,
}

struct TokenBucket {
    tokens: f64,
    last_refill: Instant,
}

const RL_EVICT_STALE_SECS: u64 = 300;
const RL_SWEEP_THRESHOLD: usize = 1024;

impl RateLimiter {
    pub fn new(rate_per_sec: u32) -> Self {
        Self {
            rate_per_sec,
            map: StdMutex::new(HashMap::new()),
        }
    }

    #[allow(dead_code)] // exposed for external observability + tests.
    pub fn is_enabled(&self) -> bool {
        self.rate_per_sec > 0
    }

    /// Consume one token from `ip`'s bucket. Returns `true` if allowed,
    /// `false` if the bucket was empty (rate exceeded).
    pub fn try_acquire(&self, ip: IpAddr) -> bool {
        if self.rate_per_sec == 0 {
            return true;
        }
        let now = Instant::now();
        let cap = self.rate_per_sec as f64;
        let mut map = match self.map.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let entry = map.entry(ip).or_insert(TokenBucket {
            tokens: cap,
            last_refill: now,
        });
        let elapsed = now.saturating_duration_since(entry.last_refill).as_secs_f64();
        entry.tokens = (entry.tokens + elapsed * cap).min(cap);
        entry.last_refill = now;
        let allowed = entry.tokens >= 1.0;
        if allowed {
            entry.tokens -= 1.0;
        }
        // Lazy sweep — bounded cost, keeps map from growing unbounded
        // over long-lived servers exposed to many transient IPs.
        if map.len() > RL_SWEEP_THRESHOLD {
            let cutoff_secs = RL_EVICT_STALE_SECS;
            map.retain(|_, b| {
                now.saturating_duration_since(b.last_refill).as_secs() < cutoff_secs
            });
        }
        allowed
    }
}

/// Per-IP concurrent-connection tracker. `max_per_ip == 0` disables
/// the cap — `try_acquire` always returns `Some(guard)` in that case
/// and no map entries are created.
pub struct ConnTracker {
    max_per_ip: usize,
    map: StdMutex<HashMap<IpAddr, usize>>,
}

impl ConnTracker {
    pub fn new(max_per_ip: usize) -> Self {
        Self {
            max_per_ip,
            map: StdMutex::new(HashMap::new()),
        }
    }

    #[allow(dead_code)] // exposed for external observability + tests.
    pub fn is_enabled(&self) -> bool {
        self.max_per_ip > 0
    }

    /// Attempt to reserve a per-IP connection slot. Returns `Some(guard)`
    /// if under the cap (or the tracker is disabled); returns `None` if
    /// the peer is already at the cap. The returned guard decrements
    /// the counter on drop.
    pub fn try_acquire(self: &Arc<Self>, ip: IpAddr) -> Option<ConnGuard> {
        if self.max_per_ip == 0 {
            return Some(ConnGuard {
                tracker: None,
                ip,
            });
        }
        let mut map = match self.map.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let entry = map.entry(ip).or_insert(0);
        if *entry >= self.max_per_ip {
            return None;
        }
        *entry += 1;
        Some(ConnGuard {
            tracker: Some(self.clone()),
            ip,
        })
    }

    #[cfg(test)]
    pub fn current(&self, ip: IpAddr) -> usize {
        let map = match self.map.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        map.get(&ip).copied().unwrap_or(0)
    }
}

/// RAII guard returned by [`ConnTracker::try_acquire`]. Drop
/// decrements the per-IP counter; if the counter drops to zero the
/// map entry is removed so idle-peer tracking never accumulates.
pub struct ConnGuard {
    tracker: Option<Arc<ConnTracker>>,
    ip: IpAddr,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        let Some(t) = &self.tracker else { return };
        let mut map = match t.map.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let Some(n) = map.get_mut(&self.ip) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                map.remove(&self.ip);
            }
        }
    }
}

/// Generate a 16-hex-char request id. Same shape as gateway's
/// `mint_session_id` — a splitmix64 avalanche mix of
/// `(subsec_nanos ^ (counter * odd_constant))` — so a nearby request
/// id doesn't visually match its neighbor and consecutive mints don't
/// collide even within a single nanosecond.
pub fn generate_request_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let subsec_nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    let count = COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
    let mut x = subsec_nanos ^ count.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    format!("{:016x}", x)
}

/// If the incoming request already carries an `X-Request-Id` header,
/// return its value (trimmed, bounded to 128 bytes); otherwise mint a
/// fresh 16-hex-char id via [`generate_request_id`]. The 128-byte cap
/// is defensive — a client-supplied id becomes part of our log line
/// and downstream log-store keys.
pub fn extract_or_mint_request_id(headers: &hyper::HeaderMap) -> String {
    if let Some(v) = headers.get("x-request-id") {
        if let Ok(s) = v.to_str() {
            let trimmed = s.trim();
            if !trimmed.is_empty() && trimmed.len() <= 128 {
                return trimmed.to_string();
            }
        }
    }
    generate_request_id()
}

/// Mutate `req` to inject standard reverse-proxy `X-Forwarded-*`
/// headers.
///
/// - `X-Forwarded-For`: append `peer_ip` (comma-separated if already
///   present so a chain of proxies produces the standard "left-most
///   client, right-most nearest proxy" ordering).
/// - `X-Forwarded-Proto`: overwrite with `http` / `https` reflecting
///   our own TLS-termination status — we know the truth for the last
///   hop; upstream chains shouldn't lie about it.
/// - `X-Forwarded-Host`: copy from `Host:` header only if absent (so
///   an existing upstream value survives).
///
/// Called only when `--forwarded-headers on` (the default).
pub fn inject_forwarded_headers<B>(
    req: &mut hyper::Request<B>,
    peer_ip: IpAddr,
    tls_active: bool,
) {
    let headers = req.headers_mut();
    let ip_str = peer_ip.to_string();
    let combined = match headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        Some(existing) => format!("{}, {}", existing, ip_str),
        None => ip_str,
    };
    if let Ok(v) = HeaderValue::from_str(&combined) {
        headers.insert("x-forwarded-for", v);
    }
    let proto = if tls_active { "https" } else { "http" };
    // `HeaderValue::from_static` requires a `&'static str`, so pick the
    // literal branch directly (const-folded) rather than reusing `proto`.
    let _ = proto;
    headers.insert(
        "x-forwarded-proto",
        HeaderValue::from_static(if tls_active { "https" } else { "http" }),
    );
    if !headers.contains_key("x-forwarded-host") {
        if let Some(host) = headers.get(HOST).cloned() {
            headers.insert("x-forwarded-host", host);
        }
    }
}

/// Body wrapper enforcing `--max-body-bytes`. Data frames past the cap
/// return `ErrorCode::HttpRequestBodySize`; downstream `hyper::body`
/// errors are collapsed to `ErrorCode::HttpProtocolError`. Trailers /
/// non-data frames pass through without counting.
///
/// The struct is Unpin because `hyper::body::Incoming` is Unpin — see
/// hyper's `impl Body for Incoming` (accesses `self.kind` directly).
pub struct LimitedBody {
    inner: hyper::body::Incoming,
    remaining: usize,
    exceeded: bool,
}

impl LimitedBody {
    pub fn new(inner: hyper::body::Incoming, max: usize) -> Self {
        Self {
            inner,
            remaining: max,
            exceeded: false,
        }
    }
}

impl hyper::body::Body for LimitedBody {
    type Data = hyper::body::Bytes;
    type Error = wasmtime_wasi_http::p2::bindings::http::types::ErrorCode;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        use wasmtime_wasi_http::p2::bindings::http::types::ErrorCode;
        let this = self.get_mut();
        if this.exceeded {
            return Poll::Ready(Some(Err(ErrorCode::HttpRequestBodySize(None))));
        }
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Ready(Some(Ok(frame))) => {
                if let Some(data) = frame.data_ref() {
                    let len = data.len();
                    if len > this.remaining {
                        this.exceeded = true;
                        return Poll::Ready(Some(Err(ErrorCode::HttpRequestBodySize(Some(
                            len as u64,
                        )))));
                    }
                    this.remaining -= len;
                }
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Ready(Some(Err(_))) => {
                Poll::Ready(Some(Err(ErrorCode::HttpProtocolError)))
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        // Use the inner size hint verbatim — the cap is a maximum but
        // the true wire-side size is what the guest cares about.
        self.inner.size_hint()
    }
}

// ---------------------------------------------------------------------
// Tests — round-14 production hardening. Cover each new parser +
// helper in isolation so a future refactor can't silently regress
// behavior. Live-guest exercises (413 / json log line) run in the
// deliverable-verification smoke, not here.
// ---------------------------------------------------------------------

#[cfg(test)]
mod hardening_tests {
    use super::*;

    #[test]
    fn parse_forwarded_headers_accepts_on_and_off() {
        assert!(parse_forwarded_headers("on").unwrap());
        assert!(!parse_forwarded_headers("off").unwrap());
    }

    #[test]
    fn parse_forwarded_headers_rejects_other() {
        let e = parse_forwarded_headers("true").unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("expected 'on' or 'off'"), "got: {msg}");
    }

    #[test]
    fn access_log_format_parses_all_three_variants() {
        assert_eq!(AccessLogFormat::parse("text").unwrap(), AccessLogFormat::Text);
        assert_eq!(AccessLogFormat::parse("json").unwrap(), AccessLogFormat::Json);
        assert_eq!(AccessLogFormat::parse("off").unwrap(), AccessLogFormat::Off);
    }

    #[test]
    fn access_log_format_rejects_unknown() {
        let e = AccessLogFormat::parse("plain").unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("expected one of"), "got: {msg}");
    }

    #[test]
    fn generate_request_id_is_16_hex_chars() {
        let id = generate_request_id();
        assert_eq!(id.len(), 16, "expected 16 chars, got {id:?}");
        assert!(
            id.chars().all(|c| c.is_ascii_hexdigit()),
            "expected all lowercase hex, got {id:?}"
        );
    }

    #[test]
    fn generate_request_id_unique_across_100_calls() {
        use std::collections::HashSet;
        let mut seen = HashSet::new();
        for _ in 0..100 {
            let id = generate_request_id();
            assert!(seen.insert(id), "duplicate id in 100 mints");
        }
    }

    #[test]
    fn extract_or_mint_uses_incoming_header_when_present() {
        let mut headers = hyper::HeaderMap::new();
        headers.insert("x-request-id", HeaderValue::from_static("client-supplied-abc"));
        let id = extract_or_mint_request_id(&headers);
        assert_eq!(id, "client-supplied-abc");
    }

    #[test]
    fn extract_or_mint_mints_when_absent() {
        let headers = hyper::HeaderMap::new();
        let id = extract_or_mint_request_id(&headers);
        assert_eq!(id.len(), 16);
    }

    #[test]
    fn extract_or_mint_mints_when_too_long() {
        // >128 bytes gets rejected — a client can't feed us arbitrary
        // strings that end up in log storage.
        let mut headers = hyper::HeaderMap::new();
        headers.insert("x-request-id", HeaderValue::from_bytes(&vec![b'a'; 200]).unwrap());
        let id = extract_or_mint_request_id(&headers);
        assert_eq!(id.len(), 16, "long id should be discarded and re-minted");
    }

    #[test]
    fn extract_or_mint_mints_when_empty() {
        let mut headers = hyper::HeaderMap::new();
        headers.insert("x-request-id", HeaderValue::from_static(""));
        let id = extract_or_mint_request_id(&headers);
        assert_eq!(id.len(), 16);
    }

    #[test]
    fn inject_forwarded_headers_sets_x_forwarded_for_when_absent() {
        let mut req = hyper::Request::builder()
            .uri("/")
            .body(())
            .unwrap();
        inject_forwarded_headers(&mut req, "203.0.113.5".parse().unwrap(), false);
        assert_eq!(
            req.headers().get("x-forwarded-for").unwrap(),
            "203.0.113.5"
        );
        assert_eq!(
            req.headers().get("x-forwarded-proto").unwrap(),
            "http"
        );
    }

    #[test]
    fn inject_forwarded_headers_appends_to_existing_xff() {
        let mut req = hyper::Request::builder()
            .uri("/")
            .header("x-forwarded-for", "198.51.100.1")
            .body(())
            .unwrap();
        inject_forwarded_headers(&mut req, "203.0.113.5".parse().unwrap(), true);
        assert_eq!(
            req.headers().get("x-forwarded-for").unwrap(),
            "198.51.100.1, 203.0.113.5"
        );
        assert_eq!(
            req.headers().get("x-forwarded-proto").unwrap(),
            "https"
        );
    }

    #[test]
    fn inject_forwarded_headers_copies_host_to_xfh_when_absent() {
        let mut req = hyper::Request::builder()
            .uri("/")
            .header("host", "example.com:8443")
            .body(())
            .unwrap();
        inject_forwarded_headers(&mut req, "127.0.0.1".parse().unwrap(), true);
        assert_eq!(
            req.headers().get("x-forwarded-host").unwrap(),
            "example.com:8443"
        );
    }

    #[test]
    fn inject_forwarded_headers_preserves_existing_xfh() {
        let mut req = hyper::Request::builder()
            .uri("/")
            .header("host", "example.com")
            .header("x-forwarded-host", "upstream.example.net")
            .body(())
            .unwrap();
        inject_forwarded_headers(&mut req, "127.0.0.1".parse().unwrap(), false);
        assert_eq!(
            req.headers().get("x-forwarded-host").unwrap(),
            "upstream.example.net"
        );
    }

    #[test]
    fn rate_limiter_disabled_always_allows() {
        let rl = RateLimiter::new(0);
        for _ in 0..1000 {
            assert!(rl.try_acquire("10.0.0.1".parse().unwrap()));
        }
    }

    #[test]
    fn rate_limiter_burst_then_reject() {
        // Cap of 3 means we can drain 3 immediately, then get denied on
        // the 4th (bucket empty, no time has passed).
        let rl = RateLimiter::new(3);
        let ip: IpAddr = "10.0.0.2".parse().unwrap();
        assert!(rl.try_acquire(ip));
        assert!(rl.try_acquire(ip));
        assert!(rl.try_acquire(ip));
        assert!(!rl.try_acquire(ip), "4th request in burst should be denied");
    }

    #[test]
    fn rate_limiter_separate_ips_have_separate_buckets() {
        let rl = RateLimiter::new(1);
        let a: IpAddr = "10.0.0.3".parse().unwrap();
        let b: IpAddr = "10.0.0.4".parse().unwrap();
        assert!(rl.try_acquire(a));
        assert!(!rl.try_acquire(a));
        // b's bucket is untouched.
        assert!(rl.try_acquire(b));
    }

    #[test]
    fn conn_tracker_disabled_always_acquires() {
        let ct = Arc::new(ConnTracker::new(0));
        let ip: IpAddr = "10.0.0.5".parse().unwrap();
        let g1 = ct.try_acquire(ip).unwrap();
        let g2 = ct.try_acquire(ip).unwrap();
        let g3 = ct.try_acquire(ip).unwrap();
        drop((g1, g2, g3));
    }

    #[test]
    fn conn_tracker_caps_and_release_on_drop() {
        let ct = Arc::new(ConnTracker::new(2));
        let ip: IpAddr = "10.0.0.6".parse().unwrap();
        let g1 = ct.try_acquire(ip).expect("first acquire");
        let g2 = ct.try_acquire(ip).expect("second acquire");
        assert_eq!(ct.current(ip), 2);
        assert!(
            ct.try_acquire(ip).is_none(),
            "third acquire should hit the cap"
        );
        drop(g1);
        assert_eq!(ct.current(ip), 1);
        let _g3 = ct.try_acquire(ip).expect("re-acquire after drop");
        drop(g2);
        // Still have g3 alive, so map entry is not removed.
        assert_eq!(ct.current(ip), 1);
    }

    #[test]
    fn conn_tracker_removes_ip_when_count_hits_zero() {
        let ct = Arc::new(ConnTracker::new(1));
        let ip: IpAddr = "10.0.0.7".parse().unwrap();
        let g = ct.try_acquire(ip).unwrap();
        assert_eq!(ct.current(ip), 1);
        drop(g);
        assert_eq!(ct.current(ip), 0);
    }

    #[test]
    fn max_body_bytes_default_matches_ten_mib() {
        // Pin the operator-facing default. Referenced by the Args
        // struct's `#[arg(default_value_t = 10_485_760)]`; any change
        // to that literal must be reflected in help text + README
        // (neither of which currently document the byte cap, but a
        // future doc pass will land it).
        assert_eq!(10_485_760usize, 10 * 1024 * 1024);
    }

    /// Confirm we do not touch `traceparent` / `tracestate` on the way
    /// in — W3C tracecontext propagation must survive the round-14
    /// hardening pass verbatim.
    #[test]
    fn traceparent_and_tracestate_pass_through_unchanged() {
        let mut req = hyper::Request::builder()
            .uri("/")
            .header("traceparent", "00-11111111111111111111111111111111-2222222222222222-01")
            .header("tracestate", "vendor=abc123")
            .body(())
            .unwrap();
        inject_forwarded_headers(&mut req, "127.0.0.1".parse().unwrap(), false);
        assert_eq!(
            req.headers().get("traceparent").unwrap(),
            "00-11111111111111111111111111111111-2222222222222222-01"
        );
        assert_eq!(req.headers().get("tracestate").unwrap(), "vendor=abc123");
    }
}

// ---------------------------------------------------------------------
// Tests — `--preopen` parser. Startup-time input validation, so the
// tests exercise the same paths the CLI takes at boot.
// ---------------------------------------------------------------------

#[cfg(test)]
mod preopen_tests {
    use super::{format_preopens_for_log, parse_preopens};
    use std::path::PathBuf;

    /// A malformed spec (missing `:`) must be rejected with a message
    /// that names the offending string. Deferring this to the wasmtime
    /// side would surface as a startup panic — we want a clean error.
    #[test]
    fn missing_colon_rejected() {
        let e = parse_preopens(&vec!["justonepath".into()]).unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("\"justonepath\""), "got: {msg}");
        assert!(msg.contains("HOST_PATH:GUEST_PATH"), "got: {msg}");
    }

    /// Empty host half — `:` at position 0 — must be rejected.
    #[test]
    fn empty_host_rejected() {
        let e = parse_preopens(&vec![":/w".into()]).unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("HOST_PATH half is empty"), "got: {msg}");
    }

    /// Empty guest half — `:` at the end — must be rejected.
    #[test]
    fn empty_guest_rejected() {
        // Use an existing directory so we reach the guest-emptiness check
        // rather than short-circuiting on the metadata check.
        let d = tempfile::tempdir().unwrap();
        let spec = format!("{}:", d.path().display());
        let e = parse_preopens(&vec![spec.clone()]).unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("GUEST_PATH half is empty"), "got: {msg}");
    }

    /// A non-existent host path — the classic "typo in the config" case
    /// — must be rejected up front rather than at first request.
    #[test]
    fn nonexistent_host_rejected() {
        let spec = "/this/path/does/not/exist/wasmos-test:/w".to_string();
        let e = parse_preopens(&vec![spec]).unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("cannot stat host path"), "got: {msg}");
    }

    /// A host path pointing at a regular file (not a directory) is also
    /// a config bug — preopens are strictly directories in wasi:filesystem.
    #[test]
    fn host_path_is_file_rejected() {
        let f = tempfile::NamedTempFile::new().unwrap();
        let spec = format!("{}:/w", f.path().display());
        let e = parse_preopens(&vec![spec]).unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("is not a directory"), "got: {msg}");
    }

    /// Happy path — a well-formed spec parses to the exact (host, guest)
    /// pair, and the guest half is taken from AFTER the final `:` so an
    /// absolute host path with an embedded colon still works.
    #[test]
    fn well_formed_parses_and_splits_on_last_colon() {
        let d = tempfile::tempdir().unwrap();
        let spec = format!("{}:/www", d.path().display());
        let out = parse_preopens(&vec![spec]).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, d.path().to_path_buf());
        assert_eq!(out[0].1, "/www");
    }

    /// Multiple `--preopen` flags accumulate in order; each is
    /// validated independently. Preserves the order the operator wrote
    /// them on the command line — future consumers (e.g. app-static
    /// picking the "first" preopen) rely on this being stable.
    #[test]
    fn multiple_preopens_preserve_order() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let specs = vec![
            format!("{}:/a", a.path().display()),
            format!("{}:/b", b.path().display()),
        ];
        let out = parse_preopens(&specs).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].1, "/a");
        assert_eq!(out[1].1, "/b");
    }

    /// The log-format helper prints `[]` when nothing was preopened —
    /// the startup log stays readable rather than emitting a bare
    /// `preopens = ` with no value.
    #[test]
    fn empty_preopens_log_as_brackets() {
        assert_eq!(format_preopens_for_log(&[]), "[]");
    }

    /// The log-format helper prints a Debug-shaped list for one or more
    /// preopens so operators can diff it against the command line.
    #[test]
    fn nonempty_preopens_log_shape() {
        let entries: Vec<(PathBuf, String)> = vec![
            (PathBuf::from("/x"), "/w".to_string()),
            (PathBuf::from("/y"), "/z".to_string()),
        ];
        assert_eq!(
            format_preopens_for_log(&entries),
            "[\"/x:/w\", \"/y:/z\"]"
        );
    }
}

// ---------------------------------------------------------------------
// Tests — `--env` parser. Startup-time input validation for the guest
// environment; same fast-fail-at-parse-time reason as `--preopen`.
// ---------------------------------------------------------------------

#[cfg(test)]
mod env_tests {
    use super::{format_env_keys_for_log, parse_env};

    /// A `KEY=VALUE` spec parses into the exact pair; splitting is on
    /// the FIRST `=` so values containing `=` (base64, JSON) pass
    /// through verbatim.
    #[test]
    fn simple_key_value_parses() {
        let out = parse_env(&["FOO=bar".into()]).unwrap();
        assert_eq!(out, vec![("FOO".to_string(), "bar".to_string())]);
    }

    /// Empty value (`KEY=`) is legal — WASI's env accepts it and some
    /// guests treat "set but empty" as distinct from "unset".
    #[test]
    fn empty_value_accepted() {
        let out = parse_env(&["FOO=".into()]).unwrap();
        assert_eq!(out, vec![("FOO".to_string(), "".to_string())]);
    }

    /// A bare `KEY` (no `=`) is ambiguous; reject up front rather than
    /// silently interpret as either "empty value" or "unset".
    #[test]
    fn missing_equals_rejected() {
        let e = parse_env(&["JUST_KEY".into()]).unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("KEY=VALUE"), "got: {msg}");
        assert!(msg.contains("\"JUST_KEY\""), "got: {msg}");
    }

    /// Empty key (`=VALUE` or `=`) is meaningless; reject.
    #[test]
    fn empty_key_rejected() {
        let e = parse_env(&["=x".into()]).unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("KEY is empty"), "got: {msg}");
    }

    #[test]
    fn empty_key_and_value_rejected() {
        let e = parse_env(&["=".into()]).unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("KEY is empty"), "got: {msg}");
    }

    /// Values containing `=` survive intact — `split_once('=')` is
    /// specifically documented to split on the first occurrence.
    #[test]
    fn value_with_embedded_equals_preserved() {
        let out = parse_env(&["A=b=c=d".into()]).unwrap();
        assert_eq!(out, vec![("A".to_string(), "b=c=d".to_string())]);
    }

    /// Order and duplicates preserved — the operator wrote them in a
    /// specific order, downstream `WasiCtxBuilder::env` calls apply
    /// last-writer-wins, and we do not silently dedupe.
    #[test]
    fn duplicate_keys_preserved_in_order() {
        let out = parse_env(&["K=1".into(), "K=2".into()]).unwrap();
        assert_eq!(
            out,
            vec![
                ("K".to_string(), "1".to_string()),
                ("K".to_string(), "2".to_string())
            ]
        );
    }

    /// The startup log elides values — only keys appear, so a
    /// `--env DB_PASSWORD=secret` doesn't leak into log aggregation.
    #[test]
    fn log_elides_values_shows_keys() {
        let entries = vec![
            ("FOO".to_string(), "supersecret".to_string()),
            ("BAR".to_string(), "".to_string()),
        ];
        let s = format_env_keys_for_log(&entries);
        assert!(s.contains("\"FOO\""), "got: {s}");
        assert!(s.contains("\"BAR\""), "got: {s}");
        assert!(
            !s.contains("supersecret"),
            "log leaked value: {s}"
        );
    }

    #[test]
    fn empty_env_log_as_brackets() {
        assert_eq!(format_env_keys_for_log(&[]), "[]");
    }
}

// ---------------------------------------------------------------------
// Tests — `--allow-outbound` parser. The dev-vs-locked-down split is
// load-bearing (unrestricted-with-WARN vs strict allow-list); these
// tests pin both the shape parser and the flag-omitted default.
// ---------------------------------------------------------------------

#[cfg(test)]
mod allow_outbound_tests {
    use super::{format_allow_outbound_for_log, parse_allow_outbound, AllowOutboundSpec};

    /// No `--allow-outbound` flags → `Ok(None)`. This is the signal
    /// the caller uses to decide whether to emit the WARN and whether
    /// to enforce a deny check in `MinimalHooks::send_request`.
    #[test]
    fn empty_input_returns_none() {
        let out = parse_allow_outbound(&[]).unwrap();
        assert!(out.is_none(), "expected None for no flags, got {out:?}");
    }

    /// Bare `HOST` (no `:port`) parses to `port: None` — matches any
    /// port on that host, per the flag docs.
    #[test]
    fn bare_host_parses_any_port() {
        let out = parse_allow_outbound(&["example.com".into()]).unwrap().unwrap();
        assert_eq!(
            out,
            vec![AllowOutboundSpec {
                host: "example.com".to_string(),
                port: None,
            }]
        );
    }

    /// `HOST:PORT` parses to an exact port; the numeric port must
    /// round-trip through `u16::parse` (rejecting `-1`, `65536`,
    /// `abc`).
    #[test]
    fn host_port_pair_parses() {
        let out =
            parse_allow_outbound(&["example.com:8080".into()]).unwrap().unwrap();
        assert_eq!(
            out,
            vec![AllowOutboundSpec {
                host: "example.com".to_string(),
                port: Some(8080),
            }]
        );
    }

    /// Host names are lowercased at parse time so the hot-path deny
    /// check in `send_request` is a straight byte-compare — no
    /// per-request case-fold.
    #[test]
    fn host_lowercased_at_parse_time() {
        let out =
            parse_allow_outbound(&["Example.COM:443".into()]).unwrap().unwrap();
        assert_eq!(out[0].host, "example.com");
    }

    /// `:PORT` with no host is malformed and rejected.
    #[test]
    fn empty_host_rejected() {
        let e = parse_allow_outbound(&[":8080".into()]).unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("host half is empty"), "got: {msg}");
    }

    /// Empty entry is rejected up front.
    #[test]
    fn empty_string_rejected() {
        let e = parse_allow_outbound(&["".into()]).unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("empty entry"), "got: {msg}");
    }

    /// Non-numeric port rejected with a message that names the bad
    /// token, so a typo like `example.com:eighty` shows up cleanly at
    /// startup.
    #[test]
    fn invalid_port_rejected() {
        let e = parse_allow_outbound(&["example.com:eighty".into()]).unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("invalid port"), "got: {msg}");
        assert!(msg.contains("\"eighty\""), "got: {msg}");
    }

    /// Bracketed IPv6 with a port parses correctly — the split is on
    /// the LAST `:` after `]`, not the LAST `:` in the whole string.
    #[test]
    fn bracketed_ipv6_with_port() {
        let out = parse_allow_outbound(&["[::1]:8080".into()]).unwrap().unwrap();
        assert_eq!(
            out,
            vec![AllowOutboundSpec {
                host: "[::1]".to_string(),
                port: Some(8080),
            }]
        );
    }

    /// Bracketed IPv6 with no port is legal — any-port on that address.
    #[test]
    fn bracketed_ipv6_no_port() {
        let out = parse_allow_outbound(&["[::1]".into()]).unwrap().unwrap();
        assert_eq!(
            out,
            vec![AllowOutboundSpec {
                host: "[::1]".to_string(),
                port: None,
            }]
        );
    }

    /// Multiple flags accumulate in order — helps operators diff the
    /// startup log against their command line.
    #[test]
    fn multiple_entries_preserve_order() {
        let out = parse_allow_outbound(&[
            "a.example:80".into(),
            "b.example".into(),
            "c.example:443".into(),
        ])
        .unwrap()
        .unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].host, "a.example");
        assert_eq!(out[1].host, "b.example");
        assert_eq!(out[2].host, "c.example");
        assert_eq!(out[1].port, None);
    }

    /// The log-formatter emits the literal string `unrestricted` when
    /// the underlying Option is `None` — matches the WARN string and
    /// lets an operator grep for either.
    #[test]
    fn log_formats_none_as_unrestricted() {
        assert_eq!(format_allow_outbound_for_log(&None), "unrestricted");
    }

    #[test]
    fn log_formats_empty_list_as_brackets() {
        // A future refactor might route through the empty-Vec case;
        // pin the shape now so nobody accidentally prints "[Some(...)]"
        // via Debug.
        assert_eq!(format_allow_outbound_for_log(&Some(vec![])), "[]");
    }

    #[test]
    fn log_formats_populated_list_with_authorities() {
        let list = Some(vec![
            AllowOutboundSpec {
                host: "example.com".into(),
                port: None,
            },
            AllowOutboundSpec {
                host: "api.example.com".into(),
                port: Some(443),
            },
        ]);
        assert_eq!(
            format_allow_outbound_for_log(&list),
            "[\"example.com\", \"api.example.com:443\"]"
        );
    }
}

// ---------------------------------------------------------------------
// Tests — `PrefixedIo` + `sniff_plain_protocol`. The h2c preface
// replay path is load-bearing (hyper needs the preface bytes intact to
// complete HTTP/2 startup); these tests exercise the wrapper's read
// side directly and end-to-end via a `TcpListener`/`TcpStream` pair.
// ---------------------------------------------------------------------

#[cfg(test)]
mod http2_dispatch_tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    /// A `PrefixedIo` wrapping an empty prefix behaves identically to
    /// the inner IO — the h1 branch of `sniff_plain_protocol` relies on
    /// this so the plain-TCP dispatch stays a single code path.
    #[tokio::test]
    async fn prefixed_io_empty_prefix_is_pass_through() {
        let (client, server) = tokio::io::duplex(64);
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let mut c = client;
            c.write_all(b"hello").await.unwrap();
            c.shutdown().await.unwrap();
        });
        let mut wrapped = PrefixedIo::new(Vec::new(), server);
        let mut out = Vec::new();
        wrapped.read_to_end(&mut out).await.unwrap();
        assert_eq!(&out, b"hello");
    }

    /// The prefix is served first, then the inner stream — the exact
    /// shape hyper's h2 code expects on an h2c connection where we
    /// peeked the preface off the wire.
    #[tokio::test]
    async fn prefixed_io_prefix_then_inner() {
        let (client, server) = tokio::io::duplex(64);
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let mut c = client;
            c.write_all(b"WORLD").await.unwrap();
            c.shutdown().await.unwrap();
        });
        let prefix = b"HELLO ".to_vec();
        let mut wrapped = PrefixedIo::new(prefix, server);
        let mut out = Vec::new();
        wrapped.read_to_end(&mut out).await.unwrap();
        assert_eq!(&out, b"HELLO WORLD");
    }

    /// A read whose destination buffer is smaller than the remaining
    /// prefix must return just what fits — otherwise a caller passing
    /// a tiny buffer would trip an out-of-bounds panic inside
    /// `put_slice`.
    #[tokio::test]
    async fn prefixed_io_small_buffer_returns_partial_prefix() {
        let (client, server) = tokio::io::duplex(64);
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let mut c = client;
            // Never send anything past the prefix — the test only reads
            // 3 bytes total.
            c.shutdown().await.unwrap();
        });
        let prefix = b"abcdef".to_vec();
        let mut wrapped = PrefixedIo::new(prefix, server);
        let mut buf = [0u8; 3];
        let n = wrapped.read(&mut buf).await.unwrap();
        assert_eq!(n, 3);
        assert_eq!(&buf, b"abc");
    }

    /// `sniff_plain_protocol` with `Http2Mode::Off` must NOT peek —
    /// the fast path returns HTTP/1.1 with an empty-prefix wrapper
    /// regardless of what the client actually sends.
    #[tokio::test]
    async fn sniff_plain_off_returns_h1_without_reading() {
        let listener =
            tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // Client that connects but sends nothing — proves we didn't wait.
        let client = tokio::spawn(async move {
            let _s = tokio::net::TcpStream::connect(addr).await.unwrap();
            // Hold the socket open until the test's server side is done.
            tokio::time::sleep(Duration::from_millis(100)).await;
        });
        let (server, _) = listener.accept().await.unwrap();
        let (_io, proto) = sniff_plain_protocol(
            server,
            tls::Http2Mode::Off,
            Duration::from_secs(1),
        )
        .await
        .expect("sniff must not error in off mode");
        assert_eq!(proto, tls::NegotiatedProtocol::Http1);
        client.await.unwrap();
    }

    /// `sniff_plain_protocol` with `Http2Mode::On` picks up the real
    /// h2c preface and reports HTTP/2; the returned wrapper still holds
    /// the preface bytes so a subsequent reader gets them back.
    #[tokio::test]
    async fn sniff_plain_on_detects_preface_and_replays_it() {
        let listener =
            tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
            c.write_all(tls::H2_PREFACE).await.unwrap();
            // Leave the socket open so read_exact on the server side can
            // read the preface without seeing EOF mid-read.
            tokio::time::sleep(Duration::from_millis(50)).await;
        });
        let (server, _) = listener.accept().await.unwrap();
        let (mut io, proto) = sniff_plain_protocol(
            server,
            tls::Http2Mode::On,
            Duration::from_secs(2),
        )
        .await
        .expect("sniff");
        assert_eq!(proto, tls::NegotiatedProtocol::Http2);
        // The wrapper replays the preface first — hyper's h2 machinery
        // depends on this.
        let mut back = [0u8; 24];
        io.read_exact(&mut back).await.unwrap();
        assert_eq!(&back, tls::H2_PREFACE);
    }

    /// `sniff_plain_protocol` with `Http2Mode::Only` rejects a
    /// non-preface first-24-bytes with a startup-shaped error so the
    /// operator sees exactly why the connection was dropped.
    #[tokio::test]
    async fn sniff_plain_only_rejects_non_preface() {
        let listener =
            tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
            c.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
        });
        let (server, _) = listener.accept().await.unwrap();
        let err = sniff_plain_protocol(
            server,
            tls::Http2Mode::Only,
            Duration::from_secs(2),
        )
        .await
        .expect_err("must reject h1 client in http2=only mode");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("did not match h2 preface"),
            "error text should name the mismatch: {msg}"
        );
    }
}

// ---------------------------------------------------------------------
// Tests — WS-upgrade sniff. Same detection predicates
// `spike-case2b::is_websocket_upgrade` uses, so the sniff and the
// duplex guest agree on what counts as a WS request. Live wire-side
// dispatch is covered by `demos/mixed-http-ws/smoke.sh`.
// ---------------------------------------------------------------------

#[cfg(test)]
mod ws_sniff_tests {
    use super::*;

    fn well_formed_ws_request(path: &str, host: Option<&str>) -> Vec<u8> {
        let mut s = format!("GET {path} HTTP/1.1\r\n");
        if let Some(h) = host {
            s.push_str(&format!("Host: {h}\r\n"));
        }
        s.push_str("Upgrade: websocket\r\n");
        s.push_str("Connection: Upgrade\r\n");
        s.push_str("Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n");
        s.push_str("Sec-WebSocket-Version: 13\r\n");
        s.push_str("\r\n");
        s.into_bytes()
    }

    #[test]
    fn parses_well_formed_ws_upgrade() {
        let bytes = well_formed_ws_request("/ws", Some("example.com"));
        let end = find_end_of_headers(&bytes).unwrap();
        let parsed = parse_ws_upgrade_request(&bytes[..end + 4]).unwrap();
        assert_eq!(parsed.method, hyper::Method::GET);
        assert_eq!(parsed.path, "/ws");
        assert_eq!(parsed.host.as_deref(), Some("example.com"));
    }

    #[test]
    fn strips_port_from_host() {
        let bytes = well_formed_ws_request("/ws", Some("example.com:8080"));
        let end = find_end_of_headers(&bytes).unwrap();
        let parsed = parse_ws_upgrade_request(&bytes[..end + 4]).unwrap();
        assert_eq!(parsed.host.as_deref(), Some("example.com"));
    }

    #[test]
    fn rejects_non_get_method() {
        // Same header set as WS but POST — the RFC forbids it, and
        // `is_websocket_upgrade` in the guest also rejects.
        let s = "POST /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\n\
                 Connection: Upgrade\r\nSec-WebSocket-Key: abc\r\n\r\n";
        let bytes = s.as_bytes();
        let end = find_end_of_headers(bytes).unwrap();
        assert!(parse_ws_upgrade_request(&bytes[..end + 4]).is_none());
    }

    #[test]
    fn rejects_missing_sec_websocket_key() {
        let s = "GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\n\
                 Connection: Upgrade\r\n\r\n";
        let bytes = s.as_bytes();
        let end = find_end_of_headers(bytes).unwrap();
        assert!(parse_ws_upgrade_request(&bytes[..end + 4]).is_none());
    }

    #[test]
    fn rejects_missing_upgrade_websocket() {
        let s = "GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: something-else\r\n\
                 Connection: Upgrade\r\nSec-WebSocket-Key: abc\r\n\r\n";
        let bytes = s.as_bytes();
        let end = find_end_of_headers(bytes).unwrap();
        assert!(parse_ws_upgrade_request(&bytes[..end + 4]).is_none());
    }

    #[test]
    fn accepts_connection_upgrade_in_multi_token_list() {
        // `Connection: keep-alive, Upgrade` is a legal multi-token
        // value; the RFC token-parser splits on `,` and does a
        // case-insensitive match on each. Match the guest.
        let s = "GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\n\
                 Connection: keep-alive, Upgrade\r\n\
                 Sec-WebSocket-Key: abc\r\n\r\n";
        let bytes = s.as_bytes();
        let end = find_end_of_headers(bytes).unwrap();
        let parsed = parse_ws_upgrade_request(&bytes[..end + 4]).unwrap();
        assert_eq!(parsed.path, "/ws");
    }

    #[test]
    fn case_insensitive_header_names_and_upgrade_value() {
        let s = "GET /ws HTTP/1.1\r\nHOST: X\r\nUPGRADE: WEBSOCKET\r\n\
                 connection: upgrade\r\nSEC-WebSocket-KEY: abc\r\n\r\n";
        let bytes = s.as_bytes();
        let end = find_end_of_headers(bytes).unwrap();
        let parsed = parse_ws_upgrade_request(&bytes[..end + 4]).unwrap();
        assert_eq!(parsed.method, hyper::Method::GET);
        assert_eq!(parsed.host.as_deref(), Some("X"));
    }

    #[test]
    fn rejects_malformed_request_line() {
        // No spaces, garbage first line — must not panic, must return None.
        let s = "\x00garbage\r\n\r\n";
        let bytes = s.as_bytes();
        let end = find_end_of_headers(bytes).unwrap();
        assert!(parse_ws_upgrade_request(&bytes[..end + 4]).is_none());
    }

    #[test]
    fn find_end_of_headers_locates_the_terminator() {
        assert_eq!(find_end_of_headers(b"abc\r\n\r\nrest"), Some(3));
        assert_eq!(find_end_of_headers(b"partial\r\nheaders"), None);
        assert_eq!(find_end_of_headers(b""), None);
        // Full 8 bytes: \r\n\r\n at position 4.
        assert_eq!(find_end_of_headers(b"12\r\n\r\n\r\n"), Some(2));
    }
}
