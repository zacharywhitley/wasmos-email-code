//! `wasmos http serve-duplex` — host a `wasmos:http-duplex/server`
//! component behind TCP.
//!
//! Companion to [`crate::serve`], which hosts a `wasi:http/proxy`
//! component (the CLI owns TCP + the WASI HTTP host implementation;
//! the guest owns the axum/wstd Router). This subcommand instead
//! hosts a component that speaks the bespoke `wasmos:http-duplex`
//! world: the CLI still owns TCP, but hands each accepted socket to
//! the guest as a pair of `wasi:io/streams` handles and lets the
//! *component* run the HTTP/1 protocol engine over that duplex.
//!
//! Concretely, per accepted TCP connection:
//!   1. `tokio::io::split` the socket into read + write halves,
//!   2. wrap each half in wasmtime-wasi's
//!      [`AsyncReadStream`](wasmtime_wasi::p2::pipe::AsyncReadStream) /
//!      [`AsyncWriteStream`](wasmtime_wasi::p2::pipe::AsyncWriteStream)
//!      adapter — the same types wasi:sockets/tcp accept would produce
//!      from an in-Wasm listen — so the guest sees ordinary
//!      wasi:io/streams resources,
//!   3. push both as `DynInputStream`/`DynOutputStream` into the
//!      store's `ResourceTable`,
//!   4. call the guest's `serve(input, output)` export and let hyper
//!      inside the component drive the connection until it closes.
//!
//! Each connection gets a fresh `wasmtime::Store` — same lifecycle
//! choice as `wasmos http serve`. Session-aware dispatch would layer
//! on top later.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::Args as ClapArgs;
use tokio::net::TcpListener;
use tracing::{error, info, warn};
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::p2::pipe::{AsyncReadStream, AsyncWriteStream};
use wasmtime_wasi::p2::{DynInputStream, DynOutputStream};

use crate::kv::KvStore;
use crate::serve::{
    AllowOutboundList, Ctx, format_allow_outbound_for_log, format_env_keys_for_log,
    format_preopens_for_log, parse_allow_outbound, parse_env, parse_preopens,
};

// Generate host bindings for the bespoke `wasmos:http-duplex/server`
// world. The WIT lives with the guest crate (single source of truth
// for the ABI); the `path:` is relative to this crate's Cargo.toml.
//
// `with: { "wasi:io": … }` and `with: { "wasi:clocks": … }` reuse the
// resource types from `wasmtime_wasi` so the streams we push into the
// `ResourceTable` (typed as `DynInputStream` / `DynOutputStream`)
// resolve to exactly the types the generated `Server::call_serve`
// expects.
mod bindings {
    wasmtime::component::bindgen!({
        path: "../spike-case2b/wit",
        world: "server",
        exports: { default: async },
        require_store_data_send: true,
        with: {
            "wasi:io": wasmtime_wasi::p2::bindings::io,
            "wasi:clocks": wasmtime_wasi::p2::bindings::clocks,
        },
    });
}

pub use bindings::Server;

/// Per-write budget handed to `AsyncWriteStream`. Matches the buffer
/// wasi:sockets/tcp allocates internally so the guest sees identical
/// backpressure characteristics whether we serve via case-2a's
/// in-Wasm listener or case-2b's host-owned socket.
const WRITE_BUDGET: usize = 64 * 1024;

#[derive(ClapArgs, Debug, Clone)]
pub struct Args {
    /// Path to a `wasmos:http-duplex/server` component (a .wasm file).
    pub component: PathBuf,

    /// Address:port to listen on.
    #[arg(long, default_value = "127.0.0.1:8090")]
    pub listen: SocketAddr,

    /// Maximum concurrent connections held open at once.
    #[arg(long, default_value_t = 1000)]
    pub max_connections: u32,

    /// Grant the guest a read-only capability to a host directory,
    /// mapped into the guest's filesystem namespace. Format is
    /// `HOST_PATH:GUEST_PATH`, e.g. `./www:/www`. Repeatable.
    ///
    /// Shares the parser + validation with `wasmos http serve --preopen`
    /// (see that flag's help for the split-on-last-`:`, existence-check
    /// details). Read-only for now; a future `--preopen-rw` will opt
    /// into mutation. Round-13 duplex parity — the case-2b guest sees
    /// exactly the directories listed here through
    /// `wasi:filesystem/preopens`.
    #[arg(long = "preopen", value_name = "HOST:GUEST", action = clap::ArgAction::Append)]
    pub preopens: Vec<String>,

    /// Set an environment variable in every guest instance. Format is
    /// `KEY=VALUE`; repeatable. See `wasmos http serve --env` for the
    /// syntax + validation rules; the two subcommands share one parser
    /// so behavior is identical. Keys are logged at INFO on startup;
    /// values are elided to avoid leaking secrets.
    #[arg(long = "env", value_name = "KEY=VALUE", action = clap::ArgAction::Append)]
    pub env: Vec<String>,

    /// Restrict guest outbound HTTP to a set of authorities. See
    /// `wasmos http serve --allow-outbound` for the full syntax +
    /// omitted-=-unrestricted semantics; the two subcommands share one
    /// parser + one host hook. When omitted a WARN is emitted at
    /// startup and outbound is unrestricted (dev-friendly default).
    #[arg(
        long = "allow-outbound",
        value_name = "HOST[:PORT]",
        action = clap::ArgAction::Append
    )]
    pub allow_outbound: Vec<String>,
}

pub fn run(args: Args) -> Result<()> {
    // Fast-fail on malformed capability flags before we bind the socket
    // or compile the component — same rationale as `crate::serve::run`.
    // All three parsers are shared with the proxy-world `serve` subcommand
    // so a spec that's legal there is legal here (and rejected the same
    // way if not). Wrapped in Arcs so every per-connection Ctx build is a
    // cheap clone of the parsed lists.
    let preopens = Arc::new(parse_preopens(&args.preopens)?);
    let env = Arc::new(parse_env(&args.env)?);
    let allow_outbound = Arc::new(parse_allow_outbound(&args.allow_outbound)?);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("building tokio runtime")?;
    rt.block_on(async move {
        let runtime = Arc::new(DuplexRuntime::load(&args.component)?);
        let listener = TcpListener::bind(args.listen)
            .await
            .map_err(|e| anyhow::anyhow!("binding {}: {}", args.listen, e))?;
        let local = listener.local_addr().unwrap_or(args.listen);
        // Same log shape as `serve::run` so operators can diff the two
        // subcommands' startup lines. Values are elided from `env_keys`;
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
            preopens = %preopen_display,
            env_keys = %env_keys_display,
            allow_outbound = %allow_outbound_display,
            "wasmos http serve-duplex listening"
        );

        run_accept_loop(
            runtime,
            listener,
            args.max_connections,
            preopens,
            env,
            allow_outbound,
            async {
                let _ = tokio::signal::ctrl_c().await;
                info!("received ctrl-c, stopping accept loop");
            },
        )
        .await
    })
}

/// Compiled component + linker + engine for the duplex world.
///
/// Structurally the same as `crate::serve::ProxyRuntime`, but the
/// linker doesn't need wasmtime-wasi-http — the guest speaks its own
/// HTTP over raw wasi:io streams.
pub struct DuplexRuntime {
    pub engine: Arc<Engine>,
    pub component: Arc<Component>,
    pub linker: Arc<Linker<Ctx>>,
}

impl DuplexRuntime {
    pub fn load(component_path: &Path) -> Result<Self> {
        let mut cfg = Config::new();
        cfg.wasm_component_model(true);
        let engine = Engine::new(&cfg)
            .map_err(|e| anyhow::anyhow!("creating engine: {e}"))?;
        let component = Component::from_file(&engine, component_path)
            .map_err(|e| {
                anyhow::anyhow!(
                    "loading component {}: {e}",
                    component_path.display()
                )
            })?;
        let mut linker: Linker<Ctx> = Linker::new(&engine);
        // wasi:io/{poll,streams,error} + wasi:clocks/monotonic-clock
        // are what our world imports; wasi:cli/* are dragged in by
        // wasip2's static initializers even for a bespoke world.
        // `add_to_linker_async` covers all of them.
        wasmtime_wasi::p2::add_to_linker_async(&mut linker)
            .map_err(|e| anyhow::anyhow!("adding wasmtime-wasi to linker: {e}"))?;
        Ok(Self {
            engine: Arc::new(engine),
            component: Arc::new(component),
            linker: Arc::new(linker),
        })
    }
}

/// Run the accept loop until `cancel` completes. Same shape as
/// `crate::serve::run_accept_loop` — one tokio task per connection,
/// capped by a semaphore. The three `Arc`-wrapped capability lists
/// (`preopens`, `env`, `allow_outbound`) are cloned into each
/// per-connection `serve_one` and used to build the fresh `Ctx`.
#[allow(clippy::too_many_arguments)] // one call site; explicit args
// beat a "config" struct here for grep-ability against `serve.rs`.
pub async fn run_accept_loop(
    runtime: Arc<DuplexRuntime>,
    listener: TcpListener,
    max_connections: u32,
    preopens: Arc<Vec<(PathBuf, String)>>,
    env: Arc<Vec<(String, String)>>,
    allow_outbound: Arc<AllowOutboundList>,
    cancel: impl std::future::Future<Output = ()>,
) -> Result<()> {
    let sem = Arc::new(tokio::sync::Semaphore::new(max_connections as usize));
    let mut cancel = Box::pin(cancel);
    loop {
        tokio::select! {
            _ = &mut cancel => return Ok(()),
            accepted = listener.accept() => {
                let (socket, peer) = match accepted {
                    Ok(x) => x,
                    Err(e) => { error!(error = %e, "accept failed"); continue; }
                };
                let permit = sem.clone().acquire_owned().await
                    .expect("semaphore never closes");
                let runtime = runtime.clone();
                let preopens = preopens.clone();
                let env = env.clone();
                let allow_outbound = allow_outbound.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Err(e) = serve_one(
                        runtime,
                        socket,
                        peer,
                        preopens,
                        env,
                        allow_outbound,
                    )
                    .await
                    {
                        warn!(%peer, error = %format!("{e:#}"), "connection failed");
                    }
                });
            }
        }
    }
}

async fn serve_one(
    runtime: Arc<DuplexRuntime>,
    socket: tokio::net::TcpStream,
    peer: SocketAddr,
    preopens: Arc<Vec<(PathBuf, String)>>,
    env: Arc<Vec<(String, String)>>,
    allow_outbound: Arc<AllowOutboundList>,
) -> Result<()> {
    // Split the socket so the read and write halves can be owned by
    // independently-typed stream adapters. `AsyncReadStream` spawns a
    // background reader task; `AsyncWriteStream` spawns a writer with
    // a write-budget-sized ring buffer. Both implement the
    // `InputStream` / `OutputStream` traits wasmtime-wasi-io defines,
    // so pushing them as `DynInputStream` / `DynOutputStream` gives
    // us `Resource<_>` handles the guest can read/write against
    // through the standard wasi:io/streams ABI.
    let (read_half, write_half) = tokio::io::split(socket);
    let async_read: DynInputStream = Box::new(AsyncReadStream::new(read_half));
    let async_write: DynOutputStream =
        Box::new(AsyncWriteStream::new(WRITE_BUDGET, write_half));

    // Round-13 duplex parity — build the Ctx with the same capability
    // grants case-1 uses: read-only preopens, guest env, outbound
    // allow-list. `--kv-bucket` is not plumbed through duplex this
    // round (case-2b guests don't currently import wasi:keyvalue), so
    // the store handed to `new_with_caps` is a fresh empty one — a
    // guest calling `store.open(...)` from a future duplex component
    // would see `no-such-store`, matching the WIT surface exactly.
    let ctx = Ctx::new_with_caps(&preopens, &env, allow_outbound, KvStore::new())
        .map_err(|e| anyhow::anyhow!("building wasi ctx (preopens/env): {e:#}"))?;
    let mut store = Store::new(&runtime.engine, ctx);
    let input = {
        use wasmtime_wasi::WasiView;
        let view = store.data_mut().ctx();
        view.table
            .push(async_read)
            .map_err(|e| anyhow::anyhow!("pushing input stream: {e}"))?
    };
    let output = {
        use wasmtime_wasi::WasiView;
        let view = store.data_mut().ctx();
        view.table
            .push(async_write)
            .map_err(|e| anyhow::anyhow!("pushing output stream: {e}"))?
    };

    let server = Server::instantiate_async(&mut store, &runtime.component, &runtime.linker)
        .await
        .map_err(|e| anyhow::anyhow!("instantiating duplex component: {e}"))?;

    match server.call_serve(&mut store, input, output).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(msg)) => {
            // Guest's explicit error return — connection-level
            // failure the guest wants us to know about (e.g. hyper
            // reported a protocol error). Not a trap; log at warn.
            warn!(%peer, guest_error = %msg, "duplex serve returned Err");
            Ok(())
        }
        Err(e) => Err(anyhow::anyhow!("guest trap during serve: {e:#}")),
    }
}

// ---------------------------------------------------------------------
// Tests — round-13 capability-flag parity with case-1 `serve`.
//
// The three parsers themselves (`parse_preopens`, `parse_env`,
// `parse_allow_outbound`) are already covered by `serve::preopen_tests`,
// `serve::env_tests`, and `serve::allow_outbound_tests`. What we pin
// here is that the duplex Args-shape flows through those parsers and
// into `Ctx::new_with_caps` without a shape mismatch — the wiring
// that the deferred live-guest smoke can't verify without a case-2b
// component that actually imports these caps.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serve::{parse_allow_outbound, parse_env, parse_preopens};

    /// Constructs the same shape `pub fn run` builds after clap parse:
    /// walks a preopen spec through the shared parser, threads it plus
    /// an `--env` pair plus an allow-list authority into
    /// `Ctx::new_with_caps`, and asserts we come out with a live Ctx.
    /// No listener, no tokio runtime, no guest — just the wiring.
    #[test]
    fn args_flow_into_new_with_caps_ok() {
        let d = tempfile::tempdir().unwrap();
        let args = Args {
            component: PathBuf::from("unused.wasm"),
            listen: "127.0.0.1:0".parse().unwrap(),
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
