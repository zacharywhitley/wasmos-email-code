//! ocr-pipeline-composed-host — CLI runner for the composed OCR
//! pipeline artifact.  Argument shape mirrors trocr-composed-host
//! verbatim; output shape differs — this CLI prints one line per
//! detected region (`<x> <y> <w> <h>  <confidence>  "<text>"`).

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, ValueEnum};

use ocr_pipeline_composed_host::{run_recognize, ImageFormat, RecognizeRequest};

#[derive(Parser, Debug)]
#[command(
    name = "ocr-pipeline-composed-host",
    about = "Wasmos-runtime-driven embedder for the composed OCR pipeline (Path A)"
)]
struct Args {
    /// Path to the composed OCR pipeline wasm.  Default is
    /// `dist/ocr-pipeline-ort.wasm` — the artifact
    /// `scripts/compose-*.sh` produces from
    /// ocr-pipeline-component + text-detect-component +
    /// (trocr | tesseract) + inference-provider-ort.
    #[arg(long, default_value = "dist/ocr-pipeline-ort.wasm")]
    component: PathBuf,

    /// Parent directory holding the sub-plug model bundles:
    /// `craft/` for the text-detect stage and
    /// `trocr-encoder/`+`trocr-decoder/` for the trocr recognize
    /// stage (or `eng.traineddata` for tesseract).  Preopened at
    /// `/models` inside the wasi ctx.
    #[arg(long)]
    model_dir: PathBuf,

    /// Path to an image file.  The composed guest decodes it
    /// internally.
    #[arg(long)]
    image: PathBuf,

    /// Image format override.  Auto-detected from extension when
    /// absent (`.jpg`/`.jpeg` → jpeg, `.png` → png, `.webp` → webp).
    #[arg(long, value_enum)]
    format: Option<CliImageFormat>,

    /// ORT execution provider stack.  Comma-separated
    /// fallback list; the host's ORT builder registers each in
    /// order and any unsupported op falls through to the next.
    ///
    /// Values (host build-dependent):
    ///
    ///   * `cpu`     — always available.  Default.
    ///   * `coreml`  — macOS Neural Engine + Metal GPU
    ///                 (requires the ort crate's `coreml`
    ///                 feature).  On TrOCR-small the CoreML
    ///                 setup overhead currently exceeds the
    ///                 per-region compute win (~14.2s vs 13.3s
    ///                 CPU on the 4-word test page — measured
    ///                 2026-09-25).  Larger models
    ///                 (TrOCR-base, Donut) are the target
    ///                 workload.
    ///   * `xnnpack` — ARM/x86 CPU SIMD (moderate speedup on
    ///                 dense encoders).
    ///   * `webgpu`  — WebGPU EP via the ort crate's `webgpu`
    ///                 feature.  Enabled by building this runner
    ///                 with `--features webgpu`, which cascades
    ///                 to `wasmos-host-primitives-w48`.  Works on
    ///                 Linux/Windows/wasm32 (prebuilt ORT ships
    ///                 the EP); macOS prebuilt ORT lacks WebGPU
    ///                 and the register call maps to
    ///                 `runtime-error::unsupported`.
    ///
    /// Implementation today sets the `ORT_EP` env var before
    /// invoking the wasmos runner; the host primitive at
    /// `wasmos-host-primitives-w48::onnx::load` reads it.  A
    /// follow-on arc moves this from env-var to per-session
    /// `load-with-options` (see
    /// `docs/spec/host-onnx-runtime-execution-providers.md`).
    #[arg(long, default_value = "cpu")]
    execution_provider: String,
}

#[derive(ValueEnum, Debug, Clone, Copy)]
#[clap(rename_all = "lowercase")]
enum CliImageFormat {
    Jpeg,
    Png,
    Webp,
}

impl From<CliImageFormat> for ImageFormat {
    fn from(f: CliImageFormat) -> Self {
        match f {
            CliImageFormat::Jpeg => ImageFormat::Jpeg,
            CliImageFormat::Png => ImageFormat::Png,
            CliImageFormat::Webp => ImageFormat::Webp,
        }
    }
}

fn main() -> Result<()> {
    let args = Args::parse();

    // Route the caller's EP selection into two env vars — the
    // host primitive's ORT_EP (read on `session::load`) and the
    // guest's INFERENCE_PROVIDER_ORT_EP (read in
    // `inference-provider-ort`'s `Guest::load`, then translated
    // into a `session-options.execution-providers` list on the
    // WIT-typed `session::load-with-options` path).  The two paths
    // are equivalent in effect but the guest path carries the
    // typed error (`runtime-error::unsupported` vs
    // `runtime-error::invalid-model`); the host-side ORT_EP is the
    // fallback for guest components that haven't picked up Slice C
    // yet.  `cpu` means "leave both env-vars unset" so operators
    // can pre-set at shell level without this runner clobbering.
    if args.execution_provider != "cpu" {
        // SAFETY: single-threaded startup, no concurrent env
        // access at this point.  Guest inherits via
        // `WasiCtxBuilder::inherit_env` in the host module.
        std::env::set_var("ORT_EP", &args.execution_provider);
        std::env::set_var("INFERENCE_PROVIDER_ORT_EP", &args.execution_provider);
    }

    let image_bytes = std::fs::read(&args.image)
        .with_context(|| format!("reading {}", args.image.display()))?;
    let image_format = args
        .format
        .map(ImageFormat::from)
        .or_else(|| detect_format_by_extension(&args.image))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "couldn't detect image format from {}; pass --format explicitly",
                args.image.display()
            )
        })?;

    let req = RecognizeRequest {
        component_wasm: args.component.clone(),
        model_dir: args.model_dir.clone(),
        image_bytes,
        image_format,
        cancel: None,
    };

    eprintln!("mode:        composed (wasmos-linked)");
    eprintln!("component:   {}", args.component.display());
    eprintln!("model-dir:   {}", args.model_dir.display());
    eprintln!(
        "image:       {} ({} bytes, {:?})",
        args.image.display(),
        req.image_bytes.len(),
        req.image_format,
    );

    let result = run_recognize(&req).context("run_recognize")?;

    eprintln!(
        "inference:   {:.3}s ({} regions)",
        result.inference_seconds,
        result.regions.len(),
    );

    // One line per region.  Format:
    //   x y w h  confidence  "text"
    for r in &result.regions {
        println!(
            "{:5.1} {:5.1} {:5.1} {:5.1}  {:.4}  {:?}",
            r.x, r.y, r.width, r.height, r.confidence, r.label,
        );
    }

    // Slice B.2 shutdown-order workaround (2026-09-25): the
    // source-built ORT dylib's Dawn+WebGPU teardown trips
    // `libc++abi: terminating due to uncaught exception of type
    // std::__1::system_error: mutex lock failed: Invalid argument`
    // from a background thread during process shutdown — likely a
    // Dawn worker thread trying to lock a mutex whose owner has
    // already been destroyed as part of C++ static-destructor
    // sequencing.  Rust can't catch this (it's a raw std::abort in
    // the C++ runtime), and `std::mem::forget` on the Store isn't
    // enough because the doomed thread persists.
    //
    // Prevention: bypass Rust's Drop chain AND C++ static
    // destructors by calling `libc::_exit(0)` — a raw syscall exit
    // that kills the process instantly, kernel-reclaims memory,
    // and never lets the background thread run its faulty
    // teardown.  Gated on `web-gpu` execution-provider selection
    // so pre-existing CPU/CoreML/XNNPACK paths keep the normal
    // drop chain (their teardown is clean).  Output has already
    // been flushed above; nothing depends on Rust destructors
    // running in this CLI shape.
    if args.execution_provider.eq_ignore_ascii_case("web-gpu")
        || args.execution_provider.eq_ignore_ascii_case("webgpu")
    {
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        // SAFETY: no I/O in-flight; buffers were flushed above.
        unsafe {
            libc::_exit(0);
        }
    }

    Ok(())
}

fn detect_format_by_extension(path: &std::path::Path) -> Option<ImageFormat> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "png" => Some(ImageFormat::Png),
        "webp" => Some(ImageFormat::Webp),
        _ => None,
    }
}
