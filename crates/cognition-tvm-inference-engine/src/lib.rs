//! TVM adapter for the boring inference-engine SPI
//! (`wit/spec/inference-engine.wit`, task #1165). Sibling of
//! `cognition-litert-inference-engine` and
//! `cognition-ort-inference-engine`.
//!
//! # Shape
//!
//! Mirrors the LiteRT / ORT adapters' `InferenceEngine` +
//! `Executable` traits with Apache TVM Relax-VM semantics:
//!
//! * `load(model_ref, request)` opens a compiled Relax-VM `.so`
//!   via `inflect_tvm_kernel::HostSession::load_from_path`.
//! * `Executable::inspect()` reports a dynamic-shape signature —
//!   TVM's Relax VM does not expose an enumerated input/output
//!   name list on a bare `main` module, so the wrapper reports a
//!   single positional input / output slot with `-1` dims and
//!   `dynamic = true`. Callers wanting per-tensor shapes read
//!   them from the model's TRI-side manifest.
//! * `Executable::capabilities()` reports what was DELIVERED —
//!   the AD-2 silent-degradation-guard contract from the WIT.
//! * `Executable::run()` converts each named input to
//!   `GenericTensor` (positional; TVM's Relax VM binds by
//!   position, not by name), invokes the compiled `main`, and
//!   returns each output as `output_N`.
//!
//! # Capability contract
//!
//! Recognized request keys:
//!   * `device`    — `"cpu"` (default) or `"auto"`. Any other
//!                   value returns `EngineError::UnsatisfiableCapability`.
//!                   TVM's `.so` bakes the target device at compile
//!                   time; a caller wanting GPU-compiled artifacts
//!                   supplies a `.so` compiled for that target and
//!                   the adapter routes the load transparently.
//!   * `precision` — accepted for parity with the sibling engines
//!                   (`"fp32"` / `"fp16"` / `"bf16"` / `"int8"` /
//!                   `"mixed"` / `"auto"`); the compiled `.so`
//!                   decides the actual precision. Reported as
//!                   `"unknown"` on the resolved side.
//!   * `delegate`  — `"none"` only. TVM's Relax VM has no
//!                   runtime delegate selection; op fusion + target
//!                   dispatch are baked in at compile time. Any
//!                   other value returns
//!                   `EngineError::UnsatisfiableCapability`.
//!
//! # Element type support (matches `inflect_tvm_kernel::TensorPayload`)
//!
//! F32, F16 (as u16 bits), I32, I64, U8, I8. F64, I16, U16, U32,
//! U64, Bool are surfaced as `EngineError::InvalidInput`.
//!
//! # Known live blocker
//!
//! `ffi.Module.load_from_file.so` returns nullptr on TVM 0.25
//! aarch64-darwin in some peer configurations (see cognition
//! memory `wasi_nn_tvm_native_block`). `HostSession::load_from_path`
//! surfaces the underlying TVM error message; the adapter maps it
//! to `EngineError::InvalidModel` cleanly.

use std::path::PathBuf;
use std::sync::Mutex;

use inflect_tvm_kernel::session::HostSession;
use inflect_tvm_kernel::tvm::{GenericTensor, TensorPayload};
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

// ── TvmInferenceEngine — concrete adapter ─────────────────────────

pub struct TvmInferenceEngine;

impl TvmInferenceEngine {
    pub fn new() -> Self {
        Self
    }

    const SUPPORTED_CAPABILITIES: &'static [&'static str] =
        &["device", "precision", "delegate"];

    /// Validate the request and return the delivered capability set.
    /// TVM's Relax VM has no runtime delegate selection (target
    /// dispatch is baked into the `.so` at compile time), so the
    /// only accepted `delegate` value is `"none"`.
    fn resolve_request(
        request: &CapabilitySet,
    ) -> Result<CapabilitySet, EngineError> {
        if let Some(device) = request.get("device") {
            if !matches!(device, "cpu" | "auto") {
                return Err(EngineError::unsatisfiable_capability(format!(
                    "tvm HostSession supports device=cpu only \
                     (target dispatch is baked into the compiled .so) — got {device:?}"
                )));
            }
        }
        // Precision is accepted for parity; the compiled `.so`
        // decides the actual precision. Report "unknown" on the
        // resolved side rather than pretending we know.
        if let Some(precision) = request.get("precision") {
            if !matches!(
                precision,
                "fp32" | "fp16" | "bf16" | "int8" | "mixed" | "auto"
            ) {
                return Err(EngineError::unsatisfiable_capability(format!(
                    "tvm HostSession precision must be one of \
                     fp32 | fp16 | bf16 | int8 | mixed | auto \
                     (got {precision:?})"
                )));
            }
        }
        let requested_delegate = request.get("delegate").unwrap_or("none");
        if !matches!(requested_delegate, "none" | "cpu") {
            return Err(EngineError::unsatisfiable_capability(format!(
                "tvm HostSession has no runtime delegate selection — \
                 target dispatch is compile-time baked; delegate must be \
                 \"none\" (got {requested_delegate:?})"
            )));
        }
        let mut resolved = CapabilitySet::new();
        resolved.set("device", "cpu");
        resolved.set("precision", "unknown");
        resolved.set("delegate", "none");
        // TVM's Relax VM does not expose a delegated-node count —
        // op selection is compile-time. Report -1 as "not
        // applicable" so a caller diffing against
        // `delegate-nodes-nonzero` sees a clean signal instead of a
        // silent zero-match.
        resolved.set("delegate-nodes", "-1");
        Ok(resolved)
    }
}

impl Default for TvmInferenceEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl InferenceEngine for TvmInferenceEngine {
    fn inspect(&self) -> EngineInfo {
        EngineInfo {
            id: "cognition-tvm-inference-engine".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            formats: vec!["application/vnd.tegmentum.tvm-model".to_string()],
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
        let session = HostSession::load_from_path(&path).map_err(|e| {
            EngineError::invalid_model(format!(
                "tvm HostSession::load_from_path {}: {e:?}",
                path.display()
            ))
        })?;
        Ok(Box::new(TvmExecutable {
            session: Mutex::new(session),
            resolved,
        }))
    }
}

// ── TvmExecutable ─────────────────────────────────────────────────

struct TvmExecutable {
    session: Mutex<HostSession>,
    resolved: CapabilitySet,
}

impl Executable for TvmExecutable {
    fn inspect(&self) -> Signature {
        // TVM Relax VM's bare `main` doesn't expose an enumerated
        // name → shape map. Callers wanting per-tensor shapes read
        // them from the model's TRI-side manifest; the boring SPI
        // reports a single dynamic input / output slot to signal
        // "shape not statically known here".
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
        // TVM's Relax VM `main` takes POSITIONAL inputs; input
        // names are used by the caller for its own bookkeeping
        // but discarded here. Callers reconstructing names key on
        // the model's declared name convention.
        let mut converted: Vec<GenericTensor> = Vec::with_capacity(inputs.len());
        for nt in inputs {
            converted.push(named_tensor_to_generic(nt)?);
        }
        let mut session = self
            .session
            .lock()
            .map_err(|e| EngineError::internal_error(format!("session mutex poisoned: {e}")))?;
        let out = session
            .run(converted)
            .map_err(|e| EngineError::execution_failed(format!("{e:?}")))?;
        Ok(out
            .into_iter()
            .enumerate()
            .map(|(i, gt)| NamedTensor {
                name: format!("output_{i}"),
                value: generic_to_tensor(gt),
            })
            .collect())
    }
}

// ── Tensor conversion helpers ─────────────────────────────────────

fn named_tensor_to_generic(nt: &NamedTensor) -> Result<GenericTensor, EngineError> {
    let shape = nt.value.shape.clone();
    let data = match &nt.value.data {
        TensorData::Float32(v) => TensorPayload::Float32(v.clone()),
        TensorData::Float16(v) => TensorPayload::Float16(v.clone()),
        TensorData::Int32(v) => TensorPayload::Int32(v.clone()),
        TensorData::Int64(v) => TensorPayload::Int64(v.clone()),
        TensorData::Uint8(v) => TensorPayload::Uint8(v.clone()),
        TensorData::Int8(v) => TensorPayload::Int8(v.clone()),
    };
    Ok(GenericTensor { shape, data })
}

fn generic_to_tensor(gt: GenericTensor) -> Tensor {
    let data = match gt.data {
        TensorPayload::Float32(v) => TensorData::Float32(v),
        TensorPayload::Float16(v) => TensorData::Float16(v),
        TensorPayload::Int32(v) => TensorData::Int32(v),
        TensorPayload::Int64(v) => TensorData::Int64(v),
        TensorPayload::Uint8(v) => TensorData::Uint8(v),
        TensorPayload::Int8(v) => TensorData::Int8(v),
    };
    Tensor { shape: gt.shape, data }
}

// ── Tests ─────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_inspect_reports_tvm_id() {
        let e = TvmInferenceEngine::new();
        let info = e.inspect();
        assert_eq!(info.id, "cognition-tvm-inference-engine");
        assert!(info
            .formats
            .iter()
            .any(|f| f.contains("tvm-model")));
    }

    #[test]
    fn engine_inspect_lists_supported_capability_keys() {
        let e = TvmInferenceEngine::new();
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
        let e = TvmInferenceEngine::new();
        let mr = ModelRef::new("/tmp/does-not-matter.so");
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
    fn engine_rejects_delegate_other_than_none() {
        let e = TvmInferenceEngine::new();
        let mr = ModelRef::new("/tmp/does-not-matter.so");
        let req = CapabilitySet::from_pairs([("delegate", "xnnpack")]);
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
    fn engine_load_rejects_bogus_tri() {
        let e = TvmInferenceEngine::new();
        let mr = ModelRef::new("teg:model/absent");
        let req = CapabilitySet::new();
        match e.load(&mr, &req) {
            Ok(_) => panic!("expected InvalidModel on bogus TRI"),
            Err(EngineError::InvalidModel(msg)) => {
                assert!(msg.contains("cannot resolve TRI"), "unexpected msg: {msg}");
            }
            Err(other) => panic!("expected InvalidModel, got {other:?}"),
        }
    }

    #[test]
    fn resolve_request_defaults_are_cpu_none() {
        let resolved =
            TvmInferenceEngine::resolve_request(&CapabilitySet::new()).unwrap();
        assert_eq!(resolved.get("device"), Some("cpu"));
        assert_eq!(resolved.get("delegate"), Some("none"));
        assert_eq!(resolved.get("delegate-nodes"), Some("-1"));
    }

    #[test]
    fn resolve_request_accepts_precision_hints_transparently() {
        // TVM's compiled `.so` decides precision; the wrapper
        // accepts the request and reports "unknown" on the
        // resolved side.
        let req = CapabilitySet::from_pairs([("precision", "fp16")]);
        let resolved = TvmInferenceEngine::resolve_request(&req).unwrap();
        assert_eq!(resolved.get("precision"), Some("unknown"));
    }

    #[test]
    fn capability_diff_flags_delegate_nodes_nonzero_on_zero() {
        // Guard: a caller asserting the delegate delivered nonzero
        // nodes gets a fail signal when the resolved reports -1
        // (TVM's "not applicable" sentinel — same shape as LiteRT's
        // CPU-path "0" convention).
        let expected =
            CapabilitySet::from_pairs([("delegate-nodes-nonzero", "true")]);
        let resolved =
            TvmInferenceEngine::resolve_request(&CapabilitySet::new()).unwrap();
        let mismatches = resolved.diff_against(&expected);
        assert!(
            mismatches.is_some(),
            "expected mismatch when delegate-nodes is -1 (TVM never delivers a delegate)"
        );
    }

    #[test]
    fn engine_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<TvmInferenceEngine>();
        assert_send_sync::<Box<dyn InferenceEngine>>();
        assert_send_sync::<Box<dyn Executable>>();
    }
}
