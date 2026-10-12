//! ADR-0029 abstraction-side driver state for `dist/whisper-ort.wasm`.
//!
//! Migrated 2026-10-11 (cognition ADR-0029 arc) from
//! `wasmtime::component::bindgen!` + `wasmtime::component::Linker<
//! HostState>` + `wasmos_runtime::add_all_to_linker` to the
//! ADR-0029 abstraction surface — `HostImports` + `WasiEnvironment`
//! + a `#[host_iface(sync)]` cancel satisfier. Mirrors the Session 10
//! reference (`decision-composed-host`) and the sibling abstraction-
//! side runner for ONNX workloads (`detect-component-wasmos-linked`).
//!
//! Host surface the composed whisper artifact actually imports:
//!
//!   - `host:onnx-runtime/runtime@0.1.0` via
//!     [`wasmos_host_primitives_w48::onnx::HostOrtRuntime`] (the w48
//!     shim re-exports the abstraction-side handler landed in the
//!     Session-1 ONNX slice).
//!   - `host:artifact-service/service@0.2.1` via
//!     [`wasmos_artifact_service_host::abstraction::HostArtifactServiceHost`].
//!   - `tegmentum:ai/cancel@0.1.0` via [`CancelHost`] below — a
//!     `#[host_iface(sync)]` handler owning a [`CancelProbe`].
//!   - `wasi:*` via `ExecutionContext::with_wasi(WasiEnvironment)`.
//!
//! The umbrella `wasmos_runtime::add_all_to_linker` (which installed
//! a broader `host:*`/`wasmos:host/*` set that this guest never
//! imported) retired in the migration — dead weight for whisper.
//!
//! Hostcall-fuel bump that pre-migration code set via
//! `store.set_hostcall_fuel(1 << 30)` is now applied automatically
//! by the wasmtime-v48 adapter at instantiate time
//! (`store.set_hostcall_fuel(usize::MAX)`), so this crate no longer
//! names it.

use std::path::PathBuf;
use std::sync::Arc;

use wasmos_artifact_service_host::abstraction::HostArtifactServiceHost;
use wasmos_artifact_service_host::FsRootBackend;
use wasmos_host_primitives_w48::onnx::HostOrtRuntime;
use wasmos_runtime_api::wasi::{Preopen, WasiEnvironment};
use wasmos_runtime_api::{host_iface, HostCallContext, HostImports, RuntimeResult};

/// Cheap-clone probe: called by the cancel `#[host_iface(sync)]`
/// handler to answer "should the guest stop?". Boxed so callers can
/// plug arbitrary backing (an AtomicBool, a
/// cognition_llm::CancelSignal, a shared watchdog, ...).
///
/// Default via [`default_cancel_probe`] is `|| false` — non-
/// cancellable calls see the same behavior they did before the WIT
/// cancel import landed.
pub type CancelProbe = Arc<dyn Fn() -> bool + Send + Sync + 'static>;

/// WIT interface the [`CancelHost`] satisfier installs under.
///
/// Matches the composed component's import name — same shape as the
/// pre-migration bindgen target (`bindings::tegmentum::ai::cancel`).
pub const CANCEL_INTERFACE: &str = "tegmentum:ai/cancel@0.1.0";

/// `#[host_iface(sync)]` satisfier for [`CANCEL_INTERFACE`]. Owns a
/// single [`CancelProbe`] — the composed whisper guest polls
/// `is-cancelled` between decoder-loop steps and aborts when it
/// returns `true`.
///
/// Build one per request so each transcribe call owns an independent
/// probe (per-request cancel semantics the pre-migration
/// `HostState::with_cancel` builder provided).
pub struct CancelHost {
    probe: CancelProbe,
}

impl CancelHost {
    /// Wrap `probe` in a fresh handler. Caller controls the backing
    /// — [`default_cancel_probe`] produces the "never cancel" probe.
    pub fn new(probe: CancelProbe) -> Self {
        Self { probe }
    }

    /// Register `self` on `imports` under [`CANCEL_INTERFACE`].
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(CANCEL_INTERFACE, self)
    }
}

#[host_iface(sync)]
impl CancelHost {
    /// `is-cancelled: func() -> bool` — the WIT seam cognition's
    /// `tegmentum:ai/cancel` declares. Cheap poll; just reads the
    /// backing probe.
    #[method("is-cancelled")]
    fn is_cancelled(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<bool> {
        Ok((self.probe)())
    }
}

/// Default "never cancel" probe used by non-cancellable callers.
pub fn default_cancel_probe() -> CancelProbe {
    Arc::new(|| false)
}

/// Build the [`HostImports`] the composed whisper artifact needs at
/// runtime. Three interfaces:
///
///   - `host:onnx-runtime/runtime@0.1.0` — the C++-edge ORT
///     primitive the composed guest's `inference-provider-ort`
///     imports.
///   - `host:artifact-service/service@0.2.1` — the runtime name→
///     bytes primitive `inference-provider-ort` uses to load
///     encoder + decoder model bytes. Backed by an
///     [`FsRootBackend`] rooted at `model_dir`.
///   - `tegmentum:ai/cancel@0.1.0` — the cooperative-cancel probe
///     the decoder loop polls between greedy steps. `cancel` plugs
///     the backing — pass [`default_cancel_probe`] for the
///     "never cancel" default.
///
/// `wasi:*` is installed by the adapter automatically via
/// `ExecutionContext::with_wasi(...)`; every other `host:*` or
/// `wasmos:*` interface the pre-migration umbrella registered is
/// dead weight for the composed whisper artifact (see the module
/// docstring).
pub fn build_host_imports(model_dir: PathBuf, cancel: CancelProbe) -> HostImports {
    let mut imports = HostImports::new();
    imports = HostOrtRuntime::new().install_on(imports);
    imports = HostArtifactServiceHost::new(FsRootBackend::new(model_dir)).install_on(imports);
    imports = CancelHost::new(cancel).install_on(imports);
    imports
}

/// Build the [`WasiEnvironment`] the composed whisper artifact runs
/// under. Mounts `model_dir` read-only at `/models` — inference-
/// provider-ort's `load(name)` resolves to
/// `${INFLECT_MODEL_DIR:-/models}/<name>/`, and whisper's guest
/// calls `load("whisper-encoder")` + `load("whisper-decoder")`
/// against two sibling bundles under `model_dir/`.
///
/// Inherits stdio + env so the composed component's logging + its
/// `INFERENCE_PROVIDER_ORT_EP` / `ORT_EP` env-var picks reach it.
pub fn build_wasi(model_dir: PathBuf) -> WasiEnvironment {
    WasiEnvironment::default()
        .with_preopen(Preopen::read_only(model_dir, "/models"))
        .inherit_stdin()
        .inherit_stdout()
        .inherit_stderr()
        .inherit_env()
}
