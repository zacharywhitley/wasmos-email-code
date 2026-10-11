//! Log-mel spectrogram — verbatim port of
//! `cognition-whisper-ort::{compute_log_mel, build_mel_filterbank,
//! hz_to_mel, mel_to_hz}` (task #790).
//!
//! Whisper's reference feature extraction:
//! 1. Reflect-pad by `n_fft/2` on each side (matches librosa
//!    `center=True`).
//! 2. Hann window × n_fft-point FFT with hop `hop_length`.
//! 3. Magnitude² → HTK-mel filterbank projection with Slaney
//!    normalization (`2 / (hi - lo)`).
//! 4. `log10(clamp(x, min=1e-10))`, then normalize to
//!    `[max-8, max]` and divide by 4 to land in `[-1, 1]`.
//!
//! Output shape: `[n_mels, n_frames]` flattened row-major
//! (mel index major, frame index minor).  Native code used
//! `ndarray::Array2`; we return `Vec<f32>` + explicit shape
//! because the WIT inference seam passes flat tensors and
//! pulling ndarray into a wasi-p2 component is unnecessary
//! overhead.
//!
//! Kept pure-Rust + testable natively.  When slice 3c
//! (`#791`) wires Guest::transcribe, this module's public
//! surface becomes the input builder for the encoder pass.

use alloc::vec::Vec;
use core::f32::consts::PI;

use rustfft::num_complex::Complex32;
use rustfft::FftPlanner;

extern crate alloc;

/// Whisper preprocessor knobs, mirrors
/// `cognition_whisper_ort::PreprocessorConfig` field-for-field
/// so the port is a copy.  Deserializable from
/// preprocessor_config.json via serde.
#[derive(Debug, Clone, Copy, serde::Deserialize)]
pub struct PreprocessorConfig {
    /// Sampling rate the model was trained on — 16000 for all
    /// canonical whisper-* exports.
    #[serde(default = "default_sampling_rate")]
    pub sampling_rate: u32,
    /// FFT size.  Whisper canonical: 400 (25 ms at 16 kHz).
    #[serde(default = "default_n_fft")]
    pub n_fft: usize,
    /// STFT hop.  Whisper canonical: 160 (10 ms at 16 kHz).
    #[serde(default = "default_hop_length")]
    pub hop_length: usize,
    /// Number of mel bins in the filterbank.  Whisper
    /// canonical: 80.
    #[serde(default = "default_feature_size")]
    pub feature_size: usize,
    /// Padded chunk length in seconds.  Whisper canonical: 30.
    /// Chunks shorter than this get zero-padded; longer get
    /// truncated.
    #[serde(default = "default_chunk_length")]
    pub chunk_length: usize,
}

fn default_sampling_rate() -> u32 { 16_000 }
fn default_n_fft() -> usize { 400 }
fn default_hop_length() -> usize { 160 }
fn default_feature_size() -> usize { 80 }
fn default_chunk_length() -> usize { 30 }

impl Default for PreprocessorConfig {
    fn default() -> Self {
        Self {
            sampling_rate: default_sampling_rate(),
            n_fft: default_n_fft(),
            hop_length: default_hop_length(),
            feature_size: default_feature_size(),
            chunk_length: default_chunk_length(),
        }
    }
}

impl PreprocessorConfig {
    /// Total mel frames per chunk.  Whisper canonical: 3000
    /// (16 000 × 30 / 160).
    pub fn expected_mel_frames(&self) -> usize {
        (self.sampling_rate as usize * self.chunk_length) / self.hop_length
    }
}

/// A precomputed mel spectrogram plus its shape.  The `data`
/// buffer is row-major with mel bin as the outer axis: for
/// `bin b` in `[0, n_mels)` and `frame f` in `[0, n_frames)`,
/// the value lives at `data[b * n_frames + f]`.
///
/// (Matches native ndarray::Array2 `[[b, f]]` element access.
/// The encoder's ONNX expects `[batch=1, feature=n_mels,
/// frames=n_frames]`, so slice 3c prepends the batch dim and
/// hands the flat buffer to inf::invoke.)
pub struct LogMel {
    pub data: Vec<f32>,
    pub n_mels: usize,
    pub n_frames: usize,
}

/// Compute the log-mel spectrogram of `samples` under the
/// given preprocessor config.  Handles padding (short input
/// zero-padded) and truncation (long input truncated to
/// `chunk_length × sampling_rate` samples) internally so
/// callers can hand in whatever they got from the WIT audio
/// record without pre-sizing.
///
/// `mel_filters` must have shape `[n_mels, n_bins]` where
/// `n_bins = n_fft / 2 + 1`.  Reuse across calls — build once
/// via [`build_mel_filterbank`] at recognizer construction.
pub fn compute_log_mel(
    samples: &[f32],
    cfg: &PreprocessorConfig,
    mel_filters: &[Vec<f32>],
) -> LogMel {
    let target_len = cfg.sampling_rate as usize * cfg.chunk_length;
    let n_frames = cfg.expected_mel_frames();
    let n_mels = cfg.feature_size;

    // Pad or truncate to target_len.
    let mut trimmed: Vec<f32> = Vec::with_capacity(target_len);
    trimmed.extend_from_slice(&samples[..samples.len().min(target_len)]);
    if trimmed.len() < target_len {
        trimmed.resize(target_len, 0.0);
    }

    // Reflect-pad by n_fft/2 on each side (librosa center=True
    // shape Whisper's exporter uses).
    let pad = cfg.n_fft / 2;
    let mut padded = Vec::with_capacity(trimmed.len() + 2 * pad);
    for i in (0..pad).rev() {
        padded.push(*trimmed.get(i).unwrap_or(&0.0));
    }
    padded.extend_from_slice(&trimmed);
    for i in 0..pad {
        let idx = trimmed.len().saturating_sub(2 + i);
        padded.push(*trimmed.get(idx).unwrap_or(&0.0));
    }

    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(cfg.n_fft);

    // Precompute the Hann window once — expensive to redo per frame.
    let hann: Vec<f32> = (0..cfg.n_fft)
        .map(|i| {
            let x = PI * (i as f32) / (cfg.n_fft as f32 - 1.0);
            0.5 * (1.0 - (2.0 * x).cos())
        })
        .collect();

    let n_bins = cfg.n_fft / 2 + 1;
    let mut out = alloc::vec![0.0f32; n_mels * n_frames];
    let mut buf = alloc::vec![Complex32::new(0.0, 0.0); cfg.n_fft];

    for frame in 0..n_frames {
        let start = frame * cfg.hop_length;
        for i in 0..cfg.n_fft {
            let s = *padded.get(start + i).unwrap_or(&0.0);
            buf[i] = Complex32::new(s * hann[i], 0.0);
        }
        fft.process(&mut buf);

        // Magnitude² for the first n_bins.
        let mut mag2 = alloc::vec![0.0f32; n_bins];
        for b in 0..n_bins {
            let c = &buf[b];
            mag2[b] = c.re * c.re + c.im * c.im;
        }

        // Project through mel filterbank.
        for m in 0..n_mels {
            let filter = &mel_filters[m];
            let mut sum = 0.0f32;
            for b in 0..n_bins {
                sum += filter[b] * mag2[b];
            }
            out[m * n_frames + frame] = sum;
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

    LogMel {
        data: out,
        n_mels,
        n_frames,
    }
}

/// Build the Slaney-normalized HTK mel filterbank Whisper's
/// reference exports use.  Verbatim port.
pub fn build_mel_filterbank(n_mels: usize, n_fft: usize, sample_rate: f32) -> Vec<Vec<f32>> {
    let n_bins = n_fft / 2 + 1;
    let min_mel = 0.0f32;
    let max_mel = hz_to_mel(sample_rate / 2.0);
    let mel_points: Vec<f32> = (0..n_mels + 2)
        .map(|i| min_mel + (max_mel - min_mel) * (i as f32) / (n_mels as f32 + 1.0))
        .collect();
    let hz_points: Vec<f32> = mel_points.iter().map(|&m| mel_to_hz(m)).collect();
    let bin_freqs: Vec<f32> = (0..n_bins)
        .map(|b| b as f32 * sample_rate / n_fft as f32)
        .collect();

    let mut filters = alloc::vec![alloc::vec![0.0f32; n_bins]; n_mels];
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

pub fn hz_to_mel(hz: f32) -> f32 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

pub fn mel_to_hz(mel: f32) -> f32 {
    700.0 * (10f32.powf(mel / 2595.0) - 1.0)
}

/// Convert little-endian PCM16 bytes to f32 in `[-1.0, 1.0]`.
/// Whisper wants pre-resampled 16 kHz mono; the caller enforces
/// the sample rate + channel count.
pub fn pcm16_bytes_to_f32(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(2)
        .map(|c| {
            let i = i16::from_le_bytes([c[0], c[1]]);
            (i as f32) / (i16::MAX as f32)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preprocessor_config_default_matches_whisper_canonical() {
        let cfg = PreprocessorConfig::default();
        assert_eq!(cfg.sampling_rate, 16_000);
        assert_eq!(cfg.n_fft, 400);
        assert_eq!(cfg.hop_length, 160);
        assert_eq!(cfg.feature_size, 80);
        assert_eq!(cfg.chunk_length, 30);
        // 16000 * 30 / 160 = 3000 — the reference mel-frame
        // count Whisper's encoder expects.
        assert_eq!(cfg.expected_mel_frames(), 3000);
    }

    #[test]
    fn filterbank_shape_matches_canonical() {
        let filters = build_mel_filterbank(80, 400, 16_000.0);
        assert_eq!(filters.len(), 80);
        assert!(filters.iter().all(|row| row.len() == 201));
    }

    #[test]
    fn filterbank_covers_frequency_range() {
        // Every mel bin should have at least one non-zero entry
        // — an all-zero filter would drop signal in that band.
        let filters = build_mel_filterbank(80, 400, 16_000.0);
        for (m, row) in filters.iter().enumerate() {
            let nonzero = row.iter().any(|&v| v > 0.0);
            assert!(nonzero, "mel bin {m} has all-zero filter");
        }
    }

    #[test]
    fn hz_to_mel_round_trip_within_tolerance() {
        // Mel scale is not perfectly reversible in float, but
        // round-trip error should be small enough to trust for
        // filterbank construction.
        for hz in [100.0, 440.0, 1_000.0, 4_000.0, 8_000.0] {
            let mel = hz_to_mel(hz);
            let back = mel_to_hz(mel);
            let rel = (back - hz).abs() / hz;
            assert!(rel < 1e-4, "hz={hz} → mel={mel} → back={back} (rel={rel})");
        }
    }

    #[test]
    fn pcm16_conversion_is_lossless_symmetric() {
        // ±0, ±full-scale round-trip through the [-1, 1] domain.
        let bytes: Vec<u8> = [0i16, 1, -1, i16::MAX, i16::MIN + 1]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let f = pcm16_bytes_to_f32(&bytes);
        assert_eq!(f.len(), 5);
        assert_eq!(f[0], 0.0);
        assert!((f[1] - 1.0 / i16::MAX as f32).abs() < 1e-9);
        assert!((f[2] - -1.0 / i16::MAX as f32).abs() < 1e-9);
        assert!((f[3] - 1.0).abs() < 1e-9);
        // i16::MIN + 1 = -32767; -32767 / 32767 = -1.0
        assert!((f[4] - -1.0).abs() < 1e-9);
    }

    #[test]
    fn compute_log_mel_output_shape_matches_config() {
        // 1 s silence at 16 kHz → 16000 samples.
        // Padded to 30 s = 480 000 samples.  Mel frames = 3000.
        // Feature size = 80.  Output length = 80 * 3000.
        let cfg = PreprocessorConfig::default();
        let filters = build_mel_filterbank(cfg.feature_size, cfg.n_fft, cfg.sampling_rate as f32);
        let samples = alloc::vec![0.0f32; 16_000];
        let mel = compute_log_mel(&samples, &cfg, &filters);
        assert_eq!(mel.n_mels, 80);
        assert_eq!(mel.n_frames, 3000);
        assert_eq!(mel.data.len(), 80 * 3000);
    }

    #[test]
    fn compute_log_mel_normalizes_to_bounded_range() {
        // Post-normalize output should land in ~[0, 1] with
        // (v.max(floor) + 4.0) / 4.0 where floor = max - 8.
        // With max = 0 (say), floor = -8, values ∈ [-4, 0] pre-
        // divide, so ∈ [-1, 1] after divide.  With max = 1,
        // values ∈ [-7 + 4, 1 + 4] / 4 = [-0.75, 1.25].  Broad
        // bound: everything should be within [-2, 2].
        let cfg = PreprocessorConfig::default();
        let filters = build_mel_filterbank(cfg.feature_size, cfg.n_fft, cfg.sampling_rate as f32);
        // 1 s 440 Hz sine
        let n = 16_000usize;
        let sine: Vec<f32> = (0..n)
            .map(|i| (2.0 * PI * 440.0 * (i as f32) / 16_000.0).sin() * 0.5)
            .collect();
        let mel = compute_log_mel(&sine, &cfg, &filters);
        let mn = mel.data.iter().copied().fold(f32::INFINITY, f32::min);
        let mx = mel.data.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!(mn > -2.0 && mx < 2.0, "expected mel ∈ ~[-2,2], got [{mn}, {mx}]");
    }

    #[test]
    fn compute_log_mel_truncates_long_input() {
        // 60 s of samples → should truncate to 30 s worth, output
        // shape unchanged.
        let cfg = PreprocessorConfig::default();
        let filters = build_mel_filterbank(cfg.feature_size, cfg.n_fft, cfg.sampling_rate as f32);
        let samples = alloc::vec![0.5f32; 60 * 16_000];
        let mel = compute_log_mel(&samples, &cfg, &filters);
        assert_eq!(mel.n_frames, 3000);
        assert_eq!(mel.data.len(), 80 * 3000);
    }
}
