// ADR-0029 abstraction-side driver for `segment.composed.wasm`.
//
// Mirrors `detect-component-wasmos-linked`'s shape: compile the
// composed artifact, wire `Runtime` + `ExecutionContext` +
// `HostImports` + `WasiEnvironment`, invoke the WIT-declared
// `tegmentum:ai/segment#segment` export, lift the return.
//
// The composed guest carries SAM-2 / Mask2Former / U-Net-family
// preproc + inference + postproc; this crate speaks only WIT.

pub mod host;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use serde::Serialize;
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, Value};

use crate::host::{
    build_host_imports, build_runtime, build_wasi_environment, Image, ImageFormat, Mask,
    MaskFormat, Prompt, SegmentError, SegmentOptions, SegmentResult,
};

pub struct SegmentRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub image_path: PathBuf,
    pub prompts: Vec<Prompt>,
    pub mask_format: Option<MaskFormat>,
    pub score_threshold: Option<f32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MaskOut {
    pub label: Option<String>,
    pub score: Option<f32>,
    pub width: u32,
    pub height: u32,
    pub encoding: String,
    pub base64: String,
}

pub struct SegmentRunResult {
    pub image_width: u32,
    pub image_height: u32,
    pub masks: Vec<MaskOut>,
    pub inference_seconds: f64,
}

const SEGMENT_EXPORT: &str = "tegmentum:ai/segment#segment";

pub fn run_segment(req: &SegmentRequest) -> Result<SegmentRunResult> {
    let runtime = build_runtime().context("build wasmos runtime")?;
    let host_imports = build_host_imports(req.model_dir.clone());
    let wasi_env = build_wasi_environment(req.model_dir.clone());

    let source = ComponentSource::Path {
        path: req.component_wasm.clone(),
        name: Some(
            req.component_wasm
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "segment.composed".into()),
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

    let prompts = req.prompts.clone();
    let mask_format = req.mask_format;
    let score_threshold = req.score_threshold;

    let (masks_wire, inference_seconds) = block_on(async move {
        let compiled = runtime
            .compile_component(source, Default::default())
            .await
            .map_err(anyhow::Error::from)
            .context("compile composed segment wasm")?;

        let ctx = ExecutionContext::new()
            .with_wasi(wasi_env)
            .with_host_imports(host_imports);
        let mut instance = runtime
            .instantiate(&compiled, ctx)
            .await
            .map_err(anyhow::Error::from)
            .context("instantiate composed segment wasm")?;

        use wasmos_runtime_api::WitBridge;
        let image = Image { data: image_bytes, format };
        let options = SegmentOptions {
            prompts,
            mask_format,
            score_threshold,
        };
        let args = vec![
            image.to_value(),
            Value::Option(Some(Box::new(options.to_value()))),
        ];

        let started = Instant::now();
        let vals = instance
            .call_export(SEGMENT_EXPORT, &args)
            .await
            .map_err(anyhow::Error::from)
            .context(format!("component trapped calling {SEGMENT_EXPORT}"))?;
        let inference_seconds = started.elapsed().as_secs_f64();

        let ret = vals
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("{SEGMENT_EXPORT} returned no values"))?;
        let masks = interpret_segment_return(ret)?;
        Ok::<_, anyhow::Error>((masks, inference_seconds))
    })?;

    let masks_out = masks_wire.into_iter().map(mask_to_out).collect::<Vec<_>>();
    Ok(SegmentRunResult {
        image_width,
        image_height,
        masks: masks_out,
        inference_seconds,
    })
}

fn mask_to_out(m: SegmentResult) -> MaskOut {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let (width, height, encoding, bytes) = match m.mask {
        Mask::Bitmap(b) => (b.width, b.height, "bitmap".into(), b.data),
        Mask::Rle(r) => (r.width, r.height, format!("rle:{}", r.encoding), r.data),
        Mask::Tensor(t) => (t.width, t.height, "tensor-f32-le".into(), t.data),
        Mask::Polygon(rings) => {
            let json = serde_json::to_vec(
                &rings
                    .iter()
                    .map(|ring| ring.iter().map(|p| [p.x, p.y]).collect::<Vec<_>>())
                    .collect::<Vec<_>>(),
            )
            .unwrap_or_default();
            (0, 0, "polygon-json".into(), json)
        }
    };
    MaskOut {
        label: m.label,
        score: m.score,
        width,
        height,
        encoding,
        base64: STANDARD.encode(&bytes),
    }
}

fn interpret_segment_return(ret: Value) -> Result<Vec<SegmentResult>> {
    use wasmos_runtime_api::WitBridge;
    match ret {
        Value::Result(Ok(Some(boxed))) => {
            let list = match *boxed {
                Value::List(items) => items,
                other => anyhow::bail!(
                    "{SEGMENT_EXPORT} Ok payload: expected list, got {other:?}"
                ),
            };
            let mut out: Vec<SegmentResult> = Vec::with_capacity(list.len());
            for item in list {
                let s = SegmentResult::from_value(item)
                    .map_err(|e| anyhow::anyhow!("lifting SegmentResult from Value: {e}"))?;
                out.push(s);
            }
            Ok(out)
        }
        Value::Result(Ok(None)) => anyhow::bail!(
            "{SEGMENT_EXPORT}: Ok arm returned no payload (WIT declares list<segment-result>)"
        ),
        Value::Result(Err(payload)) => {
            let err_val = payload.ok_or_else(|| {
                anyhow::anyhow!(
                    "{SEGMENT_EXPORT}: Err arm returned no payload (WIT declares segment-error)"
                )
            })?;
            let err = SegmentError::from_value(*err_val)
                .map_err(|e| anyhow::anyhow!("lifting SegmentError from Value: {e}"))?;
            anyhow::bail!("{SEGMENT_EXPORT} returned error: {err:?}")
        }
        other => anyhow::bail!(
            "{SEGMENT_EXPORT} returned unexpected shape (expected Value::Result): {other:?}"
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
            "unrecognised extension .{other}; wit/segment.wit's image-format supports jpeg, png, webp"
        ),
    })
}

/// Serialise the run result to JSON on disk.  Mirrors detect-
/// component-wasmos-linked's `write_json_to` shape so `bench-
/// segment.sh` can consume outputs uniformly.
pub fn write_json_to(path: &Path, result: &SegmentRunResult) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let json = serde_json::to_vec_pretty(&serde_json::json!({
        "image_width": result.image_width,
        "image_height": result.image_height,
        "inference_seconds": result.inference_seconds,
        "masks": result.masks,
    }))?;
    std::fs::write(path, json)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// Diagnostic parse of the composed component's `wasmos-provider-
/// manifest` custom section — mirrors detect-runner's smoke test.
pub fn parse_provider_manifest(
    bytes: &[u8],
) -> Result<
    wasmos_provider_manifest::ProviderManifest,
    wasmos_provider_manifest::BootError,
> {
    wasmos_provider_manifest::parse_manifest_from_wasm(bytes)
}

/// Parse `--prompt` CLI values.  Grammar:
///
///   `point:x,y[,positive]`  — positive default true
///   `box:x,y,w,h`
///   `grid:N`
///
/// Returns the parsed prompt or an error message the CLI can
/// surface.
pub fn parse_prompt_spec(s: &str) -> Result<Prompt> {
    use crate::host::{BoxPrompt, PointPrompt};
    let (kind, rest) = s
        .split_once(':')
        .ok_or_else(|| anyhow::anyhow!("prompt {s:?}: expected `kind:args`"))?;
    match kind {
        "point" => {
            let parts: Vec<&str> = rest.split(',').collect();
            if parts.len() < 2 {
                anyhow::bail!("point prompt: expected `x,y[,positive]` (got {rest:?})");
            }
            let x: f32 = parts[0].parse().context("point.x")?;
            let y: f32 = parts[1].parse().context("point.y")?;
            let positive = parts
                .get(2)
                .map(|v| !matches!(v.trim(), "0" | "false" | "-"))
                .unwrap_or(true);
            Ok(Prompt::Point(PointPrompt { x, y, positive }))
        }
        "box" => {
            let parts: Vec<&str> = rest.split(',').collect();
            if parts.len() != 4 {
                anyhow::bail!("box prompt: expected `x,y,w,h` (got {rest:?})");
            }
            let x: f32 = parts[0].parse().context("box.x")?;
            let y: f32 = parts[1].parse().context("box.y")?;
            let w: f32 = parts[2].parse().context("box.width")?;
            let h: f32 = parts[3].parse().context("box.height")?;
            Ok(Prompt::Box(BoxPrompt {
                x,
                y,
                width: w,
                height: h,
            }))
        }
        "grid" => {
            let n: u32 = rest.parse().context("grid.N")?;
            Ok(Prompt::Grid(n))
        }
        other => anyhow::bail!(
            "prompt kind {other:?}: expected one of `point`, `box`, `grid`"
        ),
    }
}

extern crate image;
