// ADR-0029 abstraction-side driver for `depth.composed.wasm`.
//
// Mirrors detect-runner's shape: compile the composed artifact,
// wire `Runtime` + `ExecutionContext`, invoke
// `tegmentum:ai/depth#estimate`, lift the return.
//
// Composed guest carries Depth-Anything / DPT / MiDaS preproc +
// inference + postproc; this crate speaks only WIT.

pub mod host;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use serde::Serialize;
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, Value};

use crate::host::{
    build_host_imports, build_runtime, build_wasi_environment, DepthError, DepthField, DepthScale,
    EstimateOptions, Image, ImageFormat,
};

pub struct DepthRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub image_path: PathBuf,
    pub scale: Option<DepthScale>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DepthOut {
    pub width: u32,
    pub height: u32,
    pub scale: String,
    pub data_base64: String,
}

pub struct DepthRunResult {
    pub image_width: u32,
    pub image_height: u32,
    pub depth: DepthOut,
    pub inference_seconds: f64,
}

const DEPTH_EXPORT: &str = "tegmentum:ai/depth#estimate";

pub fn run_depth(req: &DepthRequest) -> Result<DepthRunResult> {
    let runtime = build_runtime().context("build wasmos runtime")?;
    let host_imports = build_host_imports(req.model_dir.clone());
    let wasi_env = build_wasi_environment(req.model_dir.clone());

    let source = ComponentSource::Path {
        path: req.component_wasm.clone(),
        name: Some(
            req.component_wasm
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "depth.composed".into()),
        ),
    };

    let image_bytes = std::fs::read(&req.image_path)
        .with_context(|| format!("reading image {}", req.image_path.display()))?;
    let format = format_from_path(&req.image_path)?;

    let (image_width, image_height) = ::image::ImageReader::new(std::io::Cursor::new(&image_bytes))
        .with_guessed_format()
        .with_context(|| format!("guessing image format for {}", req.image_path.display()))?
        .into_dimensions()
        .with_context(|| format!("reading dims from {}", req.image_path.display()))?;

    let scale = req.scale;

    let (depth, inference_seconds) = block_on(async move {
        let compiled = runtime
            .compile_component(source, Default::default())
            .await
            .map_err(anyhow::Error::from)
            .context("compile composed depth wasm")?;

        let ctx = ExecutionContext::new()
            .with_wasi(wasi_env)
            .with_host_imports(host_imports);
        let mut instance = runtime
            .instantiate(&compiled, ctx)
            .await
            .map_err(anyhow::Error::from)
            .context("instantiate composed depth wasm")?;

        use wasmos_runtime_api::WitBridge;
        let image = Image { data: image_bytes, format };
        let options = EstimateOptions { scale };
        let args = vec![
            image.to_value(),
            Value::Option(Some(Box::new(options.to_value()))),
        ];

        let started = Instant::now();
        let vals = instance
            .call_export(DEPTH_EXPORT, &args)
            .await
            .map_err(anyhow::Error::from)
            .context(format!("component trapped calling {DEPTH_EXPORT}"))?;
        let inference_seconds = started.elapsed().as_secs_f64();

        let ret = vals
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("{DEPTH_EXPORT} returned no values"))?;
        let depth = interpret_depth_return(ret)?;
        Ok::<_, anyhow::Error>((depth, inference_seconds))
    })?;

    let out = depth_to_out(depth);
    Ok(DepthRunResult {
        image_width,
        image_height,
        depth: out,
        inference_seconds,
    })
}

fn depth_to_out(d: DepthField) -> DepthOut {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    DepthOut {
        width: d.width,
        height: d.height,
        scale: match d.scale {
            DepthScale::Meters => "meters".into(),
            DepthScale::Normalized => "normalized".into(),
            DepthScale::Raw => "raw".into(),
        },
        data_base64: STANDARD.encode(&d.data),
    }
}

fn interpret_depth_return(ret: Value) -> Result<DepthField> {
    use wasmos_runtime_api::WitBridge;
    match ret {
        Value::Result(Ok(Some(boxed))) => {
            let field = DepthField::from_value(*boxed)
                .map_err(|e| anyhow::anyhow!("lifting DepthField from Value: {e}"))?;
            Ok(field)
        }
        Value::Result(Ok(None)) => anyhow::bail!(
            "{DEPTH_EXPORT}: Ok arm returned no payload (WIT declares depth-field)"
        ),
        Value::Result(Err(payload)) => {
            let err_val = payload.ok_or_else(|| {
                anyhow::anyhow!(
                    "{DEPTH_EXPORT}: Err arm returned no payload (WIT declares depth-error)"
                )
            })?;
            let err = DepthError::from_value(*err_val)
                .map_err(|e| anyhow::anyhow!("lifting DepthError from Value: {e}"))?;
            anyhow::bail!("{DEPTH_EXPORT} returned error: {err:?}")
        }
        other => anyhow::bail!(
            "{DEPTH_EXPORT} returned unexpected shape (expected Value::Result): {other:?}"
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

/// Serialise the run result to JSON on disk.  Mirrors detect-runner's
/// `write_json_to` shape so `bench-depth.sh`'s scorer can consume
/// outputs uniformly.
pub fn write_json_to(path: &Path, result: &DepthRunResult) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let json = serde_json::to_vec_pretty(&serde_json::json!({
        "image_width": result.image_width,
        "image_height": result.image_height,
        "inference_seconds": result.inference_seconds,
        "depth": result.depth,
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

/// Parse a `--scale` CLI value into the WIT enum.
pub fn parse_depth_scale(s: &str) -> Result<DepthScale> {
    Ok(match s {
        "meters" => DepthScale::Meters,
        "normalized" | "normalised" => DepthScale::Normalized,
        "raw" => DepthScale::Raw,
        other => anyhow::bail!(
            "unrecognised depth-scale {other:?}; expected meters | normalized | raw"
        ),
    })
}

extern crate image;
