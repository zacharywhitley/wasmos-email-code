//! LiteRT (TFLite) adapter for the boring inference-engine SPI
//! (`wit/spec/inference-engine.wit`, task #1165). Sibling of
//! `cognition-ort-inference-engine`.
//!
//! # Shape
//!
//! Mirrors the ORT adapter's `InferenceEngine` + `Executable`
//! traits with LiteRT semantics:
//!
//! * `load(model_ref, request)` opens a `.tflite` file via
//!   `litert-runtime-native::BenchSession::open_from_path`.
//! * `Executable::inspect()` reports the input tensor slot from
//!   `BenchSession::input_shape()`. LiteRT's BenchSession API
//!   surfaces only ONE input + ONE output (float32); the
//!   signature reflects that.
//! * `Executable::capabilities()` reports the resolved delegate
//!   (`cpu` or `xnnpack`) — the AD-2 silent-degradation-guard
//!   contract from the WIT.
//! * `Executable::run()` copies the caller's float32 tensor into
//!   the interpreter's input, invokes, returns the float32 output.
//!
//! # Capability contract
//!
//! Recognized request keys:
//!   * `device`     — `"cpu"` (default) or `"auto"`.
//!   * `precision`  — `"fp32"` only (LiteRT quant support is a
//!     follow-on).
//!   * `delegate`   — `"none"` | `"cpu"` (both → CPU path);
//!                    `"xnnpack"` → XNNPACK delegate.
//!
//! Any other value or unknown well-known key returns
//! `EngineError::UnsatisfiableCapability`.
//!
//! # BenchSession vs the full LiteRT surface
//!
//! `litert-runtime-native` exposes `BenchSession` as its stable
//! public API — single input, single output, both float32.
//! Multi-tensor + non-f32 models (quantized uint8, multi-output
//! detection graphs) will need the adapter to grow past
//! `BenchSession` into the raw `TfLiteInterpreter*` layer. This
//! v0.1 adapter documents the limit rather than pretending to
//! support the full ONNX-style surface.

use std::path::PathBuf;
use std::sync::Mutex;

use litert_runtime_native_w48::{BenchDelegate, BenchSession};
use thiserror::Error;

// ── Types (Rust mirrors of wit/spec/inference-engine.wit) ─────────
//
// Kept identical to `cognition-ort-inference-engine::{Types}` so a
// caller that abstracts over `InferenceEngine` sees the same shape.
// Duplication is deliberate — the WIT bindings aren't wired yet, so
// each adapter carries its own Rust mirrors. When bindgen wiring
// lands the types get lifted into a shared crate.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRef {
    pub tri: String,
}

impl ModelRef {
    pub fn new(tri: impl Into<String>) -> Self {
        Self { tri: tri.into() }
    }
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

#[derive(Debug, Clone, PartialEq)]
pub enum TensorData {
    Float32(Vec<f32>),
    Float16(Vec<u16>),
    Int32(Vec<i32>),
    Int64(Vec<i64>),
    Uint8(Vec<u8>),
    Int8(Vec<i8>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tensor {
    pub shape: Vec<u32>,
    pub data: TensorData,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NamedTensor {
    pub name: String,
    pub value: Tensor,
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TensorSlot {
    pub name: String,
    pub element_type: ElementType,
    pub dimensions: Vec<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub inputs: Vec<TensorSlot>,
    pub outputs: Vec<TensorSlot>,
    pub dynamic: bool,
}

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

#[derive(Debug, Clone)]
pub struct EngineInfo {
    pub id: String,
    pub version: String,
    pub formats: Vec<String>,
    pub supported_capabilities: Vec<String>,
}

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

// ── Traits ─────────────────────────────────────────────────────────

pub trait InferenceEngine: Send + Sync {
    fn inspect(&self) -> EngineInfo;
    fn load(
        &self,
        model: &ModelRef,
        request: &CapabilitySet,
    ) -> Result<Box<dyn Executable>, EngineError>;
}

pub trait Executable: Send + Sync {
    fn inspect(&self) -> Signature;
    fn capabilities(&self) -> CapabilitySet;
    fn run(
        &self,
        inputs: &[NamedTensor],
    ) -> Result<Vec<NamedTensor>, EngineError>;
}

// ── LitertInferenceEngine — concrete adapter ──────────────────────

pub struct LitertInferenceEngine;

impl LitertInferenceEngine {
    pub fn new() -> Self {
        Self
    }

    const SUPPORTED_CAPABILITIES: &'static [&'static str] =
        &["device", "precision", "delegate"];

    /// Map a request's `delegate` value to `BenchDelegate`.
    /// Returns `None` for unrecognized values.
    fn parse_delegate(value: &str) -> Option<BenchDelegate> {
        match value {
            "none" | "cpu" => Some(BenchDelegate::Cpu),
            "xnnpack" => Some(BenchDelegate::Xnnpack),
            _ => None,
        }
    }

    /// Validate the request + return (delegate, delivered capabilities).
    fn resolve_request(
        request: &CapabilitySet,
    ) -> Result<(BenchDelegate, CapabilitySet), EngineError> {
        if let Some(device) = request.get("device") {
            if !matches!(device, "cpu" | "auto") {
                return Err(EngineError::unsatisfiable_capability(format!(
                    "litert BenchSession supports device=cpu only (got {device:?})"
                )));
            }
        }
        if let Some(precision) = request.get("precision") {
            if !matches!(precision, "fp32" | "auto") {
                return Err(EngineError::unsatisfiable_capability(format!(
                    "litert BenchSession supports precision=fp32 only (got {precision:?})"
                )));
            }
        }
        let requested_delegate = request.get("delegate").unwrap_or("none");
        let delegate = Self::parse_delegate(requested_delegate).ok_or_else(|| {
            EngineError::unsatisfiable_capability(format!(
                "litert BenchSession delegate must be one of \
                 none | cpu | xnnpack (got {requested_delegate:?})"
            ))
        })?;
        let delegate_str = match delegate {
            BenchDelegate::Cpu => "none",
            BenchDelegate::Xnnpack => "xnnpack",
        };
        let mut resolved = CapabilitySet::new();
        resolved.set("device", "cpu");
        resolved.set("precision", "fp32");
        resolved.set("delegate", delegate_str);
        // XNNPACK's delegate-nodes count isn't exposed by
        // BenchSession's public surface (would need the raw
        // TfLiteInterpreter to enumerate delegated subgraphs).
        // Report -1 as "unknown" so a caller diffing against
        // `delegate-nodes-nonzero` gets a clean fail signal
        // instead of a silent match.
        resolved.set(
            "delegate-nodes",
            if matches!(delegate, BenchDelegate::Xnnpack) {
                "-1"
            } else {
                "0"
            },
        );
        Ok((delegate, resolved))
    }
}

impl Default for LitertInferenceEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl InferenceEngine for LitertInferenceEngine {
    fn inspect(&self) -> EngineInfo {
        EngineInfo {
            id: "cognition-litert-inference-engine".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            formats: vec!["application/vnd.tegmentum.tflite".to_string()],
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
        let (delegate, resolved) = Self::resolve_request(request)?;
        let path = model.resolve_path()?;
        let session = BenchSession::open_from_path(&path, delegate).map_err(|e| {
            EngineError::invalid_model(format!("litert open_from_path {}: {e}", path.display()))
        })?;
        let signature = build_signature(&session);
        Ok(Box::new(LitertExecutable {
            session: Mutex::new(session),
            signature,
            resolved,
        }))
    }
}

// ── LitertExecutable ──────────────────────────────────────────────

struct LitertExecutable {
    session: Mutex<BenchSession>,
    signature: Signature,
    resolved: CapabilitySet,
}

impl Executable for LitertExecutable {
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
        if inputs.len() != 1 {
            return Err(EngineError::invalid_input(format!(
                "litert BenchSession expects exactly one input tensor, got {}",
                inputs.len()
            )));
        }
        let nt = &inputs[0];
        let data = match &nt.value.data {
            TensorData::Float32(v) => v.clone(),
            other => {
                return Err(EngineError::invalid_input(format!(
                    "litert BenchSession accepts only float32 inputs, got {}",
                    variant_name(other)
                )))
            }
        };
        let mut session = self
            .session
            .lock()
            .map_err(|e| EngineError::internal_error(format!("session mutex poisoned: {e}")))?;
        let expected = session.input_numel();
        if data.len() != expected {
            return Err(EngineError::invalid_input(format!(
                "litert input tensor length {} != interpreter's expected {expected}",
                data.len()
            )));
        }
        let output = session.run(&data).map_err(EngineError::execution_failed)?;
        let shape: Vec<u32> = output.shape.iter().map(|&d| d as u32).collect();
        let out_tensor = Tensor {
            shape,
            data: TensorData::Float32(output.data),
        };
        Ok(vec![NamedTensor {
            name: "output".to_string(),
            value: out_tensor,
        }])
    }
}

fn build_signature(session: &BenchSession) -> Signature {
    let dims: Vec<i32> = session.input_shape().iter().map(|&d| d as i32).collect();
    let inputs = vec![TensorSlot {
        name: "input".to_string(),
        element_type: ElementType::Float32,
        dimensions: dims,
    }];
    // BenchSession returns a single-output snapshot with a
    // known-at-run-time shape; the signature reports an
    // unknown-shape f32 output. dynamic=true for this reason.
    let outputs = vec![TensorSlot {
        name: "output".to_string(),
        element_type: ElementType::Float32,
        dimensions: vec![-1],
    }];
    Signature {
        inputs,
        outputs,
        dynamic: true,
    }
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
    fn engine_inspect_reports_litert_id() {
        let e = LitertInferenceEngine::new();
        let info = e.inspect();
        assert_eq!(info.id, "cognition-litert-inference-engine");
        assert!(info
            .formats
            .iter()
            .any(|f| f.contains("tflite")));
    }

    #[test]
    fn engine_rejects_unsatisfiable_device() {
        let e = LitertInferenceEngine::new();
        let mr = ModelRef::new("/tmp/does-not-matter.tflite");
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
    fn engine_rejects_unknown_delegate() {
        let e = LitertInferenceEngine::new();
        let mr = ModelRef::new("/tmp/does-not-matter.tflite");
        let req = CapabilitySet::from_pairs([("delegate", "coreml")]);
        assert!(matches!(
            e.load(&mr, &req),
            Err(EngineError::UnsatisfiableCapability(_))
        ));
    }

    #[test]
    fn engine_load_bogus_path_reports_invalid_model() {
        let e = LitertInferenceEngine::new();
        let mr = ModelRef::new("/definitely/not/a/real/model.tflite");
        let req = CapabilitySet::new();
        assert!(matches!(e.load(&mr, &req), Err(EngineError::InvalidModel(_))));
    }

    #[test]
    fn resolve_request_stamps_cpu_delegate_none() {
        let (delegate, resolved) =
            LitertInferenceEngine::resolve_request(&CapabilitySet::new()).unwrap();
        assert!(matches!(delegate, BenchDelegate::Cpu));
        assert_eq!(resolved.get("device"), Some("cpu"));
        assert_eq!(resolved.get("precision"), Some("fp32"));
        assert_eq!(resolved.get("delegate"), Some("none"));
    }

    #[test]
    fn resolve_request_honors_xnnpack_delegate() {
        let req = CapabilitySet::from_pairs([("delegate", "xnnpack")]);
        let (delegate, resolved) = LitertInferenceEngine::resolve_request(&req).unwrap();
        assert!(matches!(delegate, BenchDelegate::Xnnpack));
        assert_eq!(resolved.get("delegate"), Some("xnnpack"));
    }

    #[test]
    fn capability_diff_agree() {
        let expected = CapabilitySet::from_pairs([("device", "cpu")]);
        let resolved = CapabilitySet::from_pairs([("device", "cpu"), ("precision", "fp32")]);
        assert!(resolved.diff_against(&expected).is_none());
    }

    #[test]
    fn engine_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<LitertInferenceEngine>();
        assert_send_sync::<Box<dyn InferenceEngine>>();
        assert_send_sync::<Box<dyn Executable>>();
    }
}
