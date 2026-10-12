// ADR-0029 abstraction-side host wiring for
// `dist/ocr-pipeline-ort.wasm` — migrated 2026-10-11 as part of
// the cognition ADR-0029 MIGRATE-RUNNER slice.
//
// Pre-migration this crate owned a `wasmtime::component::Linker<
// HostState>` + `WasiCtxBuilder` + bridge-installed w48::onnx
// handler. The migration swaps that stack for
// `ExecutionContext::new().with_wasi(WasiEnvironment).
// with_host_imports(HostImports)`; the ONNX handler installs
// via `install_on` (its abstraction-side wire), the
// artifact-service via its own `install_on`, and
// `tegmentum:ai/cancel` through a tiny local
// `#[host_iface(sync)]` handler + `register_sync`.

use std::path::PathBuf;
use std::sync::Arc;

use wasmos_runtime_api::{
    host_iface,
    wasi::{Preopen, WasiEnvironment},
    HostCallContext, HostImports, RuntimeResult,
};

/// Cheap-clone probe: called by the cancel satisfier to answer
/// "should the guest stop?" Default is `|| false`.
pub type CancelProbe = Arc<dyn Fn() -> bool + Send + Sync + 'static>;

pub(crate) const CANCEL_IFACE: &str = "tegmentum:ai/cancel";

pub fn default_probe() -> CancelProbe {
    Arc::new(|| false)
}

/// Satisfier for `tegmentum:ai/cancel.is-cancelled` — polls the
/// installed probe.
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
    #[method("is-cancelled")]
    fn is_cancelled(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<bool> {
        Ok((self.probe)())
    }
}

/// Build the `HostImports` the composed OCR pipeline needs:
///   * `host:onnx-runtime/runtime@0.1.0` via
///     `HostOrtRuntime::install_on`.
///   * `host:artifact-service/service@0.2.1` via
///     `HostArtifactServiceHost::install_on`.
///   * `tegmentum:ai/cancel` via `register_sync` on `CancelHost`.
pub fn build_host_imports(artifact_root: PathBuf, cancel: CancelProbe) -> HostImports {
    let imports = HostImports::new();
    let imports = wasmos_host_primitives_w48::onnx::HostOrtRuntime::new().install_on(imports);
    let imports = wasmos_artifact_service_host::abstraction::HostArtifactServiceHost::new(
        wasmos_artifact_service_host::FsRootBackend::new(artifact_root),
    )
    .install_on(imports);
    imports.register_sync(CANCEL_IFACE, CancelHost::new(cancel))
}

/// Build the `WasiEnvironment` the composed OCR pipeline needs:
/// preopen `model_dir` at `/models` (read-only); inherit stdio+env.
pub fn build_wasi(model_dir: PathBuf) -> WasiEnvironment {
    WasiEnvironment::default()
        .with_preopen(Preopen::read_only(model_dir, "/models"))
        .inherit_stdin()
        .inherit_stdout()
        .inherit_stderr()
        .inherit_env()
}
