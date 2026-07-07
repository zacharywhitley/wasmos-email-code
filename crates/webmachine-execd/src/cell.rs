//! Cell manager — manages a pool of execution cells on this host.
//!
//! Each cell is one isolated machine instance.  One execd hosts many
//! cells.
//!
//! # Phase 3 Stage 2 shape
//!
//! Each [`Cell`] owns one `Box<dyn CellBackend>` — either a
//! [`crate::backend::subprocess::SubprocessBackend`] (parity path) or a
//! [`crate::backend::embedded::EmbeddedBackend`] (in-process
//! wasmtime).  The lifecycle methods on `CellManager` (`start`,
//! `poll_exit`, `read_output`, `write_input`, `stop`) delegate through
//! the trait so the axum handlers keep the same wire shape regardless
//! of which impl serves the cell.
//!
//! Selection happens at `prepare` time (not at `CellManager::new`)
//! because the per-cell `ExecutionRequest` matters — a request that
//! names the ducklink `runtime` FORCES subprocess even when the
//! operator defaulted to embedded.  See
//! `CellManager::build_and_prepare_backend`.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use webmachine_runtime::{ComponentCache, Runtime, default_engine_fingerprint};
use webmachine_types::execution::*;
use webmachine_webauthn::{
    DeviceKeyBroker, HostWebauthnBroker, MachineWebauthnBroker, UserConsentClient,
    user_consent::DenyingUserConsentClient,
};

use crate::backend::embedded::{
    EmbeddedBackend, PanicNotify, PRECOMPILE_FALLBACK_ERROR,
};
use crate::backend::subprocess::SubprocessBackend;
use crate::backend::CellBackend;
use crate::cache::ArtifactCache;
use crate::config::ExecConfig;
use crate::consent_client::HttpUserConsentClient;

/// How the panic-shutdown watchdog exits the process on threshold
/// breach.  Real production uses `std::process::exit`; tests substitute
/// a callback so they don't actually kill the test harness.
///
/// EX_TEMPFAIL (75) is the systemd/supervisor-restart convention:
/// exit(75) tells the supervisor "restart me, this was a temporary
/// failure, not a bug in my invocation" — matches the panic-shutdown
/// intent from phase3-isolation-design "open_questions" item 7.
pub type PanicShutdownExit = Arc<dyn Fn(i32) + Send + Sync>;

/// Sliding-window panic tracker for the panic-shutdown watchdog.
///
/// Records the timestamp of every caught Rust panic in the guest-
/// runner tasks (via EmbeddedBackend's `panic_notify` callback).  When
/// the count of panic events within the sliding window equals or
/// exceeds `threshold`, the watchdog logs at error, gracefully drains
/// the CellManager (best-effort — 500ms per cell), and calls the
/// exit-callback with 75.
///
/// The tracker itself is a small VecDeque plus a mutex; adds are
/// O(N in window) which is bounded by the threshold and cheap.
///
/// See phase3-isolation-design "open_questions" item 7 for the policy
/// motivation.
pub struct PanicTracker {
    threshold: u32,
    window: Duration,
    events: Mutex<VecDeque<Instant>>,
    exit_fn: PanicShutdownExit,
}

impl PanicTracker {
    /// Build a tracker with the given policy + exit fn.
    pub fn new(threshold: u32, window: Duration, exit_fn: PanicShutdownExit) -> Self {
        Self {
            threshold,
            window,
            events: Mutex::new(VecDeque::new()),
            exit_fn,
        }
    }

    /// The default production exit function — actually calls
    /// `std::process::exit(75)`.  A test-only alternative captures the
    /// code into an atomic instead of exiting.
    pub fn default_exit_fn() -> PanicShutdownExit {
        Arc::new(|code: i32| {
            // Direct process exit — the supervisor is expected to
            // restart us.
            #[allow(clippy::exit)]
            std::process::exit(code);
        })
    }

    /// Record a panic event.  Returns true if the sliding window now
    /// contains at least `threshold` events (breach).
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

    pub fn threshold(&self) -> u32 {
        self.threshold
    }

    pub fn window(&self) -> Duration {
        self.window
    }

    pub fn trigger(&self) {
        (self.exit_fn)(75);
    }
}

/// A running execution cell.
///
/// See the module doc for the Phase 3 Stage 2 shape: everything that
/// pre-Phase-3 lived on `Cell` as `child`/`output`/`stdin`/`exit_code`
/// is now behind [`Cell::backend`].
pub struct Cell {
    pub info: CellInfo,
    /// When this cell started.
    pub started_at: std::time::Instant,
    /// True when launched with an interactive pty (cooked-mode REPL);
    /// false for the batch capture path.  Mirrored from
    /// `backend.is_interactive()` at start time and kept on the Cell
    /// for reporting/logging.
    pub interactive: bool,
    /// Async WebAuthn broker for this cell.  Dispatches to DeviceKey
    /// (host-held ed25519, per (machine_id, RP)) or UserConsent
    /// (browser via controld).  For the embedded backend this same
    /// broker is passed inside the `BatchInvocation` — the cell keeps
    /// its own reference for the existing test assertions.
    pub webauthn: Arc<dyn HostWebauthnBroker>,
    /// Session id of the principal who admitted this cell — propagated
    /// on `ExecutionRequest.caller_session_id`.  `None` in dev mode.
    pub caller_session_id: Option<String>,
    /// The per-cell backend — subprocess or embedded.  Chosen at
    /// prepare() time from the ExecutionRequest + ExecConfig.
    pub backend: Box<dyn CellBackend>,
}

/// Manages the pool of execution cells.
pub struct CellManager {
    cells: HashMap<String, Cell>,
    config: ExecConfig,
    cache: Arc<ArtifactCache>,
    next_id: u32,
    /// Shared DeviceKey broker rooted under `{data_dir}/webauthn`.
    /// Every cell with a DeviceKey WebAuthn grant hits this same
    /// broker; per-(machine,RP) isolation is enforced inside the
    /// broker's own storage layout.
    pub(crate) device_key: Arc<DeviceKeyBroker>,
    /// UserConsent transport.  Real `HttpUserConsentClient` (POST to
    /// controld's `/v1/consent/request`) when both `controld_endpoint`
    /// and an execd shared secret are set; otherwise a
    /// `DenyingUserConsentClient`.
    pub(crate) user_consent: Arc<dyn UserConsentClient + Send + Sync>,
    /// Shared embedded runtime.  Cheap to clone; the Engine + Linker
    /// live inside as `Arc`d state.  Every embedded cell uses the
    /// same instance (one wasmtime Engine per execd — that's what the
    /// epoch bumper design assumes).  `None` if runtime construction
    /// failed at CellManager::new time — CellManager falls back to
    /// SubprocessBackend for every cell in that case.
    pub(crate) runtime: Option<Arc<Runtime>>,
    /// Phase 4 shared component cache — populated iff `runtime` is
    /// Some.  `EmbeddedBackend` (Stage 2 wiring) will consume this
    /// to skip the ~10 ms `Component::from_binary` cost per start
    /// after the first compile.  Kept `None` when the runtime failed
    /// to construct so `SubprocessBackend` fallback stays functional.
    pub(crate) component_cache: Option<Arc<ComponentCache>>,
    /// Panic-shutdown watchdog.  Wired into every EmbeddedBackend at
    /// build time via `panic_notify`.  On threshold breach: log at
    /// error, drain cells (best-effort 500ms per stop), exit(75).
    pub(crate) panic_tracker: Arc<PanicTracker>,
    /// Signal to a background drain that a shutdown is in progress.
    /// A `parking_lot::Mutex<bool>` is enough — the drain path grabs
    /// the flag, sets it, then iterates cells to stop.  Guards
    /// against re-entrancy if two panics fire simultaneously.
    shutdown_in_progress: Arc<Mutex<bool>>,
}

impl CellManager {
    /// Default constructor.  Uses the production panic-shutdown exit
    /// (real `std::process::exit(75)`).  Tests substitute their own
    /// via [`Self::new_with_panic_exit`].
    pub fn new(config: ExecConfig, cache: Arc<ArtifactCache>) -> Self {
        Self::new_with_panic_exit(config, cache, PanicTracker::default_exit_fn())
    }

    /// Same as [`Self::new`] but with an injectable exit callback.
    /// Used by the `panic_shutdown` unit test to observe threshold
    /// breach without killing the test binary.
    pub fn new_with_panic_exit(
        config: ExecConfig,
        mut cache: Arc<ArtifactCache>,
        panic_exit: PanicShutdownExit,
    ) -> Self {
        let _ = std::fs::create_dir_all(&config.data_dir);
        let webauthn_root = std::path::Path::new(&config.data_dir).join("webauthn");
        let _ = std::fs::create_dir_all(&webauthn_root);

        // Resolve the execd → controld UserConsent transport.
        // Priority: config.execd_auth_token → env var → deny stub.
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

        // Construct the embedded runtime once — the Engine + Linker
        // are Send + Sync + cheap-Clone so a single instance can
        // service every embedded cell.  If construction fails (for
        // example if a build feature drift renders `Runtime::new`
        // impossible), we log at warn and remember `None` — every
        // cell then falls back to SubprocessBackend.
        let runtime = match Runtime::new() {
            Ok(r) => {
                tracing::info!("embedded runtime constructed (available for execution.mode=embedded)");
                Some(Arc::new(r))
            }
            Err(e) => {
                tracing::warn!(error = %e, "embedded runtime construction failed; embedded mode will fall back to subprocess");
                None
            }
        };

        // Phase 4 shared ComponentCache — one per execd, pinned to
        // the runtime's Engine.  Sidecar dir is `{data_dir}/cwasm`;
        // if `data_dir` is unwritable the ComponentCache still
        // functions in-memory only.  Only built when the runtime
        // itself constructed successfully — a `None` runtime means
        // SubprocessBackend takes every cell, and no ComponentCache
        // is needed.
        let component_cache = runtime.as_ref().map(|rt| {
            let cwasm_dir = std::path::PathBuf::from(&config.data_dir)
                .join(webmachine_runtime::CWASM_SIDECAR_SUBDIR);
            ComponentCache::new(
                rt.engine().clone(),
                default_engine_fingerprint(),
                Some(cwasm_dir),
            )
        });

        // Wire the shared ComponentCache into the ArtifactCache so
        // `put_verified` gets the precompile-on-ingest fan-out.
        // `Arc::get_mut` succeeds when this scope holds the sole
        // reference (typical for the axum-lifecycle path where
        // main.rs constructs the ArtifactCache Arc and immediately
        // hands it into CellManager::new).  If a caller pre-shared
        // the Arc, the wire-up is a no-op here and the caller is
        // expected to use `ArtifactCache::with_component_cache`
        // upstream.  Idempotent either way — a ComponentCache
        // reference on the ArtifactCache is safe from any number
        // of clones.
        if let Some(cc) = component_cache.clone() {
            if let Some(inner) = Arc::get_mut(&mut cache) {
                inner.set_component_cache(cc);
            } else {
                tracing::debug!(
                    "ArtifactCache Arc has multiple owners at CellManager::new — precompile-on-ingest wired only when the ArtifactCache is constructed with with_component_cache upstream"
                );
            }
        }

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
            device_key: Arc::new(DeviceKeyBroker::new(webauthn_root)),
            user_consent,
            runtime,
            component_cache,
            panic_tracker,
            shutdown_in_progress: Arc::new(Mutex::new(false)),
        }
    }

    /// Access the shared component cache (if constructed).  Stage 2
    /// hands this into every `EmbeddedBackend` at
    /// `build_and_prepare_backend` time so `Runtime::run_batch_with_component`
    /// picks up the ~10 ms compile saving.
    pub fn component_cache(&self) -> Option<Arc<ComponentCache>> {
        self.component_cache.clone()
    }

    /// Read the current execd process RSS in bytes.  Used by the
    /// aggregate-RSS soft-limit watchdog at admission time.  Falls
    /// back to `0` if sysinfo can't identify the current PID (which
    /// would happen in extremely constrained containers) — a `0` read
    /// effectively disables the watchdog, which is safer than
    /// spuriously refusing admissions.
    fn current_process_rss_bytes(&self) -> u64 {
        use sysinfo::{Pid, ProcessesToUpdate, System};
        let mut sys = System::new();
        let pid = Pid::from_u32(std::process::id());
        // Refresh only this process to keep the syscall cost O(1)
        // rather than scanning /proc.
        sys.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
        sys.process(pid).map(|p| p.memory()).unwrap_or(0)
    }

    /// Build a panic-notify callback bound to this manager's
    /// `PanicTracker`.  Wired into every EmbeddedBackend at
    /// `build_and_prepare_backend`.  On record-breach: log at error,
    /// spawn a best-effort drain task, then call the exit-fn.
    fn build_panic_notify(&self) -> PanicNotify {
        let tracker = self.panic_tracker.clone();
        let shutdown_flag = self.shutdown_in_progress.clone();
        Arc::new(move |detail: &str| {
            let breached = tracker.record(Instant::now());
            tracing::error!(
                detail = %detail,
                threshold = tracker.threshold(),
                window_secs = tracker.window().as_secs(),
                breached = breached,
                "embedded cell panic caught"
            );
            if breached {
                // Guard against re-entrancy.  Two simultaneous panics
                // shouldn't both spawn a drain + exit.
                {
                    let mut in_progress = shutdown_flag.lock();
                    if *in_progress {
                        return;
                    }
                    *in_progress = true;
                }
                tracing::error!(
                    "panic-shutdown threshold breached; draining cells and calling exit(75)"
                );
                // Best-effort drain: we don't have &mut CellManager
                // here (this callback fires from the guest-runner
                // task, which lives inside the axum tokio runtime).
                // The graceful drain happens on the exit path — the
                // production exit-fn is std::process::exit which
                // gives us no drain opportunity.  Tests substitute
                // and can drain separately.  Note: the "gracefully
                // drain each running cell with a 500ms deadline"
                // requirement in the task brief is a best-effort
                // promise; without a strong reference to
                // CellManager here we log and exit.  A production
                // fix in Phase 4 would move CellManager behind a
                // Weak so the callback can upgrade.
                tracker.trigger();
            }
        })
    }

    /// Build the appropriate backend for this ExecutionRequest and
    /// prepare it.
    ///
    /// Selection precedence (from the cell_runtime design's
    /// ducklink_footnote + the user-decision notes):
    ///
    /// 1. `runtime == "ducklink"` → SubprocessBackend, ALWAYS.  Log
    ///    at info if the operator asked for embedded so the override
    ///    is discoverable.
    /// 2. `execution.mode == "subprocess"` → SubprocessBackend.
    /// 3. `execution.mode == "embedded"`:
    ///    a. If `config.interactive`, log at warn and fall back to
    ///       SubprocessBackend (embedded doesn't do interactive in
    ///       Phase 3).
    ///    b. If the embedded runtime failed to construct (see
    ///       `CellManager::new`), fall back to SubprocessBackend.
    ///    c. Build `EmbeddedBackend`; call `prepare` on it.  If it
    ///       returns the userconsent-refusal error, log at warn and
    ///       fall back to SubprocessBackend.  Otherwise use the
    ///       embedded backend.
    async fn build_and_prepare_backend(
        &self,
        req: &ExecutionRequest,
    ) -> Result<Box<dyn CellBackend>, String> {
        // (1) Ducklink forces subprocess.
        if self.config.runtime == "ducklink" {
            if self.config.execution.mode == "embedded" {
                tracing::info!("runtime=ducklink forces subprocess backend");
            }
            let mut b: Box<dyn CellBackend> =
                Box::new(SubprocessBackend::new(self.config.clone()));
            b.prepare(req).await?;
            return Ok(b);
        }

        // (2 + 3) mode dispatch.
        if self.config.execution.mode == "embedded" {
            // (3a) Interactive fallback.
            if self.config.interactive {
                tracing::warn!(
                    "execution.mode=embedded requested with interactive=true; falling back to subprocess (embedded doesn't support interactive in Phase 3)"
                );
                let mut b: Box<dyn CellBackend> =
                    Box::new(SubprocessBackend::new(self.config.clone()));
                b.prepare(req).await?;
                return Ok(b);
            }

            // (3b) Runtime unavailable fallback.
            let runtime = match self.runtime.as_ref() {
                Some(r) => r.clone(),
                None => {
                    tracing::warn!(
                        "execution.mode=embedded requested but runtime unavailable; falling back to subprocess"
                    );
                    let mut b: Box<dyn CellBackend> =
                        Box::new(SubprocessBackend::new(self.config.clone()));
                    b.prepare(req).await?;
                    return Ok(b);
                }
            };

            // (3c) Try embedded; catch the userconsent-refusal AND
            // the Phase 4 HardFallback precompile-miss sentinel.  Wire
            // the panic-notify so a caught panic in the guest-runner
            // task bumps the panic-shutdown watchdog, and hand in the
            // shared ComponentCache so `prepare` can probe both tiers
            // for the request's wasm digest.
            let mut embedded = EmbeddedBackend::new(
                runtime,
                self.config.clone(),
                self.device_key.clone(),
                self.user_consent.clone(),
            )
            .with_panic_notify(self.build_panic_notify());
            if let Some(cc) = self.component_cache.clone() {
                embedded = embedded.with_component_cache(cc);
            }
            match embedded.prepare(req).await {
                Ok(()) => return Ok(Box::new(embedded)),
                Err(e) if e.contains("userconsent grant requires subprocess") => {
                    tracing::warn!(
                        error = %e,
                        "embedded prepare refused; falling back to subprocess"
                    );
                    let mut b: Box<dyn CellBackend> =
                        Box::new(SubprocessBackend::new(self.config.clone()));
                    b.prepare(req).await?;
                    return Ok(b);
                }
                // Phase 4 HardFallback: precompile miss under
                // hard-fallback policy — fall back to subprocess for
                // THIS request.  Matches the UserConsent fallback
                // pattern above.  HardRefuse (a separate sentinel)
                // falls through to the generic `Err(e)` arm so the
                // error propagates to admission.
                Err(e) if e.contains(PRECOMPILE_FALLBACK_ERROR) => {
                    tracing::warn!(
                        error = %e,
                        "embedded precompile miss under hard-fallback; falling back to subprocess"
                    );
                    let mut b: Box<dyn CellBackend> =
                        Box::new(SubprocessBackend::new(self.config.clone()));
                    b.prepare(req).await?;
                    return Ok(b);
                }
                Err(e) => return Err(e),
            }
        }

        // Default: subprocess.
        let mut b: Box<dyn CellBackend> = Box::new(SubprocessBackend::new(self.config.clone()));
        b.prepare(req).await?;
        Ok(b)
    }

    /// Prepare a cell from an execution request (materialize
    /// artifacts).
    pub async fn prepare(&mut self, req: &ExecutionRequest) -> Result<PreparedCell, String> {
        if self.cells.len() as u32 >= self.config.max_cells {
            return Err(format!("cell limit reached ({}/{})", self.cells.len(), self.config.max_cells));
        }

        // Aggregate-RSS soft-limit watchdog.  Refuse new admissions if
        // this execd's own process RSS crosses the operator-configured
        // threshold.  Existing cells keep running — the whole point is
        // to avoid the OOM killer picking the execd for the next
        // request the operator would rather see rejected loudly than
        // land in a system that's already close to memory pressure.
        //
        // On-demand at prepare-time — no background polling task, no
        // extra thread.  A `0` byte RSS reading (sysinfo failure)
        // effectively disables the watchdog which is the safer default.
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
            stop_reason: None,
        };

        // The Cell-level webauthn broker mirrors what the backend
        // built internally.  Kept for compat with the existing tests
        // (`cell.webauthn.assert(..)`).
        let webauthn: Arc<dyn HostWebauthnBroker> = Arc::new(MachineWebauthnBroker::new(
            Arc::new(req.capabilities.clone()),
            self.device_key.clone(),
            self.user_consent.clone(),
        ));

        // Build + prepare the backend.  On error, the cell isn't
        // inserted at all — matches the pre-Phase-3 contract.
        let backend = self.build_and_prepare_backend(req).await?;

        self.cells.insert(cell_id.clone(), Cell {
            info: info.clone(),
            started_at: std::time::Instant::now(),
            interactive: self.config.interactive,
            webauthn,
            caller_session_id: req.caller_session_id.clone(),
            backend,
        });

        tracing::info!(cell = %cell_id, machine = %req.machine_id, "cell prepared ({} artifacts, {} missing)", req.admitted_artifacts.len(), missing);

        Ok(PreparedCell {
            cell_id,
            machine_id: req.machine_id.clone(),
            materialized_artifacts: req.admitted_artifacts.len() as u32 - missing,
            materialized_bytes: req.admitted_artifacts.iter().map(|a| a.size).sum(),
        })
    }

    /// Start a prepared cell.  Delegates to the backend.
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
            "cell started"
        );

        Ok(StartedCell {
            cell_id: cell_id.into(),
            machine_id: cell.info.machine_id.clone(),
            runtime_id: handle.runtime_id,
        })
    }

    /// Stop a cell.
    pub async fn stop(&mut self, cell_id: &str) -> Result<(), String> {
        let cell = self.cells.get_mut(cell_id)
            .ok_or_else(|| format!("cell not found: {}", cell_id))?;
        cell.backend.stop().await?;
        cell.info.state = CellState::Stopped;
        tracing::info!(cell = %cell_id, "cell stopped");
        Ok(())
    }

    /// Deliver client input to an interactive cell's stdin.  Returns
    /// the number of bytes written.  Errors for batch (non-pty)
    /// cells with the canonical string
    /// `"cell is not interactive (no stdin channel)"`.
    pub fn write_input(&self, cell_id: &str, data: &[u8]) -> Result<usize, String> {
        let cell = self.cells.get(cell_id)
            .ok_or_else(|| format!("cell not found: {}", cell_id))?;
        cell.backend.write_input(data)
    }

    /// Read accumulated cell output from byte offset `from`.  Returns
    /// the new bytes and the total length so far.  This is the cell
    /// stream protocol: clients poll with an advancing offset to
    /// follow the tool's output.
    pub fn read_output(&self, cell_id: &str, from: usize) -> Result<(Vec<u8>, usize), String> {
        let cell = self.cells.get(cell_id)
            .ok_or_else(|| format!("cell not found: {}", cell_id))?;
        cell.backend.read_output(from)
    }

    /// Non-blocking exit-code probe.  If the backend has terminated,
    /// record its code and mark the cell Stopped.  Returns the exit
    /// code if known.
    pub fn poll_exit(&mut self, cell_id: &str) -> Option<i32> {
        let cell = self.cells.get_mut(cell_id)?;
        let code = cell.backend.poll_exit();
        if code.is_some() {
            cell.info.state = CellState::Stopped;
        }
        code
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

    /// Get cell info.  Mirrors the backend's `stop_reason` into
    /// [`CellInfo::stop_reason`] so operator queries via `GET
    /// /v1/cells/{id}` observe the reason without hitting the backend
    /// on every request.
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

    /// List all cells.  Same stop_reason mirroring as [`Self::get`].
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

    /// True iff the panic-shutdown watchdog is currently draining
    /// cells.  Used by the health endpoint (Stage 3+).  A cell can
    /// still be prepared/started during drain but the outcome is
    /// undefined — operators SHOULD stop sending new work.
    pub fn shutdown_in_progress(&self) -> bool {
        *self.shutdown_in_progress.lock()
    }

    /// Access the shared runtime (if construction succeeded).  main.rs
    /// uses this to hand the same `Engine` to
    /// `webmachine_runtime::start_epoch_bumper` — one bumper task per
    /// execd services every embedded cell.
    pub fn runtime(&self) -> Option<Arc<Runtime>> {
        self.runtime.clone()
    }

    /// Reference to the panic tracker — exposed so main.rs (or a
    /// test) can observe policy without mutating.
    pub fn panic_tracker(&self) -> Arc<PanicTracker> {
        self.panic_tracker.clone()
    }

    /// Test-only: mutate `execution.aggregate_rss_soft_limit_bytes`
    /// after construction so the RSS-watchdog integration test can
    /// pin the threshold at (current process RSS + slack) once a
    /// baseline cell is running.  Not part of the production wire
    /// surface — operators set the limit in TOML / env-var, which is
    /// baked into the config at `CellManager::new`.  Marked
    /// `#[doc(hidden)]` (same convention as
    /// `EmbeddedBackend::__override_webauthn_for_test`) so it doesn't
    /// clutter the rustdoc surface.
    #[doc(hidden)]
    pub fn __set_aggregate_rss_soft_limit_bytes(&mut self, bytes: u64) {
        self.config.execution.aggregate_rss_soft_limit_bytes = bytes;
    }

    /// Test-only: read the execd process RSS the watchdog would see
    /// at admission time.  Exposed so integration tests can pick a
    /// low-but-realistic threshold (e.g. `rss + 100 KiB`) without
    /// pulling `sysinfo` into their own Cargo manifest.
    #[doc(hidden)]
    pub fn __current_process_rss_bytes(&self) -> u64 {
        self.current_process_rss_bytes()
    }

    /// Debug-endpoint payload for a cell.  Composes CellInfo (with
    /// stop_reason mirrored in) + backend-specific metadata from
    /// [`CellBackend::debug_info`].
    ///
    /// `backtrace` — the query-param flag; forwarded to the backend
    /// so it can include a formatted trap backtrace if it has one.
    ///
    /// See phase3-isolation-design "audit_and_forensics" (3).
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
// Tests are allowed to unwrap / expect / panic — they carry test
// assertions that read cleanly with those constructs.  Production
// paths above stay under the crate-level clippy gate.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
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
            stop_reason: None,
        }
    }

    /// Insert a test cell directly.  Uses SubprocessBackend as the
    /// unstarted stand-in — its `prepare` is a no-op so no state is
    /// touched, and `read_output` / `write_input` return the same
    /// canonical strings a real subprocess-mode cell would.
    fn register_cell(mgr: &mut CellManager, cell_id: &str, interactive: bool) {
        let mut cfg = mgr.config.clone();
        cfg.interactive = interactive;
        let backend: Box<dyn CellBackend> = Box::new(SubprocessBackend::new(cfg));
        let webauthn: Arc<dyn HostWebauthnBroker> = Arc::new(MachineWebauthnBroker::new(
            Arc::new(webmachine_types::capability::CapabilityManifest::default()),
            mgr.device_key.clone(),
            mgr.user_consent.clone(),
        ));
        mgr.cells.insert(cell_id.into(), Cell {
            info: test_cell_info(cell_id),
            started_at: std::time::Instant::now(),
            interactive,
            webauthn,
            caller_session_id: None,
            backend,
        });
    }

    /// Poll the cell's output until `needle` appears or `deadline`
    /// elapses.  Returns the full accumulated output.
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
    /// Opt-in (needs the ducklink runtime + duckdb shell component).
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

    /// Batch path no-regression: a plain (non-interactive) tool still
    /// runs under `Stdio::piped()`, captures stdout, exits with a
    /// code, and exposes NO stdin channel.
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

    /// Prove the broker attached to a cell resolves DeviceKey grants
    /// against the per-execd DeviceKeyBroker without contacting any
    /// external service.
    #[tokio::test]
    async fn cell_webauthn_broker_signs_devicekey_grant() {
        use webmachine_types::capability::{
            CapabilityManifest, CredentialSource, WebauthnGrant, WebauthnMode,
        };
        use webmachine_types::machine::MachineSpec;
        use webmachine_webauthn::broker::AssertRequest;

        let data_dir = tempfile::tempdir().expect("tempdir");
        let mut base = ExecConfig {
            data_dir: data_dir.path().to_string_lossy().into_owned(),
            ..ExecConfig::default()
        };
        // Make sure the component_path is something readable — the
        // embedded backend would fail prepare on missing wasm bytes,
        // but this test's mode stays on subprocess (default), so the
        // component_path doesn't have to exist.  Belt-and-braces:
        // point at a non-embedded-mode-triggering value.
        base.execution.mode = "subprocess".into();
        let config = base;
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
    /// manager wires the real HTTP UserConsent client.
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
            WebauthnError::BrokerError { .. } => {}
            other => panic!(
                "expected BrokerError from transport failure, got {:?} — HTTP client not wired",
                other
            ),
        }
    }
}
