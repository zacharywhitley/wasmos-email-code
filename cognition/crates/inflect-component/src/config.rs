// Parses Inflect's config.json down to the subset the semantic component
// actually consumes. Every other field in the file — filter_length,
// hop_length, resblock_dilation_sizes, upsample_rates, and so on — belongs
// to the ONNX graphs and stays hidden behind the inference-provider seam
// (see docs/milestone-2-decomposition.md §4 and docs/milestone-4-plan.md
// §8.3).
//
// Keeping the public struct flat means callers don't have to know about
// the nested `data` / `model` grouping the JSON happens to use, and it
// keeps `micro`-style configs (which may reshape the tree) free to move.

use serde::Deserialize;

/// Model-config fields the semantic pipeline consumes.
///
/// - `format` — version tag on the file itself. Retained so future
///   revisions of Inflect can be rejected before the pipeline runs. Today's
///   models emit `"inflect_v2_inference_config_v1"`.
/// - `sample_rate` — the audio sample rate the model produces. Stamped on
///   every `Audio` returned by `synthesize()` and used by `audio::fade`
///   for its second-to-frame conversions.
/// - `add_blank` — gates [`crate::text::symbols::add_blank_interspersal`],
///   the PAD interleave the tokenizer applies before the encoder.
/// - `inter_channels` — the latent-tensor width [`crate::audio::zp::build_zp`]
///   uses to size `z_p` between the encoder and decoder graphs.
/// - `use_sdp` — whether the encoder ONNX declares an optional
///   `noise_scale_w` input. False for `nano`, likely true for `micro`.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelConfig {
    pub format: String,
    pub sample_rate: u32,
    pub add_blank: bool,
    pub inter_channels: u32,
    pub use_sdp: bool,
}

/// Failure modes for [`ModelConfig::from_json`].
#[derive(Debug)]
pub enum ConfigError {
    /// The bytes were not valid JSON, or the JSON was missing one of the
    /// required fields / had the wrong type in one of them.
    Json(serde_json::Error),
}

impl core::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ConfigError::Json(e) => write!(f, "invalid config json: {e}"),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConfigError::Json(e) => Some(e),
        }
    }
}

impl From<serde_json::Error> for ConfigError {
    fn from(e: serde_json::Error) -> Self {
        ConfigError::Json(e)
    }
}

impl ModelConfig {
    /// Parses the bytes of a config.json file and pulls out the fields the
    /// semantic component needs.
    pub fn from_json(bytes: &[u8]) -> Result<ModelConfig, ConfigError> {
        let raw: RawConfig = serde_json::from_slice(bytes)?;
        Ok(ModelConfig {
            format: raw.format,
            sample_rate: raw.data.sampling_rate,
            add_blank: raw.data.add_blank,
            inter_channels: raw.model.inter_channels,
            use_sdp: raw.model.use_sdp,
        })
    }
}

// Private deserialization surface. Kept nested so the public API doesn't
// leak Inflect's `data` / `model` grouping and stays free to accept other
// shapes if a future model reorganizes the file.
#[derive(Deserialize)]
struct RawConfig {
    format: String,
    data: RawData,
    model: RawModel,
}

#[derive(Deserialize)]
struct RawData {
    sampling_rate: u32,
    add_blank: bool,
}

#[derive(Deserialize)]
struct RawModel {
    inter_channels: u32,
    use_sdp: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verbatim copy of inference-nodejs/models/nano/config.json. Embedded
    // as a &str rather than include_str!'d from a sibling checkout so this
    // crate compiles standalone from any clone of cognition.
    const NANO_CONFIG: &str = r#"{
  "format": "inflect_v2_inference_config_v1",
  "train": {
    "segment_size": 16384
  },
  "data": {
    "text_cleaners": [],
    "max_wav_value": 32768.0,
    "sampling_rate": 24000,
    "filter_length": 1024,
    "hop_length": 256,
    "win_length": 1024,
    "n_mel_channels": 80,
    "mel_fmin": 0.0,
    "mel_fmax": 12000.0,
    "add_blank": true,
    "n_speakers": 0,
    "cleaned_text": true
  },
  "model": {
    "inter_channels": 128,
    "hidden_channels": 72,
    "filter_channels": 384,
    "n_heads": 2,
    "n_layers": 3,
    "kernel_size": 3,
    "p_dropout": 0.1,
    "resblock": "1",
    "resblock_kernel_sizes": [
      3,
      7,
      11
    ],
    "resblock_dilation_sizes": [
      [
        1,
        3,
        5
      ],
      [
        1,
        3,
        5
      ],
      [
        1,
        3,
        5
      ]
    ],
    "upsample_rates": [
      8,
      8,
      2,
      2
    ],
    "upsample_initial_channel": 192,
    "upsample_kernel_sizes": [
      16,
      16,
      4,
      4
    ],
    "n_layers_q": 2,
    "use_spectral_norm": false,
    "use_sdp": false,
    "inference_only": true
  }
}
"#;

    #[test]
    fn parses_the_nano_config() {
        let cfg = ModelConfig::from_json(NANO_CONFIG.as_bytes()).unwrap();
        assert_eq!(
            cfg,
            ModelConfig {
                format: "inflect_v2_inference_config_v1".to_string(),
                sample_rate: 24000,
                add_blank: true,
                inter_channels: 128,
                use_sdp: false,
            }
        );
    }

    #[test]
    fn malformed_json_is_reported() {
        let err = ModelConfig::from_json(b"{ this is not json").unwrap_err();
        let ConfigError::Json(inner) = err;
        // Trailing whitespace / message wording isn't load-bearing, just
        // confirm we surfaced a serde_json error at all.
        assert!(!inner.to_string().is_empty());
    }

    #[test]
    fn missing_required_field_is_reported() {
        // Same shape as nano but with `model.inter_channels` removed.
        // serde should refuse this rather than silently defaulting.
        let bad = r#"{
            "format": "inflect_v2_inference_config_v1",
            "data": { "sampling_rate": 24000, "add_blank": true },
            "model": { "use_sdp": false }
        }"#;
        let err = ModelConfig::from_json(bad.as_bytes()).unwrap_err();
        let ConfigError::Json(inner) = err;
        assert!(
            inner.to_string().contains("inter_channels"),
            "expected the missing-field error to name inter_channels, got: {inner}",
        );
    }
}
