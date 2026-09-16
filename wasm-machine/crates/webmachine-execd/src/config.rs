//! Execution host configuration.

use std::path::Path;

/// Precompile-policy posture. Retained for wire-compat with existing
/// TOML files even though the embedded backend that consumed the knob
/// was removed alongside the webauthn broker crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrecompilePolicy {
    Soft,
    HardFallback,
    HardRefuse,
}

impl PrecompilePolicy {
    /// Case-insensitive parse from a wire string.  Accepts both the
    /// TOML/JSON kebab-case forms and the `HARD_FALLBACK` /
    /// `HARDFALLBACK` shapes an operator might type into a systemd
    /// unit env-var.
    pub fn parse_ci(s: &str) -> Option<Self> {
        let normalized: String = s
            .chars()
            .filter(|c| !matches!(c, '-' | '_' | ' '))
            .flat_map(|c| c.to_lowercase())
            .collect();
        match normalized.as_str() {
            "soft" => Some(Self::Soft),
            "hardfallback" => Some(Self::HardFallback),
            "hardrefuse" => Some(Self::HardRefuse),
            _ => None,
        }
    }
}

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
    /// Shared bearer secret this execd historically presented to
    /// controld for the deleted `/v1/consent/request` endpoint. Kept in
    /// the config surface so existing TOML deployments still parse;
    /// unused by the code path today.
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
    /// Phase 3 Stage 2 — the `[execution]` block.
    ///
    /// Backend-selection + isolation knobs.  Baked as a nested struct
    /// (not flattened) so operators can put the whole block in one
    /// TOML table:
    ///
    /// ```toml
    /// [execution]
    /// mode = "embedded"
    /// cell_memory_max_bytes = 268435456
    /// ```
    #[serde(default)]
    pub execution: ExecutionConfig,
}

/// The `[execution]` block on `ExecConfig`.
///
/// Panic-shutdown policy + capacity knobs. Historical embedded-backend
/// fields (`mode`, `cell_memory_max_bytes`, `cell_wall_deadline_secs`,
/// `epoch_tick_ms`, `precompile_policy`) survive in the wire schema so
/// existing TOML files still parse; they no longer drive behavior.
///
/// # Env var overrides
///
/// [`load_config`] applies the following overrides after TOML load:
///
/// ```text
///   WEBMACHINE_EXEC_MODE                    → execution.mode
///   WEBMACHINE_CELL_MEMORY_MAX              → execution.cell_memory_max_bytes
///   WEBMACHINE_CELL_WALL_DEADLINE_SECS      → execution.cell_wall_deadline_secs
///   WEBMACHINE_EPOCH_TICK_MS                → execution.epoch_tick_ms
///   WEBMACHINE_PANIC_SHUTDOWN_THRESHOLD     → execution.panic_shutdown_threshold
///   WEBMACHINE_PANIC_SHUTDOWN_WINDOW        → execution.panic_shutdown_window_secs
///   WEBMACHINE_DEBUG_ENDPOINT               → execution.debug_endpoint ("1"/"true"/"on")
///   WEBMACHINE_AGGREGATE_RSS_SOFT_LIMIT     → execution.aggregate_rss_soft_limit_bytes
///   WEBMACHINE_PRECOMPILE_POLICY            → execution.precompile_policy ("soft"|"hard-fallback"|"hard-refuse", case-insensitive)
/// ```
///
/// Systemd unit files can set them without editing TOML.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct ExecutionConfig {
    /// `"subprocess"` (default) or `"embedded"`.  See struct-level doc.
    #[serde(default = "default_execution_mode")]
    pub mode: String,
    /// Per-cell linear-memory cap in bytes. Default 128 MiB. No longer
    /// enforced by the code after the embedded backend was removed.
    #[serde(default = "default_cell_memory_max")]
    pub cell_memory_max_bytes: u64,
    /// Wall-clock deadline for a single cell run, in seconds.  Default
    /// 1800 (30 minutes).  Stage 3 wires the outer
    /// `tokio::time::timeout`.
    #[serde(default = "default_cell_wall_deadline")]
    pub cell_wall_deadline_secs: u64,
    /// Cadence of the shared epoch-bumper task, in milliseconds.
    /// Default 100 ms — bounds cooperative-yield latency to one tick
    /// without spending measurable CPU on the bump itself.
    #[serde(default = "default_epoch_tick_ms")]
    pub epoch_tick_ms: u64,
    /// Panic-shutdown policy: after this many Rust panics in
    /// `panic_shutdown_window_secs`, log at error, drain, and
    /// `std::process::exit(75)` (EX_TEMPFAIL — systemd/supervisor
    /// restarts).  Default 3.
    #[serde(default = "default_panic_shutdown_threshold")]
    pub panic_shutdown_threshold: u32,
    /// Sliding-window duration for `panic_shutdown_threshold`, in
    /// seconds.  Default 60.
    #[serde(default = "default_panic_shutdown_window")]
    pub panic_shutdown_window_secs: u64,
    /// Expose `GET /v1/cells/{id}/debug`.  Authenticated via the
    /// existing `execd_auth_token` — no separate operator token.  Off
    /// by default in prod.
    #[serde(default)]
    pub debug_endpoint: bool,
    /// Aggregate-RSS soft-limit for the execd process, in bytes.  When
    /// [`CellManager::prepare`] runs, if the execd's own process RSS
    /// (via `sysinfo`) is above this threshold, admission returns a
    /// structured `capacity exceeded` error.  Existing cells keep
    /// running.  A value of `0` disables the watchdog.  Default:
    /// 4 GiB.  See phase3-isolation-design "per_cell_resource_isolation".
    #[serde(default = "default_aggregate_rss_soft_limit")]
    pub aggregate_rss_soft_limit_bytes: u64,
    /// Phase 4 precompile posture for the embedded backend.  See
    /// [`PrecompilePolicy`] for the modes.  Default is `Soft` for
    /// backward compat; a flip-day commit changes this to
    /// `HardFallback` (user decision) once fleet-wide artifact-warming
    /// is automatic.
    ///
    /// PHASE 4 TODO: advertise this on the `/v1/hosts/register`
    /// capability descriptor so controld's placement can route
    /// embedded-only work to hosts whose precompile-policy matches.
    /// Deferred for a follow-up once `HostCapacity` grows a
    /// `runtime_capabilities` field.
    #[serde(default = "default_precompile_policy")]
    pub precompile_policy: PrecompilePolicy,
}

fn default_listen() -> String { "127.0.0.1:9091".into() }
fn default_data_dir() -> String {
    std::env::var("HOME").map(|h| format!("{}/.webmachine/execd", h))
        .unwrap_or_else(|_| "/var/lib/webmachine/execd".into())
}
fn default_max_cells() -> u32 { 20 }
fn default_component() -> String { "target/wasm32-wasip2/release/v86.wasm".into() }
fn default_runtime() -> String { "wasmtime".into() }

fn default_execution_mode() -> String { "subprocess".into() }
fn default_cell_memory_max() -> u64 { 128 * 1024 * 1024 }
fn default_cell_wall_deadline() -> u64 { 1800 }
fn default_epoch_tick_ms() -> u64 { 100 }
fn default_panic_shutdown_threshold() -> u32 { 3 }
fn default_panic_shutdown_window() -> u64 { 60 }
fn default_aggregate_rss_soft_limit() -> u64 { 4 * 1024 * 1024 * 1024 }
fn default_precompile_policy() -> PrecompilePolicy { PrecompilePolicy::Soft }

impl Default for ExecutionConfig {
    fn default() -> Self {
        Self {
            mode: default_execution_mode(),
            cell_memory_max_bytes: default_cell_memory_max(),
            cell_wall_deadline_secs: default_cell_wall_deadline(),
            epoch_tick_ms: default_epoch_tick_ms(),
            panic_shutdown_threshold: default_panic_shutdown_threshold(),
            panic_shutdown_window_secs: default_panic_shutdown_window(),
            debug_endpoint: false,
            aggregate_rss_soft_limit_bytes: default_aggregate_rss_soft_limit(),
            precompile_policy: default_precompile_policy(),
        }
    }
}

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
            execution: ExecutionConfig::default(),
        }
    }
}

/// Apply `WEBMACHINE_*` env-var overrides to the `[execution]` block.
///
/// Called from [`load_config`] after TOML-load so operators can pin
/// values in a config file AND override for a specific systemd unit.
/// Best-effort: unparsable values are silently rejected (the default
/// stands) so a typo in the environment doesn't crash execd.
fn apply_execution_env_overrides(exec: &mut ExecutionConfig) {
    if let Ok(v) = std::env::var("WEBMACHINE_EXEC_MODE") {
        exec.mode = v;
    }
    if let Ok(v) = std::env::var("WEBMACHINE_CELL_MEMORY_MAX") {
        if let Ok(n) = v.parse::<u64>() {
            exec.cell_memory_max_bytes = n;
        }
    }
    if let Ok(v) = std::env::var("WEBMACHINE_CELL_WALL_DEADLINE_SECS") {
        if let Ok(n) = v.parse::<u64>() {
            exec.cell_wall_deadline_secs = n;
        }
    }
    if let Ok(v) = std::env::var("WEBMACHINE_EPOCH_TICK_MS") {
        if let Ok(n) = v.parse::<u64>() {
            exec.epoch_tick_ms = n;
        }
    }
    if let Ok(v) = std::env::var("WEBMACHINE_PANIC_SHUTDOWN_THRESHOLD") {
        if let Ok(n) = v.parse::<u32>() {
            exec.panic_shutdown_threshold = n;
        }
    }
    if let Ok(v) = std::env::var("WEBMACHINE_PANIC_SHUTDOWN_WINDOW") {
        if let Ok(n) = v.parse::<u64>() {
            exec.panic_shutdown_window_secs = n;
        }
    }
    if let Ok(v) = std::env::var("WEBMACHINE_DEBUG_ENDPOINT") {
        let v = v.to_ascii_lowercase();
        exec.debug_endpoint = matches!(v.as_str(), "1" | "true" | "on" | "yes");
    }
    if let Ok(v) = std::env::var("WEBMACHINE_AGGREGATE_RSS_SOFT_LIMIT") {
        if let Ok(n) = v.parse::<u64>() {
            exec.aggregate_rss_soft_limit_bytes = n;
        }
    }
    if let Ok(v) = std::env::var("WEBMACHINE_PRECOMPILE_POLICY") {
        if let Some(p) = PrecompilePolicy::parse_ci(&v) {
            exec.precompile_policy = p;
        }
    }
}

pub fn load_config(path: Option<&Path>) -> ExecConfig {
    let mut cfg = if let Some(p) = path {
        if let Ok(s) = std::fs::read_to_string(p) {
            if let Ok(c) = toml::from_str::<ExecConfig>(&s) {
                c
            } else {
                ExecConfig::default()
            }
        } else {
            ExecConfig::default()
        }
    } else {
        ExecConfig::default()
    };
    apply_execution_env_overrides(&mut cfg.execution);
    cfg
}
