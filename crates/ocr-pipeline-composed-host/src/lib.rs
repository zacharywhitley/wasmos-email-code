// Path A composed-host embedder for `dist/ocr-pipeline-ort.wasm`.
//
// Structural sibling of `crates/trocr-composed-host/`.  Hosts the
// composed OCR pipeline artifact (text-detect + text-recognize
// plugs baked in via wac plug).  Callers pass an image; the
// composed guest internally decodes, detects regions, crops per
// region, recognizes each, and returns Vec<Detection> where each
// entry carries both a source-space bbox AND the recognized text.

pub mod host;

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use wasmtime::component::Component;
use wasmtime::{Config, Engine, Store};

/// Encoded image format the composed pipeline accepts.  Mirrors
/// `tegmentum:ai/vision.image-format` — raster only (jpeg/png/webp).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg,
    Png,
    Webp,
}

/// One recognize() request.  The CLI maps --image + --format
/// (auto-detected from extension when absent) onto these.
pub struct RecognizeRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub image_bytes: Vec<u8>,
    pub image_format: ImageFormat,
    pub cancel: Option<host::CancelProbe>,
}

/// One recognized region.  Mirrors the composed guest's
/// `tegmentum:ai/vision.detection` per-entry shape at the runner
/// boundary — bbox in source-image pixel space + label +
/// confidence.
pub struct RecognizedRegion {
    pub label: String,
    pub confidence: f32,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Full-page result — every detected region + wall-clock time.
pub struct RecognizeResult {
    pub regions: Vec<RecognizedRegion>,
    pub inference_seconds: f64,
}

/// End-to-end: load `dist/ocr-pipeline-ort.wasm`, wire the linker,
/// invoke `vision.detect(image)`, and return the per-region text
/// list.
pub fn run_recognize(req: &RecognizeRequest) -> Result<RecognizeResult> {
    let engine = build_engine()?;
    let component = Component::from_file(&engine, &req.component_wasm)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component {}", req.component_wasm.display()))?;
    invoke_recognize(&engine, &component, req)
}

/// Inner path — separated so a persistent-instance wrapper can
/// cache the parsed Component across calls.
pub fn invoke_recognize(
    engine: &Engine,
    component: &Component,
    req: &RecognizeRequest,
) -> Result<RecognizeResult> {
    let mut linker = wasmtime::component::Linker::<host::HostState>::new(engine);
    host::add_to_linker_composed(engine, &mut linker, component, req.model_dir.clone())?;
    let pre = host::OcrPipelineComposedPre::new(
        linker
            .instantiate_pre(component)
            .map_err(anyhow::Error::from)?,
    )
    .map_err(anyhow::Error::from)?;
    invoke_recognize_pre(engine, &pre, req)
}

/// Fast-path variant that consumes a pre-built
/// [`host::OcrPipelineComposedPre`].
pub fn invoke_recognize_pre(
    engine: &Engine,
    pre: &host::OcrPipelineComposedPre<host::HostState>,
    req: &RecognizeRequest,
) -> Result<RecognizeResult> {
    let mut state = host::HostState::new_composed(req.model_dir.clone());
    if let Some(probe) = req.cancel.clone() {
        state = state.with_cancel(probe);
    }
    let mut store = Store::new(engine, state);
    // Bump hostcall fuel — the composed OCR pipeline loads
    // TWO sub-plugs, each with its own ONNX bundle read
    // (CRAFT ~80 MB, TrOCR encoder ~85 MB, TrOCR decoder
    // ~150 MB, tesseract traineddata up to ~50 MB).  Any
    // single load can exceed wasmtime's 128 MiB default
    // (traps "fuel allocated for hostcalls has been
    // exhausted" at inference-provider-ort's session::load
    // via graph::load).  See [[wasmtime_hostcall_fuel_default]]
    // in auto-memory + sibling `cognition-vit-runner`'s
    // 1 GiB bump.  1 GiB covers every realistic single-file
    // bundle for the foreseeable future.
    store.set_hostcall_fuel(1 << 30);

    // CoreML variance-investigation (2026-09-25): when
    // `OCR_PIPELINE_TIMING_SPLIT=1` is set, print separate
    // instantiate-time and inference-time to stderr so the
    // 10.7s→31.5s CoreML variance can be attributed to a
    // specific phase (Session::load vs Session::run) rather
    // than lumped in the single "inference:" total.  Off by
    // default so the standard "inference: N.NNNs" line stays
    // grep-stable for existing bench scripts.
    let timing_split = std::env::var("OCR_PIPELINE_TIMING_SPLIT")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let t_instantiate = Instant::now();
    let pipeline = block_on(async { pre.instantiate_async(&mut store).await })
        .map_err(anyhow::Error::from)
        .context("instantiate composed pipeline under wasmos-runtime")?;
    let instantiate_elapsed = t_instantiate.elapsed();
    if timing_split {
        eprintln!("timing.instantiate: {:.3}s", instantiate_elapsed.as_secs_f64());
    }

    let vision = pipeline.tegmentum_ai_vision();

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
        // (pipeline uses defaults for both sub-plugs).
        vision.call_detect(&mut store, &image, None).await
    })
    .map_err(anyhow::Error::from)
    .context("guest.vision.call_detect")?;
    let elapsed = t.elapsed();
    if timing_split {
        eprintln!("timing.detect:      {:.3}s", elapsed.as_secs_f64());
        eprintln!(
            "timing.total:       {:.3}s",
            (instantiate_elapsed + elapsed).as_secs_f64()
        );
    }

    let detections = result
        .map_err(|e| anyhow::anyhow!("guest returned vision-error: {e:?}"))?;
    let regions = detections
        .into_iter()
        .map(|d| RecognizedRegion {
            label: d.label,
            confidence: d.confidence,
            x: d.box_.x,
            y: d.box_.y,
            width: d.box_.width,
            height: d.box_.height,
        })
        .collect();

    Ok(RecognizeResult {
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
