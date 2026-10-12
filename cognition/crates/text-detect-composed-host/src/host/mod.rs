// ADR-0029 abstraction-side host wiring for
// `dist/text-detect-ort.wasm` — migrated to
// `wasmos-runtime-api` on 2026-10-11 as part of the cognition
// ADR-0029 §9 minimum-viable close.
//
// Pre-migration this crate owned a wasmtime `Linker<HostState>`
// + a world-level `bindgen!` for `text-detect-composed`, with
// three satisfiers wired on the raw linker: `host:onnx-runtime`
// (Session-1 bridge via `install_host_call`), `host:artifact-
// service` (same bridge), and `tegmentum:ai/cancel` via a
// bindgen-generated `add_to_linker` on the `HostState`'s
// `cancel::Host` impl.
//
// The migration swaps that stack for a `HostImports`
// composition: `HostOrtRuntime::install_on` + `HostArtifact-
// ServiceHost::install_on` + a locally-defined `CancelHost`
// satisfier whose `#[host_iface(sync)]` emits a `SyncHostCall`
// impl registered under `tegmentum:ai/cancel`.
//
// Structural sibling of `crates/trocr-composed-host/src/host/
// mod.rs` and `crates/decision-composed-host/src/host/mod.rs`;
// the only diffs vs decision are the extra cancel seam + the
// extra `host:artifact-service` satisfier the ONNX provider
// pulls in (the LLaMA path doesn't need artifact-service — it
// reads the GGUF file via WASI).

use std::path::PathBuf;
use std::sync::Arc;

use wasmos_artifact_service_host::abstraction::HostArtifactServiceHost;
use wasmos_artifact_service_host::FsRootBackend;
use wasmos_host_primitives_w48::onnx::HostOrtRuntime;
use wasmos_runtime_api::wasi::{Preopen, WasiEnvironment};
use wasmos_runtime_api::{host_iface, HostCallContext, HostImports, RuntimeResult};

/// Caller-supplied cooperative-cancel probe.  Mirrors the pre-
/// migration shape so consumers of this crate (CLI + the stage-3
/// numerics harness) do not have to change their call sites.
pub type CancelProbe = Arc<dyn Fn() -> bool + Send + Sync + 'static>;

/// Interface the composed guest imports for the cooperative
/// cancel seam.  Matches the WIT at `cognition/wit/cancel.wit`
/// (`package tegmentum:ai;` has no version, so the interface
/// name carries no `@` suffix).
pub const CANCEL_IFACE: &str = "tegmentum:ai/cancel";

/// ADR-0029 abstraction-side satisfier for `tegmentum:ai/
/// cancel`.  Holds a [`CancelProbe`] threaded through from the
/// request; `is-cancelled` just dispatches to the probe.
///
/// Resource-free + state-free — matches the WIT: a single
/// zero-arg function returning `bool`.
pub struct CancelHost {
    probe: CancelProbe,
}

impl CancelHost {
    pub fn new(probe: CancelProbe) -> Self {
        Self { probe }
    }
}

#[host_iface(sync)]
impl CancelHost {
    /// Auto-kebabs to `is-cancelled` — matches the WIT function
    /// name verbatim.
    fn is_cancelled(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<bool> {
        Ok((self.probe)())
    }
}

fn default_probe() -> CancelProbe {
    Arc::new(|| false)
}

/// Build the [`HostImports`] the composed text-detect artifact
/// needs at runtime.  Three interfaces:
///
///   * `host:onnx-runtime/runtime@0.1.0` — the C++-edge ORT
///     primitive the guest's `inference-provider-ort` plug
///     imports.  Installs via the Session-1 abstraction-side
///     `install_on` wire.
///   * `host:artifact-service/service@0.2.1` — the runtime
///     name→bytes primitive `inference-provider-ort` uses to
///     load model weights (the CRAFT ONNX bundle under
///     `${model_dir}/craft/`).  Backed by an [`FsRootBackend`]
///     rooted at `model_dir`.
///   * `tegmentum:ai/cancel` — cooperative-cancel probe polled
///     at the encoder boundary.  Backed by [`CancelHost`]
///     wrapping the caller-supplied [`CancelProbe`]; absent
///     cancel → the probe always returns `false`.
pub fn build_host_imports(model_dir: PathBuf, cancel: Option<CancelProbe>) -> HostImports {
    let mut imports = HostImports::new();
    imports = HostOrtRuntime::new().install_on(imports);
    imports = HostArtifactServiceHost::new(FsRootBackend::new(model_dir)).install_on(imports);
    let probe = cancel.unwrap_or_else(default_probe);
    imports = imports.register_sync(CANCEL_IFACE, CancelHost::new(probe));
    imports
}

/// Build the [`WasiEnvironment`] the composed text-detect
/// artifact runs under.  Preopens `model_dir` read-only at
/// `/models` — the guest's `inference-provider-ort` resolves
/// `${INFLECT_MODEL_DIR:-/models}/craft/model.onnx` through
/// this preopen.  Inherits stdio + env for diagnostics; no
/// writable preopen (text-detect never writes).
pub fn build_wasi(model_dir: PathBuf) -> WasiEnvironment {
    WasiEnvironment::default()
        .with_preopen(Preopen::read_only(model_dir, "/models"))
        .inherit_stdin()
        .inherit_stdout()
        .inherit_stderr()
        .inherit_env()
}
