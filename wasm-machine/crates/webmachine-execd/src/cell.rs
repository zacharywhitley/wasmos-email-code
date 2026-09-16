//! Cell manager — manages a pool of execution cells on this host.
//!
//! Each cell is one isolated machine instance. One execd hosts many
//! cells. Every cell owns a `Box<dyn CellBackend>` — currently the
//! subprocess backend (spawns `wasmtime run` / `ducklink run-tool`).
//! The embedded wasmtime backend that previously depended on the
//! webauthn broker crate was removed along with the broker stack.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use webmachine_types::execution::*;

use crate::backend::CellBackend;
use crate::backend::subprocess::SubprocessBackend;
use crate::backend::wasm::WasmBackend;
use crate::cache::ArtifactCache;
use crate::config::ExecConfig;

/// How the panic-shutdown watchdog exits the process on threshold
/// breach. Real production uses `std::process::exit`; tests substitute
/// a callback so they don't actually kill the test harness.
pub type PanicShutdownExit = Arc<dyn Fn(i32) + Send + Sync>;

/// Sliding-window panic tracker for the panic-shutdown watchdog.
pub struct PanicTracker {
    threshold: u32,
    window: Duration,
    events: Mutex<VecDeque<Instant>>,
    exit_fn: PanicShutdownExit,
}

impl PanicTracker {
    pub fn new(threshold: u32, window: Duration, exit_fn: PanicShutdownExit) -> Self {
        Self {
            threshold,
            window,
            events: Mutex::new(VecDeque::new()),
            exit_fn,
        }
    }

    pub fn default_exit_fn() -> PanicShutdownExit {
        Arc::new(|code: i32| {
            #[allow(clippy::exit)]
            std::process::exit(code);
        })
    }

    pub fn record(&self, at: Instant) -> bool {
        let mut events = self.events.lock();
        let cutoff = at.checked_sub(self.window).unwrap_or(at);
        while let Some(&front) = events.front() {
            if front < cutoff {
                events.pop_front();
            } else {
                break;
            }
        }
        events.push_back(at);
        events.len() as u32 >= self.threshold
    }

    pub fn threshold(&self) -> u32 { self.threshold }
    pub fn window(&self) -> Duration { self.window }
    pub fn trigger(&self) { (self.exit_fn)(75); }
}

/// A running execution cell.
pub struct Cell {
    pub info: CellInfo,
    pub started_at: std::time::Instant,
    /// True when launched with an interactive pty (cooked-mode REPL);
    /// false for the batch capture path.
    pub interactive: bool,
    /// Session id of the principal who admitted this cell — propagated
    /// on `ExecutionRequest.caller_session_id`. `None` in dev mode.
    pub caller_session_id: Option<String>,
    /// The per-cell backend — currently subprocess only.
    pub backend: Box<dyn CellBackend>,
}

/// Manages the pool of execution cells.
pub struct CellManager {
    cells: HashMap<String, Cell>,
    config: ExecConfig,
    cache: Arc<ArtifactCache>,
    next_id: u32,
    pub(crate) panic_tracker: Arc<PanicTracker>,
    shutdown_in_progress: Arc<Mutex<bool>>,
}

impl CellManager {
    pub fn new(config: ExecConfig, cache: Arc<ArtifactCache>) -> Self {
        Self::new_with_panic_exit(config, cache, PanicTracker::default_exit_fn())
    }

    pub fn new_with_panic_exit(
        config: ExecConfig,
        cache: Arc<ArtifactCache>,
        panic_exit: PanicShutdownExit,
    ) -> Self {
        let _ = std::fs::create_dir_all(&config.data_dir);

        let panic_tracker = Arc::new(PanicTracker::new(
            config.execution.panic_shutdown_threshold,
            Duration::from_secs(config.execution.panic_shutdown_window_secs),
            panic_exit,
        ));

        Self {
            cells: HashMap::new(),
            config,
            cache,
            next_id: 1,
            panic_tracker,
            shutdown_in_progress: Arc::new(Mutex::new(false)),
        }
    }

    fn current_process_rss_bytes(&self) -> u64 {
        use sysinfo::{Pid, ProcessesToUpdate, System};
        let mut sys = System::new();
        let pid = Pid::from_u32(std::process::id());
        sys.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
        sys.process(pid).map(|p| p.memory()).unwrap_or(0)
    }

    /// Build the appropriate backend and prepare it for this request.
    ///
    /// `execution.mode = "embedded"` selects the in-process wasmtime path
    /// backed by `host:wasmtime`. Anything else (default `"subprocess"`)
    /// spawns `wasmtime run` / `ducklink run-tool` as before. The mode is
    /// a daemon-wide config knob, not a per-request field — every cell
    /// on a given execd shares its execution backend.
    async fn build_and_prepare_backend(
        &self,
        req: &ExecutionRequest,
    ) -> Result<Box<dyn CellBackend>, String> {
        let mut b: Box<dyn CellBackend> = match self.config.execution.mode.as_str() {
            "embedded" => Box::new(
                WasmBackend::new(self.config.clone(), self.cache.clone())
                    .map_err(|e| format!("build embedded wasm backend: {e:#}"))?,
            ),
            _ => Box::new(SubprocessBackend::new(self.config.clone())),
        };
        b.prepare(req).await?;
        Ok(b)
    }

    pub async fn prepare(&mut self, req: &ExecutionRequest) -> Result<PreparedCell, String> {
        if self.cells.len() as u32 >= self.config.max_cells {
            return Err(format!(
                "cell limit reached ({}/{})",
                self.cells.len(),
                self.config.max_cells,
            ));
        }

        let soft_limit = self.config.execution.aggregate_rss_soft_limit_bytes;
        if soft_limit > 0 {
            let rss = self.current_process_rss_bytes();
            if rss > soft_limit {
                return Err(format!(
                    "capacity exceeded: execd RSS {} bytes above soft limit {} bytes",
                    rss, soft_limit
                ));
            }
        }

        let cell_id = format!("cell-{:04}", self.next_id);
        self.next_id += 1;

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
            stop_reason: None,
        };

        let backend = self.build_and_prepare_backend(req).await?;

        self.cells.insert(cell_id.clone(), Cell {
            info: info.clone(),
            started_at: std::time::Instant::now(),
            interactive: self.config.interactive,
            caller_session_id: req.caller_session_id.clone(),
            backend,
        });

        tracing::info!(
            cell = %cell_id, machine = %req.machine_id,
            "cell prepared ({} artifacts, {} missing)",
            req.admitted_artifacts.len(), missing,
        );

        Ok(PreparedCell {
            cell_id,
            machine_id: req.machine_id.clone(),
            materialized_artifacts: req.admitted_artifacts.len() as u32 - missing,
            materialized_bytes: req.admitted_artifacts.iter().map(|a| a.size).sum(),
        })
    }

    pub async fn start(&mut self, cell_id: &str) -> Result<StartedCell, String> {
        let cell = self.cells.get_mut(cell_id)
            .ok_or_else(|| format!("cell not found: {}", cell_id))?;

        let handle = cell.backend.start().await?;
        cell.info.state = CellState::Running;
        cell.interactive = cell.backend.is_interactive();
        cell.started_at = std::time::Instant::now();

        tracing::info!(
            cell = %cell_id,
            runtime = %handle.runtime_id,
            interactive = cell.interactive,
            "cell started",
        );

        Ok(StartedCell {
            cell_id: cell_id.into(),
            machine_id: cell.info.machine_id.clone(),
            runtime_id: handle.runtime_id,
        })
    }

    pub async fn stop(&mut self, cell_id: &str) -> Result<(), String> {
        let cell = self.cells.get_mut(cell_id)
            .ok_or_else(|| format!("cell not found: {}", cell_id))?;
        cell.backend.stop().await?;
        cell.info.state = CellState::Stopped;
        tracing::info!(cell = %cell_id, "cell stopped");
        Ok(())
    }

    pub fn write_input(&self, cell_id: &str, data: &[u8]) -> Result<usize, String> {
        let cell = self.cells.get(cell_id)
            .ok_or_else(|| format!("cell not found: {}", cell_id))?;
        cell.backend.write_input(data)
    }

    pub fn read_output(&self, cell_id: &str, from: usize) -> Result<(Vec<u8>, usize), String> {
        let cell = self.cells.get(cell_id)
            .ok_or_else(|| format!("cell not found: {}", cell_id))?;
        cell.backend.read_output(from)
    }

    pub fn poll_exit(&mut self, cell_id: &str) -> Option<i32> {
        let cell = self.cells.get_mut(cell_id)?;
        let code = cell.backend.poll_exit();
        if code.is_some() {
            cell.info.state = CellState::Stopped;
        }
        code
    }

    pub async fn pause(&mut self, cell_id: &str) -> Result<(), String> {
        let cell = self.cells.get_mut(cell_id)
            .ok_or_else(|| format!("cell not found: {}", cell_id))?;
        cell.info.state = CellState::Paused;
        Ok(())
    }

    pub async fn resume(&mut self, cell_id: &str) -> Result<(), String> {
        let cell = self.cells.get_mut(cell_id)
            .ok_or_else(|| format!("cell not found: {}", cell_id))?;
        cell.info.state = CellState::Running;
        Ok(())
    }

    pub fn get(&self, cell_id: &str) -> Option<CellInfo> {
        self.cells.get(cell_id).map(|c| {
            let mut info = c.info.clone();
            if info.state == CellState::Running {
                info.uptime_secs = Some(c.started_at.elapsed().as_secs());
            }
            if let Some(reason) = c.backend.stop_reason() {
                info.stop_reason = Some(reason);
            }
            info
        })
    }

    pub fn list(&self) -> Vec<CellInfo> {
        self.cells.values().map(|c| {
            let mut info = c.info.clone();
            if info.state == CellState::Running {
                info.uptime_secs = Some(c.started_at.elapsed().as_secs());
            }
            if let Some(reason) = c.backend.stop_reason() {
                info.stop_reason = Some(reason);
            }
            info
        }).collect()
    }

    pub fn shutdown_in_progress(&self) -> bool {
        *self.shutdown_in_progress.lock()
    }

    pub fn panic_tracker(&self) -> Arc<PanicTracker> {
        self.panic_tracker.clone()
    }

    #[doc(hidden)]
    pub fn __set_aggregate_rss_soft_limit_bytes(&mut self, bytes: u64) {
        self.config.execution.aggregate_rss_soft_limit_bytes = bytes;
    }

    #[doc(hidden)]
    pub fn __current_process_rss_bytes(&self) -> u64 {
        self.current_process_rss_bytes()
    }

    pub fn debug(&self, cell_id: &str, backtrace: bool) -> Option<serde_json::Value> {
        let cell = self.cells.get(cell_id)?;
        let mut info = cell.info.clone();
        if info.state == CellState::Running {
            info.uptime_secs = Some(cell.started_at.elapsed().as_secs());
        }
        if let Some(reason) = cell.backend.stop_reason() {
            info.stop_reason = Some(reason);
        }
        let backend = cell.backend.debug_info(backtrace);
        Some(serde_json::json!({
            "cell": info,
            "interactive": cell.interactive,
            "caller_session_id": cell.caller_session_id,
            "backend_detail": backend,
        }))
    }

    pub fn capacity(&self) -> HostCapacity {
        HostCapacity {
            host_id: self.config.id.clone(),
            active_cells: self.cells.values().filter(|c| c.info.state == CellState::Running).count() as u32,
            max_cells: self.config.max_cells,
            available_memory_bytes: 8 * 1024 * 1024 * 1024,
            available_disk_bytes: 100 * 1024 * 1024 * 1024,
            available_cpus: 4.0,
            supported_backends: vec![RuntimeBackend::Wasmtime],
            cached_artifacts: Vec::new(),
        }
    }
}
