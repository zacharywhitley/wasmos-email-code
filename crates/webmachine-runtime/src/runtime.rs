//! [`Runtime`] — the outward-facing embedding entry point.
//!
//! A `Runtime` bundles an `Engine` + `Linker<HostCtx>` (both
//! reusable) so callers can `run_component` many times without
//! reconstructing wasmtime state.  Each call gets its own `Store`
//! with fresh `WasiCtx` + `ResourceTable`.
//!
//! Phase 2 will change `run_component` to `async fn` and flip
//! `Runtime::new` to install async bindings.  Everything else stays.

use std::sync::Arc;

use anyhow::{Context, Result};
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};
use wasmtime_wasi::p2::pipe::MemoryOutputPipe;
use wasmtime_wasi::{I32Exit, WasiCtxBuilder};

use crate::engine::build_engine;
use crate::host::{HostCtx, StubBroker, add_to_linker};

/// Stdio + exit-code capture from a completed `run_component` call.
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

/// Embedded wasmtime component runtime — Phase 1 shape.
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

    /// Instantiate `wasm` as a `wasi:cli/command` component, run its
    /// `wasi:cli/run.run` export to completion, and return captured
    /// stdio + the observed exit code.
    ///
    /// `broker` is the Phase-1 [`StubBroker`] the host `impl` in
    /// `host.rs` dispatches into.  Phase 2 will replace this with the
    /// real `Arc<dyn HostWebauthnBroker>` and turn this method
    /// `async`.
    pub fn run_component(
        &self,
        wasm: &[u8],
        broker: Arc<dyn StubBroker>,
    ) -> Result<CapturedRun> {
        // 4 MiB is way more than either integration test needs but
        // small enough that a runaway guest exits with an obvious
        // "capacity exceeded" trap rather than OOM-ing the host.
        let stdout_pipe = MemoryOutputPipe::new(4 * 1024 * 1024);
        let stderr_pipe = MemoryOutputPipe::new(4 * 1024 * 1024);

        let wasi = WasiCtxBuilder::new()
            .stdout(stdout_pipe.clone())
            .stderr(stderr_pipe.clone())
            .build();

        let ctx = HostCtx {
            wasi,
            table: wasmtime::component::ResourceTable::new(),
            broker,
        };
        let mut store = Store::new(&self.engine, ctx);

        // `wasmtime::Error` deliberately does NOT implement
        // `std::error::Error` (see the "our hands are tied here"
        // comment in wasmtime-internal-core), so `.context()` from
        // anyhow's blanket impl doesn't apply.  Convert first, then
        // decorate.  Same pattern for `Command::instantiate` below.
        let component = Component::from_binary(&self.engine, wasm)
            .map_err(anyhow::Error::from)
            .context("compile wasm component")?;

        // `bindings::sync::Command` is the sync-lifted wasi:cli
        // command binding — it wraps `linker.instantiate(&component)`
        // plus a lookup of the `wasi:cli/run.run` export.
        let command = wasmtime_wasi::p2::bindings::sync::Command::instantiate(
            &mut store,
            &component,
            &self.linker,
        )
        .map_err(anyhow::Error::from)
        .context("instantiate component against linker")?;

        // `call_run` returns `Result<Result<(), ()>>`:
        //   * outer Result: wasmtime traps, including `I32Exit`
        //     raised by `wasi:cli/exit.exit`
        //   * inner Result: the guest's own `Ok(())`/`Err(())` from
        //     its `run` export
        let run_result = command.wasi_cli_run().call_run(&mut store);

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
