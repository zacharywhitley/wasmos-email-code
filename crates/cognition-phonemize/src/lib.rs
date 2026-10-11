//! Text → IPA phoneme conversion for TTS pipelines.
//!
//! The [`Phonemizer`] trait is the abstraction; concrete
//! implementations plug in specific engines. This crate
//! ships two:
//!
//! - [`EspeakCliPhonemizer`] — shells out to `espeak-ng`.
//!   Requires `espeak-ng` installed on the host (system
//!   package). No compile-time cost, works out of the box
//!   on macOS (`brew install espeak-ng`) + most Linux
//!   distros.
//! - [`StaticTablePhonemizer`] — pure-Rust word-lookup
//!   against a caller-supplied dictionary. Zero system
//!   deps. Coverage is limited to the words in the dict;
//!   configurable fallback policy for unknowns. Useful for
//!   offline / embedded / test scenarios and as a fast
//!   path for well-scoped domain vocabularies (medical
//!   terms, place names, product catalogs) where espeak-ng
//!   guesses poorly.
//!
//! Future backends (candidates, not shipped):
//! - `WasmPhonemizer` — wraps the existing
//!   `phonemizer-provider-piper` WIT component via wasmtime.
//!   Would eliminate the espeak-ng system dep at the cost
//!   of adding wasmtime as a runtime dep.
//! - `StaticTablePhonemizer` — hardcoded per-language IPA
//!   dictionaries for the top N thousand words. Zero deps,
//!   limited coverage.
//! - Cloud phonemization (some TTS providers expose IPA
//!   directly) via a `RemotePhonemizer` following the
//!   `cognition-remote-audio` pattern.
//!
//! # Usage with cognition-piper
//!
//! ```no_run
//! # use std::sync::Arc;
//! # fn synth() -> Result<(), Box<dyn std::error::Error>> {
//! use cognition_phonemize::{EspeakCliPhonemizer, Phonemizer};
//!
//! let phon = EspeakCliPhonemizer::new("en-us");
//! let phonemes = phon.phonemize("hello world")?;
//! // phonemes is an IPA string like "həlˈoʊ wˈɜːld"
//! // hand to PiperSynthesizer::synthesize_from_phonemes
//! # Ok(())
//! # }
//! ```

use std::process::Command;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PhonemizerError {
    #[error("phonemizer io failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("phonemizer subprocess exited with status {status:?}: {stderr}")]
    Subprocess { status: Option<i32>, stderr: String },
    #[error("phonemizer output not UTF-8: {0}")]
    Utf8(#[from] std::string::FromUtf8Error),
    #[error("phonemizer backend rejected input: {0}")]
    Backend(String),
}

/// Text → IPA phoneme conversion. Implementations are
/// per-language + per-engine — construct one per session
/// or per voice and hold behind `Arc<dyn Phonemizer>`.
pub trait Phonemizer: Send + Sync + std::fmt::Debug {
    /// Convert one utterance into an IPA phoneme string.
    /// The output shape is a single string of Unicode IPA
    /// characters (some backends interleave word boundaries
    /// with spaces or `|` markers — implementations document
    /// their exact shape). Piper's
    /// `PiperSynthesizer::phonemes_to_ids` walks per
    /// codepoint, so whichever convention the backend uses
    /// must match the voice's phoneme_id_map.
    fn phonemize(&self, text: &str) -> Result<String, PhonemizerError>;
}

// ── EspeakCliPhonemizer ────────────────────────────────────

/// Shells out to `espeak-ng -q --ipa=3 -v <lang> "<text>"`.
///
/// - `-q` — quiet, no audio output.
/// - `--ipa=3` — output IPA with hyphens between phonemes;
///   Piper's reference pipeline uses `--ipa` (mode 1) which
///   produces per-codepoint IPA. We follow the reference
///   default (mode 1); mode 3 spaces are stripped before
///   handing to Piper if needed.
/// - `-v` — voice/language selector (e.g. `en-us`, `en-gb`,
///   `de`, `es`, ...). See `espeak-ng --voices` for the list.
///
/// The espeak-ng process is invoked per call. For high
/// throughput consider a caller-side pool; for typical
/// realtime use one utterance per response.create is
/// dominant.
#[derive(Debug, Clone)]
pub struct EspeakCliPhonemizer {
    binary: std::path::PathBuf,
    language: String,
}

impl EspeakCliPhonemizer {
    /// Create a phonemizer using the system `espeak-ng`
    /// binary in `$PATH`.
    pub fn new(language: impl Into<String>) -> Self {
        Self::with_binary("espeak-ng", language)
    }

    /// Create with a custom path to the espeak-ng binary
    /// (Homebrew paths, sandboxed builds, etc.).
    pub fn with_binary(binary: impl Into<std::path::PathBuf>, language: impl Into<String>) -> Self {
        Self {
            binary: binary.into(),
            language: language.into(),
        }
    }

    /// Change the language after construction (some pipelines
    /// switch language per-utterance).
    pub fn with_language(mut self, language: impl Into<String>) -> Self {
        self.language = language.into();
        self
    }

    /// Check whether the configured binary is invokable.
    /// Runs `<binary> --version` and swallows the output —
    /// returns `Ok(())` on success, an io/subprocess error
    /// otherwise. Useful at startup to fail-fast rather than
    /// discovering the missing binary on the first
    /// phonemize call.
    pub fn probe(&self) -> Result<(), PhonemizerError> {
        let out = Command::new(&self.binary).arg("--version").output()?;
        if !out.status.success() {
            return Err(PhonemizerError::Subprocess {
                status: out.status.code(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(())
    }
}

impl Phonemizer for EspeakCliPhonemizer {
    fn phonemize(&self, text: &str) -> Result<String, PhonemizerError> {
        if text.is_empty() {
            return Ok(String::new());
        }
        let output = Command::new(&self.binary)
            .arg("-q") // quiet — no audio
            .arg("--ipa") // IPA mode 1 (matches reference Piper)
            .arg("-v")
            .arg(&self.language)
            .arg(text)
            .output()?;
        if !output.status.success() {
            return Err(PhonemizerError::Subprocess {
                status: output.status.code(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            });
        }
        let ipa = String::from_utf8(output.stdout)?;
        // espeak-ng prepends a leading newline + trailing
        // whitespace; trim for cleanliness.
        Ok(ipa.trim().to_string())
    }
}

// ── StaticTablePhonemizer ──────────────────────────────────

/// Behavior when [`StaticTablePhonemizer`] encounters a token
/// not in its dictionary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackPolicy {
    /// Drop the unknown token silently. Matches reference
    /// Piper's behavior on unknown phoneme codepoints and is
    /// a sensible default for TTS use.
    Skip,
    /// Emit the unknown token verbatim into the output
    /// string. Useful when downstream code accepts a mix of
    /// IPA + raw characters (e.g. a fallback phonemizer runs
    /// after this one).
    Preserve,
    /// Return an error naming the missing token. Useful for
    /// dev/testing when you want to know exactly which
    /// vocabulary is missing.
    Error,
}

impl Default for FallbackPolicy {
    fn default() -> Self {
        FallbackPolicy::Skip
    }
}

/// Pure-Rust word-lookup phonemizer. Callers supply a
/// dictionary of lowercase-word → IPA phoneme string; every
/// input is normalized (lowercased) before lookup.
///
/// Token boundaries are Unicode whitespace + punctuation.
/// Whitespace between tokens gets preserved as a single
/// ASCII space in the output; punctuation is dropped.
///
/// # Building a dictionary
///
/// Real coverage comes from a curated dict. The typical
/// source is CMUdict transcribed into IPA (see
/// `arpabet_to_ipa` on crates.io or convert offline). Load
/// with [`Self::from_json_file`] which expects
/// `{"word": "ipa"}` shape.
///
/// For programmatic build:
/// ```
/// # use cognition_phonemize::StaticTablePhonemizer;
/// let p = StaticTablePhonemizer::new()
///     .insert("hello", "həlˈoʊ")
///     .insert("world", "wˈɜːld");
/// # let _ = p;
/// ```
#[derive(Debug, Clone, Default)]
pub struct StaticTablePhonemizer {
    table: std::collections::HashMap<String, String>,
    fallback: FallbackPolicy,
}

impl StaticTablePhonemizer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bulk-load an entire word→IPA map. Existing entries
    /// are overwritten.
    pub fn with_entries(mut self, entries: std::collections::HashMap<String, String>) -> Self {
        for (k, v) in entries {
            self.table.insert(k.to_lowercase(), v);
        }
        self
    }

    /// Insert one word→IPA pair, lowercasing the key.
    pub fn insert(mut self, word: impl Into<String>, ipa: impl Into<String>) -> Self {
        self.table.insert(word.into().to_lowercase(), ipa.into());
        self
    }

    /// Switch fallback behavior for unknown tokens.
    pub fn with_fallback(mut self, policy: FallbackPolicy) -> Self {
        self.fallback = policy;
        self
    }

    /// Load a `{"word": "ipa"}` JSON dictionary.
    pub fn from_json_file(path: impl AsRef<std::path::Path>) -> Result<Self, PhonemizerError> {
        let bytes = std::fs::read(path.as_ref())?;
        let raw: std::collections::HashMap<String, String> = serde_json::from_slice(&bytes)
            .map_err(|e| PhonemizerError::Backend(format!("static-table json parse: {e}")))?;
        Ok(Self::new().with_entries(raw))
    }

    /// True if the dict has at least one entry — useful for
    /// startup sanity checks.
    pub fn is_populated(&self) -> bool {
        !self.table.is_empty()
    }

    /// Number of loaded word entries.
    pub fn len(&self) -> usize {
        self.table.len()
    }
}

impl Phonemizer for StaticTablePhonemizer {
    fn phonemize(&self, text: &str) -> Result<String, PhonemizerError> {
        if text.is_empty() {
            return Ok(String::new());
        }
        let mut out = String::new();
        for (i, token) in tokenize(text).enumerate() {
            if i > 0 {
                out.push(' ');
            }
            let key = token.to_lowercase();
            match (self.table.get(&key), self.fallback) {
                (Some(ipa), _) => out.push_str(ipa),
                (None, FallbackPolicy::Skip) => {
                    // Trim the space we just pushed if this
                    // token is being dropped and it isn't the
                    // last one (avoids double spaces + trailing
                    // space).
                    if i > 0 && out.ends_with(' ') {
                        out.pop();
                    }
                }
                (None, FallbackPolicy::Preserve) => out.push_str(token),
                (None, FallbackPolicy::Error) => {
                    return Err(PhonemizerError::Backend(format!(
                        "static-table: no entry for word {token:?}"
                    )));
                }
            }
        }
        Ok(out.trim().to_string())
    }
}

/// Tokenize on Unicode whitespace + ASCII punctuation.
/// Yields non-empty word slices in order.
fn tokenize(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || is_word_boundary(c))
        .filter(|s| !s.is_empty())
}

fn is_word_boundary(c: char) -> bool {
    matches!(
        c,
        '.' | ',' | '!' | '?' | ';' | ':' | '"' | '(' | ')' | '[' | ']' | '{' | '}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructor_defaults_to_espeak_ng_in_path() {
        let p = EspeakCliPhonemizer::new("en-us");
        assert_eq!(p.binary.to_str(), Some("espeak-ng"));
        assert_eq!(p.language, "en-us");
    }

    #[test]
    fn with_binary_and_with_language_override() {
        let p = EspeakCliPhonemizer::with_binary("/opt/espeak-ng/bin/espeak-ng", "de")
            .with_language("es");
        assert_eq!(p.binary.to_str(), Some("/opt/espeak-ng/bin/espeak-ng"));
        assert_eq!(p.language, "es");
    }

    #[test]
    fn empty_input_returns_empty_without_subprocess_call() {
        // A missing binary would normally cause an IO error;
        // empty input short-circuits so tests running on a
        // box without espeak-ng still pass.
        let p = EspeakCliPhonemizer::with_binary("/definitely/not/a/real/binary", "en-us");
        let out = p.phonemize("").unwrap();
        assert_eq!(out, "");
    }

    // ── Tokenizer ──────────────────────────────────────

    #[test]
    fn tokenize_splits_on_whitespace_and_punctuation() {
        let toks: Vec<&str> = tokenize("hello, world! How are you?").collect();
        assert_eq!(toks, vec!["hello", "world", "How", "are", "you"]);
    }

    #[test]
    fn tokenize_yields_nothing_for_all_punctuation() {
        let toks: Vec<&str> = tokenize(",.!?").collect();
        assert!(toks.is_empty());
    }

    #[test]
    fn tokenize_preserves_unicode_word_content() {
        let toks: Vec<&str> = tokenize("café münchen").collect();
        assert_eq!(toks, vec!["café", "münchen"]);
    }

    // ── StaticTablePhonemizer ──────────────────────────

    fn en_table() -> StaticTablePhonemizer {
        StaticTablePhonemizer::new()
            .insert("hello", "həlˈoʊ")
            .insert("world", "wˈɜːld")
    }

    #[test]
    fn static_table_looks_up_known_words_case_insensitive() {
        let p = en_table();
        assert_eq!(p.phonemize("hello world").unwrap(), "həlˈoʊ wˈɜːld");
        // Case is normalized before lookup.
        assert_eq!(p.phonemize("HELLO World").unwrap(), "həlˈoʊ wˈɜːld");
    }

    #[test]
    fn static_table_default_skips_unknown_tokens() {
        let p = en_table();
        // "great" isn't in the dict; Skip drops it cleanly
        // without a doubled space.
        let out = p.phonemize("hello great world").unwrap();
        assert_eq!(out, "həlˈoʊ wˈɜːld");
    }

    #[test]
    fn static_table_preserve_policy_emits_unknown_verbatim() {
        let p = en_table().with_fallback(FallbackPolicy::Preserve);
        let out = p.phonemize("hello great world").unwrap();
        assert_eq!(out, "həlˈoʊ great wˈɜːld");
    }

    #[test]
    fn static_table_error_policy_returns_err_naming_missing_word() {
        let p = en_table().with_fallback(FallbackPolicy::Error);
        let err = p.phonemize("hello great world").unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("great"), "err should name missing word: {msg}");
    }

    #[test]
    fn static_table_ignores_punctuation() {
        let p = en_table();
        assert_eq!(
            p.phonemize("hello, world!").unwrap(),
            "həlˈoʊ wˈɜːld"
        );
    }

    #[test]
    fn static_table_empty_input_short_circuits() {
        assert_eq!(en_table().phonemize("").unwrap(), "");
    }

    #[test]
    fn static_table_from_json_file_round_trips_via_tempfile() {
        use std::io::Write as _;
        // Write a small JSON dict to a tempfile then load.
        let mut tmp = std::env::temp_dir();
        tmp.push(format!("cognition-phonemize-test-{}.json", std::process::id()));
        {
            let mut f = std::fs::File::create(&tmp).unwrap();
            writeln!(f, "{{\"hi\": \"hˈaɪ\", \"there\": \"ðˈɛɹ\"}}").unwrap();
        }
        let p = StaticTablePhonemizer::from_json_file(&tmp).unwrap();
        std::fs::remove_file(&tmp).ok();
        assert!(p.is_populated());
        assert_eq!(p.len(), 2);
        assert_eq!(p.phonemize("hi there").unwrap(), "hˈaɪ ðˈɛɹ");
    }

    #[test]
    fn static_table_is_debug_and_clone() {
        let p = en_table();
        let _ = format!("{p:?}");
        let cloned = p.clone();
        assert_eq!(cloned.len(), p.len());
    }

    // ── espeak-ng CLI (existing, opt-in) ───────────────

    /// Opt-in end-to-end. Requires `espeak-ng` in $PATH.
    /// Skip when the probe fails (CI without the package).
    #[test]
    #[ignore]
    fn espeak_ng_phonemizes_hello_to_nonempty_ipa() {
        let p = EspeakCliPhonemizer::new("en-us");
        if p.probe().is_err() {
            eprintln!("skipping — espeak-ng not installed");
            return;
        }
        let out = p.phonemize("hello world").expect("phonemize");
        assert!(!out.is_empty());
        // Hard-code a common substring: espeak-ng's "hello"
        // is "həlˈoʊ" — accept any IPA output containing an
        // IPA-shaped rendition of "hello".
        assert!(
            out.chars().any(|c| !c.is_ascii()),
            "expected non-ASCII IPA characters in output: {out:?}"
        );
    }
}
