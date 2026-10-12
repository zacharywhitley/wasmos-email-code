// Path A composed-host embedder for `dist/text-detect-ort.wasm`.
//
// Migrated 2026-10-11 from world-level `wasmtime::component::
// bindgen!` + Engine/Store/Linker triad onto
// `wasmos_runtime_select::SelectedSyncRuntime` as part of the
// cognition ADR-0029 §9 minimum-viable close.  The ONNX + the
// artifact-service satisfiers now install on `HostImports` via
// their abstraction-side `install_on` wires; the cooperative-
// cancel seam (`tegmentum:ai/cancel`) migrated to a
// `#[host_iface(sync)]` `CancelHost` registered under the same
// `HostImports`.
//
// Structural sibling of `crates/decision-composed-host/` (same
// `SelectedSyncRuntime` + `instantiate` + hand-marshalled
// `call_export` pattern) and `crates/trocr-composed-host/`
// (same `tegmentum:ai/vision#detect` seam — this one just
// returns `Vec<Detection>` instead of pulling one).  Used for
// two things:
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

use anyhow::{anyhow, Context, Result};
use wasmos_runtime_api::{
    config::OptimizationLevel, CompileOptions, CompiledComponent, ComponentSource,
    ExecutionContext, RuntimeConfig, Value,
};
use wasmos_runtime_select::SelectedSyncRuntime;

pub use host::CancelProbe;

/// Export name the composed text-detect guest exposes for the
/// `tegmentum:ai/vision.detect` function.  Matches every other
/// vision consumer (`detect-component-wasmos-linked` etc.) —
/// the WIT `package tegmentum:ai;` carries no version so the
/// interface name has no `@` suffix.
const DETECT_EXPORT: &str = "tegmentum:ai/vision#detect";

/// Encoded image format the composed component accepts.  Mirrors
/// `tegmentum:ai/vision.image-format` (`jpeg` / `png` / `webp`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg,
    Png,
    Webp,
}

impl ImageFormat {
    fn discriminant(self) -> &'static str {
        match self {
            ImageFormat::Jpeg => "jpeg",
            ImageFormat::Png => "png",
            ImageFormat::Webp => "webp",
        }
    }
}

/// One detect() request.  The CLI maps --image + --format
/// (auto-detected from extension when absent) onto these.
pub struct DetectRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub image_bytes: Vec<u8>,
    pub image_format: ImageFormat,
    pub cancel: Option<CancelProbe>,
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

/// Cached pre-compiled [`CompiledComponent`] + the runtime that
/// compiled it.  `instantiate` builds a fresh instance per call
/// (matching the pre-migration fresh-Store-per-call discipline
/// — cancel probes are per-request).
pub struct TextDetectComposedPre {
    runtime: SelectedSyncRuntime,
    component: CompiledComponent,
}

/// End-to-end: load `dist/text-detect-ort.wasm`, build a
/// `SelectedSyncRuntime`, invoke `vision.detect(image, None)`,
/// and return the per-region list.
pub fn run_detect(req: &DetectRequest) -> Result<DetectResult> {
    let pre = make_pre(&req.component_wasm)?;
    invoke_detect_pre(&pre, req)
}

/// Inner path — separated so a persistent-instance wrapper can
/// cache the compiled component across calls.
pub fn invoke_detect(req: &DetectRequest) -> Result<DetectResult> {
    invoke_detect_pre(&make_pre(&req.component_wasm)?, req)
}

/// Fast-path variant that consumes a pre-built
/// [`TextDetectComposedPre`].  Builds a fresh instance per call
/// so cancel probes are per-request.
pub fn invoke_detect_pre(pre: &TextDetectComposedPre, req: &DetectRequest) -> Result<DetectResult> {
    let imports = host::build_host_imports(req.model_dir.clone(), req.cancel.clone());
    let wasi = host::build_wasi(req.model_dir.clone());
    let ctx = ExecutionContext::new().with_wasi(wasi).with_host_imports(imports);

    let mut instance = pre
        .runtime
        .instantiate(&pre.component, ctx)
        .map_err(|e| anyhow!("instantiate: {e}"))?;

    // Hand-marshal `Image { data, format }` + `None` for the
    // `option<detection-options>` second arg.  Text-detect
    // uses the CRAFT_DEFAULT postprocess knobs; the standalone
    // path never overrides them.
    let image_val = Value::Record(vec![
        (
            "data".into(),
            Value::List(req.image_bytes.iter().map(|&b| Value::U8(b)).collect()),
        ),
        (
            "format".into(),
            Value::Enum(req.image_format.discriminant().into()),
        ),
    ]);
    let options_val = Value::Option(None);

    let t = Instant::now();
    let returned = instance
        .call_export(DETECT_EXPORT, &[image_val, options_val])
        .map_err(|e| anyhow!("call_export({DETECT_EXPORT}): {e}"))?;
    let elapsed = t.elapsed();

    if returned.len() != 1 {
        return Err(anyhow!(
            "{DETECT_EXPORT}: expected 1 return, got {}",
            returned.len()
        ));
    }
    let regions = parse_detect_return(returned.into_iter().next().unwrap())
        .context("guest.vision.detect")?;

    Ok(DetectResult {
        regions,
        inference_seconds: elapsed.as_secs_f64(),
    })
}

/// Compile the composed component against a wasmtime-LTS backed
/// [`SelectedSyncRuntime`].  Mirrors `decision-composed-host::
/// make_pre` — `with_wasm_exceptions(true)` + balanced opt.
pub fn make_pre(component_wasm: &PathBuf) -> Result<TextDetectComposedPre> {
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
                name: Some("text-detect-composed".into()),
            },
            CompileOptions::default(),
        )
        .map_err(|e| anyhow!("compile_component: {e}"))?;
    Ok(TextDetectComposedPre { runtime, component })
}

/// Lift a `Value::Result(Ok(Some(Value::List(...))))` payload
/// into `Vec<DetectedRegion>`.  The Err arm carries a
/// `vision-error` variant — surfaced as an anyhow error with
/// the variant discriminant + payload for triage.
fn parse_detect_return(v: Value) -> Result<Vec<DetectedRegion>> {
    match v {
        Value::Result(Ok(Some(payload))) => parse_detection_list(*payload),
        Value::Result(Ok(None)) => Err(anyhow!(
            "{DETECT_EXPORT}: Ok arm returned no payload (WIT declares list<detection>)"
        )),
        Value::Result(Err(payload)) => {
            let err = payload
                .map(|v| format!("{v:?}"))
                .unwrap_or_else(|| "<payload-less>".into());
            Err(anyhow!("guest returned vision-error: {err}"))
        }
        other => Err(anyhow!(
            "{DETECT_EXPORT}: expected Value::Result, got {other:?}"
        )),
    }
}

fn parse_detection_list(v: Value) -> Result<Vec<DetectedRegion>> {
    let items = match v {
        Value::List(items) => items,
        other => return Err(anyhow!("expected Value::List, got {other:?}")),
    };
    items
        .into_iter()
        .enumerate()
        .map(|(i, item)| {
            parse_detection(item).with_context(|| format!("detections[{i}]"))
        })
        .collect()
}

fn parse_detection(v: Value) -> Result<DetectedRegion> {
    let fields = match v {
        Value::Record(fields) => fields,
        other => return Err(anyhow!("expected detection record, got {other:?}")),
    };
    let mut label: Option<String> = None;
    let mut confidence: Option<f32> = None;
    let mut bbox: Option<(f32, f32, f32, f32)> = None;
    for (name, val) in fields {
        match (name.as_str(), val) {
            ("label", Value::String(s)) => label = Some(s),
            ("confidence", Value::F32(f)) => confidence = Some(f),
            ("box", Value::Record(bfields)) => bbox = Some(parse_bounding_box(bfields)?),
            _ => {}
        }
    }
    let label = label.ok_or_else(|| anyhow!("missing field `label`"))?;
    let confidence = confidence.ok_or_else(|| anyhow!("missing field `confidence`"))?;
    let (x, y, width, height) = bbox.ok_or_else(|| anyhow!("missing field `box`"))?;
    Ok(DetectedRegion {
        label,
        confidence,
        x,
        y,
        width,
        height,
    })
}

fn parse_bounding_box(fields: Vec<(String, Value)>) -> Result<(f32, f32, f32, f32)> {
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
