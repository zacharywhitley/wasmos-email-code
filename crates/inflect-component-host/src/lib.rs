// Reference driver for the Inflect component. The binary at src/main.rs
// is the primary consumer; exposing a small library surface also lets the
// integration test in tests/e2e.rs re-run the same pipeline without
// shelling out.

pub mod host;
pub mod wav;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use md5::{Digest, Md5};
use wasmtime::component::Component;
use wasmtime::{Config, Engine, Store};

/// Options driving one `synthesize()` call. Mirrors the CLI's flags so
/// tests can build the same request without going through argv parsing.
pub struct SynthesisRequest {
    pub component_wasm: PathBuf,
    pub model_dir: PathBuf,
    pub text: String,
    pub speed: Option<f32>,
    pub variation: Option<f32>,
    pub seed: Option<u64>,
}

/// What comes back from `run_synthesize` — the audio, the wall-clock the
/// synthesize() call took (excluding component instantiation), and the
/// md5 of the WAV as it would be written to disk. Callers wanting the WAV
/// bytes can encode themselves via [`wav::encode_wav_pcm16`].
pub struct SynthesisResult {
    pub sample_rate: u32,
    pub channels: u32,
    pub samples: Vec<f32>,
    pub inference_seconds: f64,
    pub wav_bytes: Vec<u8>,
    pub wav_md5_hex: String,
}

/// End-to-end: load the component, wire imports, invoke synthesize(),
/// encode the WAV. Times only the synthesize() call itself so the returned
/// duration is comparable to `inference-nodejs/run.js`'s "Inference took
/// Xs" line (docs/milestone-1-baseline.md §Test rig).
pub fn run_synthesize(req: &SynthesisRequest) -> Result<SynthesisResult> {
    let engine = build_engine()?;
    let component = Component::from_file(&engine, &req.component_wasm)
        .with_context(|| format!("loading component {}", req.component_wasm.display()))?;

    let mut linker = wasmtime::component::Linker::<host::HostState>::new(&engine);
    host::add_to_linker(&mut linker)?;

    let state = host::HostState::new(req.model_dir.clone());
    let mut store = Store::new(&engine, state);

    let inflect = host::Inflect::instantiate(&mut store, &component, &linker)?;
    let speech = inflect.tegmentum_ai_speech();

    let options = host::exports::tegmentum::ai::speech::SynthesisOptions {
        speed: req.speed,
        variation: req.variation,
        seed: req.seed,
        // Post-b3068fc: multi-voice / multi-language selection hints.
        // This crate's SynthesisRequest doesn't carry per-request
        // voice/language today (single-voice provider); leave both
        // None so the composed component's own defaults apply. Add
        // the fields to SynthesisRequest if a multi-voice provider
        // ever plugs in behind this host.
        voice: None,
        language: None,
    };

    let started = Instant::now();
    let result = speech
        .call_synthesize(&mut store, &req.text, Some(&options))
        .context("component trapped calling synthesize()")?;
    let inference_seconds = started.elapsed().as_secs_f64();

    let audio = match result {
        Ok(a) => a,
        Err(e) => anyhow::bail!("synthesize() returned error: {e:?}"),
    };

    let wav_bytes = wav::encode_wav_pcm16(&audio.samples, audio.sample_rate);
    let mut hasher = Md5::new();
    hasher.update(&wav_bytes);
    let wav_md5_hex = hex_lower(&hasher.finalize());

    Ok(SynthesisResult {
        sample_rate: audio.sample_rate,
        channels: audio.channels,
        samples: audio.samples,
        inference_seconds,
        wav_bytes,
        wav_md5_hex,
    })
}

/// Md5 -> lowercase hex, small enough not to pull in the `hex` crate.
fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Shared engine config for both the binary and the integration test.
pub fn build_engine() -> Result<Engine> {
    let mut cfg = Config::new();
    // Default features are fine; component-model is on by default in v34.
    // Explicitly disable async because our host implementations are
    // synchronous (ort::Session::run is blocking; wrapping in
    // block_on-style bridging adds no benefit here).
    cfg.async_support(false);
    Ok(Engine::new(&cfg)?)
}

/// Convenience: writes the WAV bytes to `path`, creating parent dirs.
pub fn write_wav_to(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    std::fs::write(path, bytes).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}
