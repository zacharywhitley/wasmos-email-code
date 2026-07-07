//! [`Runtime`] — the outward-facing embedding entry point.
//!
//! A `Runtime` bundles an `Engine` + `Linker<HostCtx>` (both
//! reusable) so callers can `run_batch` many times without
//! reconstructing wasmtime state.  Each call gets its own `Store`
//! with fresh `WasiCtx` + `ResourceTable`.
//!
//! # Phase 3 Stage 1 delta
//!
//! Adds the primitives execd's `EmbeddedBackend` (Stage 3) will
//! consume:
//!
//! * [`Runtime::run_batch_streaming`] — sibling of `run_batch` that
//!   pipes stdout/stderr into caller-supplied async sinks (typically
//!   the write half of a `tokio::io::duplex` pair).  Returns just the
//!   exit code; the caller is expected to consume the sink to see
//!   what the guest produced.  `run_batch` (unchanged) is still there
//!   for the atomic-at-exit pathfinder tests.
//! * Per-Store [`CellResourceLimits`](crate::CellResourceLimits) —
//!   attached via `store.limiter(|ctx| &mut ctx.limits)`.
//!   `BatchInvocation::with_resource_limits` sets it; the default
//!   (128 MiB memory) is in effect otherwise.
//! * Epoch-based cooperative interruption — `BatchInvocation`'s
//!   `deadline_ticks` field opts in to
//!   `Store::epoch_deadline_async_yield_and_update(1)` so a
//!   CPU-bound guest yields to the tokio scheduler on every tick
//!   of the shared bumper task (see `crate::epoch`).  When
//!   `deadline_ticks` is `None`, the pathfinder u64::MAX shape
//!   from Phase 2 is preserved verbatim — nothing yields, nothing
//!   traps.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use tokio::io::AsyncWrite;
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};
use wasmtime_wasi::cli::AsyncStdoutStream;
use wasmtime_wasi::p2::pipe::MemoryOutputPipe;
use wasmtime_wasi::{I32Exit, WasiCtxBuilder};

use webmachine_duck_extensions::{ContentStore, ExtensionCatalog};
use webmachine_webauthn::HostWebauthnBroker;

use crate::component_cache::CachedComponent;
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

/// Per-call parameters for [`Runtime::run_batch`] and
/// [`Runtime::run_batch_streaming`].  Kept as a struct so future
/// stages can add fields (cell id, cancellation token) without
/// churning the method signature at every call site.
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
    /// Phase 2 Option B — per-cell catalog of DuckDB extension names
    /// mapped to content digests.  Populated by callers that want
    /// the guest to be able to `LOAD <name>` an extension through
    /// the embedded `webmachine:duckdb/extension-loader` interface.
    ///
    /// When `None` — the default — the loader host impl still
    /// resolves the import (so guests that reference the interface
    /// can still instantiate) but every `load()` call returns
    /// `LoaderError::PolicyDenied`.  This is the "belt-and-
    /// suspenders" default from the task brief: a cell that never
    /// opted in to the loader cannot silently load an extension.
    pub extension_catalog: Option<Arc<ExtensionCatalog>>,
    /// Phase 2 Option B — per-cell content store from which the
    /// loader fetches extension `.wasm` blobs by digest.  Same
    /// gating semantics as `extension_catalog`: both must be `Some`
    /// for `load()` to succeed.
    pub extension_content_store: Option<Arc<dyn ContentStore>>,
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
            extension_catalog: None,
            extension_content_store: None,
        }
    }

    /// Wire an extension catalog + content store for the Phase 2
    /// `extension-loader` host impl.  Both are passed together
    /// because either alone is meaningless — the loader needs both
    /// the name→digest map (catalog) and the digest→bytes fetcher
    /// (store).
    ///
    /// After this, a guest that calls
    /// `webmachine:duckdb/extension-loader.load(name)` will resolve
    /// through the catalog + store.  Absent this call, the loader
    /// returns `PolicyDenied` for every load (belt-and-suspenders
    /// default from the task brief).
    pub fn with_extension_loader(
        mut self,
        catalog: Arc<ExtensionCatalog>,
        content_store: Arc<dyn ContentStore>,
    ) -> Self {
        self.extension_catalog = Some(catalog);
        self.extension_content_store = Some(content_store);
        self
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

/// Embedded wasmtime component runtime — Phase 3 Stage 1 shape.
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
    /// an earlier trap, and by execd Stage 3 which passes the engine
    /// into [`crate::start_epoch_bumper`].
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Instantiate `wasm` as a `wasi:cli/command` component, run its
    /// `wasi:cli/run.run` export to completion, and return captured
    /// stdio + the observed exit code.
    ///
    /// `broker` inside `call` is the real async broker the host
    /// `impl` in `host.rs` dispatches into.
    pub async fn run_batch(&self, wasm: &[u8], call: BatchInvocation) -> Result<CapturedRun> {
        // 4 MiB is way more than any pathfinder test needs but small
        // enough that a runaway guest exits with an obvious
        // "capacity exceeded" trap rather than OOM-ing the host.
        let stdout_pipe = MemoryOutputPipe::new(4 * 1024 * 1024);
        let stderr_pipe = MemoryOutputPipe::new(4 * 1024 * 1024);

        let mut builder = WasiCtxBuilder::new();
        builder
            .stdout(stdout_pipe.clone())
            .stderr(stderr_pipe.clone());
        for (k, v) in &call.env {
            builder.env(k, v);
        }
        let wasi = builder.build();

        let exit_code = self.run_common(wasm, wasi, call).await?;

        let stdout = stdout_pipe.contents().to_vec();
        let stderr = stderr_pipe.contents().to_vec();

        Ok(CapturedRun {
            stdout,
            stderr,
            exit_code,
        })
    }

    /// Streaming sibling of [`Runtime::run_batch`] — pipes stdout /
    /// stderr into caller-supplied [`AsyncWrite`] sinks and returns
    /// only the exit code.
    ///
    /// The caller is expected to hold the *read* end of each sink
    /// (typically `tokio::io::duplex`) and consume it in a separate
    /// task while `run_batch_streaming` is executing — this is the
    /// core piece that unblocks a cli-tool cell whose client is
    /// tailing stdout (see phase3-pty-migration-design "stdout_stderr_capture").
    ///
    /// `wasm` is `Arc<Vec<u8>>` so a caller running many concurrent
    /// cells on the same wasm blob (Stage 3's `EmbeddedBackend` will
    /// keep a per-tool cache) does not re-copy the bytes into the
    /// wasmtime call.  Internally we borrow it as `&[u8]` for the
    /// `Component::from_binary` call.
    ///
    /// The sinks are wrapped in
    /// [`wasmtime_wasi::cli::AsyncStdoutStream`] — that's the async
    /// stdio surface wasmtime-wasi 45 exposes for `impl AsyncWrite`
    /// (see `wasmtime-wasi-45.0.3/src/cli/locked_async.rs:137-154`).
    /// A 4 MiB write budget matches the batch-path
    /// `MemoryOutputPipe` cap.
    pub async fn run_batch_streaming<Out, Err>(
        &self,
        wasm: Arc<Vec<u8>>,
        call: BatchInvocation,
        stdout_sink: Out,
        stderr_sink: Err,
    ) -> Result<i32>
    where
        Out: AsyncWrite + Send + Sync + 'static,
        Err: AsyncWrite + Send + Sync + 'static,
    {
        let stdout_stream = AsyncStdoutStream::new(4 * 1024 * 1024, stdout_sink);
        let stderr_stream = AsyncStdoutStream::new(4 * 1024 * 1024, stderr_sink);

        let mut builder = WasiCtxBuilder::new();
        builder.stdout(stdout_stream).stderr(stderr_stream);
        for (k, v) in &call.env {
            builder.env(k, v);
        }
        let wasi = builder.build();

        self.run_common(&wasm, wasi, call).await
    }

    /// Phase 4 cached-component fast path — sibling of
    /// [`Runtime::run_batch`] that takes a pre-compiled
    /// [`CachedComponent`] instead of raw wasm bytes.  The
    /// `Component` inside is `Arc`-cloned into the Store instead of
    /// re-parsed and re-Cranelift-compiled every call — that saves
    /// ~10 ms per start in the pathfinder bench.
    ///
    /// Stage 2 will route the embedded backend through this; existing
    /// callers of [`Runtime::run_batch`] (the pathfinder tests, the
    /// parity bench) keep the raw-bytes API verbatim.
    pub async fn run_batch_with_component(
        &self,
        component: &Arc<CachedComponent>,
        call: BatchInvocation,
    ) -> Result<CapturedRun> {
        let stdout_pipe = MemoryOutputPipe::new(4 * 1024 * 1024);
        let stderr_pipe = MemoryOutputPipe::new(4 * 1024 * 1024);

        let mut builder = WasiCtxBuilder::new();
        builder
            .stdout(stdout_pipe.clone())
            .stderr(stderr_pipe.clone());
        for (k, v) in &call.env {
            builder.env(k, v);
        }
        let wasi = builder.build();

        let exit_code = self
            .run_common_component(component.component(), wasi, call)
            .await?;

        let stdout = stdout_pipe.contents().to_vec();
        let stderr = stderr_pipe.contents().to_vec();
        Ok(CapturedRun {
            stdout,
            stderr,
            exit_code,
        })
    }

    /// Phase 4 cached-component streaming fast path — sibling of
    /// [`Runtime::run_batch_streaming`] that takes a pre-compiled
    /// [`CachedComponent`] instead of raw wasm bytes.
    pub async fn run_batch_streaming_with_component<Out, Err>(
        &self,
        component: &Arc<CachedComponent>,
        call: BatchInvocation,
        stdout_sink: Out,
        stderr_sink: Err,
    ) -> Result<i32>
    where
        Out: AsyncWrite + Send + Sync + 'static,
        Err: AsyncWrite + Send + Sync + 'static,
    {
        let stdout_stream = AsyncStdoutStream::new(4 * 1024 * 1024, stdout_sink);
        let stderr_stream = AsyncStdoutStream::new(4 * 1024 * 1024, stderr_sink);

        let mut builder = WasiCtxBuilder::new();
        builder.stdout(stdout_stream).stderr(stderr_stream);
        for (k, v) in &call.env {
            builder.env(k, v);
        }
        let wasi = builder.build();

        self.run_common_component(component.component(), wasi, call)
            .await
    }

    /// Shared driver for `run_batch` and `run_batch_streaming`.  The
    /// only piece those two variants differ on is the
    /// `WasiCtxBuilder::stdout/stderr` wiring; everything from
    /// `HostCtx` construction through `call_run(&mut store).await` is
    /// identical.
    ///
    /// Kept `async` (not just returning a future) so the `?` at
    /// wasmtime call sites propagates the `Store` borrow scope
    /// cleanly.
    async fn run_common(
        &self,
        wasm: &[u8],
        wasi: wasmtime_wasi::WasiCtx,
        call: BatchInvocation,
    ) -> Result<i32> {
        // Raw-bytes path: parse + Cranelift-compile inline.  Phase 4
        // added `run_batch_with_component` for callers that already
        // hold an `Arc<CachedComponent>` — this method preserves the
        // pre-Phase-4 shape for pathfinder integration tests and the
        // parity benchmark.
        //
        // `wasmtime::Error` deliberately does NOT implement
        // `std::error::Error` (see the "our hands are tied here"
        // comment in wasmtime-internal-core), so `.context()` from
        // anyhow's blanket impl doesn't apply.  Convert first, then
        // decorate.  Same pattern for `Command::instantiate_async`
        // below.
        let component = Component::from_binary(&self.engine, wasm)
            .map_err(anyhow::Error::from)
            .context("compile wasm component")?;
        self.run_common_component(&component, wasi, call).await
    }

    /// Shared driver for the cached-component variants.  Takes a
    /// pre-compiled `&Component` — the raw-bytes entry points invoke
    /// this after their own `Component::from_binary` call; the
    /// `run_batch_with_component` fast path invokes it directly.
    async fn run_common_component(
        &self,
        component: &Component,
        wasi: wasmtime_wasi::WasiCtx,
        call: BatchInvocation,
    ) -> Result<i32> {
        let now_ms: NowMs = call.now_ms.unwrap_or_else(default_now_ms);

        let mut ctx = HostCtx::new(
            wasi,
            call.broker,
            call.machine_id,
            call.caller_session_id,
            now_ms,
            self.engine.clone(),
        );
        if let Some(limits) = call.resource_limits {
            ctx.limits = limits;
        }
        // Phase 2 Option B — wire the loader plumbing onto the ctx
        // BEFORE the store is constructed.  Absent both fields (the
        // BatchInvocation default) the loader Host impl returns
        // `PolicyDenied` for every `load()`, which is the
        // belt-and-suspenders default called out in the task brief.
        ctx.extension_catalog = call.extension_catalog;
        ctx.extension_content_store = call.extension_content_store;

        let mut store = Store::new(&self.engine, ctx);

        // Attach the per-cell resource limiter so `memory.grow` /
        // `table.grow` beyond the cap return -1 to the guest instead
        // of unbounded host allocation.
        store.limiter(|ctx: &mut HostCtx| &mut ctx.limits as &mut dyn wasmtime::ResourceLimiter);

        // Configure epoch behavior.
        match call.deadline_ticks {
            None => {
                // Phase 2 shape — no interruption.  Push deadline out
                // of reach.  If a shared epoch bumper is running,
                // this store simply never checks in with it.
                store.set_epoch_deadline(u64::MAX);
            }
            Some(ticks) => {
                // Cooperative time-slicing.
                store.set_epoch_deadline(ticks);
                store.epoch_deadline_async_yield_and_update(1);
            }
        }

        // `bindings::Command` (no `sync::` prefix) is the async
        // wasi:cli command binding — `instantiate_async` returns a
        // future that awaits linker resolution, and
        // `.call_run(&mut store).await` drives the guest's
        // wasi:cli/run.run export.
        let command = wasmtime_wasi::p2::bindings::Command::instantiate_async(
            &mut store,
            component,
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

        Ok(exit_code)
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
