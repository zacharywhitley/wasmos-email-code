//! Numerics-validation harness for `whisper-transcribe-component`.
//!
//! Same shape as trocr-recognize-component's harness — soft-gates on
//! per-fixture assertion coverage.  Iterates every fixture under
//! `tests/fixtures/`, drives each stage of the pipeline against the
//! fixture's committed input, and asserts numerical parity with the
//! JSON references `scripts/compute_reference.py` produced.
//!
//! Structure per fixture directory (all optional except the two
//! that gate discovery):
//!
//!     tests/fixtures/<name>/
//!       input_audio.wav       (verbatim bytes the fixture pipeline read)      REQUIRED for discovery
//!       mel.json              {"n_mels": N, "n_frames": T, "data": [...]}     REQUIRED for discovery
//!       greedy_tokens.json    {"decoder_start_token_id": ..., "eos_token_id": ...,
//!                              "vocab_size": ..., "tokens": [...],
//!                              "text": "..."}                                  optional
//!       decoder_logits.json   {"vocab_size": ...,
//!                              "per_step_last_logits": [[<f32>...], ...]}      optional
//!
//! Stage coverage:
//!
//!   1. mel spectrogram (this file, always runs when a fixture is
//!      discovered).  Compares `mel::compute_log_mel(samples, cfg,
//!      filters)` output against Python's WhisperProcessor.feature_extractor.
//!   2. greedy_decode against recorded logits (runs when
//!      `greedy_tokens.json` + `decoder_logits.json` are BOTH present).
//!   3. Full composed-wasm run — lives in
//!      `whisper-composed-host/tests/transcribe_reference.rs`.
//!
//! Unlike trocr's `synthetic-4x4`, whisper has no hand-derivable
//! synthetic fixture: mel spectrograms aren't closed-form.  A
//! fresh clone runs the harness with zero fixtures — it discovers
//! nothing and skips cleanly.  Real validation activates once an
//! operator commits a fixture generated via `scripts/compute_reference.py`.

use std::fs;
use std::path::{Path, PathBuf};

use whisper_transcribe_component::decoder::{greedy_decode, NoCancel};
use whisper_transcribe_component::decoder::test_support::RecordedDecoderStep;
use whisper_transcribe_component::mel::{
    self, build_mel_filterbank, compute_log_mel, PreprocessorConfig,
};

/// Absolute tolerance for mel numerics.  Whisper's mel pipeline
/// stacks reflect-pad → windowed STFT → mel-filterbank → log10, so
/// f32 arithmetic accumulates about the same error as trocr's
/// preprocess pipeline.  1e-3 is loose enough for the log10 stage's
/// numerics while tight enough to catch real bugs.
const MEL_TOLERANCE: f32 = 1e-3;

#[test]
fn every_committed_fixture_matches_python_reference() {
    let fixtures_dir = fixtures_dir();
    let fixtures = collect_fixtures(&fixtures_dir);
    if fixtures.is_empty() {
        println!(
            "no fixtures under {}; skipping.  Commit one via \
             `scripts/compute_reference.py --out {}<name>` to enable \
             end-to-end numerics validation.",
            fixtures_dir.display(),
            fixtures_dir.display(),
        );
        return;
    }
    let mut failed_names: Vec<String> = Vec::new();
    for fixture in &fixtures {
        match run_fixture(fixture) {
            Ok(()) => println!("[ok] fixture {}", fixture.name),
            Err(e) => {
                eprintln!("[FAIL] fixture {}: {e}", fixture.name);
                failed_names.push(fixture.name.clone());
            }
        }
    }
    assert!(
        failed_names.is_empty(),
        "reference-numerics fixtures failed: {:?}",
        failed_names,
    );
}

struct Fixture {
    name: String,
    dir: PathBuf,
}

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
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
        if !path.join("input_audio.wav").exists() || !path.join("mel.json").exists() {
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

fn run_fixture(fixture: &Fixture) -> Result<(), String> {
    assert_mel(fixture)?;
    assert_greedy_replay(fixture)?;
    Ok(())
}

fn assert_mel(fixture: &Fixture) -> Result<(), String> {
    let audio_bytes = fs::read(fixture.dir.join("input_audio.wav"))
        .map_err(|e| format!("read input_audio.wav: {e}"))?;
    let expected =
        parse_mel_json(&fs::read_to_string(fixture.dir.join("mel.json"))
            .map_err(|e| format!("read mel.json: {e}"))?)?;

    // Decode the WAV to f32 PCM, downmixing to mono.  Same recipe
    // whisper-composed-host's CLI uses so the mel input matches.
    let samples = decode_wav_to_mono_f32(&audio_bytes)?;

    // The fixture's declared `n_mels` seeds the config; other
    // fields default to whisper-canonical values (16 kHz sample
    // rate, n_fft=400, hop=160, chunk_length=30 s).
    let cfg = whisper_config_from_mel_shape(expected.n_mels);
    let filters = build_mel_filterbank(cfg.feature_size, cfg.n_fft, cfg.sampling_rate as f32);
    let actual = compute_log_mel(&samples, &cfg, &filters);

    if actual.n_mels != expected.n_mels || actual.n_frames != expected.n_frames {
        return Err(format!(
            "mel shape mismatch: rust=[{}, {}] python=[{}, {}]",
            actual.n_mels, actual.n_frames, expected.n_mels, expected.n_frames,
        ));
    }
    if actual.data.len() != expected.data.len() {
        return Err(format!(
            "mel data length mismatch: rust={} python={}",
            actual.data.len(),
            expected.data.len()
        ));
    }
    let (max_err, max_err_idx) = actual
        .data
        .iter()
        .zip(expected.data.iter())
        .enumerate()
        .map(|(i, (a, b))| (i, (a - b).abs()))
        .fold((0.0f32, 0usize), |(best_err, best_i), (i, err)| {
            if err > best_err {
                (err, i)
            } else {
                (best_err, best_i)
            }
        });
    if max_err > MEL_TOLERANCE {
        return Err(format!(
            "mel numerics exceed tolerance: max |Δ| = {max_err:.6} at index \
             {max_err_idx} (rust={:.6}, python={:.6})",
            actual.data[max_err_idx], expected.data[max_err_idx],
        ));
    }
    let _ = mel::hz_to_mel; // keep the module symbol alive for docs
    Ok(())
}

fn assert_greedy_replay(fixture: &Fixture) -> Result<(), String> {
    let logits_path = fixture.dir.join("decoder_logits.json");
    let tokens_path = fixture.dir.join("greedy_tokens.json");
    if !logits_path.exists() || !tokens_path.exists() {
        return Ok(());
    }
    let logits_text =
        fs::read_to_string(&logits_path).map_err(|e| format!("read decoder_logits.json: {e}"))?;
    let tokens_text =
        fs::read_to_string(&tokens_path).map_err(|e| format!("read greedy_tokens.json: {e}"))?;
    let recorded = parse_decoder_logits(&logits_text)?;
    let (start, eos, max_len, tokens_expected, vocab_expected) =
        parse_greedy_tokens(&tokens_text)?;
    if recorded.vocab != vocab_expected {
        return Err(format!(
            "vocab_size disagrees between decoder_logits.json ({}) and \
             greedy_tokens.json ({})",
            recorded.vocab, vocab_expected
        ));
    }

    let prefix: [i64; 1] = [start];
    let step = RecordedDecoderStep::new(recorded.vocab, recorded.per_step_last_logits);
    let tokens_actual = greedy_decode(&prefix, eos, max_len, step, &NoCancel).map_err(|e| {
        format!("greedy_decode replay failed: {e}")
    })?;

    if tokens_actual != tokens_expected {
        return Err(format!(
            "greedy_decode token sequence disagrees with Python reference:\n  \
             rust:   {tokens_actual:?}\n  python: {tokens_expected:?}"
        ));
    }
    Ok(())
}

// `RecordedDecoderStep` + `NoCancel` are shared helpers imported
// from `cognition_greedy_decoder::test_support` (and re-exported
// via the crate's `decoder` alias) — see the imports at the top
// of this file.  Same shape trocr's harness uses.

// ── Fixture JSON parsers ──────────────────────────────────────────
//
// Same hand-written scanners trocr's harness uses — deliberately no
// serde_json dev-dep to keep the crate lean.

struct MelRef {
    n_mels: usize,
    n_frames: usize,
    data: Vec<f32>,
}

fn parse_mel_json(text: &str) -> Result<MelRef, String> {
    let n_mels = extract_scalar_int(text, "\"n_mels\"")? as usize;
    let n_frames = extract_scalar_int(text, "\"n_frames\"")? as usize;
    let data = extract_float_array(text, "\"data\"")?;
    Ok(MelRef {
        n_mels,
        n_frames,
        data,
    })
}

struct RecordedLogits {
    vocab: usize,
    per_step_last_logits: Vec<Vec<f32>>,
}

fn parse_decoder_logits(text: &str) -> Result<RecordedLogits, String> {
    let vocab = extract_scalar_int(text, "\"vocab_size\"")?;
    let key_start = text
        .find("\"per_step_last_logits\"")
        .ok_or_else(|| "missing per_step_last_logits".to_string())?;
    let outer_open = text[key_start..]
        .find('[')
        .map(|off| key_start + off)
        .ok_or_else(|| "no [ after per_step_last_logits".to_string())?;
    let bytes = text.as_bytes();
    let mut per_step: Vec<Vec<f32>> = Vec::new();
    let mut i = outer_open + 1;
    while i < bytes.len() {
        match bytes[i] {
            b']' => break,
            b'[' => {
                let inner_start = i + 1;
                let mut j = inner_start;
                while j < bytes.len() && bytes[j] != b']' {
                    j += 1;
                }
                if j == bytes.len() {
                    return Err("unbalanced inner array".to_string());
                }
                let inner = &text[inner_start..j];
                let row: Vec<f32> = inner
                    .split(',')
                    .filter_map(|s| {
                        let t = s.trim();
                        if t.is_empty() {
                            None
                        } else {
                            Some(
                                t.parse::<f32>()
                                    .map_err(|e| format!("float parse: {e} on {t}")),
                            )
                        }
                    })
                    .collect::<Result<Vec<f32>, _>>()?;
                per_step.push(row);
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    Ok(RecordedLogits {
        vocab: vocab as usize,
        per_step_last_logits: per_step,
    })
}

fn parse_greedy_tokens(text: &str) -> Result<(i64, i64, usize, Vec<i64>, usize), String> {
    let start = extract_scalar_int(text, "\"decoder_start_token_id\"")?;
    let eos = extract_scalar_int(text, "\"eos_token_id\"")?;
    let max_len = extract_scalar_int(text, "\"max_length\"")?;
    let vocab = extract_scalar_int(text, "\"vocab_size\"")?;
    let tokens = extract_int_array(text, "\"tokens\"")?
        .into_iter()
        .map(|v| {
            v.parse::<i64>()
                .map_err(|e| format!("tokens[] parse: {e} on {v}"))
        })
        .collect::<Result<Vec<i64>, _>>()?;
    Ok((start, eos, max_len as usize, tokens, vocab as usize))
}

fn extract_scalar_int(text: &str, key: &str) -> Result<i64, String> {
    let key_start = text.find(key).ok_or_else(|| format!("missing {key}"))?;
    let colon = text[key_start..]
        .find(':')
        .map(|off| key_start + off + 1)
        .ok_or_else(|| format!("no : after {key}"))?;
    let rest = text[colon..].trim_start();
    let end = rest
        .find(|c: char| c == ',' || c == '}' || c.is_whitespace())
        .unwrap_or(rest.len());
    let slice = &rest[..end];
    slice
        .parse::<i64>()
        .map_err(|e| format!("scalar-int parse: {e} on {slice}"))
}

fn extract_int_array(text: &str, key: &str) -> Result<Vec<String>, String> {
    let (from, to) = find_array_span(text, key)?;
    Ok(text[from + 1..to]
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect())
}

fn extract_float_array(text: &str, key: &str) -> Result<Vec<f32>, String> {
    let (from, to) = find_array_span(text, key)?;
    text[from + 1..to]
        .split(',')
        .filter_map(|s| {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(
                    t.parse::<f32>()
                        .map_err(|e| format!("float parse: {e} on {t}")),
                )
            }
        })
        .collect()
}

fn find_array_span(text: &str, key: &str) -> Result<(usize, usize), String> {
    let key_start = text.find(key).ok_or_else(|| format!("missing {key}"))?;
    let arr_start = text[key_start..]
        .find('[')
        .map(|off| key_start + off)
        .ok_or_else(|| format!("no [ after {key}"))?;
    let arr_end = text[arr_start..]
        .find(']')
        .map(|off| arr_start + off)
        .ok_or_else(|| format!("no ] after {key}"))?;
    Ok((arr_start, arr_end))
}

/// Derive a whisper-canonical [`PreprocessorConfig`] given only the
/// mel bin count.  Every OpenAI whisper-* export uses 16 kHz sample
/// rate, n_fft=400, hop=160, chunk_length=30 s; the mel bin count
/// varies (80 for tiny/base, 128 for large-v3).  A fixture whose
/// bundle uses non-canonical values would need to ship its own
/// config sidecar; not needed for the mainstream release line.
fn whisper_config_from_mel_shape(n_mels: usize) -> PreprocessorConfig {
    PreprocessorConfig {
        sampling_rate: 16_000,
        n_fft: 400,
        hop_length: 160,
        feature_size: n_mels,
        chunk_length: 30,
    }
}

/// Minimal WAV → f32 mono decoder.  Uses the workspace's `hound`
/// dependency (declared under `[dev-dependencies]` — it already
/// ships with whisper-composed-host, so no new dep).  Handles
/// float-sample WAVs directly; int-sample WAVs get normalized to
/// [-1, 1].  Multi-channel input is averaged.
fn decode_wav_to_mono_f32(bytes: &[u8]) -> Result<Vec<f32>, String> {
    let cursor = std::io::Cursor::new(bytes);
    let mut reader = hound::WavReader::new(cursor).map_err(|e| format!("WAV read: {e}"))?;
    let spec = reader.spec();
    let channels = spec.channels as usize;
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
        return Ok(raw);
    }
    let frames = raw.len() / channels;
    let mut mono = Vec::with_capacity(frames);
    for f in 0..frames {
        let base = f * channels;
        let mut acc = 0.0f32;
        for c in 0..channels {
            acc += raw[base + c];
        }
        mono.push(acc / channels as f32);
    }
    Ok(mono)
}
