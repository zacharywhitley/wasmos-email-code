// Path A composed-host embedder for `dist/trocr-ort.wasm`, with
// wasmos-runtime as the driver instead of raw wasmtime.
//
// Structural sibling of `crates/whisper-composed-host/`; the
// design rationale is documented in docs/wasmos-integration-plan.md.
// Differs from whisper in three places:
//
//   1. The exported world is `tegmentum:ai/ocr` + `tegmentum:ai/read`
//      (image → text) rather than `tegmentum:ai/transcribe`.
//   2. The input is a byte payload + image-format enum rather than
//      audio samples + sample rate + channels.
//   3. Recognize returns a `document` (with a `text` field plus
//      pages / language / confidence hooks); this library exposes
//      only the `text` field on the result — a follow-on can
//      surface the full document once the guest populates the
//      other fields.

pub mod host;

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use wasmtime::component::Component;
use wasmtime::{Config, Engine, Store};

/// Encoded image format the composed component accepts on the
/// recognize seam.  Mirrors `tegmentum:ai/vision.image-format` from
/// the guest's WIT (unified detection surface — the migration
/// target); declared locally so callers don't pull the bindings
/// tree directly.
///
/// v0.2 note: dropped `Tiff` + `Pdf` arms alongside the migration
/// from `tegmentum:ai/ocr` to `tegmentum:ai/vision` — vision only
/// covers raster formats (jpeg/png/webp).  A caller with a
/// tiff or pdf can rasterize per-page upstream and submit each
/// page as png.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg,
    Png,
    Webp,
}

/// One recognize() request.  The CLI maps --image (a file path)
/// + --format (an enum) onto these fields.
pub struct RecognizeRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    /// The image bytes.  The composed component decodes internally
    /// via the `image` crate feature set the guest declares.
    pub image_bytes: Vec<u8>,
    pub image_format: ImageFormat,
    /// Cancel probe for cooperative mid-recognize abort.  None →
    /// non-cancellable (default `|| false`).  Guest polls this
    /// between decoder-loop steps; cancelled runs return whatever
    /// was decoded so far.
    pub cancel: Option<host::CancelProbe>,
}

/// Result — one recognized text plus wall-clock inference time.
pub struct RecognizeResult {
    /// The recognized text.  Whisper-parity — whitespace-normalized
    /// per the guest's own convention (TrOCR strips a leading BOS
    /// and drops the trailing EOS before returning).
    pub text: String,
    /// Wall-clock time spent inside the guest's recognize() call.
    pub inference_seconds: f64,
}

/// End-to-end: load `dist/trocr-ort.wasm`, wire the linker,
/// invoke `recognize-text(image)`, and return the recognized text.
///
/// Uses `recognize-text` rather than `recognize` because the
/// document surface's `pages` / `language` / `confidence` fields
/// stay empty on the current guest impl — a caller who only
/// wants the string sees a leaner path.  The `run_recognize`
/// wrapper below returns the full document if needed.
pub fn run_recognize_text(req: &RecognizeRequest) -> Result<RecognizeResult> {
    let engine = build_engine()?;
    let component = Component::from_file(&engine, &req.component_wasm)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component {}", req.component_wasm.display()))?;
    invoke_recognize_text(&engine, &component, req)
}

/// Inner path for invoking recognize-text against an ALREADY
/// parsed + compiled `Component`.  Separated out so a persistent-
/// instance wrapper can reuse its preloaded engine + component
/// across calls without redoing `Component::from_file` per invocation.
pub fn invoke_recognize_text(
    engine: &Engine,
    component: &Component,
    req: &RecognizeRequest,
) -> Result<RecognizeResult> {
    let mut linker = wasmtime::component::Linker::<host::HostState>::new(engine);
    host::add_to_linker_composed(engine, &mut linker, component, req.model_dir.clone())?;
    let pre = host::TrocrComposedPre::new(
        linker.instantiate_pre(component).map_err(anyhow::Error::from)?,
    )
    .map_err(anyhow::Error::from)?;
    invoke_recognize_text_pre(engine, &pre, req)
}

/// Fast-path variant that consumes a pre-built
/// [`host::TrocrComposedPre`] instead of rebuilding the Linker
/// per call.  Store + HostState are still fresh per call so
/// cancel probes are per-request.
pub fn invoke_recognize_text_pre(
    engine: &Engine,
    pre: &host::TrocrComposedPre<host::HostState>,
    req: &RecognizeRequest,
) -> Result<RecognizeResult> {
    let mut state = host::HostState::new_composed(req.model_dir.clone());
    if let Some(probe) = req.cancel.clone() {
        state = state.with_cancel(probe);
    }
    let mut store = Store::new(engine, state);
    // Bump hostcall fuel — TrOCR bundles are two ONNX files
    // (encoder ~85 MB + decoder ~150 MB), each loaded across
    // the wasi:filesystem host call.  Wasmtime's 128 MiB
    // default traps on the decoder.  See
    // [[wasmtime_hostcall_fuel_default]].
    store.set_hostcall_fuel(1 << 30);

    let trocr = block_on(async { pre.instantiate_async(&mut store).await })
        .map_err(anyhow::Error::from)
        .context("instantiate composed component under wasmos-runtime")?;

    // Composed callers moved to the unified detection surface
    // 2026-09-24.  The guest still exports the deprecated
    // `tegmentum:ai/ocr` interface during the migration window,
    // but this runner invokes the new `vision.detect` verb
    // directly.  TrOCR emits exactly one Detection per call
    // (whole-image bbox); we pull `.label` for the text field
    // and drop the rest since a callers wanting layout would use
    // `run_recognize` (the future `Vec<Detection>` variant).
    let vision = trocr.tegmentum_ai_vision();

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
        // (defaults) — the guest ignores the field on the TrOCR
        // path (there's nothing to threshold on a single whole-
        // image detection).
        vision.call_detect(&mut store, &image, None).await
    })
    .map_err(anyhow::Error::from)
    .context("guest.vision.call_detect")?;
    let elapsed = t.elapsed();

    let detections = result.map_err(|e| {
        anyhow::anyhow!("guest returned vision-error: {e:?}")
    })?;
    let text = detections
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("guest returned zero detections; expected one whole-image detection"))?
        .label;

    Ok(RecognizeResult {
        text,
        inference_seconds: elapsed.as_secs_f64(),
    })
}

/// Build a wasmtime `Engine` configured for the composed component
/// model with cranelift + async + gc features.  Same shape as whisper's
/// `build_engine`.
pub fn build_engine() -> Result<Engine> {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    cfg.wasm_gc(true);
    Engine::new(&cfg).map_err(anyhow::Error::from)
}

/// Bridge sync → async — every wasmos-runtime linker registers async
/// host fns, so the whole invocation is async.  A one-shot CLI has
/// no tokio runtime running; spin one up per call.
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
