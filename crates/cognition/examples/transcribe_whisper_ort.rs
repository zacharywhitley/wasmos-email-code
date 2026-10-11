//! End-to-end example — `cognition::transcribe()` driving a
//! real ORT-backed Whisper `SpeechRecognizer`.
//!
//! Sibling to `transcribe_whisper_cpp.rs`.  Same verb, same
//! `SpeechRecognizer` trait, **different engine** — this
//! example is the concrete demonstration that swapping the
//! backend never changes the caller code above the verb
//! surface.  Compare the two examples side-by-side:
//!
//! - `transcribe_whisper_cpp.rs` loads a GGUF file via
//!   `WhisperRecognizer::from_file(path, params)`, does
//!   inference through the C++ whisper.cpp runtime.
//! - `transcribe_whisper_ort.rs` (this file) loads an
//!   `optimum-cli export onnx` model directory via
//!   `WhisperOrtRecognizer::from_dir(dir)`, does inference
//!   through the ORT crate.
//!
//! The `.recognizer(...)` line + everything after is
//! identical to the whisper.cpp example — that's the point.
//!
//! # Requirements
//!
//! - A Whisper ONNX model directory produced by
//!   `optimum-cli export onnx --model openai/whisper-tiny.en`
//!   or equivalent.  The directory must contain:
//!     - `encoder_model.onnx`
//!     - `decoder_model.onnx`
//!     - `tokenizer.json`
//!     - `preprocessor_config.json`
//!     - `generation_config.json`
//! - Audio to transcribe.  Either:
//!     * a `.wav` file via `--wav <path>`, or
//!     * raw PCM16 mono at the model's declared sampling
//!       rate (16 kHz for stock Whisper exports) via
//!       `--pcm16 <path>`.
//!
//! # Run
//!
//!     cargo run --example transcribe_whisper_ort -p cognition --release -- \\
//!       --model-dir /path/to/whisper-tiny.en-onnx \\
//!       --wav       /path/to/audio.wav

use std::env;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use cognition::transcribe;
use cognition_audio_types::{Audio, SampleFormat};
use cognition_whisper_ort::WhisperOrtRecognizer;

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;

    let recognizer = WhisperOrtRecognizer::from_dir(&args.model_dir)
        .map_err(|e| anyhow!("load whisper-ort at {}: {e:#}", args.model_dir.display()))?;

    let (audio, content_hint) = load_audio(&args)?;
    eprintln!(
        "loaded audio: {} bytes ({}), model = {}",
        audio.data.len(),
        content_hint,
        args.model_dir.display()
    );

    let mut builder = transcribe()
        .recognizer(Arc::new(recognizer))
        .audio(audio)
        .model(
            args.model_dir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("whisper-ort"),
        );
    if let Some(lang) = args.language {
        builder = builder.language(lang);
    }
    let transcript = builder.run().await?;

    println!("--- transcript ---");
    println!("{}", transcript.text);
    if !transcript.language.is_empty() {
        eprintln!("(detected language: {})", transcript.language);
    }
    Ok(())
}

struct CliArgs {
    model_dir: PathBuf,
    wav: Option<PathBuf>,
    pcm16: Option<PathBuf>,
    language: Option<String>,
}

fn parse_args() -> Result<CliArgs> {
    let mut args = env::args().skip(1);
    let mut model_dir: Option<PathBuf> = None;
    let mut wav: Option<PathBuf> = None;
    let mut pcm16: Option<PathBuf> = None;
    let mut language: Option<String> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--model-dir" => {
                model_dir = Some(PathBuf::from(
                    args.next().ok_or_else(|| anyhow!("--model-dir requires a path"))?,
                ));
            }
            "--wav" => {
                wav = Some(PathBuf::from(
                    args.next().ok_or_else(|| anyhow!("--wav requires a path"))?,
                ));
            }
            "--pcm16" => {
                pcm16 = Some(PathBuf::from(
                    args.next().ok_or_else(|| anyhow!("--pcm16 requires a path"))?,
                ));
            }
            "--language" => {
                language = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("--language requires a code"))?,
                );
            }
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(anyhow!("unknown arg: {other}")),
        }
    }
    let model_dir = model_dir.ok_or_else(|| anyhow!("--model-dir is required"))?;
    if wav.is_none() && pcm16.is_none() {
        return Err(anyhow!("one of --wav or --pcm16 is required"));
    }
    Ok(CliArgs {
        model_dir,
        wav,
        pcm16,
        language,
    })
}

fn load_audio(args: &CliArgs) -> Result<(Audio, &'static str)> {
    if let Some(wav_path) = &args.wav {
        let bytes = std::fs::read(wav_path)
            .with_context(|| format!("read {}", wav_path.display()))?;
        Ok((
            Audio {
                sample_rate: 16_000,
                channels: 1,
                format: SampleFormat::F32,
                data: bytes,
            },
            "audio/wav",
        ))
    } else if let Some(pcm_path) = &args.pcm16 {
        let bytes = std::fs::read(pcm_path)
            .with_context(|| format!("read {}", pcm_path.display()))?;
        Ok((
            Audio {
                sample_rate: 16_000,
                channels: 1,
                format: SampleFormat::S16,
                data: bytes,
            },
            "audio/pcm",
        ))
    } else {
        Err(anyhow!("no audio input"))
    }
}

fn print_help() {
    eprintln!(
        "transcribe_whisper_ort — cognition::transcribe() driving ORT-backed Whisper

USAGE:
    transcribe_whisper_ort --model-dir <path> (--wav <path> | --pcm16 <path>)
                           [--language <code>]

OPTIONS:
    --model-dir <path>   `optimum-cli export onnx --model openai/whisper-*`
                         output directory.  Must contain:
                             encoder_model.onnx
                             decoder_model.onnx
                             tokenizer.json
                             preprocessor_config.json
                             generation_config.json
    --wav       <path>   WAV file input.  Mutually exclusive with --pcm16.
    --pcm16     <path>   Raw little-endian PCM16 mono at the model's
                         declared sampling rate (16 kHz for stock
                         Whisper exports).  Mutually exclusive with --wav.
    --language  <code>   ISO-639-1 language hint (e.g. `en`, `es`).
                         Omit to let Whisper autodetect.
    -h, --help           Show this help.

BUILD:
    cargo build --example transcribe_whisper_ort -p cognition --release"
    );
}
