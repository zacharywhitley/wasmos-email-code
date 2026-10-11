//! ADR-0029 abstraction-side driver state for `detect.composed.wasm`.
//!
//! The pre-ADR-0029 sibling `detect-component-wasmos-host` (which
//! linked wasmtime directly) was retired in the Q3 dep-discipline
//! revisit; this crate is the single Detect driver now. It drives
//! the composed artifact through the ADR-0029 `wasmos-runtime-api`
//! abstraction:
//!
//!   - The runtime (compile + instantiate) comes from
//!     [`wasmos_runtime_select::SelectedRuntime`] (wasmtime-LTS
//!     adapter by default), not a raw `wasmtime::Engine`.
//!   - The host imports come from
//!     [`wasmos_runtime_api::HostImports`], not a raw
//!     `wasmtime::component::Linker`.
//!   - The WASI environment comes from
//!     [`wasmos_runtime_api::WasiEnvironment`], not
//!     `wasmtime_wasi::WasiCtxBuilder`.
//!   - The two host services the composed component actually
//!     imports (`host:onnx-runtime/runtime@0.1.0` and
//!     `host:artifact-service/service@0.2.1`) install through the
//!     abstraction-side satisfiers landed in Steps 2 and 3a of
//!     this arc — [`HostOrtRuntime`] and
//!     [`HostArtifactServiceHost`] respectively. Neither pulls
//!     wasmtime types onto this crate's surface.
//!
//! ## What retired
//!
//! - `wasmos_runtime::HostState` and `add_all_to_linker`. The
//!   umbrella wasmos-runtime installs a broad `host:*` /
//!   `wasmos:host/*` interface set; the composed detect artifact
//!   only imports `host:onnx-runtime`, `host:artifact-service`,
//!   and `wasi:*` (see the pre-port module docstring). None of the
//!   umbrella's other interfaces were used; installing them was
//!   dead weight, and it dragged in wasmos-runtime's wasmtime-48
//!   pin against this crate's wasmtime-47 pin (the pre-port build
//!   error the ADR-0029 port is the forcing function to fix).
//! - The world bindgen (`bindings::DetectComposed`). Typed
//!   guest-facing exports have been replaced by
//!   [`wasmos_runtime_api::Instance::call_export`] calls carrying
//!   hand-marshalled [`Value`]s. This is a real ergonomics
//!   regression versus bindgen; the type mirrors below carry the
//!   `#[derive(WitRecord / WitVariant / WitEnum)]` derives that
//!   drive the marshalling.
//!
//! The `-wasmos-host` sibling (raw-wasmtime, pre-ADR-0029) that
//! kept a bindgen path intact for a different world + embedding
//! style was retired in the Q3 dep-discipline revisit.

use std::path::PathBuf;
use std::sync::Arc;

use wasmos_artifact_service_host::abstraction::HostArtifactServiceHost;
use wasmos_artifact_service_host::FsRootBackend;
use wasmos_host_primitives::onnx::HostOrtRuntime;
use wasmos_runtime_api::{HostImports, Preopen, WasiEnvironment, WitEnum, WitRecord, WitVariant};

// ── WIT mirror types for `tegmentum:ai/vision` ─────────────────────
//
// These replace the bindgen-generated types the pre-port code named
// as `host::exports::tegmentum::ai::vision::*`. Wire compatibility
// depends on field/case names matching the WIT — the derives
// auto-kebab Rust snake_case (`content_type` → `content-type`) and
// auto-lowercase Rust PascalCase enum variants (`Jpeg` → `jpeg`).

/// Mirror of `tegmentum:ai/vision.image-format`. WIT `enum` — all
/// arms are payloadless.
#[derive(Debug, Clone, Copy, PartialEq, WitEnum)]
pub enum ImageFormat {
    Jpeg,
    Png,
    Webp,
}

/// Mirror of `tegmentum:ai/vision.image` record. `data` is the raw
/// encoded bytes; `format` tells the composed component's decoder
/// which codec to run.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Image {
    pub data: Vec<u8>,
    pub format: ImageFormat,
}

/// Mirror of `tegmentum:ai/vision.detection-options`. Every field
/// optional; the composed component's reference implementation
/// applies the documented defaults (0.25 / 0.7 / 300) when a field
/// is `None`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct DetectionOptions {
    pub confidence_threshold: Option<f32>,
    pub iou_threshold: Option<f32>,
    pub max_detections: Option<u32>,
}

/// Mirror of `tegmentum:ai/vision.bounding-box` — normalised
/// top-left xywh in [0.0, 1.0].
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct BoundingBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Mirror of `tegmentum:ai/vision.detection`.  WIT field name is
/// `box` — a Rust keyword — so we use `r#box` here + an explicit
/// `#[wit_field("box")]` override so `#[derive(WitRecord)]` decodes
/// against the correct wire name.  The comment previously claimed
/// the macro auto-strips `r#`; second-dogfood verification against
/// the yolov8n composed guest produced `missing required field
/// "r#box"` at decode time, disproving that claim.  Explicit
/// override lands the mapping unambiguously.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Detection {
    pub label: String,
    pub confidence: f32,
    #[wit_field("box")]
    pub r#box: BoundingBox,
}

/// Mirror of `tegmentum:ai/vision.vision-error`. Four arms, each
/// carrying a `String` payload with implementation-specific detail.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum VisionError {
    InvalidInput(String),
    UnsupportedFormat(String),
    InferenceFailed(String),
    Unsupported(String),
}

// ── Registration helpers ───────────────────────────────────────────

/// Build the [`HostImports`] the composed detect artifact needs at
/// runtime. Two interfaces:
///
///   - `host:onnx-runtime/runtime@0.1.0` — the C++-edge ORT primitive
///     the guest-side `inference-provider-ort` imports.
///   - `host:artifact-service/service@0.2.1` — the runtime name→bytes
///     primitive `inference-provider-ort` uses to load model weights.
///     Backed by an [`FsRootBackend`] rooted at `model_dir`.
///
/// Nothing else. `wasi:*` is installed by the adapter automatically
/// via `ExecutionContext::with_wasi(...)`; every other `host:*` and
/// `wasmos:*` interface the umbrella used to register is dead weight
/// for the composed detect artifact (see the module docstring).
pub fn build_host_imports(model_dir: PathBuf) -> HostImports {
    let mut imports = HostImports::new();
    imports = HostOrtRuntime::new().install_on(imports);
    imports = HostArtifactServiceHost::new(FsRootBackend::new(model_dir)).install_on(imports);
    imports
}

/// Build the [`WasiEnvironment`] the composed detect artifact runs
/// under. Mounts `model_dir` read-only at `/models/yolov8n` — the
/// preopen convention `inference-provider-ort` walks with
/// `load("yolov8n")` in the current M5.6 wiring. Inherits stdio + env
/// so JSON output from the CLI still reaches the terminal.
///
/// Unlike the sibling inflect-wasmos-linked host we don't preopen a
/// writable scratch dir — detect-component's bundled `image` decoder
/// is pure (docs/milestone-10-plan.md §10.6) and needs no writable
/// filesystem at runtime.
pub fn build_wasi_environment(model_dir: PathBuf) -> WasiEnvironment {
    let mut env = WasiEnvironment::inherit_stdio();
    env.preopens.push(Preopen::read_only(model_dir, "/models/yolov8n"));
    env
}

/// Runtime-picker helper. This detect crate has zero WAMR / edge /
/// browser code paths, so the wasmtime-LTS adapter is the only
/// realistic target — feature-gate at the crate level and hand back
/// an `Arc<SelectedRuntime>` the caller can share across
/// instantiations. Kept as a helper so `run_detect` in `lib.rs`
/// doesn't repeat the boilerplate.
pub fn build_runtime() -> anyhow::Result<Arc<wasmos_runtime_select::SelectedRuntime>> {
    use wasmos_runtime_api::RuntimeConfig;
    let runtime =
        wasmos_runtime_select::SelectedRuntime::new(RuntimeConfig::default()).map_err(|e| {
            anyhow::anyhow!("wasmos-runtime-select: SelectedRuntime::new failed: {e}")
        })?;
    Ok(Arc::new(runtime))
}
