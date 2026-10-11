// Path A composed-host embedder for `dist/text-detect-ort.wasm`.
//
// Structural sibling of `crates/trocr-composed-host/`.  Same
// wasmos-runtime driver + linker wiring + shape; the difference
// is what the guest returns:
//
//   trocr-composed-host  — one Detection per call carrying the
//                          recognized text on Detection.label.
//   text-detect-composed-host — Vec<Detection> per call carrying
//                          per-region bboxes with empty labels
//                          and heatmap-derived confidence.
//
// Used for two things:
//
//   1. Standalone text-detect diagnostic (isolates
//      text-detect failures from downstream recognize stages).
//
//   2. Stage-3 driver for the numerics harness at
//      `crates/text-detect-component/tests/reference_numerics.rs`
//      — runs an ONNX bundle in-process so preprocess + encoder
//      + postprocess can round-trip against a Python reference.

pub mod host;

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use wasmtime::component::Component;
use wasmtime::{Config, Engine, Store};

/// Encoded image format the composed component accepts.  Mirrors
/// `tegmentum:ai/vision.image-format`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg,
    Png,
    Webp,
}

/// One detect() request.  The CLI maps --image + --format
/// (auto-detected from extension when absent) onto these.
pub struct DetectRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub image_bytes: Vec<u8>,
    pub image_format: ImageFormat,
    pub cancel: Option<host::CancelProbe>,
}

/// One detected text region.  Mirrors the guest's
/// `tegmentum:ai/vision.detection` shape at the runner boundary
/// — bbox in source-image pixel space + label (empty for the
/// text-detect standalone path) + heatmap-derived confidence.
pub struct DetectedRegion {
    pub label: String,
    pub confidence: f32,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Full-page result — every detected region + wall-clock time.
pub struct DetectResult {
    pub regions: Vec<DetectedRegion>,
    pub inference_seconds: f64,
}

/// End-to-end: load `dist/text-detect-ort.wasm`, wire the linker,
/// invoke `vision.detect(image)`, and return the per-region list.
pub fn run_detect(req: &DetectRequest) -> Result<DetectResult> {
    let engine = build_engine()?;
    let component = Component::from_file(&engine, &req.component_wasm)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component {}", req.component_wasm.display()))?;
    invoke_detect(&engine, &component, req)
}

/// Inner path — separated so a persistent-instance wrapper can
/// cache the parsed Component across calls.
pub fn invoke_detect(
    engine: &Engine,
    component: &Component,
    req: &DetectRequest,
) -> Result<DetectResult> {
    let mut linker = wasmtime::component::Linker::<host::HostState>::new(engine);
    host::add_to_linker_composed(engine, &mut linker, component, req.model_dir.clone())?;
    let pre = host::TextDetectComposedPre::new(
        linker
            .instantiate_pre(component)
            .map_err(anyhow::Error::from)?,
    )
    .map_err(anyhow::Error::from)?;
    invoke_detect_pre(engine, &pre, req)
}

/// Fast-path variant that consumes a pre-built
/// [`host::TextDetectComposedPre`].
pub fn invoke_detect_pre(
    engine: &Engine,
    pre: &host::TextDetectComposedPre<host::HostState>,
    req: &DetectRequest,
) -> Result<DetectResult> {
    let mut state = host::HostState::new_composed(req.model_dir.clone());
    if let Some(probe) = req.cancel.clone() {
        state = state.with_cancel(probe);
    }
    let mut store = Store::new(engine, state);
    // Bump hostcall fuel — the CRAFT ONNX bundle is ~80 MB and
    // wasmtime's default 128 MiB works today but leaves no room
    // for a larger sibling in the family (DBNet variants can hit
    // 200+ MB).  See [[wasmtime_hostcall_fuel_default]].
    store.set_hostcall_fuel(1 << 30);

    let text_detect = block_on(async { pre.instantiate_async(&mut store).await })
        .map_err(anyhow::Error::from)
        .context("instantiate composed text-detect under wasmos-runtime")?;

    let vision = text_detect.tegmentum_ai_vision();

    let image = host::exports::tegmentum::ai::vision::Image {
        data: req.image_bytes.clone(),
        format: match req.image_format {
            ImageFormat::Jpeg => host::exports::tegmentum::ai::vision::ImageFormat::Jpeg,
            ImageFormat::Png => host::exports::tegmentum::ai::vision::ImageFormat::Png,
            ImageFormat::Webp => host::exports::tegmentum::ai::vision::ImageFormat::Webp,
        },
    };

    let t = Instant::now();
    let result = block_on(async {
        // detect() takes an option<detection-options>; pass None
        // (text-detect uses CRAFT_DEFAULT postprocess knobs).
        vision.call_detect(&mut store, &image, None).await
    })
    .map_err(anyhow::Error::from)
    .context("guest.vision.call_detect")?;
    let elapsed = t.elapsed();

    let detections = result
        .map_err(|e| anyhow::anyhow!("guest returned vision-error: {e:?}"))?;
    let regions = detections
        .into_iter()
        .map(|d| DetectedRegion {
            label: d.label,
            confidence: d.confidence,
            x: d.box_.x,
            y: d.box_.y,
            width: d.box_.width,
            height: d.box_.height,
        })
        .collect();

    Ok(DetectResult {
        regions,
        inference_seconds: elapsed.as_secs_f64(),
    })
}

pub fn build_engine() -> Result<Engine> {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    cfg.wasm_gc(true);
    Engine::new(&cfg).map_err(anyhow::Error::from)
}

fn block_on<F, T>(fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime for block_on");
    rt.block_on(fut)
}
