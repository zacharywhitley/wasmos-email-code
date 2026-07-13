//! tegmentumctl — the admin CLI for `tegmentum-daemon`.
//!
//! Usage:
//! ```text
//!   tegmentumctl sessions list
//!   tegmentumctl sessions inspect <NAME>
//!   tegmentumctl sessions close <NAME>
//!   tegmentumctl status
//!   tegmentumctl whoami
//! ```
//!
//! Every subcommand except `whoami` needs a live daemon and a token
//! with the `admin` scope. `whoami` is deliberately offline: it just
//! base64-decodes `$TEGMENTUM_TOKEN` for display (see the warning
//! banner in the output).

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use tegmentum_client::Client;
use tegmentum_daemon::paths;
use tegmentumctl::{
    render_session_inspect, render_sessions, render_status, render_whoami, whoami_from_env,
};

#[derive(Parser)]
#[command(name = "tegmentumctl", version, about = "Admin CLI for tegmentum-daemon")]
struct Cli {
    /// Path to the Unix socket. Defaults to the same XDG-derived path
    /// the daemon binds by default.
    #[arg(long, global = true)]
    socket: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Session inspection and administration.
    Sessions {
        #[command(subcommand)]
        cmd: SessionsCmd,
    },
    /// Daemon-wide health probe.
    Status,
    /// Print the contents of `$TEGMENTUM_TOKEN` — offline; no daemon
    /// contact and no signature check.
    Whoami,
}

#[derive(Subcommand)]
enum SessionsCmd {
    /// One line per active session with resource counts.
    List,
    /// Detailed view of a single session by name.
    Inspect {
        /// Session name.
        name: String,
    },
    /// Drop a session from the daemon's registry.
    Close {
        /// Session name.
        name: String,
    },
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tegmentumctl: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.cmd {
        Cmd::Whoami => run_whoami(),
        Cmd::Sessions { cmd: SessionsCmd::List } => run_sessions_list(cli.socket).await,
        Cmd::Sessions { cmd: SessionsCmd::Inspect { name } } => {
            run_sessions_inspect(cli.socket, name).await
        }
        Cmd::Sessions { cmd: SessionsCmd::Close { name } } => {
            run_sessions_close(cli.socket, name).await
        }
        Cmd::Status => run_status(cli.socket).await,
    }
}

fn run_whoami() -> anyhow::Result<()> {
    let w = whoami_from_env().map_err(|e| anyhow::anyhow!("{e}"))?;
    print!("{}", render_whoami(&w));
    Ok(())
}

async fn run_sessions_list(socket: Option<PathBuf>) -> anyhow::Result<()> {
    let client = connect(socket).await?;
    let mut sessions = client
        .admin_list_sessions()
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    // Deterministic ordering makes the CLI grep-friendly and script-
    // stable. The daemon returns unspecified order.
    sessions.sort_by(|a, b| a.name.cmp(&b.name));
    print!("{}", render_sessions(&sessions));
    Ok(())
}

async fn run_sessions_inspect(socket: Option<PathBuf>, name: String) -> anyhow::Result<()> {
    let client = connect(socket).await?;
    let s = client
        .admin_session_inspect(&name)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    print!("{}", render_session_inspect(&s));
    Ok(())
}

async fn run_sessions_close(socket: Option<PathBuf>, name: String) -> anyhow::Result<()> {
    let client = connect(socket).await?;
    client
        .admin_session_close(&name)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    println!("closed session {name}");
    Ok(())
}

async fn run_status(socket: Option<PathBuf>) -> anyhow::Result<()> {
    let client = connect(socket).await?;
    let s = client
        .admin_daemon_status()
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    print!("{}", render_status(&s));
    Ok(())
}

async fn connect(socket: Option<PathBuf>) -> anyhow::Result<Client> {
    let socket_path = socket.unwrap_or_else(paths::default_socket_path);
    let token = std::env::var("TEGMENTUM_TOKEN").map_err(|_| {
        anyhow::anyhow!(
            "TEGMENTUM_TOKEN is not set. Mint one with `tegmentum-daemon issue-token --scope admin` and export it."
        )
    })?;
    Client::connect(&socket_path, &token)
        .await
        .map_err(|e| anyhow::anyhow!("connect {}: {e}", socket_path.display()))
}
