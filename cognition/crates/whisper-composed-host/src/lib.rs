// Path A composed-host embedder for `dist/whisper-ort.wasm`.
//
// Migrated 2026-10-11 (cognition ADR-0029 arc) from world-level
// `wasmtime::component::bindgen!` + Engine/Store/Linker triad onto
// `wasmos_runtime_select::SelectedSyncRuntime` — same shape as the
// Session-10 reference (`decision-composed-host`). The two Layer-1
// primitives the composed guest actually imports
// (`host:onnx-runtime/runtime@0.1.0` and
// `host:artifact-service/service@0.2.1`) install through their
// abstraction-side `install_on` wires; `tegmentum:ai/cancel@0.1.0`
// is now a small `#[host_iface(sync)]` handler ([`host::CancelHost`])
// rather than a bindgen-generated `Host` trait impl on the retired
// `HostState`.
//
// Public API preserved: `run_transcribe` / `invoke_transcribe` /
// `invoke_transcribe_pre` take the same `TranscribeRequest` and
// return the same `TranscribeResult` as pre-migration. The
// pre-built fast-path type is now [`WhisperPre`] — a
// `CompiledComponent` + the `SelectedSyncRuntime` that compiled it;
// `invoke_transcribe_pre` instantiates a fresh `SyncInstance` per
// call (matching the pre-migration fresh-Store-per-call discipline
// so each request's cancel probe is independent).

pub mod host;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use wasmos_runtime_api::{
    config::OptimizationLevel, CompileOptions, CompiledComponent, ComponentSource,
    ExecutionContext, RuntimeConfig, Value,
};
use wasmos_runtime_select::{SelectedSyncInstance, SelectedSyncRuntime};

/// Fully qualified method path the composed whisper guest exports.
/// `tegmentum:ai/transcribe@0.1.0` is the WIT interface,
/// `transcribe` the function. Mirrors the version annotation
/// `inflect-component-host` (Session 9) uses for `tegmentum:ai/
/// speech@0.1.0#synthesize`.
const TRANSCRIBE_EXPORT: &str = "tegmentum:ai/transcribe@0.1.0#transcribe";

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
/// Mirrors the composed component's `tegmentum:ai/transcribe.
/// transcription` record.
pub struct TranscribeResult {
    /// The recognized text.  Whitespace-normalized per the provider's
    /// convention — Whisper strips leading/trailing spaces and returns
    /// a single line for short utterances.
    pub text: String,
    /// Wall-clock time spent inside the guest's transcribe() call.
    /// Useful for capacity planning + streaming-latency measurement.
    pub inference_seconds: f64,
}

/// Pre-compiled whisper artifact — reuse across many
/// [`invoke_transcribe_pre`] calls without re-reading the wasm
/// bytes / re-compiling / re-building the runtime.
pub struct WhisperPre {
    runtime: SelectedSyncRuntime,
    component: CompiledComponent,
}

/// End-to-end: compile `dist/whisper-ort.wasm`, instantiate it with
/// the whisper host surface wired on, invoke
/// `transcribe(audio, options)`, and return the transcript.
pub fn run_transcribe(req: &TranscribeRequest) -> Result<TranscribeResult> {
    invoke_transcribe_pre(&make_pre(&req.component_wasm)?, req)
}

/// Compile + prepare the composed whisper artifact once; a caller
/// with multiple requests to run against the same wasm can reuse
/// the returned [`WhisperPre`] across them.
pub fn make_pre(component_wasm: &Path) -> Result<WhisperPre> {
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
                name: Some("whisper-composed".into()),
            },
            CompileOptions::default(),
        )
        .map_err(|e| anyhow!("compile_component: {e}"))?;
    Ok(WhisperPre { runtime, component })
}

/// Thin wrapper that produces a fresh [`WhisperPre`] and invokes
/// `transcribe` against it. Pre-migration callers that fed an
/// already-parsed `wasmtime::component::Component` into
/// `invoke_transcribe` get the same semantics; the engine +
/// component live inside the returned pre now.
pub fn invoke_transcribe(req: &TranscribeRequest) -> Result<TranscribeResult> {
    invoke_transcribe_pre(&make_pre(&req.component_wasm)?, req)
}

/// Fast-path variant: consume an already-prepared [`WhisperPre`]
/// instead of re-compiling per call. A fresh `SyncInstance` is
/// built per invocation so each request's cancel probe + wasi ctx
/// are independent.
pub fn invoke_transcribe_pre(pre: &WhisperPre, req: &TranscribeRequest) -> Result<TranscribeResult> {
    let cancel = req
        .cancel
        .clone()
        .unwrap_or_else(host::default_cancel_probe);
    let mut instance = instantiate(pre, &req.model_dir, cancel)?;

    let audio_val = Value::Record(vec![
        ("sample-rate".into(), Value::U32(req.sample_rate)),
        ("channels".into(), Value::U32(req.channels)),
        (
            "samples".into(),
            Value::List(req.audio_samples.iter().map(|s| Value::F32(*s)).collect()),
        ),
    ]);
    let options_val = Value::Option(Some(Box::new(Value::Record(vec![
        (
            "model".into(),
            Value::Option(req.model.clone().map(|s| Box::new(Value::String(s)))),
        ),
        (
            "language".into(),
            Value::Option(req.language.clone().map(|s| Box::new(Value::String(s)))),
        ),
        (
            "prompt".into(),
            Value::Option(req.prompt.clone().map(|s| Box::new(Value::String(s)))),
        ),
        ("translate".into(), Value::Bool(req.translate)),
        (
            "temperature".into(),
            Value::Option(req.temperature.map(|f| Box::new(Value::F32(f)))),
        ),
    ]))));

    let started = Instant::now();
    let returned = instance
        .call_export(TRANSCRIBE_EXPORT, &[audio_val, options_val])
        .map_err(|e| anyhow!("call_export({TRANSCRIBE_EXPORT}): {e}"))?;
    let elapsed = started.elapsed();

    if returned.len() != 1 {
        return Err(anyhow!(
            "{TRANSCRIBE_EXPORT}: expected 1 return, got {}",
            returned.len()
        ));
    }
    let transcription = match &returned[0] {
        Value::Result(Ok(Some(payload))) => payload.as_ref(),
        Value::Result(Ok(None)) => {
            return Err(anyhow!(
                "{TRANSCRIBE_EXPORT}: result<ok=transcription> returned ok but no payload"
            ));
        }
        Value::Result(Err(Some(err))) => {
            return Err(anyhow!(
                "{TRANSCRIBE_EXPORT}: guest returned transcribe-error: {err:?}"
            ));
        }
        Value::Result(Err(None)) => {
            return Err(anyhow!(
                "{TRANSCRIBE_EXPORT}: guest returned payload-less transcribe-error"
            ));
        }
        other => {
            return Err(anyhow!(
                "{TRANSCRIBE_EXPORT}: expected Value::Result, got {other:?}"
            ))
        }
    };

    let text = extract_text(transcription)?;

    Ok(TranscribeResult {
        text,
        inference_seconds: elapsed.as_secs_f64(),
    })
}

fn instantiate(
    pre: &WhisperPre,
    model_dir: &Path,
    cancel: host::CancelProbe,
) -> Result<SelectedSyncInstance> {
    let imports = host::build_host_imports(model_dir.to_path_buf(), cancel);
    let wasi = host::build_wasi(model_dir.to_path_buf());
    let ctx = ExecutionContext::new()
        .with_wasi(wasi)
        .with_host_imports(imports);
    pre.runtime
        .instantiate(&pre.component, ctx)
        .map_err(|e| anyhow!("instantiate: {e}"))
}

fn extract_text(record: &Value) -> Result<String> {
    let Value::Record(fields) = record else {
        return Err(anyhow!(
            "transcription: expected Value::Record, got {record:?}"
        ));
    };
    for (name, v) in fields {
        if name == "text" {
            if let Value::String(s) = v {
                return Ok(s.clone());
            }
            return Err(anyhow!(
                "transcription.text: expected Value::String, got {v:?}"
            ));
        }
    }
    Err(anyhow!("transcription: missing `text` field"))
}
