//! ICU-aware tokenizer — Unicode word boundaries for CJK, Thai,
//! and Latin text.

use wasmos_email_store::IcuTokenizer;

#[test]
fn latin_text_splits_on_whitespace_and_punctuation() {
    let t = IcuTokenizer::new();
    let out = t.tokenize("Hello, world! This is a test.");
    assert_eq!(
        out,
        vec!["hello", "world", "this", "is", "a", "test"]
    );
}

#[test]
fn case_folded_to_lowercase() {
    let t = IcuTokenizer::new();
    let out = t.tokenize("Invoice: March");
    assert!(out.iter().all(|w| w.chars().all(|c| !c.is_uppercase())));
}

#[test]
fn cjk_han_splits_on_character_boundaries() {
    // Simplified Chinese: "你好世界" (hello world). icu_segmenter
    // without a dictionary splits per character; even that beats
    // SQLite's default which produces nothing for CJK.
    let t = IcuTokenizer::new();
    let out = t.tokenize("你好世界");
    assert!(!out.is_empty(), "CJK tokenization produced nothing");
    // Every token is a non-empty Unicode word.
    assert!(out.iter().all(|w| !w.is_empty()));
}

#[test]
fn normalize_joins_tokens_with_spaces() {
    let t = IcuTokenizer::new();
    let normalized = t.normalize("Hello,  world !");
    assert_eq!(normalized, "hello world");
}

#[test]
fn diacritics_are_preserved() {
    // Our normalizer doesn't strip diacritics — that policy stays
    // with FTS5's `remove_diacritics` setting applied downstream.
    let t = IcuTokenizer::new();
    let out = t.tokenize("café résumé");
    assert_eq!(out, vec!["café", "résumé"]);
}
