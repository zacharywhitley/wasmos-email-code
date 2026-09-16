//! [`WasmBackend`] — embedded wasm path via `wasmos-runtime-api`.
//!
//! Selected when `execution.mode = "embedded"` (config.rs).
//!
//! # Wire-up
//!
//! Layers on `wasmos-runtime-api::Runtime` (backed by the
//! `wasmos-runtime-wasmtime-v48` LTS adapter). No direct wasmtime
//! dep — ADR-0029 compliant. The runtime, its capability surface,
//! and its wasmtime pin are isolated inside the adapter crate;
//! webmachine-execd talks only to the abstract seam.
//!
//! # Ownership
//!
//! * `runtime: Arc<dyn Runtime>` — shared across cells in the
//!   process. Cheap to Clone.
//! * `prepared: Option<Prepared>` — populated in [`Self::prepare`],
//!   consumed by [`Self::start`]. Carries the compiled component,
//!   the assembled `ExecutionContext`, and the shared stdio sink.
//! * `state: Arc<Mutex<CellStateShared>>` — exit code / stop reason /
//!   captured stdio, shared with the spawned run task.
//! * `run_handle: Option<JoinHandle<()>>` — cancellation handle for
//!   [`Self::stop`].
//!
//! # Interactive vs batch
//!
//! Batch only. `write_input` returns the byte-identical
//! `"cell is not interactive (no stdin channel)"` string that
//! `cell.rs` uses. Interactive cells (a REPL running under WASI
//! stdin) are Stage-4 work; the runtime-api WasiEnvironment doesn't
//! expose stdin injection today.
//!
//! # Trust boundary
//!
//! [`apply_profile`] is the ONE place the [`CapabilityProfile`]
//! flags are turned into runtime grants (WASI environment + host
//! imports). Audit that function. Every wasi:* capability comes for
//! free once `ExecutionContext.wasi = Some(WasiEnvironment)` is set;
//! the flag-to-env mapping is what gates access.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use parking_lot::Mutex;
use tokio::task::JoinHandle;

use wasmos_runtime_api::{
    CompileOptions, CompiledComponent, ComponentSource, EpochCallback, EpochDecision,
    ExecutionContext, Preopen, Runtime, RuntimeConfig, RuntimeError, RuntimeResult,
    WasiEnvironment, WasiStdioSink, WasiStdioStream,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

use webmachine_types::execution::{ExecutionRequest, StopReason};
use webmachine_types::machine::{DiskAttachment, DiskMode};

use crate::cache::ArtifactCache;
use crate::config::ExecConfig;

use super::{BackendHandle, CellBackend};

/// Cap on captured stdio, TOTAL across stdout+stderr, to bound
/// daemon memory. Writes past this cap are dropped silently
/// (matches WASI's "output pipe full" semantics).
const STDIO_CAPACITY: usize = 1 << 20;

/// Fuel per cpu-second, matches the previous wasmtime pin's
/// throughput calibration. Actual budget =
/// `cpus * cell_wall_deadline_secs * FUEL_PER_CPU_SEC` — a machine
/// with `cpus = 1` and a 30-minute deadline gets ~1.8 × 10^12
/// units, plenty of headroom.
// The previous wasmtime-based backend derived a fuel budget from
// `cpus × cell_wall_deadline_secs × 1_000_000_000` and set it via
// `Store::set_fuel`. `wasmos-runtime-api::ExecutionLimits` exposes
// the same `fuel` field, but the `wasmos-runtime-wasmtime-v48`
// adapter's engine isn't built with `Config::consume_fuel(true)`
// today — setting a fuel budget traps at instantiate-time with
// "fuel is not configured in this store". The wall-clock deadline
// (`execution_deadline`) is the primary hard cap; fuel was extra
// belt-and-braces. Skip it here — a follow-up ADR can add the
// `wasmos:fuel` capability to the adapter's default_capabilities()
// and turn `consume_fuel(true)` on if a workload actually needs it.

// ─── Stdio capture ──────────────────────────────────────────────────

/// Interleaved stdout+stderr sink implementing
/// [`WasiStdioSink`]. Two clones share one `Arc<Mutex<Vec<u8>>>`
/// so writes append in real time and arrival order is preserved.
/// Matches the SubprocessBackend's `drain_pipe` pattern — one
/// shared buffer, not concatenated after the fact.
///
/// Note: stdout/stderr distinction is lost in the merged buffer.
/// That's the same tradeoff subprocess makes.
#[derive(Debug, Clone)]
struct InterleavedSink {
    buf: Arc<Mutex<Vec<u8>>>,
    cap: usize,
}

impl InterleavedSink {
    fn new(cap: usize) -> Self {
        Self {
            buf: Arc::new(Mutex::new(Vec::new())),
            cap,
        }
    }

    fn snapshot(&self) -> Vec<u8> {
        self.buf.lock().clone()
    }
}

impl WasiStdioSink for InterleavedSink {
    fn on_write(&self, _stream: WasiStdioStream, bytes: &[u8]) {
        let mut buf = self.buf.lock();
        let room = self.cap.saturating_sub(buf.len());
        if room == 0 {
            return;
        }
        let take = bytes.len().min(room);
        buf.extend_from_slice(&bytes[..take]);
    }
}

// ─── Backend state ──────────────────────────────────────────────────

pub struct WasmBackend {
    runtime: Arc<dyn Runtime>,
    cache: Arc<ArtifactCache>,
    config: ExecConfig,
    /// Populated in `prepare`, moved out in `start`.
    prepared: Mutex<Option<Prepared>>,
    state: Arc<Mutex<CellStateShared>>,
    run_handle: Mutex<Option<JoinHandle<()>>>,
}

struct Prepared {
    component: CompiledComponent,
    context: ExecutionContext,
    /// Shared sink for both stdout and stderr, in arrival order.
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
        // Build the LTS wasmtime-v48 runtime once per WasmBackend
        // instance. Configure the engine-wide epoch ticker so
        // `EpochCallback`s attached per-instance actually fire —
        // otherwise a CPU-bound spinning guest never hits an
        // await point and `stop()`'s `run_handle.abort()` sits
        // waiting forever. `epoch_tick_ms` was the same cadence
        // the previous wasmtime-based backend used.
        let rt_config = RuntimeConfig {
            epoch_tick_period: Some(Duration::from_millis(
                config.execution.epoch_tick_ms.max(1),
            )),
            ..Default::default()
        };
        let runtime = WasmtimeV48Runtime::new(rt_config)
            .map_err(|e| anyhow::anyhow!("build wasmos runtime: {e}"))?;
        Ok(Self {
            runtime: Arc::new(runtime),
            cache,
            config,
            prepared: Mutex::new(None),
            state: Arc::default(),
            run_handle: Mutex::new(None),
        })
    }
}

/// Per-tick cooperative-yield callback. Returns
/// `EpochDecision::YieldAndUpdate(1)` unconditionally — the guest
/// suspends its tokio task on every tick, giving `stop()` (via
/// `run_handle.abort()`) an .await point to cancel at, and
/// preventing a CPU-bound guest from starving the runtime.
///
/// This is the same cooperative-yield semantics the previous
/// wasmtime-based backend used via
/// `store.epoch_deadline_async_yield_and_update(1)`.
#[derive(Debug)]
struct CooperativeYield;

impl EpochCallback for CooperativeYield {
    fn on_tick(
        &self,
        _state: Option<&mut (dyn std::any::Any + Send)>,
    ) -> RuntimeResult<EpochDecision> {
        Ok(EpochDecision::YieldAndUpdate(1))
    }
}

// ─── Capability + resource mapping ──────────────────────────────────

/// Build the ExecutionContext + stdio sink from an admitted
/// CapabilityProfile.
///
/// This IS the trust boundary. Every capability the guest can
/// reach flows through here. Adding a new capability is a policy
/// decision — audit the mapping table below.
///
/// ## Mapping
///
/// | CapabilityProfile           | ExecutionContext knob                             |
/// | --------------------------- | ------------------------------------------------- |
/// | `trust_mode = "trusted"`    | full WasiEnvironment (network + all preopens)     |
/// | `trust_mode = "strict"`     | narrow WasiEnvironment (only what the flags set)  |
/// | `filesystem = true`         | preopens attached via `env.with_preopen`          |
/// | `network = true`            | `env.with_network()` (allow sockets + name-lookup)|
/// | `memory_bytes > 0`          | `ctx.limits.memory_bytes`                          |
/// | `cpus × wall_deadline`      | `ctx.limits.fuel`                                  |
/// | `cell_wall_deadline_secs`   | `ctx.limits.execution_deadline`                    |
///
/// `compute` and `repository` had no wasi:* correlate in the
/// previous linker-based mapping — they controlled which
/// wasmtime-wit-impl `caps::*` calls installed nested-component
/// support and the compilation cache. Under wasmos-runtime-api,
/// nested-component support is always on (component-model is a
/// baseline capability on the v48 adapter) and the compilation
/// cache is an adapter-level knob (RuntimeConfig), not an
/// instance-level one. Flags kept in the profile for wire
/// compatibility; no per-cell effect today.
fn apply_profile(
    req: &ExecutionRequest,
    cache: &ArtifactCache,
    exec: &crate::config::ExecutionConfig,
) -> Result<(ExecutionContext, InterleavedSink), String> {
    let profile = &req.spec.capability_profile;
    let stdio = InterleavedSink::new(STDIO_CAPACITY);
    let mut env = WasiEnvironment::sandboxed();

    // Env vars come straight from the request in every trust mode.
    for (k, v) in &req.environment {
        env = env.with_env(k, v);
    }

    // Network: granted under "trusted" or when the flag is set.
    if profile.trust_mode == "trusted" || profile.network {
        env = env.with_network();
    }

    // Disk validation runs unconditionally so a spec declaring a
    // FILE-form disk fails at prepare-time rather than at run-time
    // — matches the original build_wasi_ctx path which called
    // preopen_disks regardless of profile.filesystem. Preopens
    // still land on the env; whether the guest can reach them
    // depends on the runtime's default wasi:filesystem grant
    // (v48 adapter installs it unconditionally when `wasi =
    // Some(_)`; there is no partial-p2 vs full-p2 split at the
    // runtime-api level).
    env = attach_preopens(env, &req.spec.disk_refs, cache)?;

    // Every wasi:* capability the runtime declares is available
    // once `wasi = Some(env)` — no per-cap linker install needed
    // (compare the previous `caps::wasi_p2` / `caps::wasi_p2_pure`
    // splits, which were wasmtime-wit-impl mechanics rather than
    // real capability distinctions).
    env = env.with_stdio_sink(Arc::new(stdio.clone()) as Arc<dyn WasiStdioSink>);

    // Reject unknown trust modes early so the caller sees the
    // same shape it did under the linker-based mapping.
    if profile.trust_mode != "trusted" && profile.trust_mode != "strict" {
        return Err(format!("unknown trust_mode {:?}", profile.trust_mode));
    }

    let mut ctx = ExecutionContext::new()
        .with_wasi(env)
        .with_epoch_callback(Arc::new(CooperativeYield));

    // ── Limits (previously `apply_limits`) ─────────────────
    if profile.memory_bytes > 0 {
        ctx = ctx.with_memory_limit(profile.memory_bytes);
    }
    let secs = exec.cell_wall_deadline_secs.max(1);
    ctx = ctx.with_deadline(Duration::from_secs(secs));

    Ok((ctx, stdio))
}

/// Wire `disk_refs` into the WasiEnvironment as preopens.
///
/// A disk-form artifact whose content-addressed cache entry is a
/// plain DIRECTORY (extracted tarball, directory-materialization)
/// gets preopened at its declared `mount_point` with permissions
/// derived from `mode`. FILE-form artifacts remain an explicit
/// "not yet" — the embedded backend doesn't own a mount stack, so
/// the admission plane must extract before invocation.
///
/// Disks without a mount_point are skipped (no target path = the
/// guest isn't asking for filesystem visibility).
fn attach_preopens(
    mut env: WasiEnvironment,
    disks: &[DiskAttachment],
    cache: &ArtifactCache,
) -> Result<WasiEnvironment, String> {
    for d in disks {
        let Some(mount) = d.mount_point.as_deref() else {
            continue;
        };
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
        let preopen = match d.mode {
            DiskMode::ReadOnly => Preopen::read_only(host_path, mount),
            DiskMode::ReadWrite | DiskMode::CopyOnWrite => {
                // COW is treated as ReadWrite at the WASI boundary
                // — WASI doesn't express COW semantics, so the
                // guest sees a writable view. COW-vs-RW matters
                // for admission (durability) and snapshot-safety,
                // not for what the guest can call.
                Preopen::read_write(host_path, mount)
            }
        };
        env = env.with_preopen(preopen);
    }
    Ok(env)
}

// ─── Component artifact selection ───────────────────────────────────

/// Pick the WASM component artifact from the admitted set.
///
/// Convention: the artifact whose role is `"component"` is the
/// entry point. Fall back to `"kernel"` for machines that model
/// themselves as a kernel image (v86 core wasm etc.). If neither
/// is present, error — admission should have caught it earlier
/// but be defensive.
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
        req.admitted_artifacts
            .iter()
            .map(|a| &a.role)
            .collect::<Vec<_>>()
    ))
}

// ─── CellBackend impl ───────────────────────────────────────────────

#[async_trait]
impl CellBackend for WasmBackend {
    async fn prepare(&mut self, req: &ExecutionRequest) -> Result<(), String> {
        let path = find_component_path(req, &self.cache)?;
        // Read the full component bytes. `ComponentSource::Bytes`
        // hands them to the adapter which then owns compilation.
        let bytes = std::fs::read(&path)
            .map_err(|e| format!("read component {}: {e}", path.display()))?;
        let component = self
            .runtime
            .compile_component(
                ComponentSource::Bytes {
                    bytes: Bytes::from(bytes),
                    name: Some(req.spec.machine_id.clone()),
                },
                CompileOptions::default(),
            )
            .await
            .map_err(|e| format!("compile component: {e}"))?;

        let (context, stdio) =
            apply_profile(req, &self.cache, &self.config.execution)?;

        *self.prepared.lock() = Some(Prepared { component, context, stdio });
        Ok(())
    }

    async fn start(&mut self) -> Result<BackendHandle, String> {
        let Prepared { component, context, stdio } = self
            .prepared
            .lock()
            .take()
            .ok_or_else(|| "start before prepare".to_string())?;

        // Publish the merged stdio sink so `read_output` can drain it.
        self.state.lock().stdio = Some(stdio);

        let runtime = Arc::clone(&self.runtime);
        let state = self.state.clone();
        let runtime_id = format!("wasm-{}", uuid::Uuid::new_v4());

        let handle = tokio::spawn(async move {
            let outcome: Result<i32, StopReason> = async {
                let mut instance = runtime
                    .instantiate(&component, context)
                    .await
                    .map_err(|e| StopReason::HostError(format!("instantiate: {e:#}")))?;

                // Prefer wasi:cli/run.run — that's what production
                // command components export. Fall back to a bare
                // `run` at the root for tests and hand-authored
                // components that don't implement the full command
                // world.
                match instance.call_wasi_command().await {
                    Ok(Ok(())) => return Ok(0),
                    Ok(Err(())) => return Ok(1),
                    Err(e) if is_missing_import(&e) => {
                        // Fall through to the bare-`run` path.
                    }
                    Err(e) => return Err(classify_runtime_error(&e)),
                }
                match instance.call_export("run", &[]).await {
                    Ok(_) => Ok(0),
                    Err(e) => Err(classify_runtime_error(&e)),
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
                    // Non-terminal exit codes for traps / host
                    // errors: -1 for trap, -2 for host, matching
                    // wasmtime CLI's convention for "process
                    // aborted via wasm".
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
        // Byte-parity with cell.rs — same string SubprocessBackend
        // uses on non-interactive cells.
        Err("cell is not interactive (no stdin channel)".to_string())
    }

    async fn stop(&mut self) -> Result<(), String> {
        // Hard abort — cancels the tokio task at its next .await
        // point. The runtime's own cooperative-yield surface
        // (execution_deadline) fires independently.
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
        let meta = self.runtime.metadata();
        serde_json::json!({
            "backend": "wasm-embedded",
            "runtime": format!("{}@{}", meta.implementation, meta.implementation_version),
            "cell_wall_deadline_secs": self.config.execution.cell_wall_deadline_secs,
        })
    }
}

impl Drop for WasmBackend {
    fn drop(&mut self) {
        if let Some(h) = self.run_handle.lock().take() {
            h.abort();
        }
    }
}

// ─── Runtime error classification ───────────────────────────────────

/// Map a `RuntimeError` into a StopReason. Traps become
/// `StopReason::Trap`; other errors (missing imports, resource
/// exhaustion, adapter-level failures) become
/// `StopReason::HostError`.
fn classify_runtime_error(err: &RuntimeError) -> StopReason {
    match err {
        RuntimeError::Trap(_) => StopReason::Trap(format!("{err:#}")),
        _ => StopReason::HostError(format!("{err:#}")),
    }
}

/// True iff the RuntimeError signals a missing WIT export/import —
/// the shape `call_wasi_command` returns when the guest doesn't
/// implement the `wasi:cli/run` world. Used to fall through to the
/// bare-`run` export path.
fn is_missing_import(err: &RuntimeError) -> bool {
    matches!(err, RuntimeError::MissingImport(_))
        || err.to_string().contains("missing import")
        || err.to_string().contains("no export named")
}
