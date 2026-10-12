//! Native wasmtime runner for the T5 encoder-decoder guest
//! (`cognition-t5-component-ort`). Proves the slice-4 stack
//! works end-to-end by wiring the guest against a real ORT
//! satisfier + a native `tegmentum:tokenizer` satisfier backed
//! by the HuggingFace `tokenizers` crate.
//!
//! # Composition shortcut
//!
//! The T5 guest imports `tegmentum:tokenizer@0.1.0` — a
//! component-satisfied WIT that stringcheese normally provides
//! via a wac-plugged wasm tokenizer-provider. Stringcheese
//! doesn't ship a T5 pack yet, so this runner takes a shortcut:
//! it satisfies the WIT NATIVELY via a wasmtime linker adapter
//! backed by `tokenizers::Tokenizer::from_file(tokenizer.json)`.
//!
//! Same architectural intent (one WIT, many backends), just
//! served in-process rather than via a composed sibling
//! component. A follow-on can swap this for the wasmos-compose
//! plan-v1 flow (compose T5 + stringcheese-T5-pack at test
//! time, instantiate the composed wasm) once a stringcheese T5
//! pack exists.
//!
//! # What gets wired
//!
//!   * `wasmtime_wasi::p2::add_to_linker_sync` — wasi p2 surface
//!     for the guest's model reading (wasi:filesystem preopen
//!     of the model dir).
//!   * `wasmos_host_primitives_w48::onnx::add_onnx_runtime_to_linker`
//!     — the wasmtime satisfier for `host:onnx-runtime@0.1.0`.
//!     Same one cognition-vit-runner + wasi-nn-native-host use.
//!   * `t5_tokenizer::add_to_linker` — native satisfier for
//!     `tegmentum:tokenizer/tokenizer@0.1.0`. Backed by HF's
//!     tokenizers crate.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use wasmtime::component::{Component, Linker, ResourceTable, Val};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

pub mod compose;
mod t5_tokenizer;
/// Native satisfier for the resource-based
/// `tegmentum:tokenizer/tokenizer-source@0.1.0` interface added
/// to the tokenizer WIT alongside the free-function `tokenizer`
/// interface that `t5_tokenizer` satisfies. Not wired into
/// `Runner::generate` (the T5 guest only imports the free-
/// function shape) — lives here so the resource-based WIT gets
/// bindgen coverage before an embed / embed-e5 / gliner
/// retrofit commits to it.
pub mod tokenizer_source;

/// One decoded event a single generate() call produces.
/// Matches the WIT `variant event` shape.
#[derive(Debug, Clone, PartialEq)]
pub enum GenerationEvent {
    Token(String),
    Done(StopReason),
    Error(String),
}

/// Why generation ended. Matches the WIT enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    StopToken,
    MaxTokens,
    Cancelled,
    OutOfCache,
}

/// Store state the wasmtime linker + resource table hang off.
///
/// `tokenizer` is `Option` so the composed path can leave it
/// unset — a composed guest satisfies its own
/// tegmentum:tokenizer import via the plugged-in stringcheese
/// pack, so no native satisfier fires + no `NativeTokenizer`
/// needs to be loaded.
pub struct HostState {
    pub wasi: WasiCtx,
    pub table: ResourceTable,
    pub tokenizer: Option<Arc<t5_tokenizer::NativeTokenizer>>,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// Native runner. Compile the component + load the tokenizer
/// once + drive many generate() calls against them.
pub struct Runner {
    engine: Engine,
    component: Component,
    /// Host directory containing encoder_model.onnx +
    /// decoder_model.onnx. Preopened to the guest as
    /// `/models/t5`.
    model_dir: Option<PathBuf>,
    /// Tokenizer loaded from a HuggingFace `tokenizer.json`.
    /// Shared across every classify() call.
    tokenizer: Option<Arc<t5_tokenizer::NativeTokenizer>>,
}

impl std::fmt::Debug for Runner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runner")
            .field("model_dir", &self.model_dir)
            .field("has_tokenizer", &self.tokenizer.is_some())
            .finish_non_exhaustive()
    }
}

impl Runner {
    /// Build from raw wasm bytes.
    pub fn from_bytes(wasm_bytes: &[u8]) -> Result<Self> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        let engine = Engine::new(&config).map_err(|e| anyhow!("{e:#}"))?;
        let component = Component::from_binary(&engine, wasm_bytes)
            .map_err(|e| anyhow!("Component::from_binary: {e:#}"))?;
        Ok(Self {
            engine,
            component,
            model_dir: None,
            tokenizer: None,
        })
    }

    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let bytes = std::fs::read(path.as_ref())
            .with_context(|| format!("read {}", path.as_ref().display()))?;
        Self::from_bytes(&bytes)
    }

    /// Preopen `dir` as `/models/t5` for the guest.
    pub fn with_model_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.model_dir = Some(dir.into());
        self
    }

    /// Load a HuggingFace tokenizer.json + retain it for
    /// every generate() call. Required — a T5 generate call
    /// without a tokenizer errors at the WIT surface.
    pub fn with_tokenizer_file(mut self, path: impl AsRef<Path>) -> Result<Self> {
        let tok = t5_tokenizer::NativeTokenizer::from_file(path.as_ref())?;
        self.tokenizer = Some(Arc::new(tok));
        Ok(self)
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    fn build_wasi_ctx(&self) -> Result<WasiCtx> {
        let mut builder = WasiCtxBuilder::new();
        if let Some(dir) = &self.model_dir {
            if !dir.is_dir() {
                anyhow::bail!(
                    "model_dir {dir:?} does not exist or isn't a directory"
                );
            }
            builder
                .preopened_dir(dir, "/models/t5", FsPerms::ReadOnly)
                .map_err(|e| anyhow!("preopened_dir({dir:?}): {e:#}"))?;
        }
        builder.inherit_stderr().inherit_stdout();
        Ok(builder.build())
    }

    /// Drive one generate() round-trip against the RAW T5
    /// guest (imports tegmentum:tokenizer). Requires a
    /// tokenizer to have been wired via
    /// [`Self::with_tokenizer_file`]. Registers the native
    /// tokenizer satisfier on the linker.
    pub fn generate(
        &self,
        prompt: &str,
        max_tokens: Option<u32>,
    ) -> Result<Vec<GenerationEvent>> {
        let tokenizer = self
            .tokenizer
            .as_ref()
            .ok_or_else(|| anyhow!("no tokenizer wired — call with_tokenizer_file first"))?
            .clone();
        self.generate_inner(prompt, max_tokens, Some(tokenizer), true)
    }

    /// Drive one generate() round-trip against a COMPOSED T5
    /// guest (cognition-t5-component-ort + stringcheese-
    /// tokenizer-component-t5 composed via
    /// [`crate::compose`]). The composed wasm satisfies its
    /// own tegmentum:tokenizer import internally, so this
    /// path skips the native tokenizer satisfier entirely —
    /// no `with_tokenizer_file` needed. Wires only wasi:* +
    /// host:onnx-runtime.
    pub fn generate_composed(
        &self,
        prompt: &str,
        max_tokens: Option<u32>,
    ) -> Result<Vec<GenerationEvent>> {
        self.generate_inner(prompt, max_tokens, None, false)
    }

    fn generate_inner(
        &self,
        prompt: &str,
        max_tokens: Option<u32>,
        tokenizer: Option<Arc<t5_tokenizer::NativeTokenizer>>,
        wire_native_tokenizer: bool,
    ) -> Result<Vec<GenerationEvent>> {
        let wasi = self.build_wasi_ctx()?;
        // Clone the Option<Arc> for the handler install below;
        // the state consumes the original to keep HostState shape
        // backwards-compatible (the field is still read by the
        // composed-path check below).
        let state_tokenizer = tokenizer.clone();
        let state = HostState {
            wasi,
            table: ResourceTable::new(),
            tokenizer,
        };
        let mut store = Store::new(&self.engine, state);
        // T5 ONNX bundles (encoder ~141 MB + decoder ~166 MB) far
        // exceed wasmtime's 128 MiB default hostcall-fuel budget;
        // graph::load traps on the copy. 1 GiB matches the
        // wasi-nn-native-host convention.
        store.set_hostcall_fuel(1 << 30);

        let mut linker = Linker::<HostState>::new(&self.engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .map_err(|e| anyhow!("wasmtime_wasi p2 add_to_linker: {e:#}"))?;
        {
            // Session-1 ONNX slice: w48::onnx migrated to `#[host_iface(sync)]`;
            // install `HostOrtRuntime` via the Slice-2A/2B bridge pattern.
            let handler: std::sync::Arc<dyn wasmos_runtime_api::SyncHostCall> =
                std::sync::Arc::new(wasmos_host_primitives_w48::onnx::HostOrtRuntime::new());
            wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
                &self.engine,
                &mut linker,
                &self.component,
                wasmos_host_primitives_w48::onnx::INTERFACE_NAME,
                handler,
            )
            .map_err(|e| anyhow!("install host:onnx-runtime via bridge: {e:#}"))?;
        }
        if wire_native_tokenizer {
            if let Some(tok) = state_tokenizer.as_ref() {
                // ADR-0029 migration: install `T5TokenizerHost` via the
                // bridge pattern (replaces the retired bindgen path).
                let handler: std::sync::Arc<dyn wasmos_runtime_api::SyncHostCall> =
                    std::sync::Arc::new(t5_tokenizer::T5TokenizerHost::new(tok.clone()));
                wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
                    &self.engine,
                    &mut linker,
                    &self.component,
                    t5_tokenizer::INTERFACE_NAME,
                    handler,
                )
                .map_err(|e| anyhow!("install tegmentum:tokenizer via bridge: {e:#}"))?;
            }
        }

        let instance = linker
            .instantiate(&mut store, &self.component)
            .map_err(|e| anyhow!("linker.instantiate: {e:#}"))?;

        let iface = "tegmentum:ai/text-generation";
        let func_name = "generate";
        let iface_idx = instance
            .get_export_index(&mut store, None, iface)
            .ok_or_else(|| anyhow!("component missing interface {iface}"))?;
        let fn_idx = instance
            .get_export_index(&mut store, Some(&iface_idx), func_name)
            .ok_or_else(|| anyhow!("interface {iface} missing function {func_name}"))?;
        let func = instance
            .get_func(&mut store, fn_idx)
            .ok_or_else(|| anyhow!("export {iface}.{func_name} is not a function"))?;

        let args = build_generate_args(prompt, max_tokens);
        let mut results = vec![Val::Bool(false); 1];
        func.call(&mut store, &args, &mut results)
            .map_err(|e| anyhow!("generate Func::call: {e:#}"))?;

        decode_generate_result(&results[0])
    }
}

/// Build the two Val args the WIT `generate(prompt, options)`
/// declares. `options` is a record with six fields — most
/// left None; only max-tokens gets populated when set.
fn build_generate_args(prompt: &str, max_tokens: Option<u32>) -> Vec<Val> {
    let max_tokens_field = match max_tokens {
        Some(v) => Val::Option(Some(Box::new(Val::U32(v)))),
        None => Val::Option(None),
    };
    let options = Val::Record(vec![
        ("max-tokens".to_string(), max_tokens_field),
        ("temperature".to_string(), Val::Option(None)),
        ("top-p".to_string(), Val::Option(None)),
        ("top-k".to_string(), Val::Option(None)),
        ("seed".to_string(), Val::Option(None)),
        ("stop-sequences".to_string(), Val::Option(None)),
    ]);
    vec![Val::String(prompt.to_string()), options]
}

/// Decode `list<event>` into `Vec<GenerationEvent>`.
fn decode_generate_result(val: &Val) -> Result<Vec<GenerationEvent>> {
    let Val::List(items) = val else {
        anyhow::bail!("generate return was not a list");
    };
    items.iter().map(decode_event).collect()
}

fn decode_event(val: &Val) -> Result<GenerationEvent> {
    let Val::Variant(name, payload) = val else {
        anyhow::bail!("event was not a variant");
    };
    match name.as_str() {
        "token" => {
            let s = payload_string(payload)?;
            Ok(GenerationEvent::Token(s))
        }
        "done" => {
            let reason = payload
                .as_ref()
                .ok_or_else(|| anyhow!("done event had no payload"))?;
            Ok(GenerationEvent::Done(decode_stop_reason(reason)?))
        }
        "error" => {
            let s = payload_string(payload)?;
            Ok(GenerationEvent::Error(s))
        }
        other => anyhow::bail!("unknown event variant: {other}"),
    }
}

fn payload_string(payload: &Option<Box<Val>>) -> Result<String> {
    let val = payload
        .as_ref()
        .ok_or_else(|| anyhow!("variant had no payload"))?;
    let Val::String(s) = val.as_ref() else {
        anyhow::bail!("variant payload was not a string");
    };
    Ok(s.clone())
}

fn decode_stop_reason(val: &Val) -> Result<StopReason> {
    let Val::Enum(name) = val else {
        anyhow::bail!("stop-reason payload was not an enum");
    };
    Ok(match name.as_str() {
        "stop-token" => StopReason::StopToken,
        "max-tokens" => StopReason::MaxTokens,
        "cancelled" => StopReason::Cancelled,
        "out-of-cache" => StopReason::OutOfCache,
        other => anyhow::bail!("unknown stop-reason: {other}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_generate_args_shape() {
        let args = build_generate_args("hello", Some(10));
        assert_eq!(args.len(), 2);
        assert!(matches!(&args[0], Val::String(s) if s == "hello"));
        match &args[1] {
            Val::Record(fields) => {
                assert_eq!(fields.len(), 6);
                assert_eq!(fields[0].0, "max-tokens");
                assert!(matches!(&fields[0].1, Val::Option(Some(_))));
            }
            _ => panic!("options not a record"),
        }
    }

    #[test]
    fn build_generate_args_none_max_tokens() {
        let args = build_generate_args("hi", None);
        match &args[1] {
            Val::Record(fields) => {
                assert!(matches!(&fields[0].1, Val::Option(None)));
            }
            _ => panic!("options not a record"),
        }
    }

    #[test]
    fn decode_event_token() {
        let val = Val::Variant("token".into(), Some(Box::new(Val::String("hello".into()))));
        let e = decode_event(&val).unwrap();
        assert_eq!(e, GenerationEvent::Token("hello".into()));
    }

    #[test]
    fn decode_event_done_stop_token() {
        let val = Val::Variant(
            "done".into(),
            Some(Box::new(Val::Enum("stop-token".into()))),
        );
        let e = decode_event(&val).unwrap();
        assert_eq!(e, GenerationEvent::Done(StopReason::StopToken));
    }

    #[test]
    fn decode_event_done_max_tokens() {
        let val = Val::Variant(
            "done".into(),
            Some(Box::new(Val::Enum("max-tokens".into()))),
        );
        assert_eq!(
            decode_event(&val).unwrap(),
            GenerationEvent::Done(StopReason::MaxTokens)
        );
    }

    #[test]
    fn decode_event_error() {
        let val = Val::Variant("error".into(), Some(Box::new(Val::String("oom".into()))));
        assert_eq!(
            decode_event(&val).unwrap(),
            GenerationEvent::Error("oom".into())
        );
    }

    #[test]
    fn decode_event_unknown_variant_errors() {
        let val = Val::Variant("garbage".into(), None);
        assert!(decode_event(&val).is_err());
    }

    #[test]
    fn decode_generate_result_full_stream() {
        let val = Val::List(vec![
            Val::Variant("token".into(), Some(Box::new(Val::String("a".into())))),
            Val::Variant("token".into(), Some(Box::new(Val::String("b".into())))),
            Val::Variant(
                "done".into(),
                Some(Box::new(Val::Enum("stop-token".into()))),
            ),
        ]);
        let events = decode_generate_result(&val).unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0], GenerationEvent::Token("a".into()));
        assert_eq!(events[2], GenerationEvent::Done(StopReason::StopToken));
    }

    #[test]
    fn decode_generate_result_empty_list() {
        let val = Val::List(vec![]);
        let events = decode_generate_result(&val).unwrap();
        assert!(events.is_empty());
    }

    #[test]
    fn from_bytes_rejects_garbage() {
        let err = Runner::from_bytes(b"not wasm bytes at all").unwrap_err();
        assert!(format!("{err:#}").contains("Component"));
    }
}
