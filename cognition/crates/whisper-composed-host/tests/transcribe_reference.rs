//! End-to-end numerics-validation harness for the composed
//! `dist/whisper-ort.wasm` (stage 3 of the reference-numerics arc —
//! see `whisper-transcribe-component/tests/reference_numerics.rs`
//! for stages 1-2).
//!
//! Drives `run_transcribe` against a fixture WAV and asserts the
//! returned text matches Python's `WhisperProcessor.batch_decode`
//! output on the same input.  Where the guest-crate harness proved
//! mel + greedy-decode-loop numerics in isolation, this covers
//! everything BETWEEN — the encoder pass, tokenizer plug,
//! detokenize, and the wasmtime + wasmos-runtime linker plumbing.
//!
//! Soft-gate on three environment variables:
//!
//!     COGNITION_WHISPER_COMPONENT   — path to dist/whisper-ort.wasm
//!     COGNITION_WHISPER_MODEL_DIR   — parent dir with
//!                                     whisper-encoder/ + whisper-decoder/
//!     COGNITION_WHISPER_FIXTURES    — sibling fixtures dir (typically
//!                                     points at
//!                                     ../whisper-transcribe-component/tests/fixtures)
//!
//! When any is unset the test skips with a `println!`; setting all
//! three activates the assertions.  Kept env-driven rather than
//! path-defaulted so a clean checkout doesn't accidentally trigger
//! model loads.

use std::fs;
use std::path::{Path, PathBuf};

use whisper_composed_host::{run_transcribe, TranscribeRequest};

const COMPONENT_ENV: &str = "COGNITION_WHISPER_COMPONENT";
const MODEL_DIR_ENV: &str = "COGNITION_WHISPER_MODEL_DIR";
const FIXTURES_ENV: &str = "COGNITION_WHISPER_FIXTURES";

#[test]
fn composed_transcribe_matches_python_reference() {
    let Some((component, model_dir, fixtures_dir)) = load_env() else {
        println!(
            "skipping: set {COMPONENT_ENV}, {MODEL_DIR_ENV}, and {FIXTURES_ENV} \
             to enable end-to-end composed-wasm validation.  See \
             crates/whisper-transcribe-component/tests/fixtures/README.md for \
             fixture layout."
        );
        return;
    };
    if !component.exists() {
        panic!("{COMPONENT_ENV}={} does not exist", component.display());
    }
    if !model_dir.is_dir() {
        panic!(
            "{MODEL_DIR_ENV}={} is not a directory (need whisper-encoder/ + whisper-decoder/ under it)",
            model_dir.display(),
        );
    }
    if !fixtures_dir.is_dir() {
        panic!("{FIXTURES_ENV}={} is not a directory", fixtures_dir.display());
    }

    let fixtures = collect_fixtures(&fixtures_dir);
    if fixtures.is_empty() {
        println!(
            "no e2e-ready fixtures under {}; skipping.  A fixture is \
             e2e-ready when it ships input_audio.wav + greedy_tokens.json.",
            fixtures_dir.display(),
        );
        return;
    }
    let mut failures: Vec<String> = Vec::new();
    for fixture in &fixtures {
        match run_one(fixture, &component, &model_dir) {
            Ok(()) => println!("[ok] fixture {}", fixture.name),
            Err(e) => {
                eprintln!("[FAIL] fixture {}: {e}", fixture.name);
                failures.push(fixture.name.clone());
            }
        }
    }
    assert!(
        failures.is_empty(),
        "composed-wasm reference fixtures failed: {:?}",
        failures,
    );
}

struct Fixture {
    name: String,
    dir: PathBuf,
}

fn load_env() -> Option<(PathBuf, PathBuf, PathBuf)> {
    let component = std::env::var_os(COMPONENT_ENV)?;
    let model_dir = std::env::var_os(MODEL_DIR_ENV)?;
    let fixtures_dir = std::env::var_os(FIXTURES_ENV)?;
    Some((
        PathBuf::from(component),
        PathBuf::from(model_dir),
        PathBuf::from(fixtures_dir),
    ))
}

fn collect_fixtures(root: &Path) -> Vec<Fixture> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out: Vec<Fixture> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if !path.join("input_audio.wav").exists()
            || !path.join("greedy_tokens.json").exists()
        {
            continue;
        }
        out.push(Fixture {
            name: path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("<unnamed>")
                .to_string(),
            dir: path,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn run_one(fixture: &Fixture, component: &Path, model_dir: &Path) -> Result<(), String> {
    let audio_bytes = fs::read(fixture.dir.join("input_audio.wav"))
        .map_err(|e| format!("read input_audio.wav: {e}"))?;
    let (samples, sample_rate, channels) = decode_wav_to_mono_f32(&audio_bytes)?;
    let expected_text = read_expected_text(&fixture.dir.join("greedy_tokens.json"))?;

    let req = TranscribeRequest {
        component_wasm: component.to_path_buf(),
        model_dir: model_dir.to_path_buf(),
        audio_samples: samples,
        sample_rate,
        channels,
        model: None,
        language: None,
        prompt: None,
        translate: false,
        temperature: None,
        cancel: None,
    };
    let result = run_transcribe(&req).map_err(|e| format!("run_transcribe: {e:#}"))?;

    // Whitespace + special-token tolerant comparison.  Whisper's
    // detokenize includes leading whitespace and an <|endoftext|>
    // suffix on some releases; the semantic body between them is
    // what we're validating.
    let want = expected_text.trim();
    let got = result
        .text
        .trim()
        .trim_end_matches("<|endoftext|>")
        .trim();
    if want != got {
        return Err(format!(
            "transcribed text disagrees with Python reference:\n  rust:   {got:?}\n  python: {want:?}"
        ));
    }
    Ok(())
}

/// WAV → f32 mono decoder — same shape as the sibling runner CLI's
/// `read_wav_to_mono_f32` in main.rs.
fn decode_wav_to_mono_f32(bytes: &[u8]) -> Result<(Vec<f32>, u32, u32), String> {
    let cursor = std::io::Cursor::new(bytes);
    let mut reader = hound::WavReader::new(cursor).map_err(|e| format!("WAV read: {e}"))?;
    let spec = reader.spec();
    let sample_rate = spec.sample_rate;
    let channels = spec.channels as u32;
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<_, _>>()
            .map_err(|e| format!("WAV float samples: {e}"))?,
        hound::SampleFormat::Int => {
            let bits = spec.bits_per_sample as u32;
            let denom = ((1u64 << (bits - 1)) - 1) as f32;
            reader
                .samples::<i32>()
                .map(|r| r.map(|s| (s as f32) / denom))
                .collect::<Result<_, _>>()
                .map_err(|e| format!("WAV int samples: {e}"))?
        }
    };
    if channels == 1 {
        return Ok((raw, sample_rate, 1));
    }
    let frames = raw.len() / channels as usize;
    let mut mono = Vec::with_capacity(frames);
    for f in 0..frames {
        let base = f * channels as usize;
        let mut acc = 0.0f32;
        for c in 0..channels as usize {
            acc += raw[base + c];
        }
        mono.push(acc / channels as f32);
    }
    Ok((mono, sample_rate, 1))
}

/// Read the "text" field out of `greedy_tokens.json`.  Same
/// hand-written scanner as trocr's stage-3 harness.
fn read_expected_text(path: &Path) -> Result<String, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("read greedy_tokens.json: {e}"))?;
    let key = "\"text\"";
    let key_start = raw
        .find(key)
        .ok_or_else(|| format!("{} missing \"text\" field", path.display()))?;
    let colon = raw[key_start..]
        .find(':')
        .map(|off| key_start + off + 1)
        .ok_or_else(|| format!("{} malformed near \"text\"", path.display()))?;
    let rest = raw[colon..].trim_start();
    let mut chars = rest.char_indices();
    let (_, first_c) = chars.next().ok_or_else(|| {
        format!("{} malformed \"text\" value (empty)", path.display())
    })?;
    if first_c != '"' {
        return Err(format!(
            "{} \"text\" value doesn't open with a quote",
            path.display()
        ));
    }
    let mut out = String::new();
    while let Some((_, c)) = chars.next() {
        match c {
            '"' => return Ok(out),
            '\\' => match chars.next() {
                Some((_, 'n')) => out.push('\n'),
                Some((_, 't')) => out.push('\t'),
                Some((_, 'r')) => out.push('\r'),
                Some((_, '"')) => out.push('"'),
                Some((_, '\\')) => out.push('\\'),
                Some((_, other)) => out.push(other),
                None => return Err("unterminated escape in \"text\"".to_string()),
            },
            c => out.push(c),
        }
    }
    Err("unterminated \"text\" string".to_string())
}
