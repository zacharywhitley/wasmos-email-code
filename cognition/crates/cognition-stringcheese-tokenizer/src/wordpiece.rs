//! `WordPieceTokenizerAdapter` — bridges
//! `stringcheese_tokenizer_hf::WordPieceTokenizer` into
//! `cognition_llm::Tokenizer`.
//!
//! WordPiece is the tokenizer BERT + its many descendants
//! (RoBERTa, DistilBERT, ELECTRA) use. Surface strings only —
//! subword continuations mark with a configurable prefix
//! (typically `##`).

use std::collections::BTreeMap;

use cognition_llm::{DecodeOptions, EncodeOptions, Tokenizer, TokenizerError};
use stringcheese_tokenizer_hf::wordpiece::{WordPieceDecodeError, WordPieceTokenizer};

/// Variant-precise map from WordPiece's inherent decode-error
/// enum into cognition-llm's normalized taxonomy.
fn map_decode_error(e: WordPieceDecodeError) -> TokenizerError {
    match e {
        WordPieceDecodeError::UnknownId(id) => {
            TokenizerError::InvalidToken(format!("unknown WordPiece token id: {id}"))
        }
        // #[non_exhaustive] fallback — safe default preserves
        // the diagnostic; update this match when stringcheese
        // adds a new variant.
        other => TokenizerError::RuntimeFailure(other.to_string()),
    }
}

/// Wraps a stringcheese WordPiece tokenizer. Caches an
/// id→surface reverse map at construction because WordPiece's
/// stringcheese API exposes only the forward map — reverse
/// lookup would otherwise be O(N) per `token_piece`.
///
/// Options handling mirrors `BpeTokenizerAdapter`:
/// - `EncodeOptions.max_length` truncates after encoding.
/// - `EncodeOptions.add_special_tokens` /
///   `DecodeOptions.skip_special_tokens` are not yet forwarded
///   (deferred until stringcheese exposes an
///   encode-with-override API).
#[derive(Debug, Clone)]
pub struct WordPieceTokenizerAdapter {
    inner: WordPieceTokenizer,
    /// id → surface-string bytes lookup. Built once from the
    /// forward vocab; WordPiece surfaces are always UTF-8 so
    /// the bytes conversion is trivial.
    id_to_bytes: BTreeMap<u32, Vec<u8>>,
}

impl WordPieceTokenizerAdapter {
    pub fn new(inner: WordPieceTokenizer) -> Self {
        let id_to_bytes: BTreeMap<u32, Vec<u8>> = inner
            .vocab()
            .iter()
            .map(|(surface, id)| (*id, surface.as_bytes().to_vec()))
            .collect();
        Self { inner, id_to_bytes }
    }

    pub fn inner(&self) -> &WordPieceTokenizer {
        &self.inner
    }
}

impl Tokenizer for WordPieceTokenizerAdapter {
    fn encode(
        &self,
        text: &str,
        options: &EncodeOptions,
    ) -> Result<Vec<u32>, TokenizerError> {
        // WordPieceTokenizer's inherent encode returns Vec<TokenId>
        // directly (no Encoding wrapper). It doesn't fail — unknown
        // words map to the configured unk id.
        let mut ids = self.inner.encode(text);
        if let Some(cap) = options.max_length {
            ids.truncate(cap as usize);
        }
        Ok(ids)
    }

    fn decode(
        &self,
        tokens: &[u32],
        _options: &DecodeOptions,
    ) -> Result<String, TokenizerError> {
        // WordPieceTokenizer's inherent decode returns
        // WordPieceDecodeError; route through the variant-
        // precise mapper so unknown-id surfaces as
        // InvalidToken (specific) rather than RuntimeFailure
        // (opaque).
        self.inner.decode(tokens).map_err(map_decode_error)
    }

    fn token_piece(&self, token: u32) -> Result<Vec<u8>, TokenizerError> {
        self.id_to_bytes
            .get(&token)
            .cloned()
            .ok_or_else(|| {
                TokenizerError::InvalidToken(format!("token id {token} not in vocab"))
            })
    }

    fn vocabulary_size(&self) -> u32 {
        // Same saturating cast rationale as the BPE adapter:
        // real vocabs are ~30k for BERT.
        self.inner.vocab().len().try_into().unwrap_or(u32::MAX)
    }
}
