//! ICU-aware text tokenizer for FTS5 pre-processing.
//!
//! FTS5 ships with the `unicode61 remove_diacritics 2` tokenizer
//! bundled, which handles Latin + Cyrillic + Greek + Hebrew word
//! boundaries fine but splits CJK into single characters (too
//! fine-grained for phrase search) and misses Thai / Khmer / Lao
//! word boundaries entirely.
//!
//! Rather than rebuild `libsqlite3-sys` with `-DSQLITE_ENABLE_ICU`
//! (a cross-cutting workspace change outside this crate's control),
//! we pre-tokenize text on the Rust side with `icu_segmenter`,
//! then join the tokens with spaces before handing them to FTS5.
//! FTS5 sees already-segmented input and its own `unicode61`
//! tokenizer just splits on whitespace — same effect as if ICU
//! were linked into SQLite.

use icu_segmenter::WordSegmenter;

/// ICU-aware tokenizer. Splits on Unicode word boundaries per
/// UAX #29 using `icu_segmenter`. Each returned string is one
/// word; punctuation and whitespace are discarded.
pub struct IcuTokenizer;

impl Default for IcuTokenizer {
    fn default() -> Self {
        Self::new()
    }
}

impl IcuTokenizer {
    /// Construct a new tokenizer. The underlying segmenter is
    /// re-created per `tokenize` call because its owned form is
    /// not `Send`/`Sync`; the cost is a static-data lookup, no
    /// allocation.
    pub fn new() -> Self {
        Self
    }

    /// Tokenize `text`; return words in order. Each word is
    /// case-folded to lowercase.
    pub fn tokenize(&self, text: &str) -> Vec<String> {
        let segmenter = WordSegmenter::new_auto(Default::default());
        let iter = segmenter.segment_str(text);
        let boundaries: Vec<usize> = iter.collect();
        let mut words = Vec::new();
        let mut prev = 0usize;
        for boundary in boundaries {
            if boundary > text.len() {
                break;
            }
            let slice = &text[prev..boundary];
            if !slice.is_empty() && is_word(slice) {
                words.push(slice.to_lowercase());
            }
            prev = boundary;
        }
        if prev < text.len() {
            let tail = &text[prev..];
            if is_word(tail) {
                words.push(tail.to_lowercase());
            }
        }
        words
    }

    /// Normalize `text` for FTS5 insertion: space-separated
    /// tokens.
    pub fn normalize(&self, text: &str) -> String {
        self.tokenize(text).join(" ")
    }
}

fn is_word(s: &str) -> bool {
    s.chars().any(|c| c.is_alphanumeric())
}
