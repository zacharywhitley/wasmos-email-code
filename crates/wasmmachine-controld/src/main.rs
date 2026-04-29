//! wasmmachine-controld — control plane daemon.
//!
//! Authority: identity, policy, admission, artifact resolution,
//! placement, transport, WireGuard coordination.
//!
//! Does NOT execute workloads. Sends signed execution requests to execd.

mod admission;
mod placement;
mod api;
mod config;

use clap::Parser;
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Parser)]
#[command(name = "wasmmachine-controld", about = "WasmMachine control plane")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
    #[arg(long, global = true)]
    config: Option<std::path::PathBuf>,
}

#[derive(clap::Subcommand)]
enum Commands {
    /// Start the control plane daemon
    Start,
    /// Show status
    Status,
}

/// Shared control plane state.
#[derive(Clone)]
pub struct ControlState {
    pub config: config::ControlConfig,
    pub admission: Arc<Mutex<admission::AdmissionController>>,
    pub placement: Arc<Mutex<placement::PlacementController>>,
    pub signing_key: Arc<ed25519_dalek::SigningKey>,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "wasmmachine_controld=info".parse().unwrap()),
        )
        .init();

    let cli = Cli::parse();
    let config = config::load_config(cli.config.as_deref());

    match cli.command {
        Commands::Start => {
            tracing::info!(id = %config.id, listen = %config.listen, "starting controld");

            let signing_key = ed25519_dalek::SigningKey::generate(&mut rand_core::OsRng);
            let state = ControlState {
                config: config.clone(),
                admission: Arc::new(Mutex::new(admission::AdmissionController::new())),
                placement: Arc::new(Mutex::new(placement::PlacementController::new())),
                signing_key: Arc::new(signing_key),
            };

            let app = api::router(state);
            let listener = tokio::net::TcpListener::bind(&config.listen).await
                .expect("cannot bind");
            tracing::info!("controld listening on {}", config.listen);
            axum::serve(listener, app).await.expect("server error");
        }
        Commands::Status => {
            let url = format!("http://{}/health", config.listen);
            match reqwest::get(&url).await {
                Ok(r) => println!("{}", r.text().await.unwrap_or_default()),
                Err(e) => eprintln!("cannot reach controld: {}", e),
            }
        }
    }
}
