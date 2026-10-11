//! Decoder-prefix construction, ported from
//! `cognition-whisper-ort::build_decoder_prefix` (task #786).
//!
//! Whisper's decoder needs a prefix of special tokens before
//! any generated audio content: `[SOT, LANG, TASK, NOTIMESTAMPS]`
//! for multilingual exports, or a `forced_decoder_ids`-derived
//! list for English-only (`whisper-*.en`) exports.
//!
//! Pure-logic port — tests below cover both prefix shapes
//! without touching wasm or WIT.  Callers hand in the parsed
//! `GenerationConfig`; deserialization from
//! `generation_config.json` happens when the guest wires up
//! config loading (slice 3b).
//!
//! Same discipline as `decoder::greedy_decode`: separated from
//! the wasm-boundary concerns so it's testable natively.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

extern crate alloc;

/// Subset of `generation_config.json` we care about.  Deliberately
/// mirrors the native `cognition_whisper_ort::GenerationConfig`
/// field-for-field so the port is a copy.  Deserializable via
/// serde from the whisper bundle's generation_config.json.
///
/// Optional fields carry `None` for missing keys per HF's
/// generation_config schema (whisper-tiny.en's file has a
/// different subset than whisper-large-v3's).
#[derive(Debug, Default, Clone, serde::Deserialize)]
pub struct GenerationConfig {
    pub decoder_start_token_id: Option<i64>,
    pub eos_token_id: Option<i64>,
    pub pad_token_id: Option<i64>,
    pub max_length: Option<i64>,
    /// BCP-47 → language token ID.  Both `"en"` and `"<|en|>"`
    /// key forms appear in the wild; [`lookup_lang_id`] tries
    /// both.
    pub lang_to_id: Option<BTreeMap<String, i64>>,
    /// `"transcribe"` / `"translate"` → task token ID.
    pub task_to_id: Option<BTreeMap<String, i64>>,
    /// `<|notimestamps|>` on multilingual exports; absent on
    /// timestamp-emitting exports.
    pub no_timestamps_token_id: Option<i64>,
    /// English-only exports pin their prefix here:
    /// `[[position, token_id], ...]`.
    pub forced_decoder_ids: Option<Vec<Vec<i64>>>,
    /// True on multilingual whisper-* exports.  When false the
    /// model is `.en` and lang + task selection is skipped.
    pub is_multilingual: Option<bool>,
}

/// Options passed through the transcribe verb.  Just the fields
/// prefix construction consults; the full option set lives in
/// tegmentum:ai/transcribe.
#[derive(Debug, Default, Clone)]
pub struct TranscribeOptions {
    /// BCP-47 language hint; `None` → default "en".
    pub language: Option<String>,
    /// `true` → build the translate-to-English prefix;
    /// `false` → transcribe in source language.
    pub translate: bool,
}

/// Everything that can go wrong constructing the prefix.
/// Kept coarse so callers can map to a single WIT variant.
#[derive(Debug)]
pub enum PrefixError {
    MissingDecoderStart,
    MissingForcedDecoderStart,
    UnknownLanguage(String),
    UnknownTask(String),
}

impl core::fmt::Display for PrefixError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            PrefixError::MissingDecoderStart => write!(
                f,
                "generation_config missing decoder_start_token_id — cannot build prefix"
            ),
            PrefixError::MissingForcedDecoderStart => write!(
                f,
                "forced_decoder_ids present but decoder_start_token_id missing"
            ),
            PrefixError::UnknownLanguage(l) => {
                write!(f, "no language id for {l:?} in generation_config.lang_to_id")
            }
            PrefixError::UnknownTask(t) => {
                write!(f, "no task id for {t:?} in generation_config.task_to_id")
            }
        }
    }
}

/// Look up a language id tolerating both `"en"` and `"<|en|>"`
/// key formats.  Verbatim port of the native helper.
pub fn lookup_lang_id(map: &Option<BTreeMap<String, i64>>, lang: &str) -> Option<i64> {
    let map = map.as_ref()?;
    if let Some(&id) = map.get(lang) {
        return Some(id);
    }
    let piped = alloc::format!("<|{lang}|>");
    map.get(&piped).copied()
}

/// Build the decoder-side prompt prefix from the parsed
/// generation config + caller options.  Two paths:
///
/// - **English-only (`.en`) exports** ship `forced_decoder_ids`
///   as `[[position, token_id], ...]`.  We sort by position
///   and prepend `decoder_start_token_id`.  language + task
///   options are ignored (fixed at export time).
///
/// - **Multilingual exports** get
///   `[SOT, LANG, TASK, NOTIMESTAMPS]` constructed from
///   options.language / options.translate + the config's
///   lookup tables.
pub fn build_decoder_prefix(
    gen: &GenerationConfig,
    options: &TranscribeOptions,
) -> Result<Vec<i64>, PrefixError> {
    // English-only path first — presence of forced_decoder_ids
    // overrides multilingual construction even on multilingual
    // exports.  Matches the native code's order.
    if let Some(forced) = &gen.forced_decoder_ids {
        let start = gen
            .decoder_start_token_id
            .ok_or(PrefixError::MissingForcedDecoderStart)?;
        let mut prefix = alloc::vec![start];
        let mut sorted = forced.clone();
        sorted.sort_by_key(|pair| pair.first().copied().unwrap_or(0));
        for pair in sorted {
            if let Some(&tok) = pair.get(1) {
                prefix.push(tok);
            }
        }
        return Ok(prefix);
    }

    // Multilingual path: SOT + lang + task + (optional) no_timestamps.
    let start = gen
        .decoder_start_token_id
        .ok_or(PrefixError::MissingDecoderStart)?;
    let mut prefix = alloc::vec![start];

    let language = options
        .language
        .clone()
        .unwrap_or_else(|| "en".to_string());
    let lang_id = lookup_lang_id(&gen.lang_to_id, &language)
        .ok_or_else(|| PrefixError::UnknownLanguage(language.clone()))?;
    prefix.push(lang_id);

    let task_key = if options.translate {
        "translate"
    } else {
        "transcribe"
    };
    let task_id = gen
        .task_to_id
        .as_ref()
        .and_then(|m| m.get(task_key))
        .copied()
        .ok_or_else(|| PrefixError::UnknownTask(task_key.to_string()))?;
    prefix.push(task_id);

    if let Some(nt) = gen.no_timestamps_token_id {
        prefix.push(nt);
    }
    Ok(prefix)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn multilingual_cfg() -> GenerationConfig {
        let mut lang = BTreeMap::new();
        lang.insert("en".to_string(), 50259);
        lang.insert("<|de|>".to_string(), 50261);
        let mut task = BTreeMap::new();
        task.insert("transcribe".to_string(), 50359);
        task.insert("translate".to_string(), 50358);
        GenerationConfig {
            decoder_start_token_id: Some(50258),
            eos_token_id: Some(50257),
            no_timestamps_token_id: Some(50363),
            lang_to_id: Some(lang),
            task_to_id: Some(task),
            is_multilingual: Some(true),
            ..GenerationConfig::default()
        }
    }

    #[test]
    fn multilingual_default_english_transcribe() {
        let cfg = multilingual_cfg();
        let opts = TranscribeOptions::default();
        let prefix = build_decoder_prefix(&cfg, &opts).unwrap();
        // SOT + en + transcribe + notimestamps
        assert_eq!(prefix, vec![50258, 50259, 50359, 50363]);
    }

    #[test]
    fn multilingual_translate_flag() {
        let cfg = multilingual_cfg();
        let opts = TranscribeOptions {
            language: None,
            translate: true,
        };
        let prefix = build_decoder_prefix(&cfg, &opts).unwrap();
        // SOT + en + translate + notimestamps
        assert_eq!(prefix, vec![50258, 50259, 50358, 50363]);
    }

    #[test]
    fn multilingual_language_override() {
        let cfg = multilingual_cfg();
        let opts = TranscribeOptions {
            language: Some("de".into()),
            translate: false,
        };
        let prefix = build_decoder_prefix(&cfg, &opts).unwrap();
        // The `<|de|>` piped key form should match a lookup for
        // `"de"`.  Same tolerance as the native helper.
        assert_eq!(prefix, vec![50258, 50261, 50359, 50363]);
    }

    #[test]
    fn english_only_uses_forced_decoder_ids() {
        // whisper-tiny.en exports a fixed prefix via
        // forced_decoder_ids.  Language + task options are
        // ignored on this path.
        let cfg = GenerationConfig {
            decoder_start_token_id: Some(50258),
            forced_decoder_ids: Some(vec![vec![1, 50363]]),
            ..GenerationConfig::default()
        };
        let opts = TranscribeOptions {
            language: Some("fr".into()), // ignored
            translate: true,             // ignored
        };
        let prefix = build_decoder_prefix(&cfg, &opts).unwrap();
        assert_eq!(prefix, vec![50258, 50363]);
    }

    #[test]
    fn english_only_sorts_forced_ids_by_position() {
        let cfg = GenerationConfig {
            decoder_start_token_id: Some(50258),
            forced_decoder_ids: Some(vec![
                vec![2, 700],
                vec![1, 500],
                vec![3, 900],
            ]),
            ..GenerationConfig::default()
        };
        let opts = TranscribeOptions::default();
        let prefix = build_decoder_prefix(&cfg, &opts).unwrap();
        assert_eq!(prefix, vec![50258, 500, 700, 900]);
    }

    #[test]
    fn multilingual_rejects_missing_decoder_start() {
        let mut cfg = multilingual_cfg();
        cfg.decoder_start_token_id = None;
        let err = build_decoder_prefix(&cfg, &TranscribeOptions::default()).unwrap_err();
        assert!(matches!(err, PrefixError::MissingDecoderStart));
    }

    #[test]
    fn multilingual_rejects_unknown_language() {
        let cfg = multilingual_cfg();
        let opts = TranscribeOptions {
            language: Some("xx".into()),
            translate: false,
        };
        let err = build_decoder_prefix(&cfg, &opts).unwrap_err();
        assert!(matches!(err, PrefixError::UnknownLanguage(_)));
    }

    #[test]
    fn lookup_lang_id_tolerates_both_key_forms() {
        let mut m = BTreeMap::new();
        m.insert("en".to_string(), 100);
        m.insert("<|de|>".to_string(), 200);
        let map = Some(m);
        assert_eq!(lookup_lang_id(&map, "en"), Some(100));
        assert_eq!(lookup_lang_id(&map, "de"), Some(200));
        assert_eq!(lookup_lang_id(&map, "fr"), None);
    }
}
