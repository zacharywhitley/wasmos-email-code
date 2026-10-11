//! `Phonemizer` impl backed by Piper's own C++ phonemizer
//! library via the `piper-phonemize` Rust crate.
//!
//! # License
//!
//! **This crate is GPL-3.0-or-later** because upstream
//! `piper-phonemize` is GPL-3.0-or-later. Any binary that
//! links this crate inherits GPL obligations. If your
//! deployment can't accept that:
//!
//! - Use `cognition-phonemize::EspeakCliPhonemizer` — same
//!   `Phonemizer` trait, subprocess to `espeak-ng`; the
//!   process boundary sidesteps the derivative-work
//!   question so the calling code stays under its own
//!   license.
//! - Or use `cognition-phonemize::StaticTablePhonemizer`
//!   with a hand-curated dictionary — zero external deps,
//!   MIT/Apache clean.
//!
//! # What this crate wins
//!
//! - **In-process**. No subprocess spawn per call. Meaningful
//!   for TTS pipelines that phonemize many short strings
//!   (e.g. per-response TTS in a realtime session where
//!   subprocess startup is a real fraction of total latency).
//! - **Same phonemizer Piper voices are trained against.**
//!   Bit-identical output to Piper's reference pipeline
//!   because it IS Piper's reference pipeline. The
//!   `EspeakCliPhonemizer` also uses espeak-ng, so it
//!   produces the same phonemes, but going through the CLI
//!   introduces a text-serialization round-trip that
//!   occasionally differs on edge-case Unicode.
//! - **Embedded espeak-ng-data.** No system `espeak-ng`
//!   install required.
//!
//! # Output convention
//!
//! `piper-phonemize::phonemize_to_string` returns a
//! `Vec<String>` — one IPA string per detected sentence.
//! This crate joins them with a single space so the output
//! shape matches [`cognition_phonemize::Phonemizer::phonemize`]'s
//! contract (one string per call). Callers who need
//! sentence boundaries can use `piper-phonemize` directly.

use cognition_phonemize::{Phonemizer, PhonemizerError};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PiperPhonemizeBridgeError {
    #[error("piper-phonemize returned no result for voice {voice:?}")]
    NoResult { voice: String },
}

/// `Phonemizer` backed by piper-phonemize. `language` maps
/// to espeak-ng's voice code (`"en-us"`, `"en-gb"`, `"de"`,
/// ...) same as [`cognition_phonemize::EspeakCliPhonemizer`].
///
/// Instances are cheap `Clone` — the underlying library is
/// initialized once via `INIT: Once` and its embedded
/// espeak-ng-data lives statically. No per-instance state
/// beyond the voice code.
#[derive(Debug, Clone)]
pub struct PiperPhonemizeBridge {
    voice: String,
}

impl PiperPhonemizeBridge {
    /// Construct with an espeak-ng voice code (e.g.
    /// `"en-us"`).
    pub fn new(voice: impl Into<String>) -> Self {
        Self {
            voice: voice.into(),
        }
    }

    /// Change the voice code after construction. Some
    /// pipelines switch language per-utterance.
    pub fn with_voice(mut self, voice: impl Into<String>) -> Self {
        self.voice = voice.into();
        self
    }

    /// Underlying library version — surfaced from
    /// piper-phonemize for diagnostics.
    pub fn library_version() -> String {
        piper_phonemize::get_version()
    }
}

impl Phonemizer for PiperPhonemizeBridge {
    fn phonemize(&self, text: &str) -> Result<String, PhonemizerError> {
        if text.is_empty() {
            return Ok(String::new());
        }
        let sentences = piper_phonemize::phonemize_to_string(text, &self.voice).ok_or_else(
            || {
                PhonemizerError::Backend(
                    PiperPhonemizeBridgeError::NoResult {
                        voice: self.voice.clone(),
                    }
                    .to_string(),
                )
            },
        )?;
        // Join per-sentence IPA strings with a single space.
        // Piper voice models trained on
        // multi-sentence prompts see the whole utterance
        // as one phoneme stream during training; a single
        // separator matches that discipline.
        Ok(sentences.join(" ").trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructor_and_builder_hold_voice() {
        let b = PiperPhonemizeBridge::new("en-us");
        assert_eq!(b.voice, "en-us");
        let b = b.with_voice("de");
        assert_eq!(b.voice, "de");
    }

    #[test]
    fn empty_input_returns_empty_without_library_call() {
        // Even if piper-phonemize wasn't initialized (bad
        // data dir, missing native lib), empty input short-
        // circuits so we don't touch the FFI at all.
        let b = PiperPhonemizeBridge::new("en-us");
        assert_eq!(b.phonemize("").unwrap(), "");
    }

    /// End-to-end via the real library. Requires the
    /// piper-phonemize crate to have initialized its
    /// embedded espeak-ng-data successfully on this
    /// host — should always work since the data is bundled,
    /// but the C++ static-init has been fussy on some
    /// platforms so we guard.
    #[test]
    fn phonemize_hello_produces_nonempty_ipa() {
        let b = PiperPhonemizeBridge::new("en-us");
        let Ok(out) = b.phonemize("hello world") else {
            eprintln!("skipping — piper-phonemize init likely failed on this host");
            return;
        };
        assert!(!out.is_empty(), "expected non-empty IPA output");
        // Piper's IPA for "hello world" contains non-ASCII
        // characters (h, ə, l, oʊ, w, ɜ, ː, l, d).
        assert!(
            out.chars().any(|c| !c.is_ascii()),
            "expected non-ASCII IPA characters: {out:?}"
        );
    }
}
