// ADR-0029 abstraction-side driver for `flow.composed.wasm`.
//
// Two-frame variant.  Reads both image paths, hands the composed
// guest `frame-a` + `frame-b` + `options`, lifts the returned
// `flow-field` (row-major (dx, dy) f32 LE, width*height*8 bytes).

pub mod host;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use serde::Serialize;
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, Value};

use crate::host::{
    build_host_imports, build_runtime, build_wasi_environment, EstimateOptions, FlowError,
    FlowField, Image, ImageFormat,
};

pub struct FlowRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub frame_a_path: PathBuf,
    pub frame_b_path: PathBuf,
    pub iterations: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlowOut {
    pub width: u32,
    pub height: u32,
    /// Row-major (dx, dy) f32 LE interleaved.  `data.length =
    /// width * height * 8`.
    pub data_base64: String,
}

pub struct FlowRunResult {
    pub image_width: u32,
    pub image_height: u32,
    pub flow: FlowOut,
    pub inference_seconds: f64,
}

const FLOW_EXPORT: &str = "tegmentum:ai/flow#estimate";

pub fn run_flow(req: &FlowRequest) -> Result<FlowRunResult> {
    let runtime = build_runtime().context("build wasmos runtime")?;
    let host_imports = build_host_imports(req.model_dir.clone());
    let wasi_env = build_wasi_environment(req.model_dir.clone());

    let source = ComponentSource::Path {
        path: req.component_wasm.clone(),
        name: Some(
            req.component_wasm
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "flow.composed".into()),
        ),
    };

    let frame_a_bytes = std::fs::read(&req.frame_a_path)
        .with_context(|| format!("reading frame-a {}", req.frame_a_path.display()))?;
    let frame_a_fmt = format_from_path(&req.frame_a_path)?;
    let frame_b_bytes = std::fs::read(&req.frame_b_path)
        .with_context(|| format!("reading frame-b {}", req.frame_b_path.display()))?;
    let frame_b_fmt = format_from_path(&req.frame_b_path)?;

    let (image_width, image_height) =
        ::image::ImageReader::new(std::io::Cursor::new(&frame_a_bytes))
            .with_guessed_format()
            .with_context(|| format!("guessing format for {}", req.frame_a_path.display()))?
            .into_dimensions()
            .with_context(|| format!("reading dims from {}", req.frame_a_path.display()))?;

    let iterations = req.iterations;

    let (flow, inference_seconds) = block_on(async move {
        let compiled = runtime
            .compile_component(source, Default::default())
            .await
            .map_err(anyhow::Error::from)
            .context("compile composed flow wasm")?;

        let ctx = ExecutionContext::new()
            .with_wasi(wasi_env)
            .with_host_imports(host_imports);
        let mut instance = runtime
            .instantiate(&compiled, ctx)
            .await
            .map_err(anyhow::Error::from)
            .context("instantiate composed flow wasm")?;

        use wasmos_runtime_api::WitBridge;
        let frame_a = Image { data: frame_a_bytes, format: frame_a_fmt };
        let frame_b = Image { data: frame_b_bytes, format: frame_b_fmt };
        let options = EstimateOptions { iterations };
        let args = vec![
            frame_a.to_value(),
            frame_b.to_value(),
            Value::Option(Some(Box::new(options.to_value()))),
        ];

        let started = Instant::now();
        let vals = instance
            .call_export(FLOW_EXPORT, &args)
            .await
            .map_err(anyhow::Error::from)
            .context(format!("component trapped calling {FLOW_EXPORT}"))?;
        let inference_seconds = started.elapsed().as_secs_f64();

        let ret = vals
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("{FLOW_EXPORT} returned no values"))?;
        let field = interpret_flow_return(ret)?;
        Ok::<_, anyhow::Error>((field, inference_seconds))
    })?;

    let out = flow_to_out(flow);
    Ok(FlowRunResult {
        image_width,
        image_height,
        flow: out,
        inference_seconds,
    })
}

fn flow_to_out(f: FlowField) -> FlowOut {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    FlowOut {
        width: f.width,
        height: f.height,
        data_base64: STANDARD.encode(&f.data),
    }
}

fn interpret_flow_return(ret: Value) -> Result<FlowField> {
    use wasmos_runtime_api::WitBridge;
    match ret {
        Value::Result(Ok(Some(boxed))) => {
            let field = FlowField::from_value(*boxed)
                .map_err(|e| anyhow::anyhow!("lifting FlowField from Value: {e}"))?;
            Ok(field)
        }
        Value::Result(Ok(None)) => anyhow::bail!(
            "{FLOW_EXPORT}: Ok arm returned no payload (WIT declares flow-field)"
        ),
        Value::Result(Err(payload)) => {
            let err_val = payload.ok_or_else(|| {
                anyhow::anyhow!(
                    "{FLOW_EXPORT}: Err arm returned no payload (WIT declares flow-error)"
                )
            })?;
            let err = FlowError::from_value(*err_val)
                .map_err(|e| anyhow::anyhow!("lifting FlowError from Value: {e}"))?;
            anyhow::bail!("{FLOW_EXPORT} returned error: {err:?}")
        }
        other => anyhow::bail!(
            "{FLOW_EXPORT} returned unexpected shape (expected Value::Result): {other:?}"
        ),
    }
}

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
            "unrecognised extension .{other}; wit/estimate.wit's image-format supports jpeg, png, webp"
        ),
    })
}

/// Serialise the run result to JSON on disk.  Consumed by
/// `bench-flow.sh`'s scorer via `scripts/lib/flow_epe.py`.
pub fn write_json_to(path: &Path, result: &FlowRunResult) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let json = serde_json::to_vec_pretty(&serde_json::json!({
        "image_width": result.image_width,
        "image_height": result.image_height,
        "inference_seconds": result.inference_seconds,
        "flow": result.flow,
    }))?;
    std::fs::write(path, json)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

pub fn parse_provider_manifest(
    bytes: &[u8],
) -> Result<
    wasmos_provider_manifest::ProviderManifest,
    wasmos_provider_manifest::BootError,
> {
    wasmos_provider_manifest::parse_manifest_from_wasm(bytes)
}

extern crate image;
