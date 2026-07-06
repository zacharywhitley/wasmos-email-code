//! webmachine-execd — multi-tenant execution host.
//!
//! Thin binary entrypoint on top of the `webmachine_execd` library.
//! See `src/lib.rs` for the module structure.

use clap::Parser;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use webmachine_execd::{api, cache, cell, config, ExecState};
use webmachine_runtime::start_epoch_bumper;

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

            // Phase 3 Stage 3 — start the shared epoch-bumper task.
            // ONE bumper per execd, holds a wasmtime::EngineWeak so it
            // exits on either shutdown-token cancel OR the last Engine
            // strong ref being dropped.  See webmachine_runtime::epoch
            // for the lifecycle contract.  We hold the JoinHandle in
            // the async main scope so a graceful ctrl-c (Phase 4 will
            // wire signal handling) can .cancel() the token and .await
            // the handle before exiting.
            let shutdown = CancellationToken::new();
            let epoch_handle = if let Some(runtime) = manager.runtime() {
                let tick = Duration::from_millis(config.execution.epoch_tick_ms);
                let engine = runtime.engine().clone();
                tracing::info!(
                    tick_ms = config.execution.epoch_tick_ms,
                    "starting shared epoch bumper",
                );
                Some(start_epoch_bumper(engine, tick, shutdown.clone()))
            } else {
                tracing::warn!(
                    "embedded runtime unavailable; skipping epoch bumper (all cells will fall back to subprocess mode)"
                );
                None
            };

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

            // Graceful shutdown — cancel the epoch bumper token and
            // await the JoinHandle so the ticker task exits before we
            // return from main.  Unreachable in practice today (axum
            // serves forever), but wires the plumbing so a future
            // signal handler on `axum::serve(..).with_graceful_shutdown(..)`
            // has an obvious integration point.
            shutdown.cancel();
            if let Some(handle) = epoch_handle {
                let _ = handle.await;
            }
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

#[cfg(test)]
mod http_tests {
    use super::*;

    /// Interactive REPL through the FULL execd HTTP path: POST prepare
    /// (auto start) -> POST input -> GET output (the cell stream
    /// protocol).  Opt-in.
    #[tokio::test]
    #[ignore]
    async fn http_interactive_repl() {
        let shell = std::env::var("EXECD_PTY_SHELL").expect("set EXECD_PTY_SHELL");
        let mut config = config::ExecConfig::default();
        config.runtime = "ducklink".into();
        config.runtime_path = std::env::var("EXECD_PTY_DUCKLINK").ok();
        config.component_path = shell;
        config.extensions_dir = std::env::var("EXECD_PTY_EXTDIR").ok();
        config.interactive = true;
        config.listen = "127.0.0.1:0".into();

        let cache = Arc::new(cache::ArtifactCache::new(
            std::path::PathBuf::from(&config.data_dir).join("cache"),
        ));
        let cell_manager = Arc::new(Mutex::new(cell::CellManager::new(config.clone(), cache.clone())));
        let state = ExecState { config: config.clone(), cell_manager, cache };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = api::router(state);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });

        let base = format!("http://{}", addr);
        let http = reqwest::Client::new();

        // POST prepare — controld-shaped ExecutionRequest (auto-starts the cell).
        let req = serde_json::json!({
            "machine_id": "m-http",
            "machine_spec_digest": "blake3:0",
            "spec": {
                "schema_version": "1.0",
                "name": "duckdb-http",
                "capability_profile": {
                    "trust_mode": "strict",
                    "filesystem": true, "network": false,
                    "compute": false, "repository": false,
                    "memory_bytes": 67108864u64, "cpus": 1
                },
                "kernel_ref": { "digest": "", "size": 0, "media_type": "application/wasm" }
            },
            "admitted_artifacts": [],
            "capabilities": {},
            "runtime_backend": "wasmtime",
            "resource_limits": { "memory_bytes": 268435456u64, "cpus": 1.0, "disk_bytes": 1073741824u64 }
        });
        let prep: serde_json::Value = http.post(format!("{}/v1/cells/prepare", base))
            .json(&req).send().await.unwrap().json().await.unwrap();
        let cell_id = prep["started"]["cell_id"].as_str()
            .or_else(|| prep["prepared"]["cell_id"].as_str())
            .expect("cell_id in prepare response").to_string();

        // GET output poller.
        let fetch = |id: String| {
            let http = http.clone();
            let base = base.clone();
            async move {
                let r = http.get(format!("{}/v1/cells/{}/output?from=0", base, id))
                    .send().await.unwrap();
                let exit = r.headers().get("X-Cell-Exit")
                    .and_then(|v| v.to_str().ok()).map(|s| s.to_string());
                let body = r.bytes().await.unwrap();
                (String::from_utf8_lossy(&body).to_string(), exit)
            }
        };
        let wait = |id: &str, needle: &'static str, secs: u64| {
            let id = id.to_string();
            let fetch = &fetch;
            async move {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
                loop {
                    let (s, _) = fetch(id.clone()).await;
                    if s.contains(needle) { return s; }
                    assert!(std::time::Instant::now() < deadline, "timeout waiting for {:?}:\n{}", needle, s);
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
            }
        };

        wait(&cell_id, "D ", 120).await;
        http.post(format!("{}/v1/cells/{}/input", base, cell_id))
            .body("SELECT 42 AS answer;\n").send().await.unwrap();
        let out = wait(&cell_id, "42", 60).await;
        assert!(out.contains("answer"));

        http.post(format!("{}/v1/cells/{}/input", base, cell_id))
            .body(".quit\n").send().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let (final_out, exit) = fetch(cell_id.clone()).await;
        println!("\n===== INTERACTIVE SESSION (pty through full execd HTTP path) =====\n{}\n===== X-Cell-Exit={:?} =====",
            final_out, exit);
    }
}
