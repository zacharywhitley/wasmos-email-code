//! `wasmos-daemon` — runtime-hosted daemon that boots `wasmos-runtime`
//! and vends an HTTP-over-Unix-socket procedure surface. Stage G1
//! ships the skeleton: `serve` spins the runtime and exposes a health
//! endpoint; `issue-token` and `revoke-token` are recognized but stub
//! out with a "not implemented in G1" message so the CLI surface
//! matches the historical daemon operators already know.
//!
//! Usage:
//! ```text
//!   wasmos-daemon serve [--socket PATH] [--secret PATH]
//!                       [--session-ttl SECS] [--revocation PATH]
//!   wasmos-daemon issue-token --session NAME [--scope S ...] [--ttl SECS]
//!   wasmos-daemon revoke-token <jti-hex> [--revocation PATH]
//! ```
//!
//! Environment overrides honored here:
//!   - `WASMOS_SOCKET` — wins over `--socket` and the XDG default.
//!   - `RUST_LOG`      — passed through to `tracing-subscriber`;
//!                       daemon defaults to `info` when unset.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

use wasmos_daemon::server;

#[derive(Parser)]
#[command(name = "wasmos-daemon", version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the runtime-hosted daemon on a Unix socket.
    Serve {
        /// Path to the Unix socket. Precedence: `$WASMOS_SOCKET` >
        /// this flag > `$XDG_RUNTIME_DIR/tegmentum.sock` > `/tmp/
        /// tegmentum.sock`.
        #[arg(long)]
        socket: Option<PathBuf>,
        /// Path to the HMAC secret file. Accepted at G1 for CLI
        /// stability; not consulted — token minting returns in G3
        /// with a capability-authority-backed identity story.
        #[arg(long)]
        secret: Option<PathBuf>,
        /// Idle time in seconds after which an unused session is
        /// swept. Accepted at G1; the session registry lands with
        /// G2's procedure surface.
        #[arg(long, default_value_t = 3600)]
        session_ttl: u64,
        /// Path to the persisted token-revocation denylist. Accepted
        /// at G1; wired against capability-authority in G3.
        #[arg(long)]
        revocation: Option<PathBuf>,
    },
    /// Mint a signed bearer token bound to a session name. Stubbed at
    /// G1 — the real minter lands in G3 on top of capability-authority.
    IssueToken {
        /// Session name the token authorizes.
        #[arg(long)]
        session: String,
        /// One or more scope names (repeat `--scope` per entry).
        #[arg(long = "scope")]
        scopes: Vec<String>,
        /// Time-to-live in seconds. Defaults to one day.
        #[arg(long, default_value_t = 86_400)]
        ttl: u64,
        /// Secret file to sign with. Defaults to the XDG state-home
        /// location; ignored at G1.
        #[arg(long)]
        secret: Option<PathBuf>,
    },
    /// Append a jti to the persisted revocation denylist. Stubbed at
    /// G1 — the real revocation writer lands in G3.
    RevokeToken {
        /// The token's `jti`, hex-encoded (32 chars = 16 bytes).
        jti: String,
        /// Path to the denylist file. Defaults to the XDG state-home
        /// location; ignored at G1.
        #[arg(long)]
        revocation: Option<PathBuf>,
    },
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    init_tracing();
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Serve {
            socket,
            secret: _,
            session_ttl,
            revocation,
        } => {
            let socket_path = server::resolve_socket_path(socket);
            server::serve(socket_path, session_ttl, revocation).await
        }
        Cmd::IssueToken { .. } => {
            eprintln!("wasmos-daemon issue-token: not implemented in G1");
            eprintln!("  the token minter re-lands in G3 on top of the capability authority");
            Ok(())
        }
        Cmd::RevokeToken { .. } => {
            eprintln!("wasmos-daemon revoke-token: not implemented in G1");
            eprintln!("  the revocation writer re-lands in G3 on top of the capability authority");
            Ok(())
        }
    }
}

/// Wire `tracing-subscriber` to honor `RUST_LOG` with an `info`
/// default. Format kept plain-text so `journalctl -u wasmos-daemon`
/// stays readable.
fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer().with_target(false))
        .init();
}
