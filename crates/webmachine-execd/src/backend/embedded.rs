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

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, duplex};
use tokio::task::JoinHandle;
use uuid::Uuid;

use webmachine_runtime::{
    BatchInvocation, CellResourceLimits as RuntimeCellLimits, HostWebauthnBroker,
    MachineWebauthnBroker, Runtime,
};
use webmachine_types::capability::WebauthnMode;
use webmachine_types::execution::ExecutionRequest;
use webmachine_webauthn::{DeviceKeyBroker, UserConsentClient};

use crate::config::ExecConfig;

use super::{BackendHandle, CellBackend};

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
    /// `poll_exit`/`stop`.
    task: Option<JoinHandle<anyhow::Result<i32>>>,
    /// Memoized exit code once `poll_exit` observes termination.
    exit_code: Option<i32>,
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
            wasm_bytes: None,
            webauthn: None,
            machine_id: None,
            caller_session_id: None,
            env: Vec::new(),
            output: Arc::new(Mutex::new(Vec::new())),
            task: None,
            exit_code: None,
        }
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

        // (User decision 2) Precompile softness — best-effort
        // `Component::from_binary` on spawn_blocking.  Warn on
        // failure, proceed anyway.  A real cold compile will happen
        // again inside `run_common`, but for now we surface the
        // "please precompile in production" nudge in the log.
        let engine = self.runtime.engine().clone();
        let bytes_for_check = arc.clone();
        let compile_check = tokio::task::spawn_blocking(move || {
            wasmtime::component::Component::from_binary(&engine, &bytes_for_check).map(|_| ())
        })
        .await;
        match compile_check {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                tracing::warn!(
                    error = %e,
                    "hot-compiling wasm component in embedded runtime; precompiled artifact recommended for production"
                );
            }
            Err(join_err) => {
                tracing::warn!(
                    error = %join_err,
                    "component precompile check task join failed; hot-compile will retry at start"
                );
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

        let mut call = BatchInvocation::new(broker, machine_id);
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

        let out_stdout = self.output.clone();
        let out_stderr = self.output.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 8192];
            loop {
                match stdout_reader.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        if let Ok(mut o) = out_stdout.lock() {
                            o.extend_from_slice(&buf[..n]);
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        tokio::spawn(async move {
            let mut buf = [0u8; 8192];
            loop {
                match stderr_reader.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        if let Ok(mut o) = out_stderr.lock() {
                            o.extend_from_slice(&buf[..n]);
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        let runtime = self.runtime.clone();
        let task = tokio::spawn(async move {
            runtime
                .run_batch_streaming(wasm, call, stdout_writer, stderr_writer)
                .await
        });

        let runtime_id = format!("task-{}", Uuid::new_v4());
        self.task = Some(task);
        self.exit_code = None;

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
        let code = drive_finished(handle);
        self.exit_code = Some(code);
        Some(code)
    }

    fn read_output(&self, from: usize) -> Result<(Vec<u8>, usize), String> {
        let out = self.output.lock().map_err(|_| "output lock poisoned")?;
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

        if let Some(handle) = self.task.take() {
            handle.abort();
            let _ = tokio::time::timeout(Duration::from_millis(500), handle).await;
        }
        Ok(())
    }

    fn is_interactive(&self) -> bool {
        false
    }
}

/// Drive a JoinHandle that is already `is_finished()` to its exit
/// code.  Since it's finished, `try_join` returns immediately; we
/// poll it once inside a lightweight blocking wrapper.
///
/// Recovered exit codes:
///
/// * `Ok(Ok(code))` — the `run_batch_streaming` returned `Ok(code)`.
/// * `Ok(Err(_))` — anyhow error inside `run_common` (guest trap not
///   downcast to `I32Exit`).  Recorded as `-1` — same convention as
///   `SubprocessBackend`'s `child.try_wait().code().unwrap_or(-1)`.
/// * `Err(_)` — the task panicked or was aborted.  Recorded as `-1`.
fn drive_finished(handle: JoinHandle<anyhow::Result<i32>>) -> i32 {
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
        Poll::Ready(Ok(Ok(code))) => code,
        Poll::Ready(Ok(Err(e))) => {
            tracing::error!(error = %e, "embedded cell guest returned error");
            -1
        }
        Poll::Ready(Err(join_err)) => {
            if join_err.is_panic() {
                tracing::error!(error = %join_err, "embedded cell task panicked");
            } else {
                tracing::warn!(error = %join_err, "embedded cell task aborted");
            }
            -1
        }
        // `is_finished()` was true so this branch should be
        // unreachable.  If somehow the JoinHandle is not yet
        // resolved, treat as still-running.  We can't return
        // `None` from this helper so we return -1 as a very-
        // unlikely fallback.  The `poll_exit` caller has already
        // dropped the handle, so we can't recover — log loud.
        Poll::Pending => {
            tracing::error!(
                "embedded cell JoinHandle::is_finished()=true but poll returned Pending; recording exit=-1"
            );
            -1
        }
    }
}
