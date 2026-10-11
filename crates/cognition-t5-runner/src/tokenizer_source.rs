//! Native wasmtime satisfier for `tegmentum:tokenizer/tokenizer-source@0.1.0`.
//!
//! Sibling of [`crate::t5_tokenizer`], which backs the free-
//! function `tokenizer` interface (the "baked pack" pattern —
//! one component per model, vocabulary embedded at build time).
//! This satisfier backs the resource-based `tokenizer-source`
//! interface (the "runtime bytes" pattern — one shared satisfier
//! consumes tokenizer.json blobs the guest hands it via
//! `from-json` / `from-bytes`).
//!
//! # Why it lives in cognition-t5-runner
//!
//! Two reasons:
//!
//! 1. Bindgen coverage. Adding a native satisfier here proves the
//!    resource-based WIT is consumable under
//!    `wasmtime::component::bindgen!` before any downstream
//!    consumer commits to migrating. A bindgen failure surfaces at
//!    `cargo check -p cognition-t5-runner`, not deep inside an
//!    embed-e5 retrofit.
//!
//! 2. Reference for the retrofit. The embed / embed-e5 / gliner
//!    retrofit from `hf:tokenizers/tokenizer-interface` to
//!    `tegmentum:tokenizer/tokenizer-source` needs a satisfier on
//!    the wasmtime side; hoisting this satisfier into a shared
//!    crate is cheap when the second consumer arrives.
//!
//! The satisfier is not wired into `Runner::generate` — the T5
//! guest only imports the free-function `tokenizer` interface —
//! but the resource + methods must round-trip through wasmtime
//! bindgen for the type to exist at all, which is the check we
//! actually care about.

use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Result};
use wasmtime::component::{HasData, Linker, Resource, ResourceTable};

// bindgen against wit/deps/tegmentum-tokenizer/tokenizer.wit —
// same tree the free-function satisfier binds. `with` maps the
// generated resource type onto our own `SourceHandle` newtype so
// the satisfier can stash a `tokenizers::Tokenizer` behind each
// resource id the guest allocates.
wasmtime::component::bindgen!({
    path: "../../wit",
    interfaces: "import tegmentum:tokenizer/tokenizer-source@0.1.0;",
    imports: { default: trappable },
    with: {
        // Resource type-path convention is
        // `<pkg>:<pkg-name>/<interface>.<type>` — bindgen looks for
        // the resource off the interface via `.`, same shape
        // wasmos-host-primitives-w48::tvm uses for
        // `host:tvm-runtime/runtime.session`.
        "tegmentum:tokenizer/tokenizer-source.tokenizer-handle": SourceHandle,
    },
});

pub use tegmentum::tokenizer::tokenizer_source as wit;

/// Backing state for one `tokenizer-handle` resource.
///
/// The guest calls `from-json` / `from-bytes` once per handle;
/// after that every `encode` / `decode` / `count` / `get-
/// capabilities` call resolves the resource id back to this state
/// via the `ResourceTable`.
pub struct SourceHandle {
    inner: Arc<Mutex<tokenizers::Tokenizer>>,
    vocab_size: u32,
}

impl SourceHandle {
    fn from_tokenizer(t: tokenizers::Tokenizer) -> Self {
        let vocab_size = t.get_vocab_size(true) as u32;
        Self {
            inner: Arc::new(Mutex::new(t)),
            vocab_size,
        }
    }
}

/// Register `tegmentum:tokenizer/tokenizer-source@0.1.0` on the
/// linker. Callers already hold a `ResourceTable` on their
/// `HostState`; the satisfier reaches through the getter to
/// allocate + resolve `SourceHandle`s per instance.
pub fn add_to_linker(linker: &mut Linker<crate::HostState>) -> Result<()> {
    wit::add_to_linker::<crate::HostState, HostMarker>(linker, |s| s)
        .map_err(|e| anyhow!("tokenizer_source::add_to_linker: {e:#}"))
}

struct HostMarker;

impl HasData for HostMarker {
    type Data<'a> = &'a mut crate::HostState;
}

fn err_other(msg: impl Into<String>) -> wit::TokenizerError {
    wit::TokenizerError::Other(msg.into())
}

fn err_vocab_mismatch() -> wit::TokenizerError {
    wit::TokenizerError::VocabularyMismatch
}

fn parse_json(json: &str) -> Result<tokenizers::Tokenizer, wit::TokenizerError> {
    tokenizers::Tokenizer::from_bytes(json.as_bytes()).map_err(|_| err_vocab_mismatch())
}

fn parse_bytes(bytes: &[u8]) -> Result<tokenizers::Tokenizer, wit::TokenizerError> {
    tokenizers::Tokenizer::from_bytes(bytes).map_err(|_| err_vocab_mismatch())
}

fn table(state: &mut crate::HostState) -> &mut ResourceTable {
    &mut state.table
}

fn with_handle<T>(
    state: &mut crate::HostState,
    rep: Resource<SourceHandle>,
    f: impl FnOnce(&SourceHandle) -> Result<T, wit::TokenizerError>,
) -> wasmtime::Result<Result<T, wit::TokenizerError>> {
    let handle = match table(state).get(&rep) {
        Ok(h) => h,
        Err(e) => return Ok(Err(err_other(format!("handle lookup: {e}")))),
    };
    Ok(f(handle))
}

impl wit::Host for crate::HostState {}

impl wit::HostTokenizerHandle for crate::HostState {
    fn from_json(
        &mut self,
        json: String,
    ) -> wasmtime::Result<Result<Resource<SourceHandle>, wit::TokenizerError>> {
        let tok = match parse_json(&json) {
            Ok(t) => t,
            Err(e) => return Ok(Err(e)),
        };
        let rep = table(self).push(SourceHandle::from_tokenizer(tok))?;
        Ok(Ok(rep))
    }

    fn from_bytes(
        &mut self,
        bytes: Vec<u8>,
    ) -> wasmtime::Result<Result<Resource<SourceHandle>, wit::TokenizerError>> {
        let tok = match parse_bytes(&bytes) {
            Ok(t) => t,
            Err(e) => return Ok(Err(e)),
        };
        let rep = table(self).push(SourceHandle::from_tokenizer(tok))?;
        Ok(Ok(rep))
    }

    fn get_capabilities(
        &mut self,
        rep: Resource<SourceHandle>,
    ) -> wasmtime::Result<wit::Capabilities> {
        let handle = table(self).get(&rep)?;
        Ok(wit::Capabilities {
            model_type: "hf-tokenizers".into(),
            variant_id: "runtime-source".into(),
            version: "0.1.0".into(),
            vocab_size: handle.vocab_size,
            has_byte_fallback: false,
            has_special_tokens: true,
        })
    }

    fn encode(
        &mut self,
        rep: Resource<SourceHandle>,
        text: String,
    ) -> wasmtime::Result<Result<wit::Encoding, wit::TokenizerError>> {
        with_handle(self, rep, |h| {
            let guard = h.inner.lock().map_err(|_| err_other("tokenizer mutex poisoned"))?;
            let encoded = guard
                .encode(text.as_str(), true)
                .map_err(|e| err_other(format!("encode: {e}")))?;
            let ids = encoded.get_ids().to_vec();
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
            Ok(wit::Encoding {
                ids,
                offsets,
                special_mask,
                type_ids,
                attention_mask,
            })
        })
    }

    fn decode(
        &mut self,
        rep: Resource<SourceHandle>,
        ids: Vec<u32>,
    ) -> wasmtime::Result<Result<String, wit::TokenizerError>> {
        with_handle(self, rep, |h| {
            let guard = h.inner.lock().map_err(|_| err_other("tokenizer mutex poisoned"))?;
            guard
                .decode(&ids, true)
                .map_err(|e| err_other(format!("decode: {e}")))
        })
    }

    fn count(
        &mut self,
        rep: Resource<SourceHandle>,
        text: String,
    ) -> wasmtime::Result<Result<u32, wit::TokenizerError>> {
        with_handle(self, rep, |h| {
            let guard = h.inner.lock().map_err(|_| err_other("tokenizer mutex poisoned"))?;
            guard
                .encode(text.as_str(), true)
                .map(|enc| enc.get_ids().len() as u32)
                .map_err(|e| err_other(format!("count: {e}")))
        })
    }

    fn drop(&mut self, rep: Resource<SourceHandle>) -> wasmtime::Result<()> {
        table(self).delete(rep)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_json_wraps_bad_json_as_vocab_mismatch() {
        let err = parse_json("{this is not tokenizer.json").unwrap_err();
        assert!(matches!(err, wit::TokenizerError::VocabularyMismatch));
    }

    #[test]
    fn parse_bytes_wraps_bad_bytes_as_vocab_mismatch() {
        let err = parse_bytes(b"nope").unwrap_err();
        assert!(matches!(err, wit::TokenizerError::VocabularyMismatch));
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
        let handle = SourceHandle::from_tokenizer(tok);
        assert_eq!(handle.vocab_size, 3);
    }
}
