//! Word splitter — ports GLiNER's `WhitespaceTokenSplitter` regex
//! (`\w+(?:[-_]\w+)*|\S`) so we can compute the same `num_words` and
//! per-word char ranges the Python data-processor uses when it builds
//! `words_mask`, `text_lengths`, `span_idx`, and — critically — when
//! it maps span-classifier logits' word indices back to char offsets.
//!
//! `\w` is intentionally the Unicode-aware `is_alphanumeric || '_'`
//! to match Python's default regex mode (equivalent to `re.UNICODE`).
//!
//! # Upstream sibling
//!
//! The same splitter also ships in `stringcheese-tokenizer-hf` as
//! `RegexPreTokenizer::gliner_words()` / `GLINER_WORDS_PATTERN`
//! (stringcheese main, backed by `fancy-regex`).
//!
//! We deliberately keep this local `Vec<char>` walker rather than
//! taking that dep for two reasons:
//!
//!   1. **Wasm size.** `fancy-regex` pulls in the regex VM +
//!      `unicode-general-category`. This crate compiles to a
//!      wasm32 component that ships to the browser; a hand-rolled
//!      100-line walker is measurably smaller than the regex dep.
//!   2. **Distribution.** `stringcheese-tokenizer-hf` isn't
//!      published to crates.io, so consuming it means a `path` or
//!      git dep across sibling checkouts — operational complexity
//!      the panel doesn't need. If stringcheese ships a released
//!      wasm-friendly split of the tokenizer subsystem later, this
//!      file becomes the swap-out point.
//!
//! Keep both in sync by copying test cases and pattern semantics
//! when either side changes.

/// A word in the original text with its inclusive-start / exclusive-
/// end BYTE offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub start: u32,
    pub end: u32,
}

/// Split `text` into words using GLiNER's default splitter regex.
pub fn split_words(text: &str) -> Vec<Word> {
    // Collect (byte_offset, char) pairs so we can walk char-by-char
    // while still emitting BYTE offsets (chars can be multi-byte and
    // the model's `predict_entities` returns byte offsets, matching
    // Python's str-index behavior on ASCII-only text and the natural
    // UTF-8 handling we want on non-ASCII).
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let n = chars.len();
    let text_len = text.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        let (byte_start, ch) = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if is_word_char(ch) {
            // \w+(?:[-_]\w+)*
            let mut j = i + 1;
            loop {
                while j < n && is_word_char(chars[j].1) {
                    j += 1;
                }
                // Optional (?:[-_]\w+) — glue on if there's a `-` or `_`
                // followed by another word char.
                if j < n
                    && (chars[j].1 == '-' || chars[j].1 == '_')
                    && j + 1 < n
                    && is_word_char(chars[j + 1].1)
                {
                    j += 2;
                } else {
                    break;
                }
            }
            let end_byte = if j < n { chars[j].0 } else { text_len };
            out.push(Word {
                start: byte_start as u32,
                end: end_byte as u32,
            });
            i = j;
        } else {
            // \S — any single non-word, non-whitespace char (punctuation)
            let end_byte = if i + 1 < n { chars[i + 1].0 } else { text_len };
            out.push(Word {
                start: byte_start as u32,
                end: end_byte as u32,
            });
            i += 1;
        }
    }
    out
}

#[inline]
fn is_word_char(c: char) -> bool {
    // Python's default `\w` in `re.UNICODE` is `[a-zA-Z0-9_]` extended
    // to any Unicode letter/digit.
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strs<'a>(text: &'a str, ws: &[Word]) -> Vec<&'a str> {
        ws.iter()
            .map(|w| &text[w.start as usize..w.end as usize])
            .collect()
    }

    #[test]
    fn reference_input_matches_python_words_splitter() {
        // Ground truth captured from the gliner package's own
        // WordsSplitter (see run of `words_splitter(text)` in
        // scripts/compute_gliner_reference.py flow):
        //   [('Bill', 0, 4), ('Gates', 5, 10), ('founded', 11, 18),
        //    ('Microsoft', 19, 28), ('in', 29, 31),
        //    ('Albuquerque', 32, 43), ('in', 44, 46),
        //    ('1975', 47, 51), ('.', 51, 52)]
        let text = "Bill Gates founded Microsoft in Albuquerque in 1975.";
        let ws = split_words(text);
        assert_eq!(
            strs(text, &ws),
            vec!["Bill", "Gates", "founded", "Microsoft", "in", "Albuquerque", "in", "1975", "."]
        );
        assert_eq!(ws[0], Word { start: 0, end: 4 });
        assert_eq!(ws[3], Word { start: 19, end: 28 });
        assert_eq!(ws[7], Word { start: 47, end: 51 });
        assert_eq!(ws[8], Word { start: 51, end: 52 });
    }

    #[test]
    fn hyphenated_and_underscored_stay_glued() {
        let text = "state-of-the-art some_var and-punct";
        let ws = split_words(text);
        assert_eq!(
            strs(text, &ws),
            vec!["state-of-the-art", "some_var", "and-punct"]
        );
    }

    #[test]
    fn punctuation_each_becomes_its_own_word() {
        let text = "Hello, world!";
        let ws = split_words(text);
        assert_eq!(strs(text, &ws), vec!["Hello", ",", "world", "!"]);
    }

    #[test]
    fn empty_and_whitespace_only() {
        assert!(split_words("").is_empty());
        assert!(split_words("   \n\t  ").is_empty());
    }

    #[test]
    fn unicode_letters_are_word_chars() {
        let text = "café ñoño";
        let ws = split_words(text);
        assert_eq!(strs(text, &ws), vec!["café", "ñoño"]);
    }
}
