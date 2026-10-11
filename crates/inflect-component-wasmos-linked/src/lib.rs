// ADR-0029 abstraction-side embedder for `inflect.composed.wasm`.
// See `detect-component-wasmos-linked/src/lib.rs` for the shared
// design rationale. Workload-specific bits: speech synthesis WIT
// surface (SynthesisOptions with 5 optional fields; audio record;
// speech-error variant); a WAV encoder in `wav.rs` producing bytes
// the CLI + e2e tests hash into an MD5 for correctness gates.
//
// The sibling `inflect-component-wasmos-host` (raw-wasmtime
// regression control on the M5 pin) was retired in the Q3
// dep-discipline revisit; this crate is the single Inflect embedder now.

pub mod host;
pub mod wav;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use md5::{Digest, Md5};
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, Value};

use crate::host::{build_host_imports, build_runtime, build_wasi_environment, Audio, SpeechError, SynthesisOptions};

/// One synthesize() request. Same shape as the sibling host's
/// `SynthesisRequest`, minus the `composed` toggle — this crate only
/// implements the composed path.
pub struct SynthesisRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub text: String,
    pub speed: Option<f32>,
    pub variation: Option<f32>,
    pub seed: Option<u64>,
}

/// Result — mirrors the sibling host's `SynthesisResult` so
/// downstream tooling reads both interchangeably.
pub struct SynthesisResult {
    pub sample_rate: u32,
    pub channels: u32,
    pub samples: Vec<f32>,
    pub inference_seconds: f64,
    pub wav_bytes: Vec<u8>,
    pub wav_md5_hex: String,
}

const SYNTHESIZE_EXPORT: &str = "tegmentum:ai/speech#synthesize";

/// End-to-end: compile `inflect.composed.wasm`, wire the abstraction
/// (`Runtime` + `ExecutionContext` + `HostImports`), invoke
/// `synthesize(text, options)`. Times only the
/// `Instance::call_export` invocation so the returned duration stays
/// comparable to milestone-1-baseline.md and the sibling host's
/// numbers.
pub fn run_synthesize(req: &SynthesisRequest) -> Result<SynthesisResult> {
    let runtime = build_runtime().context("build wasmos runtime")?;
    let host_imports = build_host_imports(req.model_dir.clone());
    let wasi_env = build_wasi_environment(req.model_dir.clone());

    let source = ComponentSource::Path {
        path: req.component_wasm.clone(),
        name: Some(
            req.component_wasm
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "inflect.composed".into()),
        ),
    };

    let (audio, inference_seconds) = block_on(async move {
        let compiled = runtime
            .compile_component(source, Default::default())
            .await
            .map_err(anyhow::Error::from)
            .context("compile composed inflect wasm")?;

        let ctx = ExecutionContext::new()
            .with_wasi(wasi_env)
            .with_host_imports(host_imports);
        let mut instance = runtime
            .instantiate(&compiled, ctx)
            .await
            .map_err(anyhow::Error::from)
            .context("instantiate composed inflect wasm")?;

        // Hand-marshal (text, Option<SynthesisOptions>) to Value args.
        // text is trivial; options carries 5 optional fields — the CLI +
        // e2e only populate 3 (speed/variation/seed), leave the other
        // two None to match the pre-port pattern.
        use wasmos_runtime_api::WitBridge;
        let options = SynthesisOptions {
            speed: req.speed,
            variation: req.variation,
            seed: req.seed,
            voice: None,
            language: None,
        };
        let args = vec![
            Value::String(req.text.clone()),
            Value::Option(Some(Box::new(options.to_value()))),
        ];

        let started = Instant::now();
        let vals = instance
            .call_export(SYNTHESIZE_EXPORT, &args)
            .await
            .map_err(anyhow::Error::from)
            .context(format!("component trapped calling {SYNTHESIZE_EXPORT}"))?;
        let inference_seconds = started.elapsed().as_secs_f64();

        let ret = vals
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("{SYNTHESIZE_EXPORT} returned no values"))?;
        let audio = interpret_synthesize_return(ret)?;

        Ok::<_, anyhow::Error>((audio, inference_seconds))
    })?;

    Ok(finalize(
        audio.sample_rate,
        audio.channels,
        audio.samples,
        inference_seconds,
    ))
}

/// Interpret a `Value::Result(...)` return holding `Ok(audio)` or
/// `Err(speech-error)` into the mirror `Audio` record.
fn interpret_synthesize_return(ret: Value) -> Result<Audio> {
    use wasmos_runtime_api::WitBridge;
    match ret {
        Value::Result(Ok(Some(boxed))) => {
            let audio = Audio::from_value(*boxed)
                .map_err(|e| anyhow::anyhow!("lifting Audio from Value: {e}"))?;
            Ok(audio)
        }
        Value::Result(Ok(None)) => anyhow::bail!(
            "{SYNTHESIZE_EXPORT}: Ok arm returned no payload (WIT declares audio)"
        ),
        Value::Result(Err(payload)) => {
            let err_val = payload.ok_or_else(|| {
                anyhow::anyhow!(
                    "{SYNTHESIZE_EXPORT}: Err arm returned no payload (WIT declares speech-error)"
                )
            })?;
            let err = SpeechError::from_value(*err_val)
                .map_err(|e| anyhow::anyhow!("lifting SpeechError from Value: {e}"))?;
            anyhow::bail!("{SYNTHESIZE_EXPORT} returned error: {err:?}")
        }
        other => anyhow::bail!(
            "{SYNTHESIZE_EXPORT} returned unexpected shape (expected Value::Result): {other:?}"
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

fn finalize(
    sample_rate: u32,
    channels: u32,
    samples: Vec<f32>,
    inference_seconds: f64,
) -> SynthesisResult {
    let wav_bytes = wav::encode_wav_pcm16(&samples, sample_rate);
    let mut hasher = Md5::new();
    hasher.update(&wav_bytes);
    let wav_md5_hex = hex_lower(&hasher.finalize());
    SynthesisResult {
        sample_rate,
        channels,
        samples,
        inference_seconds,
        wav_bytes,
        wav_md5_hex,
    }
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

/// Proof-of-manifest-parse smoke test. Post-ADR-0029: delegates to
/// the extracted wasmos-provider-manifest leaf crate.
pub fn parse_provider_manifest(
    bytes: &[u8],
) -> Result<
    wasmos_provider_manifest::ProviderManifest,
    wasmos_provider_manifest::BootError,
> {
    wasmos_provider_manifest::parse_manifest_from_wasm(bytes)
}
