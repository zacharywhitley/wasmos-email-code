//! ONNX-exported Whisper `SpeechRecognizer` via ort.
//!
//! # Runtime lane
//!
//! Peer to `cognition-whisper-cpp` — same Whisper model
//! architecture, different runtime. Both implement
//! `cognition_audio::SpeechRecognizer`; a deployment
//! picks whichever it wants at ServerState registration
//! time.
//!
//! Why the ORT lane exists:
//! - Reuses the same ort v2.0.0-rc.10 workspace lane
//!   already carried for `cognition-piper` and
//!   `cognition-silero-vad`. Deployments that don't want
//!   whisper.cpp's C++ compile at all can drop it entirely.
//! - Enables CoreML / DirectML / CUDA execution providers
//!   through ort's EP configuration when they become
//!   attractive on a given host.
//! - ONNX-exported Whisper models come in variants that
//!   whisper.cpp doesn't ship (e.g. distil-whisper, tiny
//!   quantized exports optimized for edge devices).
//!
//! # Model layout
//!
//! Expects a directory produced by HuggingFace's
//! `optimum-cli export onnx --model openai/whisper-tiny`:
//!
//! ```text
//! whisper-tiny.en/
//!   encoder_model.onnx
//!   decoder_model.onnx
//!   tokenizer.json
//!   generation_config.json
//!   preprocessor_config.json
//! ```
//!
//! Load via [`WhisperOrtRecognizer::from_dir`].
//!
//! # What's implemented
//!
//! - Model + tokenizer + config loading
//! - Log-mel spectrogram (`log_mel_spectrogram`)
//! - Encoder pass (`encode`) — mel → encoder hidden states
//! - Iterative greedy decoder — `greedy_decode` runs the
//!   decoder ONNX once per generated token, feeding the
//!   growing input_ids on each iteration
//! - Prompt-prefix construction from `generation_config.json`
//!   — honors `forced_decoder_ids` for `.en` models or
//!   constructs `[SOT, LANG, TASK, NOTIMESTAMPS]` for
//!   multilingual exports based on
//!   `TranscriptionOptions.language` + `.translate`
//! - Detokenization via the loaded `tokenizers::Tokenizer`
//! - Cancel-check between decode iterations
//!
//! # Known scope-shortfalls (follow-ons)
//!
//! - **KV-cache reuse.** The current loop re-runs the whole
//!   decoder on every step (O(n²) in sequence length).
//!   Optimum can export `decoder_model_merged.onnx` with a
//!   `use_cache_branch` bool + past_key_values inputs that
//!   turns this into O(n). Deferred until someone benches
//!   the slowdown on a real model.
//! - **Language auto-detection.** Whisper's normal pipeline
//!   runs a single decode step to detect the language when
//!   the caller doesn't supply one. We currently require
//!   `TranscriptionOptions.language` for multilingual models
//!   and default to `"en"` if absent.
//! - **Beam search / temperature fallback / suppress tokens
//!   / timestamp token handling / long-form chunking** —
//!   all deferred. Greedy single-chunk decode covers the
//!   common realtime case.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cognition_audio::{SpeechRecognizer, TranscriptionOptions, TranscriptionResponse};
use cognition_llm::CancelSignal;
use ort::session::Session;
use ort::value::Value;
use serde::Deserialize;
use thiserror::Error;

// ── Errors ─────────────────────────────────────────────────

#[derive(Debug, Error)]
pub enum WhisperOrtError {
    #[error("ort: {0}")]
    Ort(#[from] ort::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("tokenizer: {0}")]
    Tokenizer(String),
    #[error("model layout: expected {expected:?} in {dir:?}")]
    ModelLayout {
        expected: &'static str,
        dir: PathBuf,
    },
    #[error("invalid model shape: {0}")]
    ModelShape(String),
    #[error("unsupported input format {0:?} — only pcm16 accepted; caller pre-resamples to 16 kHz")]
    UnsupportedFormat(String),
}

// ── Config shapes (subset of optimum-exported files) ───────

#[derive(Debug, Clone, Deserialize)]
pub struct PreprocessorConfig {
    #[serde(default = "default_sampling_rate")]
    pub sampling_rate: u32,
    #[serde(default = "default_n_fft")]
    pub n_fft: usize,
    #[serde(default = "default_hop_length")]
    pub hop_length: usize,
    #[serde(default = "default_feature_size")]
    pub feature_size: usize,
    #[serde(default = "default_chunk_length")]
    pub chunk_length: usize,
}

fn default_sampling_rate() -> u32 {
    16_000
}
fn default_n_fft() -> usize {
    400
}
fn default_hop_length() -> usize {
    160
}
fn default_feature_size() -> usize {
    80
}
fn default_chunk_length() -> usize {
    30
}

impl PreprocessorConfig {
    /// Total mel frames per 30-second chunk. Whisper's
    /// canonical value is 3000 (16 kHz × 30 s / hop 160).
    pub fn expected_mel_frames(&self) -> usize {
        (self.sampling_rate as usize * self.chunk_length) / self.hop_length
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct GenerationConfig {
    #[serde(default)]
    pub decoder_start_token_id: Option<i64>,
    #[serde(default)]
    pub eos_token_id: Option<i64>,
    #[serde(default)]
    pub pad_token_id: Option<i64>,
    #[serde(default)]
    pub max_length: Option<i64>,
    /// Whisper's language token map. Key format varies by
    /// export: some use `"en"`, others `"<|en|>"`. We tolerate
    /// both when looking up.
    #[serde(default)]
    pub lang_to_id: Option<std::collections::HashMap<String, i64>>,
    /// Special-token IDs for `"transcribe"` / `"translate"`.
    #[serde(default)]
    pub task_to_id: Option<std::collections::HashMap<String, i64>>,
    /// Marker for the `<|notimestamps|>` token (multilingual
    /// exports).
    #[serde(default)]
    pub no_timestamps_token_id: Option<i64>,
    /// English-only exports (`whisper-*.en`) ship a fixed
    /// prefix here: `[[1, task_id]]` — position 1 is `<|en|>`
    /// implicitly. When present we prefer this over
    /// constructing the prefix from lang_to_id + task_to_id.
    #[serde(default)]
    pub forced_decoder_ids: Option<Vec<Vec<i64>>>,
    /// True on `whisper-*` multilingual exports. When false,
    /// the model is `.en` — we skip language + task selection
    /// and rely on forced_decoder_ids.
    #[serde(default)]
    pub is_multilingual: Option<bool>,
}

// ── Recognizer ─────────────────────────────────────────────

pub struct WhisperOrtRecognizer {
    encoder: Arc<std::sync::Mutex<Session>>,
    decoder: Arc<std::sync::Mutex<Session>>,
    tokenizer: tokenizers::Tokenizer,
    preprocessor: PreprocessorConfig,
    generation: GenerationConfig,
    mel_filters: Vec<Vec<f32>>,
}

impl std::fmt::Debug for WhisperOrtRecognizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WhisperOrtRecognizer")
            .field("sampling_rate", &self.preprocessor.sampling_rate)
            .field("n_fft", &self.preprocessor.n_fft)
            .field("feature_size", &self.preprocessor.feature_size)
            .finish()
    }
}

impl WhisperOrtRecognizer {
    /// Load a directory produced by
    /// `optimum-cli export onnx --model openai/whisper-*`.
    /// See module-level docs for the expected layout.
    pub fn from_dir(dir: impl AsRef<Path>) -> Result<Self, WhisperOrtError> {
        let dir = dir.as_ref();
        let encoder_path = expect_file(dir, "encoder_model.onnx")?;
        let decoder_path = expect_file(dir, "decoder_model.onnx")?;
        let tokenizer_path = expect_file(dir, "tokenizer.json")?;
        let preprocessor_path = expect_file(dir, "preprocessor_config.json")?;
        let generation_path = expect_file(dir, "generation_config.json")?;

        let encoder = Session::builder()?.commit_from_file(&encoder_path)?;
        let decoder = Session::builder()?.commit_from_file(&decoder_path)?;
        let tokenizer = tokenizers::Tokenizer::from_file(&tokenizer_path)
            .map_err(|e| WhisperOrtError::Tokenizer(format!("load {tokenizer_path:?}: {e}")))?;

        let preprocessor: PreprocessorConfig =
            serde_json::from_slice(&std::fs::read(&preprocessor_path)?)?;
        let generation: GenerationConfig =
            serde_json::from_slice(&std::fs::read(&generation_path)?)?;
        let mel_filters = build_mel_filterbank(
            preprocessor.feature_size,
            preprocessor.n_fft,
            preprocessor.sampling_rate as f32,
        );

        Ok(Self {
            encoder: Arc::new(std::sync::Mutex::new(encoder)),
            decoder: Arc::new(std::sync::Mutex::new(decoder)),
            tokenizer,
            preprocessor,
            generation,
            mel_filters,
        })
    }

    /// Voice sample rate (16 kHz for stock Whisper exports).
    pub fn sampling_rate(&self) -> u32 {
        self.preprocessor.sampling_rate
    }

    /// Compute the log-mel spectrogram for a chunk of f32
    /// samples. Windows to `chunk_length × sampling_rate`
    /// samples (~30 s at 16 kHz); shorter input is
    /// zero-padded, longer is truncated. Output shape:
    /// `[feature_size, expected_mel_frames()]`.
    pub fn log_mel_spectrogram(&self, samples: &[f32]) -> ndarray::Array2<f32> {
        let target_len = self.preprocessor.sampling_rate as usize * self.preprocessor.chunk_length;
        let mut padded = samples.to_vec();
        if padded.len() < target_len {
            padded.resize(target_len, 0.0);
        } else if padded.len() > target_len {
            padded.truncate(target_len);
        }
        let n_frames = self.preprocessor.expected_mel_frames();
        compute_log_mel(
            &padded,
            self.preprocessor.n_fft,
            self.preprocessor.hop_length,
            self.preprocessor.feature_size,
            n_frames,
            &self.mel_filters,
        )
    }

    /// Run the encoder ONNX. Returns encoder hidden states
    /// shape `[1, seq_len, hidden_size]` (typical: seq_len
    /// = 1500 for a 30-second chunk).
    pub fn encode(&self, mel: &ndarray::Array2<f32>) -> Result<Vec<f32>, WhisperOrtError> {
        let mut sess = self.encoder.lock().expect("whisper-ort encoder poisoned");
        // Add batch dim: [feature, frames] → [1, feature, frames]
        let (feat, frames) = mel.dim();
        let arr = ndarray::Array3::<f32>::from_shape_vec(
            (1, feat, frames),
            mel.iter().copied().collect(),
        )
        .map_err(|e| WhisperOrtError::ModelShape(format!("mel reshape: {e}")))?;
        let outputs = sess.run(ort::inputs![
            "input_features" => Value::from_array(arr)?,
        ])?;
        let key = if outputs.contains_key("last_hidden_state") {
            "last_hidden_state".to_string()
        } else {
            outputs
                .iter()
                .next()
                .map(|(k, _)| k.to_string())
                .ok_or_else(|| WhisperOrtError::ModelShape("encoder produced no outputs".into()))?
        };
        let (_, hidden) = outputs[key.as_str()].try_extract_tensor::<f32>()?;
        Ok(hidden.to_vec())
    }
}

impl SpeechRecognizer for WhisperOrtRecognizer {
    fn transcribe(
        &self,
        audio: &[u8],
        options: &TranscriptionOptions,
    ) -> Result<TranscriptionResponse, String> {
        self.transcribe_inner(audio, options, None)
    }

    fn transcribe_cancellable(
        &self,
        audio: &[u8],
        options: &TranscriptionOptions,
        cancel: &CancelSignal,
    ) -> Result<TranscriptionResponse, String> {
        if cancel.is_cancelled() {
            return Err("whisper-ort transcribe cancelled before send".into());
        }
        self.transcribe_inner(audio, options, Some(cancel.clone()))
    }
}

impl WhisperOrtRecognizer {
    fn transcribe_inner(
        &self,
        audio: &[u8],
        options: &TranscriptionOptions,
        cancel: Option<CancelSignal>,
    ) -> Result<TranscriptionResponse, String> {
        // Format guard — pre-resampled 16 kHz mono PCM16
        // (same discipline as cognition-whisper-cpp).
        if !options.content_type.is_empty()
            && !options.content_type.starts_with("pcm16")
            && !options.content_type.eq_ignore_ascii_case("audio/wav")
            && !options.content_type.eq_ignore_ascii_case("audio/pcm")
        {
            return Err(
                WhisperOrtError::UnsupportedFormat(options.content_type.clone()).to_string(),
            );
        }
        let samples = pcm16_bytes_to_f32(audio);
        let mel = self.log_mel_spectrogram(&samples);
        let hidden = self.encode(&mel).map_err(|e| e.to_string())?;
        // Recover encoder hidden-state shape from the flat
        // Vec the encoder returned. Canonical Whisper
        // encoders emit [1, 1500, hidden_size]; recover
        // hidden_size by division.
        let encoder_seq = 1500usize;
        if hidden.len() % encoder_seq != 0 {
            return Err(WhisperOrtError::ModelShape(format!(
                "encoder output {} elements not divisible by seq_len {}",
                hidden.len(),
                encoder_seq
            ))
            .to_string());
        }
        let hidden_size = hidden.len() / encoder_seq;
        let encoder_hidden = ndarray::Array3::<f32>::from_shape_vec(
            (1, encoder_seq, hidden_size),
            hidden,
        )
        .map_err(|e| WhisperOrtError::ModelShape(format!("encoder reshape: {e}")).to_string())?;

        let prefix = self.build_decoder_prefix(options)?;
        let output_ids = self
            .greedy_decode(&encoder_hidden, &prefix, cancel.as_ref())
            .map_err(|e| e.to_string())?;

        // Trim the prompt prefix — output_ids includes it as
        // the initial context tokens. Detokenize only the
        // generated portion, skipping any lingering special
        // tokens the tokenizer knows about.
        let generated = &output_ids[prefix.len()..];
        let text = self
            .tokenizer
            .decode(
                &generated
                    .iter()
                    .map(|&i| i as u32)
                    .collect::<Vec<_>>(),
                /* skip_special_tokens */ true,
            )
            .map_err(|e| WhisperOrtError::Tokenizer(format!("decode: {e}")).to_string())?;
        Ok(TranscriptionResponse { text: text.trim().to_string() })
    }

    /// Build the decoder-side prompt prefix from
    /// generation_config + caller-supplied language + task.
    /// Falls back through a series of sensible defaults so
    /// exports with sparse config still work.
    fn build_decoder_prefix(
        &self,
        options: &TranscriptionOptions,
    ) -> Result<Vec<i64>, String> {
        let g = &self.generation;
        // English-only exports pin the prefix via
        // forced_decoder_ids: `[[position, token_id], ...]`.
        // When present, prepend decoder_start_token_id and
        // the token_ids in position order.
        if let Some(forced) = &g.forced_decoder_ids {
            let start = g.decoder_start_token_id.ok_or_else(|| {
                WhisperOrtError::ModelShape(
                    "forced_decoder_ids present but decoder_start_token_id missing".into(),
                )
                .to_string()
            })?;
            let mut prefix = vec![start];
            let mut sorted = forced.clone();
            sorted.sort_by_key(|pair| pair.first().copied().unwrap_or(0));
            for pair in sorted {
                if let Some(&tok) = pair.get(1) {
                    prefix.push(tok);
                }
            }
            return Ok(prefix);
        }

        // Multilingual path: [SOT, LANG, TASK, NOTIMESTAMPS].
        let start = g.decoder_start_token_id.ok_or_else(|| {
            WhisperOrtError::ModelShape(
                "generation_config missing decoder_start_token_id — cannot build prefix"
                    .into(),
            )
            .to_string()
        })?;
        let mut prefix = vec![start];

        let language = options.language.clone().unwrap_or_else(|| "en".into());
        let lang_id = lookup_lang_id(&g.lang_to_id, &language).ok_or_else(|| {
            WhisperOrtError::ModelShape(format!(
                "no language id for {language:?} in generation_config.lang_to_id"
            ))
            .to_string()
        })?;
        prefix.push(lang_id);

        let task_key = if options.translate { "translate" } else { "transcribe" };
        let task_id = g
            .task_to_id
            .as_ref()
            .and_then(|m| m.get(task_key))
            .copied()
            .ok_or_else(|| {
                WhisperOrtError::ModelShape(format!(
                    "no task id for {task_key:?} in generation_config.task_to_id"
                ))
                .to_string()
            })?;
        prefix.push(task_id);

        if let Some(nt) = g.no_timestamps_token_id {
            prefix.push(nt);
        }
        Ok(prefix)
    }

    /// Iterative greedy decode without KV cache. Runs the
    /// decoder ONNX once per generated token, feeding the
    /// growing input_ids on each iteration. Slow (O(n²) in
    /// sequence length) but correct + simple; KV-cache reuse
    /// via decoder_model_merged.onnx is a follow-on.
    ///
    /// Cancellation: checked between iterations. A set flag
    /// exits with the tokens generated so far preserved, so
    /// the caller can decode partial output.
    fn greedy_decode(
        &self,
        encoder_hidden: &ndarray::Array3<f32>,
        prefix: &[i64],
        cancel: Option<&CancelSignal>,
    ) -> Result<Vec<i64>, WhisperOrtError> {
        let mut sess = self.decoder.lock().expect("whisper-ort decoder poisoned");
        let eos = self.generation.eos_token_id.unwrap_or(50257);
        let max_len = self
            .generation
            .max_length
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(448);
        let mut tokens: Vec<i64> = prefix.to_vec();

        while tokens.len() < max_len {
            if cancel.map(|c| c.is_cancelled()).unwrap_or(false) {
                break;
            }
            let seq_len = tokens.len();
            let input_ids = ndarray::Array2::<i64>::from_shape_vec(
                (1, seq_len),
                tokens.clone(),
            )
            .map_err(|e| WhisperOrtError::ModelShape(format!("input_ids reshape: {e}")))?;

            let outputs = sess.run(ort::inputs![
                "input_ids" => Value::from_array(input_ids)?,
                "encoder_hidden_states" => Value::from_array(encoder_hidden.clone())?,
            ])?;
            let key = if outputs.contains_key("logits") {
                "logits".to_string()
            } else {
                outputs
                    .iter()
                    .next()
                    .map(|(k, _)| k.to_string())
                    .ok_or_else(|| WhisperOrtError::ModelShape("decoder produced no outputs".into()))?
            };
            let (shape, logits) = outputs[key.as_str()].try_extract_tensor::<f32>()?;
            // logits shape: [batch=1, seq_len, vocab_size].
            // We want argmax over the LAST position's logits.
            let vocab = *shape
                .last()
                .ok_or_else(|| WhisperOrtError::ModelShape("logits has no dims".into()))?
                as usize;
            let last_slice_start = (seq_len - 1) * vocab;
            let last_slice_end = last_slice_start + vocab;
            let last_logits = &logits[last_slice_start..last_slice_end];
            let (next_idx, _) = last_logits
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
                .ok_or_else(|| WhisperOrtError::ModelShape("empty logits slice".into()))?;
            let next = next_idx as i64;
            tokens.push(next);
            if next == eos {
                break;
            }
        }
        Ok(tokens)
    }
}

/// Look up a language id tolerating both `"en"` and
/// `"<|en|>"` key formats in the same map.
fn lookup_lang_id(
    map: &Option<std::collections::HashMap<String, i64>>,
    lang: &str,
) -> Option<i64> {
    let map = map.as_ref()?;
    if let Some(&id) = map.get(lang) {
        return Some(id);
    }
    let piped = format!("<|{lang}|>");
    if let Some(&id) = map.get(&piped) {
        return Some(id);
    }
    None
}

// ── Mel spectrogram (rustfft-based) ────────────────────────

/// Compute the log-mel spectrogram matching Whisper's
/// reference feature extraction:
/// - Hann window
/// - STFT with `n_fft`-point FFT, hop `hop_length`
/// - Magnitude → mel filterbank projection
/// - `log10(clamp(x, min=1e-10))` + normalize to
///   `[max-8, max]` then divide by 4.0
///
/// Output shape: `[n_mels, n_frames]`.
fn compute_log_mel(
    samples: &[f32],
    n_fft: usize,
    hop_length: usize,
    n_mels: usize,
    n_frames: usize,
    mel_filters: &[Vec<f32>],
) -> ndarray::Array2<f32> {
    use rustfft::num_complex::Complex32;
    use rustfft::FftPlanner;

    // Reflect-pad by n_fft/2 on each side (matches librosa
    // center=True behavior Whisper's exporter uses).
    let pad = n_fft / 2;
    let mut padded = Vec::with_capacity(samples.len() + 2 * pad);
    for i in (0..pad).rev() {
        padded.push(*samples.get(i).unwrap_or(&0.0));
    }
    padded.extend_from_slice(samples);
    for i in 0..pad {
        let idx = samples.len().saturating_sub(2 + i);
        padded.push(*samples.get(idx).unwrap_or(&0.0));
    }

    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(n_fft);

    let hann: Vec<f32> = (0..n_fft)
        .map(|i| {
            let x = std::f32::consts::PI * (i as f32) / (n_fft as f32 - 1.0);
            0.5 * (1.0 - (2.0 * x).cos())
        })
        .collect();

    let n_bins = n_fft / 2 + 1;
    let mut out = ndarray::Array2::<f32>::zeros((n_mels, n_frames));
    let mut buf = vec![Complex32::new(0.0, 0.0); n_fft];

    for frame in 0..n_frames {
        let start = frame * hop_length;
        for i in 0..n_fft {
            let s = *padded.get(start + i).unwrap_or(&0.0);
            buf[i] = Complex32::new(s * hann[i], 0.0);
        }
        fft.process(&mut buf);
        // Magnitude^2 for the first n_bins.
        let mag2: Vec<f32> = buf[..n_bins].iter().map(|c| c.re * c.re + c.im * c.im).collect();
        // Project through mel filterbank.
        for (m, filter) in mel_filters.iter().enumerate().take(n_mels) {
            let mut sum = 0.0f32;
            for (b, &val) in filter.iter().enumerate().take(n_bins) {
                sum += val * mag2[b];
            }
            out[[m, frame]] = sum;
        }
    }

    // Log + normalize (Whisper reference).
    let clamp_min = 1e-10f32;
    for v in out.iter_mut() {
        *v = v.max(clamp_min).log10();
    }
    let max = out.iter().copied().fold(f32::MIN, f32::max);
    let floor = max - 8.0;
    for v in out.iter_mut() {
        *v = (v.max(floor) + 4.0) / 4.0;
    }
    out
}

/// Build the mel filterbank the Whisper reference exports
/// use — slaney-normalized triangular filters spanning
/// [0, sample_rate/2] Hz in mel space.
fn build_mel_filterbank(n_mels: usize, n_fft: usize, sample_rate: f32) -> Vec<Vec<f32>> {
    let n_bins = n_fft / 2 + 1;
    // Whisper uses HTK-style mel scale.
    let min_mel = 0.0f32;
    let max_mel = hz_to_mel(sample_rate / 2.0);
    let mel_points: Vec<f32> = (0..n_mels + 2)
        .map(|i| min_mel + (max_mel - min_mel) * (i as f32) / (n_mels as f32 + 1.0))
        .collect();
    let hz_points: Vec<f32> = mel_points.iter().map(|&m| mel_to_hz(m)).collect();
    let bin_freqs: Vec<f32> = (0..n_bins)
        .map(|b| b as f32 * sample_rate / n_fft as f32)
        .collect();

    let mut filters = vec![vec![0.0f32; n_bins]; n_mels];
    for m in 0..n_mels {
        let lo = hz_points[m];
        let mid = hz_points[m + 1];
        let hi = hz_points[m + 2];
        for (b, &f) in bin_freqs.iter().enumerate() {
            let v = if f < lo || f > hi {
                0.0
            } else if f < mid {
                (f - lo) / (mid - lo)
            } else {
                (hi - f) / (hi - mid)
            };
            // Slaney normalization: 2 / (hi - lo) — matches
            // librosa's default that Whisper's reference
            // extractor uses.
            let norm = 2.0 / (hi - lo);
            filters[m][b] = v * norm;
        }
    }
    filters
}

fn hz_to_mel(hz: f32) -> f32 {
    2595.0 * (1.0 + hz / 700.0).log10()
}
fn mel_to_hz(mel: f32) -> f32 {
    700.0 * (10f32.powf(mel / 2595.0) - 1.0)
}

// ── Helpers ────────────────────────────────────────────────

fn expect_file(dir: &Path, name: &'static str) -> Result<PathBuf, WhisperOrtError> {
    let p = dir.join(name);
    if !p.is_file() {
        return Err(WhisperOrtError::ModelLayout {
            expected: name,
            dir: dir.to_path_buf(),
        });
    }
    Ok(p)
}

fn pcm16_bytes_to_f32(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(2)
        .map(|c| {
            let i = i16::from_le_bytes([c[0], c[1]]);
            (i as f32) / (i16::MAX as f32)
        })
        .collect()
}

// ── Unit tests ─────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mel_scale_round_trips() {
        for hz in [100.0f32, 440.0, 1000.0, 8000.0] {
            let mel = hz_to_mel(hz);
            let back = mel_to_hz(mel);
            assert!((back - hz).abs() < 0.5, "hz={hz} mel={mel} back={back}");
        }
    }

    #[test]
    fn mel_filterbank_dims_match_config() {
        let filters = build_mel_filterbank(80, 400, 16_000.0);
        assert_eq!(filters.len(), 80);
        // n_bins = n_fft/2 + 1
        assert_eq!(filters[0].len(), 201);
        // Every filter should peak somewhere in-band.
        for (i, f) in filters.iter().enumerate() {
            let peak = f.iter().copied().fold(f32::MIN, f32::max);
            assert!(peak > 0.0, "filter {i} is all zero — bad centering");
        }
    }

    #[test]
    fn preprocessor_frames_per_chunk_matches_whisper_canonical() {
        let cfg = PreprocessorConfig {
            sampling_rate: 16_000,
            n_fft: 400,
            hop_length: 160,
            feature_size: 80,
            chunk_length: 30,
        };
        assert_eq!(cfg.expected_mel_frames(), 3000);
    }

    #[test]
    fn pcm16_bytes_round_trip_via_normalized_f32() {
        let bytes = [0x00u8, 0x00, 0xff, 0x7f, 0x00, 0x80];
        let f = pcm16_bytes_to_f32(&bytes);
        assert_eq!(f[0], 0.0);
        assert!((f[1] - 0.99997).abs() < 1e-3);
        assert!((f[2] + 1.0).abs() < 1e-3);
    }

    #[test]
    fn compute_log_mel_produces_correct_shape() {
        // 1 second of silence at 16 kHz — 16000 samples.
        // Expected output shape [80, 101] with stride 160.
        // (Whisper's actual pipeline pads to 30s before
        // this; this test just proves the FFT-loop shape.)
        let samples = vec![0.0f32; 16_000];
        let filters = build_mel_filterbank(80, 400, 16_000.0);
        let mel = compute_log_mel(&samples, 400, 160, 80, 101, &filters);
        assert_eq!(mel.dim(), (80, 101));
    }
}
