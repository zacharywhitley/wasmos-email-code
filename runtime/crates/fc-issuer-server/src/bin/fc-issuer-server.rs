//! `fc-issuer-server` — passkey-authed FC-issuer HTTP service.
//!
//! Reads a TOML config, brings up the axum app, listens on the
//! configured `bind_addr` until SIGINT.
//!
//! Exit codes follow the sysexits.h convention `fc-cli` uses:
//! 0 success, 64 usage / config, 74 I/O.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use fc_issuer_server::{
    build_router, passkey_state_from_config, AppState, IssuerConfig, IssuerService,
};

/// A minimal passkey-authed FortuneCookie issuer service.
#[derive(Debug, Parser)]
#[command(name = "fc-issuer-server", version)]
struct Args {
    /// Path to a TOML config file. See `docs/guides/passkey-issuer.md`
    /// for the schema.
    #[arg(long, value_name = "PATH")]
    config: PathBuf,
}

fn main() -> ExitCode {
    let args = Args::parse();
    let cfg = match IssuerConfig::from_toml_path(&args.config) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("fc-issuer-server: config: {e}");
            return ExitCode::from(64);
        }
    };

    let issuer = match IssuerService::from_config(&cfg.signer) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            eprintln!("fc-issuer-server: signer: {e}");
            return ExitCode::from(64);
        }
    };

    let passkey = match passkey_state_from_config(&cfg.passkey) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("fc-issuer-server: passkey: {e}");
            return ExitCode::from(64);
        }
    };

    let state = AppState { passkey, issuer };
    let app = build_router(state);

    let bind = cfg.server.bind_addr.clone();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("fc-issuer-server: tokio runtime: {e}");
            return ExitCode::from(74);
        }
    };

    runtime.block_on(async move {
        let listener = match tokio::net::TcpListener::bind(&bind).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("fc-issuer-server: bind {bind}: {e}");
                std::process::exit(74);
            }
        };
        eprintln!("fc-issuer-server: listening on {bind}");
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_signal())
            .await
            .unwrap_or_else(|e| {
                eprintln!("fc-issuer-server: serve: {e}");
                std::process::exit(74);
            });
    });

    ExitCode::from(0)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("install ctrl-c handler");
    };
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("install SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    eprintln!("fc-issuer-server: shutting down");
}
