//! Wasmos-runtime embedder for the §18 hand-landmark composed ML nodes.
//!
//! Migrated 2026-10-11 (Session 8 of the cognition ADR-0029 arc) from
//! world-level `wasmtime::component::bindgen!` (two separate bindgens
//! across `palm-detect-composed` + `landmarks-model-composed`) + the
//! Engine/Store/Linker triad onto
//! `wasmos_runtime_select::SelectedSyncRuntime` + the
//! `#[host_iface(sync)]` abstraction surface. The LiteRT Layer-1
//! primitive handler now installs on `HostImports` via
//! `LitertRuntimeHost::install_on` (the Session-2 abstraction wire)
//! rather than the raw-wasmtime bridge the pre-migration code reached
//! via `wasi_nn_native_host::add_all_wasi_nn_primitives`.
//!
//! ## Composed guests
//!
//! * [`PalmDetectComposedHost`] hosts
//!   `dist/hand-landmark-palm-detect-litert-native-composed.wasm`
//!   (palm-detect-component + wasi-nn-litert-component).
//! * [`LandmarksModelComposedHost`] hosts
//!   `dist/hand-landmark-landmarks-model-litert-native-composed.wasm`.
//!
//! Both composed guests import `host:litert-runtime/runtime@0.1.0`
//! and `wasi:filesystem/*`; the host wires the former via
//! `LitertRuntimeHost::install_on(HostImports::new())` and the latter
//! by preopening the caller-provided model directory at `/` so the
//! components find their TFLite files at the fixed names
//! (`palm-detect.tflite` / `landmarks-model.tflite`) they read.
//!
//! The exports are declared with the shared vision interfaces at
//! `tegmentum:cognition-vision@1.0.0`; the host hand-marshals
//! `cognition_vision::Image` into `Value::Record` and parses the
//! returned `detection-list` / `landmark-list` back out.
//!
//! ## API contract
//!
//! ```ignore
//! use cognition_hand_landmark_runner::{
//!     PalmDetectComposedHost, LandmarksModelComposedHost,
//! };
//! use cognition_vision::Image;
//!
//! let bytes = std::fs::read("dist/hand-landmark-palm-detect-litert-native-composed.wasm")?;
//! let host = PalmDetectComposedHost::new(
//!     &bytes,
//!     std::path::PathBuf::from("cognition-models/hand-landmark"),
//! )?;
//! let detections = host.detect(&image).await?;
//! ```

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use cognition_vision::{
    BoundingBox, Detection, DetectionList, Image, Landmark, LandmarkList, PixelFormat,
};
use wasmos_runtime_api::{
    config::OptimizationLevel,
    wasi::{Preopen, WasiEnvironment},
    CompileOptions, CompiledComponent, ComponentSource, ExecutionContext, HostImports,
    RuntimeConfig, Value,
};
use wasmos_runtime_select::SelectedSyncRuntime;

/// The composed `palm-detect` guest's exported method.
const DETECT_EXPORT: &str = "tegmentum:cognition-vision/detect@1.0.0#detect";
/// The composed `landmarks-model` guest's exported method.
const LANDMARKS_EXPORT: &str = "tegmentum:cognition-vision/landmarks@1.0.0#landmarks";

// ── Shared setup ───────────────────────────────────────────────────

/// Build a `SelectedSyncRuntime` with the Phase-2 default knobs the
/// composed guests need (`wasm_exceptions` on, Balanced optimizer),
/// then compile the composed component.
fn prepare_common(
    composed_wasm: &[u8],
    label: &str,
) -> Result<(SelectedSyncRuntime, CompiledComponent)> {
    let config = RuntimeConfig::default()
        .with_wasm_exceptions(true)
        .with_optimization(OptimizationLevel::Balanced);
    let runtime = SelectedSyncRuntime::new(config)
        .map_err(|e| anyhow!("SelectedSyncRuntime::new: {e}"))?;
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: bytes::Bytes::copy_from_slice(composed_wasm),
                name: Some(label.into()),
            },
            CompileOptions::default(),
        )
        .map_err(|e| anyhow!("compile_component ({label}): {e}"))?;
    Ok((runtime, component))
}

/// Build the `WasiEnvironment` the composed guests need: the model
/// directory preopened at `/` (read-only) so the components find
/// their `.tflite` files at the fixed names they read, plus
/// stdout/stderr/env for diagnostics.
fn build_wasi(model_dir: PathBuf) -> WasiEnvironment {
    WasiEnvironment::default()
        .with_preopen(Preopen::read_only(model_dir, "/"))
        .inherit_stdout()
        .inherit_stderr()
        .inherit_env()
}

/// Build the `HostImports` the composed guests need: the LiteRT
/// Layer-1 primitive wired via its Session-2 abstraction wire.
fn build_host_imports() -> HostImports {
    litert_runtime_native_w48::LitertRuntimeHost::new().install_on(HostImports::new())
}

// ── Image → Value lowering ─────────────────────────────────────────

/// Hand-marshal `cognition_vision::Image` into the WIT
/// `tegmentum:cognition-vision/types@1.0.0.image` record shape.
fn image_to_value(image: &Image) -> Value {
    let fmt = match image.format {
        PixelFormat::Rgb8 => "rgb8",
        PixelFormat::Rgba8 => "rgba8",
        PixelFormat::Gray8 => "gray8",
        PixelFormat::Gray16 => "gray16",
        PixelFormat::Bgr8 => "bgr8",
        // `cognition_vision::PixelFormat` is `#[non_exhaustive]`;
        // the WIT enum arm set tracks it exactly today, but a future
        // variant will trip here — fall back to `rgb8` to keep the
        // guest happy. Matches the pre-migration bindgen fallback.
        _ => "rgb8",
    };
    Value::Record(vec![
        ("width".into(), Value::U32(image.width)),
        ("height".into(), Value::U32(image.height)),
        ("format".into(), Value::Enum(fmt.into())),
        (
            "data".into(),
            Value::Bytes(bytes::Bytes::copy_from_slice(&image.data)),
        ),
    ])
}

// ── Value → native lifting ─────────────────────────────────────────

fn single_return(vs: Vec<Value>, where_: &str) -> Result<Value> {
    if vs.len() != 1 {
        return Err(anyhow!("{where_}: expected 1 return, got {}", vs.len()));
    }
    Ok(vs.into_iter().next().unwrap())
}

fn take_field(fields: &mut Vec<(String, Value)>, name: &str, where_: &str) -> Result<Value> {
    let idx = fields
        .iter()
        .position(|(k, _)| k == name)
        .ok_or_else(|| anyhow!("{where_}: missing field `{name}`"))?;
    Ok(fields.remove(idx).1)
}

fn expect_f32(v: Value, where_: &str) -> Result<f32> {
    match v {
        Value::F32(f) => Ok(f),
        other => Err(anyhow!("{where_}: expected Value::F32, got {other:?}")),
    }
}

fn expect_u32(v: Value, where_: &str) -> Result<u32> {
    match v {
        Value::U32(n) => Ok(n),
        other => Err(anyhow!("{where_}: expected Value::U32, got {other:?}")),
    }
}

fn expect_string(v: Value, where_: &str) -> Result<String> {
    match v {
        Value::String(s) => Ok(s),
        other => Err(anyhow!("{where_}: expected Value::String, got {other:?}")),
    }
}

fn expect_record(v: Value, where_: &str) -> Result<Vec<(String, Value)>> {
    match v {
        Value::Record(fields) => Ok(fields),
        other => Err(anyhow!("{where_}: expected Value::Record, got {other:?}")),
    }
}

fn expect_list(v: Value, where_: &str) -> Result<Vec<Value>> {
    match v {
        Value::List(items) => Ok(items),
        other => Err(anyhow!("{where_}: expected Value::List, got {other:?}")),
    }
}

fn value_to_bounding_box(v: Value) -> Result<BoundingBox> {
    let mut fields = expect_record(v, "bounding-box")?;
    let x = expect_f32(take_field(&mut fields, "x", "bounding-box")?, "bounding-box.x")?;
    let y = expect_f32(take_field(&mut fields, "y", "bounding-box")?, "bounding-box.y")?;
    let width = expect_f32(
        take_field(&mut fields, "width", "bounding-box")?,
        "bounding-box.width",
    )?;
    let height = expect_f32(
        take_field(&mut fields, "height", "bounding-box")?,
        "bounding-box.height",
    )?;
    let confidence = expect_f32(
        take_field(&mut fields, "confidence", "bounding-box")?,
        "bounding-box.confidence",
    )?;
    Ok(BoundingBox {
        x,
        y,
        width,
        height,
        confidence,
    })
}

fn value_to_detection(v: Value) -> Result<Detection> {
    let mut fields = expect_record(v, "detection")?;
    let bbox = value_to_bounding_box(take_field(&mut fields, "bbox", "detection")?)?;
    let class_id = expect_u32(
        take_field(&mut fields, "class-id", "detection")?,
        "detection.class-id",
    )?;
    let label = expect_string(
        take_field(&mut fields, "label", "detection")?,
        "detection.label",
    )?;
    let score = expect_f32(
        take_field(&mut fields, "score", "detection")?,
        "detection.score",
    )?;
    Ok(Detection {
        bbox,
        class_id,
        label,
        score,
    })
}

fn value_to_detection_list(v: Value) -> Result<DetectionList> {
    let mut fields = expect_record(v, "detection-list")?;
    let items = expect_list(
        take_field(&mut fields, "detections", "detection-list")?,
        "detection-list.detections",
    )?;
    let detections = items
        .into_iter()
        .map(value_to_detection)
        .collect::<Result<Vec<_>>>()?;
    Ok(DetectionList { detections })
}

fn value_to_landmark(v: Value) -> Result<Landmark> {
    let mut fields = expect_record(v, "landmark")?;
    let x = expect_f32(take_field(&mut fields, "x", "landmark")?, "landmark.x")?;
    let y = expect_f32(take_field(&mut fields, "y", "landmark")?, "landmark.y")?;
    let z = expect_f32(take_field(&mut fields, "z", "landmark")?, "landmark.z")?;
    let visibility = expect_f32(
        take_field(&mut fields, "visibility", "landmark")?,
        "landmark.visibility",
    )?;
    Ok(Landmark {
        x,
        y,
        z,
        visibility,
    })
}

fn value_to_landmark_list(v: Value) -> Result<LandmarkList> {
    let mut fields = expect_record(v, "landmark-list")?;
    let items = expect_list(
        take_field(&mut fields, "landmarks", "landmark-list")?,
        "landmark-list.landmarks",
    )?;
    let landmarks = items
        .into_iter()
        .map(value_to_landmark)
        .collect::<Result<Vec<_>>>()?;
    Ok(LandmarkList { landmarks })
}

// ── PalmDetectComposedHost ────────────────────────────────────────

/// Wasmos-runtime embedder for the composed `palm-detect` §18 node.
/// Cheap to clone; internal state is behind `Arc`.
#[derive(Clone)]
pub struct PalmDetectComposedHost {
    inner: Arc<PalmDetectInner>,
}

impl std::fmt::Debug for PalmDetectComposedHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PalmDetectComposedHost")
            .field("model_dir", &self.inner.model_dir)
            .finish_non_exhaustive()
    }
}

struct PalmDetectInner {
    runtime: SelectedSyncRuntime,
    component: CompiledComponent,
    model_dir: PathBuf,
}

impl PalmDetectComposedHost {
    pub fn new(composed_wasm: &[u8], model_dir: PathBuf) -> Result<Self> {
        let (runtime, component) = prepare_common(composed_wasm, "palm-detect-composed")?;
        Ok(Self {
            inner: Arc::new(PalmDetectInner {
                runtime,
                component,
                model_dir,
            }),
        })
    }

    /// Run the composed guest's `detect` export against `image`.
    /// Loads `palm-detect.tflite` from the preopened model directory
    /// on first call (guest-side cache).
    pub async fn detect(&self, image: &Image) -> Result<DetectionList> {
        let imports = build_host_imports();
        let wasi = build_wasi(self.inner.model_dir.clone());
        let ctx = ExecutionContext::new()
            .with_wasi(wasi)
            .with_host_imports(imports);
        let mut instance = self
            .inner
            .runtime
            .instantiate(&self.inner.component, ctx)
            .map_err(|e| anyhow!("instantiate palm-detect composed guest: {e}"))?;

        let image_val = image_to_value(image);
        let returned = instance
            .call_export(DETECT_EXPORT, &[image_val])
            .map_err(|e| anyhow!("call palm-detect.detect: {e}"))?;

        value_to_detection_list(single_return(returned, "palm-detect.detect")?)
    }
}

// ── LandmarksModelComposedHost ────────────────────────────────────

/// Wasmos-runtime embedder for the composed `landmarks-model` §18
/// node. Cheap to clone; internal state is behind `Arc`.
#[derive(Clone)]
pub struct LandmarksModelComposedHost {
    inner: Arc<LandmarksModelInner>,
}

impl std::fmt::Debug for LandmarksModelComposedHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LandmarksModelComposedHost")
            .field("model_dir", &self.inner.model_dir)
            .finish_non_exhaustive()
    }
}

struct LandmarksModelInner {
    runtime: SelectedSyncRuntime,
    component: CompiledComponent,
    model_dir: PathBuf,
}

impl LandmarksModelComposedHost {
    pub fn new(composed_wasm: &[u8], model_dir: PathBuf) -> Result<Self> {
        let (runtime, component) = prepare_common(composed_wasm, "landmarks-model-composed")?;
        Ok(Self {
            inner: Arc::new(LandmarksModelInner {
                runtime,
                component,
                model_dir,
            }),
        })
    }

    /// Run the composed guest's `landmarks` export against `image`
    /// (typically already RoI-cropped to 224x224 / normalized).
    pub async fn landmarks(&self, image: &Image) -> Result<LandmarkList> {
        let imports = build_host_imports();
        let wasi = build_wasi(self.inner.model_dir.clone());
        let ctx = ExecutionContext::new()
            .with_wasi(wasi)
            .with_host_imports(imports);
        let mut instance = self
            .inner
            .runtime
            .instantiate(&self.inner.component, ctx)
            .map_err(|e| anyhow!("instantiate landmarks-model composed guest: {e}"))?;

        let image_val = image_to_value(image);
        let returned = instance
            .call_export(LANDMARKS_EXPORT, &[image_val])
            .map_err(|e| anyhow!("call landmarks.landmarks: {e}"))?;

        value_to_landmark_list(single_return(returned, "landmarks.landmarks")?)
    }
}
