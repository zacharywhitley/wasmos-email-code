//! Tests for UnigramTokenizerAdapter.

#![cfg(feature = "hf-loader")]

use cognition_llm::{EncodeOptions, Tokenizer};
use cognition_stringcheese_tokenizer::UnigramTokenizerAdapter;
use stringcheese_tokenizer_hf::hf::UnigramTokenizer;

/// Minimal Unigram vocab. Positions are ids: 0=<unk>, 1=hello,
/// 2=world, 3=he, 4=llo. Enough for Viterbi to have real work.
///
/// SentencePiece scores are log-likelihoods; higher = more
/// likely. Making "hello" MORE likely than the concatenation
/// he+llo forces Viterbi to prefer the single-piece answer.
fn tiny_unigram() -> UnigramTokenizerAdapter {
    let vocab: Vec<(String, f64)> = vec![
        ("<unk>".to_string(), 0.0),
        ("hello".to_string(), -1.0),
        ("world".to_string(), -1.0),
        ("he".to_string(), -3.0),
        ("llo".to_string(), -3.0),
    ];
    let inner = UnigramTokenizer::from_parts(vocab, Some(0)).expect("build unigram");
    UnigramTokenizerAdapter::new(inner)
}

#[test]
fn unigram_vocab_size_matches_entries() {
    assert_eq!(tiny_unigram().vocabulary_size(), 5);
}

#[test]
fn unigram_token_piece_returns_surface_bytes() {
    let a = tiny_unigram();
    assert_eq!(a.token_piece(1).unwrap(), b"hello".to_vec());
    assert_eq!(a.token_piece(2).unwrap(), b"world".to_vec());
    // The subword pieces.
    assert_eq!(a.token_piece(3).unwrap(), b"he".to_vec());
    assert_eq!(a.token_piece(4).unwrap(), b"llo".to_vec());
}

#[test]
fn unigram_token_piece_rejects_out_of_bounds_id() {
    let err = tiny_unigram().token_piece(99).unwrap_err();
    match err {
        cognition_llm::TokenizerError::InvalidToken(msg) => {
            assert!(msg.contains("out of vocab bounds"), "msg: {msg}");
        }
        other => panic!("expected InvalidToken, got {other:?}"),
    }
}

#[test]
fn unigram_encode_prefers_single_piece_when_scored_higher() {
    // "hello" (score -1) beats "he"+"llo" (combined -6) — Viterbi
    // picks id 1 rather than [3, 4].
    let ids = tiny_unigram()
        .encode("hello", &EncodeOptions::default())
        .unwrap();
    assert_eq!(ids, vec![1]);
}

#[test]
fn unigram_max_length_truncates() {
    let a = tiny_unigram();
    let full = a
        .encode("hello world", &EncodeOptions::default())
        .unwrap();
    assert!(full.len() >= 2);
    let capped = a
        .encode(
            "hello world",
            &EncodeOptions {
                max_length: Some(1),
                ..EncodeOptions::default()
            },
        )
        .unwrap();
    assert_eq!(capped.len(), 1);
}

#[test]
fn unigram_dispatches_as_dyn_tokenizer() {
    let tok: Box<dyn Tokenizer> = Box::new(tiny_unigram());
    assert_eq!(tok.vocabulary_size(), 5);
    assert!(!tok
        .encode("hello", &EncodeOptions::default())
        .unwrap()
        .is_empty());
}
