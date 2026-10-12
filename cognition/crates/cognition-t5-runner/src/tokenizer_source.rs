//! ADR-0029 abstraction-side satisfier for
//! `tegmentum:tokenizer/tokenizer-source@0.1.0`.
//!
//! Migrated 2026-10-11 from `wasmtime::component::bindgen!` to
//! `wasmos_runtime_api`'s `#[host_iface(sync)]` seam.
//!
//! Sibling of [`crate::t5_tokenizer`], which backs the free-
//! function `tokenizer` interface. This satisfier backs the
//! resource-based `tokenizer-source` interface (the "runtime
//! bytes" pattern — one shared satisfier consumes tokenizer.json
//! blobs the guest hands it via `from-json` / `from-bytes`).
//!
//! # Why it lives in cognition-t5-runner
//!
//! Bindgen coverage: adding a native satisfier here proves the
//! resource-based WIT is consumable under the ADR-0029 abstraction
//! surface before any downstream consumer commits to migrating.
//! A derive failure surfaces at `cargo check -p
//! cognition-t5-runner`, not deep inside an embed-e5 retrofit.
//!
//! The satisfier is not wired into `Runner::generate` — the T5
//! guest only imports the free-function `tokenizer` interface —
//! but the resource + methods must round-trip through the
//! abstraction for the type to exist at all, which is the check we
//! actually care about.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeError,
    RuntimeResult, WitRecord, WitVariant,
};

pub const INTERFACE_NAME: &str = "tegmentum:tokenizer/tokenizer-source@0.1.0";

// ── WIT mirror types ────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Capabilities {
    pub model_type: String,
    pub variant_id: String,
    pub version: String,
    pub vocab_size: u32,
    pub has_byte_fallback: bool,
    pub has_special_tokens: bool,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Range {
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Encoding {
    pub ids: Vec<u32>,
    pub offsets: Vec<Range>,
    pub special_mask: Vec<bool>,
    pub type_ids: Vec<u32>,
    pub attention_mask: Vec<bool>,
}

#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum TokenizerError {
    VocabularyMismatch,
    Other(String),
}

// ── Resource marker + side-table ────────────────────────────────

#[derive(Debug, HostResourceType)]
#[wit_resource(
    interface = "tegmentum:tokenizer/tokenizer-source",
    name = "tokenizer-handle"
)]
pub struct TokenizerHandleResource;

/// Backing state for one `tokenizer-handle` resource.
struct SourceEntry {
    inner: Arc<Mutex<tokenizers::Tokenizer>>,
    vocab_size: u32,
}

impl SourceEntry {
    fn from_tokenizer(t: tokenizers::Tokenizer) -> Self {
        let vocab_size = t.get_vocab_size(true) as u32;
        Self {
            inner: Arc::new(Mutex::new(t)),
            vocab_size,
        }
    }
}

struct Inner {
    next_rep: u32,
    entries: HashMap<u32, SourceEntry>,
}

/// Abstraction-side satisfier for [`INTERFACE_NAME`]. Owns the
/// per-instance side table of loaded tokenizers.
pub struct TokenizerSourceHost {
    inner: Mutex<Inner>,
}

impl Default for TokenizerSourceHost {
    fn default() -> Self {
        Self::new()
    }
}

impl TokenizerSourceHost {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                next_rep: 1,
                entries: HashMap::new(),
            }),
        }
    }

    /// Register `self` on `imports` under [`INTERFACE_NAME`].
    #[allow(dead_code)]
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(INTERFACE_NAME, self)
    }

    fn push_tokenizer(&self, t: tokenizers::Tokenizer) -> Resource<TokenizerHandleResource> {
        let mut g = self.inner.lock().unwrap();
        let rep = g.next_rep;
        g.next_rep = g.next_rep.wrapping_add(1);
        g.entries.insert(rep, SourceEntry::from_tokenizer(t));
        Resource::<TokenizerHandleResource>::from_raw(rep, true)
    }
}

fn parse_json(json: &str) -> Result<tokenizers::Tokenizer, TokenizerError> {
    tokenizers::Tokenizer::from_bytes(json.as_bytes())
        .map_err(|_| TokenizerError::VocabularyMismatch)
}

fn parse_bytes(bytes: &[u8]) -> Result<tokenizers::Tokenizer, TokenizerError> {
    tokenizers::Tokenizer::from_bytes(bytes).map_err(|_| TokenizerError::VocabularyMismatch)
}

#[host_iface(sync)]
impl TokenizerSourceHost {
    #[method("[static]tokenizer-handle.from-json")]
    fn from_json(
        &self,
        _ctx: &mut HostCallContext<'_>,
        json: String,
    ) -> RuntimeResult<Result<Resource<TokenizerHandleResource>, TokenizerError>> {
        match parse_json(&json) {
            Ok(t) => Ok(Ok(self.push_tokenizer(t))),
            Err(e) => Ok(Err(e)),
        }
    }

    #[method("[static]tokenizer-handle.from-bytes")]
    fn from_bytes(
        &self,
        _ctx: &mut HostCallContext<'_>,
        bytes: Vec<u8>,
    ) -> RuntimeResult<Result<Resource<TokenizerHandleResource>, TokenizerError>> {
        match parse_bytes(&bytes) {
            Ok(t) => Ok(Ok(self.push_tokenizer(t))),
            Err(e) => Ok(Err(e)),
        }
    }

    #[method("[method]tokenizer-handle.get-capabilities")]
    fn get_capabilities(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<TokenizerHandleResource>,
    ) -> RuntimeResult<Capabilities> {
        let g = self.inner.lock().unwrap();
        let Some(entry) = g.entries.get(&self_.handle()) else {
            return Err(RuntimeError::msg(format!(
                "tokenizer-source: unknown rep {}",
                self_.handle()
            )));
        };
        Ok(Capabilities {
            model_type: "hf-tokenizers".into(),
            variant_id: "runtime-source".into(),
            version: "0.1.0".into(),
            vocab_size: entry.vocab_size,
            has_byte_fallback: false,
            has_special_tokens: true,
        })
    }

    #[method("[method]tokenizer-handle.encode")]
    fn encode(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<TokenizerHandleResource>,
        text: String,
    ) -> RuntimeResult<Result<Encoding, TokenizerError>> {
        let g = self.inner.lock().unwrap();
        let Some(entry) = g.entries.get(&self_.handle()) else {
            return Ok(Err(TokenizerError::Other(format!(
                "unknown handle rep {}",
                self_.handle()
            ))));
        };
        let guard = match entry.inner.lock() {
            Ok(g) => g,
            Err(_) => {
                return Ok(Err(TokenizerError::Other("tokenizer mutex poisoned".into())));
            }
        };
        let encoded = match guard.encode(text.as_str(), true) {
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

    #[method("[method]tokenizer-handle.decode")]
    fn decode(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<TokenizerHandleResource>,
        ids: Vec<u32>,
    ) -> RuntimeResult<Result<String, TokenizerError>> {
        let g = self.inner.lock().unwrap();
        let Some(entry) = g.entries.get(&self_.handle()) else {
            return Ok(Err(TokenizerError::Other(format!(
                "unknown handle rep {}",
                self_.handle()
            ))));
        };
        let guard = match entry.inner.lock() {
            Ok(g) => g,
            Err(_) => {
                return Ok(Err(TokenizerError::Other("tokenizer mutex poisoned".into())));
            }
        };
        match guard.decode(&ids, true) {
            Ok(s) => Ok(Ok(s)),
            Err(e) => Ok(Err(TokenizerError::Other(format!("decode: {e}")))),
        }
    }

    #[method("[method]tokenizer-handle.count")]
    fn count(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<TokenizerHandleResource>,
        text: String,
    ) -> RuntimeResult<Result<u32, TokenizerError>> {
        let g = self.inner.lock().unwrap();
        let Some(entry) = g.entries.get(&self_.handle()) else {
            return Ok(Err(TokenizerError::Other(format!(
                "unknown handle rep {}",
                self_.handle()
            ))));
        };
        let guard = match entry.inner.lock() {
            Ok(g) => g,
            Err(_) => {
                return Ok(Err(TokenizerError::Other("tokenizer mutex poisoned".into())));
            }
        };
        match guard.encode(text.as_str(), true) {
            Ok(e) => Ok(Ok(e.get_ids().len() as u32)),
            Err(e) => Ok(Err(TokenizerError::Other(format!("count: {e}")))),
        }
    }

    #[method("[resource-drop]tokenizer-handle")]
    fn drop_handle(
        &self,
        _ctx: &mut HostCallContext<'_>,
        rep: Resource<TokenizerHandleResource>,
    ) -> RuntimeResult<()> {
        let mut g = self.inner.lock().unwrap();
        g.entries.remove(&rep.handle());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_json_wraps_bad_json_as_vocab_mismatch() {
        let err = parse_json("{this is not tokenizer.json").unwrap_err();
        assert!(matches!(err, TokenizerError::VocabularyMismatch));
    }

    #[test]
    fn parse_bytes_wraps_bad_bytes_as_vocab_mismatch() {
        let err = parse_bytes(b"nope").unwrap_err();
        assert!(matches!(err, TokenizerError::VocabularyMismatch));
    }

    #[test]
    fn parse_json_accepts_small_wordlevel_fixture() {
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
          "decoder": null,
          "model": {
            "type": "WordLevel",
            "vocab": {"[UNK]": 0, "hello": 1, "world": 2},
            "unk_token": "[UNK]"
          }
        }"###;
        let tok = parse_json(fixture).expect("fixture parses");
        let entry = SourceEntry::from_tokenizer(tok);
        assert_eq!(entry.vocab_size, 3);
    }
}
