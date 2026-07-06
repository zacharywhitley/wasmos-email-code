//! Cell manager — manages a pool of execution cells on this host.
//!
//! Each cell is one isolated machine instance. One execd hosts many cells.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::process::Child;

use webmachine_types::execution::*;
use webmachine_webauthn::{
    DeviceKeyBroker, HostWebauthnBroker, MachineWebauthnBroker, UserConsentClient,
    user_consent::DenyingUserConsentClient,
};
use crate::cache::ArtifactCache;
use crate::config::ExecConfig;
use crate::consent_client::HttpUserConsentClient;

/// A running execution cell.
pub struct Cell {
    pub info: CellInfo,
    /// The wasmtime/ducklink subprocess.
    pub child: Option<Child>,
    /// When this cell started.
    pub started_at: std::time::Instant,
    /// True when launched with an interactive pty (cooked-mode REPL), false for
    /// the batch `Stdio::piped()` capture path.
    pub interactive: bool,
    /// Accumulated child output — the bytes the tool writes. For interactive
    /// cells these are pty master reads; for batch cells they are the merged
    /// piped stdout+stderr. The cell stream protocol serves slices of this.
    pub output: Arc<Mutex<Vec<u8>>>,
    /// stdin-delivery channel: the pty master, opened for writing. Client input
    /// (POST /v1/cells/{id}/input) is written here so the REPL reads typed SQL.
    /// `None` for batch cells (no stdin).
    pub stdin: Option<Arc<Mutex<std::fs::File>>>,
    /// Captured exit code once the child has exited.
    pub exit_code: Option<i32>,
    /// Async WebAuthn broker for this cell. Dispatches to DeviceKey (host-held
    /// ed25519, per (machine_id, RP)) or UserConsent (browser via controld,
    /// currently `DenyingUserConsentClient` — HTTP proxy is follow-up work).
    /// Runtime consumption is a wit-bindgen host wiring step yet to land;
    /// today this is constructed so downstream code has a typed handle to
    /// pass into wasmtime once the embedded host runtime is in place.
    pub webauthn: Arc<dyn HostWebauthnBroker>,
    /// Session id of the principal who admitted this cell — propagated on
    /// `ExecutionRequest.caller_session_id`. The future wit-boundary shim
    /// stamps this onto every WebAuthn `AssertRequest.session_id` so the
    /// guest cannot fabricate one. `None` in dev mode.
    pub caller_session_id: Option<String>,
}

/// Manages the pool of execution cells.
pub struct CellManager {
    cells: HashMap<String, Cell>,
    config: ExecConfig,
    cache: Arc<ArtifactCache>,
    next_id: u32,
    /// Shared DeviceKey broker rooted under `{data_dir}/webauthn`. Every cell
    /// with a DeviceKey WebAuthn grant hits this same broker; per-(machine,RP)
    /// isolation is enforced inside the broker's own storage layout.
    device_key: Arc<DeviceKeyBroker>,
    /// UserConsent transport. Real `HttpUserConsentClient` (POST to
    /// controld's `/v1/consent/request`) when both `controld_endpoint` and
    /// an execd shared secret (config or `WEBMACHINE_EXECD_TOKEN` env) are
    /// set; otherwise a `DenyingUserConsentClient` that always returns
    /// `NoLiveBrowser`. Held as `Arc<dyn UserConsentClient>` so tests can
    /// swap in fakes without touching this file.
    user_consent: Arc<dyn UserConsentClient + Send + Sync>,
}

impl CellManager {
    pub fn new(config: ExecConfig, cache: Arc<ArtifactCache>) -> Self {
        let _ = std::fs::create_dir_all(&config.data_dir);
        let webauthn_root = std::path::Path::new(&config.data_dir).join("webauthn");
        let _ = std::fs::create_dir_all(&webauthn_root);

        // Resolve the execd → controld UserConsent transport. Priority:
        // config.execd_auth_token → env var → deny stub. The reqwest
        // timeout is set to consent_timeout + slack (75s) so the server-side
        // ceremony deadline always fires first — the client sees a
        // structured `timeout` body rather than a reqwest-side timeout.
        let user_consent: Arc<dyn UserConsentClient + Send + Sync> = {
            let token = config
                .execd_auth_token
                .clone()
                .or_else(|| std::env::var("WEBMACHINE_EXECD_TOKEN").ok());
            match (config.controld_endpoint.as_ref(), token) {
                (Some(endpoint), Some(token)) => {
                    match HttpUserConsentClient::new(
                        endpoint.clone(),
                        config.id.clone(),
                        token,
                        std::time::Duration::from_secs(75),
                    ) {
                        Ok(c) => {
                            tracing::info!(endpoint = %endpoint, "userconsent HTTP client wired");
                            Arc::new(c)
                        }
                        Err(e) => {
                            tracing::warn!(
                                "consent client init failed ({}); falling back to Deny",
                                e
                            );
                            Arc::new(DenyingUserConsentClient)
                        }
                    }
                }
                _ => Arc::new(DenyingUserConsentClient),
            }
        };

        Self {
            cells: HashMap::new(),
            config,
            cache,
            next_id: 1,
            device_key: Arc::new(DeviceKeyBroker::new(webauthn_root)),
            user_consent,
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

        let webauthn: Arc<dyn HostWebauthnBroker> = Arc::new(MachineWebauthnBroker::new(
            Arc::new(req.capabilities.clone()),
            self.device_key.clone(),
            self.user_consent.clone(),
        ));

        self.cells.insert(cell_id.clone(), Cell {
            info: info.clone(),
            child: None,
            started_at: std::time::Instant::now(),
            interactive: self.config.interactive,
            output: Arc::new(Mutex::new(Vec::new())),
            stdin: None,
            exit_code: None,
            webauthn,
            caller_session_id: req.caller_session_id.clone(),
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
        let interactive = self.config.interactive;
        let output = cell.output.clone();

        let (child, stdin_handle) = if interactive {
            // Interactive: allocate a pty, hand the slave to the child as
            // stdin/stdout/stderr (its line discipline does cooked-mode echo +
            // backspace), keep the master to bridge the cell stream protocol.
            let pty = crate::pty::openpty().map_err(|e| format!("openpty: {}", e))?;
            crate::pty::set_winsize(
                std::os::fd::AsRawFd::as_raw_fd(&pty.slave),
                24,
                120,
            );
            // The child needs three independent fds for stdio.
            let s_raw = std::os::fd::AsRawFd::as_raw_fd(&pty.slave);
            let cin = crate::pty::dup(s_raw).map_err(|e| format!("dup slave: {}", e))?;
            let cout = crate::pty::dup(s_raw).map_err(|e| format!("dup slave: {}", e))?;
            let cerr = crate::pty::dup(s_raw).map_err(|e| format!("dup slave: {}", e))?;
            cmd.stdin(std::process::Stdio::from(cin))
                .stdout(std::process::Stdio::from(cout))
                .stderr(std::process::Stdio::from(cerr));

            let child = cmd.spawn().map_err(|e| format!("spawn: {}", e))?;
            // Drop our copy of the slave so EOF propagates once the child exits.
            drop(pty.slave);

            // Master → output buffer (a blocking reader thread; the master is a
            // single fd so we dup it: one copy reads, one copy writes stdin).
            let m_raw = std::os::fd::AsRawFd::as_raw_fd(&pty.master);
            let read_fd = crate::pty::dup(m_raw).map_err(|e| format!("dup master: {}", e))?;
            let reader_file: std::fs::File = read_fd.into();
            let out_for_reader = output.clone();
            std::thread::spawn(move || {
                use std::io::Read;
                let mut file = reader_file;
                let mut buf = [0u8; 8192];
                loop {
                    match file.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if let Ok(mut o) = out_for_reader.lock() {
                                o.extend_from_slice(&buf[..n]);
                            }
                        }
                        // EIO is how a pty master reports the slave closed.
                        Err(_) => break,
                    }
                }
            });

            let writer_file: std::fs::File = pty.master.into();
            (child, Some(Arc::new(Mutex::new(writer_file))))
        } else {
            // Batch: unchanged piped capture path. We additionally drain the
            // pipes into the output buffer so the stream protocol can serve the
            // tool's stdout/stderr and exit code (previously the pipes were
            // never consumed).
            cmd.stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            let mut child = cmd.spawn().map_err(|e| format!("spawn: {}", e))?;
            if let Some(out) = child.stdout.take() {
                let buf = output.clone();
                tokio::spawn(drain_pipe(out, buf));
            }
            if let Some(err) = child.stderr.take() {
                let buf = output.clone();
                tokio::spawn(drain_pipe(err, buf));
            }
            (child, None)
        };

        let runtime_id = format!("pid-{}", child.id().unwrap_or(0));

        cell.info.state = CellState::Running;
        cell.interactive = interactive;
        cell.stdin = stdin_handle;
        cell.exit_code = None;
        cell.child = Some(child);
        cell.started_at = std::time::Instant::now();

        tracing::info!(cell = %cell_id, runtime = %runtime_id, interactive, "cell started");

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
        cell.stdin = None;
        cell.info.state = CellState::Stopped;
        tracing::info!(cell = %cell_id, "cell stopped");
        Ok(())
    }

    /// Deliver client input to an interactive cell's stdin (the pty master).
    /// Returns the number of bytes written. Errors for batch (non-pty) cells.
    pub fn write_input(&self, cell_id: &str, data: &[u8]) -> Result<usize, String> {
        let cell = self.cells.get(cell_id)
            .ok_or_else(|| format!("cell not found: {}", cell_id))?;
        let handle = cell.stdin.as_ref()
            .ok_or("cell is not interactive (no stdin channel)")?;
        use std::io::Write;
        let mut file = handle.lock().map_err(|_| "stdin lock poisoned")?;
        file.write_all(data).map_err(|e| format!("write stdin: {}", e))?;
        file.flush().map_err(|e| format!("flush stdin: {}", e))?;
        Ok(data.len())
    }

    /// Read accumulated cell output from byte offset `from`. Returns the new
    /// bytes and the total length so far. This is the cell stream protocol:
    /// clients poll with an advancing offset to follow the tool's output.
    pub fn read_output(&self, cell_id: &str, from: usize) -> Result<(Vec<u8>, usize), String> {
        let cell = self.cells.get(cell_id)
            .ok_or_else(|| format!("cell not found: {}", cell_id))?;
        let out = cell.output.lock().map_err(|_| "output lock poisoned")?;
        let total = out.len();
        let start = from.min(total);
        Ok((out[start..].to_vec(), total))
    }

    /// Non-blocking exit-code probe: if the child has exited, record its code,
    /// mark the cell Stopped, and drop the handle. Returns the exit code if
    /// known. Used by the output/status endpoints.
    pub fn poll_exit(&mut self, cell_id: &str) -> Option<i32> {
        let cell = self.cells.get_mut(cell_id)?;
        if let Some(code) = cell.exit_code {
            return Some(code);
        }
        if let Some(child) = cell.child.as_mut() {
            if let Ok(Some(status)) = child.try_wait() {
                let code = status.code().unwrap_or(-1);
                cell.exit_code = Some(code);
                cell.info.state = CellState::Stopped;
                cell.child = None;
                cell.stdin = None;
                return Some(code);
            }
        }
        None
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

#[cfg(test)]
mod tests {
    use super::*;

    fn test_cell_info(cell_id: &str) -> CellInfo {
        CellInfo {
            cell_id: cell_id.into(),
            machine_id: "m-test".into(),
            name: "test".into(),
            state: CellState::Preparing,
            resources: CellResourceUsage::default(),
            uptime_secs: None,
        }
    }

    fn register_cell(mgr: &mut CellManager, cell_id: &str, interactive: bool) {
        let webauthn: Arc<dyn HostWebauthnBroker> = Arc::new(MachineWebauthnBroker::new(
            Arc::new(webmachine_types::capability::CapabilityManifest::default()),
            mgr.device_key.clone(),
            mgr.user_consent.clone(),
        ));
        mgr.cells.insert(cell_id.into(), Cell {
            info: test_cell_info(cell_id),
            child: None,
            started_at: std::time::Instant::now(),
            interactive,
            output: Arc::new(Mutex::new(Vec::new())),
            stdin: None,
            exit_code: None,
            webauthn,
            caller_session_id: None,
        });
    }

    /// Poll the cell's output until `needle` appears or `deadline` elapses.
    /// Returns the full accumulated output.
    async fn wait_for(mgr: &CellManager, cell_id: &str, needle: &str, secs: u64) -> String {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        loop {
            let (all, total) = mgr.read_output(cell_id, 0).unwrap();
            let s = String::from_utf8_lossy(&all).to_string();
            if s.contains(needle) {
                return s;
            }
            if std::time::Instant::now() > deadline {
                panic!("timed out waiting for {:?}; got {} bytes:\n{}", needle, total, s);
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }

    /// Interactive REPL through the execd cell layer (the pty bridge).
    /// Opt-in (needs the ducklink runtime + duckdb shell component). Run:
    ///   EXECD_PTY_SHELL=/abs/duckdb-shell.wasm \
    ///   EXECD_PTY_DUCKLINK=/abs/ducklink \
    ///   EXECD_PTY_EXTDIR=/abs/artifacts/extensions \
    ///   cargo test -p webmachine-execd pty_interactive_repl -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn pty_interactive_repl() {
        let shell = std::env::var("EXECD_PTY_SHELL").expect("set EXECD_PTY_SHELL");
        let config = ExecConfig {
            runtime: "ducklink".into(),
            runtime_path: std::env::var("EXECD_PTY_DUCKLINK").ok(),
            component_path: shell,
            extensions_dir: std::env::var("EXECD_PTY_EXTDIR").ok(),
            interactive: true,
            ..ExecConfig::default()
        };
        let cache = Arc::new(ArtifactCache::new(
            std::path::PathBuf::from(&config.data_dir).join("cache"),
        ));
        let mut mgr = CellManager::new(config, cache);
        let id = "cell-0001";
        register_cell(&mut mgr, id, true);
        mgr.start(id).await.expect("start interactive cell");

        // Wait for the interactive prompt (banner only prints to a tty).
        wait_for(&mgr, id, "D ", 120).await;

        // Type SQL and see the duckbox result.
        mgr.write_input(id, b"SELECT 42 AS answer;\n").unwrap();
        let out = wait_for(&mgr, id, "42", 60).await;
        assert!(out.contains("answer"), "duckbox header missing:\n{}", out);

        // A dot command, with cooked-mode line editing (a typo + backspace).
        mgr.write_input(id, b"CREATE TABLE t(x INTEGER);\n").unwrap();
        mgr.write_input(id, b".tablex\x7f\x7fes\n").unwrap();
        wait_for(&mgr, id, "t", 60).await;

        mgr.write_input(id, b".quit\n").unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let code = mgr.poll_exit(id);
        let final_out = mgr.read_output(id, 0).unwrap().0;
        println!("\n===== INTERACTIVE SESSION (pty through execd cell) =====\n{}\n===== exit={:?} =====",
            String::from_utf8_lossy(&final_out), code);
    }

    /// Batch path no-regression: a plain (non-interactive) tool still runs under
    /// `Stdio::piped()`, captures stdout, exits with a code, and exposes NO
    /// stdin channel. Run:
    ///   EXECD_BATCH_COMPONENT=/abs/test-env.wasm \
    ///   cargo test -p webmachine-execd batch_capture_no_regression -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn batch_capture_no_regression() {
        let component = std::env::var("EXECD_BATCH_COMPONENT").expect("set EXECD_BATCH_COMPONENT");
        let config = ExecConfig {
            runtime: "wasmtime".into(),
            runtime_path: std::env::var("WASMTIME_PATH").ok(),
            component_path: component,
            interactive: false,
            ..ExecConfig::default()
        };
        let cache = Arc::new(ArtifactCache::new(
            std::path::PathBuf::from(&config.data_dir).join("cache"),
        ));
        let mut mgr = CellManager::new(config, cache);
        let id = "cell-batch";
        register_cell(&mut mgr, id, false);
        mgr.start(id).await.expect("start batch cell");

        // No stdin channel for a batch cell.
        assert!(mgr.write_input(id, b"x").is_err(), "batch cell must reject stdin");

        // Captured stdout (the existing piped path, now drained into the buffer).
        let out = wait_for(&mgr, id, "WebMachine Agent Test", 60).await;
        // Process exits with a code.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            if mgr.poll_exit(id).is_some() { break; }
            assert!(std::time::Instant::now() < deadline, "batch cell did not exit");
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        let code = mgr.poll_exit(id);
        println!("\n===== BATCH SESSION (piped capture through execd cell) =====\n{}\n===== exit={:?} =====",
            out, code);
        assert_eq!(code, Some(0), "batch exit code");
    }

    // ---- WebAuthn broker wiring ----

    /// Prove the broker attached to a cell resolves DeviceKey grants against
    /// the per-execd DeviceKeyBroker without contacting any external service.
    /// This is the "wire" step from the memory — the runtime consumer
    /// (wasmtime host embedding) is future work, but the broker is now
    /// constructed and typed such that dropping it into wasmtime's host
    /// resource table becomes a one-line change.
    #[tokio::test]
    async fn cell_webauthn_broker_signs_devicekey_grant() {
        use webmachine_types::capability::{
            CapabilityManifest, CredentialSource, WebauthnGrant, WebauthnMode,
        };
        use webmachine_types::machine::MachineSpec;
        use webmachine_webauthn::broker::AssertRequest;

        let data_dir = tempfile::tempdir().expect("tempdir");
        let config = ExecConfig {
            data_dir: data_dir.path().to_string_lossy().into_owned(),
            ..ExecConfig::default()
        };
        let cache = Arc::new(ArtifactCache::new(
            std::path::PathBuf::from(&config.data_dir).join("cache"),
        ));
        let mut mgr = CellManager::new(config, cache);

        let mut caps = CapabilityManifest::default();
        caps.webauthn.push(WebauthnGrant {
            relying_party: "example.com".into(),
            allowed_origins: vec!["https://example.com".into()],
            mode: WebauthnMode::DeviceKey,
            credential_source: CredentialSource::HostKeyFile { path: String::new() },
            requires_approval: false,
        });

        let req = ExecutionRequest {
            machine_id: "m-broker-test".into(),
            machine_spec_digest: "blake3:test".into(),
            spec: MachineSpec {
                schema_version: "1".into(),
                name: "broker-test".into(),
                machine_id: "m-broker-test".into(),
                capability_profile: webmachine_types::machine::CapabilityProfile {
                    trust_mode: "strict".into(),
                    filesystem: false, network: false, compute: false, repository: false,
                    memory_bytes: 64 * 1024 * 1024, cpus: 1,
                },
                kernel_ref: webmachine_types::artifact::ArtifactRef {
                    digest: "blake3:kernel".into(),
                    size: 4096,
                    media_type: "application/x-bzimage".into(),
                    sources: Vec::new(),
                },
                rootfs_ref: None,
                disk_refs: Vec::new(),
                snapshot_refs: Vec::new(),
                tool_refs: Vec::new(),
                restore_policy: None,
                vtpm_binding: None,
                network_attachments: Vec::new(),
                network_policy: None,
                policy_ref: None,
                deployment_hints: Vec::new(),
            },
            admitted_artifacts: Vec::new(),
            capabilities: caps,
            runtime_backend: RuntimeBackend::Wasmtime,
            resource_limits: CellResourceLimits::default(),
            environment: Vec::new(),
            restore_from: None,
            caller: Some("test".into()),
            caller_session_id: Some("sess-test".into()),
            signature: String::new(),
            signing_key: String::new(),
        };

        let prepared = mgr.prepare(&req).await.expect("prepare cell");
        let cell = mgr.cells.get(&prepared.cell_id).expect("cell exists");
        assert_eq!(cell.caller_session_id.as_deref(), Some("sess-test"),
            "prepare must propagate ExecutionRequest.caller_session_id onto the cell");
        let assertion = cell.webauthn.assert(&AssertRequest {
            relying_party: "example.com".into(),
            challenge: "Y2hhbGxlbmdlLTMy".into(),
            origin: "https://example.com".into(),
            session_id: "sess-test".into(),
            machine_id: "m-broker-test".into(),
            purpose: None,
        }, 1234).await.expect("assert");

        assert!(!assertion.signature.is_empty());
        assert_eq!(assertion.issued_at_ms, 1234);
    }

    #[tokio::test]
    async fn cell_webauthn_broker_rejects_relying_party_without_grant() {
        use webmachine_webauthn::broker::{AssertRequest, WebauthnError};

        let data_dir = tempfile::tempdir().expect("tempdir");
        let config = ExecConfig {
            data_dir: data_dir.path().to_string_lossy().into_owned(),
            ..ExecConfig::default()
        };
        let cache = Arc::new(ArtifactCache::new(
            std::path::PathBuf::from(&config.data_dir).join("cache"),
        ));
        let mut mgr = CellManager::new(config, cache);
        register_cell(&mut mgr, "cell-no-grant", false);
        let cell = mgr.cells.get("cell-no-grant").expect("cell");
        let err = cell.webauthn.assert(&AssertRequest {
            relying_party: "evil.example.com".into(),
            challenge: "Y2hhbGxlbmdl".into(),
            origin: "https://evil.example.com".into(),
            session_id: "s".into(),
            machine_id: "m".into(),
            purpose: None,
        }, 0).await.unwrap_err();
        assert!(matches!(err, WebauthnError::RelyingPartyNotAllowed { .. }));
    }

    /// When `controld_endpoint` + `execd_auth_token` are both set, the
    /// manager wires the real HTTP UserConsent client. We can't observe the
    /// concrete type through the trait object, but we CAN observe that a
    /// UserConsent grant is now dispatched over HTTP instead of the deny
    /// stub — the client tries to reach the unreachable endpoint (port 1
    /// on loopback) and surfaces as `Transport` rather than `NoLiveBrowser`.
    #[tokio::test]
    async fn cell_manager_wires_http_userconsent_client_when_configured() {
        use webmachine_types::capability::{
            CapabilityManifest, CredentialSource, WebauthnGrant, WebauthnMode,
        };
        use webmachine_webauthn::broker::{AssertRequest, WebauthnError};

        let data_dir = tempfile::tempdir().expect("tempdir");
        let config = ExecConfig {
            data_dir: data_dir.path().to_string_lossy().into_owned(),
            controld_endpoint: Some("http://127.0.0.1:1".into()),
            execd_auth_token: Some("dev-token".into()),
            ..ExecConfig::default()
        };
        let cache = Arc::new(ArtifactCache::new(
            std::path::PathBuf::from(&config.data_dir).join("cache"),
        ));
        let mgr = CellManager::new(config, cache);

        let mut caps = CapabilityManifest::default();
        caps.webauthn.push(WebauthnGrant {
            relying_party: "example.com".into(),
            allowed_origins: vec!["https://example.com".into()],
            mode: WebauthnMode::UserConsent,
            credential_source: CredentialSource::UserAuthenticator,
            requires_approval: true,
        });

        // Build a MachineWebauthnBroker with the manager's user_consent —
        // that's the field we're testing was swapped from the Deny stub.
        let broker: Arc<dyn HostWebauthnBroker> = Arc::new(MachineWebauthnBroker::new(
            Arc::new(caps),
            mgr.device_key.clone(),
            mgr.user_consent.clone(),
        ));
        let err = broker
            .assert(
                &AssertRequest {
                    relying_party: "example.com".into(),
                    challenge: "Y2hhbGxlbmdl".into(),
                    origin: "https://example.com".into(),
                    session_id: "s".into(),
                    machine_id: "m".into(),
                    purpose: None,
                },
                0,
            )
            .await
            .unwrap_err();
        match err {
            // The HTTP client tried to connect to 127.0.0.1:1 and failed;
            // that surfaces as BrokerError through UserConsentError::Transport.
            // If the wire-up had fallen back to DenyingUserConsentClient we'd
            // instead see WebauthnError::NoLiveBrowser (the deny variant).
            WebauthnError::BrokerError { .. } => {}
            other => panic!(
                "expected BrokerError from transport failure, got {:?} — HTTP client not wired",
                other
            ),
        }
    }
}

/// Copy a piped child stream (batch mode) into the shared output buffer.
async fn drain_pipe<R>(mut reader: R, output: Arc<Mutex<Vec<u8>>>)
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                if let Ok(mut o) = output.lock() {
                    o.extend_from_slice(&buf[..n]);
                }
            }
            Err(_) => break,
        }
    }
}
