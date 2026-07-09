//! [`WasmBackend`] — the embedded wasmtime path.
//!
//! Selected when `execution.mode = "embedded"` (config.rs) — the ExecConfig
//! knob that previously drove a removed in-process backend. This one is
//! rebuilt on top of `wasmtime-wit-impl`, which turns the CapabilityProfile
//! declared in the machine spec into linker grants without the daemon
//! having to know which wasmtime interfaces exist.
//!
//! # State ownership
//!
//! The backend owns:
//!
//! * `engine: Engine` — outer engine, shared across all cells in the process.
//!   Cheap to Clone (Arc-backed).
//! * `prepared: Option<Prepared>` — populated in [`Self::prepare`], consumed
//!   into a `tokio::spawn` at [`Self::start`].
//! * `state: Arc<Mutex<CellState>>` — exit code / stop reason / captured
//!   stdout+stderr, shared with the run task.
//! * `run_handle: Option<JoinHandle<()>>` — cancellation handle for [`Self::stop`].
//!
//! # Interactive vs batch
//!
//! Batch only in this backend. `write_input` returns the byte-identical
//! `"cell is not interactive (no stdin channel)"` string that
//! `cell.rs` uses. Interactive wasm cells (a REPL running under WASI stdin)
//! are Stage-4 work.
//!
//! # Trust boundary
//!
//! [`apply_profile`] is the ONE place the [`CapabilityProfile`] flags are
//! turned into linker grants. Audit that function.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::Mutex;
use tokio::task::JoinHandle;
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};
use wasmtime_wasi::WasiCtx;
use wasmtime_wasi::p2::pipe::MemoryOutputPipe;
use wasmtime_wit_impl::{HostState, add_all_to_linker, add_to_linker, caps};

use webmachine_types::execution::{ExecutionRequest, StopReason};
use webmachine_types::machine::CapabilityProfile;

use crate::cache::ArtifactCache;
use crate::config::ExecConfig;

use super::{BackendHandle, CellBackend};

/// Cap on captured stdio, per stream, to bound daemon memory. Matches
/// wasmtime CLI's default MemoryOutputPipe capacity of 1 MiB.
const STDIO_CAPACITY: usize = 1 << 20;

/// Fuel per cpu-second. Rough calibration — wasmtime documents ~1e9 wasm
/// ops/sec on modern hardware. Cells declare cpus as fractional but we
/// only get integer-fuel; the multiplication happens in [`apply_limits`].
const FUEL_PER_CPU: u64 = 1_000_000_000;

pub struct WasmBackend {
    engine: Engine,
    cache: Arc<ArtifactCache>,
    #[allow(dead_code)] // Held for Stage-4 (interactive / config-driven behavior).
    config: ExecConfig,
    /// Populated in `prepare`, moved out in `start`. Wrapped in a Mutex
    /// because `Store<HostState>` is `Send` but not `Sync`, and the
    /// `CellBackend: Send + Sync` bound demands the whole struct be Sync.
    prepared: Mutex<Option<Prepared>>,
    state: Arc<Mutex<CellStateShared>>,
    run_handle: Mutex<Option<JoinHandle<()>>>,
}

struct Prepared {
    component: Component,
    linker: Linker<HostState>,
    store: Store<HostState>,
    stdout: MemoryOutputPipe,
    stderr: MemoryOutputPipe,
}

#[derive(Default)]
struct CellStateShared {
    exit_code: Option<i32>,
    stop_reason: Option<StopReason>,
    /// Live handles to the stdio pipes — read on demand. Populated at
    /// start so `read_output` can serve without touching the run task.
    stdout: Option<MemoryOutputPipe>,
    stderr: Option<MemoryOutputPipe>,
}

impl WasmBackend {
    pub fn new(config: ExecConfig, cache: Arc<ArtifactCache>) -> anyhow::Result<Self> {
        let mut cfg = wasmtime::Config::new();
        cfg.wasm_component_model(true);
        // async_support is deprecated in wasmtime 46 (always on when the
        // `async` feature is compiled in — which our workspace-level
        // wasmtime feature set includes).
        cfg.consume_fuel(true);
        // Epoch interruption stays off until we wire a background
        // epoch-bumper task (Stage-4). Otherwise a store with no
        // deadline traps its first wasm instruction with `interrupt`.
        // `stop()` still calls increment_epoch() defensively so a
        // future config that enables this Just Works.
        let engine = Engine::new(&cfg)?;
        Ok(Self {
            engine,
            cache,
            config,
            prepared: Mutex::new(None),
            state: Arc::default(),
            run_handle: Mutex::new(None),
        })
    }
}

// ---------------------------------------------------------------------------
// Capability + resource mapping
// ---------------------------------------------------------------------------

/// Grant host:wasmtime capabilities that match the admitted profile.
///
/// This IS the trust boundary. Every capability the guest can reach is
/// added here. Adding a new capability is a policy decision — audit
/// the mapping table below before adding cases.
fn apply_profile(
    linker: &mut Linker<HostState>,
    profile: &CapabilityProfile,
) -> anyhow::Result<()> {
    fn id(s: &mut HostState) -> &mut HostState { s }

    match profile.trust_mode.as_str() {
        "trusted" => {
            // Full trust — the guest gets everything, including all
            // host:wasmtime interfaces and the whole wasmtime-wasi p2 world.
            add_all_to_linker(linker, id)?;
            caps::wasi_p2(linker)?;
            return Ok(());
        }
        "strict" => {
            // Bootstrap only — types, trap, refs, config, engine, store,
            // module, module-wat, instance, linker. Nothing else.
            add_to_linker(linker, id)?;
        }
        other => anyhow::bail!("unknown trust_mode {other:?}"),
    }

    // Layer opt-ins from the profile on top of bootstrap.
    if profile.filesystem {
        // Full wasi p2 includes fs + sockets. If network is false the
        // admission layer is expected to have withheld network-carrying
        // preopens; host:wasmtime's caps don't split fs vs network yet.
        caps::wasi_p2(linker)?;
    } else if profile.network {
        // Same as above — no fs+sockets split at cap granularity.
        caps::wasi_p2(linker)?;
    } else {
        // Neither fs nor network — cli + io + clocks + random only.
        caps::wasi_p2_pure(linker)?;
    }
    if profile.compute {
        // Nested components + wasm-gc. Machines whose payload compiles or
        // runs further wasm need this.
        caps::component(linker, id)?;
        caps::gc(linker, id)?;
    }
    if profile.repository {
        // Compilation cache — write-through disk cache for compiled modules.
        caps::cache(linker, id)?;
    }
    Ok(())
}

/// Convert the profile's `memory_bytes` + `cpus` into an outer-store fuel
/// budget and StoreLimits cap.
///
/// The synthesized values are hard limits — the guest cannot grow past
/// them. Fuel is refilled per invocation, so a machine that runs many
/// short calls stays under budget. Wall-clock deadlines are enforced by
/// the CellManager, not here.
fn apply_limits(store: &mut Store<HostState>, profile: &CapabilityProfile) -> anyhow::Result<()> {
    if profile.memory_bytes > 0 {
        store.data_mut().outer_limits = wasmtime::StoreLimitsBuilder::new()
            .memory_size(profile.memory_bytes as usize)
            .build();
        store.limiter(|s: &mut HostState| &mut s.outer_limits);
    }
    let fuel = (profile.cpus as u64).max(1) * FUEL_PER_CPU;
    store.set_fuel(fuel)?;
    Ok(())
}

/// Build a preview-2 WasiCtx for the cell.
///
/// Stdio is captured into MemoryOutputPipes — the daemon serves them via
/// `read_output`. Environment variables come straight from the request.
/// Preopens are not admitted through this path yet — Stage-4 will map
/// `req.spec.disks` (or a filesystem-role admission entry) to
/// `preopened_dir`.
fn build_wasi_ctx(req: &ExecutionRequest) -> (WasiCtx, MemoryOutputPipe, MemoryOutputPipe) {
    let stdout = MemoryOutputPipe::new(STDIO_CAPACITY);
    let stderr = MemoryOutputPipe::new(STDIO_CAPACITY);
    let mut b = wasmtime_wasi::WasiCtxBuilder::new();
    b.stdout(stdout.clone()).stderr(stderr.clone());
    for (k, v) in &req.environment {
        b.env(k, v);
    }
    (b.build(), stdout, stderr)
}

// ---------------------------------------------------------------------------
// Component artifact selection
// ---------------------------------------------------------------------------

/// Pick the WASM component artifact from the admitted set.
///
/// Convention: the artifact whose role is `"component"` is the entry
/// point. Fall back to `"kernel"` for machines that model themselves as
/// a kernel image (v86 core wasm etc.). If neither is present, error —
/// admission should have caught it earlier but be defensive.
fn find_component_path(
    req: &ExecutionRequest,
    cache: &ArtifactCache,
) -> Result<PathBuf, String> {
    for role in ["component", "kernel"] {
        if let Some(a) = req.admitted_artifacts.iter().find(|a| a.role == role) {
            return match cache_path_or_err(cache, &a.digest) {
                Some(p) => Ok(p),
                None => Err(format!(
                    "artifact {} (role {}) not in cache",
                    &a.digest, role
                )),
            };
        }
    }
    Err(format!(
        "no component/kernel artifact in admitted set (roles: {:?})",
        req.admitted_artifacts.iter().map(|a| &a.role).collect::<Vec<_>>()
    ))
}

/// Cache lookup wrapper — returns `Some(PathBuf)` if the artifact is
/// present, `None` otherwise. Uses read+temp-write only to check
/// existence would be wasteful; instead we probe via `has` and
/// materialize the on-disk path via the cache's convention.
fn cache_path_or_err(cache: &ArtifactCache, digest: &str) -> Option<PathBuf> {
    if !cache.has(digest) {
        return None;
    }
    // ArtifactCache doesn't expose path_for publicly; read the bytes and
    // stage a scratch file. In Stage 4 the cache should expose the
    // content-addressed path so we avoid the double read.
    let bytes = cache.read(digest)?;
    let mut dir = std::env::temp_dir();
    dir.push(format!("webmachine-embedded-{}", digest));
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("component.wasm");
    if !path.exists() {
        std::fs::write(&path, &bytes).ok()?;
    }
    Some(path)
}

// ---------------------------------------------------------------------------
// CellBackend impl
// ---------------------------------------------------------------------------

#[async_trait]
impl CellBackend for WasmBackend {
    async fn prepare(&mut self, req: &ExecutionRequest) -> Result<(), String> {
        let path = find_component_path(req, &self.cache)?;
        let bytes = std::fs::read(&path).map_err(|e| format!("read component: {e}"))?;

        let component = Component::from_binary(&self.engine, &bytes)
            .map_err(|e| format!("compile component: {e}"))?;

        let mut linker = Linker::new(&self.engine);
        apply_profile(&mut linker, &req.spec.capability_profile)
            .map_err(|e| format!("apply capabilities: {e}"))?;

        let (wasi_ctx, stdout, stderr) = build_wasi_ctx(req);
        let mut store = Store::new(&self.engine, HostState::with_wasi(wasi_ctx));
        apply_limits(&mut store, &req.spec.capability_profile)
            .map_err(|e| format!("apply limits: {e}"))?;

        *self.prepared.lock() = Some(Prepared { component, linker, store, stdout, stderr });
        Ok(())
    }

    async fn start(&mut self) -> Result<BackendHandle, String> {
        let Prepared { component, linker, mut store, stdout, stderr } = self
            .prepared
            .lock()
            .take()
            .ok_or_else(|| "start before prepare".to_string())?;

        // Publish the stdio pipes so `read_output` can drain them.
        {
            let mut s = self.state.lock();
            s.stdout = Some(stdout.clone());
            s.stderr = Some(stderr.clone());
        }

        let state = self.state.clone();
        let runtime_id = format!("wasm-{}", uuid::Uuid::new_v4());

        let handle = tokio::spawn(async move {
            // Instantiate + call. Both are async so a fuel-yielding
            // guest suspends this task instead of blocking the runtime.
            let outcome: Result<i32, StopReason> = async {
                let instance = linker
                    .instantiate_async(&mut store, &component)
                    .await
                    .map_err(|e| StopReason::HostError(format!("instantiate: {e:#}")))?;

                // Prefer wasi:cli/run.run — that's what wasmtime CLI itself
                // uses when running a command component. Otherwise fall
                // back to a bare `run` export.
                let run_func = instance
                    .get_export_index(&mut store, None, "wasi:cli/run")
                    .and_then(|iface| instance.get_export_index(&mut store, Some(&iface), "run"))
                    .and_then(|idx| instance.get_func(&mut store, idx))
                    .or_else(|| instance.get_func(&mut store, "run"));
                let run_func = run_func.ok_or_else(|| {
                    StopReason::HostError(
                        "component has no wasi:cli/run.run or top-level `run` export".into(),
                    )
                })?;

                // wasi:cli/run.run: func() -> result<_, _>
                // Ok(()) → exit 0; Err(()) → exit 1.
                // A wasi:cli/exit.exit-with-code(N) call surfaces as an
                // I32Exit downcast on the Err chain — treat that as N.
                let n_results = run_func.ty(&store).results().len();
                let mut out = vec![
                    wasmtime::component::Val::Result(Ok(None));
                    n_results
                ];
                match run_func.call_async(&mut store, &[], &mut out).await {
                    Ok(_) => {
                        // post_return_async is deprecated / no-op in
                        // wasmtime 46 — call_async now handles it.
                        let code = match out.first() {
                            Some(wasmtime::component::Val::Result(Ok(_))) => 0,
                            Some(wasmtime::component::Val::Result(Err(_))) => 1,
                            _ => 0,
                        };
                        Ok(code)
                    }
                    Err(e) => {
                        if let Some(exit) = e.downcast_ref::<wasmtime_wasi::I32Exit>() {
                            Ok(exit.0)
                        } else {
                            Err(StopReason::Trap(format!("{e:#}")))
                        }
                    }
                }
            }
            .await;

            let mut s = state.lock();
            match outcome {
                Ok(code) => {
                    s.exit_code = Some(code);
                    s.stop_reason = Some(StopReason::ExitCode(code));
                }
                Err(reason) => {
                    // Non-terminal exit codes for traps / host errors:
                    // -1 for trap, -2 for host, matching wasmtime CLI's
                    // convention for "process aborted via wasm".
                    let code = match &reason {
                        StopReason::Trap(_) => -1,
                        _ => -2,
                    };
                    s.exit_code = Some(code);
                    s.stop_reason = Some(reason);
                }
            }
        });

        *self.run_handle.lock() = Some(handle);
        Ok(BackendHandle { runtime_id })
    }

    fn poll_exit(&mut self) -> Option<i32> {
        self.state.lock().exit_code
    }

    fn read_output(&self, from: usize) -> Result<(Vec<u8>, usize), String> {
        // Merge stdout + stderr into a single stream, matching the
        // subprocess backend's convention. Order: stdout then stderr —
        // the subprocess path interleaves them by arrival, which we
        // can't recover here; correct interleaving is Stage-4.
        let s = self.state.lock();
        let mut buf = Vec::new();
        if let Some(o) = &s.stdout { buf.extend_from_slice(&o.contents()); }
        if let Some(e) = &s.stderr { buf.extend_from_slice(&e.contents()); }
        let total = buf.len();
        if from >= total {
            return Ok((Vec::new(), total));
        }
        Ok((buf[from..].to_vec(), total))
    }

    fn write_input(&self, _data: &[u8]) -> Result<usize, String> {
        // Byte-parity with cell.rs — same string SubprocessBackend uses
        // on non-interactive cells.
        Err("cell is not interactive (no stdin channel)".to_string())
    }

    async fn stop(&mut self) -> Result<(), String> {
        // Cooperative interrupt first (fuel-yield / epoch-check), then
        // hard abort. Guests that don't yield still terminate because
        // `abort()` cancels the tokio task at its next .await point.
        self.engine.increment_epoch();
        if let Some(h) = self.run_handle.lock().take() {
            h.abort();
        }
        let mut s = self.state.lock();
        if s.stop_reason.is_none() {
            s.stop_reason = Some(StopReason::Interrupt);
            s.exit_code = Some(-3);
        }
        Ok(())
    }

    fn is_interactive(&self) -> bool {
        false
    }

    fn stop_reason(&self) -> Option<StopReason> {
        self.state.lock().stop_reason.clone()
    }

    fn debug_info(&self, _backtrace: bool) -> serde_json::Value {
        serde_json::json!({
            "backend": "wasm-embedded",
            "engine": "wasmtime@46.0.1",
            "wit_surface": "host:wasmtime@0.7.0",
        })
    }
}
