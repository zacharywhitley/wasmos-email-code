//! Standalone wasmtime host for `browser:webgpu@0.8.0`.
//!
//! Public surface:
//! - [`HostState`] — the per-store state a wasmtime `Linker` binds
//!   `browser:webgpu` imports against, plus the WASI plumbing needed
//!   to run `wasi:cli/run` components.
//! - [`add_to_linker`] — one call wires every `browser:webgpu`
//!   interface + its resource traits into a `Linker`, alongside the
//!   `wasi:cli`/`wasi:io`/`wasi:filesystem`/… surface needed by
//!   command-shaped components.
//! - [`run_component`] — convenience entry that loads a component
//!   file, links WASI + browser:webgpu, and runs its `wasi:cli/run`
//!   export to completion. The standalone binary in `src/main.rs`
//!   is a thin CLI wrapper around this function.
//!
//! Every WIT method on `browser:webgpu/gpu@0.8.0` that the compute
//! tier of cognition's inference lane exercises is implemented against
//! `wgpu` 26 (see [`impls`]). Render-path methods remain
//! `unimplemented!()` — those fill in when VTK drives the render lane.

pub mod bindings;
pub mod handle_table;
pub mod impls;

use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result};
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Engine, Store};
use wasmtime_wasi::{DirPerms, FilePerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

/// Per-store state. Carries the WIT resource table + wgpu instance
/// (via [`handle_table::GpuState`]) alongside the WASI context that
/// `wasi:cli/run` needs.
pub struct HostState {
    pub gpu: handle_table::GpuState,
    pub wasi: WasiCtx,
    pub wasi_table: ResourceTable,
}

impl Default for HostState {
    fn default() -> Self {
        Self::new()
    }
}

impl HostState {
    pub fn new() -> Self {
        let wasi = WasiCtxBuilder::new().inherit_stdio().inherit_env().build();
        Self {
            gpu: handle_table::GpuState::new(),
            wasi,
            wasi_table: ResourceTable::new(),
        }
    }

    /// Constructor variant that honors caller-supplied WASI preopens,
    /// argv, and environment. Landed by M18.9-A so the standalone
    /// binary can wire an `INFLECT_MODEL_DIR` env var + a `/models`
    /// preopen for the cognition wasi-nn-tvm satisfier without
    /// requiring the host process to already have those in scope.
    ///
    /// - `argv` populates `wasi:cli/environment.get-arguments()`.
    ///   Passed verbatim; the binary's own name is not prepended (the
    ///   guest's `std::env::args()` iterator starts with whatever the
    ///   caller puts first, so a caller that wants argv[0] to match
    ///   POSIX convention should include it).
    /// - `dirs` are `(host, guest)` pairs mounted read-only with the
    ///   host's ambient authority. Cognition's wasi-nn-tvm satisfier
    ///   only calls `std::fs::read` against its preopen root, so
    ///   read-only permissions are sufficient for M18.9-A.
    /// - `env`: `Some(v)` uses the exact list; `None` inherits the
    ///   host process's environment (matches the zero-arg constructor's
    ///   behavior for backward compatibility).
    pub fn new_with_wasi(
        argv: &[String],
        dirs: &[(std::path::PathBuf, String)],
        env: Option<&[(String, String)]>,
    ) -> Result<Self> {
        let mut builder = WasiCtxBuilder::new();
        builder.inherit_stdio();

        if !argv.is_empty() {
            builder.args(argv);
        }

        match env {
            Some(pairs) => {
                builder.envs(pairs);
            }
            None => {
                builder.inherit_env();
            }
        }

        for (host, guest) in dirs {
            builder
                .preopened_dir(host, guest, DirPerms::READ, FilePerms::READ)
                .map_err(anyhow::Error::from)
                .with_context(|| {
                    format!(
                        "opening preopen host={:?} guest={guest:?}",
                        host.display()
                    )
                })?;
        }

        Ok(Self {
            gpu: handle_table::GpuState::new(),
            wasi: builder.build(),
            wasi_table: ResourceTable::new(),
        })
    }
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.wasi_table,
        }
    }
}

/// Wire only `browser:webgpu@0.8.0` (types + gpu, including every
/// resource-drop slot) into a wasmtime component `Linker`.
///
/// Split out from [`add_to_linker`] so callers that only satisfy the
/// browser:webgpu surface — e.g. unit tests loading a guest component
/// that imports gpu but does not link WASI — can skip the WASI wire-up.
pub fn add_webgpu_to_linker(linker: &mut Linker<HostState>) -> Result<()> {
    bindings::Linker::add_to_linker::<HostState, HasSelf<HostState>>(linker, |s| s)
        .map_err(anyhow::Error::from)
        .context("wiring browser:webgpu@0.8.0 into linker")
}

/// Wire every host interface a `wasi:cli/command` + `browser:webgpu`
/// consumer imports into a wasmtime component `Linker`:
///
/// - `wasi:cli/*`, `wasi:io/*`, `wasi:filesystem/*`, `wasi:clocks/*`,
///   `wasi:random/*`, `wasi:sockets/*` — via
///   [`wasmtime_wasi::p2::add_to_linker_sync`], matching the
///   synchronous execution model documented in
///   [`crate::run_component`].
/// - `browser:webgpu/types@0.8.0` and `browser:webgpu/gpu@0.8.0` —
///   via [`add_webgpu_to_linker`], which registers each free function
///   and every resource-drop slot for the 20 WIT resources declared
///   in `browser:webgpu/gpu`.
pub fn add_to_linker(linker: &mut Linker<HostState>) -> Result<()> {
    wasmtime_wasi::p2::add_to_linker_sync(linker)
        .map_err(anyhow::Error::from)
        .context("wiring wasi:cli/wasi:io/wasi:filesystem into linker")?;
    add_webgpu_to_linker(linker)
}

/// Load a `.wasm` component from disk, link WASI + `browser:webgpu`,
/// and run its `wasi:cli/run` export to completion.
///
/// Returns `Ok(())` when the guest's `run` exits normally.
/// Returns `Err(_)` when the guest returns the error variant or when
/// the host trapped during execution — the caller (typically
/// [`main`](../browser_webgpu_host/fn.main.html)) picks an exit code
/// from the returned `Result`.
///
/// Execution is synchronous end-to-end: this crate's async choice is
/// block-on-completion (see the README `Async model` section), so the
/// wasmtime store is configured without async support and WASI is
/// wired via the sync bindings.
pub fn run_component(engine: &Engine, path: impl AsRef<Path>) -> Result<()> {
    run_component_with_wasi_config(engine, path, &[], &[], None)
}

/// Same shape as [`run_component`], but accepts caller-supplied WASI
/// argv / preopens / env. Introduced by M18.9-A to support the
/// cognition wasi-nn-tvm regression, which requires:
///
/// - An `INFLECT_MODEL_DIR` env var so the satisfier knows the preopen
///   root (`/models` by convention).
/// - A preopen mapping the host's `nano-tvm/` directory to `/models`
///   in the guest, so the satisfier's `std::fs::read` sees the
///   decoder tar + graph-io.json sidecar.
/// - A `WASI_NN_SMOKE_MODEL_DIR` env var the smoke consumer's
///   `wasi:cli/run` implementation reads.
///
/// See the crate-level docstring for the CLI-level option shape.
pub fn run_component_with_wasi_config(
    engine: &Engine,
    path: impl AsRef<Path>,
    argv: &[String],
    dirs: &[(std::path::PathBuf, String)],
    env: Option<&[(String, String)]>,
) -> Result<()> {
    let path_ref = path.as_ref();
    let component = Component::from_file(engine, path_ref)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component from {path_ref:?}"))?;
    let mut linker: Linker<HostState> = Linker::new(engine);
    add_to_linker(&mut linker)?;
    let state = HostState::new_with_wasi(argv, dirs, env)?;
    let mut store: Store<HostState> = Store::new(engine, state);
    let command = wasmtime_wasi::p2::bindings::sync::Command::instantiate(
        &mut store, &component, &linker,
    )
    .map_err(anyhow::Error::from)
    .context("instantiating wasi:cli/command component")?;
    let program_result = command
        .wasi_cli_run()
        .call_run(&mut store)
        .map_err(anyhow::Error::from)
        .context("invoking wasi:cli/run.run()")?;
    program_result.map_err(|()| {
        anyhow::anyhow!("guest program returned Err(()) from wasi:cli/run.run()")
    })
}

/// Repeat-mode entry: caches `Engine + Linker + Component` across
/// `repeat` invocations, reinstantiates a fresh `Store + Instance`
/// per iteration, and emits `TIMING:` lines on stderr for each
/// per-phase duration.
///
/// Cache boundary rationale (see M18 host cold-start breakdown):
///
/// - `Engine` is process-immutable and thread-safe; caller passes one.
/// - `Component::from_file` parses + validates the 21 MB ORT-wasm
///   binary (dominant setup cost on macOS/arm64: ~few hundred ms).
///   Immutable after construction — cache once.
/// - `Linker` is immutable after `add_to_linker` registers every
///   `browser:webgpu` slot + WASI import. Cheap (~µs) but no reason
///   to rebuild it.
/// - `Store + HostState + Instance` MUST be fresh per iteration:
///   `wgpu::Instance` lives inside `HostState`, and the guest expects
///   an empty `wasi:nn`-shaped resource table + stdout/stderr streams
///   from a clean starting state.
///
/// Timing lines emitted:
///
/// ```text
/// TIMING: phase=component_from_file ms=<f>
/// TIMING: phase=linker_setup ms=<f>
/// TIMING: iter=<i> state_ms=<f> instantiate_ms=<f> run_ms=<f> iter_wall_ms=<f>
/// ```
///
/// The bench aggregator in `onnxruntime-wasm/scripts/bench-*` reads
/// the guest's `INFERENCE_MS=` marker from stdout; the host's
/// `TIMING:` lines land on stderr and do not collide.
pub fn run_component_repeat(
    engine: &Engine,
    path: impl AsRef<Path>,
    argv: &[String],
    dirs: &[(std::path::PathBuf, String)],
    env: Option<&[(String, String)]>,
    repeat: usize,
) -> Result<()> {
    if repeat == 0 {
        anyhow::bail!("--repeat N: N must be >= 1");
    }
    let path_ref = path.as_ref();

    let t_comp = Instant::now();
    let component = Component::from_file(engine, path_ref)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component from {path_ref:?}"))?;
    let component_ms = t_comp.elapsed().as_secs_f64() * 1000.0;
    eprintln!("TIMING: phase=component_from_file ms={component_ms:.3}");

    let t_link = Instant::now();
    let mut linker: Linker<HostState> = Linker::new(engine);
    add_to_linker(&mut linker)?;
    let linker_ms = t_link.elapsed().as_secs_f64() * 1000.0;
    eprintln!("TIMING: phase=linker_setup ms={linker_ms:.3}");

    for i in 0..repeat {
        let t_iter = Instant::now();

        let t_state = Instant::now();
        let state = HostState::new_with_wasi(argv, dirs, env)?;
        let mut store: Store<HostState> = Store::new(engine, state);
        let state_ms = t_state.elapsed().as_secs_f64() * 1000.0;

        let t_inst = Instant::now();
        let command = wasmtime_wasi::p2::bindings::sync::Command::instantiate(
            &mut store, &component, &linker,
        )
        .map_err(anyhow::Error::from)
        .context("instantiating wasi:cli/command component")?;
        let instantiate_ms = t_inst.elapsed().as_secs_f64() * 1000.0;

        let t_run = Instant::now();
        let program_result = command
            .wasi_cli_run()
            .call_run(&mut store)
            .map_err(anyhow::Error::from)
            .context("invoking wasi:cli/run.run()")?;
        let run_ms = t_run.elapsed().as_secs_f64() * 1000.0;

        let iter_wall_ms = t_iter.elapsed().as_secs_f64() * 1000.0;
        eprintln!(
            "TIMING: iter={i} state_ms={state_ms:.3} instantiate_ms={instantiate_ms:.3} run_ms={run_ms:.3} iter_wall_ms={iter_wall_ms:.3}"
        );

        program_result.map_err(|()| {
            anyhow::anyhow!(
                "guest program returned Err(()) from wasi:cli/run.run() (iter {i})"
            )
        })?;
    }
    Ok(())
}
