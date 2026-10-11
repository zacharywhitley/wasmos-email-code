//! `tegmentum:cognition-tokenizer@0.1.0` Rust surface (§15).

use serde::{Deserialize, Serialize};

use crate::error::TokenizerError;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct EncodeOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add_special_tokens: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_length: Option<u32>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct DecodeOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_special_tokens: Option<bool>,
}

/// Immutable tokenizer resource — encode / decode do not mutate
/// observable state. Sharing across sessions is safe.
///
/// `token_piece` returns raw bytes for a single token id (BPE
/// tokens may sit mid-UTF-8; returning bytes preserves that).
///
/// `Debug` supertrait lets a `Box<dyn Tokenizer>` participate
/// in `#[derive(Debug)]` on the structs that carry one
/// (engine adapters holding an external tokenizer via
/// `Arc<dyn Tokenizer>`).
pub trait Tokenizer: Send + Sync + std::fmt::Debug {
    fn encode(&self, text: &str, options: &EncodeOptions) -> Result<Vec<u32>, TokenizerError>;
    fn decode(&self, tokens: &[u32], options: &DecodeOptions) -> Result<String, TokenizerError>;
    fn token_piece(&self, token: u32) -> Result<Vec<u8>, TokenizerError>;
    fn vocabulary_size(&self) -> u32;
}
