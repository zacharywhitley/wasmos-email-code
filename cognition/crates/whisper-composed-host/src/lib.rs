// Path A composed-host embedder for `dist/whisper-ort.wasm`, with
// wasmos-runtime as the driver instead of raw wasmtime.
//
// Structural sibling of `crates/piper-tts-composed-host/`; see that
// crate's lib.rs and docs/wasmos-integration-plan.md for the design
// rationale.  Differs from piper in three places:
//
//   1. The exported world is `tegmentum:ai/transcribe` (audio → text)
//      rather than `tegmentum:ai/speech` (text → audio).
//   2. Transcribe is one-shot per the WIT (see wit/transcribe.wit) —
//      no streaming variant to mirror piper's synthesize-chunks.  The
//      library therefore exposes a single [`run_transcribe`] entry
//      point rather than piper's five-way streaming split.
//   3. The wasi preopen mounts `/models/whisper` (the layout
//      `inference-provider-ort` reads its encoder + decoder ONNX
//      sessions from) rather than piper's `/models/piper-voice`.
//
// See host/mod.rs for the linker wiring; it's the same
// wasmos-runtime + host:onnx-runtime + host:artifact-service +
// wasi + cancel stack piper uses.

pub mod host;

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use wasmtime::component::Component;
use wasmtime::{Config, Engine, Store};

/// One transcribe() request.  The CLI maps --audio (a WAV file path)
/// + --language + --translate + --temperature onto these fields.
///
/// `audio_samples` are f32 PCM in [-1.0, 1.0], flat-interleaved when
/// `channels > 1`.  Whisper models expect mono at 16 kHz; the CLI
/// downmixes/resamples as needed before populating this field.
pub struct TranscribeRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub audio_samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u32,
    /// Provider-specific model hint.  Whisper-ort picks a bundle
    /// name (e.g. `"whisper-tiny.en"`) inside `model_dir/whisper/`.
    pub model: Option<String>,
    /// BCP-47 language hint (`"en"`, `"en-US"`, `"de"`, ...).
    /// Providers with a language-detecting model MAY ignore this.
    pub language: Option<String>,
    /// Decoder-priming string.  Whisper uses this to bias the
    /// decoder toward domain vocabulary.
    pub prompt: Option<String>,
    /// When `true`, translate to English instead of transcribing in
    /// the source language.
    pub translate: bool,
    /// Sampling temperature (0.0 = greedy).  Providers with a
    /// non-sampling decoder ignore.
    pub temperature: Option<f32>,
    /// Cancel probe for cooperative mid-transcript abort.  None →
    /// non-cancellable (default `|| false`).  Guest polls between
    /// decoder-loop iterations; cancelled runs return whatever was
    /// decoded so far.
    pub cancel: Option<host::CancelProbe>,
}

/// Result — one transcription plus wall-clock inference time.
/// Mirrors the composed component's `tegmentum:ai/transcribe.transcription`
/// record.
pub struct TranscribeResult {
    /// The recognized text.  Whitespace-normalized per the provider's
    /// convention — Whisper strips leading/trailing spaces and returns
    /// a single line for short utterances.
    pub text: String,
    /// Wall-clock time spent inside the guest's transcribe() call.
    /// Useful for capacity planning + streaming-latency measurement.
    pub inference_seconds: f64,
}

/// End-to-end: load `dist/whisper-ort.wasm`, wire the linker,
/// invoke `transcribe(audio, options)`, and return the transcript.
///
/// Single-shot path — no streaming variant because whisper's WIT
/// interface (wit/transcribe.wit) is a one-shot call.  A streaming
/// variant will land alongside the WIT's own streaming extension
/// (deferred to v0.2 per the interface's own docstring).
pub fn run_transcribe(req: &TranscribeRequest) -> Result<TranscribeResult> {
    let engine = build_engine()?;
    let component = Component::from_file(&engine, &req.component_wasm)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component {}", req.component_wasm.display()))?;
    invoke_transcribe(&engine, &component, req)
}

/// Inner path for invoking transcribe against an ALREADY parsed +
/// compiled `Component`.  Separated out so a persistent-instance
/// wrapper can reuse its preloaded engine + component across calls
/// without redoing `Component::from_file` per invocation.
///
/// This variant rebuilds Linker + resolves it against the Component
/// per call.  A future fast-path can consume a pre-built
/// [`host::WhisperComposedPre`] and skip the resolve step (mirror
/// piper's `invoke_synthesize_chunks_pre`).
pub fn invoke_transcribe(
    engine: &Engine,
    component: &Component,
    req: &TranscribeRequest,
) -> Result<TranscribeResult> {
    let mut linker = wasmtime::component::Linker::<host::HostState>::new(engine);
    host::add_to_linker_composed(engine, &mut linker, component, req.model_dir.clone())?;
    let pre = host::WhisperComposedPre::new(
        linker.instantiate_pre(component).map_err(anyhow::Error::from)?,
    )
    .map_err(anyhow::Error::from)?;
    invoke_transcribe_pre(engine, &pre, req)
}

/// Fast-path variant of [`invoke_transcribe`] that consumes a
/// pre-built [`host::WhisperComposedPre`] instead of rebuilding
/// the Linker per call.  Store + HostState are still fresh per call
/// so cancel probes are per-request and one call's guest state
/// can't leak into the next.
pub fn invoke_transcribe_pre(
    engine: &Engine,
    pre: &host::WhisperComposedPre<host::HostState>,
    req: &TranscribeRequest,
) -> Result<TranscribeResult> {
    let mut state = host::HostState::new_composed(req.model_dir.clone());
    if let Some(probe) = req.cancel.clone() {
        state = state.with_cancel(probe);
    }
    let mut store = Store::new(engine, state);
    // Bump hostcall fuel — larger Whisper bundles (small.en decoder ~615 MB,
    // medium ~1.3 GB) exceed wasmtime's 128 MiB default and trap
    // "fuel allocated for hostcalls has been exhausted" at
    // inference-provider-ort's session::load via graph::load.  Mirrors
    // the OCR runner's bump. 1 GiB covers whisper-tiny/base/small; a
    // larger figure would be needed for medium+.
    store.set_hostcall_fuel(1 << 30);

    let whisper = block_on(async { pre.instantiate_async(&mut store).await })
        .map_err(anyhow::Error::from)
        .context("instantiate composed component under wasmos-runtime")?;

    let transcribe = whisper.tegmentum_ai_transcribe();

    let audio = host::exports::tegmentum::ai::transcribe::Audio {
        sample_rate: req.sample_rate,
        channels: req.channels,
        samples: req.audio_samples.clone(),
    };
    let options = host::exports::tegmentum::ai::transcribe::TranscribeOptions {
        model: req.model.clone(),
        language: req.language.clone(),
        prompt: req.prompt.clone(),
        translate: req.translate,
        temperature: req.temperature,
    };

    let t = Instant::now();
    let result = block_on(async {
        transcribe
            .call_transcribe(&mut store, &audio, Some(&options))
            .await
    })
    .map_err(anyhow::Error::from)
    .context("guest.transcribe.call_transcribe")?;
    let elapsed = t.elapsed();

    let transcription = result.map_err(|e| {
        anyhow::anyhow!("guest returned transcribe-error: {e:?}")
    })?;

    Ok(TranscribeResult {
        text: transcription.text,
        inference_seconds: elapsed.as_secs_f64(),
    })
}

/// Build a wasmtime `Engine` configured for the composed component
/// model with cranelift + async + gc features.  Same shape as piper's
/// `build_engine`; kept as a separate fn so a persistent-instance
/// wrapper can share the engine across many transcribe calls.
pub fn build_engine() -> Result<Engine> {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    // async_support is on by default in wasmtime 48; the previous
    // explicit setter is deprecated and a no-op.
    cfg.wasm_gc(true);
    Engine::new(&cfg).map_err(anyhow::Error::from)
}

/// Bridge sync → async — every wasmos-runtime linker registers async
/// host fns, so the whole invocation is async.  A one-shot CLI has
/// no tokio runtime running; spin one up per call.  A persistent-
/// server caller with its own tokio runtime should call the async
/// entry points directly rather than through this helper.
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
