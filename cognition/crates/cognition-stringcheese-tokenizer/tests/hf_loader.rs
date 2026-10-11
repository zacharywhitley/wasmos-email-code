//! Tests for the tokenizer.json convenience loader — feature-gated.

#![cfg(feature = "hf-loader")]

use cognition_llm::{EncodeOptions, Tokenizer};
use cognition_stringcheese_tokenizer::BpeTokenizerAdapter;

// ── Self-contained inline fixture ────────────────────────────

/// A tiny synthetic tokenizer.json — byte-alphabet BPE with one
/// merge. Same shape as the stringcheese fixtures but small
/// enough to keep the test file self-contained.
///
/// Vocab: 3 specials + 256 byte-fallback tokens + 1 merged token
/// = 260 entries. One merge rule: `<0x63>` (c) + `<0x61>` (a).
fn tiny_hf_json() -> String {
    // Build the byte-alphabet vocab block programmatically —
    // hand-writing 256 lines would be silly. IDs 3..=258 map
    // to <0x00>..<0xFF>; id 259 is the merged "ca".
    let mut vocab_entries = String::from(
        "\"<unk>\":0,\"<s>\":1,\"</s>\":2",
    );
    for b in 0u16..=255 {
        vocab_entries.push(',');
        vocab_entries.push_str(&format!("\"<0x{:02X}>\":{}", b, 3 + b));
    }
    vocab_entries.push_str(",\"ca\":259");

    format!(
        r#"{{
  "version": "1.0",
  "truncation": null,
  "padding": null,
  "added_tokens": [
    {{"id":0,"content":"<unk>","single_word":false,"lstrip":false,"rstrip":false,"normalized":false,"special":true}},
    {{"id":1,"content":"<s>","single_word":false,"lstrip":false,"rstrip":false,"normalized":false,"special":true}},
    {{"id":2,"content":"</s>","single_word":false,"lstrip":false,"rstrip":false,"normalized":false,"special":true}}
  ],
  "normalizer": null,
  "pre_tokenizer": null,
  "post_processor": null,
  "decoder": null,
  "model": {{
    "type": "BPE",
    "vocab": {{{vocab_entries}}},
    "merges": ["c a"],
    "byte_fallback": true
  }}
}}"#
    )
}

#[test]
fn from_hf_json_loads_synthetic_bpe() {
    let json = tiny_hf_json();
    let adapter = BpeTokenizerAdapter::from_hf_json(&json)
        .expect("synthetic tokenizer.json must parse");
    // 3 specials + 256 byte-fallback + 1 merged ≤ vocab size
    // (stringcheese may add its own reserved entries, so
    // check the ballpark).
    let vs = adapter.vocabulary_size();
    assert!(
        vs >= 260,
        "expected at least 260 vocab entries, got {vs}"
    );
}

#[test]
fn from_hf_json_encode_uses_loaded_merges() {
    let adapter = BpeTokenizerAdapter::from_hf_json(&tiny_hf_json())
        .expect("synthetic tokenizer.json must parse");
    // "ca" should produce ONE token (the merged pair, id 259)
    // rather than two (c + a). If the merge didn't load,
    // we'd get 2 tokens.
    let ids = adapter.encode("ca", &EncodeOptions::default()).unwrap();
    assert_eq!(
        ids.len(),
        1,
        "merge did not apply — expected 1 token for \"ca\", got {ids:?}"
    );
}

#[test]
fn from_hf_json_rejects_malformed_json() {
    let err = BpeTokenizerAdapter::from_hf_json("{not: valid: json").unwrap_err();
    assert!(matches!(
        err,
        cognition_llm::TokenizerError::InvalidInput(_)
    ));
}

#[test]
fn from_hf_json_file_missing_path_surfaces_runtime_failure() {
    let err = BpeTokenizerAdapter::from_hf_json_file(
        "/nonexistent/definitely-not-a-tokenizer.json",
    )
    .unwrap_err();
    match err {
        cognition_llm::TokenizerError::RuntimeFailure(msg) => {
            assert!(msg.contains("nonexistent"), "path should appear in error: {msg}");
        }
        other => panic!("expected RuntimeFailure, got {other:?}"),
    }
}

// ── Real stringcheese conformance fixture ────────────────────

/// Load the stringcheese-tokenizer-hf conformance fixture. This
/// is a real synthetic BPE with a full byte alphabet + specials,
/// exercising the loader against the same JSON shape stringcheese
/// tests it against upstream.
///
/// Path is relative to this test file at
/// crates/cognition-stringcheese-tokenizer/tests/, walking to the
/// sibling ~/git/stringcheese/ workspace.
const STRINGCHEESE_FIXTURE: &str = "../../../../stringcheese/crates/\
    stringcheese-tokenizer-hf/tests/conformance/vocabs/\
    bpe-byte-fallback-synth/tokenizer.json";

#[test]
fn from_hf_json_file_loads_real_stringcheese_fixture() {
    // Manifest-directory-relative path; CARGO_MANIFEST_DIR points at
    // this crate root, so we walk from crates/cognition-stringcheese-
    // tokenizer/ up to the sibling stringcheese repo.
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(STRINGCHEESE_FIXTURE);
    if !path.exists() {
        eprintln!(
            "SKIP: stringcheese fixture not at {}",
            path.display()
        );
        return;
    }
    let adapter = BpeTokenizerAdapter::from_hf_json_file(&path)
        .unwrap_or_else(|e| panic!("load {}: {e}", path.display()));
    // Sanity: vocab is non-trivial + can encode + decode
    // something round-tripped.
    assert!(adapter.vocabulary_size() > 256);
    // "hello" should tokenize into a few ids (any layout is
    // fine — we just want the pipeline to run end-to-end).
    let ids = adapter.encode("hello", &EncodeOptions::default()).unwrap();
    assert!(!ids.is_empty(), "encode returned empty for 'hello'");
}
