//! Tests for WordPieceTokenizerAdapter + WordLevelTokenizerAdapter.
//!
//! Same self-contained pattern as bpe_adapter.rs — build tiny
//! in-place tokenizers, verify the four cognition_llm::Tokenizer
//! methods behave. Feature-gated (same gate as the adapters).

#![cfg(feature = "hf-loader")]

use cognition_llm::{EncodeOptions, Tokenizer};
use cognition_stringcheese_tokenizer::{
    WordLevelTokenizerAdapter, WordPieceTokenizerAdapter,
};
use stringcheese_tokenizer_hf::{
    wordlevel::WordLevelTokenizer, wordpiece::WordPieceTokenizer,
};

// ── WordPiece ──────────────────────────────────────────────

/// Minimal WordPiece vocab covering [UNK] + "hello" + the
/// subword pieces of "helper" (he + ##lp + ##er) so the
/// tokenizer has something meaningful to greedy-match.
fn tiny_wordpiece() -> WordPieceTokenizerAdapter {
    let vocab: Vec<(String, u32)> = vec![
        ("[UNK]".to_string(), 0),
        ("hello".to_string(), 1),
        ("he".to_string(), 2),
        ("##lp".to_string(), 3),
        ("##er".to_string(), 4),
    ];
    let inner = WordPieceTokenizer::from_parts(
        vocab,
        /* unk_token_id */ 0,
        /* continuing_subword_prefix */ "##".to_string(),
        /* max_input_chars_per_word */ 100,
    )
    .expect("build wordpiece");
    WordPieceTokenizerAdapter::new(inner)
}

#[test]
fn wordpiece_vocab_size_matches_entries() {
    // 5 entries: [UNK] + hello + he + ##lp + ##er
    assert_eq!(tiny_wordpiece().vocabulary_size(), 5);
}

#[test]
fn wordpiece_token_piece_returns_surface_bytes() {
    let a = tiny_wordpiece();
    assert_eq!(a.token_piece(1).unwrap(), b"hello".to_vec());
    assert_eq!(a.token_piece(3).unwrap(), b"##lp".to_vec());
}

#[test]
fn wordpiece_token_piece_rejects_unknown_id() {
    let err = tiny_wordpiece().token_piece(999).unwrap_err();
    assert!(matches!(
        err,
        cognition_llm::TokenizerError::InvalidToken(_)
    ));
}

#[test]
fn wordpiece_encode_hello_returns_that_id() {
    // "hello" as a whole word matches its own vocab entry.
    let ids = tiny_wordpiece()
        .encode("hello", &EncodeOptions::default())
        .unwrap();
    assert_eq!(ids, vec![1]);
}

#[test]
fn wordpiece_max_length_truncates() {
    let a = tiny_wordpiece();
    // Two tokens: "hello hello" → [1, 1]
    let full = a
        .encode("hello hello", &EncodeOptions::default())
        .unwrap();
    assert_eq!(full.len(), 2);
    let capped = a
        .encode(
            "hello hello",
            &EncodeOptions {
                max_length: Some(1),
                ..EncodeOptions::default()
            },
        )
        .unwrap();
    assert_eq!(capped, vec![1]);
}

// ── WordLevel ──────────────────────────────────────────────

fn tiny_wordlevel() -> WordLevelTokenizerAdapter {
    let vocab: Vec<(String, u32)> = vec![
        ("[UNK]".to_string(), 0),
        ("hello".to_string(), 1),
        ("world".to_string(), 2),
    ];
    let inner = WordLevelTokenizer::from_parts(vocab, Some(0)).expect("build wordlevel");
    WordLevelTokenizerAdapter::new(inner)
}

#[test]
fn wordlevel_vocab_size_matches_entries() {
    assert_eq!(tiny_wordlevel().vocabulary_size(), 3);
}

#[test]
fn wordlevel_token_piece_returns_surface_bytes() {
    let a = tiny_wordlevel();
    assert_eq!(a.token_piece(1).unwrap(), b"hello".to_vec());
    assert_eq!(a.token_piece(2).unwrap(), b"world".to_vec());
}

#[test]
fn wordlevel_token_piece_rejects_unknown_id() {
    let err = tiny_wordlevel().token_piece(42).unwrap_err();
    assert!(matches!(
        err,
        cognition_llm::TokenizerError::InvalidToken(_)
    ));
}

#[test]
fn wordlevel_encode_known_words() {
    let ids = tiny_wordlevel()
        .encode("hello world", &EncodeOptions::default())
        .unwrap();
    assert_eq!(ids, vec![1, 2]);
}

// ── Trait-object dispatch (both adapters) ──────────────────

#[test]
fn both_adapters_dispatch_as_dyn_tokenizer() {
    // Pipeline stages accept Box<dyn Tokenizer>; verify both
    // adapter types honor that shape.
    let tokenizers: Vec<Box<dyn Tokenizer>> = vec![
        Box::new(tiny_wordpiece()),
        Box::new(tiny_wordlevel()),
    ];
    for t in &tokenizers {
        assert!(t.vocabulary_size() > 0);
    }
}
