//! `BpeTokenizerAdapter` — bridges
//! `stringcheese_tokenizer_hf::BpeTokenizer` into
//! `cognition_llm::Tokenizer`.

use cognition_llm::{DecodeOptions, EncodeOptions, Tokenizer, TokenizerError};
use stringcheese_tokenizer::Tokenizer as ScTokenizer;
use stringcheese_tokenizer_hf::BpeTokenizer;

/// Wraps a stringcheese BPE tokenizer to satisfy the Cognition
/// tokenizer contract. Encodes text → `Vec<u32>`, decodes back to
/// `String`, and exposes per-token byte lookup + vocab size — the
/// full four-method surface that pipeline stages, LLM engines, and
/// prompt-size estimators consume.
///
/// Options:
/// - `EncodeOptions::add_special_tokens` — not yet forwarded to
///   stringcheese; the wrapped tokenizer's own special-token config
///   is used verbatim. Follow-on: honor the caller's override once
///   stringcheese exposes an encode-with-add-special-tokens API.
/// - `EncodeOptions::max_length` — enforced after encoding by
///   truncating `ids`. Fast path — no re-encode.
/// - `DecodeOptions::skip_special_tokens` — same status: relies on
///   the wrapped tokenizer's default decoder behavior for now.
#[derive(Debug, Clone)]
pub struct BpeTokenizerAdapter {
    inner: BpeTokenizer,
}

impl BpeTokenizerAdapter {
    /// Wrap a fully-constructed `BpeTokenizer`. Caller is
    /// responsible for merges + vocab + special tokens; this crate
    /// stays out of the construction path so callers can reuse
    /// stringcheese's builders and `tokenizer.json` loader without
    /// going through us.
    pub fn new(inner: BpeTokenizer) -> Self {
        Self { inner }
    }

    /// Borrow the wrapped BpeTokenizer for callers that need
    /// access to stringcheese-only functionality (chain rules,
    /// truncation config introspection, etc.) without breaking
    /// the adapter shell.
    pub fn inner(&self) -> &BpeTokenizer {
        &self.inner
    }

    /// Parse a Hugging Face `tokenizer.json` string and wrap the
    /// resulting BPE tokenizer.
    ///
    /// The wrapped file must have `model.type == "BPE"`. Other
    /// model types (WordPiece, Unigram/SentencePiece) surface as
    /// [`TokenizerError::InvalidInput`] with the underlying
    /// stringcheese diagnostic — a follow-on batch adds sibling
    /// `WordPieceTokenizerAdapter` / `SentencePieceTokenizerAdapter`
    /// with their own dispatch entry points.
    ///
    /// Available only under the `hf-loader` feature — pulls in
    /// stringcheese's JSON parser + Unicode normalizer.
    #[cfg(feature = "hf-loader")]
    pub fn from_hf_json(json: &str) -> Result<Self, TokenizerError> {
        let config = stringcheese_tokenizer_hf::hf::parse_tokenizer_json(json).map_err(|e| {
            TokenizerError::InvalidInput(format!("parse tokenizer.json: {e}"))
        })?;
        let bpe = stringcheese_tokenizer_hf::hf::to_bpe_tokenizer(&config).map_err(|e| {
            TokenizerError::InvalidInput(format!("materialize BPE: {e}"))
        })?;
        Ok(Self::new(bpe))
    }

    /// Read a `tokenizer.json` file from disk and wrap the
    /// resulting BPE tokenizer.
    ///
    /// Available only under the `hf-loader` feature. Filesystem
    /// errors surface as [`TokenizerError::RuntimeFailure`] with
    /// the path in the message so failures point at the specific
    /// file the caller passed.
    #[cfg(feature = "hf-loader")]
    pub fn from_hf_json_file(path: impl AsRef<std::path::Path>) -> Result<Self, TokenizerError> {
        let path = path.as_ref();
        let json = std::fs::read_to_string(path).map_err(|e| {
            TokenizerError::RuntimeFailure(format!("read {}: {e}", path.display()))
        })?;
        Self::from_hf_json(&json)
    }
}

impl Tokenizer for BpeTokenizerAdapter {
    fn encode(
        &self,
        text: &str,
        options: &EncodeOptions,
    ) -> Result<Vec<u32>, TokenizerError> {
        let mut ids = self
            .inner
            .encode(text)
            .map_err(map_sc_error)?
            .ids;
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
        self.inner.decode(tokens).map_err(map_sc_error)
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
        // stringcheese returns usize; the WIT contract is u32.
        // 4 GiB of vocab entries is untenable so a saturating
        // cast is safe (real vocabs are ~50k-200k).
        self.inner.vocab().len().try_into().unwrap_or(u32::MAX)
    }
}

/// Variant-precise map from stringcheese's `TokenizerError`
/// taxonomy into cognition-llm's normalized `TokenizerError`
/// (§51). Kept `pub(crate)` so sibling adapters (WordPiece,
/// WordLevel, Unigram) share exactly one mapping — the
/// normalized category a caller matches on stays consistent
/// across all four algorithm bridges.
///
/// # Mapping
///
/// - `InvalidUtf8` → `InvalidInput` (garbage input surface —
///   the caller passed something the tokenizer couldn't
///   consume; matches OpenAI-side semantics for malformed
///   payloads).
/// - `UnknownToken(s)` → `InvalidToken` (a specific token id
///   or surface string wasn't in the vocab; §51 has
///   `InvalidToken` as the exact bucket).
/// - `DisallowedSpecialToken(s)` → `InvalidInput` (caller
///   passed a special-token surface with a policy that rejects
///   it — the input is the problem, not the vocab).
/// - `VocabularyMismatch` → `VocabMismatch` (loader-side
///   corruption or shape mismatch; the exact category exists
///   for this).
/// - `AllocationFailed` → `RuntimeFailure` (`OOM`) — no
///   dedicated variant.
/// - `Other(msg)` → `RuntimeFailure` (opaque; message
///   preserved).
///
/// The non-exhaustive stringcheese enum means a future variant
/// falls through to `RuntimeFailure` with the Display form,
/// which is the safe default (no silent data-loss;
/// diagnostics preserved).
pub(crate) fn map_sc_error(e: stringcheese_tokenizer::TokenizerError) -> TokenizerError {
    use stringcheese_tokenizer::TokenizerError as Sc;
    match e {
        Sc::InvalidUtf8 => TokenizerError::InvalidInput("invalid utf-8".into()),
        Sc::UnknownToken(s) => {
            TokenizerError::InvalidToken(format!("unknown token: {s}"))
        }
        Sc::DisallowedSpecialToken(s) => {
            TokenizerError::InvalidInput(format!("disallowed special token: {s}"))
        }
        Sc::VocabularyMismatch => TokenizerError::VocabMismatch(
            "merge table / vocabulary internally inconsistent".into(),
        ),
        Sc::AllocationFailed => TokenizerError::RuntimeFailure("allocation failed".into()),
        Sc::Other(msg) => TokenizerError::RuntimeFailure(msg.to_string()),
        // #[non_exhaustive] fallback — a stringcheese release
        // that adds a new variant surfaces here with the
        // Display form preserved. Update the match above to
        // pick the closest normalized bucket when this fires.
        other => TokenizerError::RuntimeFailure(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stringcheese_tokenizer::TokenizerError as Sc;

    #[test]
    fn map_invalid_utf8() {
        assert!(matches!(
            map_sc_error(Sc::InvalidUtf8),
            TokenizerError::InvalidInput(msg) if msg.contains("utf-8")
        ));
    }

    #[test]
    fn map_unknown_token_preserves_surface() {
        let mapped = map_sc_error(Sc::UnknownToken("<oops>".into()));
        assert!(matches!(&mapped, TokenizerError::InvalidToken(msg) if msg.contains("<oops>")));
    }

    #[test]
    fn map_disallowed_special_preserves_surface() {
        let mapped = map_sc_error(Sc::DisallowedSpecialToken("<|endoftext|>".into()));
        assert!(matches!(&mapped, TokenizerError::InvalidInput(msg) if msg.contains("<|endoftext|>")));
    }

    #[test]
    fn map_vocabulary_mismatch() {
        assert!(matches!(
            map_sc_error(Sc::VocabularyMismatch),
            TokenizerError::VocabMismatch(_)
        ));
    }

    #[test]
    fn map_allocation_failed_to_runtime_failure() {
        assert!(matches!(
            map_sc_error(Sc::AllocationFailed),
            TokenizerError::RuntimeFailure(_)
        ));
    }

    #[test]
    fn map_other_preserves_message() {
        let mapped = map_sc_error(Sc::Other("weird thing"));
        assert!(matches!(&mapped, TokenizerError::RuntimeFailure(msg) if msg.contains("weird thing")));
    }
}
