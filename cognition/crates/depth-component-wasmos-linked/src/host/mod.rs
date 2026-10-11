//! ADR-0029 abstraction-side driver state for `depth.composed.wasm`.
//!
//! Mirrors detect-runner's host module: install the two host services
//! the composed depth guest imports (`host:onnx-runtime` +
//! `host:artifact-service`), preopen `model_dir` at `/models/depth`,
//! and hand out an `Arc<SelectedRuntime>` for compile + instantiate.
//!
//! WIT mirror types below match `wit/estimate.wit` — the `depth`
//! sub-interface.

use std::path::PathBuf;
use std::sync::Arc;

use wasmos_artifact_service_host::abstraction::HostArtifactServiceHost;
use wasmos_artifact_service_host::FsRootBackend;
use wasmos_host_primitives::onnx::HostOrtRuntime;
use wasmos_runtime_api::{HostImports, Preopen, WasiEnvironment, WitEnum, WitRecord, WitVariant};

#[derive(Debug, Clone, Copy, PartialEq, WitEnum)]
pub enum ImageFormat {
    Jpeg,
    Png,
    Webp,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Image {
    pub data: Vec<u8>,
    pub format: ImageFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, WitEnum)]
pub enum DepthScale {
    Meters,
    Normalized,
    Raw,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct EstimateOptions {
    pub scale: Option<DepthScale>,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct DepthField {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub scale: DepthScale,
}

#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum DepthError {
    InvalidInput(String),
    UnsupportedFormat(String),
    InferenceFailed(String),
    Unsupported(String),
}

pub fn build_host_imports(model_dir: PathBuf) -> HostImports {
    let mut imports = HostImports::new();
    imports = HostOrtRuntime::new().install_on(imports);
    imports = HostArtifactServiceHost::new(FsRootBackend::new(model_dir)).install_on(imports);
    imports
}

pub fn build_wasi_environment(model_dir: PathBuf) -> WasiEnvironment {
    let mut env = WasiEnvironment::inherit_stdio();
    env.preopens.push(Preopen::read_only(model_dir, "/models/depth"));
    env
}

pub fn build_runtime() -> anyhow::Result<Arc<wasmos_runtime_select::SelectedRuntime>> {
    use wasmos_runtime_api::RuntimeConfig;
    let runtime =
        wasmos_runtime_select::SelectedRuntime::new(RuntimeConfig::default()).map_err(|e| {
            anyhow::anyhow!("wasmos-runtime-select: SelectedRuntime::new failed: {e}")
        })?;
    Ok(Arc::new(runtime))
}
