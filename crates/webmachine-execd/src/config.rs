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
    /// Runtime used to launch the cli-tool component. "wasmtime" (default) spawns
    /// `wasmtime run`; "ducklink" spawns `ducklink run-tool` so that a
    /// `LOAD <name>` inside the tool (e.g. the real DuckDB shell,
    /// examples/tools/duckdb.tool.json) dispatches shell -> ducklink runtime ->
    /// resident componentized extension wasm.
    #[serde(default = "default_runtime")]
    pub runtime: String,
    /// Override the runtime binary path. Falls back to the WASMTIME_PATH /
    /// DUCKLINK_PATH env var, then the bare command name on PATH.
    #[serde(default)]
    pub runtime_path: Option<String>,
    /// For runtime = "ducklink": the directory of componentized extensions that
    /// `LOAD <name>` resolves from (-> <dir>/<name>.wasm).
    #[serde(default)]
    pub extensions_dir: Option<String>,
    /// Control plane endpoint (for registration).
    #[serde(default)]
    pub controld_endpoint: Option<String>,
    /// Shared bearer secret this execd presents to controld for the
    /// `/v1/consent/request` endpoint. Registered with controld at
    /// `/v1/hosts/register` (as `execd_auth_token`). When set together with
    /// `controld_endpoint`, `CellManager` swaps the denying stub
    /// `UserConsentClient` for the real HTTP transport.
    ///
    /// Falls back to the `WEBMACHINE_EXECD_TOKEN` env var; operators can put
    /// it in the TOML instead when config file is more convenient.
    #[serde(default)]
    pub execd_auth_token: Option<String>,
    /// Launch the cli-tool with an interactive pty instead of the batch
    /// `Stdio::piped()` capture path. When true, execd allocates a pty, hands
    /// the slave to the child as stdin/stdout/stderr (cooked line editing), and
    /// bridges the master to the cell stream protocol — so a REPL like the
    /// DuckDB shell reads typed SQL and renders duckbox results interactively.
    /// Plain batch tools leave this false and keep the unchanged capture path.
    #[serde(default)]
    pub interactive: bool,
}

fn default_listen() -> String { "127.0.0.1:9091".into() }
fn default_data_dir() -> String {
    std::env::var("HOME").map(|h| format!("{}/.webmachine/execd", h))
        .unwrap_or_else(|_| "/var/lib/webmachine/execd".into())
}
fn default_max_cells() -> u32 { 20 }
fn default_component() -> String { "target/wasm32-wasip2/release/v86.wasm".into() }
fn default_runtime() -> String { "wasmtime".into() }

impl Default for ExecConfig {
    fn default() -> Self {
        Self {
            id: format!("exec-{}", &uuid::Uuid::new_v4().to_string()[..8]),
            listen: default_listen(),
            data_dir: default_data_dir(),
            max_cells: default_max_cells(),
            component_path: default_component(),
            runtime: default_runtime(),
            runtime_path: None,
            extensions_dir: None,
            controld_endpoint: None,
            execd_auth_token: None,
            interactive: false,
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
