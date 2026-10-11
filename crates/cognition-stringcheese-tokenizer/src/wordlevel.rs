//! `WordLevelTokenizerAdapter` — bridges
//! `stringcheese_tokenizer_hf::WordLevelTokenizer` into
//! `cognition_llm::Tokenizer`.
//!
//! Word-level is the simplest subword-family tokenizer: one
//! whole word per token, no merging or subword continuation.
//! Common as the fallback for legacy corpora and as the
//! word-lookup layer inside more elaborate pipelines.

use cognition_llm::{DecodeOptions, EncodeOptions, Tokenizer, TokenizerError};
use stringcheese_tokenizer_hf::wordlevel::{
    WordLevelDecodeError, WordLevelEncodeError, WordLevelTokenizer,
};

/// Variant-precise map from WordLevel's inherent encode-error
/// enum into cognition-llm's normalized taxonomy.
fn map_encode_error(e: WordLevelEncodeError) -> TokenizerError {
    match e {
        // Word not in vocab + no unk configured — a bad input
        // for a vocab that can't cover it. §51's `InvalidInput`
        // is the right bucket (the vocab is fine; the caller
        // handed in something it can't represent).
        WordLevelEncodeError::UnknownWord(w) => {
            TokenizerError::InvalidInput(format!("word not in WordLevel vocab: {w:?}"))
        }
        other => TokenizerError::RuntimeFailure(other.to_string()),
    }
}

fn map_decode_error(e: WordLevelDecodeError) -> TokenizerError {
    match e {
        // Token id not in vocab — the specific-token bucket.
        WordLevelDecodeError::UnknownId(id) => {
            TokenizerError::InvalidToken(format!("unknown WordLevel token id: {id}"))
        }
        // Byte-level UTF-8 corruption in the vocab's stored
        // surface. §51's `VocabMismatch` is the closest match —
        // "vocab is internally broken".
        WordLevelDecodeError::InvalidUtf8(id) => {
            TokenizerError::VocabMismatch(format!(
                "WordLevel token id {id} decodes to non-UTF-8 bytes"
            ))
        }
        other => TokenizerError::RuntimeFailure(other.to_string()),
    }
}

/// Wraps a stringcheese WordLevel tokenizer. Reuses
/// `BpeVocabulary` internally (via stringcheese), so
/// `token_piece` / `vocabulary_size` route through the same
/// vocab surface as `BpeTokenizerAdapter`.
#[derive(Debug, Clone)]
pub struct WordLevelTokenizerAdapter {
    inner: WordLevelTokenizer,
}

impl WordLevelTokenizerAdapter {
    pub fn new(inner: WordLevelTokenizer) -> Self {
        Self { inner }
    }

    pub fn inner(&self) -> &WordLevelTokenizer {
        &self.inner
    }
}

impl Tokenizer for WordLevelTokenizerAdapter {
    fn encode(
        &self,
        text: &str,
        options: &EncodeOptions,
    ) -> Result<Vec<u32>, TokenizerError> {
        // WordLevelTokenizer inherent encode returns
        // Result<Vec<TokenId>, WordLevelEncodeError>. Route
        // through the variant-precise mapper so callers see
        // `InvalidInput` for OOV-word failures rather than an
        // opaque runtime-failure category.
        let mut ids = self.inner.encode(text).map_err(map_encode_error)?;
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
        self.inner.decode(tokens).map_err(map_decode_error)
    }

    fn token_piece(&self, token: u32) -> Result<Vec<u8>, TokenizerError> {
        self.inner
            .vocab()
            .bytes(token)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| {
                TokenizerError::InvalidToken(format!("token id {token} not in vocab"))
            })
    }

    fn vocabulary_size(&self) -> u32 {
        self.inner.vocab().len().try_into().unwrap_or(u32::MAX)
    }
}

