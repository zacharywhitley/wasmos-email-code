//! Control plane configuration.

use std::path::Path;

use passkey_server::PasskeyConfig;

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct ControlConfig {
    pub id: String,
    #[serde(default = "default_listen")]
    pub listen: String,
    #[serde(default)]
    pub data_dir: String,
    /// Execution hosts this controld can schedule to.
    #[serde(default)]
    pub exec_hosts: Vec<ExecHostConfig>,
    /// Passkey relying-party configuration. When omitted, auth is
    /// disabled (dev mode) and all gated routes yield a synthetic `dev`
    /// principal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passkey: Option<PasskeyConfig>,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct ExecHostConfig {
    pub id: String,
    pub endpoint: String,
    #[serde(default)]
    pub max_cells: u32,
}

fn default_listen() -> String { "127.0.0.1:9090".into() }

impl Default for ControlConfig {
    fn default() -> Self {
        Self {
            id: format!("ctrl-{}", &uuid::Uuid::new_v4().to_string()[..8]),
            listen: default_listen(),
            data_dir: String::new(),
            exec_hosts: Vec::new(),
            passkey: None,
        }
    }
}

pub fn load_config(path: Option<&Path>) -> ControlConfig {
    if let Some(p) = path {
        if let Ok(s) = std::fs::read_to_string(p) {
            if let Ok(c) = toml::from_str(&s) { return c; }
        }
    }
    if let Ok(s) = std::env::var("WEBMACHINE_CONTROLD_CONFIG") {
        if let Ok(c) = toml::from_str(&std::fs::read_to_string(s).unwrap_or_default()) { return c; }
    }
    ControlConfig::default()
}
