//! webmachine-execd — multi-tenant execution host.
//!
//! Thin binary entrypoint on top of the `webmachine_execd` library.
//! See `src/lib.rs` for the module structure.

use clap::Parser;
use std::sync::Arc;
use tokio::sync::Mutex;

use webmachine_execd::{api, cache, cell, config, ExecState};

#[derive(Parser)]
#[command(name = "webmachine-execd", about = "WebMachine execution host")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
    #[arg(long, global = true)]
    config: Option<std::path::PathBuf>,
}

#[derive(clap::Subcommand)]
enum Commands {
    Start,
    Status,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "webmachine_execd=info".parse().unwrap()),
        )
        .init();

    let cli = Cli::parse();
    let config = config::load_config(cli.config.as_deref());

    match cli.command {
        Commands::Start => {
            tracing::info!(id = %config.id, listen = %config.listen, "starting execd");

            let cache = Arc::new(cache::ArtifactCache::new(
                std::path::PathBuf::from(&config.data_dir).join("cache"),
            ));
            let manager = cell::CellManager::new(config.clone(), cache.clone());

            let cell_manager = Arc::new(Mutex::new(manager));
            let state = ExecState { config: config.clone(), cell_manager, cache };

            // Register with controld if configured
            if let Some(ref controld) = config.controld_endpoint {
                let id = config.id.clone();
                let listen = config.listen.clone();
                let endpoint = controld.clone();
                tokio::spawn(async move {
                    let client = reqwest::Client::new();
                    let _ = client.post(format!("{}/v1/hosts/register", endpoint))
                        .json(&serde_json::json!({"id": id, "endpoint": format!("http://{}", listen)}))
                        .send().await;
                    tracing::info!("registered with controld at {}", endpoint);
                });
            }

            let app = api::router(state);
            let listener = tokio::net::TcpListener::bind(&config.listen).await
                .expect("cannot bind");
            tracing::info!("execd listening on {}", config.listen);
            axum::serve(listener, app).await.expect("server error");
        }
        Commands::Status => {
            let url = format!("http://{}/health", config.listen);
            match reqwest::get(&url).await {
                Ok(r) => println!("{}", r.text().await.unwrap_or_default()),
                Err(e) => eprintln!("cannot reach execd: {}", e),
            }
        }
    }
}
