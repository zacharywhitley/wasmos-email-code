//! Native runner for the T5 encoder-decoder guest
//! (`cognition-t5-component-ort`). Proves the slice-4 stack
//! works end-to-end by wiring the guest against a real ORT
//! satisfier + a native `tegmentum:tokenizer` satisfier backed
//! by the HuggingFace `tokenizers` crate.
//!
//! # Migrated 2026-10-11 to `wasmos-runtime-select`
//!
//! Pre-migration this crate owned a raw `wasmtime::Engine` + per-call
//! `Store` + `Linker<HostState>` and dispatched the generate export
//! via `wasmtime::component::Val`. The migration swaps that stack for
//! `wasmos_runtime_select::SelectedSyncRuntime` + `ExecutionContext`
//! + `wasmos_runtime_api::HostImports`; both the
//! `host:onnx-runtime@0.1.0` and `tegmentum:tokenizer/tokenizer@0.1.0`
//! satisfiers install on `HostImports` via their abstraction-side
//! `install_on` wires + the generate export is dispatched via
//! [`wasmos_runtime_select::SelectedSyncInstance::call_export`] with
//! `wasmos_runtime_api::Value` arguments.
//!
//! Public API preserved: [`Runner`] + [`GenerationEvent`] +
//! [`StopReason`] + `from_bytes` / `from_file` / `with_model_dir` /
//! `with_tokenizer_file` / `generate` / `generate_composed` still
//! match the pre-migration shape.
//!
//! # Composition shortcut
//!
//! The T5 guest imports `tegmentum:tokenizer@0.1.0` — a
//! component-satisfied WIT that stringcheese normally provides
//! via a wac-plugged wasm tokenizer-provider. Stringcheese
//! doesn't ship a T5 pack yet, so this runner takes a shortcut:
//! it satisfies the WIT NATIVELY via a `#[host_iface(sync)]`
//! handler ([`t5_tokenizer::T5TokenizerHost`]) backed by
//! `tokenizers::Tokenizer::from_file(tokenizer.json)`.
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
//!   * `WasiEnvironment` — wasi p2 surface with the host-side
//!     `model_dir` preopened at `/models/t5` (read-only), plus
//!     inherited stdio for diagnostics.
//!   * `wasmos_host_primitives_w48::onnx::HostOrtRuntime::install_on`
//!     — the ADR-0029 abstraction-side handler for
//!     `host:onnx-runtime/runtime@0.1.0`. Same one
//!     cognition-vit-runner + cognition-gliner-runner use.
//!   * [`t5_tokenizer::T5TokenizerHost::install_on`] — native
//!     satisfier for `tegmentum:tokenizer/tokenizer@0.1.0`.
//!     Backed by HF's tokenizers crate.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use wasmos_host_primitives_w48::onnx::HostOrtRuntime;
use wasmos_runtime_api::{
    config::OptimizationLevel,
    wasi::{Preopen, WasiEnvironment},
    CompileOptions, CompiledComponent, ComponentSource, ExecutionContext, HostImports,
    RuntimeConfig, Value,
};
use wasmos_runtime_select::SelectedSyncRuntime;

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

const GENERATE_IFACE: &str = "tegmentum:ai/text-generation";
const GENERATE_FN: &str = "generate";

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

/// Native runner. Compile the component + load the tokenizer
/// once + drive many generate() calls against them.
///
/// Owns a `SelectedSyncRuntime` for the lifetime of the runner. Each
/// `generate()` call builds a fresh `ExecutionContext` + instantiates
/// the pre-compiled component, matching the pre-migration
/// fresh-Store-per-call discipline.
pub struct Runner {
    runtime: SelectedSyncRuntime,
    component: CompiledComponent,
    /// Host directory containing encoder_model.onnx +
    /// decoder_model.onnx. Preopened to the guest as
    /// `/models/t5`.
    model_dir: Option<PathBuf>,
    /// Tokenizer loaded from a HuggingFace `tokenizer.json`.
    /// Shared across every generate() call. Used to construct
    /// the per-call `T5TokenizerHost` on the raw-generate path;
    /// the composed-generate path leaves it unset (the composed
    /// wasm brings its own tokenizer).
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
        // The T5 ORT guest routes through onnxruntime + wasi-sdk
        // clang++ compiled C++ bits; `with_wasm_exceptions(true)` is
        // required for the ORT crate's inner cxx lowering.
        let config = RuntimeConfig::default()
            .with_wasm_exceptions(true)
            .with_optimization(OptimizationLevel::Balanced);
        let runtime = SelectedSyncRuntime::new(config)
            .map_err(|e| anyhow!("SelectedSyncRuntime::new: {e}"))?;
        let component = runtime
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes::Bytes::copy_from_slice(wasm_bytes),
                    name: Some("cognition-t5".into()),
                },
                CompileOptions::default(),
            )
            .map_err(|e| anyhow!("compile_component: {e}"))?;
        Ok(Self {
            runtime,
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

    /// Build the per-call `WasiEnvironment` — stdio inherited plus
    /// the host-side model directory preopened read-only at
    /// `/models/t5` when one is wired.
    fn build_wasi(&self) -> Result<WasiEnvironment> {
        let mut env = WasiEnvironment::default()
            .inherit_stdout()
            .inherit_stderr();
        if let Some(dir) = &self.model_dir {
            if !dir.is_dir() {
                anyhow::bail!(
                    "model_dir {dir:?} does not exist or isn't a directory"
                );
            }
            env = env.with_preopen(Preopen::read_only(dir.clone(), "/models/t5"));
        }
        Ok(env)
    }

    /// Drive one generate() round-trip against the RAW T5
    /// guest (imports tegmentum:tokenizer). Requires a
    /// tokenizer to have been wired via
    /// [`Self::with_tokenizer_file`]. Registers the native
    /// tokenizer satisfier on the host-imports surface.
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
        self.generate_inner(prompt, max_tokens, Some(tokenizer))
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
        self.generate_inner(prompt, max_tokens, None)
    }

    fn generate_inner(
        &self,
        prompt: &str,
        max_tokens: Option<u32>,
        tokenizer: Option<Arc<t5_tokenizer::NativeTokenizer>>,
    ) -> Result<Vec<GenerationEvent>> {
        let wasi = self.build_wasi()?;

        // Session-1 ONNX slice: the w48 ONNX satisfier is a
        // `#[host_iface(sync)]` handler that installs on
        // `HostImports` via its abstraction-side wire.
        let mut imports = HostOrtRuntime::new().install_on(HostImports::new());

        // When a native tokenizer is wired, install the
        // `T5TokenizerHost` handler too so the raw T5 guest's
        // `tegmentum:tokenizer` import is satisfied in-process.
        // The composed path leaves `tokenizer` as `None` — the
        // composed wasm brings its own tokenizer and no satisfier
        // fires on the host side.
        if let Some(tok) = tokenizer {
            imports = t5_tokenizer::T5TokenizerHost::new(tok).install_on(imports);
        }

        let ctx = ExecutionContext::new()
            .with_wasi(wasi)
            .with_host_imports(imports);

        let mut instance = self
            .runtime
            .instantiate(&self.component, ctx)
            .map_err(|e| anyhow!("instantiate: {e}"))?;

        let args = build_generate_args(prompt, max_tokens);
        let export_name = format!("{GENERATE_IFACE}#{GENERATE_FN}");
        let results = instance
            .call_export(&export_name, &args)
            .map_err(|e| anyhow!("call_export({export_name}): {e}"))?;

        if results.len() != 1 {
            anyhow::bail!(
                "generate: expected 1 return value, got {}",
                results.len()
            );
        }
        decode_generate_result(&results[0])
    }
}

/// Build the two Value args the WIT `generate(prompt, options)`
/// declares. `options` is a record with six fields — most
/// left None; only max-tokens gets populated when set.
fn build_generate_args(prompt: &str, max_tokens: Option<u32>) -> Vec<Value> {
    let max_tokens_field = match max_tokens {
        Some(v) => Value::Option(Some(Box::new(Value::U32(v)))),
        None => Value::Option(None),
    };
    let options = Value::Record(vec![
        ("max-tokens".to_string(), max_tokens_field),
        ("temperature".to_string(), Value::Option(None)),
        ("top-p".to_string(), Value::Option(None)),
        ("top-k".to_string(), Value::Option(None)),
        ("seed".to_string(), Value::Option(None)),
        ("stop-sequences".to_string(), Value::Option(None)),
    ]);
    vec![Value::String(prompt.to_string()), options]
}

/// Decode `list<event>` into `Vec<GenerationEvent>`.
fn decode_generate_result(val: &Value) -> Result<Vec<GenerationEvent>> {
    let Value::List(items) = val else {
        anyhow::bail!("generate return was not a list");
    };
    items.iter().map(decode_event).collect()
}

fn decode_event(val: &Value) -> Result<GenerationEvent> {
    let Value::Variant { discriminant, payload } = val else {
        anyhow::bail!("event was not a variant");
    };
    match discriminant.as_str() {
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

fn payload_string(payload: &Option<Box<Value>>) -> Result<String> {
    let val = payload
        .as_ref()
        .ok_or_else(|| anyhow!("variant had no payload"))?;
    let Value::String(s) = val.as_ref() else {
        anyhow::bail!("variant payload was not a string");
    };
    Ok(s.clone())
}

fn decode_stop_reason(val: &Value) -> Result<StopReason> {
    let Value::Enum(name) = val else {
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
        assert!(matches!(&args[0], Value::String(s) if s == "hello"));
        match &args[1] {
            Value::Record(fields) => {
                assert_eq!(fields.len(), 6);
                assert_eq!(fields[0].0, "max-tokens");
                assert!(matches!(&fields[0].1, Value::Option(Some(_))));
            }
            _ => panic!("options not a record"),
        }
    }

    #[test]
    fn build_generate_args_none_max_tokens() {
        let args = build_generate_args("hi", None);
        match &args[1] {
            Value::Record(fields) => {
                assert!(matches!(&fields[0].1, Value::Option(None)));
            }
            _ => panic!("options not a record"),
        }
    }

    #[test]
    fn decode_event_token() {
        let val = Value::Variant {
            discriminant: "token".into(),
            payload: Some(Box::new(Value::String("hello".into()))),
        };
        let e = decode_event(&val).unwrap();
        assert_eq!(e, GenerationEvent::Token("hello".into()));
    }

    #[test]
    fn decode_event_done_stop_token() {
        let val = Value::Variant {
            discriminant: "done".into(),
            payload: Some(Box::new(Value::Enum("stop-token".into()))),
        };
        let e = decode_event(&val).unwrap();
        assert_eq!(e, GenerationEvent::Done(StopReason::StopToken));
    }

    #[test]
    fn decode_event_done_max_tokens() {
        let val = Value::Variant {
            discriminant: "done".into(),
            payload: Some(Box::new(Value::Enum("max-tokens".into()))),
        };
        assert_eq!(
            decode_event(&val).unwrap(),
            GenerationEvent::Done(StopReason::MaxTokens)
        );
    }

    #[test]
    fn decode_event_error() {
        let val = Value::Variant {
            discriminant: "error".into(),
            payload: Some(Box::new(Value::String("oom".into()))),
        };
        assert_eq!(
            decode_event(&val).unwrap(),
            GenerationEvent::Error("oom".into())
        );
    }

    #[test]
    fn decode_event_unknown_variant_errors() {
        let val = Value::Variant {
            discriminant: "garbage".into(),
            payload: None,
        };
        assert!(decode_event(&val).is_err());
    }

    #[test]
    fn decode_generate_result_full_stream() {
        let val = Value::List(vec![
            Value::Variant {
                discriminant: "token".into(),
                payload: Some(Box::new(Value::String("a".into()))),
            },
            Value::Variant {
                discriminant: "token".into(),
                payload: Some(Box::new(Value::String("b".into()))),
            },
            Value::Variant {
                discriminant: "done".into(),
                payload: Some(Box::new(Value::Enum("stop-token".into()))),
            },
        ]);
        let events = decode_generate_result(&val).unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0], GenerationEvent::Token("a".into()));
        assert_eq!(events[2], GenerationEvent::Done(StopReason::StopToken));
    }

    #[test]
    fn decode_generate_result_empty_list() {
        let val = Value::List(vec![]);
        let events = decode_generate_result(&val).unwrap();
        assert!(events.is_empty());
    }

    #[test]
    fn from_bytes_rejects_garbage() {
        let err = Runner::from_bytes(b"not wasm bytes at all").unwrap_err();
        let s = format!("{err:#}");
        assert!(
            s.contains("compile_component") || s.contains("Component") || s.contains("wasm"),
            "unexpected: {s}"
        );
    }
}
