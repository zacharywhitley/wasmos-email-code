// Reference driver for the Inflect component. Migrated 2026-10-11
// (Session 9 of the cognition ADR-0029 arc) from the wasmtime-34
// `wasmtime::component::bindgen!` + Engine/Store/Linker triad onto
// `wasmos_runtime_select::SelectedSyncRuntime` +
// `instance.call_export`. The wasmtime-34 version-drift outlier is
// gone — the abstraction uses the wasmtime-48 adapter internally.

pub mod host;
pub mod wav;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use md5::{Digest, Md5};
use wasmos_runtime_api::{
    config::OptimizationLevel, wasi::WasiEnvironment, CompileOptions, ComponentSource,
    ExecutionContext, RuntimeConfig, Value,
};
use wasmos_runtime_select::SelectedSyncRuntime;

const SPEECH_SYNTHESIZE: &str = "tegmentum:ai/speech@0.1.0#synthesize";

pub struct SynthesisRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub text: String,
    pub speed: Option<f32>,
    pub variation: Option<f32>,
    pub seed: Option<u64>,
}

pub struct SynthesisResult {
    pub sample_rate: u32,
    pub channels: u32,
    pub samples: Vec<f32>,
    pub inference_seconds: f64,
    pub wav_bytes: Vec<u8>,
    pub wav_md5_hex: String,
}

pub fn run_synthesize(req: &SynthesisRequest) -> Result<SynthesisResult> {
    let wasm_bytes = std::fs::read(&req.component_wasm)
        .with_context(|| format!("reading {}", req.component_wasm.display()))?;
    let config = RuntimeConfig::default()
        .with_wasm_exceptions(true)
        .with_optimization(OptimizationLevel::Balanced);
    let runtime = SelectedSyncRuntime::new(config)
        .map_err(|e| anyhow!("SelectedSyncRuntime::new: {e}"))?;
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: bytes::Bytes::from(wasm_bytes),
                name: Some("inflect-component".into()),
            },
            CompileOptions::default(),
        )
        .map_err(|e| anyhow!("compile_component: {e}"))?;

    let imports = host::build_host_imports(req.model_dir.clone());
    let wasi = WasiEnvironment::default()
        .inherit_stdin()
        .inherit_stdout()
        .inherit_stderr()
        .inherit_env();
    let ctx = ExecutionContext::new().with_wasi(wasi).with_host_imports(imports);

    let mut instance = runtime
        .instantiate(&component, ctx)
        .map_err(|e| anyhow!("instantiate: {e}"))?;

    let options_val = Value::Option(Some(Box::new(Value::Record(vec![
        ("speed".into(), Value::Option(req.speed.map(|f| Box::new(Value::F32(f))))),
        ("variation".into(), Value::Option(req.variation.map(|f| Box::new(Value::F32(f))))),
        ("seed".into(), Value::Option(req.seed.map(|s| Box::new(Value::U64(s))))),
        ("voice".into(), Value::Option(None)),
        ("language".into(), Value::Option(None)),
    ]))));

    let started = Instant::now();
    let returned = instance
        .call_export(
            SPEECH_SYNTHESIZE,
            &[Value::String(req.text.clone()), options_val],
        )
        .map_err(|e| anyhow!("call_export({SPEECH_SYNTHESIZE}): {e}"))?;
    let inference_seconds = started.elapsed().as_secs_f64();

    if returned.len() != 1 {
        return Err(anyhow!(
            "{SPEECH_SYNTHESIZE}: expected 1 return, got {}",
            returned.len()
        ));
    }
    let audio_record = match &returned[0] {
        Value::Result(Ok(Some(payload))) => payload.as_ref(),
        Value::Result(Err(Some(err))) => {
            return Err(anyhow!("synthesize() returned error: {err:?}"));
        }
        Value::Result(Err(None)) => {
            return Err(anyhow!("synthesize() returned payload-less error"));
        }
        other => return Err(anyhow!("expected Value::Result, got {other:?}")),
    };

    let Value::Record(fields) = audio_record else {
        return Err(anyhow!("expected audio record, got {audio_record:?}"));
    };
    let mut sample_rate: u32 = 0;
    let mut channels: u32 = 0;
    let mut samples: Vec<f32> = Vec::new();
    for (name, v) in fields {
        match (name.as_str(), v) {
            ("sample-rate", Value::U32(n)) => sample_rate = *n,
            ("channels", Value::U32(n)) => channels = *n,
            ("samples", Value::List(items)) => {
                samples.reserve(items.len());
                for v in items {
                    if let Value::F32(f) = v {
                        samples.push(*f);
                    }
                }
            }
            _ => {}
        }
    }

    let wav_bytes = wav::encode_wav_pcm16(&samples, sample_rate);
    let mut hasher = Md5::new();
    hasher.update(&wav_bytes);
    let wav_md5_hex = hex_lower(&hasher.finalize());

    Ok(SynthesisResult {
        sample_rate,
        channels,
        samples,
        inference_seconds,
        wav_bytes,
        wav_md5_hex,
    })
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn write_wav_to(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    std::fs::write(path, bytes).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}
