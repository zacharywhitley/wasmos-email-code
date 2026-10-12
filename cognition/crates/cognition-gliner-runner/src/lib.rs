//! Native runner for `gliner.composed.wasm` — the wac-plugged
//! composition of `gliner_component.wasm` (retrofit consumer of
//! `tegmentum:tokenizer/tokenizer-source`),
//! `stringcheese-tokenizer-component-hf-source.wasm`, and
//! `inference_provider_ort.wasm`.
//!
//! Sibling of [`cognition_vit_runner`] and [`cognition_t5_runner`]:
//! wires wasi:filesystem + host:onnx-runtime satisfier, instantiates
//! the guest, and drives one `predict_entities()` round-trip.
//!
//! # ADR-0029 migration (2026-10-11)
//!
//! Migrated from the raw `wasmtime::{Engine, Store, Linker}` triad
//! onto `wasmos_runtime_select::SelectedSyncRuntime` +
//! `ExecutionContext::new().with_wasi(WasiEnvironment).with_host_
//! imports(HostImports)` as part of the cognition ADR-0029 §9
//! minimum-viable close.  The ONNX satisfier now installs via its
//! abstraction-side `install_on` wire on `HostImports` rather than
//! the Slice-2A `sync_bridge_resource::install_host_call` bridge.
//! Guest calls now go through `SelectedSyncInstance::call_export`
//! on `wasmos_runtime_api::Value` instead of `wasmtime::component::
//! Func::call` on `wasmtime::component::Val`.
//!
//! # Model preopen
//!
//! The composed guest's `MODEL_NAME` is `gliner_medium-v2.1`, so
//! inference-provider-ort walks
//! `/models/gliner_medium-v2.1/{model.onnx, tokenizer.json}`.  The
//! runner mounts the caller-supplied model dir at that WASI path.
//!
//! # Wire shape
//!
//! WIT signature:
//! `predict-entities: func(request-json: string, hint: ner-hint,
//!  max-spans: option<u32>) -> result<list<f32>, string>`.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use serde::Serialize;
use wasmos_runtime_api::{
    config::OptimizationLevel,
    wasi::{Preopen, WasiEnvironment},
    CompileOptions, CompiledComponent, ComponentSource, ExecutionContext, HostImports,
    RuntimeConfig, Value,
};
use wasmos_runtime_select::SelectedSyncRuntime;

const NER_IFACE: &str = "tegmentum:ai/ner";
const PREDICT_ENTITIES_METHOD: &str = "predict-entities";

/// One entity span the runner decodes from a `predict_entities`
/// call.  Character offsets are into the caller-supplied `text`
/// (utf-8 byte offsets, per gliner's own convention).
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
    pub label_idx: u32,
    pub label: String,
    pub score: f32,
}

/// Native runner. Compile the component once + drive many
/// `predict_entities` calls against it.
pub struct Runner {
    runtime: SelectedSyncRuntime,
    component: CompiledComponent,
    model_dir: Option<PathBuf>,
    model_name: String,
}

impl std::fmt::Debug for Runner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runner")
            .field("model_dir", &self.model_dir)
            .field("model_name", &self.model_name)
            .finish_non_exhaustive()
    }
}

/// Default model-name segment the composed guest's inference-
/// provider-ort walks (per `MODEL_NAME = "gliner_medium-v2.1"` in
/// `crates/gliner-component/src/wasm.rs`).  Override at runtime
/// via [`Runner::with_model_name`].
pub const DEFAULT_MODEL_NAME: &str = "gliner_medium-v2.1";

impl Runner {
    /// Build a runner from raw wasm bytes.  Builds a fresh
    /// `SelectedSyncRuntime` + compiles the component once.
    pub fn from_bytes(wasm_bytes: &[u8]) -> Result<Self> {
        // The composed guest routes through onnxruntime + wasi-sdk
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
                    name: Some("gliner".into()),
                },
                CompileOptions::default(),
            )
            .map_err(|e| anyhow!("compile_component: {e}"))?;
        Ok(Self {
            runtime,
            component,
            model_dir: None,
            model_name: DEFAULT_MODEL_NAME.to_string(),
        })
    }

    /// Build from a wasm file on disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let bytes = std::fs::read(path.as_ref())
            .with_context(|| format!("read {}", path.as_ref().display()))?;
        Self::from_bytes(&bytes)
    }

    /// Set the host directory to preopen at `/models/<model_name>`.
    pub fn with_model_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.model_dir = Some(dir.into());
        self
    }

    /// Override the model-name segment the composed guest walks.
    pub fn with_model_name(mut self, name: impl Into<String>) -> Self {
        self.model_name = name.into();
        self
    }

    fn build_wasi(&self) -> Result<WasiEnvironment> {
        let mut env = WasiEnvironment::default()
            .inherit_stdout()
            .inherit_stderr()
            .inherit_env();
        if let Some(dir) = &self.model_dir {
            if !dir.is_dir() {
                anyhow::bail!(
                    "model_dir {dir:?} does not exist or isn't a directory"
                );
            }
            let preopen_path = format!("/models/{}", self.model_name);
            env = env.with_preopen(Preopen::read_only(dir.clone(), preopen_path));
        }
        Ok(env)
    }

    /// Drive one `predict_entities` call.
    pub fn predict_entities(
        &self,
        text: &str,
        labels: &[&str],
        threshold: Option<f32>,
        max_spans: Option<u32>,
    ) -> Result<Vec<Span>> {
        let wasi = self.build_wasi()?;

        // Session-1 ONNX slice: the w48 ONNX satisfier is now a
        // `#[host_iface(sync)]` handler that installs on
        // `HostImports` via its abstraction-side wire.
        let imports = wasmos_host_primitives_w48::onnx::HostOrtRuntime::new()
            .install_on(HostImports::new());

        let ctx = ExecutionContext::new()
            .with_wasi(wasi)
            .with_host_imports(imports);

        let mut instance = self
            .runtime
            .instantiate(&self.component, ctx)
            .map_err(|e| anyhow!("instantiate: {e}"))?;

        let args = build_predict_args(text, labels, threshold, max_spans)?;
        let fq_name = format!("{NER_IFACE}#{PREDICT_ENTITIES_METHOD}");
        let results = instance
            .call_export(&fq_name, &args)
            .map_err(|e| anyhow!("call_export({fq_name}): {e}"))?;
        if results.len() != 1 {
            anyhow::bail!(
                "predict-entities expected 1 return, got {}",
                results.len()
            );
        }
        decode_predict_result(&results[0], labels)
    }
}

/// Serialise the WIT request-json field the guest parses.
#[derive(Serialize)]
struct RequestBody<'a> {
    text: &'a str,
    #[serde(rename = "labels-csv")]
    labels_csv: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    threshold: Option<f32>,
}

fn build_predict_args(
    text: &str,
    labels: &[&str],
    threshold: Option<f32>,
    max_spans: Option<u32>,
) -> Result<Vec<Value>> {
    if labels.iter().any(|l| l.contains(',')) {
        anyhow::bail!("gliner labels must not contain `,` (would silently split into two)");
    }
    let body = RequestBody {
        text,
        labels_csv: labels.join(","),
        threshold,
    };
    let request_json =
        serde_json::to_string(&body).context("serialising predict_entities request-json")?;
    let request_json_val = Value::String(request_json);
    let hint = Value::Variant {
        discriminant: "default".to_string(),
        payload: None,
    };
    let max_spans_val = match max_spans {
        Some(n) => Value::Option(Some(Box::new(Value::U32(n)))),
        None => Value::Option(None),
    };
    Ok(vec![request_json_val, hint, max_spans_val])
}

fn decode_predict_result(val: &Value, labels: &[&str]) -> Result<Vec<Span>> {
    let Value::Result(inner) = val else {
        anyhow::bail!("predict-entities return was not a result variant");
    };
    match inner {
        Ok(payload) => {
            let payload = payload
                .as_ref()
                .ok_or_else(|| anyhow!("predict-entities ok payload was empty"))?;
            let Value::List(items) = payload.as_ref() else {
                anyhow::bail!("predict-entities ok payload was not a list");
            };
            if items.len() % 4 != 0 {
                anyhow::bail!(
                    "predict-entities returned {} floats, expected a multiple of 4 (start, end, label_idx, score per span)",
                    items.len()
                );
            }
            let mut spans = Vec::with_capacity(items.len() / 4);
            for chunk in items.chunks_exact(4) {
                let start = as_f32(&chunk[0], "start")? as u32;
                let end = as_f32(&chunk[1], "end")? as u32;
                let label_idx_f = as_f32(&chunk[2], "label_idx")?;
                let label_idx = label_idx_f as u32;
                let score = as_f32(&chunk[3], "score")?;
                let label = labels
                    .get(label_idx as usize)
                    .map(|s| (*s).to_string())
                    .unwrap_or_default();
                spans.push(Span {
                    start,
                    end,
                    label_idx,
                    label,
                    score,
                });
            }
            Ok(spans)
        }
        Err(payload) => {
            let payload = payload
                .as_ref()
                .ok_or_else(|| anyhow!("predict-entities err payload was empty"))?;
            let Value::String(msg) = payload.as_ref() else {
                anyhow::bail!("predict-entities err payload was not a string");
            };
            anyhow::bail!("predict-entities error: {msg}")
        }
    }
}

fn as_f32(val: &Value, field: &str) -> Result<f32> {
    match val {
        Value::F32(f) => Ok(*f),
        other => anyhow::bail!("predict-entities returned {field} as non-f32: {other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_predict_args_shape() {
        let args = build_predict_args(
            "hello world",
            &["person", "org"],
            Some(0.5),
            Some(4),
        )
        .expect("build_predict_args");
        assert_eq!(args.len(), 3);
        let Value::String(s) = &args[0] else { panic!("arg0 not string") };
        assert!(s.contains("\"text\":\"hello world\""));
        assert!(s.contains("\"labels-csv\":\"person,org\""));
        assert!(s.contains("\"threshold\":0.5"));
        let Value::Variant { discriminant, payload } = &args[1] else {
            panic!("arg1 not variant")
        };
        assert_eq!(discriminant, "default");
        assert!(payload.is_none());
        let Value::Option(Some(inner)) = &args[2] else { panic!("arg2 not option-some") };
        let Value::U32(n) = inner.as_ref() else { panic!("arg2 inner not u32") };
        assert_eq!(*n, 4);
    }

    #[test]
    fn build_predict_args_rejects_comma_in_label() {
        let err = build_predict_args("t", &["a,b"], None, None).unwrap_err();
        assert!(err.to_string().contains("must not contain `,`"));
    }

    #[test]
    fn decode_predict_result_reshapes_flat_floats() {
        let payload = Value::List(vec![
            Value::F32(0.0),
            Value::F32(10.0),
            Value::F32(0.0),
            Value::F32(0.99),
            Value::F32(19.0),
            Value::F32(28.0),
            Value::F32(1.0),
            Value::F32(0.97),
        ]);
        let val = Value::Result(Ok(Some(Box::new(payload))));
        let labels = ["person", "organization"];
        let spans = decode_predict_result(&val, &labels).expect("decode");
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].start, 0);
        assert_eq!(spans[0].end, 10);
        assert_eq!(spans[0].label, "person");
        assert!((spans[0].score - 0.99).abs() < 1e-5);
        assert_eq!(spans[1].label, "organization");
    }

    #[test]
    fn decode_predict_result_surfaces_error_string() {
        let err_payload = Value::String("inference-failed: boom".into());
        let val = Value::Result(Err(Some(Box::new(err_payload))));
        let err = decode_predict_result(&val, &[]).unwrap_err();
        assert!(err.to_string().contains("inference-failed: boom"));
    }
}
