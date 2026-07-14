//! tegmentum-daemon — RPC daemon that owns wasmtime (and eventually
//! WAMR) runtimes and serves the `tegmentum:runtime` interface over a
//! Unix socket.
//!
//! Usage:
//! ```text
//!   tegmentum-daemon serve [--socket PATH] [--secret PATH]
//!                          [--session-ttl SECS] [--revocation PATH]
//!   tegmentum-daemon issue-token --session NAME [--scope S ...] [--ttl SECS]
//!   tegmentum-daemon revoke-token <jti-hex> [--revocation PATH]
//! ```
//!
//! `serve` is idempotent on socket / secret paths: an existing stale
//! socket is unlinked, an existing secret is trusted as-is (validated
//! for length), a missing secret is generated at 0600. A background
//! task sweeps idle sessions every 60s using `--session-ttl` (default
//! 1h).
//!
//! `issue-token` prints a printable token to stdout. Store it in
//! `$TEGMENTUM_TOKEN` for clients to pick up.
//!
//! `revoke-token` appends a jti to the daemon's on-disk revocation
//! denylist. A running daemon that already loaded the file at startup
//! won't pick up the new entry until it reboots — for live revocation
//! use the `TokenRevoke` RPC (0x85) instead.

use tegmentum_daemon::{audit, paths, server, session, token};

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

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
        /// Idle time in seconds after which an unused session is
        /// swept. Default: one hour. Lower this for tests; raise it
        /// for long-lived interactive clients.
        #[arg(long, default_value_t = 3600)]
        session_ttl: u64,
        /// Path to the persisted token-revocation denylist. Defaults
        /// to `$XDG_STATE_HOME/tegmentum/revoked.jti`. Missing file
        /// = empty list.
        #[arg(long)]
        revocation: Option<PathBuf>,
        /// Path to the tamper-evident audit SQLite database. Defaults
        /// to `$XDG_STATE_HOME/tegmentum/audit.db`. Created on first
        /// run. Failure to open aborts startup — security-conscious
        /// embedders would rather refuse to serve than log silently.
        #[arg(long)]
        audit: Option<PathBuf>,
    },
    /// Mint a signed bearer token bound to a session name.
    IssueToken {
        /// Session name the token authorizes. Multiple tokens can
        /// share a session — the daemon keys resources by this
        /// string, not by token identity.
        #[arg(long)]
        session: String,
        /// several. Recognized scope names:
        ///   - `runtime`   — RuntimeNew / RuntimeDrop
        ///   - `component` — ComponentFromBytes / ComponentDrop
        ///   - `instance`  — InstanceFromComponent / InstanceDrop
        ///   - `invoke`    — InvokeAwait
        ///   - `info`      — GetInfo
        ///   - `admin`     — 0x80+ methods (e.g. TokenRevoke)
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
    /// Append a jti to the persisted revocation denylist so future
    /// authentications with that jti are rejected. Idempotent — a
    /// duplicate revocation is reported and quietly succeeds.
    RevokeToken {
        /// The token's `jti`, hex-encoded (32 chars = 16 bytes).
        jti: String,
        /// Path to the denylist file. Defaults to
        /// `$XDG_STATE_HOME/tegmentum/revoked.jti`.
        #[arg(long)]
        revocation: Option<PathBuf>,
    },
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Serve {
            socket,
            secret,
            session_ttl,
            revocation,
            audit,
        } => run_serve(socket, secret, session_ttl, revocation, audit).await,
        Cmd::IssueToken { session, scopes, ttl, secret } => {
            run_issue_token(session, scopes, ttl, secret)
        }
        Cmd::RevokeToken { jti, revocation } => run_revoke_token(jti, revocation),
    }
}

async fn run_serve(
    socket: Option<PathBuf>,
    secret: Option<PathBuf>,
    session_ttl: u64,
    revocation: Option<PathBuf>,
    audit: Option<PathBuf>,
) -> anyhow::Result<()> {
    let socket_path = socket.unwrap_or_else(paths::default_socket_path);
    let secret_path = secret.unwrap_or_else(paths::default_secret_path);
    let revocation_path = revocation.unwrap_or_else(paths::default_revocation_path);
    let audit_path = audit.unwrap_or_else(audit::default_audit_path);

    let secret = token::read_or_create_secret(&secret_path)
        .map_err(|e| anyhow::anyhow!("load secret {}: {e}", secret_path.display()))?;
    let secret = Arc::new(secret);

    let revocation = token::RevocationList::load(revocation_path.clone())
        .map_err(|e| anyhow::anyhow!("load revocation {}: {e}", revocation_path.display()))?;
    let revocation = Arc::new(revocation);

    let audit = audit::AuditLog::open(&audit_path)
        .map_err(|e| anyhow::anyhow!("open audit log {}: {e}", audit_path.display()))?;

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
        "tegmentum-daemon listening on {} (secret {}, session-ttl {}s, revocation {}, audit {})",
        socket_path.display(),
        secret_path.display(),
        session_ttl,
        revocation_path.display(),
        audit_path.display(),
    );

    let sessions = Arc::new(session::Sessions::new());

    // Idle-session sweep. Runs on a 60s cadence — tighter than that is
    // wasteful for a TTL that's usually measured in hours; slacker is
    // fine too, the guarantee is "eventually" not "instantly".
    let sweep_sessions = sessions.clone();
    let sweep_ttl = Duration::from_secs(session_ttl);
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        // Consume the immediate first tick — no reason to sweep at
        // t=0 before any session exists.
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let removed = sweep_sessions.sweep_idle(sweep_ttl).await;
            if removed > 0 {
                eprintln!("session sweep: removed {removed} idle sessions");
            }
        }
    });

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
                let revocation = revocation.clone();
                let audit = audit.clone();
                tokio::spawn(async move {
                    if let Err(e) =
                        server::serve_connection(sock, secret, sessions, revocation, audit).await
                    {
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

fn run_revoke_token(jti_hex: String, revocation: Option<PathBuf>) -> anyhow::Result<()> {
    let revocation_path = revocation.unwrap_or_else(paths::default_revocation_path);
    let jti = token::parse_jti_hex(jti_hex.trim())
        .ok_or_else(|| anyhow::anyhow!("jti must be 32 hex chars (16 bytes): {jti_hex:?}"))?;
    let list = token::RevocationList::load(revocation_path.clone())
        .map_err(|e| anyhow::anyhow!("load revocation {}: {e}", revocation_path.display()))?;
    let hex = token::jti_to_hex(&jti);
    let newly_added = list
        .revoke(jti)
        .map_err(|e| anyhow::anyhow!("write revocation {}: {e}", revocation_path.display()))?;
    if newly_added {
        println!("revoked jti {hex} (persisted to {})", revocation_path.display());
    } else {
        println!(
            "jti {hex} was already revoked in {} (no-op)",
            revocation_path.display()
        );
    }
    Ok(())
}
