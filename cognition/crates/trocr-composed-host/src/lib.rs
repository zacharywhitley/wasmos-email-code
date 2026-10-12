//! ADR-0029 abstraction-side embedder for `dist/trocr-ort.wasm`.
//!
//! Migrated 2026-10-11 off world-level `wasmtime::component::
//! bindgen!` + Engine/Store/Linker triad onto
//! `wasmos_runtime_select::SelectedSyncRuntime` +
//! `ExecutionContext` + `HostImports` + `Value`-based
//! `instance.call_export(...)`.  Structurally parallel to
//! `decision-composed-host` (Session 10) and
//! `detect-component-wasmos-linked`.
//!
//! Public API preserved: [`RecognizeRequest`] / [`RecognizeResult`]
//! shapes unchanged; [`run_recognize_text`] still returns the
//! recognized text + wall-clock seconds; [`invoke_recognize_text`]
//! and [`invoke_recognize_text_pre`] still exist, with the retired
//! `(engine, component)` / `(engine, pre, req)` wasmtime-typed
//! signatures replaced by the abstraction-side [`TrocrPre`] cache.

pub mod host;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use wasmos_runtime_api::{
    config::OptimizationLevel, CompileOptions, CompiledComponent, ComponentSource,
    ExecutionContext, RuntimeConfig, Value, WitBridge,
};
use wasmos_runtime_select::SelectedSyncRuntime;

use crate::host::{
    build_host_imports, build_wasi, default_probe, CancelProbe, WitDetection, WitDetectionOptions,
    WitImage, WitImageFormat, WitVisionError,
};

/// Canonical export name the composed TrOCR wasm exposes for the
/// `tegmentum:ai/vision.detect` function.
const DETECT_EXPORT: &str = "tegmentum:ai/vision#detect";

/// Encoded image format the composed component accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg,
    Png,
    Webp,
}

impl From<ImageFormat> for WitImageFormat {
    fn from(f: ImageFormat) -> Self {
        match f {
            ImageFormat::Jpeg => WitImageFormat::Jpeg,
            ImageFormat::Png => WitImageFormat::Png,
            ImageFormat::Webp => WitImageFormat::Webp,
        }
    }
}

/// One recognize() request.
pub struct RecognizeRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub image_bytes: Vec<u8>,
    pub image_format: ImageFormat,
    pub cancel: Option<CancelProbe>,
}

/// Result — one recognized text plus wall-clock inference time.
pub struct RecognizeResult {
    pub text: String,
    pub inference_seconds: f64,
}

/// Cached pre-compiled component + the runtime that compiled it.
pub struct TrocrPre {
    runtime: SelectedSyncRuntime,
    component: CompiledComponent,
}

/// End-to-end: compile `dist/trocr-ort.wasm`, wire the abstraction
/// host imports + wasi, invoke `vision.detect(image, options)`,
/// and return the recognized text + timing.
pub fn run_recognize_text(req: &RecognizeRequest) -> Result<RecognizeResult> {
    let pre = make_pre(&req.component_wasm)?;
    invoke_recognize_text_pre(&pre, req)
}

/// Alias — compile + invoke in one shot.
pub fn invoke_recognize_text(req: &RecognizeRequest) -> Result<RecognizeResult> {
    run_recognize_text(req)
}

/// Fast-path variant that consumes a pre-built [`TrocrPre`].
pub fn invoke_recognize_text_pre(pre: &TrocrPre, req: &RecognizeRequest) -> Result<RecognizeResult> {
    let cancel = req.cancel.clone().unwrap_or_else(default_probe);
    let imports = build_host_imports(req.model_dir.clone(), cancel);
    let wasi = build_wasi(req.model_dir.clone());
    let ctx = ExecutionContext::new()
        .with_wasi(wasi)
        .with_host_imports(imports);
    let mut instance = pre
        .runtime
        .instantiate(&pre.component, ctx)
        .map_err(|e| anyhow!("instantiate composed trocr: {e}"))?;

    let image = WitImage {
        data: req.image_bytes.clone(),
        format: req.image_format.into(),
    };
    let options = WitDetectionOptions {
        confidence_threshold: None,
        iou_threshold: None,
        max_detections: None,
    };

    let args = vec![
        image.to_value(),
        Value::Option(Some(Box::new(options.to_value()))),
    ];

    let t = Instant::now();
    let returned = instance
        .call_export(DETECT_EXPORT, &args)
        .map_err(|e| anyhow!("call_export({DETECT_EXPORT}): {e}"))?;
    let inference_seconds = t.elapsed().as_secs_f64();

    if returned.len() != 1 {
        return Err(anyhow!(
            "{DETECT_EXPORT}: expected 1 return, got {}",
            returned.len()
        ));
    }
    let detections = interpret_detect_return(returned.into_iter().next().unwrap())?;
    let text = detections
        .into_iter()
        .next()
        .ok_or_else(|| {
            anyhow!("guest returned zero detections; expected one whole-image detection")
        })?
        .label;

    Ok(RecognizeResult {
        text,
        inference_seconds,
    })
}

/// Compile a composed trocr wasm into a reusable [`TrocrPre`].
pub fn make_pre(component_wasm: &Path) -> Result<TrocrPre> {
    let wasm_bytes = std::fs::read(component_wasm)
        .with_context(|| format!("reading {}", component_wasm.display()))?;
    let config = RuntimeConfig::default()
        .with_wasm_exceptions(true)
        .with_optimization(OptimizationLevel::Balanced);
    let runtime = SelectedSyncRuntime::new(config)
        .map_err(|e| anyhow!("SelectedSyncRuntime::new: {e}"))?;
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: bytes::Bytes::from(wasm_bytes),
                name: Some("trocr-composed".into()),
            },
            CompileOptions::default(),
        )
        .map_err(|e| anyhow!("compile_component: {e}"))?;
    Ok(TrocrPre { runtime, component })
}

/// Interpret a `Value::Result(...)` return holding
/// `Ok(list<detection>)` or `Err(vision-error)`.
fn interpret_detect_return(ret: Value) -> Result<Vec<WitDetection>> {
    match ret {
        Value::Result(Ok(Some(boxed))) => {
            let list = match *boxed {
                Value::List(items) => items,
                other => {
                    return Err(anyhow!(
                        "{DETECT_EXPORT} Ok payload: expected list, got {other:?}"
                    ))
                }
            };
            let mut out: Vec<WitDetection> = Vec::with_capacity(list.len());
            for item in list {
                let d = WitDetection::from_value(item)
                    .map_err(|e| anyhow!("lifting WitDetection from Value: {e}"))?;
                out.push(d);
            }
            Ok(out)
        }
        Value::Result(Ok(None)) => Err(anyhow!(
            "{DETECT_EXPORT}: Ok arm returned no payload (WIT declares list<detection>)"
        )),
        Value::Result(Err(payload)) => {
            let err_val = payload.ok_or_else(|| {
                anyhow!(
                    "{DETECT_EXPORT}: Err arm returned no payload (WIT declares vision-error)"
                )
            })?;
            let err = WitVisionError::from_value(*err_val)
                .map_err(|e| anyhow!("lifting WitVisionError from Value: {e}"))?;
            Err(anyhow!("guest returned vision-error: {err:?}"))
        }
        other => Err(anyhow!(
            "{DETECT_EXPORT}: expected Value::Result, got {other:?}"
        )),
    }
}
