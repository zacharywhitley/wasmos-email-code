//! Cell manager — manages a pool of execution cells on this host.
//!
//! Each cell is one isolated machine instance. One execd hosts many cells.

use std::collections::HashMap;
use std::sync::Arc;
use tokio::process::Child;

use wasmmachine_types::execution::*;
use crate::cache::ArtifactCache;
use crate::config::ExecConfig;

/// A running execution cell.
pub struct Cell {
    pub info: CellInfo,
    /// The wasmtime subprocess.
    pub child: Option<Child>,
    /// When this cell started.
    pub started_at: std::time::Instant,
}

/// Manages the pool of execution cells.
pub struct CellManager {
    cells: HashMap<String, Cell>,
    config: ExecConfig,
    cache: Arc<ArtifactCache>,
    next_id: u32,
}

impl CellManager {
    pub fn new(config: ExecConfig, cache: Arc<ArtifactCache>) -> Self {
        let _ = std::fs::create_dir_all(&config.data_dir);
        Self {
            cells: HashMap::new(),
            config,
            cache,
            next_id: 1,
        }
    }

    /// Prepare a cell from an execution request (materialize artifacts).
    pub async fn prepare(&mut self, req: &ExecutionRequest) -> Result<PreparedCell, String> {
        if self.cells.len() as u32 >= self.config.max_cells {
            return Err(format!("cell limit reached ({}/{})", self.cells.len(), self.config.max_cells));
        }

        let cell_id = format!("cell-{:04}", self.next_id);
        self.next_id += 1;

        // Verify admitted artifacts are in cache
        let mut missing = 0u32;
        for artifact in &req.admitted_artifacts {
            if !self.cache.has(&artifact.digest) {
                missing += 1;
            }
        }

        let info = CellInfo {
            cell_id: cell_id.clone(),
            machine_id: req.machine_id.clone(),
            name: req.spec.name.clone(),
            state: CellState::Preparing,
            resources: CellResourceUsage::default(),
            uptime_secs: None,
        };

        self.cells.insert(cell_id.clone(), Cell {
            info: info.clone(),
            child: None,
            started_at: std::time::Instant::now(),
        });

        tracing::info!(cell = %cell_id, machine = %req.machine_id, "cell prepared ({} artifacts, {} missing)", req.admitted_artifacts.len(), missing);

        Ok(PreparedCell {
            cell_id,
            machine_id: req.machine_id.clone(),
            materialized_artifacts: req.admitted_artifacts.len() as u32 - missing,
            materialized_bytes: req.admitted_artifacts.iter().map(|a| a.size).sum(),
        })
    }

    /// Start a prepared cell (spawn wasmtime).
    pub async fn start(&mut self, cell_id: &str) -> Result<StartedCell, String> {
        let cell = self.cells.get_mut(cell_id)
            .ok_or_else(|| format!("cell not found: {}", cell_id))?;

        // Runtime selection (config.runtime). The duckdb cli-tool runs under
        // "ducklink", so a `LOAD <name>` inside the real DuckDB shell dispatches
        // shell -> ducklink runtime -> resident componentized extension wasm.
        // Everything else runs under plain `wasmtime run`.
        let mut cmd = if self.config.runtime == "ducklink" {
            let bin = self.config.runtime_path.clone()
                .or_else(|| std::env::var("DUCKLINK_PATH").ok())
                .unwrap_or_else(|| "ducklink".into());
            let mut c = tokio::process::Command::new(bin);
            c.arg("run-tool").arg(&self.config.component_path);
            if let Some(dir) = &self.config.extensions_dir {
                c.arg("--extensions-dir").arg(dir);
            }
            c
        } else {
            let mut c = tokio::process::Command::new(
                self.config.runtime_path.clone()
                    .or_else(|| std::env::var("WASMTIME_PATH").ok())
                    .unwrap_or_else(|| "wasmtime".into())
            );
            c.arg("run")
                // Enable the standardized wasm exception-handling proposal. cli-tool
                // components built from C/C++ with -fwasm-exceptions (e.g. the real
                // DuckDB shell, examples/tools/duckdb.tool.json) use try_table/throw_ref
                // and otherwise fail to even parse ("exception refs not supported
                // without the exception handling feature"). Permissive: modules that
                // don't use exceptions are unaffected.
                .arg("-W").arg("exceptions=y")
                .arg("-S").arg("http")
                .arg("-S").arg("inherit-network")
                .arg("--dir").arg(".::/")
                .arg("--env").arg("V86_MODE=linux")
                .arg(&self.config.component_path);
            c
        };
        cmd.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let child = cmd.spawn().map_err(|e| format!("spawn: {}", e))?;
        let runtime_id = format!("pid-{}", child.id().unwrap_or(0));

        cell.info.state = CellState::Running;
        cell.child = Some(child);
        cell.started_at = std::time::Instant::now();

        tracing::info!(cell = %cell_id, runtime = %runtime_id, "cell started");

        Ok(StartedCell {
            cell_id: cell_id.into(),
            machine_id: cell.info.machine_id.clone(),
            runtime_id,
        })
    }

    /// Stop a cell.
    pub async fn stop(&mut self, cell_id: &str) -> Result<(), String> {
        let cell = self.cells.get_mut(cell_id)
            .ok_or_else(|| format!("cell not found: {}", cell_id))?;

        if let Some(ref mut child) = cell.child {
            let _ = child.kill().await;
        }
        cell.child = None;
        cell.info.state = CellState::Stopped;
        tracing::info!(cell = %cell_id, "cell stopped");
        Ok(())
    }

    /// Pause a cell (for snapshot).
    pub async fn pause(&mut self, cell_id: &str) -> Result<(), String> {
        let cell = self.cells.get_mut(cell_id)
            .ok_or_else(|| format!("cell not found: {}", cell_id))?;
        cell.info.state = CellState::Paused;
        Ok(())
    }

    /// Resume a paused cell.
    pub async fn resume(&mut self, cell_id: &str) -> Result<(), String> {
        let cell = self.cells.get_mut(cell_id)
            .ok_or_else(|| format!("cell not found: {}", cell_id))?;
        cell.info.state = CellState::Running;
        Ok(())
    }

    /// Get cell info.
    pub fn get(&self, cell_id: &str) -> Option<CellInfo> {
        self.cells.get(cell_id).map(|c| {
            let mut info = c.info.clone();
            if info.state == CellState::Running {
                info.uptime_secs = Some(c.started_at.elapsed().as_secs());
            }
            info
        })
    }

    /// List all cells.
    pub fn list(&self) -> Vec<CellInfo> {
        self.cells.values().map(|c| {
            let mut info = c.info.clone();
            if info.state == CellState::Running {
                info.uptime_secs = Some(c.started_at.elapsed().as_secs());
            }
            info
        }).collect()
    }

    /// Report host capacity to controld.
    pub fn capacity(&self) -> HostCapacity {
        HostCapacity {
            host_id: self.config.id.clone(),
            active_cells: self.cells.values().filter(|c| c.info.state == CellState::Running).count() as u32,
            max_cells: self.config.max_cells,
            available_memory_bytes: 8 * 1024 * 1024 * 1024, // TODO: read from system
            available_disk_bytes: 100 * 1024 * 1024 * 1024,
            available_cpus: 4.0,
            supported_backends: vec![RuntimeBackend::Wasmtime],
            cached_artifacts: Vec::new(), // TODO: populate from cache
        }
    }
}
