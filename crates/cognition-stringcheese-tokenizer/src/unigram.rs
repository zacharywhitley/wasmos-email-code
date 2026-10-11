//! `UnigramTokenizerAdapter` — bridges
//! `stringcheese_tokenizer_hf::hf::UnigramTokenizer` into
//! `cognition_llm::Tokenizer`.
//!
//! Unigram/SentencePiece is the tokenizer T5, LLaMA (v1),
//! mT5, XLM-RoBERTa, and a large slice of the SentencePiece
//! ecosystem use. Viterbi decoding over a scored vocabulary
//! — different from BPE's merge-priority algorithm.
//!
//! # ID-type wrinkle
//!
//! Unlike stringcheese's other tokenizer types
//! (`WordPieceTokenizer` / `WordLevelTokenizer` / `BpeTokenizer`
//! which all use `TokenId` = u32), the Unigram implementation
//! surfaces its IDs as `usize` because its vocabulary is a
//! `Vec<(String, f64)>` indexed by id. This adapter converts
//! at the boundary: `usize` → `u32` (encode / token_piece) and
//! `u32` → `usize` (decode). Real vocabularies stay well under
//! `u32::MAX`, so the cast is safe in practice; ids that would
//! overflow surface as `TokenizerError::InvalidToken`.

use cognition_llm::{DecodeOptions, EncodeOptions, Tokenizer, TokenizerError};
use stringcheese_tokenizer_hf::hf::{
    UnigramDecodeError, UnigramEncodeError, UnigramTokenizer,
};

/// Variant-precise map from Unigram's inherent encode-error enum
/// into cognition-llm's normalized taxonomy.
fn map_encode_error(e: UnigramEncodeError) -> TokenizerError {
    match e {
        UnigramEncodeError::UntokenizableChar { char_offset } => {
            TokenizerError::InvalidInput(format!(
                "untokenizable char at offset {char_offset} (no unk_id configured)"
            ))
        }
        other => TokenizerError::RuntimeFailure(other.to_string()),
    }
}

fn map_decode_error(e: UnigramDecodeError) -> TokenizerError {
    match e {
        UnigramDecodeError::UnknownId(id) => {
            TokenizerError::InvalidToken(format!("unknown Unigram token id: {id}"))
        }
        other => TokenizerError::RuntimeFailure(other.to_string()),
    }
}

#[derive(Debug, Clone)]
pub struct UnigramTokenizerAdapter {
    inner: UnigramTokenizer,
}

impl UnigramTokenizerAdapter {
    pub fn new(inner: UnigramTokenizer) -> Self {
        Self { inner }
    }

    pub fn inner(&self) -> &UnigramTokenizer {
        &self.inner
    }
}

impl Tokenizer for UnigramTokenizerAdapter {
    fn encode(
        &self,
        text: &str,
        options: &EncodeOptions,
    ) -> Result<Vec<u32>, TokenizerError> {
        let ids_usize = self.inner.encode(text).map_err(map_encode_error)?;
        // usize → u32 conversion. In real vocabularies every id
        // fits (vocabs are ~30k-200k); if a caller somehow
        // constructs a larger one, InvalidToken surfaces at the
        // boundary rather than a silent truncation.
        let mut ids: Vec<u32> = Vec::with_capacity(ids_usize.len());
        for (i, id) in ids_usize.iter().enumerate() {
            let id_u32 = u32::try_from(*id).map_err(|_| {
                TokenizerError::InvalidToken(format!(
                    "token id {id} at position {i} exceeds u32::MAX"
                ))
            })?;
            ids.push(id_u32);
        }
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
        let usize_tokens: Vec<usize> = tokens.iter().map(|t| *t as usize).collect();
        self.inner.decode(&usize_tokens).map_err(map_decode_error)
    }

    fn token_piece(&self, token: u32) -> Result<Vec<u8>, TokenizerError> {
        let ix = token as usize;
        self.inner
            .vocab()
            .get(ix)
            .map(|(surface, _score)| surface.as_bytes().to_vec())
            .ok_or_else(|| {
                TokenizerError::InvalidToken(format!(
                    "token id {token} out of vocab bounds ({} entries)",
                    self.inner.vocab().len()
                ))
            })
    }

    fn vocabulary_size(&self) -> u32 {
        // Same saturating cast rationale as the sibling adapters.
        self.inner.vocab().len().try_into().unwrap_or(u32::MAX)
    }
}
