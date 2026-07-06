//! webmachine-controld — control plane daemon.
//!
//! Authority: identity, policy, admission, artifact resolution,
//! placement, transport, WireGuard coordination.
//!
//! Does NOT execute workloads. Sends signed execution requests to execd.

use clap::Parser;
use std::sync::Arc;
use tokio::sync::Mutex;

use webmachine_controld::{admission, api, auth, config, consent_ws, placement, ControlState};

#[derive(Parser)]
#[command(name = "webmachine-controld", about = "WebMachine control plane")]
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

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "webmachine_controld=info".parse().unwrap()),
        )
        .init();

    let cli = Cli::parse();
    let config = config::load_config(cli.config.as_deref());

    match cli.command {
        Commands::Start => {
            tracing::info!(id = %config.id, listen = %config.listen, "starting controld");

            let signing_key = ed25519_dalek::SigningKey::generate(&mut rand_core::OsRng);
            let auth = match &config.webauthn {
                Some(cfg) => match auth::AuthState::build(cfg) {
                    Ok(s) => {
                        tracing::info!(rp_id = %cfg.rp_id, rp_origin = %cfg.rp_origin, "webauthn RP configured");
                        Some(s)
                    }
                    Err(e) => {
                        tracing::error!("webauthn config invalid: {}", e);
                        std::process::exit(1);
                    }
                },
                None => {
                    tracing::warn!("no webauthn config — running in permissive dev mode (all routes unauthenticated)");
                    None
                }
            };

            let consent_timeout_secs = config
                .webauthn
                .as_ref()
                .map(|c| c.consent_timeout_secs)
                .unwrap_or(60);
            let consent = consent_ws::ConsentRegistry::new(consent_timeout_secs);

            if let Some(auth) = &auth {
                let consent_hook = consent.clone();
                auth.install_revocation_hook(std::sync::Arc::new(move |sid| {
                    let c = consent_hook.clone();
                    tokio::spawn(async move {
                        c.on_session_revoked(&sid).await;
                    });
                }))
                .await;
            }

            let state = ControlState {
                config: config.clone(),
                admission: Arc::new(Mutex::new(admission::AdmissionController::new())),
                placement: Arc::new(Mutex::new(placement::PlacementController::new())),
                signing_key: Arc::new(signing_key),
                auth,
                consent,
                exec_hosts: Arc::new(Mutex::new(std::collections::HashMap::new())),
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
