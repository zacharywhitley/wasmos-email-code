//! Pure-Rust wasi-p2 component exporting the
//! `tegmentum:ai/phonemize` seam via a small hand-curated
//! word→IPA table (`crate::table`).
//!
//! Sibling to `webrtc-vad-component` — same shape (pure
//! Rust, no external deps, self-contained wasi-p2
//! component). Registration in a real deployment goes
//! through a wasmtime embedder that implements the native
//! `Phonemizer` trait; see `cognition-phonemize` for the
//! trait and `crates/cognition-webrtc-vad-wasm-detector`
//! for the analogous embedder pattern.

#[allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "static-table-phonemizer-component",
        path: "wit",
        generate_all,
    });
}
mod table;

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::phonemize::{
    Guest as PhonemizeGuest, PhonemizeError,
};

struct Component;

impl PhonemizeGuest for Component {
    fn phonemize(text: String, voice: String) -> Result<String, PhonemizeError> {
        // Voice is accepted but ignored — the static table
        // is en-US only. A real backend would branch on the
        // BCP-47 voice code; documenting that here for the
        // caller's sake:
        if !voice.is_empty() && !voice.starts_with("en") {
            return Err(PhonemizeError::Unsupported(format!(
                "static-table-phonemizer: only en-* voices supported; got {voice:?}"
            )));
        }

        if text.is_empty() {
            return Ok(String::new());
        }

        // Tokenize on ASCII whitespace + punctuation, look
        // up each token lowercase, preserve unknown tokens
        // verbatim (matches the native StaticTablePhonemizer's
        // FallbackPolicy::Preserve default so a caller can
        // sanity-check output visually).
        let mut out = String::new();
        for (i, token) in tokenize(&text).enumerate() {
            if i > 0 {
                out.push(' ');
            }
            let key = token.to_lowercase();
            match table::lookup(&key) {
                Some(ipa) => out.push_str(ipa),
                None => out.push_str(token), // preserve unknown verbatim
            }
        }
        Ok(out.trim().to_string())
    }
}

/// Tokenize on Unicode whitespace + ASCII punctuation.
/// Copied verbatim from `cognition-phonemize::tokenize` to
/// keep this crate zero-dep. Punctuation is dropped from
/// the output stream.
fn tokenize(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| c.is_whitespace() || c.is_ascii_punctuation())
        .filter(|t| !t.is_empty())
}

#[cfg(target_arch = "wasm32")]
bindings::export!(Component with_types_in bindings);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_splits_on_whitespace_and_punct() {
        let toks: Vec<_> = tokenize("hello, world!").collect();
        assert_eq!(toks, ["hello", "world"]);
    }

    #[test]
    fn known_words_yield_ipa() {
        let out = Component::phonemize("hello world".into(), "en-us".into())
            .expect("known words should succeed");
        assert_eq!(out, "həlˈoʊ wˈɜːld");
    }

    #[test]
    fn unknown_words_preserved_verbatim() {
        let out =
            Component::phonemize("hello xylophone".into(), "en-us".into())
                .expect("preserve fallback");
        // xylophone isn't in the table so it comes back as-is.
        assert_eq!(out, "həlˈoʊ xylophone");
    }

    #[test]
    fn empty_input_returns_empty() {
        let out = Component::phonemize("".into(), "en-us".into()).unwrap();
        assert_eq!(out, "");
    }

    #[test]
    fn non_english_voice_rejected() {
        let out = Component::phonemize("hello".into(), "de".into());
        assert!(matches!(out, Err(PhonemizeError::Unsupported(_))));
    }

    #[test]
    fn empty_voice_accepted() {
        // Callers who don't care about voice pass "".
        let out = Component::phonemize("hello".into(), "".into()).unwrap();
        assert_eq!(out, "həlˈoʊ");
    }
}
