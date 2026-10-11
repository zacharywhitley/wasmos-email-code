//! ONNX Runtime adapter for the boring inference-engine SPI
//! (`wit/spec/inference-engine.wit`, task #1165). First mover of the
//! `tegmentum:cognition-inference-engine@0.1.0` contract.
//!
//! # Shape
//!
//! `OrtInferenceEngine` implements the [`InferenceEngine`] trait. A
//! caller does:
//!
//! ```no_run
//! use cognition_ort_inference_engine::{
//!     OrtInferenceEngine, InferenceEngine, ModelRef, CapabilitySet,
//! };
//!
//! let engine = OrtInferenceEngine::new();
//! let model = ModelRef { tri: "file:///path/to/model.onnx".into() };
//! let request = CapabilitySet::from_pairs([("device", "cpu")]);
//! let executable = engine.load(&model, &request).unwrap();
//! let sig = executable.inspect();
//! let resolved = executable.capabilities();
//! // resolved.get("device") == Some("cpu")
//! ```
//!
//! # Model reference resolution
//!
//! Phase 0: `ModelRef.tri` must be a `file:///…` URL or a bare
//! filesystem path. The proper `artifact-source` resource from the
//! WIT design lands later — until then the caller resolves TRIs
//! elsewhere and hands us the resulting path.
//!
//! # Capability handling
//!
//! ORT's execution-provider surface is engine-specific ephemera the
//! boring WIT deliberately does not enumerate (AD-1). This adapter
//! reports resolved capabilities using the well-known keys:
//!
//! * `device`    — always `"cpu"` in the default build. Requesting
//!                 anything else returns
//!                 [`EngineError::UnsatisfiableCapability`].
//! * `precision` — always `"fp32"` (mixed / fp16 requires feature
//!                 flags we don't opt in on here).
//! * `delegate`  — always `"none"` in the default build. Future
//!                 features (`ep-xnnpack`, `ep-coreml`, …) will
//!                 flip this to the actual delegate name AND fill
//!                 in `delegate-nodes` — the AD-2 silent-degradation
//!                 guard key.
//!
//! # Concurrency
//!
//! `ort::Session::run` takes `&mut Session` in 2.0-rc.10; the
//! executable wraps its session in a `Mutex` so `run(&self, …)`
//! matches the trait's shared-ref contract. Inference is serialized
//! per-executable — same shape as `cognition-ort-adapter`.

use std::path::PathBuf;
use std::sync::Mutex;

use ort::session::{Session, SessionInputValue};
use ort::tensor::TensorElementType;
use ort::value::{DynValue, DynValueTypeMarker, Tensor as OrtTensor, Value};
use thiserror::Error;

// ── Types (Rust mirrors of wit/spec/inference-engine.wit) ─────────

/// A logical model reference. Same TRI shape used elsewhere in
/// cognition. Phase 0 resolution accepts `file:///` URLs and bare
/// filesystem paths — the full artifact-source layer lands later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRef {
    pub tri: String,
}

impl ModelRef {
    pub fn new(tri: impl Into<String>) -> Self {
        Self { tri: tri.into() }
    }

    /// Resolve the TRI to a filesystem path. Errors if the TRI isn't
    /// a `file:///` URL or a bare path.
    pub fn resolve_path(&self) -> Result<PathBuf, EngineError> {
        if let Some(rest) = self.tri.strip_prefix("file://") {
            Ok(PathBuf::from(rest))
        } else if self.tri.starts_with('/') || self.tri.starts_with("./") {
            Ok(PathBuf::from(&self.tri))
        } else {
            Err(EngineError::invalid_model(format!(
                "cannot resolve TRI {:?} — Phase 0 accepts file:// URLs or bare paths only",
                self.tri
            )))
        }
    }
}

/// Element type + payload for one tensor. Byte-identical shape to
/// `host:onnx-runtime/runtime.tensor-data`.
#[derive(Debug, Clone, PartialEq)]
pub enum TensorData {
    Float32(Vec<f32>),
    Float16(Vec<u16>),
    Int32(Vec<i32>),
    Int64(Vec<i64>),
    Uint8(Vec<u8>),
    Int8(Vec<i8>),
}

/// A tensor: shape + typed payload. Shape is batch-major
/// little-endian, matching ONNX / NumPy convention.
#[derive(Debug, Clone, PartialEq)]
pub struct Tensor {
    pub shape: Vec<u32>,
    pub data: TensorData,
}

/// A named input or output. Named tensors are the wire form because
/// most engines address inputs by name (ONNX, TFLite, TVM Relax);
/// positional is a caller convenience layered over this.
#[derive(Debug, Clone, PartialEq)]
pub struct NamedTensor {
    pub name: String,
    pub value: Tensor,
}

/// Element type declared by an executable's signature. Distinct from
/// [`TensorData`] because the signature never carries a payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementType {
    Float32,
    Float16,
    Bfloat16,
    Int32,
    Int64,
    Uint8,
    Int8,
    Boolean,
}

/// A tensor slot the executable exposes at its inputs or outputs.
/// `dimensions` uses `-1` for a dynamic dimension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TensorSlot {
    pub name: String,
    pub element_type: ElementType,
    pub dimensions: Vec<i32>,
}

/// The executable's static shape. `dynamic` is a hint for
/// shape-polymorphic engines — a caller that must pin shapes
/// rejects anything with `-1` entries when `dynamic` is `true`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub inputs: Vec<TensorSlot>,
    pub outputs: Vec<TensorSlot>,
    pub dynamic: bool,
}

/// A capability set — bag of typed probes, symmetric between
/// REQUEST on `load()` and DELIVERED via
/// `Executable::capabilities()`. Well-known keys:
///
/// | key                       | domain                                        |
/// |---------------------------|-----------------------------------------------|
/// | `device`                  | `"cpu" \| "gpu" \| "npu" \| "webgpu" \| "auto"` |
/// | `precision`               | `"fp32" \| "fp16" \| "bf16" \| "int8" \| "mixed"` |
/// | `deterministic`           | `"true" \| "false"`                           |
/// | `delegate`                | engine-specific string                        |
/// | `delegate-nodes`          | integer — `0` == silent-CPU fallback          |
/// | `delegate-nodes-nonzero`  | request-only sentinel; enforces nonzero delivery |
/// | `thread-count`            | integer                                       |
/// | `batch-size`              | integer                                       |
///
/// Unknown keys are legal on request (adapter ignores) and legal on
/// resolved (adapter may report engine-specific facts). Adding a
/// new well-known key is additive-semver — see
/// `[[wit_extension_preference]]`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapabilitySet {
    pub values: Vec<(String, String)>,
}

impl CapabilitySet {
    pub fn new() -> Self {
        Self { values: Vec::new() }
    }

    pub fn from_pairs<I, K, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        Self {
            values: pairs
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values
            .iter()
            .find_map(|(k, v)| if k == key { Some(v.as_str()) } else { None })
    }

    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        if let Some(entry) = self.values.iter_mut().find(|(k, _)| k == &key) {
            entry.1 = value.into();
        } else {
            self.values.push((key, value.into()));
        }
    }

    /// Diff `self` (delivered) against `expected`. Returns `None`
    /// if every key in `expected` matches. The special key
    /// `delegate-nodes-nonzero` — when expected is `"true"` —
    /// requires the delivered side's `delegate-nodes` to parse as
    /// a nonzero integer. Mirror of `diffCapabilities()` in
    /// `web/test/lib/bench-legs-manifest.mjs`.
    pub fn diff_against(&self, expected: &CapabilitySet) -> Option<Vec<CapabilityMismatch>> {
        let mut mismatches = Vec::new();
        for (key, expected_value) in &expected.values {
            if key == "delegate-nodes-nonzero" && expected_value == "true" {
                let nodes = self.get("delegate-nodes");
                let ok = nodes.and_then(|n| n.parse::<i64>().ok()).unwrap_or(0) > 0;
                if !ok {
                    mismatches.push(CapabilityMismatch {
                        key: key.clone(),
                        expected: "nonzero".to_string(),
                        resolved: nodes.map(str::to_string),
                    });
                }
                continue;
            }
            let resolved = self.get(key);
            if resolved != Some(expected_value.as_str()) {
                mismatches.push(CapabilityMismatch {
                    key: key.clone(),
                    expected: expected_value.clone(),
                    resolved: resolved.map(str::to_string),
                });
            }
        }
        if mismatches.is_empty() {
            None
        } else {
            Some(mismatches)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityMismatch {
    pub key: String,
    pub expected: String,
    pub resolved: Option<String>,
}

/// Static engine metadata. Cheap; no side effects.
#[derive(Debug, Clone)]
pub struct EngineInfo {
    pub id: String,
    pub version: String,
    /// Artifact media types this engine consumes.
    pub formats: Vec<String>,
    /// Well-known capability keys this engine promises to honor as
    /// requests.
    pub supported_capabilities: Vec<String>,
}

/// Normalized error surface. Engine-specific diagnostic detail is
/// carried in the trailing string (AD-1) so callers don't parse
/// engine strings.
#[derive(Debug, Error)]
pub enum EngineError {
    #[error("invalid model: {0}")]
    InvalidModel(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("execution failed: {0}")]
    ExecutionFailed(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("unsatisfiable capability: {0}")]
    UnsatisfiableCapability(String),
    #[error("internal error: {0}")]
    InternalError(String),
}

impl EngineError {
    pub fn invalid_model(msg: impl Into<String>) -> Self {
        Self::InvalidModel(msg.into())
    }
    pub fn invalid_input(msg: impl Into<String>) -> Self {
        Self::InvalidInput(msg.into())
    }
    pub fn execution_failed(msg: impl Into<String>) -> Self {
        Self::ExecutionFailed(msg.into())
    }
    pub fn unsupported(msg: impl Into<String>) -> Self {
        Self::Unsupported(msg.into())
    }
    pub fn unsatisfiable_capability(msg: impl Into<String>) -> Self {
        Self::UnsatisfiableCapability(msg.into())
    }
    pub fn internal_error(msg: impl Into<String>) -> Self {
        Self::InternalError(msg.into())
    }
}

// ── Traits (Rust mirrors of the WIT resource + interface) ─────────

/// The boring engine SPI. Adapters export this; the pipeline
/// (or a bench harness) imports it.
pub trait InferenceEngine: Send + Sync {
    /// Static engine metadata.
    fn inspect(&self) -> EngineInfo;

    /// Load a model and return an executable pinned to the
    /// capabilities the engine could actually deliver. `request`
    /// is the caller's ASK — device / precision / delegate hints.
    /// The returned executable's `.capabilities()` is the DELIVERED
    /// reality (AD-2).
    fn load(
        &self,
        model: &ModelRef,
        request: &CapabilitySet,
    ) -> Result<Box<dyn Executable>, EngineError>;
}

/// A loaded, ready-to-run model. Dropping the executable releases
/// the adapter-side model, weights, delegate, thread pool, etc. —
/// `unload` is implicit (AD-3).
pub trait Executable: Send + Sync {
    /// The tensor slots this executable exposes.
    fn inspect(&self) -> Signature;

    /// The capabilities the adapter actually delivered. Compared
    /// against the caller's `request` on load to detect silent
    /// degradation (AD-2).
    fn capabilities(&self) -> CapabilitySet;

    /// Execute one forward pass. Batched-run / warm-loop / async-run
    /// are caller-side patterns lifted on top of this — the adapter
    /// never grows a `run_batch()` verb (AD-3).
    fn run(
        &self,
        inputs: &[NamedTensor],
    ) -> Result<Vec<NamedTensor>, EngineError>;
}

// ── OrtInferenceEngine — concrete adapter ─────────────────────────

/// ONNX Runtime `InferenceEngine` impl.
///
/// See the crate docs for capability-handling semantics.
pub struct OrtInferenceEngine;

impl OrtInferenceEngine {
    pub fn new() -> Self {
        Self
    }

    /// Capability keys this engine reads at `load()` time. Anything
    /// else on a request is silently ignored (matches the WIT's
    /// additive-semver policy — unknown keys are not an error).
    const SUPPORTED_CAPABILITIES: &'static [&'static str] =
        &["device", "precision", "deterministic", "thread-count"];

    /// Validate that a request's well-known keys match what this
    /// build can deliver. Errors on:
    /// * device ≠ "cpu" or "auto"
    /// * precision ≠ "fp32" (or "auto")
    /// A future feature-gated ep-xnnpack / ep-coreml build extends
    /// this without touching the trait boundary.
    fn resolve_request(request: &CapabilitySet) -> Result<CapabilitySet, EngineError> {
        if let Some(device) = request.get("device") {
            if !matches!(device, "cpu" | "auto") {
                return Err(EngineError::unsatisfiable_capability(format!(
                    "ort default build only satisfies device=cpu (got {device:?})"
                )));
            }
        }
        if let Some(precision) = request.get("precision") {
            if !matches!(precision, "fp32" | "auto") {
                return Err(EngineError::unsatisfiable_capability(format!(
                    "ort default build only satisfies precision=fp32 (got {precision:?})"
                )));
            }
        }
        // Delegate probing (delegate=xnnpack / coreml) is
        // feature-gated work that lands with an EP-linked ort build.
        // In the default build a "delegate" request is
        // unsatisfiable.
        if let Some(delegate) = request.get("delegate") {
            if !matches!(delegate, "none") {
                return Err(EngineError::unsatisfiable_capability(format!(
                    "ort default build has no execution-provider delegates \
                     (got delegate={delegate:?}); rebuild with an EP feature"
                )));
            }
        }

        // Build the delivered set — echo satisfied keys and stamp
        // the delegate story so callers can diff against
        // `delegate-nodes-nonzero`.
        let mut resolved = CapabilitySet::new();
        resolved.set("device", "cpu");
        resolved.set("precision", "fp32");
        resolved.set("delegate", "none");
        resolved.set("delegate-nodes", "0");
        // Deterministic is a request-honored hint — echo whatever
        // the caller asked for. ORT's default execution isn't
        // guaranteed bit-deterministic across builds, so a caller
        // that pins `deterministic=true` should combine this with
        // a seed elsewhere in the pipeline.
        if let Some(det) = request.get("deterministic") {
            resolved.set("deterministic", det);
        }
        if let Some(threads) = request.get("thread-count") {
            resolved.set("thread-count", threads);
        }
        Ok(resolved)
    }
}

impl Default for OrtInferenceEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl InferenceEngine for OrtInferenceEngine {
    fn inspect(&self) -> EngineInfo {
        EngineInfo {
            id: "cognition-ort-inference-engine".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            formats: vec!["application/onnx".to_string()],
            supported_capabilities: Self::SUPPORTED_CAPABILITIES
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }

    fn load(
        &self,
        model: &ModelRef,
        request: &CapabilitySet,
    ) -> Result<Box<dyn Executable>, EngineError> {
        let resolved = Self::resolve_request(request)?;
        let path = model.resolve_path()?;
        let session = Session::builder()
            .and_then(|b| b.commit_from_file(&path))
            .map_err(|e| {
                EngineError::invalid_model(format!(
                    "ort commit_from_file {}: {e}",
                    path.display()
                ))
            })?;
        let signature = build_signature(&session)?;
        Ok(Box::new(OrtExecutable {
            session: Mutex::new(session),
            signature,
            resolved,
        }))
    }
}

// ── OrtExecutable ─────────────────────────────────────────────────

struct OrtExecutable {
    session: Mutex<Session>,
    signature: Signature,
    resolved: CapabilitySet,
}

impl Executable for OrtExecutable {
    fn inspect(&self) -> Signature {
        self.signature.clone()
    }

    fn capabilities(&self) -> CapabilitySet {
        self.resolved.clone()
    }

    fn run(
        &self,
        inputs: &[NamedTensor],
    ) -> Result<Vec<NamedTensor>, EngineError> {
        // Build the (name, value) input list.
        let mut ort_inputs: Vec<(std::borrow::Cow<'static, str>, SessionInputValue<'static>)> =
            Vec::with_capacity(inputs.len());
        for nt in inputs {
            let value = named_tensor_to_ort_value(&nt.name, &nt.value)?;
            ort_inputs.push((std::borrow::Cow::Owned(nt.name.clone()), value));
        }

        let mut session = self
            .session
            .lock()
            .map_err(|e| EngineError::internal_error(format!("session mutex poisoned: {e}")))?;
        let outputs = session
            .run(ort_inputs)
            .map_err(|e| EngineError::execution_failed(e.to_string()))?;

        let mut result: Vec<NamedTensor> = Vec::with_capacity(outputs.len());
        for (name, value) in outputs.iter() {
            // ort::value::ValueRef derefs to &Value; ort_value_to_tensor
            // needs a &Value so it can call try_extract_tensor.
            let tensor = ort_value_to_tensor(&*value)?;
            result.push(NamedTensor {
                name: name.to_string(),
                value: tensor,
            });
        }
        Ok(result)
    }
}

// ── Signature extraction from ORT session ─────────────────────────

fn build_signature(session: &Session) -> Result<Signature, EngineError> {
    let mut inputs = Vec::with_capacity(session.inputs.len());
    let mut any_dynamic = false;
    for input in &session.inputs {
        let (element_type, dimensions, is_dynamic) = ort_type_shape(&input.input_type)?;
        any_dynamic |= is_dynamic;
        inputs.push(TensorSlot {
            name: input.name.clone(),
            element_type,
            dimensions,
        });
    }
    let mut outputs = Vec::with_capacity(session.outputs.len());
    for output in &session.outputs {
        let (element_type, dimensions, is_dynamic) = ort_type_shape(&output.output_type)?;
        any_dynamic |= is_dynamic;
        outputs.push(TensorSlot {
            name: output.name.clone(),
            element_type,
            dimensions,
        });
    }
    Ok(Signature {
        inputs,
        outputs,
        dynamic: any_dynamic,
    })
}

fn ort_type_shape(
    ort_type: &ort::value::ValueType,
) -> Result<(ElementType, Vec<i32>, bool), EngineError> {
    use ort::value::ValueType;
    match ort_type {
        // In ort 2.0-rc.10 the tensor dimensions live in `shape: Shape`
        // (Shape derefs to [i64]) — dynamic dimensions are -1.
        ValueType::Tensor { ty, shape, .. } => {
            let element_type = element_type_from_ort(*ty)?;
            let dims: Vec<i32> = shape.iter().map(|&d| d as i32).collect();
            let is_dynamic = dims.iter().any(|&d| d < 0);
            Ok((element_type, dims, is_dynamic))
        }
        other => Err(EngineError::unsupported(format!(
            "non-tensor slot in signature: {other:?}"
        ))),
    }
}

fn element_type_from_ort(ty: TensorElementType) -> Result<ElementType, EngineError> {
    Ok(match ty {
        TensorElementType::Float32 => ElementType::Float32,
        TensorElementType::Float16 => ElementType::Float16,
        TensorElementType::Bfloat16 => ElementType::Bfloat16,
        TensorElementType::Int32 => ElementType::Int32,
        TensorElementType::Int64 => ElementType::Int64,
        TensorElementType::Uint8 => ElementType::Uint8,
        TensorElementType::Int8 => ElementType::Int8,
        TensorElementType::Bool => ElementType::Boolean,
        other => {
            return Err(EngineError::unsupported(format!(
                "ORT element type {other:?} not modeled in inference-engine WIT"
            )))
        }
    })
}

// ── Tensor conversion ─────────────────────────────────────────────

fn named_tensor_to_ort_value(
    name: &str,
    t: &Tensor,
) -> Result<SessionInputValue<'static>, EngineError> {
    let shape_i64: Vec<i64> = t.shape.iter().map(|&d| d as i64).collect();
    // Byte-length sanity — an early check spares us an obscure
    // ndarray shape error deep in ort.
    let expected_elem_count: u64 = t.shape.iter().map(|&d| d as u64).product();

    macro_rules! build {
        ($variant:ident, $ty:ty) => {{
            match &t.data {
                TensorData::$variant(vec) => {
                    if vec.len() as u64 != expected_elem_count {
                        return Err(EngineError::invalid_input(format!(
                            "input {name:?}: shape says {expected_elem_count} elements, \
                             data has {}",
                            vec.len()
                        )));
                    }
                    let tensor =
                        OrtTensor::from_array((shape_i64, vec.clone())).map_err(|e| {
                            EngineError::invalid_input(format!(
                                "input {name:?}: tensor construction failed: {e}"
                            ))
                        })?;
                    Ok(SessionInputValue::from(DynValue::from(tensor)))
                }
                other => Err(EngineError::invalid_input(format!(
                    "input {name:?}: expected {} payload, got {}",
                    stringify!($variant),
                    variant_name(other)
                ))),
            }
        }};
    }

    match &t.data {
        TensorData::Float32(_) => build!(Float32, f32),
        TensorData::Int32(_) => build!(Int32, i32),
        TensorData::Int64(_) => build!(Int64, i64),
        TensorData::Uint8(_) => build!(Uint8, u8),
        TensorData::Int8(_) => build!(Int8, i8),
        TensorData::Float16(_) => Err(EngineError::unsupported(format!(
            "input {name:?}: float16 not wired in the ort adapter yet — pending half::f16 support"
        ))),
    }
}

fn ort_value_to_tensor(v: &Value<DynValueTypeMarker>) -> Result<Tensor, EngineError> {
    macro_rules! try_extract {
        ($ty:ty, $variant:ident) => {
            if let Ok((shape, data)) = v.try_extract_tensor::<$ty>() {
                let shape: Vec<u32> = shape.iter().map(|&d| d as u32).collect();
                let data = TensorData::$variant(data.to_vec());
                return Ok(Tensor { shape, data });
            }
        };
    }

    try_extract!(f32, Float32);
    try_extract!(i32, Int32);
    try_extract!(i64, Int64);
    try_extract!(u8, Uint8);
    try_extract!(i8, Int8);

    let dtype_name = v
        .dtype()
        .tensor_type()
        .map(|t: TensorElementType| format!("{t:?}"))
        .unwrap_or_else(|| "non-tensor".to_string());
    Err(EngineError::execution_failed(format!(
        "output has element type {dtype_name} which the ort adapter does not yet expose \
         (add a TensorData variant + try_extract! branch)"
    )))
}

fn variant_name(data: &TensorData) -> &'static str {
    match data {
        TensorData::Float32(_) => "Float32",
        TensorData::Float16(_) => "Float16",
        TensorData::Int32(_) => "Int32",
        TensorData::Int64(_) => "Int64",
        TensorData::Uint8(_) => "Uint8",
        TensorData::Int8(_) => "Int8",
    }
}

// ── Tests ─────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_ref_resolves_file_url() {
        let mr = ModelRef::new("file:///tmp/some.onnx");
        assert_eq!(mr.resolve_path().unwrap(), PathBuf::from("/tmp/some.onnx"));
    }

    #[test]
    fn model_ref_resolves_bare_path() {
        let mr = ModelRef::new("/tmp/some.onnx");
        assert_eq!(mr.resolve_path().unwrap(), PathBuf::from("/tmp/some.onnx"));
    }

    #[test]
    fn model_ref_rejects_unresolvable_tri() {
        let mr = ModelRef::new("tg:model/foo/bar@sha256:abc");
        assert!(matches!(
            mr.resolve_path(),
            Err(EngineError::InvalidModel(_))
        ));
    }

    #[test]
    fn capability_set_get_set() {
        let mut c = CapabilitySet::new();
        c.set("device", "cpu");
        assert_eq!(c.get("device"), Some("cpu"));
        c.set("device", "gpu");
        assert_eq!(c.get("device"), Some("gpu"));
        assert_eq!(c.get("delegate"), None);
    }

    #[test]
    fn capability_diff_agree() {
        let expected = CapabilitySet::from_pairs([("device", "cpu")]);
        let resolved = CapabilitySet::from_pairs([("device", "cpu"), ("precision", "fp32")]);
        assert!(resolved.diff_against(&expected).is_none());
    }

    #[test]
    fn capability_diff_delegate_nodes_nonzero_ok() {
        // Delivered delegate-nodes = 128 satisfies the sentinel.
        let expected = CapabilitySet::from_pairs([
            ("delegate", "webgpu"),
            ("delegate-nodes-nonzero", "true"),
        ]);
        let resolved = CapabilitySet::from_pairs([
            ("delegate", "webgpu"),
            ("delegate-nodes", "128"),
        ]);
        assert!(resolved.diff_against(&expected).is_none());
    }

    #[test]
    fn capability_diff_delegate_nodes_nonzero_catches_fallback() {
        // Classic silent-degradation: WebGPU delegate accepted zero
        // nodes, full CPU fallback. Sentinel catches it.
        let expected = CapabilitySet::from_pairs([
            ("delegate", "webgpu"),
            ("delegate-nodes-nonzero", "true"),
        ]);
        let resolved = CapabilitySet::from_pairs([
            ("delegate", "webgpu"),
            ("delegate-nodes", "0"),
        ]);
        let diff = resolved.diff_against(&expected).unwrap();
        assert_eq!(diff.len(), 1);
        assert_eq!(diff[0].key, "delegate-nodes-nonzero");
    }

    #[test]
    fn capability_diff_missing_key_reported() {
        let expected = CapabilitySet::from_pairs([("delegate", "xnnpack")]);
        let resolved = CapabilitySet::from_pairs([("delegate", "none")]);
        let diff = resolved.diff_against(&expected).unwrap();
        assert_eq!(diff.len(), 1);
        assert_eq!(diff[0].expected, "xnnpack");
        assert_eq!(diff[0].resolved.as_deref(), Some("none"));
    }

    #[test]
    fn engine_inspect_reports_ort_id() {
        let e = OrtInferenceEngine::new();
        let info = e.inspect();
        assert_eq!(info.id, "cognition-ort-inference-engine");
        assert!(info.formats.iter().any(|f| f == "application/onnx"));
    }

    #[test]
    fn engine_rejects_unsatisfiable_device() {
        let e = OrtInferenceEngine::new();
        let mr = ModelRef::new("/tmp/does-not-matter.onnx");
        let req = CapabilitySet::from_pairs([("device", "npu")]);
        match e.load(&mr, &req) {
            Ok(_) => panic!("expected UnsatisfiableCapability"),
            Err(EngineError::UnsatisfiableCapability(msg)) => {
                assert!(msg.contains("device=cpu"), "unexpected msg: {msg}");
            }
            Err(other) => panic!("expected UnsatisfiableCapability, got {other:?}"),
        }
    }

    #[test]
    fn engine_rejects_unsatisfiable_delegate() {
        let e = OrtInferenceEngine::new();
        let mr = ModelRef::new("/tmp/does-not-matter.onnx");
        let req = CapabilitySet::from_pairs([("delegate", "xnnpack")]);
        assert!(matches!(
            e.load(&mr, &req),
            Err(EngineError::UnsatisfiableCapability(_))
        ));
    }

    #[test]
    fn engine_load_bogus_path_reports_invalid_model() {
        let e = OrtInferenceEngine::new();
        let mr = ModelRef::new("/definitely/not/a/real/model.onnx");
        let req = CapabilitySet::new();
        assert!(matches!(e.load(&mr, &req), Err(EngineError::InvalidModel(_))));
    }

    #[test]
    fn engine_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<OrtInferenceEngine>();
        assert_send_sync::<Box<dyn InferenceEngine>>();
        assert_send_sync::<Box<dyn Executable>>();
    }

    #[test]
    fn resolve_request_stamps_delegate_none_and_zero_nodes() {
        // Even an empty request should get the resolved side
        // stamped so callers can diff against
        // `delegate-nodes-nonzero`.
        let resolved = OrtInferenceEngine::resolve_request(&CapabilitySet::new()).unwrap();
        assert_eq!(resolved.get("device"), Some("cpu"));
        assert_eq!(resolved.get("delegate"), Some("none"));
        assert_eq!(resolved.get("delegate-nodes"), Some("0"));
    }
}
