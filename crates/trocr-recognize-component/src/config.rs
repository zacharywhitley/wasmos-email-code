//! Parse `preprocessor_config.json` from a TrOCR / Donut / Nougat
//! bundle into the [`PreprocessorConfig`] the [`crate::preprocess`]
//! module consumes.
//!
//! The JSON is HF's `ViTImageProcessor` shape — the canonical fields
//! we care about are `size`, `image_mean`, and `image_std`; the rest
//! (rescale_factor, resample, do_resize/normalize/rescale) have
//! well-defined defaults that every mainstream VED-OCR export uses.
//!
//! Best-effort: any parse failure returns `None`; the caller
//! substitutes a family-default config.  Same discipline as
//! `inference-provider-ort::component::manifest::parse`.

use serde::Deserialize;

/// Image-preprocessing recipe extracted from HF's
/// `ViTImageProcessor`-shaped `preprocessor_config.json`.
///
/// A TrOCR-base bundle's file typically reads:
///
/// ```json
/// {
///   "do_resize": true,
///   "size": {"height": 384, "width": 384},
///   "image_mean": [0.5, 0.5, 0.5],
///   "image_std":  [0.5, 0.5, 0.5],
///   "rescale_factor": 0.00392156862745098
/// }
/// ```
///
/// Donut / Nougat vary the size (typically 1280x960 for Nougat)
/// and use ImageNet mean/std ([0.485, 0.456, 0.406] / [0.229,
/// 0.224, 0.225]); the field names are the same.
/// Resample kernel HF's `ViTImageProcessor` / `DeiTImageProcessor`
/// uses at resize time.  Values mirror PIL's `Image.<kernel>`
/// integer codes: `2 = BILINEAR`, `3 = BICUBIC`.  Other PIL kernels
/// (NEAREST=0, LANCZOS=1, BOX=4, HAMMING=5) aren't in any
/// mainstream VED-OCR export today — fall back to Bilinear on
/// unknown codes rather than error.
///
/// Discovered 2026-09-24 while validating trocr-small-printed's
/// fixture — its `preprocessor_config.json` declares `resample: 3`
/// (via `DeiTImageProcessor`), whereas trocr-base-printed uses
/// `resample: 2` (bilinear via `ViTImageProcessor`).  Same
/// architecture family, different resample kernel — the model
/// was trained on the specific kernel's numerics, so a mismatch
/// produces pixel_values the encoder wasn't trained on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resample {
    Bilinear,
    Bicubic,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PreprocessorConfig {
    /// Target height the model expects on `pixel_values`.  Every
    /// VED-OCR export declares `[1, 3, H, W]` on its encoder input,
    /// so `H == height` after resize.
    pub height: u32,
    /// Target width.  Independent of height (Nougat is
    /// non-square).
    pub width: u32,
    /// Per-channel mean subtracted after `rescale_factor`.  Length
    /// 3 for RGB.
    pub image_mean: [f32; 3],
    /// Per-channel std divided after mean subtraction.  Length 3
    /// for RGB.
    pub image_std: [f32; 3],
    /// Resample kernel to use in resize.  HF's DeiT-based TrOCR
    /// variants use Bicubic; ViT-based variants use Bilinear.
    /// Read off `resample` in `preprocessor_config.json` — default
    /// Bilinear when the field is absent (matches
    /// ViTImageProcessor's own default).
    pub resample: Resample,
}

impl PreprocessorConfig {
    /// Family-default recipe for TrOCR — the size and normalization
    /// the base checkpoint's `preprocessor_config.json` declares,
    /// used as the fallback when the bundle has no
    /// `preprocessor_config.json` or it fails to parse.
    pub const TROCR_DEFAULT: Self = Self {
        height: 384,
        width: 384,
        image_mean: [0.5, 0.5, 0.5],
        image_std: [0.5, 0.5, 0.5],
        resample: Resample::Bilinear,
    };
}

/// Parse `preprocessor_config.json` bytes into a
/// [`PreprocessorConfig`].  Returns `None` on any parse failure —
/// callers substitute [`PreprocessorConfig::TROCR_DEFAULT`].
///
/// Handles both JSON `size` shapes HF has shipped across versions:
///
///   - Modern: `{"height": N, "width": M}` — kept as-is.
///   - Legacy: `N` (scalar) — expanded to `{height: N, width: N}`.
///
/// Extra fields on the top-level object are ignored; the parser is
/// deliberately permissive so a Donut export's extra keys
/// (`do_pad`, `do_thumbnail`, ...) don't sink parsing.
pub fn parse(bytes: &[u8]) -> Option<PreprocessorConfig> {
    let raw: RawPreprocessor = serde_json::from_slice(bytes).ok()?;
    let (height, width) = match raw.size {
        RawSize::Object { height, width } => (height, width),
        RawSize::Scalar(n) => (n, n),
    };
    let image_mean = triple(&raw.image_mean).unwrap_or([0.5, 0.5, 0.5]);
    let image_std = triple(&raw.image_std).unwrap_or([0.5, 0.5, 0.5]);
    let resample = match raw.resample {
        // PIL / HF integer codes.  Unknown values (NEAREST=0,
        // LANCZOS=1, BOX=4, HAMMING=5) fall back to Bilinear.
        Some(3) => Resample::Bicubic,
        _ => Resample::Bilinear,
    };
    Some(PreprocessorConfig {
        height,
        width,
        image_mean,
        image_std,
        resample,
    })
}

/// Extract a length-3 f32 array from a Vec<f32> without panicking
/// on wrong length — HF has shipped grayscale (length-1) fields on
/// old bundles.
fn triple(v: &[f32]) -> Option<[f32; 3]> {
    if v.len() == 3 {
        Some([v[0], v[1], v[2]])
    } else if v.len() == 1 {
        Some([v[0], v[0], v[0]])
    } else {
        None
    }
}

#[derive(Deserialize)]
struct RawPreprocessor {
    #[serde(default = "default_size")]
    size: RawSize,
    #[serde(default = "default_mean_or_std")]
    image_mean: Vec<f32>,
    #[serde(default = "default_mean_or_std")]
    image_std: Vec<f32>,
    /// PIL integer resample code (2 = BILINEAR, 3 = BICUBIC).
    /// Absent when the export used ViTImageProcessor with its
    /// default (bilinear); present under DeiTImageProcessor
    /// (bicubic) and some other family variants.
    #[serde(default)]
    resample: Option<u32>,
}

fn default_size() -> RawSize {
    RawSize::Object {
        height: 384,
        width: 384,
    }
}

fn default_mean_or_std() -> Vec<f32> {
    vec![0.5, 0.5, 0.5]
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawSize {
    /// Modern shape: `{"height": N, "width": M}` — supports
    /// non-square (Nougat).
    Object { height: u32, width: u32 },
    /// Legacy shape: bare integer.  Expanded to square.
    Scalar(u32),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_trocr_base_shape() {
        let json = br#"{
            "do_resize": true,
            "size": {"height": 384, "width": 384},
            "image_mean": [0.5, 0.5, 0.5],
            "image_std":  [0.5, 0.5, 0.5],
            "rescale_factor": 0.00392156862745098
        }"#;
        let cfg = parse(json).expect("should parse");
        assert_eq!(cfg, PreprocessorConfig::TROCR_DEFAULT);
    }

    #[test]
    fn parses_nougat_non_square_shape() {
        let json = br#"{
            "size": {"height": 896, "width": 672},
            "image_mean": [0.485, 0.456, 0.406],
            "image_std":  [0.229, 0.224, 0.225]
        }"#;
        let cfg = parse(json).expect("should parse");
        assert_eq!(cfg.height, 896);
        assert_eq!(cfg.width, 672);
        assert!((cfg.image_mean[0] - 0.485).abs() < 1e-6);
        assert!((cfg.image_std[2] - 0.225).abs() < 1e-6);
    }

    #[test]
    fn parses_legacy_scalar_size() {
        let json = br#"{"size": 224}"#;
        let cfg = parse(json).expect("should parse");
        assert_eq!(cfg.height, 224);
        assert_eq!(cfg.width, 224);
    }

    #[test]
    fn defaults_to_bilinear_when_resample_missing() {
        let json = br#"{"size": {"height": 384, "width": 384}}"#;
        let cfg = parse(json).expect("should parse");
        assert_eq!(cfg.resample, Resample::Bilinear);
    }

    #[test]
    fn parses_bicubic_resample_from_deit_config() {
        // DeiTImageProcessor's convention — trocr-small uses this.
        let json = br#"{
            "crop_size": 224,
            "do_normalize": true,
            "do_resize": true,
            "image_processor_type": "DeiTImageProcessor",
            "image_mean": [0.5, 0.5, 0.5],
            "image_std":  [0.5, 0.5, 0.5],
            "resample": 3,
            "size": 384
        }"#;
        let cfg = parse(json).expect("should parse");
        assert_eq!(cfg.resample, Resample::Bicubic);
        assert_eq!(cfg.height, 384);
        assert_eq!(cfg.width, 384);
    }

    #[test]
    fn parses_bilinear_resample_from_vit_config() {
        // ViTImageProcessor's convention — trocr-base uses this
        // (explicit "resample": 2 or absent).
        let json = br#"{"size": 384, "resample": 2}"#;
        let cfg = parse(json).expect("should parse");
        assert_eq!(cfg.resample, Resample::Bilinear);
    }

    #[test]
    fn falls_back_to_bilinear_on_unknown_resample_code() {
        // PIL's NEAREST=0, LANCZOS=1, BOX=4, HAMMING=5 don't appear
        // in any VED-OCR export today — silently downgrade rather
        // than error.
        for code in [0u32, 1, 4, 5, 99] {
            let json = format!(r#"{{"size": 384, "resample": {code}}}"#);
            let cfg = parse(json.as_bytes()).expect("should parse");
            assert_eq!(cfg.resample, Resample::Bilinear, "code {code}");
        }
    }

    #[test]
    fn returns_none_on_malformed_json() {
        assert!(parse(b"not json").is_none());
    }

    #[test]
    fn returns_none_on_wrong_top_level_type() {
        assert!(parse(b"[1,2,3]").is_none());
    }

    #[test]
    fn broadcasts_grayscale_mean_to_rgb() {
        let json = br#"{"size": 384, "image_mean": [0.5], "image_std": [0.5]}"#;
        let cfg = parse(json).expect("should parse");
        assert_eq!(cfg.image_mean, [0.5, 0.5, 0.5]);
        assert_eq!(cfg.image_std, [0.5, 0.5, 0.5]);
    }

    #[test]
    fn tolerates_extra_fields() {
        let json = br#"{
            "size": {"height": 384, "width": 384},
            "do_pad": true,
            "do_thumbnail": false,
            "unknown_extra": "ignored"
        }"#;
        assert!(parse(json).is_some());
    }

    #[test]
    fn falls_back_to_default_normalization_on_missing_fields() {
        let json = br#"{"size": {"height": 384, "width": 384}}"#;
        let cfg = parse(json).expect("should parse");
        assert_eq!(cfg.image_mean, [0.5, 0.5, 0.5]);
        assert_eq!(cfg.image_std, [0.5, 0.5, 0.5]);
    }
}
