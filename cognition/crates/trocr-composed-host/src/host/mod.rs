//! ADR-0029 abstraction-side host wiring for `dist/trocr-ort.wasm`.
//!
//! Pre-migration this crate owned a `wasmtime::component::Linker<
//! HostState>` + `WasiCtxBuilder` + a `host:onnx-runtime` handler
//! bridge-installed on the raw wasmtime linker via
//! `sync_bridge_resource::install_host_call` (Slice 2A).  The 2026-
//! 10-11 migration swaps that stack for the ADR-0029 abstraction
//! surface:
//!
//!   * `wasmos_runtime_select::SelectedSyncRuntime` provides the
//!     Engine + compile + instantiate path.
//!   * `wasmos_runtime_api::HostImports` owns the host-side
//!     interface satisfiers.  `host:onnx-runtime` installs through
//!     `HostOrtRuntime::install_on`, `host:artifact-service`
//!     through `HostArtifactServiceHost::install_on`, and the
//!     `tegmentum:ai/cancel` satisfier via a tiny
//!     [`CancelHost`] struct carrying a [`CancelProbe`] through
//!     `#[host_iface(sync)]`.
//!   * `wasmos_runtime_api::WasiEnvironment` replaces
//!     `WasiCtxBuilder`.  The TrOCR bundles still preopen at
//!     `/models` read-only.
//!
//! The pre-migration `HostState` struct, `WasiView` impl, and
//! `TrocrComposed` / `TrocrComposedPre` bindgen re-exports have
//! all retired — the abstraction owns the resource tables and
//! the wasi ctx, and `Value::Record` / `Value::Variant` hand-
//! marshalling replaces the typed `call_detect(&mut store, ...)`
//! accessor.

use std::path::PathBuf;
use std::sync::Arc;

use wasmos_artifact_service_host::abstraction::HostArtifactServiceHost;
use wasmos_artifact_service_host::FsRootBackend;
use wasmos_host_primitives_w48::onnx::HostOrtRuntime;
use wasmos_runtime_api::wasi::{Preopen, WasiEnvironment};
use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, RuntimeResult, WitEnum, WitRecord, WitVariant,
};

pub use wasmos_host_primitives_w48::OrtSession;

/// Cheap-clone probe answering "should the guest stop?"
pub type CancelProbe = Arc<dyn Fn() -> bool + Send + Sync + 'static>;

/// Convenience constructor for the always-false probe.
pub fn default_probe() -> CancelProbe {
    Arc::new(|| false)
}

// ── WIT mirror types for `tegmentum:ai/vision` ────────────────────

/// Mirror of `tegmentum:ai/vision.image-format`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum WitImageFormat {
    Jpeg,
    Png,
    Webp,
}

/// Mirror of `tegmentum:ai/vision.image` record.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct WitImage {
    pub data: Vec<u8>,
    pub format: WitImageFormat,
}

/// Mirror of `tegmentum:ai/vision.detection-options`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct WitDetectionOptions {
    pub confidence_threshold: Option<f32>,
    pub iou_threshold: Option<f32>,
    pub max_detections: Option<u32>,
}

/// Mirror of `tegmentum:ai/vision.bounding-box`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct WitBoundingBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Mirror of `tegmentum:ai/vision.detection`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct WitDetection {
    pub label: String,
    pub confidence: f32,
    #[wit_field("box")]
    pub r#box: WitBoundingBox,
}

/// Mirror of `tegmentum:ai/vision.vision-error`.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum WitVisionError {
    InvalidInput(String),
    UnsupportedFormat(String),
    InferenceFailed(String),
    Unsupported(String),
}

// ── tegmentum:ai/cancel satisfier ────────────────────────────────

pub const CANCEL_IFACE: &str = "tegmentum:ai/cancel";

/// Host-side satisfier for `tegmentum:ai/cancel.is-cancelled`.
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

// ── Build HostImports composition ────────────────────────────────

/// Build the three-interface `HostImports` the composed TrOCR
/// artifact needs: `host:onnx-runtime`, `host:artifact-service`,
/// and `tegmentum:ai/cancel`.
pub fn build_host_imports(model_dir: PathBuf, cancel: CancelProbe) -> HostImports {
    let imports = HostImports::new();
    let imports = HostOrtRuntime::new().install_on(imports);
    let imports =
        HostArtifactServiceHost::new(FsRootBackend::new(model_dir)).install_on(imports);
    imports.register_sync(CANCEL_IFACE, CancelHost::new(cancel))
}

/// Build the [`WasiEnvironment`] the composed TrOCR artifact runs
/// under.  Preopens `model_dir` read-only at `/models`.
pub fn build_wasi(model_dir: PathBuf) -> WasiEnvironment {
    WasiEnvironment::default()
        .inherit_stdin()
        .inherit_stdout()
        .inherit_stderr()
        .inherit_env()
        .with_preopen(Preopen::read_only(model_dir, "/models"))
}
