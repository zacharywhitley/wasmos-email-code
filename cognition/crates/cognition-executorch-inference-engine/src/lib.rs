//! ExecuTorch adapter for the boring inference-engine SPI
//! (`wit/spec/inference-engine.wit`, task #1165). Sibling of
//! `cognition-litert-inference-engine` and
//! `cognition-ort-inference-engine`.
//!
//! # Two build modes
//!
//! Default: trait-only binding. `InferenceEngine::load` returns
//! `EngineError::Unsupported` with a clear "requires `linked`
//! feature + EXECUTORCH_RS_EXECUTORCH_LIB_DIR" message. This
//! matches the discipline `cognition-executorch-adapter` uses —
//! ExecuTorch's `executorch-sys` transitive dep won't link
//! without the native library directory at build time, so making
//! the wiring optional keeps the workspace unblocked.
//!
//! `--features linked`: pulls `executorch-runtime-native` and
//! wires the real `ExecutorchSession` into
//! `Executable::run`. Requires
//! `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` to point at a directory
//! containing the ExecuTorch static libs at build time:
//!
//! ```text
//! EXECUTORCH_RS_EXECUTORCH_LIB_DIR=/path/to/executorch/lib \
//!   cargo build -p cognition-executorch-inference-engine --features linked
//! ```
//!
//! # Shape
//!
//! Mirrors the LiteRT / ORT adapters' `InferenceEngine` +
//! `Executable` traits with ExecuTorch semantics:
//!
//! * `load(model_ref, request)` opens a `.pte` file via
//!   `executorch_runtime_native_w48::ExecutorchSession::open_from_path`
//!   (delegated to the underlying runtime's mmap loader). Only
//!   built under `--features linked`.
//! * `Executable::inspect()` reports a dynamic-shape signature —
//!   ExecuTorch's `MethodMeta` carries positional types + shapes
//!   but not the exported PyTorch parameter names, and the `.pte`
//!   serializer discards them. Callers wanting per-tensor shapes
//!   read them from the model's TRI-side manifest.
//! * `Executable::capabilities()` reports the resolved delegate.
//!   XNNPACK is available on every host; CoreML / Metal / MPS on
//!   macOS-arm64 when the ExecuTorch build enabled them; Vulkan
//!   where the ExecuTorch build enabled it. Unknown values return
//!   `EngineError::UnsatisfiableCapability`.
//! * `Executable::run()` copies each caller-supplied tensor into
//!   a `RunTensor`, invokes `"forward"`, and returns each output
//!   as `output_N` (matching the sibling `.pte` conventions).
//!
//! # Capability contract
//!
//! Recognized request keys:
//!   * `device`     — `"cpu"` (default) or `"auto"`. Non-CPU
//!                    values (`"gpu"`, `"npu"`, `"webgpu"`) are
//!                    delegate-dependent; use the `delegate` key
//!                    instead to select a partition target.
//!   * `precision`  — `"fp32"` (default). Accepted for parity
//!                    with the sibling engines; the compiled `.pte`
//!                    decides the actual precision. Reported as
//!                    `"unknown"` on the resolved side.
//!   * `delegate`   — `"none"` | `"cpu"` (both → no delegate);
//!                    `"xnnpack"` | `"coreml"` | `"metal"` |
//!                    `"mps"` | `"vulkan"` | `"gpu-auto"` → the
//!                    matching `runtime::Delegate` arm.
//!
//! Any other value returns
//! `EngineError::UnsatisfiableCapability`.

use std::path::PathBuf;
#[cfg(feature = "linked")]
use std::sync::Mutex;

#[cfg(feature = "linked")]
use executorch_runtime_native_w48::{
    runtime::Delegate, ExecutorchSession, RunElementType, RunTensor,
};
use thiserror::Error;

// ── Types (Rust mirrors of wit/spec/inference-engine.wit) ─────────
//
// Kept identical to `cognition-litert-inference-engine::{Types}` so
// a caller that abstracts over `InferenceEngine` sees the same
// shape. Duplication is deliberate — the WIT bindings aren't wired
// yet, so each adapter carries its own Rust mirrors. When bindgen
// wiring lands the types get lifted into a shared crate.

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

// ── ExecutorchInferenceEngine — concrete adapter ──────────────────

pub struct ExecutorchInferenceEngine;

impl ExecutorchInferenceEngine {
    pub fn new() -> Self {
        Self
    }

    const SUPPORTED_CAPABILITIES: &'static [&'static str] =
        &["device", "precision", "delegate"];

    /// Parse the request's `delegate` value into an internal
    /// discriminant. Returns `None` for unrecognized strings.
    /// `"none"` / `"cpu"` map to the same "no-delegate" arm.
    fn parse_delegate(value: &str) -> Option<DelegateChoice> {
        match value {
            "none" | "cpu" => Some(DelegateChoice::None),
            "xnnpack" => Some(DelegateChoice::Xnnpack),
            "coreml" => Some(DelegateChoice::Coreml),
            "metal" => Some(DelegateChoice::Metal),
            "mps" => Some(DelegateChoice::Mps),
            "vulkan" => Some(DelegateChoice::Vulkan),
            "gpu-auto" => Some(DelegateChoice::GpuAuto),
            _ => None,
        }
    }

    /// Validate the request and return `(delegate choice, delivered
    /// capabilities)`.
    fn resolve_request(
        request: &CapabilitySet,
    ) -> Result<(DelegateChoice, CapabilitySet), EngineError> {
        if let Some(device) = request.get("device") {
            if !matches!(device, "cpu" | "auto") {
                return Err(EngineError::unsatisfiable_capability(format!(
                    "executorch: use the `delegate` capability key to \
                     select a non-CPU target (got device={device:?}); \
                     `device` accepts only cpu | auto"
                )));
            }
        }
        if let Some(precision) = request.get("precision") {
            if !matches!(
                precision,
                "fp32" | "fp16" | "bf16" | "int8" | "mixed" | "auto"
            ) {
                return Err(EngineError::unsatisfiable_capability(format!(
                    "executorch: precision must be one of \
                     fp32 | fp16 | bf16 | int8 | mixed | auto \
                     (got {precision:?})"
                )));
            }
        }
        let requested_delegate = request.get("delegate").unwrap_or("none");
        let delegate = Self::parse_delegate(requested_delegate).ok_or_else(|| {
            EngineError::unsatisfiable_capability(format!(
                "executorch delegate must be one of \
                 none | cpu | xnnpack | coreml | metal | mps | vulkan | gpu-auto \
                 (got {requested_delegate:?})"
            ))
        })?;
        let delegate_str = delegate.as_str();
        let mut resolved = CapabilitySet::new();
        resolved.set("device", "cpu");
        resolved.set("precision", "unknown");
        resolved.set("delegate", delegate_str);
        // ExecuTorch does not expose a delegated-node count on
        // its Module API — the `.pte`'s AOT partitioner decided
        // node placement at export time. Report -1 as "unknown"
        // for a non-None delegate so a caller diffing against
        // `delegate-nodes-nonzero` gets a clean fail signal
        // instead of a silent match, "0" for the None arm to
        // match the LiteRT CPU-path convention.
        resolved.set(
            "delegate-nodes",
            if matches!(delegate, DelegateChoice::None) {
                "0"
            } else {
                "-1"
            },
        );
        Ok((delegate, resolved))
    }
}

impl Default for ExecutorchInferenceEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl InferenceEngine for ExecutorchInferenceEngine {
    fn inspect(&self) -> EngineInfo {
        EngineInfo {
            id: "cognition-executorch-inference-engine".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            formats: vec!["application/vnd.tegmentum.executorch-pte".to_string()],
            supported_capabilities: Self::SUPPORTED_CAPABILITIES
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }

    #[cfg(not(feature = "linked"))]
    fn load(
        &self,
        _model: &ModelRef,
        request: &CapabilitySet,
    ) -> Result<Box<dyn Executable>, EngineError> {
        // Validate the request even in the unlinked build so a
        // caller sees the capability error before the "not
        // available" error — matches the LiteRT stub-path shape
        // and keeps request validation reachable in tests.
        let _ = Self::resolve_request(request)?;
        Err(EngineError::unsupported(
            "cognition-executorch-inference-engine built without \
             `linked` feature — enable with `--features linked` and \
             set EXECUTORCH_RS_EXECUTORCH_LIB_DIR at build time",
        ))
    }

    #[cfg(feature = "linked")]
    fn load(
        &self,
        model: &ModelRef,
        request: &CapabilitySet,
    ) -> Result<Box<dyn Executable>, EngineError> {
        let (delegate, resolved) = Self::resolve_request(request)?;
        let path = model.resolve_path()?;
        let native_delegate = delegate.to_native();
        let session = ExecutorchSession::open_from_path(&path, native_delegate).map_err(|e| {
            EngineError::invalid_model(format!(
                "executorch ExecutorchSession::open_from_path {}: {e}",
                path.display()
            ))
        })?;
        Ok(Box::new(ExecutorchExecutable {
            session: Mutex::new(session),
            resolved,
        }))
    }
}

// ── DelegateChoice — internal discriminant ────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DelegateChoice {
    None,
    Xnnpack,
    Coreml,
    Metal,
    Mps,
    Vulkan,
    GpuAuto,
}

impl DelegateChoice {
    fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Xnnpack => "xnnpack",
            Self::Coreml => "coreml",
            Self::Metal => "metal",
            Self::Mps => "mps",
            Self::Vulkan => "vulkan",
            Self::GpuAuto => "gpu-auto",
        }
    }

    /// Map to the native `runtime::Delegate` variant that
    /// `ExecutorchSession::open_from_path` consumes. Only compiled
    /// under `--features linked`.
    #[cfg(feature = "linked")]
    fn to_native(self) -> Option<Delegate> {
        match self {
            Self::None => None,
            Self::Xnnpack => Some(Delegate::Xnnpack),
            Self::Coreml => Some(Delegate::Coreml),
            Self::Metal => Some(Delegate::Metal),
            Self::Mps => Some(Delegate::Mps),
            Self::Vulkan => Some(Delegate::Vulkan),
            Self::GpuAuto => Some(Delegate::GpuAuto),
        }
    }
}

// ── ExecutorchExecutable — linked build only ──────────────────────

#[cfg(feature = "linked")]
struct ExecutorchExecutable {
    session: Mutex<ExecutorchSession>,
    resolved: CapabilitySet,
}

#[cfg(feature = "linked")]
impl Executable for ExecutorchExecutable {
    fn inspect(&self) -> Signature {
        // ExecuTorch's `MethodMeta` exposes positional types + shapes
        // but not the exported PyTorch parameter names (the `.pte`
        // serializer drops them). Signature reports a single dynamic
        // input / output slot to signal "shape not statically known
        // here"; callers wanting per-tensor shapes read them from
        // the model's TRI-side manifest.
        let inputs = vec![TensorSlot {
            name: "input".to_string(),
            element_type: ElementType::Float32,
            dimensions: vec![-1],
        }];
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

    fn capabilities(&self) -> CapabilitySet {
        self.resolved.clone()
    }

    fn run(
        &self,
        inputs: &[NamedTensor],
    ) -> Result<Vec<NamedTensor>, EngineError> {
        // ExecuTorch's `Module::execute` takes POSITIONAL inputs;
        // input names are used by the caller for its own book-
        // keeping but discarded here. The wrapper synthesizes
        // `output_N` names on the way out, matching the sibling
        // `.pte` conventions.
        let mut run_inputs: Vec<RunTensor> = Vec::with_capacity(inputs.len());
        for nt in inputs {
            run_inputs.push(named_tensor_to_run(nt)?);
        }
        let mut session = self
            .session
            .lock()
            .map_err(|e| EngineError::internal_error(format!("session mutex poisoned: {e}")))?;
        let outputs = session
            .run("forward", &run_inputs)
            .map_err(|e| EngineError::execution_failed(format!("{e}")))?;
        Ok(outputs
            .into_iter()
            .enumerate()
            .map(|(i, rt)| NamedTensor {
                name: format!("output_{i}"),
                value: run_to_tensor(rt),
            })
            .collect())
    }
}

// ── Tensor conversion helpers (linked build only) ─────────────────

#[cfg(feature = "linked")]
fn named_tensor_to_run(nt: &NamedTensor) -> Result<RunTensor, EngineError> {
    let shape: Vec<u64> = nt.value.shape.iter().map(|&d| d as u64).collect();
    let (element_type, data): (RunElementType, Vec<u8>) = match &nt.value.data {
        TensorData::Float32(v) => (
            RunElementType::F32,
            bytemuck_cast_f32_to_bytes(v),
        ),
        TensorData::Float16(v) => (
            RunElementType::F16,
            bytemuck_cast_u16_to_bytes(v),
        ),
        TensorData::Int32(v) => (
            RunElementType::I32,
            bytemuck_cast_i32_to_bytes(v),
        ),
        TensorData::Int64(v) => (
            RunElementType::I64,
            bytemuck_cast_i64_to_bytes(v),
        ),
        TensorData::Uint8(v) => (RunElementType::U8, v.clone()),
        TensorData::Int8(v) => (
            RunElementType::I8,
            bytemuck_cast_i8_to_bytes(v),
        ),
    };
    Ok(RunTensor { element_type, shape, data })
}

#[cfg(feature = "linked")]
fn run_to_tensor(rt: RunTensor) -> Tensor {
    let shape: Vec<u32> = rt.shape.iter().map(|&d| d as u32).collect();
    let data = match rt.element_type {
        RunElementType::F32 => TensorData::Float32(bytes_to_f32(&rt.data)),
        RunElementType::F16 => TensorData::Float16(bytes_to_u16(&rt.data)),
        RunElementType::I32 => TensorData::Int32(bytes_to_i32(&rt.data)),
        RunElementType::I64 => TensorData::Int64(bytes_to_i64(&rt.data)),
        RunElementType::U8 => TensorData::Uint8(rt.data),
        RunElementType::I8 => TensorData::Int8(bytes_to_i8(&rt.data)),
    };
    Tensor { shape, data }
}

// The four cast helpers are inlined by hand to avoid pulling in a
// full `bytemuck` dep on the linked path — same discipline as the
// sibling `cognition-executorch-adapter` (which uses `.clone()`
// through its already-byte-shaped `cognition_runtime::Tensor`).

#[cfg(feature = "linked")]
fn bytemuck_cast_f32_to_bytes(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for &x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

#[cfg(feature = "linked")]
fn bytemuck_cast_u16_to_bytes(v: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 2);
    for &x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

#[cfg(feature = "linked")]
fn bytemuck_cast_i32_to_bytes(v: &[i32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for &x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

#[cfg(feature = "linked")]
fn bytemuck_cast_i64_to_bytes(v: &[i64]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 8);
    for &x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

#[cfg(feature = "linked")]
fn bytemuck_cast_i8_to_bytes(v: &[i8]) -> Vec<u8> {
    v.iter().map(|&x| x as u8).collect()
}

#[cfg(feature = "linked")]
fn bytes_to_f32(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

#[cfg(feature = "linked")]
fn bytes_to_u16(b: &[u8]) -> Vec<u16> {
    b.chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect()
}

#[cfg(feature = "linked")]
fn bytes_to_i32(b: &[u8]) -> Vec<i32> {
    b.chunks_exact(4)
        .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

#[cfg(feature = "linked")]
fn bytes_to_i64(b: &[u8]) -> Vec<i64> {
    b.chunks_exact(8)
        .map(|c| {
            i64::from_le_bytes([
                c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7],
            ])
        })
        .collect()
}

#[cfg(feature = "linked")]
fn bytes_to_i8(b: &[u8]) -> Vec<i8> {
    b.iter().map(|&x| x as i8).collect()
}

// ── Tests ─────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_inspect_reports_executorch_id() {
        let e = ExecutorchInferenceEngine::new();
        let info = e.inspect();
        assert_eq!(info.id, "cognition-executorch-inference-engine");
        assert!(info
            .formats
            .iter()
            .any(|f| f.contains("executorch-pte")));
    }

    #[test]
    fn engine_inspect_lists_supported_capability_keys() {
        let e = ExecutorchInferenceEngine::new();
        let info = e.inspect();
        for key in ["device", "precision", "delegate"] {
            assert!(
                info.supported_capabilities.iter().any(|k| k == key),
                "engine info should list {key} in supported_capabilities"
            );
        }
    }

    #[test]
    fn engine_rejects_unsatisfiable_device() {
        let e = ExecutorchInferenceEngine::new();
        let mr = ModelRef::new("/tmp/does-not-matter.pte");
        let req = CapabilitySet::from_pairs([("device", "npu")]);
        match e.load(&mr, &req) {
            Ok(_) => panic!("expected UnsatisfiableCapability"),
            Err(EngineError::UnsatisfiableCapability(msg)) => {
                assert!(
                    msg.contains("cpu"),
                    "unexpected msg: {msg}"
                );
            }
            Err(other) => panic!("expected UnsatisfiableCapability, got {other:?}"),
        }
    }

    #[test]
    fn engine_rejects_unknown_delegate() {
        let e = ExecutorchInferenceEngine::new();
        let mr = ModelRef::new("/tmp/does-not-matter.pte");
        let req = CapabilitySet::from_pairs([("delegate", "qnn")]);
        match e.load(&mr, &req) {
            Ok(_) => panic!("expected UnsatisfiableCapability"),
            Err(EngineError::UnsatisfiableCapability(msg)) => {
                assert!(
                    msg.contains("delegate"),
                    "unexpected msg: {msg}"
                );
            }
            Err(other) => panic!("expected UnsatisfiableCapability, got {other:?}"),
        }
    }

    #[test]
    fn engine_accepts_recognized_delegates() {
        // Sample-check the five widely-used delegate names; the
        // resolver must not reject any of them at the string
        // level. Under the default (unlinked) build the load
        // still errors with Unsupported after the resolver runs.
        for name in ["xnnpack", "coreml", "metal", "mps", "vulkan"] {
            let (choice, resolved) = ExecutorchInferenceEngine::resolve_request(
                &CapabilitySet::from_pairs([("delegate", name)]),
            )
            .unwrap_or_else(|e| panic!("delegate {name} rejected: {e}"));
            assert_ne!(choice, DelegateChoice::None);
            assert_eq!(resolved.get("delegate"), Some(name));
        }
    }

    #[test]
    fn resolve_request_defaults_are_cpu_none() {
        let (choice, resolved) =
            ExecutorchInferenceEngine::resolve_request(&CapabilitySet::new()).unwrap();
        assert_eq!(choice, DelegateChoice::None);
        assert_eq!(resolved.get("device"), Some("cpu"));
        assert_eq!(resolved.get("delegate"), Some("none"));
        assert_eq!(resolved.get("delegate-nodes"), Some("0"));
    }

    #[test]
    fn resolve_request_honors_xnnpack_delegate() {
        let req = CapabilitySet::from_pairs([("delegate", "xnnpack")]);
        let (choice, resolved) =
            ExecutorchInferenceEngine::resolve_request(&req).unwrap();
        assert_eq!(choice, DelegateChoice::Xnnpack);
        assert_eq!(resolved.get("delegate"), Some("xnnpack"));
        // XNNPACK is opt-in; the resolved delegate-nodes value is -1
        // ("unknown") because ExecuTorch's Module API does not expose
        // a delegated-node count.
        assert_eq!(resolved.get("delegate-nodes"), Some("-1"));
    }

    #[cfg(not(feature = "linked"))]
    #[test]
    fn unlinked_build_load_surfaces_unsupported() {
        let e = ExecutorchInferenceEngine::new();
        let mr = ModelRef::new("/tmp/does-not-matter.pte");
        match e.load(&mr, &CapabilitySet::new()) {
            Ok(_) => panic!("expected Unsupported on unlinked build"),
            Err(EngineError::Unsupported(msg)) => {
                assert!(msg.contains("linked"), "expected 'linked' in msg: {msg}");
            }
            Err(other) => panic!("expected Unsupported, got {other:?}"),
        }
    }

    #[test]
    fn engine_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<ExecutorchInferenceEngine>();
        assert_send_sync::<Box<dyn InferenceEngine>>();
        assert_send_sync::<Box<dyn Executable>>();
    }
}
