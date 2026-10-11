//! Parse `generation_config.json` from a TrOCR / Donut / Nougat
//! bundle into the [`GenerationConfig`] the greedy-decoder loop
//! consumes.
//!
//! HF's `GenerationConfig` shape covers ~30 fields; we extract
//! only the four the greedy path actually needs
//! (`decoder_start_token_id`, `eos_token_id`, `pad_token_id`,
//! `max_length`).  Beam search, temperature, top_k/top_p, and the
//! `bad_words_ids` / `forced_bos_token_id` families all belong to
//! the follow-on high-quality decode arc — greedy suffices for
//! first-live.
//!
//! Best-effort: any parse failure returns `None`; the caller
//! substitutes a family-default config.

use serde::Deserialize;

/// Decoded generation config — only the greedy-loop essentials.
#[derive(Debug, Clone, PartialEq)]
pub struct GenerationConfig {
    /// Token ID the loop seeds the decoder with.  TrOCR-base
    /// uses `2` (</s>) — HF's `VisionEncoderDecoderModel`
    /// convention where the same token acts as BOS.
    pub decoder_start_token_id: i64,
    /// Termination token.  For TrOCR-base this also equals
    /// `decoder_start_token_id` (2), but the decoder always
    /// produces at least one non-EOS content token first because
    /// its position-0 output is conditioned on encoder_hidden;
    /// greedy_decode counts EOS AFTER at least one step, so a
    /// same-token BOS+EOS doesn't short-circuit.
    pub eos_token_id: i64,
    /// Padding token — declared but the greedy path doesn't
    /// insert padding (autoregressive generation runs to EOS or
    /// max_length).  Kept for parity with the whisper analog.
    pub pad_token_id: i64,
    /// Hard cap on generated sequence length.  For TrOCR-base
    /// that's 20 tokens (short-line OCR); we treat this as the
    /// TOTAL length including the seed BOS, matching HF's
    /// `max_length` (not `max_new_tokens`) semantics.
    pub max_length: usize,
}

impl GenerationConfig {
    /// Family-default recipe for TrOCR-base printed / handwritten
    /// as it ships in HF's `generation_config.json`.  Used as the
    /// fallback when the bundle has no `generation_config.json`
    /// or it fails to parse.
    pub const TROCR_DEFAULT: Self = Self {
        decoder_start_token_id: 2,
        eos_token_id: 2,
        pad_token_id: 1,
        max_length: 20,
    };
}

/// Parse `generation_config.json` bytes into a
/// [`GenerationConfig`].  Returns `None` on any parse failure —
/// callers substitute [`GenerationConfig::TROCR_DEFAULT`].
///
/// Missing individual fields fall back to the TrOCR defaults; the
/// only unrecoverable case is malformed JSON top-level.
pub fn parse(bytes: &[u8]) -> Option<GenerationConfig> {
    let raw: RawGeneration = serde_json::from_slice(bytes).ok()?;
    Some(GenerationConfig {
        decoder_start_token_id: raw
            .decoder_start_token_id
            .unwrap_or(GenerationConfig::TROCR_DEFAULT.decoder_start_token_id),
        eos_token_id: raw
            .eos_token_id
            .unwrap_or(GenerationConfig::TROCR_DEFAULT.eos_token_id),
        pad_token_id: raw
            .pad_token_id
            .unwrap_or(GenerationConfig::TROCR_DEFAULT.pad_token_id),
        max_length: raw
            .max_length
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(GenerationConfig::TROCR_DEFAULT.max_length),
    })
}

#[derive(Deserialize)]
struct RawGeneration {
    #[serde(default)]
    decoder_start_token_id: Option<i64>,
    #[serde(default)]
    eos_token_id: Option<i64>,
    #[serde(default)]
    pad_token_id: Option<i64>,
    #[serde(default)]
    max_length: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_trocr_base_generation_config() {
        let json = br#"{
            "decoder_start_token_id": 2,
            "early_stopping": true,
            "eos_token_id": 2,
            "max_length": 20,
            "no_repeat_ngram_size": 3,
            "num_beams": 4,
            "pad_token_id": 1
        }"#;
        let cfg = parse(json).expect("should parse");
        assert_eq!(cfg, GenerationConfig::TROCR_DEFAULT);
    }

    #[test]
    fn tolerates_partial_config() {
        // Only max_length declared; everything else falls back.
        let json = br#"{"max_length": 64}"#;
        let cfg = parse(json).expect("should parse");
        assert_eq!(cfg.max_length, 64);
        assert_eq!(cfg.eos_token_id, 2);
        assert_eq!(cfg.decoder_start_token_id, 2);
    }

    #[test]
    fn returns_none_on_malformed_json() {
        assert!(parse(b"not json").is_none());
    }

    #[test]
    fn falls_back_to_default_when_max_length_negative() {
        // Negative → usize::try_from fails → fallback.
        let json = br#"{"max_length": -1}"#;
        let cfg = parse(json).expect("should parse");
        assert_eq!(cfg.max_length, GenerationConfig::TROCR_DEFAULT.max_length);
    }
}
