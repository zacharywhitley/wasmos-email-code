// Hand-patched eSpeak mispronunciations. Verbatim from
// inference-nodejs/text.js:271-274 — the source of truth is the Node CLI's
// PHONEME_OVERRIDES table. Applied after the host phonemizer returns IPA
// text and before cleaned_text_to_sequence sees it.
//
// This lives in the semantic component (not the host) so bundling
// espeak-ng in Milestone 4.6 doesn't require re-plumbing the overrides.

pub const PHONEME_OVERRIDES: &[(&str, &str)] = &[
    ("sˈæskɐtʃˌuːən", "sɐskˈætʃəwən"),
    ("flʊɹɹˈɛsənt", "flʊˈɹɛsənt"),
];

/// Applies [`PHONEME_OVERRIDES`] in order via plain string replacement,
/// mirroring the JS `.replaceAll(source, replacement)` loop.
pub fn apply_phoneme_overrides(text: &str) -> String {
    let mut out = text.to_string();
    for (src, dst) in PHONEME_OVERRIDES {
        out = out.replace(src, dst);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_saskatchewan() {
        let out = apply_phoneme_overrides("hi sˈæskɐtʃˌuːən there");
        assert_eq!(out, "hi sɐskˈætʃəwən there");
    }

    #[test]
    fn replaces_fluorescent() {
        let out = apply_phoneme_overrides("a flʊɹɹˈɛsənt bulb");
        assert_eq!(out, "a flʊˈɹɛsənt bulb");
    }

    #[test]
    fn leaves_unrelated_text_alone() {
        let s = "nothing to replace here";
        assert_eq!(apply_phoneme_overrides(s), s);
    }

    #[test]
    fn empty_input_returns_empty() {
        assert_eq!(apply_phoneme_overrides(""), "");
    }
}
