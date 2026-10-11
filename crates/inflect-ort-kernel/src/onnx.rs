//! Native ORT driver behind `tegmentum:ai/inference`. One `LoadedModel`
//! wraps one loaded (encoder, decoder) session pair plus the `config.json`
//! bytes so `model.metadata("config.json")` can serve them across the WIT
//! boundary without re-reading from disk.
//!
//! Only ort (native onnxruntime) is used here — no wasmtime types. The
//! wasmtime wiring is centralized in each embedder crate so this file
//! stays testable in isolation.
//!
//! Extracted verbatim in the Milestone 7 follow-up from
//! `crates/inference-provider-ort/src/kernel/onnx.rs` (M7.2), which in
//! turn was lifted verbatim from
//! `crates/inflect-component-host/src/host/onnx.rs` (M5). This crate is
//! now the single source of truth for both embedders and the
//! inference-provider-ort native rlib tests.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use ort::session::{Session, SessionInputValue};
use ort::value::{DynValue, DynValueTypeMarker, Tensor, Value};

/// A single tensor payload as it crosses the inference seam. Mirrors the
/// WIT `variant tensor-data` at
/// `tegmentum:ai/inference.tensor-data`. Kept as a plain Rust enum so the
/// ORT-facing code doesn't have to reference generated bindings types.
#[derive(Debug, Clone)]
pub enum TensorPayload {
    Float32(Vec<f32>),
    Float16(Vec<u16>),
    Int32(Vec<i32>),
    Int64(Vec<i64>),
    Uint8(Vec<u8>),
    Int8(Vec<i8>),
}

/// A tensor: shape + typed payload.
#[derive(Debug, Clone)]
pub struct GenericTensor {
    pub shape: Vec<u32>,
    pub data: TensorPayload,
}

/// A named tensor for `invoke` inputs and outputs.
#[derive(Debug, Clone)]
pub struct GenericNamedTensor {
    pub name: String,
    pub value: GenericTensor,
}

/// Errors from the generic inference interface. Mirrors the WIT
/// `inference-error`.
#[derive(Debug, Clone)]
pub enum GenericInferenceError {
    ModelNotFound(String),
    UnknownGraph(String),
    InvalidInput(String),
    ExecutionFailed(String),
    Unsupported(String),
}

/// One loaded model: a `{ graph-name → onnx-session }` map plus a
/// `{ metadata-key → bytes }` map served by the WIT `metadata()` call.
///
/// Three concrete bundle shapes ship today:
///   - Inflect: `{ encoder.onnx, decoder.onnx, config.json }` — loaded
///     via [`LoadedModel::load_from_dir`].
///   - YOLOv8n (M10): `{ model.onnx, labels.json }` under graph name
///     `"default"` — loaded via [`LoadedModel::load_yolo_from_dir`].
///   - BGE-small BERT (M11): `{ model.onnx, tokenizer.json }` under
///     graph name `"default"` — loaded via
///     [`LoadedModel::load_bert_from_dir`].
///
/// A future workload with a different filename convention adds a fourth
/// constructor; the generic interface says nothing about graph names or
/// metadata keys.
pub struct LoadedModel {
    pub sessions: HashMap<String, Session>,
    /// Model-family metadata (`config.json`, `labels.json`, tokenizer
    /// bytes, provenance, ...). Served through `metadata(key)`.
    pub metadata_blobs: HashMap<String, Vec<u8>>,
    /// Directory the model was loaded from — recorded for logging only.
    pub source_dir: PathBuf,
}

impl LoadedModel {
    /// Loads `encoder.onnx`, `decoder.onnx`, and `config.json` from
    /// `model_dir` — the Inflect bundle shape from Milestone 5. Errors
    /// bubble up with context describing which file failed.
    pub fn load_from_dir(model_dir: &Path) -> Result<Self> {
        let config_bytes = std::fs::read(model_dir.join("config.json"))
            .with_context(|| format!("reading config.json in {}", model_dir.display()))?;
        let encoder = Session::builder()?
            .commit_from_file(model_dir.join("encoder.onnx"))
            .with_context(|| format!("loading encoder.onnx in {}", model_dir.display()))?;
        let decoder = Session::builder()?
            .commit_from_file(model_dir.join("decoder.onnx"))
            .with_context(|| format!("loading decoder.onnx in {}", model_dir.display()))?;

        let mut sessions = HashMap::new();
        sessions.insert("encoder".to_string(), encoder);
        sessions.insert("decoder".to_string(), decoder);

        let mut metadata_blobs = HashMap::new();
        metadata_blobs.insert("config.json".to_string(), config_bytes);

        Ok(Self {
            sessions,
            metadata_blobs,
            source_dir: model_dir.to_path_buf(),
        })
    }

    /// Loads `model.onnx` and `labels.json` from `model_dir` under a
    /// single graph named `"default"` — the YOLOv8n bundle shape from
    /// Milestone 10. Errors bubble up with context describing which
    /// file failed.
    pub fn load_yolo_from_dir(model_dir: &Path) -> Result<Self> {
        let labels_bytes = std::fs::read(model_dir.join("labels.json"))
            .with_context(|| format!("reading labels.json in {}", model_dir.display()))?;
        let model = Session::builder()?
            .commit_from_file(model_dir.join("model.onnx"))
            .with_context(|| format!("loading model.onnx in {}", model_dir.display()))?;

        let mut sessions = HashMap::new();
        sessions.insert("default".to_string(), model);

        let mut metadata_blobs = HashMap::new();
        metadata_blobs.insert("labels.json".to_string(), labels_bytes);

        Ok(Self {
            sessions,
            metadata_blobs,
            source_dir: model_dir.to_path_buf(),
        })
    }

    /// Loads `model.onnx` and `tokenizer.json` from `model_dir` under a
    /// single graph named `"default"` — the BGE-small-en / BERT-family
    /// bundle shape from Milestone 11. Errors bubble up with context
    /// describing which file failed.
    ///
    /// Structurally identical to [`Self::load_yolo_from_dir`]; only the
    /// metadata key differs (`tokenizer.json` vs `labels.json`). The
    /// metadata bytes travel unchanged across the M5 inference seam via
    /// `model.metadata("tokenizer.json")` and are re-hydrated on the
    /// component side by the `tokenizers` crate.
    pub fn load_bert_from_dir(model_dir: &Path) -> Result<Self> {
        let tokenizer_bytes = std::fs::read(model_dir.join("tokenizer.json"))
            .with_context(|| {
                format!("reading tokenizer.json in {}", model_dir.display())
            })?;
        let model = Session::builder()?
            .commit_from_file(model_dir.join("model.onnx"))
            .with_context(|| format!("loading model.onnx in {}", model_dir.display()))?;

        let mut sessions = HashMap::new();
        sessions.insert("default".to_string(), model);

        let mut metadata_blobs = HashMap::new();
        metadata_blobs.insert("tokenizer.json".to_string(), tokenizer_bytes);

        Ok(Self {
            sessions,
            metadata_blobs,
            source_dir: model_dir.to_path_buf(),
        })
    }

    /// Graphs this bundle exposes. Order follows insertion (HashMap
    /// doesn't guarantee order — this is fine per the WIT contract
    /// which explicitly says "order is not guaranteed").
    pub fn graphs(&self) -> Vec<String> {
        self.sessions.keys().cloned().collect()
    }

    /// Names of the inputs the named session declares.
    pub fn input_names(&self, graph: &str) -> Result<Vec<String>, GenericInferenceError> {
        let session = self
            .sessions
            .get(graph)
            .ok_or_else(|| GenericInferenceError::UnknownGraph(graph.to_string()))?;
        Ok(session.inputs.iter().map(|i| i.name.clone()).collect())
    }

    /// Metadata blob by key. Keys today: `"config.json"` (Inflect
    /// bundle), `"labels.json"` (YOLOv8n bundle), and
    /// `"tokenizer.json"` (BGE-small BERT bundle). Returns `None`
    /// when the bundle has no such blob — same contract as the WIT
    /// `option<list<u8>>` return type.
    pub fn metadata(&self, key: &str) -> Option<Vec<u8>> {
        self.metadata_blobs.get(key).cloned()
    }
}

/// Convert a WIT-shaped tensor input into an ORT owned tensor value.
///
/// Only Float32 and Int64 are wired up — those cover Inflect's full input
/// surface (tokens/lengths i64; length_scale, noise_scale_w, z_p, y_mask
/// f32). The other four variants return `Unsupported`; callers that need
/// them add their conversion here and the corresponding extract-side
/// variant in [`ort_value_to_generic`].
fn generic_to_ort_value(
    name: &str,
    tensor: GenericTensor,
) -> Result<SessionInputValue<'static>, GenericInferenceError> {
    let shape_i64: Vec<i64> = tensor.shape.iter().map(|&d| d as i64).collect();
    match tensor.data {
        TensorPayload::Float32(v) => {
            let t = Tensor::from_array((shape_i64, v)).map_err(|e| {
                GenericInferenceError::InvalidInput(format!(
                    "input '{name}': float32 tensor construction failed: {e}"
                ))
            })?;
            Ok(SessionInputValue::from(DynValue::from(t)))
        }
        TensorPayload::Int64(v) => {
            let t = Tensor::from_array((shape_i64, v)).map_err(|e| {
                GenericInferenceError::InvalidInput(format!(
                    "input '{name}': int64 tensor construction failed: {e}"
                ))
            })?;
            Ok(SessionInputValue::from(DynValue::from(t)))
        }
        TensorPayload::Float16(_)
        | TensorPayload::Int32(_)
        | TensorPayload::Uint8(_)
        | TensorPayload::Int8(_) => Err(GenericInferenceError::Unsupported(format!(
            "input '{name}': element type not implemented in the Milestone 7.2 provider"
        ))),
    }
}

/// Convert an ORT output tensor back to a WIT-shaped tensor. Same
/// coverage note as [`generic_to_ort_value`]: Float32 and Int64 wired,
/// the other four return `Unsupported`.
fn ort_value_to_generic(
    name: &str,
    value: &Value<DynValueTypeMarker>,
) -> Result<GenericTensor, GenericInferenceError> {
    // Extract the tensor's element type via a couple of typed attempts.
    // We try f32 first because every Inflect output we care about is
    // f32; then i64. Everything else falls through to Unsupported.
    if let Ok((shape, data)) = value.try_extract_tensor::<f32>() {
        let shape_u32: Vec<u32> = shape.iter().map(|&d| d as u32).collect();
        return Ok(GenericTensor {
            shape: shape_u32,
            data: TensorPayload::Float32(data.to_vec()),
        });
    }
    if let Ok((shape, data)) = value.try_extract_tensor::<i64>() {
        let shape_u32: Vec<u32> = shape.iter().map(|&d| d as u32).collect();
        return Ok(GenericTensor {
            shape: shape_u32,
            data: TensorPayload::Int64(data.to_vec()),
        });
    }
    Err(GenericInferenceError::Unsupported(format!(
        "output '{name}': element type not implemented in the Milestone 7.2 provider"
    )))
}

/// Run one graph on the given loaded model.
pub fn invoke(
    model: &mut LoadedModel,
    graph: &str,
    inputs: Vec<GenericNamedTensor>,
) -> Result<Vec<GenericNamedTensor>, GenericInferenceError> {
    let session = model
        .sessions
        .get_mut(graph)
        .ok_or_else(|| GenericInferenceError::UnknownGraph(graph.to_string()))?;

    // Validate every named input actually appears on the session before
    // we start converting — clearer errors than ort's message otherwise.
    let declared: Vec<String> = session.inputs.iter().map(|i| i.name.clone()).collect();
    for named in &inputs {
        if !declared.iter().any(|d| d == &named.name) {
            return Err(GenericInferenceError::InvalidInput(format!(
                "graph '{graph}' has no input '{}' (declared: {:?})",
                named.name, declared
            )));
        }
    }

    let mut ort_inputs: Vec<(std::borrow::Cow<'static, str>, SessionInputValue<'static>)> =
        Vec::with_capacity(inputs.len());
    for named in inputs {
        let value = generic_to_ort_value(&named.name, named.value)?;
        ort_inputs.push((std::borrow::Cow::Owned(named.name), value));
    }

    let outputs = session.run(ort_inputs).map_err(|e| {
        GenericInferenceError::ExecutionFailed(format!(
            "graph '{graph}' in {}: {e}",
            model.source_dir.display()
        ))
    })?;

    let mut result: Vec<GenericNamedTensor> = Vec::with_capacity(outputs.len());
    for (name, value) in outputs.iter() {
        // `value` is a `ValueRef<'_, DynValueTypeMarker>` which derefs to
        // `Value<DynValueTypeMarker>`; the extract calls live on `Value`.
        let generic = ort_value_to_generic(name, &value)?;
        result.push(GenericNamedTensor {
            name: name.to_string(),
            value: generic,
        });
    }

    Ok(result)
}
