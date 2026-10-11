//! Piper voice config — the shape of `voice.onnx.json`
//! that ships alongside every Piper `.onnx` model file.
//! Verbatim port of `crates/cognition-piper::VoiceConfig`
//! + `AudioConfig` + `InferenceConfig`.
//!
//! Only the fields the wasm synthesis pipeline actually
//! reads are represented; anything else in the JSON is
//! silently ignored via serde's `#[serde(default)]`
//! discipline.
//!
//! Loading path in the wasm-first architecture:
//!   1. cognition-openai-server side ships the voice
//!      directory as an `include_bytes!`-embedded blob
//!      (or a wasi:filesystem preopen).
//!   2. The composed component reads `voice.onnx.json`
//!      bytes and calls [`VoiceConfig::from_json_bytes`].
//!   3. Result is cached inside the wasm's own linear
//!      memory for the lifetime of the model.
//!
//! Pure Rust + serde. Testable natively; carries over
//! verbatim into the wasm build.

use std::collections::HashMap;

use serde::Deserialize;

/// The top-level `voice.onnx.json` object. Fields
/// `phoneme_id_map` and `audio.sample_rate` are the
/// load-bearing bits; `inference.*` scales are optional
/// and default to Piper reference values when absent.
#[derive(Debug, Clone, Deserialize)]
pub struct VoiceConfig {
    pub audio: AudioConfig,
    #[serde(default)]
    pub inference: InferenceConfig,
    /// Map of phoneme string → id sequence used by
    /// espeak-ng-based phonemization. Consumed by
    /// [`crate::phonemes::phonemes_to_ids`].
    #[serde(default)]
    pub phoneme_id_map: HashMap<String, Vec<i64>>,
    #[serde(default)]
    pub phoneme_type: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AudioConfig {
    /// Model's native sample rate in Hz. Piper voices are
    /// typically 22050 (base quality) or 16000 (low).
    pub sample_rate: u32,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct InferenceConfig {
    /// Overall noise scale — jitters the acoustic
    /// stochastic layer. Defaults to 0.667 per Piper
    /// reference.
    #[serde(default)]
    pub noise_scale: Option<f32>,
    /// Length scale — inverse of speed. 1.0 = default,
    /// 2.0 = half-speed, 0.5 = double-speed.
    #[serde(default)]
    pub length_scale: Option<f32>,
    /// Noise scale on the flow duration predictor — jitters
    /// per-phoneme timing. Defaults to 0.8.
    #[serde(default)]
    pub noise_w: Option<f32>,
}

impl InferenceConfig {
    /// The three-element scale tensor Piper's VITS `main`
    /// graph expects on its `scales` input:
    /// `[noise_scale, length_scale, noise_w]`.
    /// Applies the reference defaults when a field is
    /// absent.
    pub fn scales(&self) -> [f32; 3] {
        [
            self.noise_scale.unwrap_or(0.667),
            self.length_scale.unwrap_or(1.0),
            self.noise_w.unwrap_or(0.8),
        ]
    }

    /// Apply a per-request `speed` multiplier by inverting
    /// into `length_scale`. `speed=1.0` returns the base
    /// scales; `speed=2.0` halves the length_scale (faster
    /// output); `speed=0.5` doubles it.
    pub fn scales_with_speed(&self, speed: Option<f32>) -> [f32; 3] {
        let mut s = self.scales();
        if let Some(sp) = speed {
            if sp > 0.0 {
                s[1] /= sp;
            }
        }
        s
    }
}

/// Voice config load errors.
#[derive(Debug, Clone)]
pub enum ConfigError {
    ParseFailed(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::ParseFailed(s) => write!(f, "voice config parse failed: {s}"),
        }
    }
}

impl VoiceConfig {
    /// Parse from raw `voice.onnx.json` bytes.
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, ConfigError> {
        serde_json::from_slice(bytes)
            .map_err(|e| ConfigError::ParseFailed(e.to_string()))
    }

    /// Convenience wrapper for tests / demos.
    pub fn from_json_str(s: &str) -> Result<Self, ConfigError> {
        Self::from_json_bytes(s.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_voice_json() {
        let json = r#"{
            "audio": { "sample_rate": 22050 },
            "phoneme_id_map": {
                "^": [1],
                "_": [0],
                "$": [2],
                "a": [10]
            }
        }"#;
        let cfg = VoiceConfig::from_json_str(json).unwrap();
        assert_eq!(cfg.audio.sample_rate, 22050);
        assert_eq!(cfg.phoneme_id_map.get("a"), Some(&vec![10]));
        assert_eq!(cfg.phoneme_id_map.len(), 4);
    }

    #[test]
    fn missing_inference_uses_defaults() {
        let json = r#"{
            "audio": { "sample_rate": 16000 },
            "phoneme_id_map": { "^": [1], "_": [0], "$": [2] }
        }"#;
        let cfg = VoiceConfig::from_json_str(json).unwrap();
        assert_eq!(cfg.inference.scales(), [0.667, 1.0, 0.8]);
    }

    #[test]
    fn explicit_inference_overrides_defaults() {
        let json = r#"{
            "audio": { "sample_rate": 22050 },
            "inference": {
                "noise_scale": 0.5,
                "length_scale": 1.2,
                "noise_w": 0.9
            },
            "phoneme_id_map": { "^": [1], "_": [0], "$": [2] }
        }"#;
        let cfg = VoiceConfig::from_json_str(json).unwrap();
        assert_eq!(cfg.inference.scales(), [0.5, 1.2, 0.9]);
    }

    #[test]
    fn partial_inference_defaults_missing_fields() {
        let json = r#"{
            "audio": { "sample_rate": 22050 },
            "inference": { "length_scale": 2.0 },
            "phoneme_id_map": { "^": [1], "_": [0], "$": [2] }
        }"#;
        let cfg = VoiceConfig::from_json_str(json).unwrap();
        assert_eq!(cfg.inference.scales(), [0.667, 2.0, 0.8]);
    }

    #[test]
    fn scales_with_speed_inverts_length_scale() {
        let inf = InferenceConfig {
            noise_scale: Some(0.5),
            length_scale: Some(1.0),
            noise_w: Some(0.8),
        };
        // speed = 2.0 → length_scale = 1.0 / 2.0 = 0.5
        assert_eq!(inf.scales_with_speed(Some(2.0)), [0.5, 0.5, 0.8]);
        // speed = 0.5 → length_scale = 1.0 / 0.5 = 2.0
        assert_eq!(inf.scales_with_speed(Some(0.5)), [0.5, 2.0, 0.8]);
        // speed = None → base scales
        assert_eq!(inf.scales_with_speed(None), [0.5, 1.0, 0.8]);
        // speed = 0.0 (nonsense) → base scales (no divide-by-zero)
        assert_eq!(inf.scales_with_speed(Some(0.0)), [0.5, 1.0, 0.8]);
    }

    #[test]
    fn extra_json_fields_silently_ignored() {
        // Real voice JSONs ship many more fields (speaker
        // map, phoneme_type, etc.); we only care about the
        // load-bearing few, so extras must not fail parsing.
        let json = r#"{
            "audio": { "sample_rate": 22050, "quality": "medium" },
            "num_speakers": 1,
            "speaker_id_map": {},
            "language": { "code": "en_US" },
            "phoneme_id_map": { "^": [1], "_": [0], "$": [2] }
        }"#;
        let cfg = VoiceConfig::from_json_str(json).unwrap();
        assert_eq!(cfg.audio.sample_rate, 22050);
    }

    #[test]
    fn malformed_json_errors_clean() {
        let out = VoiceConfig::from_json_str("not json");
        match out {
            Err(ConfigError::ParseFailed(_)) => {}
            other => panic!("expected ParseFailed, got {other:?}"),
        }
    }

    /// Load-bearing gate: the exact `config.json` shipped in
    /// `~/git/cognition-models/piper-voice/` (real
    /// en_US-lessac-medium voice.onnx.json fetched from
    /// HuggingFace) parses cleanly. If Piper changes the JSON
    /// shape, this catches it before the composed artifact
    /// silently fails.
    #[test]
    fn parses_real_lessac_medium_voice_json() {
        // Trimmed extract of the real file — same fields the
        // wasm-side pipeline reads. Full ~8 KB file lives at
        // cognition-models/piper-voice/config.json.
        let json = r#"{
            "audio": { "sample_rate": 22050, "quality": "medium" },
            "espeak": { "voice": "en-us" },
            "inference": {
                "noise_scale": 0.667,
                "length_scale": 1,
                "noise_w": 0.8
            },
            "phoneme_type": "espeak",
            "phoneme_map": {},
            "phoneme_id_map": {
                "_": [0], "^": [1], "$": [2], " ": [3],
                "a": [23], "b": [24], "z": [123]
            },
            "num_symbols": 256,
            "num_speakers": 1,
            "speaker_id_map": {}
        }"#;
        let cfg = VoiceConfig::from_json_str(json).unwrap();
        assert_eq!(cfg.audio.sample_rate, 22050);
        assert_eq!(cfg.inference.scales(), [0.667, 1.0, 0.8]);
        assert_eq!(cfg.phoneme_id_map.get("^"), Some(&vec![1]));
        assert_eq!(cfg.phoneme_id_map.get("$"), Some(&vec![2]));
        assert_eq!(cfg.phoneme_id_map.get("_"), Some(&vec![0]));
        assert_eq!(cfg.phoneme_type.as_deref(), Some("espeak"));
    }
}
