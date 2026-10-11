//! Silero VAD backend for cognition's `VadDetectorFactory`.
//!
//! # Model
//!
//! Silero VAD is an ONNX model (~1.5 MB) that takes a fixed-
//! size window of PCM16 audio + a 2×1×128 LSTM state tensor,
//! outputs a speech-probability + updated state. Windows:
//!
//! - 16 kHz: 512 samples per call (32 ms)
//! - 8 kHz:  256 samples per call (32 ms)
//!
//! The realtime driver hands us whatever comes off the
//! wire, which typically arrives in variable-sized chunks
//! from an audio-buffer.append event. We buffer PCM16 bytes
//! into the model's window size and emit one decision per
//! window; multiple windows in one `analyze()` call collapse
//! into the highest-severity transition observed
//! (SpeechStarted / SpeechEnded win over Continue).
//!
//! # Hysteresis
//!
//! [`VadConfig::threshold`] gates the raw speech-probability
//! (default 0.5). Speech is considered ongoing while any
//! sub-window exceeds threshold; SpeechEnded fires only
//! after [`VadConfig::silence_duration_ms`] of continuous
//! sub-threshold windows (default 500 ms). Matches
//! silero-vad-py's `VADIterator` semantics.
//!
//! # Where to get the model
//!
//! https://github.com/snakers4/silero-vad — grab
//! `src/silero_vad/data/silero_vad.onnx`. Model file path is
//! passed to [`SileroVadFactory::from_file`]; the factory
//! caches an `ort::Session` per instance and mints per-realtime-
//! session detectors that share the session read-only.
//!
//! # Sample-rate handling
//!
//! Silero supports 8 kHz + 16 kHz natively. Cognition
//! realtime defaults to pcm16 at 24 kHz — for 24 kHz input
//! we downsample 3:2 by decimation to feed the 16 kHz model.
//! A follow-on could integrate proper polyphase resampling;
//! decimation is fine for VAD purposes (the model is
//! energy-envelope-sensitive, not phase-sensitive).

use std::sync::Arc;

use cognition_audio::{VadConfig, VadDecision, VadDetector, VadDetectorFactory};
use ort::session::Session;
use ort::value::Value;
use thiserror::Error;

// ── Errors ─────────────────────────────────────────────────

#[derive(Debug, Error)]
pub enum SileroError {
    #[error("ort: {0}")]
    Ort(#[from] ort::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid model shape: {0}")]
    ModelShape(String),
}

// ── Factory ────────────────────────────────────────────────

/// Silero VAD detector factory. Loads the ONNX model once at
/// construction; mints per-realtime-session detectors on
/// demand — each carries its own LSTM state so parallel
/// realtime connections don't interfere.
#[derive(Debug)]
pub struct SileroVadFactory {
    session: Arc<std::sync::Mutex<Session>>,
}

impl SileroVadFactory {
    /// Load `silero_vad.onnx` from disk.
    pub fn from_file(path: impl AsRef<std::path::Path>) -> Result<Self, SileroError> {
        let session = Session::builder()?.commit_from_file(path.as_ref())?;
        Ok(Self {
            session: Arc::new(std::sync::Mutex::new(session)),
        })
    }

    /// Load from an in-memory ONNX blob. Useful for embedding
    /// the model bytes into a binary via `include_bytes!`.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SileroError> {
        let session = Session::builder()?.commit_from_memory(bytes)?;
        Ok(Self {
            session: Arc::new(std::sync::Mutex::new(session)),
        })
    }
}

impl VadDetectorFactory for SileroVadFactory {
    fn new_detector(&self, config: &VadConfig) -> Box<dyn VadDetector> {
        // Silero natively speaks 8 kHz + 16 kHz. If the
        // session's declared rate is one of those we pass
        // frames straight through; otherwise we downsample
        // via decimation. 24 kHz → 16 kHz via 3-take-2
        // decimation is the OpenAI realtime pcm16 default
        // path.
        let (model_rate, chunk_samples) = match config.sample_rate_hz {
            8_000 => (8_000, 256),
            16_000 => (16_000, 512),
            _ => (16_000, 512),
        };
        Box::new(SileroVadInstance {
            session: Arc::clone(&self.session),
            input_rate_hz: config.sample_rate_hz,
            model_rate_hz: model_rate,
            chunk_samples,
            state: vec![0.0f32; 2 * 1 * 128],
            leftover: Vec::new(),
            threshold: config.threshold.unwrap_or(0.5),
            silence_needed_ms: config.silence_duration_ms.unwrap_or(500),
            silence_ms_since_speech: 0,
            speaking: false,
        })
    }
}

// ── Per-session detector ───────────────────────────────────

struct SileroVadInstance {
    session: Arc<std::sync::Mutex<Session>>,
    input_rate_hz: u32,
    model_rate_hz: u32,
    chunk_samples: usize,
    /// Silero's LSTM state — carried across `analyze` calls.
    state: Vec<f32>,
    /// PCM16 bytes not yet aligned to a model window.
    leftover: Vec<u8>,
    threshold: f32,
    silence_needed_ms: u32,
    silence_ms_since_speech: u32,
    speaking: bool,
}

impl std::fmt::Debug for SileroVadInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SileroVadInstance")
            .field("input_rate_hz", &self.input_rate_hz)
            .field("model_rate_hz", &self.model_rate_hz)
            .field("chunk_samples", &self.chunk_samples)
            .field("threshold", &self.threshold)
            .field("silence_needed_ms", &self.silence_needed_ms)
            .field("speaking", &self.speaking)
            .finish()
    }
}

impl VadDetector for SileroVadInstance {
    fn analyze(&mut self, frame: &[u8]) -> VadDecision {
        // Append to the leftover buffer and process as many
        // complete model windows as we can. Return the most
        // significant transition observed across sub-windows
        // — SpeechStarted / SpeechEnded outrank Continue.
        self.leftover.extend_from_slice(frame);
        let window_bytes = self.chunk_samples * 2 /* pcm16 */;
        let mut aggregated = VadDecision::Continue;
        while self.leftover.len() >= window_bytes {
            // Split into owned pieces to release the
            // immutable borrow before calling &mut self
            // methods.
            let window: Vec<u8> = self.leftover.drain(..window_bytes).collect();
            let samples = pcm16_to_f32_normalized(&window);
            let resampled = if self.input_rate_hz == self.model_rate_hz {
                samples
            } else {
                downsample_decimate(&samples, self.input_rate_hz, self.model_rate_hz)
            };
            // If downsampling changed the length away from the
            // model's expected chunk size, pad or truncate to
            // match. Model is strict about input tensor shape.
            let target = self.chunk_samples;
            let normalized = if resampled.len() == target {
                resampled
            } else if resampled.len() > target {
                resampled[..target].to_vec()
            } else {
                let mut p = resampled;
                p.resize(target, 0.0);
                p
            };
            let prob = self.run_model(&normalized).unwrap_or(0.0);
            let per_window_ms = (target as u64 * 1000 / self.model_rate_hz as u64) as u32;
            let this_decision = self.observe_prob(prob, per_window_ms);
            aggregated = escalate(aggregated, this_decision);
        }
        aggregated
    }
}

impl SileroVadInstance {
    fn run_model(&mut self, samples: &[f32]) -> Result<f32, SileroError> {
        let mut sess = self.session.lock().expect("silero session poisoned");
        // Silero's inputs (v4/v5 unified export):
        //   input : [batch=1, samples]  f32
        //   state : [2, batch=1, 128]   f32   (LSTM h+c stacked)
        //   sr    : []                  i64   (sample rate)
        let input_arr = ndarray::Array2::<f32>::from_shape_vec((1, samples.len()), samples.to_vec())
            .map_err(|e| SileroError::ModelShape(format!("input reshape: {e}")))?;
        let state_arr = ndarray::Array3::<f32>::from_shape_vec((2, 1, 128), self.state.clone())
            .map_err(|e| SileroError::ModelShape(format!("state reshape: {e}")))?;
        let sr_arr = ndarray::Array1::<i64>::from_vec(vec![self.model_rate_hz as i64]);
        let outputs = sess.run(ort::inputs![
            "input" => Value::from_array(input_arr)?,
            "state" => Value::from_array(state_arr)?,
            "sr" => Value::from_array(sr_arr)?,
        ])?;
        // Output 0: [1, 1] speech probability. Output 1:
        // updated [2, 1, 128] LSTM state.
        let (_, prob_slice) = outputs["output"].try_extract_tensor::<f32>()?;
        let prob = *prob_slice.first().unwrap_or(&0.0);
        let (_, state_slice) = outputs["stateN"].try_extract_tensor::<f32>()?;
        // Copy new state back into our carrier.
        if state_slice.len() == self.state.len() {
            self.state.copy_from_slice(state_slice);
        }
        Ok(prob)
    }

    fn observe_prob(&mut self, prob: f32, elapsed_ms: u32) -> VadDecision {
        let above = prob >= self.threshold;
        if above {
            self.silence_ms_since_speech = 0;
            if !self.speaking {
                self.speaking = true;
                return VadDecision::SpeechStarted;
            }
            VadDecision::Continue
        } else if self.speaking {
            self.silence_ms_since_speech = self.silence_ms_since_speech.saturating_add(elapsed_ms);
            if self.silence_ms_since_speech >= self.silence_needed_ms {
                self.speaking = false;
                self.silence_ms_since_speech = 0;
                return VadDecision::SpeechEnded;
            }
            VadDecision::Continue
        } else {
            VadDecision::Continue
        }
    }
}

fn escalate(a: VadDecision, b: VadDecision) -> VadDecision {
    // Prefer transitions over Continue; if both are
    // transitions the later one wins (last observed
    // sub-window carries the current state).
    match (a, b) {
        (_, VadDecision::SpeechStarted) => VadDecision::SpeechStarted,
        (_, VadDecision::SpeechEnded) => VadDecision::SpeechEnded,
        (VadDecision::SpeechStarted, _) => VadDecision::SpeechStarted,
        (VadDecision::SpeechEnded, _) => VadDecision::SpeechEnded,
        _ => VadDecision::Continue,
    }
}

// ── PCM helpers ────────────────────────────────────────────

/// Convert little-endian PCM16 to normalized f32 (-1.0..1.0).
fn pcm16_to_f32_normalized(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(2)
        .map(|c| {
            let i = i16::from_le_bytes([c[0], c[1]]);
            (i as f32) / (i16::MAX as f32)
        })
        .collect()
}

/// Simple decimation resampler. Not the most accurate — it
/// aliases high frequencies — but VAD is energy-envelope-
/// sensitive, not phase-sensitive, so decimation is fine.
/// For proper resampling swap in a polyphase filter later.
fn downsample_decimate(samples: &[f32], from_hz: u32, to_hz: u32) -> Vec<f32> {
    if from_hz == to_hz {
        return samples.to_vec();
    }
    if to_hz == 0 || from_hz < to_hz {
        // Upsampling not supported by decimation — punt
        // and let the caller pad; VAD tolerates zero-padded
        // trailing samples.
        return samples.to_vec();
    }
    let ratio = from_hz as f64 / to_hz as f64;
    let out_len = (samples.len() as f64 / ratio) as usize;
    (0..out_len)
        .map(|i| {
            let src_idx = (i as f64 * ratio) as usize;
            samples.get(src_idx).copied().unwrap_or(0.0)
        })
        .collect()
}

#[cfg(test)]
mod pcm_tests {
    use super::*;

    #[test]
    fn pcm16_normalizes_symmetric_around_zero() {
        let bytes = [0x00, 0x00, 0xff, 0x7f, 0x00, 0x80];
        let out = pcm16_to_f32_normalized(&bytes);
        assert_eq!(out[0], 0.0);
        assert!((out[1] - 0.99997).abs() < 1e-3, "max i16 → ~1.0: {}", out[1]);
        assert!((out[2] + 1.0).abs() < 1e-3, "min i16 → ~-1.0: {}", out[2]);
    }

    #[test]
    fn decimate_3_to_2_reduces_length_by_ratio() {
        let v: Vec<f32> = (0..300).map(|i| i as f32).collect();
        let out = downsample_decimate(&v, 24_000, 16_000);
        // 300 samples × 16000 / 24000 = 200.
        assert_eq!(out.len(), 200);
        assert_eq!(out[0], 0.0);
        // First non-zero sample after decimation should be at
        // src_idx = (1 * 24000/16000) = 1.5 → 1.
        assert_eq!(out[1], 1.0);
    }

    #[test]
    fn escalate_prefers_transitions_over_continue() {
        assert!(matches!(
            escalate(VadDecision::Continue, VadDecision::SpeechStarted),
            VadDecision::SpeechStarted
        ));
        assert!(matches!(
            escalate(VadDecision::SpeechEnded, VadDecision::Continue),
            VadDecision::SpeechEnded
        ));
    }
}
