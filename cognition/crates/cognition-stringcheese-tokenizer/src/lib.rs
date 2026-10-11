//! `cognition-stringcheese-tokenizer` — bridges stringcheese
//! tokenizer crates into the `cognition_llm::Tokenizer` contract.
//!
//! §15 discipline (docs/spec/cognition-llm-runtime.md): tokenization
//! is a first-class Cognition capability, independent of any specific
//! inference engine. This crate makes any stringcheese-backed
//! tokenizer usable through the same trait a pipeline stage or LLM
//! adapter consumes.
//!
//! # Wiring
//!
//! ```text
//!   cognition_llm::Tokenizer                     ← public trait
//!         ▲
//!         │ impl for
//!   BpeTokenizerAdapter                          ← this crate
//!         │  delegates via
//!         ▼
//!   stringcheese_tokenizer_hf::BpeTokenizer      ← concrete BPE
//!         │  algorithm from Sennrich et al. + HF tokenizer.json
//!         │  parser (behind the hf-tokenizer feature)
//! ```
//!
//! # What's here
//!
//! - [`BpeTokenizerAdapter`] — wraps `stringcheese_tokenizer_hf::BpeTokenizer`
//!   (BPE with vocabulary access, so all four `cognition_llm::Tokenizer`
//!   methods are supported: encode, decode, token_piece, vocabulary_size).
//!
//! # What's next
//!
//! - Wrappers for WordPiece / SentencePiece — same shape, additional
//!   sibling adapters once we need them.
//! - HF tokenizer.json loader convenience — thin builder that spins up
//!   a `BpeTokenizer` from a `tokenizer.json` file, then wraps.
//! - A trait-object-safe blanket that adapts any
//!   `stringcheese_tokenizer::Tokenizer<Token = u32>` where the
//!   `token_piece` / `vocabulary_size` methods are optional (return
//!   `RuntimeFailure`). Useful for word-level tokenizers that don't
//!   maintain a subword vocabulary.

pub mod bpe;

// WordPiece + WordLevel + Unigram adapters live behind the same
// `hf-loader` feature that enables stringcheese's JSON loader —
// stringcheese gates its wordpiece/wordlevel modules and the
// hf::UnigramTokenizer on `hf-tokenizer` (its combined
// "everything HF" feature), so mirroring that gating keeps the
// default build fast.
#[cfg(feature = "hf-loader")]
pub mod unigram;
#[cfg(feature = "hf-loader")]
pub mod wordlevel;
#[cfg(feature = "hf-loader")]
pub mod wordpiece;

pub use bpe::BpeTokenizerAdapter;

#[cfg(feature = "hf-loader")]
pub use unigram::UnigramTokenizerAdapter;
#[cfg(feature = "hf-loader")]
pub use wordlevel::WordLevelTokenizerAdapter;
#[cfg(feature = "hf-loader")]
pub use wordpiece::WordPieceTokenizerAdapter;
