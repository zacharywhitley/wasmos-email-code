//! Native runner for the ViT image-classification guests
//! (`cognition-vit-component` mock, `cognition-vit-component-ort`
//! real-ORT). Proves the slice-3 / slice-4 stack works end-to-end
//! by wiring the guest against a real `host:onnx-runtime@0.1.0`
//! satisfier + driving one `classify()` round-trip.
//!
//! # Migrated 2026-10-11 to `wasmos-runtime-select`
//!
//! Pre-migration this crate owned a raw `wasmtime::Engine` + per-call
//! `Store` + `Linker<HostState>` and dispatched the classify export
//! via `wasmtime::component::Val`. The migration swaps that stack for
//! `wasmos_runtime_select::SelectedSyncRuntime` + `ExecutionContext`
//! + `wasmos_runtime_api::HostImports`; the `host:onnx-runtime@0.1.0`
//! satisfier installs on `HostImports` via its `install_on` wire +
//! the classify export is dispatched via
//! [`wasmos_runtime_select::SelectedSyncInstance::call_export`] with
//! `wasmos_runtime_api::Value` arguments.
//!
//! Public API preserved: [`Runner`] + [`ClassScore`] + `from_bytes` /
//! `from_file` / `with_model_dir` / `classify` still match the
//! pre-migration shape.
//!
//! # Deferred: wasi:nn guest-inference variant
//!
//! The pre-migration runner also wired `wasi:nn` via
//! `cognition-wasi-nn-native-host` so the same `Runner` served both
//! the `cognition-vit-component-ort` (host-inference) + the
//! `cognition-vit-component-wasi-nn` (guest-inference) variants.
//! The ADR-0029 abstraction has no `wasi:nn` satisfier yet, so this
//! migration drops that wire. The `wasi_nn_guest_classify_or_skip`
//! integration test unconditionally self-skips with a deferral note.
//! Follow-on: expose `wasi:nn` through the abstraction + restore the
//! two-variant runner.
//!
//! # What gets wired
//!
//!   * `WasiEnvironment` — wasi p2 surface with the host-side
//!     `model_dir` preopened at `/models/vit` (read-only), plus
//!     inherited stdio for diagnostics.
//!   * `wasmos_host_primitives_w48::onnx::HostOrtRuntime::install_on`
//!     — the ADR-0029 abstraction-side handler for
//!     `host:onnx-runtime/runtime@0.1.0`.  Backed by the `ort` crate.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use wasmos_host_primitives_w48::onnx::HostOrtRuntime;
use wasmos_runtime_api::{
    config::OptimizationLevel,
    wasi::{Preopen, WasiEnvironment},
    CompileOptions, CompiledComponent, ComponentSource, ExecutionContext, HostImports,
    RuntimeConfig, Value,
};
use wasmos_runtime_select::SelectedSyncRuntime;

const CLASSIFY_IFACE: &str = "tegmentum:ai/image-classification";
const CLASSIFY_FN: &str = "classify";

/// Top-K result one `classify` call produces. Sorted
/// descending by `score` (the guest already sorts, and the
/// runner just projects the WIT result-list to this
/// struct).
#[derive(Debug, Clone, PartialEq)]
pub struct ClassScore {
    pub label_id: u32,
    pub score: f32,
}

/// Native runner. Compile the component once + drive many
/// `classify` calls against it.
///
/// Owns a `SelectedSyncRuntime` for the lifetime of the runner. Each
/// `classify()` call builds a fresh `ExecutionContext` + instantiates
/// the pre-compiled component, matching the pre-migration
/// fresh-Store-per-call discipline.
pub struct Runner {
    runtime: SelectedSyncRuntime,
    component: CompiledComponent,
    /// Optional host directory to mount at `/models/vit` for the
    /// ORT guest to read `model.onnx` from. Absent = no preopen
    /// (the mock guest doesn't need one).
    model_dir: Option<PathBuf>,
}

impl std::fmt::Debug for Runner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runner")
            .field("model_dir", &self.model_dir)
            .finish_non_exhaustive()
    }
}

impl Runner {
    /// Build a runner from raw wasm bytes. Compiles the component
    /// once with a fresh `SelectedSyncRuntime`.
    pub fn from_bytes(wasm_bytes: &[u8]) -> Result<Self> {
        let config = RuntimeConfig::default()
            .with_wasm_exceptions(true)
            .with_optimization(OptimizationLevel::Balanced);
        let runtime = SelectedSyncRuntime::new(config)
            .map_err(|e| anyhow!("SelectedSyncRuntime::new: {e}"))?;
        let component = runtime
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes::Bytes::copy_from_slice(wasm_bytes),
                    name: Some("cognition-vit".into()),
                },
                CompileOptions::default(),
            )
            .map_err(|e| anyhow!("compile_component: {e}"))?;
        Ok(Self {
            runtime,
            component,
            model_dir: None,
        })
    }

    /// Build from a wasm file on disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let bytes = std::fs::read(path.as_ref())
            .with_context(|| format!("read {}", path.as_ref().display()))?;
        Self::from_bytes(&bytes)
    }

    /// Set the host directory to preopen as `/models/vit`.
    /// The ORT guest reads `model.onnx` from this preopen via
    /// `wasi:filesystem`. Required for the ORT variant; harmless
    /// for the mock variant.
    pub fn with_model_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.model_dir = Some(dir.into());
        self
    }

    /// Build the `WasiEnvironment` for one classify call.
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
            env = env.with_preopen(Preopen::read_only(dir.clone(), "/models/vit"));
        }
        Ok(env)
    }

    /// Build the `HostImports` for one classify call.
    fn build_host_imports(&self) -> HostImports {
        HostOrtRuntime::new().install_on(HostImports::new())
    }

    /// Drive one classify round-trip. Returns the top-K
    /// `(label_id, score)` pairs sorted descending by score.
    ///
    /// `pixel_data` MUST be `height * width * 3` floats laid out
    /// NCHW (batch = 1 implicit). `top_k` = None ⇒ backend default
    /// (typically 5, or whatever `ClassifyOptions.top-k = none`
    /// maps to on the guest).
    pub fn classify(
        &self,
        pixel_data: Vec<f32>,
        height: u32,
        width: u32,
        top_k: Option<u32>,
    ) -> Result<Vec<ClassScore>> {
        let expected = (height as usize)
            .checked_mul(width as usize)
            .and_then(|hw| hw.checked_mul(3))
            .ok_or_else(|| anyhow!("dims overflow"))?;
        if pixel_data.len() != expected {
            anyhow::bail!(
                "pixel_data length {} does not match {height}x{width}x3 = {expected}",
                pixel_data.len()
            );
        }

        let wasi = self.build_wasi()?;
        let imports = self.build_host_imports();
        let ctx = ExecutionContext::new()
            .with_wasi(wasi)
            .with_host_imports(imports);
        let mut instance = self
            .runtime
            .instantiate(&self.component, ctx)
            .map_err(|e| anyhow!("instantiate: {e}"))?;

        let args = build_classify_args(pixel_data, height, width, top_k);
        let export_name = format!("{CLASSIFY_IFACE}#{CLASSIFY_FN}");
        let results = instance
            .call_export(&export_name, &args)
            .map_err(|e| anyhow!("call_export({export_name}): {e}"))?;

        if results.len() != 1 {
            anyhow::bail!(
                "classify: expected 1 return value, got {}",
                results.len()
            );
        }
        decode_classify_result(&results[0])
    }
}

/// Build the four `Value` arguments the WIT signature declares:
/// `data: list<f32>`, `height: u32`, `width: u32`,
/// `options: classify-options`.
fn build_classify_args(
    pixel_data: Vec<f32>,
    height: u32,
    width: u32,
    top_k: Option<u32>,
) -> Vec<Value> {
    let data = Value::List(pixel_data.into_iter().map(Value::F32).collect());
    let top_k_field = match top_k {
        Some(k) => Value::Option(Some(Box::new(Value::U32(k)))),
        None => Value::Option(None),
    };
    let options = Value::Record(vec![("top-k".to_string(), top_k_field)]);
    vec![data, Value::U32(height), Value::U32(width), options]
}

/// Decode the `result<list<class-score>, classify-error>` return
/// value into a native `Vec<ClassScore>`.
fn decode_classify_result(val: &Value) -> Result<Vec<ClassScore>> {
    let Value::Result(inner) = val else {
        anyhow::bail!("classify return was not a result variant");
    };
    match inner {
        Ok(payload) => {
            let payload = payload
                .as_ref()
                .ok_or_else(|| anyhow!("classify ok payload was empty"))?;
            let scores = match payload.as_ref() {
                Value::List(items) => items,
                other => anyhow::bail!("classify ok payload was not a list: {other:?}"),
            };
            scores.iter().map(decode_class_score).collect()
        }
        Err(payload) => {
            let payload = payload
                .as_ref()
                .ok_or_else(|| anyhow!("classify err payload was empty"))?;
            anyhow::bail!("classify error: {}", format_classify_error(payload))
        }
    }
}

fn decode_class_score(val: &Value) -> Result<ClassScore> {
    let Value::Record(fields) = val else {
        anyhow::bail!("class-score was not a record");
    };
    let mut label_id: Option<u32> = None;
    let mut score: Option<f32> = None;
    for (name, v) in fields {
        match name.as_str() {
            "label-id" => {
                if let Value::U32(id) = v {
                    label_id = Some(*id);
                }
            }
            "score" => {
                if let Value::F32(s) = v {
                    score = Some(*s);
                }
            }
            _ => {}
        }
    }
    Ok(ClassScore {
        label_id: label_id.ok_or_else(|| anyhow!("class-score missing label-id"))?,
        score: score.ok_or_else(|| anyhow!("class-score missing score"))?,
    })
}

fn format_classify_error(val: &Value) -> String {
    match val {
        Value::Variant { discriminant, payload } => {
            let inner = match payload.as_deref() {
                Some(Value::String(s)) => s.clone(),
                Some(v) => format!("{v:?}"),
                None => String::new(),
            };
            if inner.is_empty() {
                discriminant.clone()
            } else {
                format!("{discriminant}({inner})")
            }
        }
        other => format!("{other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_classify_args_has_four_vals() {
        let args = build_classify_args(vec![0.5; 12], 2, 2, Some(3));
        assert_eq!(args.len(), 4);
        match &args[0] {
            Value::List(items) => assert_eq!(items.len(), 12),
            _ => panic!("first arg not a list"),
        }
        assert!(matches!(&args[1], Value::U32(2)));
        assert!(matches!(&args[2], Value::U32(2)));
        match &args[3] {
            Value::Record(fields) => {
                assert_eq!(fields.len(), 1);
                assert_eq!(fields[0].0, "top-k");
                assert!(matches!(&fields[0].1, Value::Option(Some(_))));
            }
            _ => panic!("options not a record"),
        }
    }

    #[test]
    fn build_classify_args_none_top_k() {
        let args = build_classify_args(vec![0.5; 3], 1, 1, None);
        match &args[3] {
            Value::Record(fields) => {
                assert!(matches!(&fields[0].1, Value::Option(None)));
            }
            _ => panic!("options not a record"),
        }
    }

    #[test]
    fn decode_classify_result_ok_extracts_scores() {
        let payload = Value::List(vec![
            Value::Record(vec![
                ("label-id".into(), Value::U32(207)),
                ("score".into(), Value::F32(0.85)),
            ]),
            Value::Record(vec![
                ("label-id".into(), Value::U32(281)),
                ("score".into(), Value::F32(0.10)),
            ]),
        ]);
        let val = Value::Result(Ok(Some(Box::new(payload))));
        let scores = decode_classify_result(&val).unwrap();
        assert_eq!(scores.len(), 2);
        assert_eq!(scores[0].label_id, 207);
        assert!((scores[0].score - 0.85).abs() < 1e-6);
        assert_eq!(scores[1].label_id, 281);
    }

    #[test]
    fn decode_classify_result_err_bubbles_error() {
        let err_payload = Value::Variant {
            discriminant: "shape".into(),
            payload: Some(Box::new(Value::String("wrong dims".into()))),
        };
        let val = Value::Result(Err(Some(Box::new(err_payload))));
        let err = decode_classify_result(&val).unwrap_err();
        let s = format!("{err}");
        assert!(s.contains("shape"));
        assert!(s.contains("wrong dims"));
    }

    #[test]
    fn decode_classify_result_non_result_errors() {
        let val = Value::Bool(true);
        assert!(decode_classify_result(&val).is_err());
    }

    #[test]
    fn decode_class_score_missing_fields_errors() {
        let val = Value::Record(vec![("label-id".into(), Value::U32(1))]);
        assert!(decode_class_score(&val).is_err());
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
