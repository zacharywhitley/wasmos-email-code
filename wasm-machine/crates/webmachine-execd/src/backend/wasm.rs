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
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use async_trait::async_trait;
use parking_lot::Mutex;
use tokio::io::AsyncWrite;
use tokio::task::JoinHandle;
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};
use wasmtime_wasi::WasiCtx;
use wasmtime_wit_impl::{HostState, add_all_to_linker, add_to_linker, caps};

use webmachine_types::execution::{ExecutionRequest, StopReason};
use webmachine_types::machine::{CapabilityProfile, DiskAttachment, DiskMode};

use crate::cache::ArtifactCache;
use crate::config::ExecConfig;

use super::{BackendHandle, CellBackend};

/// Cap on captured stdio, TOTAL across stdout+stderr, to bound daemon
/// memory. Writes past this cap are dropped silently (matches WASI's
/// "output pipe full" semantics — the guest sees a successful write but
/// the bytes never make it into the buffer).
const STDIO_CAPACITY: usize = 1 << 20;

/// Interleaved stdout+stderr sink.
///
/// Two clones of this type share one Arc<Mutex<Vec<u8>>> — writes append
/// in real time so arrival order is preserved. This matches the
/// SubprocessBackend's `drain_pipe` pattern (both child pipes feed one
/// shared buffer) instead of concatenating stdout-then-stderr after the
/// fact.
///
/// Note: stdout/stderr distinction is lost in the merged buffer. That's
/// the same tradeoff subprocess makes — the CellBackend `read_output`
/// contract is byte-sequence, not tagged-stream.
#[derive(Clone)]
struct InterleavedSink {
    buf: Arc<Mutex<Vec<u8>>>,
    cap: usize,
}

impl InterleavedSink {
    fn new(cap: usize) -> Self {
        Self { buf: Arc::new(Mutex::new(Vec::new())), cap }
    }
    fn snapshot(&self) -> Vec<u8> {
        self.buf.lock().clone()
    }
}

impl AsyncWrite for InterleavedSink {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let mut b = self.buf.lock();
        let room = self.cap.saturating_sub(b.len());
        let take = data.len().min(room);
        b.extend_from_slice(&data[..take]);
        // Report the caller's whole slice as written — the guest sees a
        // successful write even if we silently dropped the tail past
        // the cap. Reporting a short write would loop the caller
        // forever against a full buffer.
        Poll::Ready(Ok(data.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl wasmtime_wasi::cli::IsTerminal for InterleavedSink {
    fn is_terminal(&self) -> bool { false }
}

impl wasmtime_wasi::cli::StdoutStream for InterleavedSink {
    fn async_stream(&self) -> Box<dyn AsyncWrite + Send + Sync> {
        Box::new(self.clone())
    }
}

/// Fuel per cpu-second, calibrated against wasmtime's approximate
/// throughput on modern hardware. Actual budget = `cpus *
/// cell_wall_deadline_secs * FUEL_PER_CPU_SEC` — a machine with
/// `cpus = 1` and a 30-minute deadline gets ~1.8 × 10^12 units, plenty
/// of headroom for any realistic workload. Fuel is a HARD ceiling
/// against pathological hot loops; epoch interruption handles normal
/// cooperative yielding.
const FUEL_PER_CPU_SEC: u64 = 1_000_000_000;

pub struct WasmBackend {
    engine: Engine,
    cache: Arc<ArtifactCache>,
    config: ExecConfig,
    /// Populated in `prepare`, moved out in `start`. Wrapped in a Mutex
    /// because `Store<HostState>` is `Send` but not `Sync`, and the
    /// `CellBackend: Send + Sync` bound demands the whole struct be Sync.
    prepared: Mutex<Option<Prepared>>,
    state: Arc<Mutex<CellStateShared>>,
    run_handle: Mutex<Option<JoinHandle<()>>>,
    /// Background task bumping the engine's epoch at `epoch_tick_ms`
    /// cadence so a cooperative-yielding guest suspends its tokio task
    /// on each tick instead of monopolizing CPU. Cancelled on Drop.
    epoch_bumper: Mutex<Option<JoinHandle<()>>>,
}

struct Prepared {
    component: Component,
    linker: Linker<HostState>,
    store: Store<HostState>,
    /// One shared sink for both stdout and stderr, in arrival order.
    stdio: InterleavedSink,
}

#[derive(Default)]
struct CellStateShared {
    exit_code: Option<i32>,
    stop_reason: Option<StopReason>,
    /// Live handle to the merged stdio sink — read on demand.
    stdio: Option<InterleavedSink>,
}

impl WasmBackend {
    pub fn new(config: ExecConfig, cache: Arc<ArtifactCache>) -> anyhow::Result<Self> {
        let mut cfg = wasmtime::Config::new();
        cfg.wasm_component_model(true);
        // async_support is deprecated in wasmtime 46 (always on when the
        // `async` feature is compiled in — which our workspace-level
        // wasmtime feature set includes).
        cfg.consume_fuel(true);
        cfg.epoch_interruption(true);
        let engine = Engine::new(&cfg)?;

        // Background ticker: bump the engine's epoch counter every
        // execution.epoch_tick_ms. Guests with
        // `epoch_deadline_async_yield_and_update` set (which we do in
        // start()) will suspend their tokio task on the next epoch
        // check after each tick, giving the runtime a chance to reschedule.
        let tick = std::time::Duration::from_millis(config.execution.epoch_tick_ms.max(1));
        let engine_for_ticker = engine.clone();
        let epoch_bumper = tokio::spawn(async move {
            let mut interval = tokio::time::interval(tick);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                engine_for_ticker.increment_epoch();
            }
        });

        Ok(Self {
            engine,
            cache,
            config,
            prepared: Mutex::new(None),
            state: Arc::default(),
            run_handle: Mutex::new(None),
            epoch_bumper: Mutex::new(Some(epoch_bumper)),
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
/// Fuel = `cpus * cell_wall_deadline_secs * FUEL_PER_CPU_SEC`. Fuel is
/// a HARD ceiling — a guest that exhausts it traps with `all fuel
/// consumed`. Cooperative yielding happens through epoch interruption,
/// not fuel. Wall-clock deadlines are enforced by the CellManager.
fn apply_limits(
    store: &mut Store<HostState>,
    profile: &CapabilityProfile,
    exec: &crate::config::ExecutionConfig,
) -> anyhow::Result<()> {
    if profile.memory_bytes > 0 {
        store.data_mut().outer_limits = wasmtime::StoreLimitsBuilder::new()
            .memory_size(profile.memory_bytes as usize)
            .build();
        store.limiter(|s: &mut HostState| &mut s.outer_limits);
    }
    let cpus = (profile.cpus as u64).max(1);
    let secs = exec.cell_wall_deadline_secs.max(1);
    let fuel = cpus.saturating_mul(secs).saturating_mul(FUEL_PER_CPU_SEC);
    store.set_fuel(fuel)?;
    Ok(())
}

/// Build a preview-2 WasiCtx for the cell.
///
/// stdout + stderr flow into a shared [`InterleavedSink`] — arrival
/// order preserved. Environment variables come straight from the
/// request. Preopens are wired through [`preopen_disks`] — see there
/// for the directory-form vs disk-image distinction and error semantics.
fn build_wasi_ctx(
    req: &ExecutionRequest,
    cache: &ArtifactCache,
) -> Result<(WasiCtx, InterleavedSink), String> {
    let stdio = InterleavedSink::new(STDIO_CAPACITY);
    let mut b = wasmtime_wasi::WasiCtxBuilder::new();
    b.stdout(stdio.clone()).stderr(stdio.clone());
    for (k, v) in &req.environment {
        b.env(k, v);
    }
    preopen_disks(&mut b, &req.spec.disk_refs, cache)?;
    Ok((b.build(), stdio))
}

/// Wire `spec.disk_refs` into `WasiCtxBuilder::preopened_dir`.
///
/// A disk-form artifact whose content-addressed cache entry is a plain
/// DIRECTORY (extracted tarball, directory-materialization, etc.) gets
/// preopened at its declared `mount_point` with permissions derived
/// from `mode`.
///
/// A disk-form artifact whose cache entry is a FILE (raw ext4/squashfs
/// image, tarball not yet extracted, single-file ROM) is an explicit
/// "not yet" — the embedded backend doesn't own a mount stack, and
/// silently ignoring the disk would violate the machine's intent. The
/// admission plane or a prep step is expected to explode the image into
/// a directory before invocation.
///
/// Disks without a mount_point are skipped (no target path = the guest
/// isn't asking for filesystem visibility).
fn preopen_disks(
    b: &mut wasmtime_wasi::WasiCtxBuilder,
    disks: &[DiskAttachment],
    cache: &ArtifactCache,
) -> Result<(), String> {
    for d in disks {
        let Some(mount) = d.mount_point.as_deref() else { continue };
        let host_path = cache.path(&d.artifact.digest).ok_or_else(|| {
            format!("disk {} artifact {} not in cache", d.name, d.artifact.digest)
        })?;
        let meta = std::fs::metadata(&host_path)
            .map_err(|e| format!("stat {}: {e}", host_path.display()))?;
        if !meta.is_dir() {
            return Err(format!(
                "disk {name} artifact at {path} is a file, not a directory — \
                 the embedded backend can only preopen directory-form disks. \
                 Extract the image before admission, or use subprocess mode.",
                name = d.name,
                path = host_path.display()
            ));
        }
        let (dir_perms, file_perms) = wasi_perms(d.mode);
        b.preopened_dir(&host_path, mount, dir_perms, file_perms)
            .map_err(|e| format!("preopen {} at {}: {e}", host_path.display(), mount))?;
    }
    Ok(())
}

/// Map WebMachine's DiskMode to wasmtime-wasi's directory/file perm bits.
///
/// COW is treated as ReadWrite at the WASI boundary — WASI doesn't
/// express COW semantics, so the guest sees a writable view. The
/// COW-vs-RW split matters for admission (durability) and for
/// snapshot-safety, not for what the guest can call.
fn wasi_perms(mode: DiskMode) -> (wasmtime_wasi::DirPerms, wasmtime_wasi::FilePerms) {
    use wasmtime_wasi::{DirPerms, FilePerms};
    match mode {
        DiskMode::ReadOnly => (DirPerms::READ, FilePerms::READ),
        DiskMode::ReadWrite | DiskMode::CopyOnWrite => (DirPerms::all(), FilePerms::all()),
    }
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
            return cache.path(&a.digest).ok_or_else(|| {
                format!("artifact {} (role {}) not in cache", &a.digest, role)
            });
        }
    }
    Err(format!(
        "no component/kernel artifact in admitted set (roles: {:?})",
        req.admitted_artifacts.iter().map(|a| &a.role).collect::<Vec<_>>()
    ))
}

// ---------------------------------------------------------------------------
// CellBackend impl
// ---------------------------------------------------------------------------

#[async_trait]
impl CellBackend for WasmBackend {
    async fn prepare(&mut self, req: &ExecutionRequest) -> Result<(), String> {
        let path = find_component_path(req, &self.cache)?;
        // from_file mmaps the content-addressed artifact directly.
        // No double read, no temp copy.
        let component = Component::from_file(&self.engine, &path)
            .map_err(|e| format!("compile component: {e}"))?;

        let mut linker = Linker::new(&self.engine);
        apply_profile(&mut linker, &req.spec.capability_profile)
            .map_err(|e| format!("apply capabilities: {e}"))?;

        let (wasi_ctx, stdio) = build_wasi_ctx(req, &self.cache)?;
        let mut store = Store::new(&self.engine, HostState::with_wasi(wasi_ctx));
        apply_limits(&mut store, &req.spec.capability_profile, &self.config.execution)
            .map_err(|e| format!("apply limits: {e}"))?;

        *self.prepared.lock() = Some(Prepared { component, linker, store, stdio });
        Ok(())
    }

    async fn start(&mut self) -> Result<BackendHandle, String> {
        let Prepared { component, linker, mut store, stdio } = self
            .prepared
            .lock()
            .take()
            .ok_or_else(|| "start before prepare".to_string())?;

        // Publish the merged stdio sink so `read_output` can drain it.
        self.state.lock().stdio = Some(stdio);

        // Yield on the next epoch check after every ticker bump — the
        // guest suspends its tokio task cleanly instead of monopolizing
        // the runtime. Deadline = 1 means "yield on the first check
        // after the next increment_epoch()". The store re-arms itself
        // on each yield (that's the `_and_update` half), so this stays
        // set for the whole run.
        store.set_epoch_deadline(1);
        store.epoch_deadline_async_yield_and_update(1);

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
        // Single shared buffer — arrival-order interleaving of stdout
        // and stderr, byte-for-byte with the SubprocessBackend's
        // drain_pipe pattern.
        let s = self.state.lock();
        let buf = match &s.stdio {
            Some(sink) => sink.snapshot(),
            None => return Ok((Vec::new(), 0)),
        };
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
            "epoch_tick_ms": self.config.execution.epoch_tick_ms,
        })
    }
}

impl Drop for WasmBackend {
    fn drop(&mut self) {
        if let Some(h) = self.epoch_bumper.lock().take() {
            h.abort();
        }
        if let Some(h) = self.run_handle.lock().take() {
            h.abort();
        }
    }
}
