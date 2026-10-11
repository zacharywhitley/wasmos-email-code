// ADR-0029 abstraction-side embedder for `detect.composed.wasm`.
//
// Post-port: this crate drives the composed artifact through the
// wasmos-runtime-api abstraction (Runtime + ExecutionContext +
// HostImports + WasiEnvironment) instead of raw wasmtime + umbrella
// wasmos-runtime. See `src/host/mod.rs` for the design rationale
// and what retired from the pre-port shape.
//
// The sibling `detect-component-wasmos-host` (raw-wasmtime
// regression control) was retired in the Q3 dep-discipline revisit;
// this crate is the single Detect embedder now.

pub mod host;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use serde::Serialize;
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, Value};

use crate::host::{
    build_host_imports, build_runtime, build_wasi_environment, Detection, DetectionOptions, Image,
    ImageFormat, VisionError,
};

/// One detect() request. Shape inherited from the retired
/// detect-wasmos-host's `DetectRequest` so downstream tooling that
/// grew against the pre-Q3-revisit surface still fits.
pub struct DetectRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub image_path: PathBuf,
    pub confidence: Option<f32>,
    pub iou: Option<f32>,
    pub max_detections: Option<u32>,
}

/// Result — one detection, ready to serialise as JSON output for the
/// CLI and easy to consume from the e2e test. Mirrors the sibling
/// host's `DetectionOut` so both paths' outputs are directly
/// comparable.
#[derive(Debug, Clone, Serialize)]
pub struct DetectionOut {
    pub label: String,
    pub confidence: f32,
    /// Normalised top-left xywh in [0.0, 1.0].
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Same box in original-image pixel coordinates. Convenience for
    /// rendering — not part of the WIT return shape.
    pub pixel_x: f32,
    pub pixel_y: f32,
    pub pixel_width: f32,
    pub pixel_height: f32,
}

pub struct DetectResult {
    pub image_width: u32,
    pub image_height: u32,
    pub detections: Vec<DetectionOut>,
    pub inference_seconds: f64,
}

/// Canonical export name the composed detect wasm exposes for the
/// `tegmentum:ai/vision.detect` function. The `#`-delimited method-
/// name form matches every other consumer's `Instance::call_export`
/// site (girder, ducklink).
const DETECT_EXPORT: &str = "tegmentum:ai/vision#detect";

/// End-to-end: compile `detect.composed.wasm`, wire the abstraction
/// (`Runtime` + `ExecutionContext` + `HostImports`), invoke
/// `detect(image, options)`. Times only the `Instance::call_export`
/// invocation so the returned duration is comparable to the numbers
/// the retired `detect-wasmos-host` crate used to publish.
pub fn run_detect(req: &DetectRequest) -> Result<DetectResult> {
    let runtime = build_runtime().context("build wasmos runtime")?;
    let host_imports = build_host_imports(req.model_dir.clone());
    let wasi_env = build_wasi_environment(req.model_dir.clone());

    // Compile the composed artifact. The wasmos-runtime-api
    // `ComponentSource::Path` variant leaves the actual file read to
    // the adapter, which reads + validates as a single step.
    let source = ComponentSource::Path {
        path: req.component_wasm.clone(),
        name: Some(
            req.component_wasm
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "detect.composed".into()),
        ),
    };

    // Read the image bytes off disk + infer format from extension.
    // Do this before the async block so any I/O error surfaces with
    // context here rather than under a runtime hop.
    let image_bytes = std::fs::read(&req.image_path)
        .with_context(|| format!("reading image {}", req.image_path.display()))?;
    let format = format_from_path(&req.image_path)?;

    // Look up source image dims from the header. Needed to convert
    // normalised boxes back to pixel coordinates for the CLI's
    // convenience view — width/height aren't on the WIT return shape
    // (see wit/vision.wit's `bounding-box` doc-comment). Header parse
    // only; ~free vs the full JPEG/PNG/WebP decode the wasm-side
    // codec runs.
    let (image_width, image_height) = ::image::ImageReader::new(std::io::Cursor::new(&image_bytes))
        .with_guessed_format()
        .with_context(|| {
            format!("guessing image format for {}", req.image_path.display())
        })?
        .into_dimensions()
        .with_context(|| format!("reading dims from {}", req.image_path.display()))?;
    let iw = image_width as f32;
    let ih = image_height as f32;

    let (result, inference_seconds) = block_on(async move {
        let compiled = runtime
            .compile_component(source, Default::default())
            .await
            .map_err(anyhow::Error::from)
            .context("compile composed detect wasm")?;

        let ctx = ExecutionContext::new()
            .with_wasi(wasi_env)
            .with_host_imports(host_imports);
        let mut instance = runtime
            .instantiate(&compiled, ctx)
            .await
            .map_err(anyhow::Error::from)
            .context("instantiate composed detect wasm")?;

        // Hand-marshal `Image { data, format }` + `Option<DetectionOptions>`
        // into the two `Value` args the export takes. Uses the mirror
        // types' `WitBridge::to_value` derives so the wire shape stays
        // in sync with the WIT if a field ever changes.
        use wasmos_runtime_api::WitBridge;
        let image = Image {
            data: image_bytes,
            format,
        };
        let options = DetectionOptions {
            confidence_threshold: req.confidence,
            iou_threshold: req.iou,
            max_detections: req.max_detections,
        };
        let args = vec![
            image.to_value(),
            Value::Option(Some(Box::new(options.to_value()))),
        ];

        let started = Instant::now();
        let vals = instance
            .call_export(DETECT_EXPORT, &args)
            .await
            .map_err(anyhow::Error::from)
            .context(format!(
                "component trapped calling {DETECT_EXPORT}"
            ))?;
        let inference_seconds = started.elapsed().as_secs_f64();

        // detect returns exactly one value: `result<list<detection>,
        // vision-error>`. Lift back out of Value.
        let ret = vals
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("{DETECT_EXPORT} returned no values"))?;
        let detections = interpret_detect_return(ret)?;

        Ok::<_, anyhow::Error>((detections, inference_seconds))
    })?;

    let detections_out: Vec<DetectionOut> = result
        .into_iter()
        .map(|d| DetectionOut {
            label: d.label,
            confidence: d.confidence,
            x: d.r#box.x,
            y: d.r#box.y,
            width: d.r#box.width,
            height: d.r#box.height,
            pixel_x: d.r#box.x * iw,
            pixel_y: d.r#box.y * ih,
            pixel_width: d.r#box.width * iw,
            pixel_height: d.r#box.height * ih,
        })
        .collect();

    Ok(DetectResult {
        image_width,
        image_height,
        detections: detections_out,
        inference_seconds,
    })
}

/// Interpret a `Value::Result(...)` return holding
/// `Ok(list<detection>)` or `Err(vision-error)`. Uses the mirror
/// types' `WitBridge::from_value` to keep the shape in sync with the
/// WIT.
fn interpret_detect_return(ret: Value) -> Result<Vec<Detection>> {
    use wasmos_runtime_api::WitBridge;
    match ret {
        Value::Result(Ok(Some(boxed))) => {
            // Ok payload is `list<detection>` → Value::List(...).
            let list = match *boxed {
                Value::List(items) => items,
                other => anyhow::bail!(
                    "{DETECT_EXPORT} Ok payload: expected list, got {other:?}"
                ),
            };
            let mut out: Vec<Detection> = Vec::with_capacity(list.len());
            for item in list {
                let d = Detection::from_value(item).map_err(|e| {
                    anyhow::anyhow!("lifting Detection from Value: {e}")
                })?;
                out.push(d);
            }
            Ok(out)
        }
        Value::Result(Ok(None)) => {
            // WIT `result<list<detection>, vision-error>` — the Ok
            // arm carries a payload, so None here would be a wire-
            // shape violation on the guest side.
            anyhow::bail!(
                "{DETECT_EXPORT}: Ok arm returned no payload (WIT declares list<detection>)"
            )
        }
        Value::Result(Err(payload)) => {
            let err_val = payload.ok_or_else(|| {
                anyhow::anyhow!(
                    "{DETECT_EXPORT}: Err arm returned no payload (WIT declares vision-error)"
                )
            })?;
            let err = VisionError::from_value(*err_val).map_err(|e| {
                anyhow::anyhow!("lifting VisionError from Value: {e}")
            })?;
            anyhow::bail!("{DETECT_EXPORT} returned error: {err:?}")
        }
        other => anyhow::bail!(
            "{DETECT_EXPORT} returned unexpected shape (expected Value::Result): {other:?}"
        ),
    }
}

/// Drive an async future to completion. If a tokio runtime is
/// already installed on the current thread (the CLI's
/// `#[tokio::main]` or the test's `#[tokio::test]`) we use it; if
/// not (e.g. a plain `#[test]`), we spin up a current-thread runtime
/// for this call. Kept verbatim from the pre-port shape.
fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => tokio::task::block_in_place(|| handle.block_on(fut)),
        Err(_) => {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("build tokio current-thread runtime");
            rt.block_on(fut)
        }
    }
}

pub fn write_json_to(path: &Path, result: &DetectResult) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let json = serde_json::to_vec_pretty(&serde_json::json!({
        "image_width": result.image_width,
        "image_height": result.image_height,
        "inference_seconds": result.inference_seconds,
        "detections": result.detections,
    }))?;
    std::fs::write(path, json).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// Map file extension to the vision.wit `image-format` enum. Case
/// insensitive. Errors on anything not in {jpg, jpeg, png, webp}.
fn format_from_path(path: &Path) -> Result<ImageFormat> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .ok_or_else(|| anyhow::anyhow!("image path has no extension: {}", path.display()))?;
    Ok(match ext.as_str() {
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "png" => ImageFormat::Png,
        "webp" => ImageFormat::Webp,
        other => anyhow::bail!(
            "unrecognised extension .{other}; wit/vision.wit's image-format supports jpeg, png, webp"
        ),
    })
}

/// Proof-of-manifest-parse smoke test invoked by the CLI / tests to
/// demonstrate that the resolver-side manifest parser can see our
/// components' `wasmos-provider-manifest` custom sections (per
/// docs/wasmos-integration-plan.md §4, item 3).
///
/// Post-ADR-0029 port: parsing lives in the `wasmos-provider-manifest`
/// leaf crate (extracted from the umbrella `wasmos-runtime::boot` in
/// Step 1 of this arc) so this call no longer requires depending on
/// the umbrella. Diagnostic-only; the composed component is a full
/// plug so it doesn't actually go through `resolve_from_wasms` at
/// runtime.
pub fn parse_provider_manifest(
    bytes: &[u8],
) -> Result<
    wasmos_provider_manifest::ProviderManifest,
    wasmos_provider_manifest::BootError,
> {
    wasmos_provider_manifest::parse_manifest_from_wasm(bytes)
}

// Small `image` re-export so the CLI + tests can read source dims
// without a separate dependency at each call site. Uses the same
// crate version detect-component's M10.6 bundled decoder links
// against.
extern crate image;
