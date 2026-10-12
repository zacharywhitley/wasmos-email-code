//! ADR-0029 abstraction-side satisfier for
//! `tegmentum:tokenizer/tokenizer@0.1.0`.
//!
//! Migrated 2026-10-11 from `wasmtime::component::bindgen!` to
//! `wasmos_runtime_api`'s `#[host_iface(sync)]` seam. The host
//! installs on a wasmtime linker via
//! `wasmos_runtime_select::sync_bridge_resource::install_host_call`.
//!
//! Backs the WIT's four verbs (get-capabilities, encode, decode,
//! count) against `tokenizers::Tokenizer` loaded from a
//! HuggingFace `tokenizer.json` blob. The handler owns an
//! `Arc<NativeTokenizer>`; one tokenizer per Runner instance, N
//! generate() calls reuse the same handle.

use std::path::Path;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, RuntimeResult, WitRecord, WitVariant,
};

pub const INTERFACE_NAME: &str = "tegmentum:tokenizer/tokenizer@0.1.0";

// ── WIT mirror types ────────────────────────────────────────────

/// Mirror of the WIT `tegmentum:tokenizer/tokenizer.capabilities`
/// record.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Capabilities {
    pub model_type: String,
    pub variant_id: String,
    pub version: String,
    pub vocab_size: u32,
    pub has_byte_fallback: bool,
    pub has_special_tokens: bool,
}

/// Mirror of the WIT `tegmentum:tokenizer/tokenizer.range` record
/// — one per-token character-span start/end pair.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Range {
    pub start: u32,
    pub end: u32,
}

/// Mirror of the WIT `tegmentum:tokenizer/tokenizer.encoding`
/// record — the full per-token metadata payload.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Encoding {
    pub ids: Vec<u32>,
    pub offsets: Vec<Range>,
    pub special_mask: Vec<bool>,
    pub type_ids: Vec<u32>,
    pub attention_mask: Vec<bool>,
}

/// Mirror of the WIT `tegmentum:tokenizer/tokenizer.tokenizer-error`
/// variant.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum TokenizerError {
    Other(String),
}

// ── Native tokenizer carrier ────────────────────────────────────

/// Wraps a `tokenizers::Tokenizer` behind Send+Sync so the handler
/// can share one tokenizer across dispatch calls.
pub struct NativeTokenizer {
    inner: tokenizers::Tokenizer,
    /// Cached vocab size (WIT `capabilities.vocab-size` is a u32 —
    /// the inner call to `get_vocab_size(true)` is cheap but
    /// stashing it lets get-capabilities be a one-shot read).
    vocab_size: u32,
}

impl NativeTokenizer {
    pub fn from_file(path: &Path) -> Result<Self> {
        let inner = tokenizers::Tokenizer::from_file(path).map_err(|e| {
            anyhow!("Tokenizer::from_file({}): {e}", path.display())
        })?;
        let vocab_size = inner.get_vocab_size(true) as u32;
        Ok(Self { inner, vocab_size })
    }

    pub fn vocab_size(&self) -> u32 {
        self.vocab_size
    }

    pub fn inner(&self) -> &tokenizers::Tokenizer {
        &self.inner
    }
}

impl std::fmt::Debug for NativeTokenizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeTokenizer")
            .field("vocab_size", &self.vocab_size)
            .finish_non_exhaustive()
    }
}

// ── Host handler ────────────────────────────────────────────────

/// `#[host_iface(sync)]` satisfier for
/// [`INTERFACE_NAME`]. Owns the `Arc<NativeTokenizer>`.
///
/// When the handler is constructed without a tokenizer (`None`),
/// every method surfaces `TokenizerError::Other` — matches the
/// pre-migration shape where the composed path didn't register
/// the satisfier at all.
pub struct T5TokenizerHost {
    tokenizer: Option<Arc<NativeTokenizer>>,
}

impl T5TokenizerHost {
    pub fn new(tokenizer: Arc<NativeTokenizer>) -> Self {
        Self {
            tokenizer: Some(tokenizer),
        }
    }

    #[allow(dead_code)]
    pub fn new_empty() -> Self {
        Self { tokenizer: None }
    }

    /// Register `self` on `imports` under [`INTERFACE_NAME`].
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(INTERFACE_NAME, self)
    }

    fn require(&self) -> Result<&NativeTokenizer, TokenizerError> {
        self.tokenizer.as_deref().ok_or_else(|| {
            TokenizerError::Other(
                "cognition-t5-runner: native tokenizer satisfier called but no \
                 NativeTokenizer is loaded"
                    .into(),
            )
        })
    }
}

#[host_iface(sync)]
impl T5TokenizerHost {
    #[method("get-capabilities")]
    fn get_capabilities(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Capabilities> {
        let vocab_size = self
            .tokenizer
            .as_ref()
            .map(|t| t.vocab_size())
            .unwrap_or(0);
        Ok(Capabilities {
            model_type: "hf-tokenizers".into(),
            variant_id: "native-t5".into(),
            version: "0.1.0".into(),
            vocab_size,
            has_byte_fallback: false,
            has_special_tokens: true,
        })
    }

    #[method("encode")]
    fn encode(
        &self,
        _ctx: &mut HostCallContext<'_>,
        text: String,
    ) -> RuntimeResult<Result<Encoding, TokenizerError>> {
        let tok = match self.require() {
            Ok(t) => t,
            Err(e) => return Ok(Err(e)),
        };
        let encoded = match tok.inner().encode(text.as_str(), true) {
            Ok(e) => e,
            Err(e) => return Ok(Err(TokenizerError::Other(format!("encode: {e}")))),
        };
        let ids = encoded.get_ids().to_vec();
        let offsets = encoded
            .get_offsets()
            .iter()
            .map(|(start, end)| Range {
                start: *start as u32,
                end: *end as u32,
            })
            .collect();
        let special_mask = encoded
            .get_special_tokens_mask()
            .iter()
            .map(|v| *v == 1)
            .collect();
        let type_ids = encoded.get_type_ids().to_vec();
        let attention_mask = encoded
            .get_attention_mask()
            .iter()
            .map(|v| *v == 1)
            .collect();
        Ok(Ok(Encoding {
            ids,
            offsets,
            special_mask,
            type_ids,
            attention_mask,
        }))
    }

    #[method("decode")]
    fn decode(
        &self,
        _ctx: &mut HostCallContext<'_>,
        tokens: Vec<u32>,
    ) -> RuntimeResult<Result<String, TokenizerError>> {
        let tok = match self.require() {
            Ok(t) => t,
            Err(e) => return Ok(Err(e)),
        };
        match tok.inner().decode(&tokens, true) {
            Ok(s) => Ok(Ok(s)),
            Err(e) => Ok(Err(TokenizerError::Other(format!("decode: {e}")))),
        }
    }

    #[method("count")]
    fn count(
        &self,
        _ctx: &mut HostCallContext<'_>,
        text: String,
    ) -> RuntimeResult<Result<u32, TokenizerError>> {
        let tok = match self.require() {
            Ok(t) => t,
            Err(e) => return Ok(Err(e)),
        };
        match tok.inner().encode(text.as_str(), true) {
            Ok(e) => Ok(Ok(e.get_ids().len() as u32)),
            Err(e) => Ok(Err(TokenizerError::Other(format!("count: {e}")))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_tokenizer_round_trip() {
        let fixture = r###"{
          "version": "1.0",
          "truncation": null,
          "padding": null,
          "added_tokens": [
            {"id": 0, "content": "[UNK]", "single_word": false, "lstrip": false, "rstrip": false, "normalized": false, "special": true}
          ],
          "normalizer": null,
          "pre_tokenizer": {"type": "Whitespace"},
          "post_processor": null,
          "decoder": {"type": "WordPiece", "prefix": "##", "cleanup": true},
          "model": {
            "type": "WordLevel",
            "vocab": {"[UNK]": 0, "hello": 1, "world": 2},
            "unk_token": "[UNK]"
          }
        }"###;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokenizer.json");
        std::fs::write(&path, fixture).unwrap();

        let tok = NativeTokenizer::from_file(&path).unwrap();
        assert_eq!(tok.vocab_size(), 3);
        let enc = tok.inner().encode("hello world", true).unwrap();
        assert_eq!(enc.get_ids(), &[1u32, 2u32]);
        let s = tok.inner().decode(&[1, 2], true).unwrap();
        assert_eq!(s, "hello world");
    }

    #[test]
    fn from_file_missing_errors() {
        let dir = tempfile::tempdir().unwrap();
        let err = NativeTokenizer::from_file(&dir.path().join("nope.json"))
            .unwrap_err();
        assert!(format!("{err:#}").contains("Tokenizer::from_file"));
    }
}
