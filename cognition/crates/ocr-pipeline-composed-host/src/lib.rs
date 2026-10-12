// ADR-0029 abstraction-side embedder for `dist/ocr-pipeline-ort.wasm`.
//
// Migrated 2026-10-11 from world-level `wasmtime::component::
// bindgen!` + Engine/Store/Linker triad onto
// `wasmos_runtime_select::SelectedSyncRuntime` as part of the
// cognition ADR-0029 MIGRATE-RUNNER slice.  Hosts the composed
// OCR pipeline artifact (text-detect + text-recognize plugs
// baked in via wac plug).  Callers pass an image; the composed
// guest internally decodes, detects regions, crops per region,
// recognizes each, and returns Vec<Detection> where each entry
// carries both a source-space bbox AND the recognized text.
//
// Public API preserved: `run_recognize` / `invoke_recognize` /
// `invoke_recognize_pre` still take the same `RecognizeRequest`
// + return the same `RecognizeResult`.  The `Pre` type is now a
// `CompiledComponent` + a cached `SelectedSyncRuntime`;
// `invoke_recognize_pre` instantiates a fresh `SyncInstance` per
// call (matching the pre-migration fresh-Store-per-call
// discipline).  `build_engine` is gone — the runtime config
// lives in `make_pre`.

pub mod host;

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use wasmos_runtime_api::{
    config::OptimizationLevel, CompileOptions, CompiledComponent, ComponentSource,
    ExecutionContext, RuntimeConfig, Value,
};
use wasmos_runtime_select::SelectedSyncRuntime;

pub use host::CancelProbe;

/// Full-qualified export name for the pipeline's semantic entry
/// point.  `vision.wit` has `package tegmentum:ai;` (no version),
/// so the component-model export name is unversioned.
const VISION_DETECT: &str = "tegmentum:ai/vision#detect";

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
    pub cancel: Option<CancelProbe>,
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

/// Cached pre-compiled `CompiledComponent` + the runtime that
/// compiled it. `instantiate` builds a fresh `SyncInstance` per
/// `invoke_recognize_pre` call.
pub struct OcrPipelinePre {
    runtime: SelectedSyncRuntime,
    component: CompiledComponent,
}

/// End-to-end: load `dist/ocr-pipeline-ort.wasm`, wire the
/// imports, invoke `vision.detect(image)`, and return the
/// per-region text list.
pub fn run_recognize(req: &RecognizeRequest) -> Result<RecognizeResult> {
    let pre = make_pre(&req.component_wasm)?;
    invoke_recognize_pre(&pre, req)
}

/// Inner path — separated so a persistent-instance wrapper can
/// cache the compiled component across calls.
pub fn invoke_recognize(req: &RecognizeRequest) -> Result<RecognizeResult> {
    let pre = make_pre(&req.component_wasm)?;
    invoke_recognize_pre(&pre, req)
}

/// Fast-path variant that consumes a pre-built [`OcrPipelinePre`].
pub fn invoke_recognize_pre(
    pre: &OcrPipelinePre,
    req: &RecognizeRequest,
) -> Result<RecognizeResult> {
    let cancel = req.cancel.clone().unwrap_or_else(host::default_probe);
    let imports = host::build_host_imports(req.model_dir.clone(), cancel);
    let wasi = host::build_wasi(req.model_dir.clone());
    let ctx = ExecutionContext::new().with_wasi(wasi).with_host_imports(imports);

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
    let mut instance = pre
        .runtime
        .instantiate(&pre.component, ctx)
        .map_err(|e| anyhow!("instantiate composed pipeline under wasmos-runtime: {e}"))?;
    let instantiate_elapsed = t_instantiate.elapsed();
    if timing_split {
        eprintln!("timing.instantiate: {:.3}s", instantiate_elapsed.as_secs_f64());
    }

    let image_val = val_image(&req.image_bytes, req.image_format);
    let options_val = Value::Option(None);

    let t = Instant::now();
    let returned = instance
        .call_export(VISION_DETECT, &[image_val, options_val])
        .map_err(|e| anyhow!("call_export({VISION_DETECT}): {e}"))?;
    let elapsed = t.elapsed();
    if timing_split {
        eprintln!("timing.detect:      {:.3}s", elapsed.as_secs_f64());
        eprintln!(
            "timing.total:       {:.3}s",
            (instantiate_elapsed + elapsed).as_secs_f64()
        );
    }

    let detections = parse_detect_return(returned)?;
    let regions = detections
        .into_iter()
        .map(|d| RecognizedRegion {
            label: d.label,
            confidence: d.confidence,
            x: d.x,
            y: d.y,
            width: d.width,
            height: d.height,
        })
        .collect();

    Ok(RecognizeResult {
        regions,
        inference_seconds: elapsed.as_secs_f64(),
    })
}

/// Build the pre-compiled component + runtime.  The runtime
/// config flips `wasm_exceptions(true)` so ORT (compiled from
/// C++ via wasi-sdk clang++) lowers correctly, and sets
/// `OptimizationLevel::Balanced` so the composed artifact
/// (CRAFT + TrOCR encoder/decoder weights baked in) compiles
/// in reasonable time.
pub fn make_pre(component_wasm: &PathBuf) -> Result<OcrPipelinePre> {
    let bytes = std::fs::read(component_wasm)
        .with_context(|| format!("reading component {}", component_wasm.display()))?;
    let config = RuntimeConfig::default()
        .with_wasm_exceptions(true)
        .with_optimization(OptimizationLevel::Balanced);
    let runtime = SelectedSyncRuntime::new(config)
        .map_err(|e| anyhow!("SelectedSyncRuntime::new: {e}"))?;
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: bytes::Bytes::from(bytes),
                name: Some("ocr-pipeline-composed".into()),
            },
            CompileOptions::default(),
        )
        .map_err(|e| anyhow!("compile_component: {e}"))?;
    Ok(OcrPipelinePre { runtime, component })
}

// ── Val constructors ──────────────────────────────────────────

/// `record image { data: list<u8>, format: image-format }`.
fn val_image(bytes: &[u8], format: ImageFormat) -> Value {
    let format_discriminant = match format {
        ImageFormat::Jpeg => "jpeg",
        ImageFormat::Png => "png",
        ImageFormat::Webp => "webp",
    };
    Value::Record(vec![
        (
            "data".into(),
            Value::List(bytes.iter().map(|&b| Value::U8(b)).collect()),
        ),
        ("format".into(), Value::Enum(format_discriminant.into())),
    ])
}

// ── Val extractors ────────────────────────────────────────────

struct DetectionDecoded {
    label: String,
    confidence: f32,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

fn parse_detect_return(mut returned: Vec<Value>) -> Result<Vec<DetectionDecoded>> {
    if returned.len() != 1 {
        return Err(anyhow!(
            "{VISION_DETECT}: expected 1 return, got {}",
            returned.len()
        ));
    }
    let inner = match returned.remove(0) {
        Value::Result(Ok(Some(payload))) => *payload,
        Value::Result(Ok(None)) => {
            return Err(anyhow!(
                "{VISION_DETECT}: result<ok=()> returned ok but harness expected a list<detection>"
            ));
        }
        Value::Result(Err(Some(err))) => {
            return Err(anyhow!(
                "{VISION_DETECT}: guest returned vision-error: {err:?}"
            ));
        }
        Value::Result(Err(None)) => {
            return Err(anyhow!("{VISION_DETECT}: guest returned payload-less error"));
        }
        other => {
            return Err(anyhow!(
                "{VISION_DETECT}: expected Value::Result, got {other:?}"
            ))
        }
    };
    let items = match inner {
        Value::List(items) => items,
        other => {
            return Err(anyhow!(
                "{VISION_DETECT}: expected Value::List of detections, got {other:?}"
            ))
        }
    };
    items
        .into_iter()
        .map(parse_detection)
        .collect::<Result<Vec<_>>>()
}

fn parse_detection(v: Value) -> Result<DetectionDecoded> {
    let fields = match v {
        Value::Record(fields) => fields,
        other => {
            return Err(anyhow!(
                "detection: expected Value::Record, got {other:?}"
            ))
        }
    };
    let mut label: Option<String> = None;
    let mut confidence: Option<f32> = None;
    let mut bbox: Option<(f32, f32, f32, f32)> = None;
    for (name, val) in fields {
        match (name.as_str(), val) {
            ("label", Value::String(s)) => label = Some(s),
            ("confidence", Value::F32(f)) => confidence = Some(f),
            ("box", v) => bbox = Some(parse_bounding_box(v)?),
            _ => {}
        }
    }
    let label = label.ok_or_else(|| anyhow!("detection: missing field `label`"))?;
    let confidence = confidence.ok_or_else(|| anyhow!("detection: missing field `confidence`"))?;
    let (x, y, width, height) =
        bbox.ok_or_else(|| anyhow!("detection: missing field `box`"))?;
    Ok(DetectionDecoded {
        label,
        confidence,
        x,
        y,
        width,
        height,
    })
}

fn parse_bounding_box(v: Value) -> Result<(f32, f32, f32, f32)> {
    let fields = match v {
        Value::Record(fields) => fields,
        other => {
            return Err(anyhow!(
                "bounding-box: expected Value::Record, got {other:?}"
            ))
        }
    };
    let mut x = None;
    let mut y = None;
    let mut width = None;
    let mut height = None;
    for (name, val) in fields {
        match (name.as_str(), val) {
            ("x", Value::F32(f)) => x = Some(f),
            ("y", Value::F32(f)) => y = Some(f),
            ("width", Value::F32(f)) => width = Some(f),
            ("height", Value::F32(f)) => height = Some(f),
            _ => {}
        }
    }
    Ok((
        x.ok_or_else(|| anyhow!("bounding-box: missing `x`"))?,
        y.ok_or_else(|| anyhow!("bounding-box: missing `y`"))?,
        width.ok_or_else(|| anyhow!("bounding-box: missing `width`"))?,
        height.ok_or_else(|| anyhow!("bounding-box: missing `height`"))?,
    ))
}
