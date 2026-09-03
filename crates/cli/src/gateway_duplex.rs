//! `wasmos http gateway-duplex` — per-connection sticky dispatch to a
//! `wasmos:http-duplex/server` component with a warm `wasmtime::Store`
//! per session.
//!
//! Companion to `crate::gateway` (which dispatches per-request against a
//! `wasi:http/proxy` component). Here the guest owns the HTTP protocol
//! engine (case-2b), so we cannot inspect individual HTTP requests
//! without re-parsing bytes above the guest — the round-6 investigation
//! explicitly rejected that path.
//!
//! Instead we resolve session identity **once per TCP connection**, using
//! the peer IP (option (c) in the round-6 investigation). Same peer IP
//! within the idle window → same warm `Store` → per-instance state
//! (`static AtomicU64` in the guest, in-memory buffers, etc.) survives
//! across connections. Different peer IPs get isolated Stores.
//!
//! **Concurrency**: concurrent connections from the same peer IP
//! serialize on a `tokio::sync::Mutex` around the Session — each
//! `serve(input, output)` call holds the guest for the whole TCP
//! connection because hyper inside the guest owns keep-alive. For real
//! multi-user deployments front this with a LB that spreads clients by
//! source IP (or a properly-designed multi-instance session pool, which
//! is later work).
//!
//! Sessions evict on `--session-idle-timeout-secs` (30-second background
//! tick) and LRU-evict on `--max-sessions`.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Args as ClapArgs;
use tokio::net::TcpListener;
use tokio::sync::Mutex as AsyncMutex;
use tracing::{debug, error, info, warn};
use wasmtime::Store;
use wasmtime_wasi::p2::pipe::{AsyncReadStream, AsyncWriteStream};
use wasmtime_wasi::p2::{DynInputStream, DynOutputStream};

use crate::kv::KvStore;
use crate::serve::{
    AllowOutboundList, Ctx, format_allow_outbound_for_log, format_env_keys_for_log,
    format_preopens_for_log, parse_allow_outbound, parse_env, parse_preopens,
};
use crate::serve_duplex::{DuplexRuntime, Server};

/// Same write budget as `serve_duplex` so guest backpressure is
/// identical across the fresh-store and warm-store lanes.
const WRITE_BUDGET: usize = 64 * 1024;

#[derive(ClapArgs, Debug, Clone)]
pub struct Args {
    /// Path to a `wasmos:http-duplex/server` component.
    pub component: PathBuf,

    /// Address:port to listen on.
    #[arg(long, default_value = "127.0.0.1:8080")]
    pub listen: SocketAddr,

    /// Evict a session after this many seconds of no activity.
    #[arg(long, default_value_t = 300)]
    pub session_idle_timeout_secs: u64,

    /// Maximum warm sessions. Beyond this, LRU eviction runs on create.
    #[arg(long, default_value_t = 256)]
    pub max_sessions: usize,

    /// Maximum concurrent connections held open at once.
    #[arg(long, default_value_t = 1000)]
    pub max_connections: u32,

    /// Grant every session a read-only capability to a host directory,
    /// mapped into the guest's filesystem namespace. Format is
    /// `HOST_PATH:GUEST_PATH`, e.g. `./www:/www`. Repeatable.
    ///
    /// Shares the parser + validation with `wasmos http serve --preopen`.
    /// The preopen set is frozen at first-connection time for each
    /// session — same warm-store semantics as `gateway`: once the
    /// `wasmtime::Store` exists, the preopens can't change (they were
    /// baked into the wasi:filesystem view at construction).
    #[arg(long = "preopen", value_name = "HOST:GUEST", action = clap::ArgAction::Append)]
    pub preopens: Vec<String>,

    /// Set an environment variable in every session's guest instance.
    /// See `wasmos http serve --env` for syntax + validation. Values
    /// are elided from the startup log.
    #[arg(long = "env", value_name = "KEY=VALUE", action = clap::ArgAction::Append)]
    pub env: Vec<String>,

    /// Restrict guest outbound HTTP to a set of authorities. See
    /// `wasmos http serve --allow-outbound` for the full syntax +
    /// omitted-=-unrestricted semantics. When omitted a WARN is emitted
    /// at startup and outbound is unrestricted (dev-friendly default).
    #[arg(
        long = "allow-outbound",
        value_name = "HOST[:PORT]",
        action = clap::ArgAction::Append
    )]
    pub allow_outbound: Vec<String>,
}

pub fn run(args: Args) -> Result<()> {
    // Fast-fail on malformed capability flags before we bind or compile
    // the component — same rationale as `crate::gateway::run`. Shared
    // parsers with `serve` so the two subcommands accept exactly the
    // same syntax.
    let preopens = Arc::new(parse_preopens(&args.preopens)?);
    let env = Arc::new(parse_env(&args.env)?);
    let allow_outbound = Arc::new(parse_allow_outbound(&args.allow_outbound)?);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("building tokio runtime")?;
    rt.block_on(async_main(args, preopens, env, allow_outbound))
}

async fn async_main(
    args: Args,
    preopens: Arc<Vec<(PathBuf, String)>>,
    env: Arc<Vec<(String, String)>>,
    allow_outbound: Arc<AllowOutboundList>,
) -> Result<()> {
    let runtime = Arc::new(DuplexRuntime::load(&args.component)?);
    let sessions = Arc::new(SessionRegistry::default());

    let listener = TcpListener::bind(args.listen)
        .await
        .map_err(|e| anyhow::anyhow!("binding {}: {}", args.listen, e))?;
    let local = listener.local_addr().unwrap_or(args.listen);
    // Same log shape as `gateway::async_main` so operators can diff the
    // two subcommands' startup lines. Values are elided from `env_keys`;
    // `allow_outbound = unrestricted` matches the WARN string.
    let preopen_display = format_preopens_for_log(&preopens);
    let env_keys_display = format_env_keys_for_log(&env);
    let allow_outbound_display = format_allow_outbound_for_log(&allow_outbound);
    if allow_outbound.as_ref().is_none() {
        warn!("outbound HTTP unrestricted — set --allow-outbound to lock down");
    }
    info!(
        %local,
        component = %args.component.display(),
        session_idle_timeout_secs = args.session_idle_timeout_secs,
        max_sessions = args.max_sessions,
        preopens = %preopen_display,
        env_keys = %env_keys_display,
        allow_outbound = %allow_outbound_display,
        "wasmos http gateway-duplex listening"
    );

    // Background evictor — 30s tick, mirrors the proxy-world gateway.
    {
        let sessions = sessions.clone();
        let idle = Duration::from_secs(args.session_idle_timeout_secs);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(30));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let evicted = sessions.evict_idle(idle);
                if !evicted.is_empty() {
                    info!(count = evicted.len(), ids = ?evicted, "evicted idle sessions");
                }
            }
        });
    }

    let sem = Arc::new(tokio::sync::Semaphore::new(args.max_connections as usize));
    let max_sessions = args.max_sessions;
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
                let permit = sem.clone().acquire_owned().await
                    .expect("semaphore never closes");
                let runtime = runtime.clone();
                let sessions = sessions.clone();
                let preopens = preopens.clone();
                let env = env.clone();
                let allow_outbound = allow_outbound.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let session_id = format!("ip:{}", peer.ip());
                    debug!(%peer, session = %session_id, "resolved session (peer-IP)");
                    let session = sessions
                        .get_or_create(&session_id, max_sessions)
                        .await;
                    if let Err(e) = session
                        .serve(socket, runtime, peer, &preopens, &env, allow_outbound)
                        .await
                    {
                        warn!(%peer, session = %session_id, error = %format!("{e:#}"), "connection failed");
                    }
                });
            }
        }
    }
}

// ---------------------------------------------------------------------
// SessionRegistry — Mutex<HashMap<id, Arc<Session>>>, same shape as gateway.
// ---------------------------------------------------------------------

#[derive(Default)]
struct SessionRegistry {
    map: StdMutex<HashMap<String, Arc<Session>>>,
}

impl SessionRegistry {
    async fn get_or_create(&self, id: &str, max_sessions: usize) -> Arc<Session> {
        {
            let map = self.map.lock().unwrap();
            if let Some(s) = map.get(id) {
                return s.clone();
            }
        }
        let session = Arc::new(Session::new(id.to_string()));
        let mut map = self.map.lock().unwrap();
        if let Some(existing) = map.get(id) {
            return existing.clone();
        }
        while map.len() >= max_sessions {
            evict_lru(&mut map);
        }
        map.insert(id.to_string(), session.clone());
        info!(session = %id, sessions_live = map.len(), "session created");
        session
    }

    fn evict_idle(&self, idle: Duration) -> Vec<String> {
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
        victims
    }
}

fn evict_lru(map: &mut HashMap<String, Arc<Session>>) {
    if let Some(victim) = map
        .iter()
        .min_by_key(|(_, s)| s.last_used_ms.load(Ordering::Relaxed))
        .map(|(k, _)| k.clone())
    {
        map.remove(&victim);
        info!(session = %victim, "session evicted (LRU)");
    }
}

// ---------------------------------------------------------------------
// Session — a warm Store + Server bindings behind a tokio Mutex.
//
// Because the guest owns the HTTP protocol and thus the connection
// lifetime (hyper::keep_alive), `serve(input, output)` runs for the
// full duration of a TCP connection. Same-session concurrent
// connections queue behind the mutex — accepted trade for the
// warm-store guarantee at connection granularity. See the module
// docs for the deployment shape that avoids the queueing cost.
// ---------------------------------------------------------------------

struct Session {
    id: String,
    inner: AsyncMutex<Option<SessionInner>>,
    last_used_ms: AtomicU64,
}

struct SessionInner {
    store: Store<Ctx>,
    bindings: Server,
}

impl Session {
    fn new(id: String) -> Self {
        Self {
            id,
            inner: AsyncMutex::new(None),
            last_used_ms: AtomicU64::new(now_ms()),
        }
    }

    async fn serve(
        &self,
        socket: tokio::net::TcpStream,
        runtime: Arc<DuplexRuntime>,
        peer: SocketAddr,
        preopens: &[(PathBuf, String)],
        env: &[(String, String)],
        allow_outbound: Arc<AllowOutboundList>,
    ) -> Result<()> {
        let mut guard = self.inner.lock().await;

        // Lazy instantiation on first connection. Round-13 duplex
        // parity: the capability grants (preopens, env, allow-outbound)
        // are frozen into the warm Store at construction time — every
        // subsequent connection on this session reuses that Ctx. Same
        // pattern as `crate::gateway::Session::serve`. `--kv-bucket` is
        // deliberately not plumbed through this round (case-2b guests
        // don't currently import wasi:keyvalue), so a fresh empty
        // `KvStore` is passed — `store.open(...)` from a future duplex
        // component would return `no-such-store`.
        if guard.is_none() {
            let ctx = Ctx::new_with_caps(preopens, env, allow_outbound, KvStore::new())
                .map_err(|e| {
                    anyhow::anyhow!("build wasi ctx for session {}: {e:#}", self.id)
                })?;
            let mut store = Store::new(&runtime.engine, ctx);
            let bindings = Server::instantiate_async(&mut store, &runtime.component, &runtime.linker)
                .await
                .map_err(|e| anyhow::anyhow!("instantiating session {}: {e:#}", self.id))?;
            *guard = Some(SessionInner { store, bindings });
        }
        let inner = guard.as_mut().unwrap();

        // Wrap the socket halves as wasi:io streams on THIS session's
        // store. Each connection gets a fresh (input, output) resource
        // pair — the streams live only for this call.
        let (read_half, write_half) = tokio::io::split(socket);
        let async_read: DynInputStream = Box::new(AsyncReadStream::new(read_half));
        let async_write: DynOutputStream =
            Box::new(AsyncWriteStream::new(WRITE_BUDGET, write_half));

        let input = {
            use wasmtime_wasi::WasiView;
            let view = inner.store.data_mut().ctx();
            view.table
                .push(async_read)
                .map_err(|e| anyhow::anyhow!("pushing input stream: {e}"))?
        };
        let output = {
            use wasmtime_wasi::WasiView;
            let view = inner.store.data_mut().ctx();
            view.table
                .push(async_write)
                .map_err(|e| anyhow::anyhow!("pushing output stream: {e}"))?
        };

        let result = inner
            .bindings
            .call_serve(&mut inner.store, input, output)
            .await;

        self.last_used_ms.store(now_ms(), Ordering::Relaxed);

        match result {
            Ok(Ok(())) => Ok(()),
            Ok(Err(msg)) => {
                warn!(%peer, session = %self.id, guest_error = %msg, "guest returned Err");
                Ok(())
            }
            Err(e) => Err(anyhow::anyhow!("guest trap: {e:#}")),
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------
// Tests — round-13 capability-flag parity with case-1 `gateway`.
//
// Shape mirrors `serve_duplex::tests`: the parsers themselves are
// covered by the `serve` unit tests; what we pin here is that the
// duplex Args-shape flows through those parsers and into
// `Ctx::new_with_caps` without a shape mismatch. Live-guest exercise
// waits for a case-2b component that actually imports these caps.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Constructs the same shape `pub fn run` builds after clap parse:
    /// walks a preopen spec through the shared parser, threads it plus
    /// an `--env` pair plus an allow-list authority into
    /// `Ctx::new_with_caps`, and asserts we come out with a live Ctx.
    /// The duplex gateway freezes these grants at first-connection time
    /// (see `Session::serve`), so a green build+parse here is what the
    /// integration path relies on.
    #[test]
    fn args_flow_into_new_with_caps_ok() {
        let d = tempfile::tempdir().unwrap();
        let args = Args {
            component: PathBuf::from("unused.wasm"),
            listen: "127.0.0.1:0".parse().unwrap(),
            session_idle_timeout_secs: 300,
            max_sessions: 8,
            max_connections: 1,
            preopens: vec![format!("{}:/www", d.path().display())],
            env: vec!["FOO=bar".into()],
            allow_outbound: vec!["example.com:443".into()],
        };
        let preopens = parse_preopens(&args.preopens).unwrap();
        let env = parse_env(&args.env).unwrap();
        let allow_outbound = Arc::new(parse_allow_outbound(&args.allow_outbound).unwrap());
        let ctx = Ctx::new_with_caps(&preopens, &env, allow_outbound, KvStore::new());
        assert!(
            ctx.is_ok(),
            "Ctx::new_with_caps should succeed for well-formed duplex Args, got {:?}",
            ctx.err()
        );
    }
}
