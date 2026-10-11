//! Phoneme→ID walker, ported from
//! `crates/cognition-piper/src/lib.rs::phonemes_to_ids`.
//!
//! Piper voices carry a `phoneme_id_map` in their
//! `voice.onnx.json` file (`"^" → [1]`, `"_" → [0]`,
//! `"$" → [2]`, then per-IPA-character IDs). This module
//! walks an IPA phoneme string and produces the ID sequence
//! the Piper VITS ONNX model's `input` tensor expects.
//!
//! Insertion discipline (verbatim from Piper's Python
//! reference `piper.voice.PiperVoice.phonemize`):
//!
//! - Emit BOS (id for `"^"`) once at the start.
//! - For each input codepoint, look it up in
//!   `phoneme_id_map`. Multi-id entries (e.g. diphthongs
//!   or stress markers) get emitted whole; unknown
//!   codepoints are silently skipped (matches reference
//!   Piper).
//! - Insert PAD (id for `"_"`) between every emitted
//!   phoneme's IDs and again after the last one.
//! - Emit EOS (id for `"$"`) as the terminator.
//!
//! Missing BOS/PAD/EOS entries surface as
//! `PhonemeError::MissingMapping` — well-formed Piper
//! voices always ship those symbols.
//!
//! Pure Rust, no deps. Directly testable natively; carries
//! over verbatim into the wasm build.

use std::collections::HashMap;

/// The `phoneme_id_map` parsed out of a voice's
/// `voice.onnx.json`. Each string key (usually one
/// codepoint, occasionally multi-char for combining marks)
/// maps to one or more model input IDs.
pub type PhonemeIdMap = HashMap<String, Vec<i64>>;

#[derive(Debug, Clone)]
pub enum PhonemeError {
    /// Voice map is missing one of the required framing
    /// symbols. `symbol` is `"^"`, `"_"`, or `"$"`.
    MissingMapping { symbol: &'static str },
}

impl std::fmt::Display for PhonemeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PhonemeError::MissingMapping { symbol } => write!(
                f,
                "piper phoneme_id_map is missing required symbol {symbol:?}"
            ),
        }
    }
}

/// Convert an IPA phoneme string into the ID sequence the
/// Piper VITS model wants on its `input` tensor.
pub fn phonemes_to_ids(
    phonemes: &str,
    map: &PhonemeIdMap,
) -> Result<Vec<i64>, PhonemeError> {
    let bos = map
        .get("^")
        .ok_or(PhonemeError::MissingMapping { symbol: "^" })?
        .clone();
    let eos = map
        .get("$")
        .ok_or(PhonemeError::MissingMapping { symbol: "$" })?
        .clone();
    let pad = map
        .get("_")
        .ok_or(PhonemeError::MissingMapping { symbol: "_" })?
        .clone();

    let mut out: Vec<i64> = Vec::with_capacity(phonemes.chars().count() * 2 + 4);
    out.extend_from_slice(&bos);
    out.extend_from_slice(&pad);
    for ch in phonemes.chars() {
        // Single-codepoint lookup only (matches
        // cognition-piper). Multi-codepoint phonemes are a
        // follow-on when a voice actually uses them (rare
        // in the shipped en_US voices).
        let key = ch.to_string();
        let Some(ids) = map.get(&key) else {
            continue; // silently skip unknown, matches Piper reference
        };
        out.extend_from_slice(ids);
        out.extend_from_slice(&pad);
    }
    out.extend_from_slice(&eos);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_map() -> PhonemeIdMap {
        let mut m = HashMap::new();
        m.insert("^".into(), vec![1]);
        m.insert("_".into(), vec![0]);
        m.insert("$".into(), vec![2]);
        m.insert("a".into(), vec![10]);
        m.insert("b".into(), vec![11]);
        m.insert("c".into(), vec![12]);
        m
    }

    #[test]
    fn abc_gives_bos_pad_ids_pad_eos_sequence() {
        // "abc" → BOS PAD a PAD b PAD c PAD EOS
        //      = [1, 0, 10, 0, 11, 0, 12, 0, 2]
        let ids = phonemes_to_ids("abc", &minimal_map()).unwrap();
        assert_eq!(ids, vec![1, 0, 10, 0, 11, 0, 12, 0, 2]);
    }

    #[test]
    fn empty_input_still_bos_pad_eos() {
        // Piper reference emits at least BOS + PAD before EOS.
        let ids = phonemes_to_ids("", &minimal_map()).unwrap();
        assert_eq!(ids, vec![1, 0, 2]);
    }

    #[test]
    fn unknown_codepoints_silently_skipped() {
        // "aXb" — X isn't in the map, skip it.
        // Expected: BOS PAD a PAD b PAD EOS
        let ids = phonemes_to_ids("aXb", &minimal_map()).unwrap();
        assert_eq!(ids, vec![1, 0, 10, 0, 11, 0, 2]);
    }

    #[test]
    fn multi_id_phoneme_emitted_whole() {
        let mut m = minimal_map();
        // Diphthong: one codepoint → two IDs.
        m.insert("d".into(), vec![20, 21]);
        // "d" → BOS PAD 20 21 PAD EOS
        let ids = phonemes_to_ids("d", &m).unwrap();
        assert_eq!(ids, vec![1, 0, 20, 21, 0, 2]);
    }

    #[test]
    fn missing_bos_errors_clean() {
        let mut m = minimal_map();
        m.remove("^");
        let e = phonemes_to_ids("a", &m).unwrap_err();
        match e {
            PhonemeError::MissingMapping { symbol } => assert_eq!(symbol, "^"),
        }
    }

    #[test]
    fn missing_pad_errors_clean() {
        let mut m = minimal_map();
        m.remove("_");
        let e = phonemes_to_ids("a", &m).unwrap_err();
        match e {
            PhonemeError::MissingMapping { symbol } => assert_eq!(symbol, "_"),
        }
    }

    #[test]
    fn missing_eos_errors_clean() {
        let mut m = minimal_map();
        m.remove("$");
        let e = phonemes_to_ids("a", &m).unwrap_err();
        match e {
            PhonemeError::MissingMapping { symbol } => assert_eq!(symbol, "$"),
        }
    }
}
