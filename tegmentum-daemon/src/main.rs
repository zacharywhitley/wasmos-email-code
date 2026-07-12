//! tegmentum-daemon — RPC daemon that owns wasmtime (and eventually
//! WAMR) runtimes and serves the `tegmentum:runtime` interface over a
//! Unix socket.
//!
//! Usage:
//! ```text
//!   tegmentum-daemon serve [--socket PATH] [--secret PATH]
//!   tegmentum-daemon issue-token --session NAME [--scope S ...] [--ttl SECS]
//! ```
//!
//! `serve` is idempotent on socket / secret paths: an existing stale
//! socket is unlinked, an existing secret is trusted as-is (validated
//! for length), a missing secret is generated at 0600.
//!
//! `issue-token` prints a printable token to stdout. Store it in
//! `$TEGMENTUM_TOKEN` for clients to pick up.

use tegmentum_daemon::{paths, server, session, token};

use std::path::PathBuf;
use std::sync::Arc;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "tegmentum-daemon", version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the RPC daemon.
    Serve {
        /// Path to the Unix socket. Defaults to
        /// `$XDG_RUNTIME_DIR/tegmentum.sock` (or `$TMPDIR/tegmentum-
        /// <uid>.sock` if XDG_RUNTIME_DIR isn't set).
        #[arg(long)]
        socket: Option<PathBuf>,
        /// Path to the HMAC secret file. Generated at 0600 on first
        /// run. Defaults to `$XDG_STATE_HOME/tegmentum/daemon.key`.
        #[arg(long)]
        secret: Option<PathBuf>,
    },
    /// Mint a signed bearer token bound to a session name.
    IssueToken {
        /// Session name the token authorizes. Multiple tokens can
        /// share a session — the daemon keys resources by this
        /// string, not by token identity.
        #[arg(long)]
        session: String,
        /// Scopes granted by this token. Repeat the flag to grant
        /// several. Recognized scope names:
        ///   - `runtime`   — RuntimeNew / RuntimeDrop
        ///   - `component` — ComponentFromBytes / ComponentDrop
        ///   - `instance`  — InstanceFromComponent / InstanceDrop
        ///   - `invoke`    — InvokeAwait
        ///   - `info`      — GetInfo
        ///   - `admin`     — reserved for cross-session (0x80+)
        ///                   methods
        ///   - `all`       — wildcard that bypasses every check;
        ///                   reserved for local single-tenant use.
        /// Omit `--scope` entirely to default to the MVP set:
        /// `["runtime", "component", "instance", "invoke", "info"]`.
        #[arg(long = "scope")]
        scopes: Vec<String>,
        /// Time-to-live in seconds. Defaults to one day.
        #[arg(long, default_value_t = 86_400)]
        ttl: u64,
        /// Secret file to sign with. Defaults to
        /// `$XDG_STATE_HOME/tegmentum/daemon.key`.
        #[arg(long)]
        secret: Option<PathBuf>,
    },
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Serve { socket, secret } => run_serve(socket, secret).await,
        Cmd::IssueToken { session, scopes, ttl, secret } => {
            run_issue_token(session, scopes, ttl, secret)
        }
    }
}

async fn run_serve(socket: Option<PathBuf>, secret: Option<PathBuf>) -> anyhow::Result<()> {
    let socket_path = socket.unwrap_or_else(paths::default_socket_path);
    let secret_path = secret.unwrap_or_else(paths::default_secret_path);

    let secret = token::read_or_create_secret(&secret_path)
        .map_err(|e| anyhow::anyhow!("load secret {}: {e}", secret_path.display()))?;
    let secret = Arc::new(secret);

    // A stale socket from a previous crash would block bind. If a
    // living daemon is on the other end, connecting to it (below)
    // would succeed — refuse in that case instead of unlinking.
    // MVP: try connect; if it succeeds, bail; else unlink.
    if socket_path.exists() {
        match tokio::net::UnixStream::connect(&socket_path).await {
            Ok(_) => anyhow::bail!(
                "another daemon appears to be listening on {}",
                socket_path.display()
            ),
            Err(_) => {
                std::fs::remove_file(&socket_path)
                    .map_err(|e| anyhow::anyhow!("remove stale socket: {e}"))?;
            }
        }
    }
    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| anyhow::anyhow!("mkdir socket parent: {e}"))?;
    }
    let listener = tokio::net::UnixListener::bind(&socket_path)
        .map_err(|e| anyhow::anyhow!("bind {}: {e}", socket_path.display()))?;
    // 0600 on the socket file so only the current user can talk to
    // the daemon by default. Multi-user access is a separate design
    // choice — for now, single-user is safest.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))?;
    }

    eprintln!(
        "tegmentum-daemon listening on {} (secret {})",
        socket_path.display(),
        secret_path.display()
    );

    let sessions = Arc::new(session::Sessions::new());
    let shutdown = tokio::signal::ctrl_c();
    tokio::pin!(shutdown);

    loop {
        tokio::select! {
            _ = &mut shutdown => {
                eprintln!("tegmentum-daemon: shutting down");
                break;
            }
            accept = listener.accept() => {
                let (sock, _) = accept.map_err(|e| anyhow::anyhow!("accept: {e}"))?;
                let secret = secret.clone();
                let sessions = sessions.clone();
                tokio::spawn(async move {
                    if let Err(e) = server::serve_connection(sock, secret, sessions).await {
                        eprintln!("connection error: {e:#}");
                    }
                });
            }
        }
    }
    let _ = std::fs::remove_file(&socket_path);
    Ok(())
}

fn run_issue_token(
    session: String,
    scopes: Vec<String>,
    ttl: u64,
    secret: Option<PathBuf>,
) -> anyhow::Result<()> {
    let secret_path = secret.unwrap_or_else(paths::default_secret_path);
    let secret = token::read_or_create_secret(&secret_path)
        .map_err(|e| anyhow::anyhow!("load secret {}: {e}", secret_path.display()))?;

    // Explicit default: exactly the scopes the MVP surface needs.
    // Not `["all"]` — that would be a foot-gun for anyone piping the
    // command through a script.
    let scopes = if scopes.is_empty() {
        vec![
            "runtime".into(),
            "component".into(),
            "instance".into(),
            "invoke".into(),
            "info".into(),
        ]
    } else {
        scopes
    };

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let claims = token::Claims {
        session,
        scopes,
        exp: now + ttl,
        jti: token::fresh_jti().map_err(|e| anyhow::anyhow!("jti: {e}"))?,
    };
    let s = token::sign(&claims, &secret);
    println!("{s}");
    Ok(())
}
