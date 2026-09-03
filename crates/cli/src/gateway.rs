//! `wasmos http gateway` — per-session dispatch on top of wasi:http.
//!
//! Same M6 semantics as the pre-pivot gateway, but wasi:http-shaped
//! instead of TCP-peeking: hyper delivers a structured
//! `hyper::Request`, we read `Cookie: wasmos-session=<id>` /
//! `X-Session-Id` off it, and dispatch into a per-session **warm**
//! `wasmtime::Store`. Same-session requests reuse the same Store → same
//! WASM linear memory → same static state (see `/counter` in the axum
//! app). Different sessions get isolated Stores.
//!
//! Concurrent same-session requests serialize on a `tokio::sync::Mutex`
//! around the store. Sessions evict on `--session-idle-timeout-secs`
//! (30-second background tick) and LRU-evict on `--max-sessions`.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use hyper::header::CONTENT_LENGTH;

use anyhow::{Context, Result};
use clap::Args as ClapArgs;
use hyper::service::service_fn;
use hyper::header::{COOKIE, HeaderValue, SET_COOKIE};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::Mutex as AsyncMutex;
use tracing::{error, info, warn};
use wasmtime::Store;
use wasmtime_wasi_http::io::TokioIo;
use wasmtime_wasi_http::p2::bindings::http::types::Scheme;
use wasmtime_wasi_http::p2::bindings::Proxy;
use wasmtime_wasi_http::p2::WasiHttpView;

use crate::kv::{self, KvStore};
use crate::kv_zenoh;
use crate::metrics::{self, Metrics};
use crate::serve::{
    AccessLogFormat, AllowOutboundList, ConnTracker, Ctx, LimitedBody, ProxyRuntime,
    RateLimiter, RequestHooks, error_response_with_id, extract_or_mint_request_id,
    format_allow_outbound_for_log, format_env_keys_for_log, format_preopens_for_log,
    inject_forwarded_headers, inject_response_request_id, negotiated_protocol_from_tls_stream,
    parse_allow_outbound, parse_env, parse_forwarded_headers, parse_preopens,
    serve_hyper_connection, sniff_plain_protocol,
};
use crate::tls;

#[derive(ClapArgs, Debug, Clone)]
pub struct Args {
    /// Path to a wasi:http/proxy component.
    pub component: PathBuf,

    /// Address:port to listen on.
    #[arg(long, default_value = "127.0.0.1:8080")]
    pub listen: SocketAddr,

    /// Evict a session after this many seconds of no activity.
    #[arg(long, default_value_t = 300)]
    pub session_idle_timeout_secs: u64,

    /// Maximum number of concurrent warm sessions. Beyond this,
    /// LRU eviction runs on session creation.
    #[arg(long, default_value_t = 256)]
    pub max_sessions: usize,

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

    /// Name of the session cookie the gateway reads from incoming
    /// `Cookie:` headers and emits back on `Set-Cookie:` when minting.
    /// Defaults to `wasmos-session`; override to align with an existing
    /// application cookie or a load-balancer's sticky-routing convention
    /// (e.g. an upstream that hashes on a specific cookie name).
    /// Only the cookie name changes — precedence (Cookie > X-Session-Id
    /// > mint) and the 64-byte value cap are unaffected.
    #[arg(long, default_value = "wasmos-session")]
    pub session_cookie_name: String,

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

    /// DNS name the ACME CA should issue a certificate for. See
    /// `wasmos http serve --help` for the syntax and the required
    /// paired flags (`--acme-email`, `--acme-tos-agree`); the two
    /// subcommands share one parser and one driver.
    #[arg(long = "acme-domain", value_name = "DOMAIN", action = clap::ArgAction::Append)]
    pub acme_domain: Vec<String>,

    /// Contact email registered with the ACME CA. See
    /// `wasmos http serve --help`.
    #[arg(long)]
    pub acme_email: Option<String>,

    /// ACME directory endpoint URL. Defaults to Let's Encrypt
    /// production. See `wasmos http serve --help`.
    #[arg(long, value_name = "URL")]
    pub acme_directory: Option<String>,

    /// Filesystem path for the ACME on-disk cache. Defaults to
    /// `./.wasmos/acme/`. See `wasmos http serve --help`.
    #[arg(long, value_name = "PATH")]
    pub acme_cache_dir: Option<PathBuf>,

    /// Explicit opt-in to the ACME CA's Terms of Service. Required
    /// when any `--acme-domain` is set. See `wasmos http serve --help`.
    #[arg(long)]
    pub acme_tos_agree: bool,

    /// Which ACME challenge type — `alpn` (default) or `dns`
    /// (DNS-01, required for wildcards). See
    /// `wasmos http serve --help` for the full flag semantics; the
    /// two subcommands share one parser and one driver.
    #[arg(long = "acme-challenge", value_name = "alpn|dns", default_value = crate::acme::DEFAULT_ACME_CHALLENGE)]
    pub acme_challenge: String,

    /// DNS-01 provider — `cloudflare` or `manual`. See
    /// `wasmos http serve --help`.
    #[arg(long = "acme-dns01-provider", value_name = "cloudflare|manual")]
    pub acme_dns01_provider: Option<String>,

    /// Cloudflare API token for `--acme-dns01-provider cloudflare`.
    /// Falls back to `CLOUDFLARE_API_TOKEN` env. See
    /// `wasmos http serve --help`.
    #[arg(long = "acme-dns01-cloudflare-api-token", value_name = "TOKEN")]
    pub acme_dns01_cloudflare_api_token: Option<String>,

    /// Explicit opt-in for the interactive manual DNS-01 provider.
    /// Required with `--acme-dns01-provider manual`. See
    /// `wasmos http serve --help`.
    #[arg(long = "acme-dns01-manual")]
    pub acme_dns01_manual: bool,

    /// Grant every session a read-only capability to a host directory,
    /// mapped into the guest's filesystem namespace. Format is
    /// `HOST_PATH:GUEST_PATH`, e.g. `./www:/www`. Repeatable.
    ///
    /// The split happens on the LAST `:` so absolute host paths on Unix
    /// work as-is; Windows drive-letter paths are not supported. Both
    /// halves must be non-empty and the host path must exist and be a
    /// directory at startup. Same validation as `wasmos http serve`.
    ///
    /// The preopen set is shared across all sessions — since every
    /// session's warm `wasmtime::Store` is fed the same wasi:filesystem
    /// preopens, all sessions see the same host directories at the
    /// same guest paths. Read-only for round 10; `--preopen-rw` will
    /// land later.
    #[arg(long = "preopen", value_name = "HOST:GUEST", action = clap::ArgAction::Append)]
    pub preopens: Vec<String>,

    /// Grant every session a read+write capability to a host directory.
    /// See `wasmos http serve --help` for the syntax; identical parser
    /// and permissions (`DirPerms::READ | DirPerms::MUTATE`,
    /// `FilePerms::READ | FilePerms::WRITE`).
    #[arg(long = "preopen-rw", value_name = "HOST:GUEST", action = clap::ArgAction::Append)]
    pub preopens_rw: Vec<String>,

    /// Set an environment variable in every session's guest instance.
    /// See `wasmos http serve --help` for the syntax + validation
    /// rules; the two subcommands share one parser so behavior is
    /// identical. Values are elided from the startup log.
    #[arg(long = "env", value_name = "KEY=VALUE", action = clap::ArgAction::Append)]
    pub env: Vec<String>,

    /// Restrict guest outbound HTTP to a set of authorities. See
    /// `wasmos http serve --help` for the syntax + omitted-=-unrestricted
    /// semantics; the two subcommands share one parser + one host
    /// hook.
    #[arg(
        long = "allow-outbound",
        value_name = "HOST[:PORT]",
        action = clap::ArgAction::Append
    )]
    pub allow_outbound: Vec<String>,

    /// Grant every session a named in-memory kv bucket via
    /// `wasi:keyvalue/store@0.2.0-draft`. See `wasmos http serve
    /// --help` for the format + validation rules; the two subcommands
    /// share one parser + one host binding.
    ///
    /// The bucket set is shared across every session — a `PUT` from
    /// session A is visible on the next `GET` from session B. If
    /// per-session isolation is what you want, use one bucket per
    /// session id inside the guest (there is no host-side "namespace
    /// by session" today).
    #[arg(
        long = "kv-bucket",
        value_name = "NAME[:INITIAL_JSON]",
        action = clap::ArgAction::Append
    )]
    pub kv_bucket: Vec<String>,

    /// Select the backing store for `wasi:keyvalue`. See `wasmos http
    /// serve --help` for the syntax + `zenoh` stub-status notes; the
    /// two subcommands share one parser and one backend construction
    /// path so behavior is identical.
    #[arg(long = "kv-backend", value_name = "BACKEND", default_value = "memory")]
    pub kv_backend: String,

    /// Label this replica in the mesh. See `wasmos http serve --help`
    /// for the syntax; ignored for `--kv-backend memory`.
    #[arg(long = "kv-node-id", value_name = "ID")]
    pub kv_node_id: Option<String>,

    /// Inject reverse-proxy `X-Forwarded-*` headers into every incoming
    /// request. See `wasmos http serve --help` for the exact semantics.
    /// Default: `on`.
    #[arg(long = "forwarded-headers", value_name = "on|off", default_value = "on")]
    pub forwarded_headers: String,

    /// Reject request bodies exceeding this many bytes with `413
    /// Payload Too Large`. Default: 10485760 (10 MiB).
    #[arg(long = "max-body-bytes", default_value_t = 10_485_760)]
    pub max_body_bytes: usize,

    /// Per-peer-IP request rate limit (token bucket). Default: 0
    /// (disabled).
    #[arg(long = "rate-limit-per-ip", default_value_t = 0)]
    pub rate_limit_per_ip: u32,

    /// Cap concurrent TCP connections from one IP. Default: 0
    /// (disabled).
    #[arg(long = "max-per-ip-conns", default_value_t = 0)]
    pub max_per_ip_conns: usize,

    /// Per-request access-log format: `text` (default) | `json` | `off`.
    #[arg(long = "access-log", value_name = "FORMAT", default_value = "text")]
    pub access_log: String,

    /// HTTP/2 support on the listener. See `wasmos http serve --help`
    /// for the exact semantics — the two subcommands share one parser
    /// and one dispatch path. `on` (default) accepts both HTTP/1.1 and
    /// HTTP/2 (ALPN on TLS, prior-knowledge preface on plain TCP);
    /// `off` disables HTTP/2; `only` accepts HTTP/2 exclusively.
    #[arg(long = "http2", value_name = "on|off|only", default_value = "on")]
    pub http2: String,
}

pub fn run(args: Args) -> Result<()> {
    // Same shape as `serve::run`: validate the TLS/ACME flag surface
    // up front so a mis-configured startup errors cleanly before we
    // bind or compile the component. See `serve::run` for the shared
    // rationale — this mirrors it exactly so the two subcommands stay
    // in lock-step.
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
        // Consult `CLOUDFLARE_API_TOKEN` env fallback — same
        // rationale as `serve::run` — see the flag docstring above.
        true,
    )?;
    // Parse `--http2 on|off|only` up front — shared parser with `serve`
    // so the two subcommands accept the same syntax and same errors.
    let http2_mode = tls::Http2Mode::parse(&args.http2)?;
    let tls_shared = build_tls_shared(
        args.tls_cert.as_deref(),
        args.tls_key.as_deref(),
        http2_mode,
    )?;
    // Parse + validate `--preopen`, `--env`, and `--allow-outbound`
    // args before we bind. Shared implementation with `serve::run` so
    // the two subcommands accept exactly the same syntax and reject
    // the same failure modes.
    let preopens = Arc::new(parse_preopens(&args.preopens)?);
    let preopens_rw = Arc::new(parse_preopens(&args.preopens_rw)?);
    let env = Arc::new(parse_env(&args.env)?);
    let allow_outbound = Arc::new(parse_allow_outbound(&args.allow_outbound)?);
    // Round 15: mirror `serve::run`. Parse `--kv-backend` +
    // `--kv-node-id` up front so a typo fails startup rather than
    // silently reverting to the memory backend.
    let kv_backend_spec = kv_zenoh::KvBackendSpec::parse(&args.kv_backend)?;
    let kv_backend =
        kv_zenoh::build_backend(&kv_backend_spec, args.kv_node_id.as_deref())?;
    let kv_store = kv::build_kv_store(kv_backend, &args.kv_bucket)?;
    // Round-14 hardening — parse the six new hooks up-front so a
    // misconfigured flag surfaces as a startup error, not a first-request
    // 500. Behavior is identical to `serve.rs`.
    let forwarded_headers_on = parse_forwarded_headers(&args.forwarded_headers)?;
    let access_log_format = AccessLogFormat::parse(&args.access_log)?;
    if args.max_body_bytes == 0 {
        return Err(anyhow::anyhow!(
            "--max-body-bytes must be > 0 (pass a large number if you really want no cap)"
        ));
    }
    let rate_limiter = Arc::new(RateLimiter::new(args.rate_limit_per_ip));
    let conn_tracker = Arc::new(ConnTracker::new(args.max_per_ip_conns));
    let hooks = RequestHooks {
        forwarded_headers_on,
        max_body_bytes: args.max_body_bytes,
        access_log_format,
        rate_limiter,
        conn_tracker,
    };
    // Round 15: freeze the kv-backend display strings up front so
    // async_main just receives owned strings — matches the shape of
    // the other flag-derived args already threaded in.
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
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("building tokio runtime")?;
    rt.block_on(async_main(
        args,
        tls_shared,
        acme_settings,
        http2_mode,
        preopens,
        preopens_rw,
        env,
        allow_outbound,
        kv_store,
        hooks,
        kv_backend_kind,
        kv_endpoints_display,
        kv_node_id_display,
    ))
}

#[allow(clippy::too_many_arguments)]
async fn async_main(
    args: Args,
    tls_shared: Option<tls::SharedServerConfig>,
    acme_settings: Option<crate::acme::AcmeSettings>,
    http2_mode: tls::Http2Mode,
    preopens: Arc<Vec<(PathBuf, String)>>,
    preopens_rw: Arc<Vec<(PathBuf, String)>>,
    env: Arc<Vec<(String, String)>>,
    allow_outbound: Arc<AllowOutboundList>,
    kv_store: KvStore,
    hooks: RequestHooks,
    kv_backend_kind: &'static str,
    kv_endpoints_display: String,
    kv_node_id_display: String,
) -> Result<()> {
    let runtime = Arc::new(ProxyRuntime::load(&args.component)?);
    let sessions = Arc::new(SessionRegistry::default());

    // Stand up the ACME resolver + driver task inside the runtime if
    // the operator opted in — same pattern as `serve::run`. The mutual-
    // exclusion check in `acme::build_settings` guarantees `tls_shared`
    // is `None` here whenever `acme_settings` is `Some(_)`, so we
    // cannot double-install two configs.
    let tls_shared = match &acme_settings {
        Some(settings) => Some(crate::acme::setup(settings).await?),
        None => tls_shared,
    };
    let listener = TcpListener::bind(args.listen)
        .await
        .map_err(|e| anyhow::anyhow!("binding {}: {}", args.listen, e))?;
    let local = listener.local_addr().unwrap_or(args.listen);
    // Fix the outgoing wasi:http scheme once — same reasoning as in
    // `serve::run_dispatch_accept_loop`. Guests inspecting `scheme`
    // (e.g. to mint absolute self-URLs in redirects) get the truth.
    let scheme = if tls_shared.is_some() {
        Scheme::Https
    } else {
        Scheme::Http
    };
    let tls_enabled = tls_shared.is_some();

    // TLS reload via SIGHUP — only for the on-disk PEM path (mirrors
    // `serve::run`). The ACME path renews internally via the
    // `ResolvesServerCertAcme` resolver; there is no ArcSwap swap for
    // SIGHUP to trigger there.
    if acme_settings.is_none() {
        if let Some(shared) = &tls_shared {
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
    // Same log shape as `serve::run` — emit the parsed preopen list,
    // the env-key list (values elided), and the outbound-authority
    // policy so operators can confirm capability grants reached the
    // dispatcher.
    let preopen_display = format_preopens_for_log(&preopens);
    let preopen_rw_display = format_preopens_for_log(&preopens_rw);
    let env_keys_display = format_env_keys_for_log(&env);
    let allow_outbound_display = format_allow_outbound_for_log(&allow_outbound);
    let kv_buckets_display = kv::format_kv_buckets_for_log(&kv_store);
    if allow_outbound.as_ref().is_none() {
        warn!("outbound HTTP unrestricted — set --allow-outbound to lock down");
    }
    info!(
        %local,
        component = %args.component.display(),
        session_idle_timeout_secs = args.session_idle_timeout_secs,
        max_sessions = args.max_sessions,
        tls = tls_enabled,
        preopens_ro = %preopen_display,
        preopens_rw = %preopen_rw_display,
        env_keys = %env_keys_display,
        allow_outbound = %allow_outbound_display,
        kv_buckets = %kv_buckets_display,
        kv_backend = %kv_backend_kind,
        kv_endpoints = %kv_endpoints_display,
        kv_node_id = %kv_node_id_display,
        forwarded_headers = hooks.forwarded_headers_on,
        max_body_bytes = hooks.max_body_bytes,
        rate_limit_per_ip = args.rate_limit_per_ip,
        max_per_ip_conns = args.max_per_ip_conns,
        access_log = %args.access_log,
        http2 = %args.http2,
        "wasmos http gateway listening"
    );

    // Metrics observer — shared with every request path, the evictor
    // closures, and (if `--metrics-listen` is set) the scrape endpoint.
    // On serve.rs the equivalent Arc is only created when a scrape
    // endpoint is requested; here we always allocate one so the session
    // lifecycle counters are always writable — the extra atomics cost
    // nothing when nobody scrapes.
    let metrics = Arc::new(Metrics::new());
    if let Some(metrics_addr) = args.metrics_listen {
        let m = metrics.clone();
        tokio::spawn(async move {
            if let Err(e) = metrics::serve_metrics(metrics_addr, m).await {
                error!(addr = %metrics_addr, error = %format!("{e:#}"), "metrics server exited");
            }
        });
    }

    // Background evictor.
    {
        let sessions = sessions.clone();
        let metrics = metrics.clone();
        let idle = Duration::from_secs(args.session_idle_timeout_secs);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(30));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let evicted = sessions.evict_idle(idle, &metrics);
                if !evicted.is_empty() {
                    info!(count = evicted.len(), ids = ?evicted, "evicted idle sessions");
                }
            }
        });
    }

    let sem = Arc::new(tokio::sync::Semaphore::new(args.max_connections as usize));
    let max_sessions = args.max_sessions;
    let header_read_timeout = Duration::from_secs(args.header_read_timeout_secs);
    let keep_alive_timeout = Duration::from_secs(args.keep_alive_timeout_secs);
    let tls_active = tls_shared.is_some();
    // Share the configured cookie name across every request closure. An
    // `Arc<str>` avoids per-request `String` clones inside the service_fn
    // (the closure runs per connection, but the async block runs per
    // request); the name is set once at startup and never mutated.
    let session_cookie_name: Arc<str> = Arc::from(args.session_cookie_name.as_str());
    let mut sigint = Box::pin(tokio::signal::ctrl_c());

    loop {
        tokio::select! {
            _ = &mut sigint => {
                info!("received ctrl-c, stopping accept loop");
                return Ok(());
            }
            accepted = listener.accept() => {
                let (socket, peer) = match accepted {
                    Ok(x) => x,
                    Err(e) => { error!(error = %e, "accept failed"); continue; }
                };
                // Per-IP concurrent-connection cap (round-14). Enforced
                // BEFORE we grab the global semaphore or spawn a task so
                // one peer can't push global limits around by flooding.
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
                let runtime = runtime.clone();
                let sessions = sessions.clone();
                let metrics = metrics.clone();
                let session_cookie_name = session_cookie_name.clone();
                let tls_shared = tls_shared.clone();
                let scheme = scheme.clone();
                let preopens = preopens.clone();
                let preopens_rw = preopens_rw.clone();
                let env = env.clone();
                let allow_outbound = allow_outbound.clone();
                let kv_store = kv_store.clone();
                let hooks = hooks.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    // Drop-decrements on any exit path.
                    let _conn_guard = conn_guard;
                    // Two-branch dispatch, mirroring serve.rs: TLS
                    // branch builds a fresh acceptor off the current
                    // shared config (so a SIGHUP-driven swap takes
                    // effect starting with this new TCP connection),
                    // does the handshake, reads the negotiated ALPN,
                    // and hands hyper the TlsStream. Plain branch
                    // sniffs the h2c preface (when `--http2` allows it)
                    // and wraps the socket in a `PrefixedIo` so the
                    // peeked bytes are replayed to hyper. Both funnel
                    // into the same `serve_connection` helper below.
                    if let Some(shared) = tls_shared {
                        let acceptor = tls::current_acceptor(&shared);
                        match acceptor.accept(socket).await {
                            Ok(tls_stream) => {
                                let protocol = negotiated_protocol_from_tls_stream(&tls_stream);
                                serve_connection(
                                    tls_stream,
                                    peer,
                                    runtime,
                                    sessions,
                                    metrics,
                                    session_cookie_name,
                                    max_sessions,
                                    header_read_timeout,
                                    keep_alive_timeout,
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
                                .await;
                            }
                            Err(e) => {
                                warn!(%peer, error = %e, "TLS handshake failed");
                            }
                        }
                    } else {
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
                        serve_connection(
                            io_wrapped,
                            peer,
                            runtime,
                            sessions,
                            metrics,
                            session_cookie_name,
                            max_sessions,
                            header_read_timeout,
                            keep_alive_timeout,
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
                        .await;
                    }
                });
            }
        }
    }
}

/// Drive one accepted (possibly-TLS-wrapped) connection through hyper.
///
/// Extracted so the TLS and plain accept branches in `async_main`
/// share one implementation and stay in lock-step — every request-side
/// concern (session resolution, mint-cookie emission, metrics, keep-
/// alive lifetime) lives here exactly once.
#[allow(clippy::too_many_arguments)] // one call site; splitting into a
// struct trades one signature for another and hides no arg noise.
async fn serve_connection<IO>(
    socket: IO,
    peer: SocketAddr,
    runtime: Arc<ProxyRuntime>,
    sessions: Arc<SessionRegistry>,
    metrics: Arc<Metrics>,
    session_cookie_name: Arc<str>,
    max_sessions: usize,
    header_read_timeout: Duration,
    keep_alive_timeout: Duration,
    scheme: Scheme,
    preopens: Arc<Vec<(PathBuf, String)>>,
    preopens_rw: Arc<Vec<(PathBuf, String)>>,
    env: Arc<Vec<(String, String)>>,
    allow_outbound: Arc<AllowOutboundList>,
    kv_store: KvStore,
    hooks: RequestHooks,
    tls_active: bool,
    protocol: tls::NegotiatedProtocol,
) where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let io = TokioIo::new(socket);
    let svc = service_fn(move |req| {
        let runtime = runtime.clone();
        let sessions = sessions.clone();
        let metrics = metrics.clone();
        let session_cookie_name = session_cookie_name.clone();
        let scheme = scheme.clone();
        let preopens = preopens.clone();
        let preopens_rw = preopens_rw.clone();
        let env = env.clone();
        let allow_outbound = allow_outbound.clone();
        let kv_store = kv_store.clone();
        let hooks = hooks.clone();
        async move {
            let start = Instant::now();
            metrics.record_request_start();
            let mut req: hyper::Request<hyper::body::Incoming> = req;

            // Round-14 hardening — request-id, rate-limit, body cap,
            // forwarded headers. Mirrors serve.rs::ProxyDispatch::handle.
            let method = req.method().clone();
            let uri = req.uri().clone();
            let user_agent = req
                .headers()
                .get(hyper::header::USER_AGENT)
                .and_then(|h| h.to_str().ok())
                .unwrap_or("")
                .to_string();
            let request_id = extract_or_mint_request_id(req.headers());

            if !hooks.rate_limiter.try_acquire(peer.ip()) {
                let resp = error_response_with_id(
                    429,
                    "rate limit exceeded".to_string(),
                    &request_id,
                    &[("retry-after", "1")],
                );
                let elapsed = start.elapsed();
                emit_access_log(
                    &hooks.access_log_format,
                    &method,
                    &uri,
                    429,
                    elapsed,
                    peer,
                    &user_agent,
                    &request_id,
                );
                metrics.record_request_end(
                    429,
                    elapsed.as_millis().min(u64::MAX as u128) as u64,
                );
                return Ok::<_, hyper::Error>(resp);
            }

            if let Some(cl) = req.headers().get(CONTENT_LENGTH) {
                if let Ok(s) = cl.to_str() {
                    if let Ok(n) = s.parse::<u64>() {
                        if n > hooks.max_body_bytes as u64 {
                            let resp = error_response_with_id(
                                413,
                                "payload too large".to_string(),
                                &request_id,
                                &[],
                            );
                            let elapsed = start.elapsed();
                            emit_access_log(
                                &hooks.access_log_format,
                                &method,
                                &uri,
                                413,
                                elapsed,
                                peer,
                                &user_agent,
                                &request_id,
                            );
                            metrics.record_request_end(
                                413,
                                elapsed.as_millis().min(u64::MAX as u128) as u64,
                            );
                            return Ok::<_, hyper::Error>(resp);
                        }
                    }
                }
            }

            if hooks.forwarded_headers_on {
                inject_forwarded_headers(&mut req, peer.ip(), tls_active);
            }

            let resolved = resolve_session_id(&req, &session_cookie_name);
            if resolved.mint_cookie {
                metrics.record_session_mint();
            }
            let session = sessions
                .get_or_create(&resolved.id, max_sessions, &metrics)
                .await;
            // Wrap the body just before handing off to the session so
            // routing/session-resolution above sees the concrete
            // `Incoming` type they were originally written against.
            let (parts, body) = req.into_parts();
            let limited = LimitedBody::new(body, hooks.max_body_bytes);
            let req = hyper::Request::from_parts(parts, limited);
            let resp = session
                .serve(
                    req,
                    runtime,
                    scheme,
                    &preopens,
                    &preopens_rw,
                    &env,
                    allow_outbound.clone(),
                    kv_store.clone(),
                )
                .await;
            let mut resp = match resp {
                Ok(r) => r,
                Err(e) => {
                    let elapsed = start.elapsed();
                    emit_access_log(
                        &hooks.access_log_format,
                        &method,
                        &uri,
                        500,
                        elapsed,
                        peer,
                        &user_agent,
                        &request_id,
                    );
                    metrics.record_request_end(
                        500,
                        elapsed.as_millis().min(u64::MAX as u128) as u64,
                    );
                    return Err::<_, hyper::Error>(e);
                }
            };
            // Mint-cookie handling — unchanged from pre-hardening.
            if resolved.mint_cookie && !resp.headers().contains_key(SET_COOKIE) {
                let value = mint_set_cookie_value(&session_cookie_name, &resolved.id);
                if let Ok(hv) = HeaderValue::from_str(&value) {
                    resp.headers_mut().insert(SET_COOKIE, hv);
                }
            }
            // Echo X-Request-Id back.
            resp = inject_response_request_id(resp, &request_id);
            let status = resp.status().as_u16();
            let elapsed = start.elapsed();
            emit_access_log(
                &hooks.access_log_format,
                &method,
                &uri,
                status,
                elapsed,
                peer,
                &user_agent,
                &request_id,
            );
            metrics.record_request_end(
                status,
                elapsed.as_millis().min(u64::MAX as u128) as u64,
            );
            Ok::<_, hyper::Error>(resp)
        }
    });
    // The shared h1/h2 dispatch. Handles protocol selection, timer
    // wiring, and keep-alive timeout wrapping — identical implementation
    // used by `serve.rs::serve_one`, so future protocol tweaks land in
    // exactly one place.
    if let Err(e) = serve_hyper_connection(
        io,
        protocol,
        header_read_timeout,
        keep_alive_timeout,
        peer,
        svc,
    )
    .await
    {
        warn!(%peer, error = %format!("{e:#}"), "connection failed");
    }
}

/// Build the optional [`tls::SharedServerConfig`] from
/// `--tls-cert`/`--tls-key`.
///
/// Same shape (and same rationale for owning the both-or-neither
/// invariant here rather than in clap) as `serve::build_tls_shared`.
/// The returned value drives both the per-accept acceptor build and
/// the SIGHUP-driven reload, wired from `async_main` above.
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

// ---------------------------------------------------------------------
// Session identity resolution.
// ---------------------------------------------------------------------

/// Outcome of session-id resolution for a single incoming request.
///
/// `mint_cookie` is `true` iff the id was minted by us because no
/// `Cookie: <session-cookie-name>=<id>` and no `X-Session-Id` header
/// was present on the request. In that case the caller is expected to
/// attach a `Set-Cookie: <session-cookie-name>=<id>` header to the
/// outgoing response so the client can route subsequent requests back
/// to the same warm session.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedSession {
    id: String,
    mint_cookie: bool,
}

/// Resolve the session id for `req`.
///
/// `cookie_name` is the configured session-cookie name (defaulting to
/// `wasmos-session`, override via `--session-cookie-name`). It is
/// matched byte-for-byte against the name half of each `Cookie:` pair —
/// the caller is expected to pass a stable ASCII name (clap enforces
/// non-empty, but no further validation happens here).
///
/// Precedence:
///
/// 1. `Cookie: <cookie_name>=<id>` — `mint_cookie` is `false`.
/// 2. `X-Session-Id: <id>` — `mint_cookie` is `false`. Fixed header
///    name, independent of `cookie_name`.
/// 3. Neither header present (or a header's bytes fail `to_str`): mint
///    a fresh random 16-hex-char id and set `mint_cookie` to `true` so
///    the caller can `Set-Cookie` it back to the client. Previously
///    this branch bucketed the request onto `ip:<peer>`, which meant
///    the client never learned its session id and could not reproduce
///    it after its peer address changed (NAT rebind, laptop wake,
///    etc.); this replaces that behavior.
///
/// The returned id is bounded to 64 bytes; the minted fallback id is
/// always exactly 16 hex characters.
fn resolve_session_id<B>(req: &hyper::Request<B>, cookie_name: &str) -> ResolvedSession {
    let prefix = format!("{cookie_name}=");
    if let Some(cookie) = req.headers().get(COOKIE) {
        if let Ok(v) = cookie.to_str() {
            for pair in v.split(';') {
                let pair = pair.trim();
                if let Some(id) = pair.strip_prefix(prefix.as_str()) {
                    return ResolvedSession {
                        id: truncate(id, 64),
                        mint_cookie: false,
                    };
                }
            }
        }
    }
    if let Some(sid) = req.headers().get("x-session-id") {
        if let Ok(v) = sid.to_str() {
            return ResolvedSession {
                id: truncate(v.trim(), 64),
                mint_cookie: false,
            };
        }
    }
    ResolvedSession {
        id: mint_session_id(),
        mint_cookie: true,
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max { s.to_string() } else { s[..max].to_string() }
}

/// Format the `Set-Cookie:` value the gateway emits when it mints a
/// fresh session id. Extracted so tests can assert the header shape
/// (name, path, samesite) without having to spin up an actual server.
///
/// Attributes match the pre-flag behavior: `Path=/` and `SameSite=Lax`.
/// Only the cookie name is configurable — an id containing bytes that
/// aren't valid in a header value is rejected at `HeaderValue::from_str`
/// by the caller (mint ids are 16 hex chars, so this only bites if a
/// future change starts feeding client-supplied ids into this path).
fn mint_set_cookie_value(cookie_name: &str, id: &str) -> String {
    format!("{cookie_name}={id}; Path=/; SameSite=Lax")
}

/// Mint a fresh 16-hex-char session id.
///
/// Seeded from `SystemTime::now().duration_since(UNIX_EPOCH).subsec_nanos()`
/// XOR'd with a per-process `AtomicU64` counter so consecutive calls
/// within the same nanosecond still diverge. Run through a splitmix64
/// avalanche mix so nearby seeds don't produce visually-similar ids.
///
/// The counter alone guarantees per-process uniqueness for the lifetime
/// of a running gateway (2^64 mints), which is what session identity
/// needs; the nanosecond salt just adds a bit of unpredictability so
/// ids aren't a trivial monotonic sequence a client could enumerate.
fn mint_session_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let subsec_nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    // splitmix64 finalizer over (nanos XOR (count * odd constant)).
    let mut x = subsec_nanos ^ count.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    format!("{:016x}", x)
}

// ---------------------------------------------------------------------
// SessionRegistry — Mutex<HashMap<id, Arc<Session>>>.
// ---------------------------------------------------------------------

#[derive(Default)]
struct SessionRegistry {
    map: StdMutex<HashMap<String, Arc<Session>>>,
}

impl SessionRegistry {
    async fn get_or_create(
        &self,
        id: &str,
        max_sessions: usize,
        metrics: &Arc<Metrics>,
    ) -> Arc<Session> {
        {
            let map = self.map.lock().unwrap();
            if let Some(s) = map.get(id) {
                return s.clone();
            }
        }
        // Build outside the lock; recheck on insert.
        let session = Arc::new(Session::new(id.to_string()));
        let mut map = self.map.lock().unwrap();
        if let Some(existing) = map.get(id) {
            return existing.clone();
        }
        while map.len() >= max_sessions {
            evict_lru(&mut map, metrics);
        }
        map.insert(id.to_string(), session.clone());
        let live = map.len() as u64;
        info!(session = %id, sessions_live = live, "session created");
        // Metrics: record the creation, then refresh the live-gauge to
        // the post-insert size. Order matters — the gauge should never
        // undercount live sessions relative to the counter.
        metrics.record_session_created();
        metrics.set_sessions_live(live);
        session
    }

    fn evict_idle(&self, idle: Duration, metrics: &Arc<Metrics>) -> Vec<String> {
        let cutoff_ms = now_ms().saturating_sub(idle.as_millis() as u64);
        let mut map = self.map.lock().unwrap();
        let mut victims = Vec::new();
        map.retain(|id, s| {
            let last = s.last_used_ms.load(Ordering::Relaxed);
            if last < cutoff_ms {
                victims.push(id.clone());
                false
            } else {
                true
            }
        });
        // One counter bump per victim, then a single gauge refresh —
        // do both while still holding the map lock so an observer that
        // scrapes mid-eviction sees a consistent (live, evicted_total)
        // pair rather than an intermediate state.
        for _ in &victims {
            metrics.record_session_evicted("idle");
        }
        metrics.set_sessions_live(map.len() as u64);
        victims
    }
}

fn evict_lru(map: &mut HashMap<String, Arc<Session>>, metrics: &Arc<Metrics>) {
    if let Some(victim) = map
        .iter()
        .min_by_key(|(_, s)| s.last_used_ms.load(Ordering::Relaxed))
        .map(|(k, _)| k.clone())
    {
        map.remove(&victim);
        info!(session = %victim, "session evicted (LRU)");
        // The gauge is refreshed by the caller (`get_or_create`) after
        // the subsequent `insert` runs; bumping it here would be
        // premature (map is about to grow again).
        metrics.record_session_evicted("lru");
    }
}

// ---------------------------------------------------------------------
// Session — a warm wasmtime::Store, serialized on a tokio Mutex.
// ---------------------------------------------------------------------

struct Session {
    id: String,
    inner: AsyncMutex<Option<SessionInner>>,
    last_used_ms: AtomicU64,
}

struct SessionInner {
    store: Store<Ctx>,
    bindings: Proxy,
}

impl Session {
    fn new(id: String) -> Self {
        Self {
            id,
            inner: AsyncMutex::new(None),
            last_used_ms: AtomicU64::new(now_ms()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn serve(
        &self,
        req: hyper::Request<LimitedBody>,
        runtime: Arc<ProxyRuntime>,
        scheme: Scheme,
        preopens: &[(PathBuf, String)],
        preopens_rw: &[(PathBuf, String)],
        env: &[(String, String)],
        allow_outbound: Arc<AllowOutboundList>,
        kv_store: KvStore,
    ) -> Result<
        hyper::Response<wasmtime_wasi_http::p2::body::HyperOutgoingBody>,
        hyper::Error,
    > {
        let mut guard = self.inner.lock().await;
        // Lazy instantiation on first request. The preopens, env, and
        // allow-outbound policy are frozen at session-construction
        // time (they can't change once the warm Store exists), so
        // re-passing them per request is fine — only the first request
        // through a given session actually consumes them. Same is true
        // of `kv_store`: the inner Arc-shared HashMap is what carries
        // mutations across requests; re-cloning the outer `KvStore`
        // handle on each call is a cheap Arc-clone and only actually
        // used on the very first call.
        if guard.is_none() {
            let ctx = match Ctx::new_with_caps_rw(
                preopens,
                preopens_rw,
                env,
                allow_outbound,
                kv_store,
            ) {
                Ok(c) => c,
                Err(e) => {
                    return Ok(error_response(
                        500,
                        format!("build wasi ctx for session {}: {e:#}", self.id),
                    ));
                }
            };
            let mut store = Store::new(&runtime.engine, ctx);
            let bindings =
                match Proxy::instantiate_async(&mut store, &runtime.component, &runtime.linker).await {
                    Ok(b) => b,
                    Err(e) => {
                        return Ok(error_response(
                            500,
                            format!("instantiate session {}: {e:#}", self.id),
                        ));
                    }
                };
            *guard = Some(SessionInner { store, bindings });
        }
        let inner = guard.as_mut().unwrap();

        let wasi_req = match inner
            .store
            .data_mut()
            .http()
            .new_incoming_request(scheme, req)
        {
            Ok(r) => r,
            Err(e) => return Ok(error_response(500, format!("new_incoming_request: {e:#}"))),
        };

        let (tx, rx) = tokio::sync::oneshot::channel();
        let out = match inner.store.data_mut().http().new_response_outparam(tx) {
            Ok(o) => o,
            Err(e) => return Ok(error_response(500, format!("new_response_outparam: {e:#}"))),
        };

        // Run the guest and the outparam receiver concurrently on the same
        // task — no `spawn`, so `store` never leaves the mutex.
        let call_fut = inner
            .bindings
            .wasi_http_incoming_handler()
            .call_handle(&mut inner.store, wasi_req, out);

        let (call_result, recv_result) = tokio::join!(call_fut, rx);
        self.last_used_ms.store(now_ms(), Ordering::Relaxed);

        match recv_result {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(code)) => Ok(error_response(502, format!("guest error-code: {code:?}"))),
            Err(_) => Ok(match call_result {
                Ok(()) => error_response(502, "guest returned without setting response".into()),
                Err(e) => error_response(500, format!("guest trap: {e:#}")),
            }),
        }
    }
}

fn error_response(
    status: u16,
    msg: String,
) -> hyper::Response<wasmtime_wasi_http::p2::body::HyperOutgoingBody> {
    use http_body_util::{BodyExt, Full};
    let body = Full::new(hyper::body::Bytes::from(msg))
        .map_err(|never| match never {})
        .boxed_unsync();
    hyper::Response::builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8")
        .body(body)
        .expect("valid response")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Emit one access-log entry per the configured format. Text mode
/// mirrors `serve.rs`'s tracing::info! line; json mode emits a single
/// JSON object per line to stdout; off suppresses.
#[allow(clippy::too_many_arguments)]
fn emit_access_log(
    format: &AccessLogFormat,
    method: &hyper::Method,
    uri: &hyper::Uri,
    status: u16,
    elapsed: Duration,
    peer: SocketAddr,
    user_agent: &str,
    request_id: &str,
) {
    let duration_ms = elapsed.as_millis().min(u64::MAX as u128) as u64;
    let remote_ip = peer.ip().to_string();
    match format {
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

// ---------------------------------------------------------------------
// Tests — pathological inputs to `resolve_session_id`.
//
// The function faces attacker-controlled cookie / header bytes off the
// wire; these cases pin the observed behavior so a well-meaning cleanup
// can't silently regress into a panic or unbounded allocation.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::header::HeaderName;

    /// The default session-cookie name — matches the clap default so
    /// pre-existing tests exercise the same behavior as before the
    /// `--session-cookie-name` flag existed. Custom-name tests pass a
    /// literal instead of using this const.
    const DEFAULT_NAME: &str = "wasmos-session";

    /// Build a `Request<()>` from a slice of `(name, value_bytes)` header
    /// tuples. Header names go through `HeaderName::from_bytes`, which
    /// normalizes case; header values go through `HeaderValue::from_bytes`
    /// (which accepts obs-text, i.e. 0x80..=0xFF). Any construction failure
    /// panics — tests never want a silently-dropped header.
    fn req(headers: &[(&str, &[u8])]) -> hyper::Request<()> {
        let mut r = hyper::Request::new(());
        let map = r.headers_mut();
        for (name, value) in headers {
            let n = HeaderName::from_bytes(name.as_bytes())
                .unwrap_or_else(|e| panic!("invalid header name {name:?}: {e}"));
            let v = HeaderValue::from_bytes(value).unwrap_or_else(|e| {
                panic!("invalid header value bytes {value:?}: {e}")
            });
            map.append(n, v);
        }
        r
    }

    /// Every result must fit in the 64-byte budget the code advertises.
    /// This is the universal invariant asserted on every case.
    #[track_caller]
    fn assert_bounded(s: &str) {
        assert!(
            s.len() <= 64,
            "resolve_session_id returned {} bytes (>64): {:?}",
            s.len(),
            s
        );
    }

    /// A minted id must be exactly 16 lowercase hex chars, `mint_cookie`
    /// must be `true`, and the id must fit the 64-byte budget.
    #[track_caller]
    fn assert_minted(r: &ResolvedSession) {
        assert!(r.mint_cookie, "expected mint_cookie=true, got {:?}", r);
        assert_eq!(
            r.id.len(),
            16,
            "minted id must be 16 hex chars, got {:?}",
            r.id
        );
        assert!(
            r.id.chars().all(|c| c.is_ascii_hexdigit()),
            "minted id must be lowercase hex, got {:?}",
            r.id
        );
        assert_bounded(&r.id);
    }

    /// An id supplied by the client (cookie or `X-Session-Id`) must match
    /// exactly, `mint_cookie` must be `false`, and the id must fit the
    /// 64-byte budget.
    #[track_caller]
    fn assert_supplied(r: &ResolvedSession, expected: &str) {
        assert!(!r.mint_cookie, "expected mint_cookie=false, got {:?}", r);
        assert_eq!(r.id, expected);
        assert_bounded(&r.id);
    }

    // ---- fallback path -------------------------------------------------

    #[test]
    fn no_headers_at_all_falls_back_to_ip() {
        let r = resolve_session_id(&req(&[]), DEFAULT_NAME);
        assert_minted(&r);
    }

    #[test]
    fn empty_cookie_value_falls_back() {
        let r = resolve_session_id(&req(&[("cookie", b"")]), DEFAULT_NAME);
        assert_minted(&r);
    }

    #[test]
    fn cookie_only_equals_falls_back() {
        // "=" has no `wasmos-session=` prefix — nothing matches.
        let r = resolve_session_id(&req(&[("cookie", b"=")]), DEFAULT_NAME);
        assert_minted(&r);
    }

    #[test]
    fn cookie_no_name_falls_back() {
        // `=alice` — value without a name; still no `wasmos-session=` prefix.
        let r = resolve_session_id(&req(&[("cookie", b"=alice")]), DEFAULT_NAME);
        assert_minted(&r);
    }

    #[test]
    fn cookie_only_whitespace_falls_back() {
        let r = resolve_session_id(&req(&[("cookie", b"   ")]), DEFAULT_NAME);
        assert_minted(&r);
    }

    #[test]
    fn cookie_only_semicolons_falls_back() {
        let r = resolve_session_id(&req(&[("cookie", b";;;")]), DEFAULT_NAME);
        assert_minted(&r);
    }

    #[test]
    fn similar_but_different_cookie_name_falls_back() {
        // `wasmos-sessions=` (plural) does not match `wasmos-session=`.
        let r = resolve_session_id(&req(&[("cookie", b"wasmos-sessions=abc")]), DEFAULT_NAME);
        assert_minted(&r);
    }

    // ---- happy paths through the cookie parser -------------------------

    #[test]
    fn cookie_wasmos_session_empty_value_returns_empty_string() {
        // strip_prefix succeeds with "" — this is the documented behavior;
        // an attacker sending an empty session id still gets bucketed onto
        // the "" session (bounded, non-panicking). `mint_cookie` stays
        // `false` because a cookie WAS present — we honor whatever the
        // client sent, even if it's junk.
        let r = resolve_session_id(&req(&[("cookie", b"wasmos-session=")]), DEFAULT_NAME);
        assert_supplied(&r, "");
    }

    #[test]
    fn multiple_cookies_wasmos_session_extracted() {
        let r = resolve_session_id(&req(&[(
            "cookie",
            b"foo=bar; wasmos-session=alice; baz=qux",
        )]), DEFAULT_NAME);
        assert_supplied(&r, "alice");
    }

    #[test]
    fn wasmos_session_not_at_front() {
        let r = resolve_session_id(&req(&[(
            "cookie",
            b"other=x; wasmos-session=bob; more=y",
        )]), DEFAULT_NAME);
        assert_supplied(&r, "bob");
    }

    #[test]
    fn wasmos_session_at_end_of_cookie_header() {
        let r = resolve_session_id(&req(&[(
            "cookie",
            b"a=1; b=2; c=3; wasmos-session=carol",
        )]), DEFAULT_NAME);
        assert_supplied(&r, "carol");
    }

    #[test]
    fn cookie_pair_leading_whitespace_trimmed() {
        // `split(';').trim()` should drop the extra spaces around the pair.
        let r = resolve_session_id(&req(&[(
            "cookie",
            b"foo=1;   wasmos-session=kate  ",
        )]), DEFAULT_NAME);
        assert_supplied(&r, "kate");
    }

    #[test]
    fn value_with_embedded_semicolon_terminates_at_semi() {
        // Anything after the `;` is a separate cookie pair.
        let r = resolve_session_id(&req(&[(
            "cookie",
            b"wasmos-session=alice;garbage=here",
        )]), DEFAULT_NAME);
        assert_supplied(&r, "alice");
    }

    // ---- truncation ----------------------------------------------------

    #[test]
    fn value_exactly_64_kept_whole() {
        let s = "y".repeat(64);
        let cookie = format!("wasmos-session={s}");
        let r = resolve_session_id(&req(&[("cookie", cookie.as_bytes())]), DEFAULT_NAME);
        assert!(!r.mint_cookie);
        assert_eq!(r.id, s);
        assert_eq!(r.id.len(), 64);
        assert_bounded(&r.id);
    }

    #[test]
    fn value_longer_than_64_truncates_to_64() {
        let long = "x".repeat(200);
        let cookie = format!("wasmos-session={long}");
        let r = resolve_session_id(&req(&[("cookie", cookie.as_bytes())]), DEFAULT_NAME);
        assert!(!r.mint_cookie);
        assert_eq!(r.id.len(), 64);
        assert!(r.id.chars().all(|c| c == 'x'));
        assert_bounded(&r.id);
    }

    #[test]
    fn x_session_id_longer_than_64_truncates_to_64() {
        let long = "z".repeat(500);
        let r = resolve_session_id(&req(&[("x-session-id", long.as_bytes())]), DEFAULT_NAME);
        assert!(!r.mint_cookie);
        assert_eq!(r.id.len(), 64);
        assert!(r.id.chars().all(|c| c == 'z'));
        assert_bounded(&r.id);
    }

    // ---- non-ASCII / to_str failure path -------------------------------

    #[test]
    fn non_ascii_bytes_in_cookie_fall_back_without_panic() {
        // obs-text (0x80..=0xFF) is accepted at HeaderValue construction
        // but rejected by `to_str()`, so the parser must fall through to
        // the mint branch — and must NOT panic on the way.
        let r = resolve_session_id(&req(&[(
            "cookie",
            b"wasmos-session=\xc3\xa9alice",
        )]), DEFAULT_NAME);
        assert_minted(&r);
    }

    #[test]
    fn non_ascii_bytes_in_x_session_id_fall_back_without_panic() {
        let r = resolve_session_id(&req(&[("x-session-id", b"\xff\xfe\xfd")]), DEFAULT_NAME);
        assert_minted(&r);
    }

    // ---- X-Session-Id fallback -----------------------------------------

    #[test]
    fn x_session_id_used_when_cookie_absent() {
        let r = resolve_session_id(&req(&[("x-session-id", b"dave")]), DEFAULT_NAME);
        assert_supplied(&r, "dave");
    }

    #[test]
    fn x_session_id_surrounding_whitespace_trimmed() {
        let r = resolve_session_id(&req(&[("x-session-id", b"  eve  ")]), DEFAULT_NAME);
        assert_supplied(&r, "eve");
    }

    #[test]
    fn x_session_id_tabs_trimmed() {
        // Tab (0x09) is the only sub-space char permitted in a HeaderValue;
        // `str::trim` treats it as whitespace.
        let r = resolve_session_id(&req(&[("x-session-id", b"\tfrank\t")]), DEFAULT_NAME);
        assert_supplied(&r, "frank");
    }

    #[test]
    fn x_session_id_all_whitespace_yields_empty_after_trim() {
        let r = resolve_session_id(&req(&[("x-session-id", b"   \t  ")]), DEFAULT_NAME);
        assert_supplied(&r, "");
    }

    #[test]
    fn cookie_wins_over_x_session_id() {
        let r = resolve_session_id(&req(&[
            ("cookie", b"wasmos-session=frank"),
            ("x-session-id", b"grace"),
        ]), DEFAULT_NAME);
        assert_supplied(&r, "frank");
    }

    // ---- header name case-insensitivity (hyper normalizes to lowercase)-

    #[test]
    fn cookie_header_name_all_uppercase_matches() {
        let r = resolve_session_id(&req(&[("COOKIE", b"wasmos-session=henry")]), DEFAULT_NAME);
        assert_supplied(&r, "henry");
    }

    #[test]
    fn cookie_header_name_mixed_case_matches() {
        let r = resolve_session_id(&req(&[("cOOkIe", b"wasmos-session=ivy")]), DEFAULT_NAME);
        assert_supplied(&r, "ivy");
    }

    #[test]
    fn x_session_id_header_name_case_insensitive() {
        let r = resolve_session_id(&req(&[("X-Session-Id", b"jane")]), DEFAULT_NAME);
        assert_supplied(&r, "jane");
    }

    // ---- fallback still produces a bounded, non-panicking id
    // ---- regardless of what the (now-unused) peer would have been.
    // ---- The three cases below used to encode `ip:<peer>` — kept as
    // ---- pathological no-header requests to pin that no header shape
    // ---- makes the mint branch panic or overflow the 64-byte budget.

    #[test]
    fn ipv4_unspecified_peer_still_returns_prefixed_fallback() {
        let r = resolve_session_id(&req(&[]), DEFAULT_NAME);
        assert_minted(&r);
    }

    #[test]
    fn ipv6_loopback_peer_produces_valid_fallback() {
        let r = resolve_session_id(&req(&[]), DEFAULT_NAME);
        assert_minted(&r);
    }

    #[test]
    fn ipv6_full_length_peer_still_within_64_bytes() {
        // Held over from a world where the fallback encoded the peer
        // address; today it just re-checks that the mint branch stays
        // inside the 64-byte cap (the minted id is 16 bytes flat).
        let r = resolve_session_id(&req(&[]), DEFAULT_NAME);
        assert_minted(&r);
    }

    // ---- mint_cookie semantics -----------------------------------------

    #[test]
    fn minted_ids_are_unique_across_two_calls() {
        // The per-process counter guarantees consecutive mints diverge
        // even at the same wall-clock nanosecond. Without this, two
        // different clients arriving in the same millisecond would share
        // a session id — a security AND correctness bug.
        let a = resolve_session_id(&req(&[]), DEFAULT_NAME);
        let b = resolve_session_id(&req(&[]), DEFAULT_NAME);
        assert_minted(&a);
        assert_minted(&b);
        assert_ne!(
            a.id, b.id,
            "consecutive mints must produce different ids: a={:?} b={:?}",
            a.id, b.id
        );
    }

    #[test]
    fn mint_cookie_false_when_client_supplies_id_via_cookie() {
        // If the client already knows its session id, we must NEVER
        // clobber it with a fresh Set-Cookie — that would evict the
        // client from its warm store on every request.
        let r = resolve_session_id(&req(&[(
            "cookie",
            b"wasmos-session=already-known",
        )]), DEFAULT_NAME);
        assert!(!r.mint_cookie);
        assert_eq!(r.id, "already-known");
    }

    #[test]
    fn mint_cookie_false_when_client_supplies_id_via_x_session_id() {
        // Same guarantee for the `X-Session-Id` fallback: if the header
        // is present the caller must not overwrite it with a mint.
        let r = resolve_session_id(&req(&[("x-session-id", b"already-known")]), DEFAULT_NAME);
        assert!(!r.mint_cookie);
        assert_eq!(r.id, "already-known");
    }

    // ---- custom --session-cookie-name ---------------------------------

    #[test]
    fn custom_cookie_name_extracted_from_cookie_header() {
        // With `--session-cookie-name my-sess`, the gateway must key off
        // `my-sess=` rather than `wasmos-session=`. This pins the read
        // path: a matching custom name is honored as a supplied id (no
        // mint), while the previously-hardcoded `wasmos-session=` prefix
        // in the same header is ignored under the custom name.
        let r = resolve_session_id(
            &req(&[(
                "cookie",
                b"wasmos-session=ignored; my-sess=alice; other=x",
            )]),
            "my-sess",
        );
        assert_supplied(&r, "alice");
    }

    #[test]
    fn mint_set_cookie_value_uses_custom_cookie_name() {
        // Set-Cookie mint path. The response header value must start
        // with `<custom-name>=<id>` (not `wasmos-session=…`) and carry
        // the same `Path=/; SameSite=Lax` attributes as before the flag
        // existed, so behavior stays a strict superset.
        let v = mint_set_cookie_value("my-sess", "abc123");
        assert_eq!(v, "my-sess=abc123; Path=/; SameSite=Lax");

        // And the default name still works — pin it explicitly so a
        // future refactor of `mint_set_cookie_value` can't silently
        // change the on-the-wire cookie name for existing deployments.
        let default_v = mint_set_cookie_value(DEFAULT_NAME, "abc123");
        assert_eq!(default_v, "wasmos-session=abc123; Path=/; SameSite=Lax");
    }

    // ---- --preopen wiring ---------------------------------------------
    //
    // The parser is shared with `serve` (see `serve.rs :: preopen_tests`),
    // but the gateway also owns the flag on its own `Args` struct. These
    // tests pin that a valid spec parses under gateway's flag path and
    // that a bad spec produces the expected error message shape.

    #[test]
    fn gateway_preopen_valid_spec_parses() {
        let d = tempfile::tempdir().unwrap();
        let spec = format!("{}:/www", d.path().display());
        // Exercise the exact parse call `pub fn run` makes, but without
        // spinning a tokio runtime or binding a listener.
        let out = crate::serve::parse_preopens(&[spec]).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, d.path().to_path_buf());
        assert_eq!(out[0].1, "/www");
    }

    #[test]
    fn gateway_preopen_malformed_rejected() {
        let e = crate::serve::parse_preopens(&["no-colon-here".into()]).unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("HOST_PATH:GUEST_PATH"), "got: {msg}");
    }
}
