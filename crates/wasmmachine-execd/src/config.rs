//! Execution host configuration.

use std::path::Path;

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct ExecConfig {
    pub id: String,
    #[serde(default = "default_listen")]
    pub listen: String,
    #[serde(default = "default_data_dir")]
    pub data_dir: String,
    /// Maximum concurrent cells.
    #[serde(default = "default_max_cells")]
    pub max_cells: u32,
    /// Path to the v86 WASM component.
    #[serde(default = "default_component")]
    pub component_path: String,
    /// Control plane endpoint (for registration).
    #[serde(default)]
    pub controld_endpoint: Option<String>,
}

fn default_listen() -> String { "127.0.0.1:9091".into() }
fn default_data_dir() -> String {
    std::env::var("HOME").map(|h| format!("{}/.wasmmachine/execd", h))
        .unwrap_or_else(|_| "/var/lib/wasmmachine/execd".into())
}
fn default_max_cells() -> u32 { 20 }
fn default_component() -> String { "target/wasm32-wasip2/release/v86.wasm".into() }

impl Default for ExecConfig {
    fn default() -> Self {
        Self {
            id: format!("exec-{}", &uuid::Uuid::new_v4().to_string()[..8]),
            listen: default_listen(),
            data_dir: default_data_dir(),
            max_cells: default_max_cells(),
            component_path: default_component(),
            controld_endpoint: None,
        }
    }
}

pub fn load_config(path: Option<&Path>) -> ExecConfig {
    if let Some(p) = path {
        if let Ok(s) = std::fs::read_to_string(p) {
            if let Ok(c) = toml::from_str(&s) { return c; }
        }
    }
    ExecConfig::default()
}
