//! Wasmtime subprocess runner.

use std::path::PathBuf;
use tokio::process::{Child, Command};

/// Manages spawning wasmtime as a subprocess to run v86 WASM components.
pub struct WasmtimeRunner {
    component_path: PathBuf,
    wasmtime_path: String,
}

impl WasmtimeRunner {
    pub fn new(component_path: &str) -> Self {
        Self {
            component_path: PathBuf::from(component_path),
            wasmtime_path: std::env::var("WASMTIME_PATH")
                .unwrap_or_else(|_| "wasmtime".into()),
        }
    }

    /// Spawn a wasmtime process with the given environment variables.
    pub async fn spawn(&self, env_vars: &[(String, String)]) -> Result<Child, String> {
        let mut cmd = Command::new(&self.wasmtime_path);
        cmd.arg("run")
            .arg("-S").arg("http")
            .arg("-S").arg("inherit-network")
            .arg("--dir").arg(".::/");

        for (key, value) in env_vars {
            cmd.arg("--env").arg(format!("{}={}", key, value));
        }

        cmd.arg(&self.component_path);

        cmd.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        cmd.spawn().map_err(|e| format!("failed to spawn wasmtime: {}", e))
    }
}
