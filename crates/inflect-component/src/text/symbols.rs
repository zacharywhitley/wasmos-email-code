// Symbol table for the model's tokenizer. Ported verbatim from
// inference-nodejs/text.js:21-38 / frontend/src/inflect.text.js:17-34.
//
// The table is PAD + PUNCTUATION + LETTERS + LETTERS_IPA, iterated as
// Unicode code points (matching JS's `[...str]` spread). Every character
// in a phoneme string produced by textToPhonemes() must be present, or
// cleaned_text_to_sequence() reports the offender.

const PAD: char = '_';
const PUNCTUATION: &str = ";:,.!?¡¿—…\"«»\u{201C}\u{201D} ";
const LETTERS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
// The trailing subsequence '̩' between the two ' quotes is a combining
// character (U+0329, "COMBINING VERTICAL LINE BELOW"); the JS source
// stores it as its own code point after an apostrophe, and Rust `.chars()`
// yields it separately too.
const LETTERS_IPA: &str = "ɑɐɒæɓʙβɔɕçɗɖðʤəɘɚɛɜɝɞɟʄɡɠɢʛɦɧħɥʜɨɪʝɭɬɫɮʟɱɯɰŋɳɲɴøɵɸθœɶʘɹɺɾɻʀʁɽʂʃʈʧʉʊʋⱱʌɣɤʍχʎʏʑʐʒʔʡʕʢǀǁǂǃˈˌːˑʼʴʰʱʲʷˠˤ˞↓↑→↗↘'\u{0329}'ᵻ";

/// Returns the ordered symbol vocabulary. Index in the returned slice is
/// the model's token id. Rebuilt on demand; call once per session and
/// cache the result if you're iterating.
pub fn symbols() -> Vec<char> {
    let mut out = Vec::with_capacity(1 + PUNCTUATION.chars().count()
        + LETTERS.chars().count() + LETTERS_IPA.chars().count());
    out.push(PAD);
    out.extend(PUNCTUATION.chars());
    out.extend(LETTERS.chars());
    out.extend(LETTERS_IPA.chars());
    out
}

/// Maps a cleaned phoneme string to token ids. Returns the first offending
/// character wrapped in `Err` if any character isn't in the symbol table.
pub fn cleaned_text_to_sequence(cleaned: &str) -> Result<Vec<usize>, char> {
    let table = symbols();
    // Small vocabulary (~180 entries); linear position() is fine.
    cleaned
        .chars()
        .map(|c| table.iter().position(|&s| s == c).ok_or(c))
        .collect()
}

/// Interleaves PAD (id 0) between every id and at both ends when the
/// model's config sets `add_blank`. Ported from
/// inflect.worker.js:122-128.
pub fn add_blank_interspersal(sequence: Vec<usize>) -> Vec<usize> {
    let mut out = vec![0; sequence.len() * 2 + 1];
    for (i, id) in sequence.into_iter().enumerate() {
        out[2 * i + 1] = id;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pad_is_id_zero() {
        assert_eq!(symbols()[0], '_');
    }

    #[test]
    fn punctuation_starts_at_id_one() {
        // First punctuation char in the string is ';'.
        assert_eq!(symbols()[1], ';');
    }

    #[test]
    fn table_size_matches_frontend_count() {
        // 1 pad + 16 punctuation + 52 letters + 109 IPA = 178 total.
        // Verified against the Node CLI: `node -e "const t = require('./text'); console.log(t.symbols.length)"`
        // prints 178.
        let n = symbols().len();
        assert_eq!(PUNCTUATION.chars().count(), 16);
        assert_eq!(LETTERS.chars().count(), 52);
        assert_eq!(LETTERS_IPA.chars().count(), 109);
        assert_eq!(n, 178);
    }

    #[test]
    fn cleaned_text_to_sequence_maps_known_symbols() {
        // "_" (PAD) is id 0; " " (last of PUNCTUATION) is id 16.
        let ids = cleaned_text_to_sequence("_ ").unwrap();
        assert_eq!(ids, vec![0, 16]);
    }

    #[test]
    fn cleaned_text_to_sequence_reports_unknown_char() {
        // '\u{00A0}' (NBSP) is not in the table.
        let err = cleaned_text_to_sequence("A\u{00A0}").unwrap_err();
        assert_eq!(err, '\u{00A0}');
    }

    #[test]
    fn add_blank_interspersal_wraps_with_pad() {
        assert_eq!(add_blank_interspersal(vec![5, 6, 7]), vec![0, 5, 0, 6, 0, 7, 0]);
        assert_eq!(add_blank_interspersal(vec![]), vec![0]);
    }
}
