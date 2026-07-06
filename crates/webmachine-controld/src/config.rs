//! Control plane configuration.

use std::path::Path;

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
    /// WebAuthn relying-party configuration. When omitted, auth is disabled
    /// (dev mode) and all machine routes are unauthenticated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webauthn: Option<WebauthnConfig>,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct ExecHostConfig {
    pub id: String,
    pub endpoint: String,
    #[serde(default)]
    pub max_cells: u32,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct WebauthnConfig {
    /// FIDO2 relying-party id — usually the eTLD+1 of the origin.
    pub rp_id: String,
    /// Origin the browser will send in clientDataJSON (e.g. "https://ctrl.example.com").
    pub rp_origin: String,
    #[serde(default = "default_rp_name")]
    pub rp_name: String,
    #[serde(default = "default_session_ttl_secs")]
    pub session_ttl_secs: u64,
    /// UserConsent ceremony timeout (seconds). Time from ConsentPrompt
    /// dispatch to first ConsentApprove/ConsentReject before the guest sees
    /// `WebauthnError::Timeout`. Independent of the WS-level heartbeat.
    #[serde(default = "default_consent_timeout_secs")]
    pub consent_timeout_secs: u64,
}

fn default_listen() -> String { "127.0.0.1:9090".into() }
fn default_rp_name() -> String { "WebMachine".into() }
fn default_session_ttl_secs() -> u64 { 86_400 }
fn default_consent_timeout_secs() -> u64 { 60 }

impl Default for ControlConfig {
    fn default() -> Self {
        Self {
            id: format!("ctrl-{}", &uuid::Uuid::new_v4().to_string()[..8]),
            listen: default_listen(),
            data_dir: String::new(),
            exec_hosts: Vec::new(),
            webauthn: None,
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
