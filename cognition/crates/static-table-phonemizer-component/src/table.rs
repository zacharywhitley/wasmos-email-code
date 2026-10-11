//! Tiny hand-curated word→IPA demo table. Enough for smoke-
//! test paths and the Piper "hello world" demo. NOT a real
//! phonemizer — deployments needing production coverage
//! plug espeak-phonemizer / piper-phonemize-provider.
//!
//! IPA notation follows what espeak-ng emits so a caller
//! that later switches backends sees compatible phoneme
//! strings for at least these common words.

/// Static lookup table. `phf` would be more efficient but
/// this table is small enough that a linear scan on the
/// slice is trivial and keeps the crate zero-dep.
pub const TABLE: &[(&str, &str)] = &[
    // Greetings + core demo vocabulary
    ("hello", "həlˈoʊ"),
    ("world", "wˈɜːld"),
    ("hi", "hˈaɪ"),
    ("hey", "hˈeɪ"),
    ("goodbye", "ɡʊdbˈaɪ"),
    ("bye", "bˈaɪ"),
    // Pronouns
    ("i", "ˈaɪ"),
    ("you", "juː"),
    ("we", "wiː"),
    ("they", "ðˈeɪ"),
    ("he", "hˈiː"),
    ("she", "ʃˈiː"),
    ("it", "ˈɪt"),
    // Common function words
    ("a", "ə"),
    ("the", "ðə"),
    ("is", "ˈɪz"),
    ("are", "ˈɑːɹ"),
    ("was", "wˈɒz"),
    ("were", "wˈɜː"),
    ("to", "tuː"),
    ("of", "ˈʌv"),
    ("in", "ˈɪn"),
    ("on", "ˈɒn"),
    ("at", "ˈæt"),
    ("and", "ˈænd"),
    ("or", "ˈɔːɹ"),
    ("not", "nˈɒt"),
    ("this", "ðˈɪs"),
    ("that", "ðˈæt"),
    // Verbs + demo actions
    ("say", "sˈeɪ"),
    ("said", "sˈɛd"),
    ("speak", "spˈiːk"),
    ("listen", "lˈɪsən"),
    ("hear", "hˈɪɹ"),
    ("test", "tˈɛst"),
    ("testing", "tˈɛstɪŋ"),
    ("one", "wˈʌn"),
    ("two", "tˈuː"),
    ("three", "θɹˈiː"),
    // Cognition domain-flavor
    ("thanks", "θˈæŋks"),
    ("thank", "θˈæŋk"),
    ("yes", "jˈɛs"),
    ("no", "nˈoʊ"),
    ("please", "plˈiːz"),
    ("welcome", "wˈɛlkʌm"),
];

/// Look up one lowercase token; returns None if not in the
/// table. The FallbackPolicy behavior (preserve / skip /
/// error) is applied one layer up in lib.rs.
pub fn lookup(token: &str) -> Option<&'static str> {
    // Linear scan — table is under 60 entries. If it grows
    // past ~200 replace with a phf or const-sorted binary
    // search.
    TABLE
        .iter()
        .find_map(|(k, v)| if *k == token { Some(*v) } else { None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_hits_known_words() {
        assert_eq!(lookup("hello"), Some("həlˈoʊ"));
        assert_eq!(lookup("world"), Some("wˈɜːld"));
    }

    #[test]
    fn lookup_case_sensitive() {
        // Callers must lowercase before lookup — the table
        // stores lowercase-only keys.
        assert_eq!(lookup("Hello"), None);
    }

    #[test]
    fn lookup_misses_unknown() {
        assert_eq!(lookup("supercalifragilisticexpialidocious"), None);
    }
}
