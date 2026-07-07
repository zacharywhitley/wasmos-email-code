//! [`EmbeddedBackend`] — Phase 3 Stage 2 in-process wasmtime runtime.
//!
//! Wraps [`webmachine_runtime::Runtime`] behind the [`CellBackend`]
//! trait.  Batch-only in Phase 3 (per the pty_migration design);
//! interactive requests are rejected at `prepare` and CellManager
//! falls back to [`crate::backend::subprocess::SubprocessBackend`].
//!
//! # State machine
//!
//! * `prepare(req)`:
//!   1. Refuse if any `WebauthnGrant.mode == WebauthnMode::UserConsent`
//!      is in `req.capabilities` — those grants MUST take the
//!      subprocess path (user decision, baked into Stage 2).
//!   2. Refuse if `interactive == true` — Phase 3 embedded is
//!      batch-only.
//!   3. Load `config.component_path` bytes into `Arc<Vec<u8>>` (via
//!      `spawn_blocking`).
//!   4. Best-effort precompile check via `Component::from_binary` on a
//!      `spawn_blocking` worker; warn on failure, do not refuse.
//!   5. Build a `MachineWebauthnBroker` from the capability manifest.
//!
//! * `start()`: spawns a tokio task that calls
//!   [`webmachine_runtime::Runtime::run_batch_streaming`] with two
//!   `tokio::io::duplex` write halves as stdio sinks; the task also
//!   spawns two drain tasks that copy the read halves into the shared
//!   output buffer.  Returns `task-<uuid>`.
//!
//! * `poll_exit()`: checks the `JoinHandle::is_finished` flag; if
//!   done, `try_join`s the result and records the exit code (I32Exit
//!   downcast, or `-1` on other errors).
//!
//! * `read_output(from)`: identical mutex-slice pattern to
//!   `SubprocessBackend` — `read_output` is impl-agnostic.
//!
//! * `write_input()`: always returns
//!   `"cell is not interactive (no stdin channel)"` — matches
//!   `SubprocessBackend` batch-cell behavior byte-for-byte.
//!
//! * `stop()`: bumps the engine's epoch TWICE (belt to the abort's
//!   braces — see phase3-isolation-design "epoch_interruption_wiring"),
//!   aborts the JoinHandle, waits up to 500 ms for the abort to
//!   land.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::FutureExt;
use parking_lot::Mutex;
use tokio::io::{AsyncReadExt, duplex};
use tokio::task::JoinHandle;
use tracing::Instrument;
use uuid::Uuid;

use webmachine_runtime::{
    BatchInvocation, CellResourceLimits as RuntimeCellLimits, ComponentCache, HostWebauthnBroker,
    MachineWebauthnBroker, Runtime,
};
use webmachine_types::capability::WebauthnMode;
use webmachine_types::execution::{ExecutionRequest, StopReason};
use webmachine_webauthn::{DeviceKeyBroker, UserConsentClient};

use crate::config::{ExecConfig, PrecompilePolicy};

use super::{BackendHandle, CellBackend};

/// Callback the CellManager wires in so a caught panic in the guest-
/// runner task can notify the panic-shutdown watchdog.
///
/// See [`crate::cell::PanicTracker`] for the sliding-window policy.
/// The callback captures the panic-tracker Arc; EmbeddedBackend never
/// invokes it directly outside of a caught unwind.
pub type PanicNotify = Arc<dyn Fn(&str) + Send + Sync>;

/// The exit code we record for a caught panic.  Chosen to mirror how
/// Rust std reports a panic exit — 101 is the process exit code for a
/// panicking main on tier-1 targets, which makes log-scraping familiar
/// to operators.
const PANIC_EXIT_CODE: i32 = 101;

/// Stable prefix on the error string returned by
/// [`EmbeddedBackend::prepare`] under
/// [`PrecompilePolicy::HardFallback`] when the component cache
/// misses.  The exact spelling is load-bearing — CellManager's
/// `build_and_prepare_backend` matches this substring to decide
/// whether to fall back to SubprocessBackend for the request.
pub const PRECOMPILE_FALLBACK_ERROR: &str =
    "prepare error: precompiled artifact required for embedded mode, falling back to subprocess";

/// Stable prefix on the error string returned by
/// [`EmbeddedBackend::prepare`] under [`PrecompilePolicy::HardRefuse`]
/// when the component cache misses.  CellManager does NOT fall back
/// on this variant — the error propagates to the admission surface.
pub const PRECOMPILE_REFUSE_ERROR: &str =
    "prepare error: precompiled artifact required, embedded runtime is configured to refuse hot-compile";

/// Wraps the guest-runner future's raw output — anyhow::Result<i32> —
/// with the panic-caught channel of `catch_unwind`.  `run_batch_streaming`
/// returns an `anyhow::Result<i32>`; if a `.unwrap()` inside a host
/// import (or wasmtime itself) panics, `catch_unwind` catches it and
/// wraps into `Err(panic_payload)`.
type TaskOutput = Result<anyhow::Result<i32>, Box<dyn std::any::Any + Send + 'static>>;

/// A wasm cell that runs in-process via [`webmachine_runtime::Runtime`].
///
/// Constructed by `CellManager` with:
///
/// * `runtime` — shared across every embedded cell on this execd; the
///   `Runtime` itself is cheap to clone (Engine is `Arc`d inside).
/// * `device_key` + `user_consent` — the two host-side brokers the
///   `MachineWebauthnBroker` dispatches to.  Passed from CellManager
///   as-is (they're runtime-independent).
/// * `config` — snapshot at construction so a later mutation doesn't
///   retroactively affect a running cell.
///
/// Batch-only for Phase 3 (interactive → subprocess fallback in
/// CellManager).
pub struct EmbeddedBackend {
    /// Shared runtime (Engine + Linker).
    runtime: Arc<Runtime>,
    /// Config snapshot.  Used for `component_path`, per-cell resource
    /// caps, `execution.*` knobs.
    config: ExecConfig,
    /// DeviceKey broker — Arc-shared with CellManager and every peer
    /// cell.  Rooted at `{data_dir}/webauthn`.
    device_key: Arc<DeviceKeyBroker>,
    /// UserConsent transport — for Phase 3 embedded this is only used
    /// if a DeviceKey grant somehow routes through it (it shouldn't;
    /// we refuse UserConsent grants at prepare) but we hold it for
    /// broker construction symmetry with subprocess.
    user_consent: Arc<dyn UserConsentClient + Send + Sync>,
    /// Phase 4 shared ComponentCache.  Cheap-Clone via `Arc`.  When
    /// present, `prepare` probes it (both in-memory + `.cwasm`
    /// sidecar) to decide whether the request can run in embedded
    /// mode without a hot-compile.  When `None`, the cache-miss
    /// branch fires unconditionally under HardFallback/HardRefuse.
    component_cache: Option<Arc<ComponentCache>>,

    // Populated in prepare():
    /// Wasm bytes.  `Arc<Vec<u8>>` because [`Runtime::run_batch_streaming`]
    /// takes an `Arc<Vec<u8>>` — this shape lets the same wasm blob
    /// back many concurrent cells without re-copying.
    wasm_bytes: Option<Arc<Vec<u8>>>,
    /// Machine-webauthn broker built from `req.capabilities`.
    webauthn: Option<Arc<dyn HostWebauthnBroker>>,
    /// Host-stamped identity — copied verbatim from
    /// `ExecutionRequest` (see webmachine-runtime `HostCtx::new` for
    /// how these get stamped into `AssertRequest`).
    machine_id: Option<String>,
    /// Host-stamped session id (opaque bearer token from the
    /// admitting principal).  `None` in dev mode.
    caller_session_id: Option<String>,
    /// Env vars threaded from `req.environment` into
    /// `BatchInvocation.env`.
    env: Vec<(String, String)>,

    // Populated in start():
    /// Merged stdout+stderr, drained live from the duplex read halves
    /// by two `tokio::spawn` tasks.
    output: Arc<Mutex<Vec<u8>>>,
    /// The guest-runner task.  `Some` between `start` and terminal
    /// `poll_exit`/`stop`.  The outer `TaskOutput` distinguishes a
    /// caught Rust panic (Err(payload)) from a normal
    /// `anyhow::Result<i32>` — see `catch_unwind` in `start()`.
    task: Option<JoinHandle<TaskOutput>>,
    /// Memoized exit code once `poll_exit` observes termination.
    exit_code: Option<i32>,
    /// Structured stop reason.  Populated at first terminal transition.
    stop_reason: Arc<Mutex<Option<StopReason>>>,
    /// Tracing span that wraps the guest-runner task and every
    /// lifecycle log this backend emits.  Set at `start` from
    /// (cell_id, machine_id, caller_session_id) via
    /// [`Self::with_lifecycle_span`].  Kept as `Option` because at
    /// `new`/`prepare` time we don't yet know the runtime_id and
    /// prefer not to wrap unrelated pre-start log lines.
    span: Option<tracing::Span>,
    /// Panic-shutdown notify callback.  Called from the catch_unwind
    /// Err path with the formatted panic payload.  Optional — a
    /// standalone EmbeddedBackend (i.e. from a test that builds it
    /// directly, no CellManager) has `None` and is a no-op.
    panic_notify: Option<PanicNotify>,
    /// Guest-runner wall-clock start time.  Set at `start`, read by the
    /// debug endpoint via [`Self::elapsed`].
    started_at: Option<std::time::Instant>,
    /// Per-cell resource limits snapshot (used for the debug endpoint).
    /// Populated at start() before consumption by BatchInvocation.
    resource_limits_snapshot: Option<RuntimeCellLimits>,
}

impl EmbeddedBackend {
    pub fn new(
        runtime: Arc<Runtime>,
        config: ExecConfig,
        device_key: Arc<DeviceKeyBroker>,
        user_consent: Arc<dyn UserConsentClient + Send + Sync>,
    ) -> Self {
        Self {
            runtime,
            config,
            device_key,
            user_consent,
            component_cache: None,
            wasm_bytes: None,
            webauthn: None,
            machine_id: None,
            caller_session_id: None,
            env: Vec::new(),
            output: Arc::new(Mutex::new(Vec::new())),
            task: None,
            exit_code: None,
            stop_reason: Arc::new(Mutex::new(None)),
            span: None,
            panic_notify: None,
            started_at: None,
            resource_limits_snapshot: None,
        }
    }

    /// Wire a panic-notify callback so a caught unwind bumps the
    /// CellManager's panic-shutdown watchdog.  Called by
    /// `CellManager::build_and_prepare_backend`.
    pub fn with_panic_notify(mut self, notify: PanicNotify) -> Self {
        self.panic_notify = Some(notify);
        self
    }

    /// Wire the shared component cache.  CellManager hands its own
    /// `Arc<ComponentCache>` in via this builder so `prepare` can
    /// probe the two-tier cache under Phase 4 precompile policies.
    /// A `None` cache (backend built directly without a CellManager)
    /// means every non-Soft policy sees a miss and takes its miss
    /// branch — which is fine for the standalone-tests path.
    pub fn with_component_cache(mut self, cache: Arc<ComponentCache>) -> Self {
        self.component_cache = Some(cache);
        self
    }

    /// Elapsed wall-clock since start().  `None` before start.
    pub fn elapsed(&self) -> Option<Duration> {
        self.started_at.map(|t| t.elapsed())
    }

    /// Snapshot of resource limits fed to the guest-runner.  `None`
    /// before start.  Used by the debug endpoint.
    pub fn resource_limits_snapshot(&self) -> Option<RuntimeCellLimits> {
        self.resource_limits_snapshot
    }

    /// Current cell tracing span (if any).  Useful for debug tooling.
    pub fn span(&self) -> Option<&tracing::Span> {
        self.span.as_ref()
    }

    /// Test-only broker injection.  Panics-in-broker tests substitute
    /// a `PanickingHostWebauthnBroker` here to exercise the
    /// catch_unwind boundary end-to-end.  Only call between prepare()
    /// and start().
    #[doc(hidden)]
    pub fn __override_webauthn_for_test(
        &mut self,
        broker: Arc<dyn HostWebauthnBroker>,
    ) {
        self.webauthn = Some(broker);
    }
}

#[async_trait]
impl CellBackend for EmbeddedBackend {
    async fn prepare(&mut self, req: &ExecutionRequest) -> Result<(), String> {
        // (User decision 1) UserConsent grants FORCE subprocess mode.
        // The browser round-trip is a live security boundary and
        // deserves the kernel-side isolation subprocess provides.
        // CellManager catches this error string and falls back.
        for grant in &req.capabilities.webauthn {
            if grant.mode == WebauthnMode::UserConsent {
                return Err(
                    "userconsent grant requires subprocess runtime — refuse to run in embedded mode"
                        .to_string(),
                );
            }
        }

        // Phase 3 embedded is batch-only — hard error at prepare,
        // never silent fallback (CellManager may reroute to
        // SubprocessBackend before ever calling prepare on this
        // instance).
        if self.config.interactive {
            return Err(
                "embedded runtime does not support interactive cells in phase 3".to_string(),
            );
        }

        // Read wasm bytes.  `std::fs::read` is blocking — punt to
        // spawn_blocking so the tokio worker isn't held.
        let component_path = self.config.component_path.clone();
        let bytes = tokio::task::spawn_blocking(move || std::fs::read(&component_path))
            .await
            .map_err(|e| format!("component read task join: {}", e))?
            .map_err(|e| format!("read component_path: {}", e))?;
        let arc = Arc::new(bytes);

        // Phase 4 precompile-policy dispatch.
        //
        // Compute the wasm digest and probe the component cache
        // (in-memory + `.cwasm` sidecar, no compile) via
        // `ComponentCache::contains`.  On HIT, always OK — no
        // policy check.  On MISS, dispatch by
        // `config.execution.precompile_policy`:
        //
        // * Soft            — legacy behavior: hot-compile probe on
        //                     spawn_blocking + warn; proceed.
        // * HardFallback    — return the PRECOMPILE_FALLBACK_ERROR
        //                     sentinel; CellManager catches it and
        //                     falls back to SubprocessBackend, matching
        //                     the pattern used for UserConsent grants.
        // * HardRefuse      — return the PRECOMPILE_REFUSE_ERROR
        //                     sentinel; CellManager does NOT catch it,
        //                     the error surfaces at admission.
        let digest = format!("blake3:{}", blake3::hash(&arc).to_hex());
        let cached = self
            .component_cache
            .as_ref()
            .map(|cc| cc.contains(&digest))
            .unwrap_or(false);
        if !cached {
            match self.config.execution.precompile_policy {
                PrecompilePolicy::Soft => {
                    // Legacy path — best-effort `Component::from_binary`
                    // probe + warn.  Proceed regardless.
                    let engine = self.runtime.engine().clone();
                    let bytes_for_check = arc.clone();
                    let compile_check = tokio::task::spawn_blocking(move || {
                        wasmtime::component::Component::from_binary(&engine, &bytes_for_check)
                            .map(|_| ())
                    })
                    .await;
                    match compile_check {
                        Ok(Ok(())) => {
                            tracing::warn!(
                                digest = %digest,
                                policy = "soft",
                                "hot-compiling wasm component in embedded runtime; precompiled artifact recommended for production"
                            );
                        }
                        Ok(Err(e)) => {
                            tracing::warn!(
                                digest = %digest,
                                error = %e,
                                "hot-compiling wasm component in embedded runtime; precompiled artifact recommended for production"
                            );
                        }
                        Err(join_err) => {
                            tracing::warn!(
                                digest = %digest,
                                error = %join_err,
                                "component precompile check task join failed; hot-compile will retry at start"
                            );
                        }
                    }
                }
                PrecompilePolicy::HardFallback => {
                    tracing::warn!(
                        digest = %digest,
                        policy = "hard-fallback",
                        "embedded precompile miss; CellManager will fall back to subprocess"
                    );
                    return Err(format!(
                        "{} (digest={})",
                        PRECOMPILE_FALLBACK_ERROR, digest
                    ));
                }
                PrecompilePolicy::HardRefuse => {
                    tracing::error!(
                        digest = %digest,
                        policy = "hard-refuse",
                        "embedded precompile miss; refusing to hot-compile"
                    );
                    return Err(format!(
                        "{} (digest={}); run POST /v1/artifacts/{}/precompile to warm",
                        PRECOMPILE_REFUSE_ERROR, digest, digest
                    ));
                }
            }
        }
        self.wasm_bytes = Some(arc);

        // Build the MachineWebauthnBroker — same shape CellManager
        // built pre-Phase-3 (see cell.rs pre-refactor).  The
        // manifest, device_key, user_consent tuple is the "grant
        // routing" surface.
        let broker: Arc<dyn HostWebauthnBroker> = Arc::new(MachineWebauthnBroker::new(
            Arc::new(req.capabilities.clone()),
            self.device_key.clone(),
            self.user_consent.clone(),
        ));
        self.webauthn = Some(broker);
        self.machine_id = Some(req.machine_id.clone());
        self.caller_session_id = req.caller_session_id.clone();
        self.env = req.environment.clone();

        Ok(())
    }

    async fn start(&mut self) -> Result<BackendHandle, String> {
        let wasm = self
            .wasm_bytes
            .clone()
            .ok_or("embedded backend not prepared (missing wasm bytes)")?;
        let broker = self
            .webauthn
            .clone()
            .ok_or("embedded backend not prepared (missing webauthn broker)")?;
        let machine_id = self
            .machine_id
            .clone()
            .ok_or("embedded backend not prepared (missing machine_id)")?;

        // Per-cell resource cap.  Wired from the operator ceiling in
        // `execution.cell_memory_max_bytes`.  Clamped to `usize` for
        // wasmtime's `ResourceLimiter` API.
        let mut limits = RuntimeCellLimits::defaults();
        let cap = self.config.execution.cell_memory_max_bytes as usize;
        if cap > 0 {
            limits.memory_size = cap;
        }
        self.resource_limits_snapshot = Some(limits);

        let mut call = BatchInvocation::new(broker, machine_id.clone());
        if let Some(sid) = self.caller_session_id.clone() {
            call = call.with_caller_session_id(sid);
        }
        for (k, v) in &self.env {
            call = call.with_env(k.clone(), v.clone());
        }
        call = call.with_resource_limits(limits);

        // The two duplex pairs act as the stdio bridge — the write
        // halves go into `Runtime::run_batch_streaming` as
        // `AsyncStdoutStream`s; the read halves are pumped into
        // `self.output` by two drain tasks below.  Matches
        // SubprocessBackend batch semantics (stdout + stderr are
        // merged into the same buffer).
        let (stdout_writer, mut stdout_reader) = duplex(64 * 1024);
        let (stderr_writer, mut stderr_reader) = duplex(64 * 1024);

        let runtime_id = format!("task-{}", Uuid::new_v4());
        // Structured lifecycle span for THIS cell — every log line
        // emitted from the guest-runner future (via .instrument())
        // and every host-side info!/warn!/error! in the drain / stop
        // paths carries `cell.runtime_id`, `cell.machine_id`, and
        // `cell.caller_session_id`.  See phase3-isolation-design
        // "audit_and_forensics" for the operator-visible contract.
        let span = tracing::info_span!(
            "cell.embedded",
            runtime_id = %runtime_id,
            machine_id = %machine_id,
            caller_session_id = self.caller_session_id.as_deref().unwrap_or("-"),
        );

        let out_stdout = self.output.clone();
        let out_stderr = self.output.clone();
        let stdout_drain_span = span.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 8192];
            loop {
                match stdout_reader.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        out_stdout.lock().extend_from_slice(&buf[..n]);
                    }
                    Err(_) => break,
                }
            }
        }.instrument(stdout_drain_span));
        let stderr_drain_span = span.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 8192];
            loop {
                match stderr_reader.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        out_stderr.lock().extend_from_slice(&buf[..n]);
                    }
                    Err(_) => break,
                }
            }
        }.instrument(stderr_drain_span));

        // ── panic containment ──
        //
        // Wrap the run_batch_streaming future in
        // `AssertUnwindSafe(fut).catch_unwind()` at the tokio::spawn
        // boundary.  `AssertUnwindSafe` is a **semantic promise**, not
        // a proof — see phase3-isolation-design "panic_containment"
        // for the audit that says our HostCtx state is exclusive to
        // this Store and the `Arc<dyn HostWebauthnBroker>` is
        // read-only shared.  The DeviceKey filesystem code is behind
        // a `parking_lot::Mutex` (Stage 3 clippy gate + parking_lot
        // conversion), so a panic while holding it does NOT poison
        // peer cells.
        //
        // On Err(payload), the tokio task returns
        // `Err(Box<dyn Any + Send>)`; poll_exit maps this to
        // `StopReason::Panic` + `PANIC_EXIT_CODE` and (if the
        // CellManager wired one) invokes the panic-notify callback so
        // the panic_shutdown watchdog can breach on threshold.
        let runtime = self.runtime.clone();
        let task_span = span.clone();
        let fut = async move {
            runtime
                .run_batch_streaming(wasm, call, stdout_writer, stderr_writer)
                .await
        };
        let task = tokio::spawn(
            AssertUnwindSafe(fut)
                .catch_unwind()
                .instrument(task_span),
        );

        span.in_scope(|| {
            tracing::info!("embedded cell spawned");
        });

        self.task = Some(task);
        self.exit_code = None;
        // Fresh start clears any lingering stop_reason from a prior
        // run against this backend (unusual — normally a fresh
        // EmbeddedBackend is constructed per cell — but be safe).
        *self.stop_reason.lock() = None;
        self.span = Some(span);
        self.started_at = Some(std::time::Instant::now());

        Ok(BackendHandle { runtime_id })
    }

    fn poll_exit(&mut self) -> Option<i32> {
        if let Some(code) = self.exit_code {
            return Some(code);
        }
        let finished = self.task.as_ref().map(|h| h.is_finished()).unwrap_or(false);
        if !finished {
            return None;
        }
        // Task is done — take the handle and drive it to completion
        // via try_join.  `.now_or_never()` would work too, but the
        // handle IS finished so `block_in_place` isn't necessary —
        // we just need to poll it once.  Do this via a fresh async
        // block driven synchronously.
        let handle = self.task.take()?;
        let (code, reason) = drive_finished(handle);

        // Only stamp reason if we don't already have one (stop() may
        // have raced ahead and stamped Interrupt).
        {
            let mut slot = self.stop_reason.lock();
            if slot.is_none() {
                *slot = Some(reason.clone());
            }
        }

        // Fire the panic-notify callback ONLY on Panic — the tracker
        // window is Rust-panic-based, not exit-code-based.
        if let StopReason::Panic(ref payload) = reason {
            if let Some(notify) = self.panic_notify.as_ref() {
                notify(payload);
            }
        }

        if let Some(span) = self.span.as_ref() {
            span.in_scope(|| match &reason {
                StopReason::ExitCode(c) => {
                    tracing::info!(exit_code = *c, "embedded cell exited");
                }
                StopReason::Trap(detail) => {
                    tracing::error!(detail = %detail, "embedded cell trapped");
                }
                StopReason::Panic(detail) => {
                    tracing::error!(detail = %detail, "embedded cell panicked (caught)");
                }
                StopReason::Interrupt => {
                    tracing::info!("embedded cell interrupted");
                }
                StopReason::Timeout => {
                    tracing::warn!("embedded cell timed out");
                }
                StopReason::HostError(detail) => {
                    tracing::error!(detail = %detail, "embedded cell host error");
                }
            });
        }
        self.exit_code = Some(code);
        Some(code)
    }

    fn read_output(&self, from: usize) -> Result<(Vec<u8>, usize), String> {
        let out = self.output.lock();
        let total = out.len();
        let start = from.min(total);
        Ok((out[start..].to_vec(), total))
    }

    fn write_input(&self, _data: &[u8]) -> Result<usize, String> {
        // Byte-identical to SubprocessBackend's batch-cell error.
        Err("cell is not interactive (no stdin channel)".into())
    }

    async fn stop(&mut self) -> Result<(), String> {
        // Bump the engine's epoch TWICE — one bump can race with the
        // callback re-arming the deadline; two bumps guarantee the
        // guest observes a delta and traps at its next check.  See
        // phase3-isolation-design "epoch_interruption_wiring".
        let engine = self.runtime.engine();
        engine.increment_epoch();
        engine.increment_epoch();

        // Stamp Interrupt BEFORE the abort — if the task races and
        // resolves as `ExitCode(0)` in the window between abort() and
        // the timeout, poll_exit will still favor its own observed
        // reason (see poll_exit's "only if unset" guard), but our
        // Interrupt is the honest first observation.
        {
            let mut slot = self.stop_reason.lock();
            if slot.is_none() {
                *slot = Some(StopReason::Interrupt);
            }
        }
        if let Some(span) = self.span.as_ref() {
            span.in_scope(|| {
                tracing::info!("embedded cell stop requested");
            });
        }

        if let Some(handle) = self.task.take() {
            handle.abort();
            let _ = tokio::time::timeout(Duration::from_millis(500), handle).await;
        }
        Ok(())
    }

    fn is_interactive(&self) -> bool {
        false
    }

    fn stop_reason(&self) -> Option<StopReason> {
        self.stop_reason.lock().clone()
    }

    fn debug_info(&self, backtrace: bool) -> serde_json::Value {
        let elapsed_ms = self.elapsed().map(|d| d.as_millis() as u64);
        let limits = self.resource_limits_snapshot();
        let reason = self.stop_reason.lock().clone();
        // Best-effort backtrace: for Trap or HostError we already
        // captured the anyhow debug-format in the reason detail.  For
        // a live cell we don't have one.  Phase 4 will plumb the raw
        // `wasmtime::WasmBacktrace` through if it becomes actionable.
        let backtrace_detail = if backtrace {
            match &reason {
                Some(StopReason::Trap(d)) | Some(StopReason::HostError(d)) => {
                    Some(d.clone())
                }
                Some(StopReason::Panic(d)) => Some(format!("panic: {}", d)),
                _ => None,
            }
        } else {
            None
        };
        serde_json::json!({
            "backend": "embedded",
            "elapsed_ms": elapsed_ms,
            "exit_code": self.exit_code,
            "stop_reason": reason,
            "resource_limits": limits.map(|l| serde_json::json!({
                "memory_size_bytes": l.memory_size,
                "table_elements": l.table_elements,
                "instances": l.instances,
                "tables": l.tables,
                "memories": l.memories,
            })),
            "backtrace": backtrace_detail,
        })
    }
}

/// Drive a JoinHandle that is already `is_finished()` to its exit
/// code + structured stop reason.  Since it's finished, `try_join`
/// returns immediately; we poll it once inside a lightweight blocking
/// wrapper.
///
/// The outer JoinHandle carries a `TaskOutput` because we wrapped the
/// guest-runner future in `catch_unwind` at spawn time.
///
/// Mapping table:
///
/// | Outer `TaskOutput`            | inner `anyhow::Result<i32>`      | (code, reason)                |
/// |-------------------------------|----------------------------------|-------------------------------|
/// | `Ok(Ok(code))`                | Ok(code)                         | (code, `ExitCode(code)`)      |
/// | `Ok(Err(e))`                  | trap not downcast to `I32Exit`   | (-1, `Trap(format e)`)        |
/// | `Err(panic_payload)`          | catch_unwind fired               | (PANIC_EXIT_CODE, `Panic(..)`)|
/// | outer `Err(JoinError panic)`  | tokio-side panic (shouldn't happen after catch_unwind) | (PANIC_EXIT_CODE, `Panic(..)`) |
/// | outer `Err(JoinError abort)`  | JoinHandle::abort was called     | (-1, `Interrupt`)             |
fn drive_finished(handle: JoinHandle<TaskOutput>) -> (i32, StopReason) {
    // `handle.is_finished()` is true so `now_or_never()` on the
    // JoinHandle future should resolve — but wrapping in a tokio
    // runtime block here would be circular (we're already inside
    // one).  Instead, take the JoinHandle and use its inner state
    // via a blocking recv — Handle::try_wait would be ideal but
    // tokio's public JoinHandle only exposes async .await.  The
    // sync path is: try polling with a noop waker; since finished,
    // it resolves immediately.
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    fn noop_raw_waker() -> std::task::RawWaker {
        use std::task::{RawWaker, RawWakerVTable};
        static VTABLE: RawWakerVTable =
            RawWakerVTable::new(|_| noop_raw_waker(), |_| {}, |_| {}, |_| {});
        RawWaker::new(std::ptr::null(), &VTABLE)
    }

    let waker = unsafe { std::task::Waker::from_raw(noop_raw_waker()) };
    let mut cx = Context::from_waker(&waker);
    let mut fut = Box::pin(handle);
    match Future::poll(Pin::as_mut(&mut fut), &mut cx) {
        Poll::Ready(Ok(Ok(Ok(code)))) => (code, StopReason::ExitCode(code)),
        Poll::Ready(Ok(Ok(Err(e)))) => {
            let detail = format!("{:?}", e);
            (-1, StopReason::Trap(detail))
        }
        // The catch_unwind wrapper caught a Rust panic in the guest-
        // runner future.  Payload is `Box<dyn Any + Send + 'static>`
        // — try to extract the panic message.
        Poll::Ready(Ok(Err(payload))) => {
            let detail = format_panic_payload(&payload);
            (PANIC_EXIT_CODE, StopReason::Panic(detail))
        }
        Poll::Ready(Err(join_err)) => {
            if join_err.is_panic() {
                // Should be rare — catch_unwind above should have
                // absorbed panics inside the future.  A JoinError
                // panic here means the panic came from OUTSIDE the
                // catch_unwind wrapper (unlikely with our current
                // shape) or from a tokio-internal poll.
                let detail = format!("outer tokio join panic: {}", join_err);
                (PANIC_EXIT_CODE, StopReason::Panic(detail))
            } else {
                // JoinHandle::abort was called (from
                // EmbeddedBackend::stop) or the runtime is shutting
                // down.  Classify as Interrupt.
                (-1, StopReason::Interrupt)
            }
        }
        // `is_finished()` was true so this branch should be
        // unreachable.  Fall through to HostError so operators can
        // spot the diagnostic if it ever happens.
        Poll::Pending => (
            -1,
            StopReason::HostError(
                "JoinHandle::is_finished()=true but poll returned Pending".into(),
            ),
        ),
    }
}

/// Format a catch_unwind panic payload into a human-readable string.
/// Handles both `&'static str` and `String` payloads — the two forms
/// `panic!("msg")` produces.  Falls back to a placeholder for anything
/// else (custom panic types are rare).
fn format_panic_payload(payload: &Box<dyn std::any::Any + Send + 'static>) -> String {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic payload not stringifiable".into()
    }
}
