//! `wasmos` — the WasmOS CLI.

use clap::{Parser, Subcommand};

mod acme;
mod acme_alpn;
mod acme_dns;
mod acme_driver;
#[cfg(feature = "compose")]
mod compose;
mod gateway;
mod gateway_duplex;
mod kv;
mod kv_zenoh;
mod metrics;
mod registry;
mod route_control;
mod router;
mod serve;
mod serve_duplex;
mod tls;

#[derive(Parser)]
#[command(name = "wasmos", about = "wasmos — run wasi:http/proxy components")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// HTTP-related subcommands.
    Http {
        #[command(subcommand)]
        cmd: HttpCommand,
    },
    /// Service-registry subcommands.
    Registry {
        #[command(subcommand)]
        cmd: RegistryCommand,
    },
    /// Compose several `.wasm` components into one wasi:http/proxy
    /// artifact per a `PlanV1` file. Built on `compose-core` from the
    /// sibling `webassembly-component-orchestration` repo; only
    /// available when the crate was built with `--features compose`.
    #[cfg(feature = "compose")]
    Compose(compose::Args),
}

#[derive(Subcommand)]
enum HttpCommand {
    /// Bind a TCP listener and host a wasi:http/proxy component on it.
    /// The wire (hyper) and the WASI HTTP host implementation
    /// (wasmtime-wasi-http) do the framing; the CLI just dispatches.
    /// Each request gets a fresh wasmtime Store — no persistence.
    Serve(serve::Args),
    /// Bind a TCP listener and dispatch to per-session warm stores.
    /// Session identity is resolved from Cookie / X-Session-Id / peer,
    /// then requests for the same session route to the same
    /// `wasmtime::Store` — WASM memory persists, static state (e.g.
    /// `/counter` in wasmos-app-axum) accumulates. Different sessions
    /// get isolated stores.
    Gateway(gateway::Args),
    /// Bind a TCP listener and dispatch each accepted connection to a
    /// component that exports the bespoke `wasmos:http-duplex/server`
    /// world. The host owns transport; the component owns the HTTP
    /// protocol engine (hyper compiled into the guest, driven over
    /// the wasi:io/streams pair we hand it per connection).
    ///
    /// Separate subcommand rather than auto-detected off the world:
    /// telling `wasi:http/proxy` and `wasmos:http-duplex/server`
    /// apart at Component load time isn't cleanly exposed by
    /// wasmtime 47's component-model APIs. Keep it explicit for now.
    ServeDuplex(serve_duplex::Args),
    /// Bind a TCP listener and dispatch each accepted connection to a
    /// per-**session** warm `wasmos:http-duplex/server` component.
    /// Same as `serve-duplex` but the store is kept warm across
    /// connections from the same source, keyed by peer IP. Session
    /// state (Rust statics in the guest, wasm linear memory)
    /// accumulates across TCP connections from the same peer.
    ///
    /// Because case-2b guests own the HTTP protocol engine,
    /// same-session concurrent connections serialize on the session's
    /// mutex for the full connection lifetime. Front with a sticky-
    /// routing LB for real multi-user deployments.
    GatewayDuplex(gateway_duplex::Args),
}

#[derive(Subcommand)]
enum RegistryCommand {
    /// Boot a WasmOS service registry with the http-server service
    /// pre-registered. Exposes a JSON control plane; each spawned
    /// listener is a wasi:http/proxy TCP listener identical to
    /// `wasmos http serve`.
    Serve(registry::Args),
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let cli = Cli::parse();
    match cli.command {
        Command::Http {
            cmd: HttpCommand::Serve(args),
        } => serve::run(args),
        Command::Http {
            cmd: HttpCommand::Gateway(args),
        } => gateway::run(args),
        Command::Http {
            cmd: HttpCommand::ServeDuplex(args),
        } => serve_duplex::run(args),
        Command::Http {
            cmd: HttpCommand::GatewayDuplex(args),
        } => gateway_duplex::run(args),
        Command::Registry {
            cmd: RegistryCommand::Serve(args),
        } => registry::run(args),
        #[cfg(feature = "compose")]
        Command::Compose(args) => compose::run(args),
    }
}
