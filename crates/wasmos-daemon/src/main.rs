//! `wasmos-daemon` — runtime-hosted daemon that boots `wasmos-runtime`
//! and vends an HTTP-over-Unix-socket procedure surface.
//!
//! # G3
//!
//! The daemon accepts capability-authority-backed bearer tokens on
//! every `POST /procedures/*`. `issue-token` and `revoke-token`
//! now talk to a running daemon over its Unix socket to mint /
//! revoke grants through the same `CALL wasmos.capabilities.*`
//! surface the runtime uses.
//!
//! Usage:
//! ```text
//!   wasmos-daemon serve [--socket PATH] [--secret PATH]
//!                       [--session-ttl SECS] [--revocation PATH]
//!   wasmos-daemon issue-token
//!       --principal <kind:id>
//!       --capability <cap>
//!       [--ttl SECS]
//!       [--socket PATH] [--token TOKEN]
//!   wasmos-daemon revoke-token <grant-id>
//!       [--socket PATH] [--token TOKEN]
//! ```
//!
//! Environment overrides honored here:
//!   - `WASMOS_SOCKET` — wins over `--socket` and the XDG default.
//!   - `WASMOS_TOKEN`  — bearer token the CLI subcommands use;
//!                       wins over the bootstrap-token file, loses
//!                       to `--token`.
//!   - `RUST_LOG`      — passed through to `tracing-subscriber`;
//!                       daemon defaults to `info` when unset.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

use wasmos_daemon::cli;
use wasmos_daemon::paths;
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
        /// Path to the HMAC secret file. Accepted for CLI stability
        /// with the historical daemon; the G3 identity story runs
        /// through capability-authority grants, so this flag is
        /// inert.
        #[arg(long)]
        secret: Option<PathBuf>,
        /// Idle time in seconds after which an unused session is
        /// swept. Accepted for CLI stability; capability-authority
        /// owns grant TTL via `expires_at`, not this flag.
        #[arg(long, default_value_t = 3600)]
        session_ttl: u64,
        /// Path to the persisted token-revocation denylist. Accepted
        /// for CLI stability; capability-authority persists
        /// revocations in its own store as of G3.
        #[arg(long)]
        revocation: Option<PathBuf>,
        /// Path to the audit SecureLog SQLite file. Precedence:
        /// `$WASMOS_AUDIT_STORAGE_PATH` > this flag >
        /// `$XDG_STATE_HOME/wasmos-daemon/audit.db` (with the same
        /// `$HOME/.local/state` and `.` fallbacks
        /// [`wasmos_daemon::audit::default_audit_path`] applies).
        /// Landed in G4.
        #[arg(long)]
        audit_path: Option<PathBuf>,
    },
    /// Mint a capability-authority grant and print its id to stdout.
    /// The grant-id is a bearer token — pass it in
    /// `Authorization: Bearer <id>` on subsequent daemon calls.
    IssueToken {
        /// Principal the grant is issued to, in `kind:id` wire form
        /// (kebab-case kind). Example: `user:alice`,
        /// `service:my-agent`.
        #[arg(long)]
        principal: String,
        /// Capability the grant confers, in ADR-0012 wire form
        /// `<ns>:<subsystem>/<action>`. Example:
        /// `wasmos:component-manager/read`.
        #[arg(long)]
        capability: String,
        /// Time-to-live in seconds. Omit for a grant that never
        /// expires (still revocable via `revoke-token`).
        #[arg(long)]
        ttl: Option<u64>,
        /// Path to the daemon's Unix socket. Same precedence as
        /// `serve --socket`.
        #[arg(long)]
        socket: Option<PathBuf>,
        /// Bearer token the CLI authenticates with. Precedence:
        /// this flag > `$WASMOS_TOKEN` > bootstrap-token file
        /// written by `serve`.
        #[arg(long)]
        token: Option<String>,
    },
    /// Revoke a previously-issued grant. Idempotent-shaped at the
    /// authority: a repeat revoke on an already-soft-revoked id
    /// surfaces as `not-found` (the store already carries a
    /// `revoked_at`).
    RevokeToken {
        /// Grant id (UUIDv7 string) to revoke.
        grant: String,
        /// Path to the daemon's Unix socket. Same precedence as
        /// `serve --socket`.
        #[arg(long)]
        socket: Option<PathBuf>,
        /// Bearer token the CLI authenticates with. Same precedence
        /// as `issue-token --token`.
        #[arg(long)]
        token: Option<String>,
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
            audit_path,
        } => {
            let socket_path = server::resolve_socket_path(socket);
            let audit_path = wasmos_daemon::audit::resolve_audit_path(audit_path);
            server::serve(socket_path, session_ttl, revocation, audit_path).await
        }
        Cmd::IssueToken {
            principal,
            capability,
            ttl,
            socket,
            token,
        } => {
            let socket_path = cli::resolve_cli_socket(socket);
            let bootstrap_path = paths::default_bootstrap_token_path();
            let source = cli::resolve_token(token.as_deref(), &bootstrap_path)
                .map_err(|e| anyhow::anyhow!("token resolution: {e}"))?;
            let id = cli::issue_grant(
                &socket_path,
                &source.token,
                &principal,
                &capability,
                ttl,
            )
            .await
            .map_err(|e| anyhow::anyhow!("issue-token: {e}"))?;
            // Print the grant-id on one line, no decoration —
            // designed to be captured into `$WASMOS_TOKEN` via
            // command substitution.
            println!("{id}");
            Ok(())
        }
        Cmd::RevokeToken {
            grant,
            socket,
            token,
        } => {
            let socket_path = cli::resolve_cli_socket(socket);
            let bootstrap_path = paths::default_bootstrap_token_path();
            let source = cli::resolve_token(token.as_deref(), &bootstrap_path)
                .map_err(|e| anyhow::anyhow!("token resolution: {e}"))?;
            cli::revoke_grant(&socket_path, &source.token, &grant)
                .await
                .map_err(|e| anyhow::anyhow!("revoke-token: {e}"))?;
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
