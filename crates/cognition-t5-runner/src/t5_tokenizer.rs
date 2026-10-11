//! Native wasmtime satisfier for `tegmentum:tokenizer/tokenizer@0.1.0`.
//!
//! Backs the WIT's four verbs (get-capabilities, encode,
//! decode, count) against `tokenizers::Tokenizer` loaded from
//! a HuggingFace `tokenizer.json` blob. Same shape
//! cognition-llama-runtime-host uses for host:llama-runtime,
//! but the resource state is a shared `Arc<NativeTokenizer>`
//! (one tokenizer per Runner instance, N generate() calls
//! reuse the same handle).
//!
//! # Why a native satisfier instead of a wac-plugged
//! stringcheese pack?
//!
//! Stringcheese doesn't ship a T5 pack yet. This runner
//! satisfies the WIT natively so the T5 slice-4 stack can be
//! proven end-to-end today. A follow-on can swap this for the
//! wasmos-compose plan-v1 flow (compose T5 + stringcheese-T5-
//! pack, instantiate the composed wasm) once a stringcheese T5
//! pack lands.

use std::path::Path;

use anyhow::{anyhow, Result};
use wasmtime::component::{HasData, Linker};

// bindgen against wit/deps/tegmentum-tokenizer/tokenizer.wit.
// Path is workspace-relative from this crate's Cargo.toml.
wasmtime::component::bindgen!({
    path: "../../wit",
    interfaces: "import tegmentum:tokenizer/tokenizer@0.1.0;",
    imports: { default: trappable },
});

pub use tegmentum::tokenizer::tokenizer as wit;

/// Wraps a `tokenizers::Tokenizer` behind Send+Sync so the
/// satisfier can share one handle across the linker's
/// dispatch closure.
pub struct NativeTokenizer {
    inner: tokenizers::Tokenizer,
    /// Cached vocab size (WIT `capabilities.vocab-size` is a
    /// u32 — the inner call to `get_vocab_size(true)` is
    /// cheap but stashing it lets get-capabilities be a
    /// one-shot read).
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

/// Register `tegmentum:tokenizer/tokenizer@0.1.0` on the
/// linker. The runner's HostState carries the
/// `Arc<NativeTokenizer>` via the `tokenizer` field the
/// generated getter fetches.
pub fn add_to_linker(
    linker: &mut Linker<crate::HostState>,
) -> Result<()> {
    // Impl the wit::Host trait on HostState so the generated
    // dispatch layer can call it.
    wit::add_to_linker::<crate::HostState, HostMarker>(linker, |s| s)
        .map_err(|e| anyhow!("wit::add_to_linker: {e:#}"))
}

struct HostMarker;

impl HasData for HostMarker {
    type Data<'a> = &'a mut crate::HostState;
}

// Helper — every wit::Host method needs a tokenizer. In the
// composed path (Runner::generate_composed) this satisfier
// isn't registered on the linker, so these methods are never
// called + the None branch below is only defensive.
fn require_tokenizer(
    state: &crate::HostState,
) -> Result<&NativeTokenizer, wit::TokenizerError> {
    state.tokenizer.as_deref().ok_or_else(|| {
        wit::TokenizerError::Other(
            "cognition-t5-runner: native tokenizer satisfier called but no \
             NativeTokenizer is loaded — Runner::generate_composed must not \
             register this satisfier"
                .into(),
        )
    })
}

impl wit::Host for crate::HostState {
    fn get_capabilities(&mut self) -> wasmtime::Result<wit::Capabilities> {
        let vocab_size = self
            .tokenizer
            .as_ref()
            .map(|t| t.vocab_size())
            .unwrap_or(0);
        Ok(wit::Capabilities {
            model_type: "hf-tokenizers".into(),
            variant_id: "native-t5".into(),
            version: "0.1.0".into(),
            vocab_size,
            has_byte_fallback: false,
            has_special_tokens: true,
        })
    }

    fn encode(
        &mut self,
        text: String,
    ) -> wasmtime::Result<Result<wit::Encoding, wit::TokenizerError>> {
        let tokenizer = match require_tokenizer(self) {
            Ok(t) => t,
            Err(e) => return Ok(Err(e)),
        };
        let encoded = match tokenizer.inner().encode(text.as_str(), true) {
            Ok(e) => e,
            Err(e) => {
                return Ok(Err(wit::TokenizerError::Other(format!("encode: {e}"))))
            }
        };
        let ids = encoded.get_ids().to_vec();
        // Populate the metadata arrays the WIT declares. Every
        // populated per-token array has the same length as
        // ids; empty is documented as "not tracked".
        let offsets = encoded
            .get_offsets()
            .iter()
            .map(|(start, end)| wit::Range {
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
        Ok(Ok(wit::Encoding {
            ids,
            offsets,
            special_mask,
            type_ids,
            attention_mask,
        }))
    }

    fn decode(
        &mut self,
        tokens: Vec<u32>,
    ) -> wasmtime::Result<Result<String, wit::TokenizerError>> {
        let tokenizer = match require_tokenizer(self) {
            Ok(t) => t,
            Err(e) => return Ok(Err(e)),
        };
        match tokenizer.inner().decode(&tokens, true) {
            Ok(s) => Ok(Ok(s)),
            Err(e) => Ok(Err(wit::TokenizerError::Other(format!("decode: {e}")))),
        }
    }

    fn count(
        &mut self,
        text: String,
    ) -> wasmtime::Result<Result<u32, wit::TokenizerError>> {
        let tokenizer = match require_tokenizer(self) {
            Ok(t) => t,
            Err(e) => return Ok(Err(e)),
        };
        match tokenizer.inner().encode(text.as_str(), true) {
            Ok(e) => Ok(Ok(e.get_ids().len() as u32)),
            Err(e) => Ok(Err(wit::TokenizerError::Other(format!("count: {e}")))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_tokenizer_round_trip() {
        // Small WordLevel tokenizer.json fixture — same shape
        // cognition-tokenizer-huggingface used in its tests.
        // Written to a tempfile since Tokenizer::from_file
        // reads from a path (matching how the runner sees the
        // model dir's tokenizer.json).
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
        assert_eq!(tok.vocab_size(), 3); // hello + world + [UNK] added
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
