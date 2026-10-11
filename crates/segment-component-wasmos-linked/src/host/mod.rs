//! ADR-0029 abstraction-side driver state for `segment.composed.wasm`.
//!
//! Mirrors `detect-component-wasmos-linked`'s host module: install
//! only the two host services the composed segment guest actually
//! imports (`host:onnx-runtime` + `host:artifact-service`), preopen
//! `model_dir` at `/models/<name>`, and hand the caller an
//! `Arc<SelectedRuntime>` for compile + instantiate.
//!
//! WIT mirror types below match `wit/segment.wit`. They exist because
//! `wasmos-runtime-api::Instance::call_export` takes hand-marshalled
//! `Value`s rather than bindgen types.

use std::path::PathBuf;
use std::sync::Arc;

use wasmos_artifact_service_host::abstraction::HostArtifactServiceHost;
use wasmos_artifact_service_host::FsRootBackend;
use wasmos_host_primitives::onnx::HostOrtRuntime;
use wasmos_runtime_api::{HostImports, Preopen, WasiEnvironment, WitEnum, WitRecord, WitVariant};

// ── WIT mirror types for `tegmentum:ai/segment` ────────────────────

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
pub enum MaskFormat {
    Bitmap,
    Rle,
    Polygon,
    Tensor,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct PointPrompt {
    pub x: f32,
    pub y: f32,
    pub positive: bool,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct BoxPrompt {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Mirror of `segment.prompt`.  The `box` arm's Rust ident is `r#box`;
/// the `WitVariant` derive kebab-cases the case name so it reaches
/// the wire as `box`.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum Prompt {
    Point(PointPrompt),
    #[wit_case("box")]
    Box(BoxPrompt),
    Grid(u32),
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct SegmentOptions {
    pub prompts: Vec<Prompt>,
    pub mask_format: Option<MaskFormat>,
    pub score_threshold: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct BitmapMask {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct RleMask {
    pub data: Vec<u8>,
    pub encoding: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct PointCoord {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct TensorMask {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum Mask {
    Bitmap(BitmapMask),
    Rle(RleMask),
    Polygon(Vec<Vec<PointCoord>>),
    Tensor(TensorMask),
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct SegmentResult {
    pub label: Option<String>,
    pub score: Option<f32>,
    pub mask: Mask,
}

#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum SegmentError {
    InvalidInput(String),
    UnsupportedFormat(String),
    InferenceFailed(String),
    Unsupported(String),
}

// ── Registration helpers (mirrors detect-runner) ───────────────────

pub fn build_host_imports(model_dir: PathBuf) -> HostImports {
    let mut imports = HostImports::new();
    imports = HostOrtRuntime::new().install_on(imports);
    imports = HostArtifactServiceHost::new(FsRootBackend::new(model_dir)).install_on(imports);
    imports
}

/// Preopens `model_dir` at `/models/segment`. The exact sub-path is a
/// convention with the composed guest — SAM-2 / Mask2Former's
/// `load("segment")` walks it.
pub fn build_wasi_environment(model_dir: PathBuf) -> WasiEnvironment {
    let mut env = WasiEnvironment::inherit_stdio();
    env.preopens.push(Preopen::read_only(model_dir, "/models/segment"));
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
