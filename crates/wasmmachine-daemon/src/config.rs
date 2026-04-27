//! Daemon configuration (TOML).

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct DaemonConfig {
    pub daemon: DaemonSection,
    #[serde(default)]
    pub wireguard: Option<WireguardSection>,
    #[serde(default)]
    pub peers: Vec<PeerSection>,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct DaemonSection {
    pub id: String,
    #[serde(default = "default_listen")]
    pub listen: String,
    #[serde(default = "default_data_dir")]
    pub data_dir: String,
    /// Path to the v86 WASM component
    #[serde(default = "default_component_path")]
    pub component_path: String,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct WireguardSection {
    #[serde(default)]
    pub enabled: bool,
    pub private_key_ref: String,
    #[serde(default = "default_wg_port")]
    pub listen_port: u16,
    pub address: String,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct PeerSection {
    pub id: String,
    pub public_key: String,
    #[serde(default)]
    pub allowed_ips: Vec<String>,
    pub endpoint: Option<String>,
    #[serde(default)]
    pub persistent_keepalive: u16,
}

fn default_listen() -> String { "127.0.0.1:9090".into() }
fn default_data_dir() -> String {
    dirs_data_dir().unwrap_or_else(|| "/var/lib/wasmmachine".into())
}
fn default_component_path() -> String { "target/wasm32-wasip2/release/v86.wasm".into() }
fn default_wg_port() -> u16 { 51820 }

fn dirs_data_dir() -> Option<String> {
    let home = std::env::var("HOME").ok()?;
    Some(format!("{}/.wasmmachine", home))
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            daemon: DaemonSection {
                id: format!("wm-{}", &uuid::Uuid::new_v4().to_string()[..8]),
                listen: default_listen(),
                data_dir: default_data_dir(),
                component_path: default_component_path(),
            },
            wireguard: None,
            peers: Vec::new(),
        }
    }
}

/// Load config from the given path, or search standard locations.
pub fn load_config(explicit_path: Option<&Path>) -> DaemonConfig {
    let paths: Vec<PathBuf> = if let Some(p) = explicit_path {
        vec![p.to_path_buf()]
    } else if let Ok(p) = std::env::var("WASMMACHINE_CONFIG") {
        vec![PathBuf::from(p)]
    } else {
        let mut candidates = Vec::new();
        if let Ok(home) = std::env::var("HOME") {
            candidates.push(PathBuf::from(format!("{}/.wasmmachine/config.toml", home)));
        }
        candidates.push(PathBuf::from("/etc/wasmmachine/config.toml"));
        candidates
    };

    for path in &paths {
        if let Ok(content) = std::fs::read_to_string(path) {
            match toml::from_str(&content) {
                Ok(config) => {
                    tracing::info!("loaded config from {}", path.display());
                    return config;
                }
                Err(e) => {
                    tracing::warn!("failed to parse {}: {}", path.display(), e);
                }
            }
        }
    }

    tracing::info!("no config found, using defaults");
    DaemonConfig::default()
}
