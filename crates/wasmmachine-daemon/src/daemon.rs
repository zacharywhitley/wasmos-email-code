//! Daemon runtime — startup, shared state, shutdown.

use std::sync::Arc;
use tokio::sync::Mutex;

use crate::config::DaemonConfig;
use crate::machine::MachineManager;
use crate::cache::DaemonCache;
use crate::peers::PeerRegistry;
use crate::transport::TransportHandler;

/// Shared daemon state accessible from all handlers.
#[derive(Clone)]
pub struct DaemonState {
    pub config: DaemonConfig,
    pub manager: Arc<Mutex<MachineManager>>,
    pub cache: Arc<DaemonCache>,
    pub peers: Arc<Mutex<PeerRegistry>>,
    pub transport: Arc<TransportHandler>,
}

/// Run the daemon.
pub async fn run(config: DaemonConfig) {
    tracing::info!(
        daemon_id = %config.daemon.id,
        listen = %config.daemon.listen,
        data_dir = %config.daemon.data_dir,
        "starting wasmmachine daemon",
    );

    // Ensure data directory exists
    let data_dir = std::path::PathBuf::from(&config.daemon.data_dir);
    std::fs::create_dir_all(&data_dir).expect("cannot create data directory");

    // Initialize subsystems
    let cache = Arc::new(DaemonCache::new(data_dir.join("cache")));
    let manager = Arc::new(Mutex::new(MachineManager::new(
        config.clone(),
        cache.clone(),
    )));
    let peers = Arc::new(Mutex::new(PeerRegistry::new(
        data_dir.join("peers.json"),
        &config.peers,
    )));
    let transport = Arc::new(TransportHandler::new(
        cache.clone(),
        config.daemon.id.clone(),
    ));

    let state = DaemonState {
        config: config.clone(),
        manager,
        cache,
        peers,
        transport,
    };

    // Start WireGuard if configured
    if let Some(ref wg) = config.wireguard {
        if wg.enabled {
            let wg_config = wg.clone();
            let wg_peers = config.peers.clone();
            tokio::spawn(async move {
                crate::wireguard::run_wireguard(wg_config, wg_peers).await;
            });
        }
    }

    // Start HTTP API
    let app = crate::api::router(state);
    let listener = tokio::net::TcpListener::bind(&config.daemon.listen)
        .await
        .expect("cannot bind listen address");

    tracing::info!("daemon listening on {}", config.daemon.listen);

    axum::serve(listener, app)
        .await
        .expect("server error");
}
