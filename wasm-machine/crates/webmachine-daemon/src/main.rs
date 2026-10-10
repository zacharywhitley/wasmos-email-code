//! WebMachine daemon — machine lifecycle, transport, WireGuard peering.
//!
//! WebMachine daemons peer over WireGuard. The WireGuard overlay is the
//! default private control and transport plane for daemon discovery, cache
//! negotiation, machine transport, and attachment coordination.

mod config;
mod daemon;
mod machine;
mod runner;
mod cache;
mod api;
mod wireguard;
mod peers;
mod transport;
mod client;
mod packages;
mod run;

#[cfg(feature = "smol")]
mod smol;

use clap::Parser;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "webmachine", about = "WebMachine daemon")]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    /// Config file path
    #[arg(long, global = true)]
    config: Option<PathBuf>,
}

#[derive(clap::Subcommand)]
enum Commands {
    /// Daemon management
    Daemon {
        #[command(subcommand)]
        action: DaemonAction,
    },
    /// Machine lifecycle
    Machine {
        #[command(subcommand)]
        action: MachineAction,
    },
    /// Transport a machine to another daemon
    Transport {
        /// Machine ID or name
        machine: String,
        /// Target daemon (wm://host-b)
        #[arg(long)]
        to: String,
        /// Source daemon (for pull transport)
        #[arg(long)]
        from: Option<String>,
        /// Transport mode
        #[arg(long, default_value = "stop-and-copy")]
        mode: String,
        /// Network handling
        #[arg(long, default_value = "reattach")]
        network: String,
    },
    /// Cache management
    Cache {
        #[command(subcommand)]
        action: CacheAction,
    },
    /// Package management
    Package {
        #[command(subcommand)]
        action: PackageAction,
    },
    /// Run an installed application package (wires its capabilities + the
    /// command service, then launches it under wasmtime)
    Run {
        /// Installed package name
        app: String,
        /// Arguments forwarded to the application
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[derive(clap::Subcommand)]
enum DaemonAction {
    /// Start the daemon
    Start {
        /// Run in foreground (don't daemonize)
        #[arg(long)]
        foreground: bool,
    },
    /// Show daemon status
    Status,
    /// Peer management
    Peer {
        #[command(subcommand)]
        action: PeerAction,
    },
}

#[derive(clap::Subcommand)]
enum PeerAction {
    /// Add a daemon peer
    Add {
        name: String,
        #[arg(long)]
        wg_pubkey: String,
        #[arg(long)]
        endpoint: String,
        #[arg(long, default_value = "0.0.0.0/0")]
        allowed_ip: String,
    },
    /// List known peers
    List,
    /// Remove a peer
    Remove { name: String },
}

#[derive(clap::Subcommand)]
enum MachineAction {
    /// Start a machine from a spec file
    Start {
        /// Path to machine spec (JSON or TOML)
        spec: PathBuf,
    },
    /// Stop a running machine
    Stop { id: String },
    /// List all machines
    List,
    /// Show machine status
    Status { id: String },
}

#[derive(clap::Subcommand)]
enum CacheAction {
    /// List cached artifacts
    List,
    /// Show cache status
    Status,
}

#[derive(clap::Subcommand)]
enum PackageAction {
    /// Install a package from a manifest, admitting it against the component shape
    Install {
        /// Path to the package manifest JSON
        manifest: PathBuf,
    },
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "webmachine=info".parse().unwrap()),
        )
        .init();

    let cli = Cli::parse();
    let config = config::load_config(cli.config.as_deref());

    match cli.command {
        Commands::Daemon { action } => match action {
            DaemonAction::Start { foreground: _ } => {
                daemon::run(config).await;
            }
            DaemonAction::Status => {
                client::daemon_status(&config).await;
            }
            DaemonAction::Peer { action } => match action {
                PeerAction::Add { name, wg_pubkey, endpoint, allowed_ip } => {
                    client::peer_add(&config, &name, &wg_pubkey, &endpoint, &allowed_ip).await;
                }
                PeerAction::List => {
                    client::peer_list(&config).await;
                }
                PeerAction::Remove { name } => {
                    client::peer_remove(&config, &name).await;
                }
            },
        },
        Commands::Machine { action } => match action {
            MachineAction::Start { spec } => {
                client::machine_start(&config, &spec).await;
            }
            MachineAction::Stop { id } => {
                client::machine_stop(&config, &id).await;
            }
            MachineAction::List => {
                client::machine_list(&config).await;
            }
            MachineAction::Status { id } => {
                client::machine_status(&config, &id).await;
            }
        },
        Commands::Transport { machine, to, from: _, mode, network: _ } => {
            client::transport(&config, &machine, &to, &mode).await;
        }
        Commands::Cache { action } => match action {
            CacheAction::List => {
                client::cache_list(&config).await;
            }
            CacheAction::Status => {
                client::cache_status(&config).await;
            }
        },
        Commands::Package { action } => match action {
            PackageAction::Install { manifest } => {
                match packages::install_package_file(&config.daemon.data_dir, &manifest) {
                    Ok(msg) => println!("{msg}"),
                    Err(e) => {
                        eprintln!("error: {e}");
                        std::process::exit(1);
                    }
                }
            }
        },
        Commands::Run { app, args } => match run::run_app(&config.daemon.data_dir, &app, &args) {
            Ok(code) => std::process::exit(code),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        },
    }
}
