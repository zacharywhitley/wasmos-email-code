//! End-to-end test of BpeTokenizerAdapter against a tiny
//! in-place BPE. Uses the same shape stringcheese's own doctest
//! demonstrates so there's no external artifact dependency.

use cognition_llm::{DecodeOptions, EncodeOptions, Tokenizer};
use cognition_stringcheese_tokenizer::BpeTokenizerAdapter;
use stringcheese_tokenizer_hf::{BpeMergeTable, BpeTokenizer, BpeVocabulary};

/// Build the tiniest BPE that has:
/// - The byte alphabet (ids 0..=255)
/// - One merge: "c" + "a" → id 256 ("ca")
///
/// Enough vocab to encode "cat" as [256, b't'] and prove
/// round-trip.
fn tiny_bpe() -> BpeTokenizer {
    let mut vocab = BpeVocabulary::new();
    vocab.ensure_byte_alphabet(0).unwrap();
    vocab.insert(256, b"ca".to_vec()).unwrap();

    let mut merges = BpeMergeTable::new();
    merges.insert(b"c".to_vec(), b"a".to_vec(), 0);

    BpeTokenizer::from_parts(merges, vocab)
}

fn adapter() -> BpeTokenizerAdapter {
    BpeTokenizerAdapter::new(tiny_bpe())
}

// ── §15 four-method surface ──────────────────────────────────

#[test]
fn encode_produces_expected_ids_from_bpe_merge() {
    // "cat" should merge to [256 (ca), b't' (116)] per the
    // stringcheese doctest shape.
    let ids = adapter().encode("cat", &EncodeOptions::default()).unwrap();
    assert_eq!(ids, vec![256, u32::from(b't')]);
}

#[test]
fn decode_round_trips_encoded_ids() {
    let a = adapter();
    let ids = a.encode("cat", &EncodeOptions::default()).unwrap();
    let out = a.decode(&ids, &DecodeOptions::default()).unwrap();
    assert_eq!(out, "cat");
}

#[test]
fn token_piece_returns_byte_surface_form() {
    let a = adapter();
    // Byte-alphabet tokens: id N < 256 → single byte N
    assert_eq!(a.token_piece(u32::from(b't')).unwrap(), b"t".to_vec());
    // Merged token 256 → "ca"
    assert_eq!(a.token_piece(256).unwrap(), b"ca".to_vec());
}

#[test]
fn token_piece_rejects_unknown_id() {
    // id > current vocab must surface InvalidToken, not panic.
    let err = adapter().token_piece(9999).unwrap_err();
    assert!(matches!(
        err,
        cognition_llm::TokenizerError::InvalidToken(_)
    ));
}

#[test]
fn vocabulary_size_matches_vocab_len() {
    // 256 byte alphabet + 1 merge = 257 total.
    assert_eq!(adapter().vocabulary_size(), 257);
}

// ── EncodeOptions plumbing ───────────────────────────────────

#[test]
fn max_length_truncates_after_encoding() {
    let a = adapter();
    let full = a.encode("cat", &EncodeOptions::default()).unwrap();
    assert_eq!(full.len(), 2);
    let capped = a
        .encode(
            "cat",
            &EncodeOptions {
                max_length: Some(1),
                ..EncodeOptions::default()
            },
        )
        .unwrap();
    assert_eq!(capped, vec![256]);
}

// ── Trait-object dispatch ───────────────────────────────────

#[test]
fn adapter_dispatches_as_dyn_tokenizer() {
    // Pipeline stages / adapter code will hold
    // `Box<dyn Tokenizer>` — verify the object-safe path.
    let tok: Box<dyn Tokenizer> = Box::new(adapter());
    let ids = tok.encode("cat", &EncodeOptions::default()).unwrap();
    assert!(!ids.is_empty());
    assert!(tok.vocabulary_size() > 0);
}
