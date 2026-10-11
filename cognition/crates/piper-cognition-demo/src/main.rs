//! End-to-end demo: `.cognition` package → running instance
//! → real synthesized speech.
//!
//! Framework queue #765. Proves the whole shipped stack ties
//! together on real bytes:
//!
//! 1. Open `piper.cognition.zip` (cognitionc's archive format).
//! 2. Parse the manifest, find the two xet-scheme voice-bundle
//!    artifacts.
//! 3. Resolve their bytes from a local Xet CAS via
//!    `cognitionc::LocalStoreArtifactResolver`.
//! 4. Extract composed/pipeline.wasm + write the voice bytes
//!    to a temp dir so piper-tts-composed-host can point at
//!    them.
//! 5. Instantiate the composed wasm via wasmtime + wasmos-
//!    runtime, invoke tegmentum:ai/speech.synthesize.
//! 6. Write the resulting audio as a 22050 Hz mono WAV.
//!
//! Usage:
//!
//!     speak-cmp \
//!         --archive ~/git/cognition-models/piper.cognition.zip \
//!         --xet-store ~/.cache/cognition/xet-store \
//!         --text "Hello from a Cognition Model Package." \
//!         --output out.wav

use std::io::Read;
use std::path::PathBuf;

use anyhow::{anyhow, bail, Context, Result};
use clap::Parser;
use cognition_manifest::{ArtifactLocation, CmpManifest};
use cognitionc::{ArtifactResolver, LocalStoreArtifactResolver};
use piper_tts_composed_host::{run_synthesize, SynthesizeRequest};

#[derive(Parser, Debug)]
#[command(
    name = "speak-cmp",
    about = "Speak text through a .cognition Piper package"
)]
struct Cli {
    /// Path to a piper .cognition archive.
    #[arg(long)]
    archive: PathBuf,

    /// Local Xet CAS root that carries the voice bundle bytes
    /// referenced by the archive's xet-scheme artifacts.
    #[arg(long)]
    xet_store: PathBuf,

    /// Text to speak.
    #[arg(long, default_value = "Hello from a Cognition Model Package.")]
    text: String,

    /// Output WAV path.
    #[arg(long, default_value = "out.wav")]
    output: PathBuf,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    println!("==> archive:   {}", cli.archive.display());
    println!("==> xet-store: {}", cli.xet_store.display());

    // 1. Open + parse manifest.
    let archive_bytes = std::fs::read(&cli.archive)
        .with_context(|| format!("reading {:?}", cli.archive))?;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&archive_bytes))
        .context("opening zip archive")?;
    let manifest: CmpManifest = {
        let mut f = zip
            .by_name("cognition.toml")
            .context("archive missing cognition.toml")?;
        let mut s = String::new();
        f.read_to_string(&mut s)?;
        toml::from_str(&s)?
    };
    manifest.validate().context("manifest structural validation")?;
    println!(
        "==> package:   {}:{}@{}",
        manifest.package.namespace, manifest.package.name, manifest.package.version
    );

    let piper_capability = "tegmentum:ai/speech@0.1.0";
    if !manifest.capabilities.iter().any(|c| c.interface == piper_capability) {
        bail!(
            "archive does not advertise {piper_capability} — this demo only speaks Piper CMPs"
        );
    }

    // 2. Extract composed/pipeline.wasm to a temp file so the
    //    piper host (which takes a PathBuf) can load it.
    let work_dir = tempfile::tempdir().context("creating temp work dir")?;
    let wasm_out = work_dir.path().join("piper.static-table.wasm");
    {
        let mut f = zip
            .by_name("composed/pipeline.wasm")
            .context("archive missing composed/pipeline.wasm")?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        std::fs::write(&wasm_out, &buf)?;
        println!(
            "==> composed:  {} ({} bytes)",
            wasm_out.display(),
            buf.len()
        );
    }

    // 3. Resolve xet-scheme voice artifacts from the CAS +
    //    materialize them into a "model dir" the piper host
    //    can preopen. Piper's WASI code reads config.json +
    //    model.onnx off the preopen; we mirror the on-disk
    //    layout the shipped voice bundle uses.
    let resolver = LocalStoreArtifactResolver::open(&cli.xet_store)
        .with_context(|| format!("opening --xet-store {:?}", cli.xet_store))?;
    // piper-tts-composed-host preopens <model_dir>/piper-voice
    // at /models/piper-voice inside the wasm. Mirror that
    // convention: files land under models_root/piper-voice/,
    // and we pass models_root as SynthesizeRequest.model_dir.
    let models_root = work_dir.path().join("models_root");
    let voice_dir = models_root.join("piper-voice");
    std::fs::create_dir_all(&voice_dir)?;

    let mut voice_files: Vec<(String, String)> = Vec::new();
    for artifact in &manifest.artifacts {
        let bytes = match artifact.location() {
            ArtifactLocation::Xet(_pointer) => {
                let bytes = resolver.resolve(&artifact.digest).map_err(|e| {
                    anyhow!(
                        "resolving xet artifact {name:?}: {e}",
                        name = artifact.name
                    )
                })?;
                bytes
            }
            ArtifactLocation::Path(rel) => {
                let mut f = zip.by_name(rel).with_context(|| {
                    format!("archive missing path-scheme artifact {rel:?}")
                })?;
                let mut buf = Vec::new();
                f.read_to_end(&mut buf)?;
                buf
            }
        };
        let filename = derive_voice_filename(&artifact.name, &artifact.media_type)?;
        let dest = voice_dir.join(&filename);
        std::fs::write(&dest, &bytes)?;
        println!(
            "==> artifact:  {name:16} -> {filename} ({sz} bytes)",
            name = artifact.name,
            sz = bytes.len()
        );
        voice_files.push((artifact.name.clone(), filename));
    }

    if !voice_dir.join("config.json").is_file() || !voice_dir.join("model.onnx").is_file() {
        bail!(
            "voice dir missing config.json / model.onnx; got files: {:?}",
            voice_files
        );
    }

    // 4. Invoke the composed wasm via piper-tts-composed-host.
    // model_dir is the PARENT that holds one or more voice
    // bundles; the piper host preopens <model_dir>/piper-voice.
    println!("==> speaking:  {:?}", cli.text);
    let request = SynthesizeRequest {
        component_wasm: wasm_out.clone(),
        model_dir: models_root.clone(),
        text: cli.text.clone(),
        speed: None,
        variation: None,
        seed: None,
        voice: None,
        language: None,
        cancel: None,
    };
    let result = run_synthesize(&request).context("piper synthesize")?;
    println!(
        "==> synthesized {} samples ({:.3}s of audio) in {:.3}s wall",
        result.sample_count(),
        result.duration_seconds(),
        result.inference_seconds,
    );

    // 5. Write WAV.
    write_wav_f32_mono(&cli.output, &result.samples, result.sample_rate)
        .with_context(|| format!("writing {:?}", cli.output))?;
    println!("==> wrote:     {}", cli.output.display());
    Ok(())
}

/// Piper voices ship as `config.json` (JSON) + `model.onnx`
/// (ONNX bytes). Map CMP artifact names + media types to the
/// filenames the piper host expects at instantiation time.
fn derive_voice_filename(name: &str, media_type: &str) -> Result<String> {
    let filename = match media_type {
        "application/json" => "config.json",
        "application/vnd.onnx" => "model.onnx",
        other => bail!(
            "artifact {name:?}: unknown voice media-type {other:?} — \
             piper expects application/json (config.json) or \
             application/vnd.onnx (model.onnx)"
        ),
    };
    Ok(filename.into())
}

/// Minimal WAV writer — 32-bit float samples, mono, PCM
/// float format (WAVE_FORMAT_IEEE_FLOAT = 3).
fn write_wav_f32_mono(path: &std::path::Path, samples: &[f32], sample_rate: u32) -> Result<()> {
    use std::io::Write;
    let byte_rate = sample_rate * 4; // 32-bit float * 1 channel
    let data_size: u32 = (samples.len() * 4) as u32;
    let mut f = std::fs::File::create(path)?;
    // RIFF header.
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data_size).to_le_bytes())?;
    f.write_all(b"WAVE")?;
    // fmt chunk.
    f.write_all(b"fmt ")?;
    f.write_all(&16u32.to_le_bytes())?; // fmt chunk size
    f.write_all(&3u16.to_le_bytes())?; // WAVE_FORMAT_IEEE_FLOAT
    f.write_all(&1u16.to_le_bytes())?; // channels
    f.write_all(&sample_rate.to_le_bytes())?;
    f.write_all(&byte_rate.to_le_bytes())?;
    f.write_all(&4u16.to_le_bytes())?; // block align
    f.write_all(&32u16.to_le_bytes())?; // bits per sample
    // data chunk.
    f.write_all(b"data")?;
    f.write_all(&data_size.to_le_bytes())?;
    for s in samples {
        f.write_all(&s.to_le_bytes())?;
    }
    Ok(())
}
