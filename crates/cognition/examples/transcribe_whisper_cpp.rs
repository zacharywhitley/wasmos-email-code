//! End-to-end example — `cognition::transcribe()` driving a
//! real whisper.cpp-backed `SpeechRecognizer`.
//!
//! Sibling to `transcribe_stub.rs`, but wires a real
//! `cognition_whisper_cpp::WhisperRecognizer` from disk.
//!
//! # Requirements
//!
//! - A whisper.cpp-compatible ggml / gguf model file.  Fetch
//!   e.g. `ggml-tiny.en.bin` from
//!   `https://huggingface.co/ggerganov/whisper.cpp` and note
//!   its path.
//! - Audio to transcribe.  Either:
//!   * a `.wav` file to feed via `--wav <path>`, or
//!   * a raw little-endian PCM16 mono 16 kHz stream via
//!     `--pcm16 <path>`.
//!
//! # Run
//!
//! Build with the `whisper-cpp` feature turned on so the
//! backend crate compiles the real inference path (~2–3
//! minute first-cut C++ build):
//!
//!     cargo run --example transcribe_whisper_cpp -p cognition \\
//!       --features cognition-whisper-cpp/whisper-cpp -- \\
//!       --model /path/to/ggml-tiny.en.bin \\
//!       --wav   /path/to/audio.wav
//!
//! Without the feature the crate ships a stub whose
//! `from_file` returns
//! `WhisperError::FeatureDisabled` — the example prints the
//! actionable message and exits non-zero.

use std::env;
use std::path::PathBuf;
use std::sync::Arc;

use cognition::transcribe;
use cognition_audio_types::{Audio, SampleFormat};
use cognition_whisper_cpp::{WhisperContextParams, WhisperRecognizer};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args()?;

    let recognizer =
        WhisperRecognizer::from_file(&args.model, &WhisperContextParams::default())
            .map_err(|e| format!("load whisper model at {}: {e}", args.model.display()))?;

    let (audio, content_hint) = load_audio(&args)?;
    eprintln!(
        "loaded audio: {} bytes ({}), model = {}",
        audio.data.len(),
        content_hint,
        args.model.display()
    );

    let mut builder = transcribe()
        .recognizer(Arc::new(recognizer))
        .audio(audio)
        .model(
            args.model
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("whisper"),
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
    model: PathBuf,
    wav: Option<PathBuf>,
    pcm16: Option<PathBuf>,
    language: Option<String>,
}

fn parse_args() -> Result<CliArgs, String> {
    let mut args = env::args().skip(1);
    let mut model: Option<PathBuf> = None;
    let mut wav: Option<PathBuf> = None;
    let mut pcm16: Option<PathBuf> = None;
    let mut language: Option<String> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--model" => {
                model = Some(PathBuf::from(
                    args.next().ok_or("--model requires a path")?,
                ));
            }
            "--wav" => {
                wav = Some(PathBuf::from(args.next().ok_or("--wav requires a path")?));
            }
            "--pcm16" => {
                pcm16 = Some(PathBuf::from(
                    args.next().ok_or("--pcm16 requires a path")?,
                ));
            }
            "--language" => {
                language = Some(args.next().ok_or("--language requires a code")?);
            }
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(format!("unknown arg: {other}")),
        }
    }
    let model = model.ok_or("--model is required")?;
    if wav.is_none() && pcm16.is_none() {
        return Err("one of --wav or --pcm16 is required".into());
    }
    Ok(CliArgs {
        model,
        wav,
        pcm16,
        language,
    })
}

fn load_audio(args: &CliArgs) -> Result<(Audio, &'static str), Box<dyn std::error::Error>> {
    if let Some(wav_path) = &args.wav {
        // Feed the file bytes as-is; the SpeechRecognizer
        // backend accepts `audio/wav` content-type and reads
        // the header itself.  Route via `.audio_bytes(...)`
        // when the caller has raw bytes — but the transcribe
        // verb expects `Audio` (decoded), so we build a
        // dummy Audio wrapper whose data is the file bytes
        // and content_type advertises WAV.  Whisper.cpp
        // reads PCM16-shaped samples internally after WAV
        // header parse.
        let bytes = std::fs::read(wav_path)
            .map_err(|e| format!("read {}: {e}", wav_path.display()))?;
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
            .map_err(|e| format!("read {}: {e}", pcm_path.display()))?;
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
        Err("no audio input".into())
    }
}

fn print_help() {
    eprintln!(
        "transcribe_whisper_cpp — cognition::transcribe() driving real whisper.cpp

USAGE:
    transcribe_whisper_cpp --model <path> (--wav <path> | --pcm16 <path>)
                           [--language <code>]

OPTIONS:
    --model     <path>   Whisper.cpp ggml/gguf model file.  Required.
    --wav       <path>   WAV file input.  Mutually exclusive with --pcm16.
    --pcm16     <path>   Raw little-endian PCM16 mono 16 kHz.
                         Mutually exclusive with --wav.
    --language  <code>   ISO-639-1 language hint (e.g. `en`, `es`, `fr`).
                         Omit to let whisper autodetect.
    -h, --help           Show this help.

BUILD:
    cargo build --example transcribe_whisper_cpp -p cognition \\
      --features cognition-whisper-cpp/whisper-cpp

Without the whisper-cpp feature the backend crate ships a
stub and this example fails at model load with an actionable
error."
    );
}
