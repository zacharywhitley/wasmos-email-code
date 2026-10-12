// Wasmtime host state for `dist/ocr-pipeline-ort.wasm`, wired
// through wasmos-runtime rather than raw wasmtime.
//
// Verbatim structural sibling of
// `crates/trocr-composed-host/src/host/mod.rs`; the only diffs
// are the bindgen world (`ocr-pipeline-composed` vs
// `trocr-composed`) and the world type name
// (`OcrPipelineComposed` vs `TrocrComposed`).

use std::path::PathBuf;
use std::sync::Arc;

use wasmtime::component::{Component, HasData, Linker, ResourceTable};
use wasmtime::Engine;
use wasmtime_wasi::{FsPerms, WasiCtxBuilder, WasiCtxView, WasiView};

pub type CancelProbe = Arc<dyn Fn() -> bool + Send + Sync + 'static>;

mod bindings {
    // Session-1 ONNX slice (2026-10-11): `with:` for onnx dropped;
    // import satisfied via the bridge pattern in `add_to_linker_composed`.
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "ocr-pipeline-composed",
        imports: { default: trappable },
        exports: { default: async },
    });
}

pub use bindings::OcrPipelineComposed;
pub use bindings::OcrPipelineComposedPre;
pub use bindings::exports;

pub struct HostState {
    pub wasmos: wasmos_runtime::HostState,
    pub ort_table: ResourceTable,
    pub model_dir: PathBuf,
    pub cancel_probe: CancelProbe,
}

impl HostState {
    /// Build a HostState wired for the composed-plug path.
    ///
    /// `model_dir` is the parent dir that holds ALL sub-plug
    /// bundles the composed pipeline needs.  For a CRAFT +
    /// TrOCR pipeline: `model_dir/craft/model.onnx` +
    /// `model_dir/trocr-encoder/model.onnx` +
    /// `model_dir/trocr-decoder/model.onnx` — each with its
    /// own preprocessor_config.json / config.json / etc.
    /// metadata sidecars.  Preopened at `/models` inside the
    /// wasi ctx; inference-provider-ort's `load(name)` resolves
    /// to `${INFLECT_MODEL_DIR:-/models}/<name>/`.
    ///
    /// Read-only preopen — the composed pipeline never writes.
    pub fn new_composed(model_dir: PathBuf) -> Self {
        let mut builder = WasiCtxBuilder::new();
        builder.inherit_stdio().inherit_env();
        builder
            .preopened_dir(&model_dir, "/models", FsPerms::ReadOnly)
            .expect("preopen ocr-pipeline model dir");
        let wasi_ctx = builder.build();

        let wasmos = wasmos_runtime::HostState::with_wasi(wasi_ctx);

        Self {
            wasmos,
            ort_table: ResourceTable::new(),
            model_dir,
            cancel_probe: default_probe(),
        }
    }

    pub fn with_cancel(mut self, probe: CancelProbe) -> Self {
        self.cancel_probe = probe;
        self
    }

    pub fn set_cancel(&mut self, probe: CancelProbe) {
        self.cancel_probe = probe;
    }

    pub fn clear_cancel(&mut self) {
        self.cancel_probe = default_probe();
    }
}

fn default_probe() -> CancelProbe {
    Arc::new(|| false)
}

impl bindings::tegmentum::ai::cancel::Host for HostState {
    fn is_cancelled(&mut self) -> wasmtime::Result<bool> {
        Ok((self.cancel_probe)())
    }
}

struct CancelData;
impl HasData for CancelData {
    type Data<'a> = &'a mut HostState;
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        self.wasmos.ctx()
    }
}

pub fn add_to_linker_composed(
    engine: &Engine,
    linker: &mut Linker<HostState>,
    component: &Component,
    artifact_root: PathBuf,
) -> anyhow::Result<()> {
    wasmos_runtime::add_all_to_linker(linker, |s: &mut HostState| &mut s.wasmos)
        .map_err(anyhow::Error::from)?;
    wasmtime_wasi::p2::add_to_linker_async::<HostState>(linker)
        .map_err(anyhow::Error::from)?;
    {
        // Session-1 ONNX slice: install `HostOrtRuntime` via the
        // Slice-2A/2B bridge pattern.
        let handler: Arc<dyn wasmos_runtime_api::SyncHostCall> =
            Arc::new(wasmos_host_primitives_w48::onnx::HostOrtRuntime::new());
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
            engine,
            linker,
            component,
            wasmos_host_primitives_w48::onnx::INTERFACE_NAME,
            handler,
        )
        .map_err(anyhow::Error::from)?;
    }
    install_artifact_service_abstraction(engine, linker, component, artifact_root)?;
    bindings::tegmentum::ai::cancel::add_to_linker::<HostState, CancelData>(
        linker,
        |s: &mut HostState| s,
    )
    .map_err(anyhow::Error::from)?;
    Ok(())
}

pub fn install_artifact_service_abstraction(
    engine: &Engine,
    linker: &mut Linker<HostState>,
    component: &Component,
    artifact_root: PathBuf,
) -> anyhow::Result<()> {
    let handler: Arc<dyn wasmos_runtime_api::SyncHostCall> = Arc::new(
        wasmos_artifact_service_host::abstraction::HostArtifactServiceHost::new(
            wasmos_artifact_service_host::FsRootBackend::new(artifact_root),
        ),
    );
    wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
        engine,
        linker,
        component,
        wasmos_artifact_service_host::abstraction::INTERFACE_NAME,
        handler,
    )
    .map_err(anyhow::Error::from)?;
    Ok(())
}
