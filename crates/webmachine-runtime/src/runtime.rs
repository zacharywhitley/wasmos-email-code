//! [`Runtime`] — the outward-facing embedding entry point.
//!
//! A `Runtime` bundles an `Engine` + `Linker<HostCtx>` (both
//! reusable) so callers can `run_batch` many times without
//! reconstructing wasmtime state.  Each call gets its own `Store`
//! with fresh `WasiCtx` + `ResourceTable`.
//!
//! # Phase 2 delta
//!
//! * `run_component` renamed to `run_batch` — Phase 3 will add
//!   `run_interactive` for streaming cli-tools, and having the batch
//!   variant carry that name from day one avoids a churn commit
//!   later.
//! * `run_batch` is now `async fn` — the underlying
//!   `Command::instantiate_async` + `call_run(..).await` chain
//!   requires it, and bindgen's async host trait wants a live async
//!   executor at every wasm call site.
//! * The broker parameter type changes from
//!   `Arc<dyn StubBroker>` (Phase 1's sync stub) to
//!   `Arc<dyn HostWebauthnBroker>` — the real async broker.
//! * `run_batch` grows `machine_id`, `caller_session_id`,
//!   `now_ms`, and an optional `env` map so tests can drive the
//!   guest deterministically (fixed challenge, host-stamped
//!   session).  The pathfinder guest reads these via
//!   `std::env::var(..)`.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};
use wasmtime_wasi::p2::pipe::MemoryOutputPipe;
use wasmtime_wasi::{I32Exit, WasiCtxBuilder};

use webmachine_webauthn::HostWebauthnBroker;

use crate::engine::build_engine;
use crate::host::{HostCtx, NowMs, add_to_linker};
use crate::limits::CellResourceLimits;

/// Stdio + exit-code capture from a completed `run_batch` call.
pub struct CapturedRun {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Exit code the guest observably terminated with:
    ///
    /// * `0` for a graceful `wasi:cli/run.run` returning `Ok(())`.
    /// * `1` for `Err(())` (i.e. rust std `std::process::exit(1)`)
    ///   or any other `I32Exit(n)` — we preserve `n` when it isn't
    ///   1, so future guests that call `wasi:cli/exit.exit-with-code`
    ///   can be validated too.
    pub exit_code: i32,
}

/// Per-call parameters for [`Runtime::run_batch`].  Kept as a struct
/// so Phase 3 can add fields (cell id, resource limits, cancellation
/// token) without churning the method signature at every call site.
pub struct BatchInvocation {
    pub broker: Arc<dyn HostWebauthnBroker>,
    pub machine_id: String,
    pub caller_session_id: Option<String>,
    /// Environment variables the guest sees.  The pathfinder guest
    /// reads its challenge / RP / origin / session-id / machine-id
    /// hints from here.
    pub env: Vec<(String, String)>,
    /// Injected clock.  If `None`, `Runtime` supplies
    /// `SystemTime::now()`.
    pub now_ms: Option<NowMs>,
    /// Per-cell resource caps.  If `None`,
    /// [`CellResourceLimits::defaults`] is used.
    ///
    /// Stage 3's execd derives this per cell from
    /// `ExecutionRequest.resource_limits.memory_bytes` (clamped by
    /// operator ceiling).
    pub resource_limits: Option<CellResourceLimits>,
    /// Epoch-deadline budget, in ticks of the shared epoch bumper
    /// (see [`crate::start_epoch_bumper`]).  When `Some(n)`, the
    /// store is configured with
    /// `set_epoch_deadline(n)` +
    /// `epoch_deadline_async_yield_and_update(1)` — a compute-bound
    /// guest yields to tokio every bumper tick, peer cells get CPU,
    /// and the deadline still bounds total runtime.  When `None`,
    /// the Phase 2 u64::MAX shape is preserved (no interruption).
    pub deadline_ticks: Option<u64>,
}

impl BatchInvocation {
    pub fn new(broker: Arc<dyn HostWebauthnBroker>, machine_id: impl Into<String>) -> Self {
        Self {
            broker,
            machine_id: machine_id.into(),
            caller_session_id: None,
            env: Vec::new(),
            now_ms: None,
            resource_limits: None,
            deadline_ticks: None,
        }
    }

    pub fn with_caller_session_id(mut self, s: impl Into<String>) -> Self {
        self.caller_session_id = Some(s.into());
        self
    }

    pub fn with_env(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.env.push((key.into(), val.into()));
        self
    }

    pub fn with_now_ms(mut self, now_ms: NowMs) -> Self {
        self.now_ms = Some(now_ms);
        self
    }

    /// Override the per-cell resource caps.  See
    /// [`CellResourceLimits`] for the field-by-field defaults.
    pub fn with_resource_limits(mut self, limits: CellResourceLimits) -> Self {
        self.resource_limits = Some(limits);
        self
    }

    /// Set the epoch-deadline budget in bumper ticks.  Passing `0`
    /// would make wasmtime trap immediately on first check, so
    /// callers usually want `>=1`.
    pub fn with_deadline_ticks(mut self, ticks: u64) -> Self {
        self.deadline_ticks = Some(ticks);
        self
    }
}

/// Embedded wasmtime component runtime — Phase 2 shape.
///
/// `Runtime` is `Send + Sync + Clone`-cheap (the Engine is Arc'd
/// inside, the Linker holds only fn-pointers) so a single instance
/// can service many concurrent `run_batch` calls.  The
/// `pathfinder_two_concurrent_calls_share_engine` integration test
/// pins this contract.
pub struct Runtime {
    engine: Engine,
    linker: Linker<HostCtx>,
}

impl Runtime {
    /// Build a fresh runtime.  Cheap — reuse across many runs.
    pub fn new() -> Result<Self> {
        let engine = build_engine()?;
        let mut linker = Linker::<HostCtx>::new(&engine);
        add_to_linker(&mut linker).context("wire wasip2 + broker imports into linker")?;
        Ok(Self { engine, linker })
    }

    /// Access the underlying engine.  Used by tests that want to
    /// prove a subsequent call on the SAME engine still works after
    /// an earlier trap.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Instantiate `wasm` as a `wasi:cli/command` component, run its
    /// `wasi:cli/run.run` export to completion, and return captured
    /// stdio + the observed exit code.
    ///
    /// `broker` is the real async broker the host `impl` in
    /// `host.rs` dispatches into.
    pub async fn run_batch(&self, wasm: &[u8], call: BatchInvocation) -> Result<CapturedRun> {
        // 4 MiB is way more than any pathfinder test needs but small
        // enough that a runaway guest exits with an obvious
        // "capacity exceeded" trap rather than OOM-ing the host.
        let stdout_pipe = MemoryOutputPipe::new(4 * 1024 * 1024);
        let stderr_pipe = MemoryOutputPipe::new(4 * 1024 * 1024);

        let mut builder = WasiCtxBuilder::new();
        builder.stdout(stdout_pipe.clone()).stderr(stderr_pipe.clone());
        for (k, v) in &call.env {
            builder.env(k, v);
        }
        let wasi = builder.build();

        let now_ms: NowMs = call.now_ms.unwrap_or_else(default_now_ms);

        let mut ctx = HostCtx::new(
            wasi,
            call.broker,
            call.machine_id,
            call.caller_session_id,
            now_ms,
        );
        if let Some(limits) = call.resource_limits {
            ctx.limits = limits;
        }
        let mut store = Store::new(&self.engine, ctx);

        // Attach the per-cell resource limiter so `memory.grow` /
        // `table.grow` beyond the cap return -1 to the guest instead
        // of unbounded host allocation.  Stage 3 (execd) derives the
        // caps from ExecConfig + per-request overrides; the runtime
        // just enforces whatever the caller set.
        store.limiter(|ctx: &mut HostCtx| &mut ctx.limits as &mut dyn wasmtime::ResourceLimiter);

        // Configure epoch behaviour.  Without a deadline, the Phase
        // 2 shape (u64::MAX = no interruption) is preserved; with
        // one, we opt into cooperative time-slicing via the shared
        // epoch bumper.
        match call.deadline_ticks {
            None => {
                // No interruption.  If a shared epoch bumper is
                // running on the same engine, this store simply
                // never checks in with it.
                store.set_epoch_deadline(u64::MAX);
            }
            Some(ticks) => {
                // Cooperative time-slicing.
                // `set_epoch_deadline(ticks)` bounds the total run
                // to `ticks` bumper ticks.
                // `epoch_deadline_async_yield_and_update(1)` makes
                // wasmtime yield to tokio on every 1-tick check-in
                // and re-arm the deadline for +1 tick — cooperative
                // multitasking works, peer cells get CPU.  Combined
                // effect: the guest keeps running with visible
                // progress until the total tick budget is exhausted.
                store.set_epoch_deadline(ticks);
                store.epoch_deadline_async_yield_and_update(1);
            }
        }

        // `wasmtime::Error` deliberately does NOT implement
        // `std::error::Error` (see the "our hands are tied here"
        // comment in wasmtime-internal-core), so `.context()` from
        // anyhow's blanket impl doesn't apply.  Convert first, then
        // decorate.  Same pattern for `Command::instantiate_async`
        // below.
        let component = Component::from_binary(&self.engine, wasm)
            .map_err(anyhow::Error::from)
            .context("compile wasm component")?;

        // `bindings::Command` (no `sync::` prefix) is the async
        // wasi:cli command binding — `instantiate_async` returns a
        // future that awaits linker resolution, and
        // `.call_run(&mut store).await` drives the guest's
        // wasi:cli/run.run export.
        let command = wasmtime_wasi::p2::bindings::Command::instantiate_async(
            &mut store,
            &component,
            &self.linker,
        )
        .await
        .map_err(anyhow::Error::from)
        .context("instantiate component against linker")?;

        let run_result = command.wasi_cli_run().call_run(&mut store).await;

        let exit_code = match run_result {
            Ok(Ok(())) => 0,
            Ok(Err(())) => 1,
            Err(e) => {
                // wasi:cli/exit.exit hands us back a wasmtime error
                // whose downcast target is `I32Exit(n)` (a tuple
                // struct wrapping the exit code).  Preserve n.  We
                // convert to anyhow first so the downcast has the
                // familiar API — wasmtime::Error exposes essentially
                // the same surface but with a slightly different
                // trait bound, and the anyhow round-trip is free.
                let e: anyhow::Error = e.into();
                if let Some(exit) = e.downcast_ref::<I32Exit>() {
                    exit.0
                } else {
                    return Err(e.context("guest trapped during run"));
                }
            }
        };

        let stdout = stdout_pipe.contents().to_vec();
        let stderr = stderr_pipe.contents().to_vec();

        Ok(CapturedRun {
            stdout,
            stderr,
            exit_code,
        })
    }
}

/// Default `now_ms` — wall-clock milliseconds since UNIX epoch.
///
/// Tests always inject a fake clock via
/// `BatchInvocation::with_now_ms` so the `issued_at_ms` field is
/// deterministic; this is only used when the caller (execd, in
/// Phase 3) doesn't supply one.
fn default_now_ms() -> NowMs {
    Arc::new(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    })
}
