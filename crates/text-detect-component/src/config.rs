//! Parse `preprocessor_config.json` from a CRAFT / DBNet /
//! PP-OCR-shaped bundle into the [`PreprocessorConfig`] the
//! [`crate::preprocess`] module consumes.
//!
//! CRAFT bundles don't always ship a `preprocessor_config.json` in
//! the HF-canonical shape — some are exported through
//! transformers.js with a `size` field only, others carry the
//! full DeiT-like format.  The parser is permissive: any field
//! present overrides the family default; anything absent falls
//! back to CRAFT's canonical values (max_side_length=2560,
//! mag_ratio=1.5, VGG-ImageNet mean/std, stride=32).

use serde::Deserialize;

/// Image-preprocessing recipe extracted from HF-style
/// `preprocessor_config.json` (or synthesized from a bare model
/// card).  Field defaults match JaidedAI's CRAFT reference.
#[derive(Debug, Clone, PartialEq)]
pub struct PreprocessorConfig {
    /// Maximum side length after ratio-preserving resize.  If the
    /// source's longer side would exceed this after applying
    /// `mag_ratio`, the resize shrinks.
    pub max_side_length: u32,
    /// Enlargement factor applied to small inputs.  For a source
    /// smaller than `max_side_length`, resize by this factor;
    /// bigger sources get shrunk instead.
    pub mag_ratio: f32,
    /// Per-channel mean subtracted after `pixel / 255`.  Length 3
    /// for RGB.  CRAFT + DBNet use VGG-ImageNet stats.
    pub image_mean: [f32; 3],
    /// Per-channel std divided after mean subtraction.  Length 3
    /// for RGB.
    pub image_std: [f32; 3],
    /// Model's stride factor — the encoder's downsampling ratio.
    /// The padded input dim is rounded up to the nearest multiple
    /// of this.  CRAFT = 32.
    pub stride: u32,
}

impl PreprocessorConfig {
    /// Family-default recipe for CRAFT.  JaidedAI's reference.
    pub const CRAFT_DEFAULT: Self = Self {
        max_side_length: 2560,
        mag_ratio: 1.5,
        image_mean: [0.485, 0.456, 0.406],
        image_std: [0.229, 0.224, 0.225],
        stride: 32,
    };
}

/// Parse `preprocessor_config.json` bytes.  Any absent field
/// falls back to [`PreprocessorConfig::CRAFT_DEFAULT`]'s value.
pub fn parse(bytes: &[u8]) -> Option<PreprocessorConfig> {
    let raw: RawPreprocessor = serde_json::from_slice(bytes).ok()?;
    let image_mean = triple(&raw.image_mean).unwrap_or(PreprocessorConfig::CRAFT_DEFAULT.image_mean);
    let image_std = triple(&raw.image_std).unwrap_or(PreprocessorConfig::CRAFT_DEFAULT.image_std);
    Some(PreprocessorConfig {
        max_side_length: raw
            .max_side_length
            .unwrap_or(PreprocessorConfig::CRAFT_DEFAULT.max_side_length),
        mag_ratio: raw
            .mag_ratio
            .unwrap_or(PreprocessorConfig::CRAFT_DEFAULT.mag_ratio),
        image_mean,
        image_std,
        stride: raw.stride.unwrap_or(PreprocessorConfig::CRAFT_DEFAULT.stride),
    })
}

fn triple(v: &[f32]) -> Option<[f32; 3]> {
    if v.len() == 3 {
        Some([v[0], v[1], v[2]])
    } else if v.len() == 1 {
        Some([v[0], v[0], v[0]])
    } else {
        None
    }
}

#[derive(Deserialize, Default)]
struct RawPreprocessor {
    #[serde(default)]
    max_side_length: Option<u32>,
    #[serde(default)]
    mag_ratio: Option<f32>,
    #[serde(default = "default_mean_or_std")]
    image_mean: Vec<f32>,
    #[serde(default = "default_mean_or_std")]
    image_std: Vec<f32>,
    #[serde(default)]
    stride: Option<u32>,
}

fn default_mean_or_std() -> Vec<f32> {
    // Length-2 sentinel — caller's `triple()` returns None on this
    // length, triggering the CRAFT_DEFAULT fallback.
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_defaults_on_empty_object() {
        let cfg = parse(b"{}").expect("should parse");
        assert_eq!(cfg, PreprocessorConfig::CRAFT_DEFAULT);
    }

    #[test]
    fn overrides_max_side_when_declared() {
        let cfg = parse(br#"{"max_side_length": 1280}"#).expect("should parse");
        assert_eq!(cfg.max_side_length, 1280);
        assert!((cfg.mag_ratio - 1.5).abs() < 1e-6);
    }

    #[test]
    fn returns_none_on_malformed() {
        assert!(parse(b"not json").is_none());
    }

    #[test]
    fn accepts_vgg_imagenet_stats_verbatim() {
        let json = br#"{
            "image_mean": [0.485, 0.456, 0.406],
            "image_std":  [0.229, 0.224, 0.225]
        }"#;
        let cfg = parse(json).expect("should parse");
        assert_eq!(cfg.image_mean, [0.485, 0.456, 0.406]);
        assert_eq!(cfg.image_std, [0.229, 0.224, 0.225]);
    }
}
