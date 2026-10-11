//! Concrete `cognition_runtime::Engine` adapter for ONNX Runtime
//! (the `ort` crate). First reference impl of the `SyncAdapter`
//! pattern documented in `cognition-engine-adapters`.
//!
//! # Status — live end-to-end
//!
//! Both load AND infer paths are live. `Engine::load` calls
//! `Session::builder()?.commit_from_memory(bytes)` and returns a
//! real ORT session wrapped in a `LoadedModel`.
//! `LoadedModel::infer` converts input `NamedTensor`s to
//! `ort::Value`s, runs the session, and converts outputs back.
//!
//! Supported element types (per `cognition_runtime::ElementType`):
//! `F32`, `F64`, `I8`, `I16`, `I32`, `I64`, `U8`, `U16`, `U32`,
//! `U64`, `Bool`. `F16` explicitly errors — `ort` uses `half::f16`
//! and copying `f16` bytes needs the `half` crate, which adapters
//! needing f16 pull in themselves.
//!
//! # Concurrency
//!
//! `ort::Session::run` takes `&mut Session` in 2.0-rc.10; the
//! adapter wraps its session in a `std::sync::Mutex` so
//! `LoadedModel::infer(&self, …)` can honour the trait's shared-
//! ref contract. Inference is serialized per-model — matches the
//! `wasmos-host-primitives-w48::OrtSession` pattern in
//! wasi-nn-native-host.
//!
//! # Wiring
//!
//! ```no_run
//! use cognition_ort_adapter::OrtEngine;
//! use cognition_runtime::Registry;
//! use cognition_id::RuntimeRequirement;
//! use std::sync::Arc;
//!
//! let mut registry = Registry::new();
//! registry.register(RuntimeRequirement::ort(), Arc::new(OrtEngine::new()));
//! ```
//!
//! # Integration smoke
//!
//! `tests/integration_smoke.rs` exercises the full load + infer
//! round-trip against a real .onnx (pointed at via the
//! `COGNITION_ORT_ADAPTER_TEST_ONNX` env var). `#[ignore]` in
//! normal `cargo test` so the ORT binaries download stays opt-in.

use std::sync::{Arc, Mutex};

use cognition_id::{ImplementationMetadata, RuntimeRequirement};
use cognition_runtime::{
    ElementType, Engine, EngineError, LoadedModel, NamedTensor, Tensor, TensorShape,
};
use ort::session::{Session, SessionInputValue};
use ort::tensor::TensorElementType;
use ort::value::{DynValue, DynValueTypeMarker, Tensor as OrtTensor, Value};

/// Concrete `Engine` impl over `ort`. Session state is created
/// per `load` call — cheap for small models, worth wrapping in
/// a per-digest cache for larger ones.
pub struct OrtEngine {
    runtime: RuntimeRequirement,
}

impl OrtEngine {
    pub fn new() -> Self {
        Self { runtime: RuntimeRequirement::ort() }
    }

    pub fn with_runtime(mut self, runtime: RuntimeRequirement) -> Self {
        self.runtime = runtime;
        self
    }
}

impl Default for OrtEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine for OrtEngine {
    fn runtime(&self) -> RuntimeRequirement {
        self.runtime.clone()
    }

    fn load(
        &self,
        artifact: &[u8],
        implementation: &ImplementationMetadata,
    ) -> Result<Box<dyn LoadedModel>, EngineError> {
        if implementation.runtime != self.runtime {
            return Err(EngineError::load_failed(format!(
                "OrtEngine runtime mismatch: engine={}, implementation={}",
                self.runtime, implementation.runtime
            )));
        }
        let session = Session::builder()
            .and_then(|b| b.commit_from_memory(artifact))
            .map_err(|e| EngineError::load_failed(e.to_string()))?;
        Ok(Box::new(OrtLoadedModel {
            metadata: implementation.clone(),
            session: Arc::new(Mutex::new(session)),
        }))
    }

    /// Zero-copy path load — ORT mmaps the .onnx file itself via
    /// `SessionBuilder::commit_from_file`, so hand the path
    /// straight through without pulling the bytes into memory
    /// first.  Called by cognition-side callers routing a
    /// `LazyArtifact::source_path` (see `cognition-llm`).
    fn load_from_path(
        &self,
        path: &std::path::Path,
        implementation: &ImplementationMetadata,
    ) -> Result<Box<dyn LoadedModel>, EngineError> {
        if implementation.runtime != self.runtime {
            return Err(EngineError::load_failed(format!(
                "OrtEngine runtime mismatch: engine={}, implementation={}",
                self.runtime, implementation.runtime
            )));
        }
        let session = Session::builder()
            .and_then(|b| b.commit_from_file(path))
            .map_err(|e| {
                EngineError::load_failed(format!(
                    "ORT commit_from_file {}: {e}",
                    path.display()
                ))
            })?;
        Ok(Box::new(OrtLoadedModel {
            metadata: implementation.clone(),
            session: Arc::new(Mutex::new(session)),
        }))
    }
}

struct OrtLoadedModel {
    metadata: ImplementationMetadata,
    session: Arc<Mutex<Session>>,
}

impl LoadedModel for OrtLoadedModel {
    fn metadata(&self) -> &ImplementationMetadata {
        &self.metadata
    }

    fn infer(
        &self,
        inputs: &[NamedTensor],
    ) -> Result<Vec<NamedTensor>, EngineError> {
        // Build the (name, value) input list.
        let mut ort_inputs: Vec<(std::borrow::Cow<'static, str>, SessionInputValue<'static>)> =
            Vec::with_capacity(inputs.len());
        for nt in inputs {
            let value = named_tensor_to_ort_value(&nt.name, &nt.tensor)?;
            ort_inputs.push((std::borrow::Cow::Owned(nt.name.clone()), value));
        }

        // Session::run is &mut self in ort 2.0-rc.10.
        let mut session = self
            .session
            .lock()
            .map_err(|e| EngineError::runtime_failure(format!("session mutex poisoned: {e}")))?;
        let outputs = session
            .run(ort_inputs)
            .map_err(|e| EngineError::runtime_failure(e.to_string()))?;

        let mut result: Vec<NamedTensor> = Vec::with_capacity(outputs.len());
        for (name, value) in outputs.iter() {
            let t = ort_value_to_tensor(&value)?;
            result.push(NamedTensor::new(name.to_string(), t));
        }
        Ok(result)
    }
}

// ── Tensor conversion ──────────────────────────────────────────
//
// Input:  cognition `Tensor` (Vec<u8> + ElementType + shape) →
//         ort::OrtTensor::<T>::from_array((shape_i64, Vec<T>)) →
//         DynValue → SessionInputValue.
//
// Output: ort::Value<DynValueTypeMarker>.try_extract_tensor::<T>()
//         yields (Vec<i64> shape, ArrayView<T>) — walk element
//         type variants until one matches, then bytemuck back to
//         Vec<u8>.

fn named_tensor_to_ort_value(
    name: &str,
    t: &Tensor,
) -> Result<SessionInputValue<'static>, EngineError> {
    // Sanity: byte-length invariant. A wrong-length input would
    // otherwise cause an obscure ndarray shape error deep in ort.
    t.validate()
        .map_err(|e| EngineError::invalid_input(format!("input {name:?}: {e}")))?;
    let shape_i64: Vec<i64> = t.shape.dimensions.iter().map(|&d| d as i64).collect();

    macro_rules! build {
        ($ty:ty) => {{
            let vec: Vec<$ty> = bytemuck::cast_slice::<u8, $ty>(&t.data).to_vec();
            let tensor = OrtTensor::from_array((shape_i64, vec)).map_err(|e| {
                EngineError::invalid_input(format!(
                    "input {name:?}: tensor construction failed: {e}"
                ))
            })?;
            Ok(SessionInputValue::from(DynValue::from(tensor)))
        }};
    }

    match t.element_type {
        ElementType::F32 => build!(f32),
        ElementType::F64 => build!(f64),
        ElementType::I8 => build!(i8),
        ElementType::I16 => build!(i16),
        ElementType::I32 => build!(i32),
        ElementType::I64 => build!(i64),
        ElementType::U8 => build!(u8),
        ElementType::U16 => build!(u16),
        ElementType::U32 => build!(u32),
        ElementType::U64 => build!(u64),
        ElementType::Bool => {
            // bool isn't Pod — bytemuck refuses. Copy manually
            // from bytes.
            let vec: Vec<bool> = t.data.iter().map(|&b| b != 0).collect();
            let tensor = OrtTensor::from_array((shape_i64, vec)).map_err(|e| {
                EngineError::invalid_input(format!(
                    "input {name:?}: bool tensor construction failed: {e}"
                ))
            })?;
            Ok(SessionInputValue::from(DynValue::from(tensor)))
        }
        ElementType::F16 => Err(EngineError::invalid_input(format!(
            "input {name:?}: f16 not supported by this adapter — see crate docs"
        ))),
    }
}

fn ort_value_to_tensor(v: &Value<DynValueTypeMarker>) -> Result<Tensor, EngineError> {
    // Try each element type in order until one succeeds. ort's
    // Value only knows its dtype internally; try_extract_tensor
    // is the fallible dispatch.
    macro_rules! try_extract {
        ($ty:ty, $elt:expr) => {
            if let Ok((shape, data)) = v.try_extract_tensor::<$ty>() {
                let shape = TensorShape::new(shape.iter().map(|&d| d as u64));
                let bytes: Vec<u8> = bytemuck::cast_slice(data).to_vec();
                return Ok(Tensor::new($elt, shape, bytes));
            }
        };
    }

    try_extract!(f32, ElementType::F32);
    try_extract!(f64, ElementType::F64);
    try_extract!(i8, ElementType::I8);
    try_extract!(i16, ElementType::I16);
    try_extract!(i32, ElementType::I32);
    try_extract!(i64, ElementType::I64);
    try_extract!(u8, ElementType::U8);
    try_extract!(u16, ElementType::U16);
    try_extract!(u32, ElementType::U32);
    try_extract!(u64, ElementType::U64);

    // Bool needs a manual copy — booleans aren't bytemuck-Pod.
    if let Ok((shape, data)) = v.try_extract_tensor::<bool>() {
        let shape = TensorShape::new(shape.iter().map(|&d| d as u64));
        let bytes: Vec<u8> = data.iter().map(|b| if *b { 1u8 } else { 0u8 }).collect();
        return Ok(Tensor::new(ElementType::Bool, shape, bytes));
    }

    // Surface the value's actual dtype in the error so debugging
    // is straightforward.
    let dtype_name = v
        .dtype()
        .tensor_type()
        .map(|t: TensorElementType| format!("{t:?}"))
        .unwrap_or_else(|| "non-tensor".to_string());
    Err(EngineError::runtime_failure(format!(
        "output has element type {dtype_name} which this adapter does not support (f16 needs the `half` crate)"
    )))
}

// ── Tests ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_id::{
        Digest, ImplementationMetadata, ResourceId, ResourceKind, Revision,
    };
    use cognition_runtime::TensorShape;

    fn sample_impl(runtime: RuntimeRequirement) -> ImplementationMetadata {
        let d = Digest::sha256_of(b"ort-adapter");
        let id = ResourceId::new(
            ResourceKind::Implementation,
            "tegmentum",
            "sample-ort",
            Some(Revision::Digest(d.clone())),
        )
        .unwrap();
        let m = ResourceId::new(
            ResourceKind::Model,
            "example",
            "sample-model",
            Some(Revision::Digest(d)),
        )
        .unwrap();
        ImplementationMetadata::new(id, m, runtime)
    }

    #[test]
    fn engine_runtime_slug_is_cognition_ort() {
        let e = OrtEngine::new();
        assert_eq!(e.runtime(), RuntimeRequirement::ort());
    }

    #[test]
    fn load_rejects_runtime_mismatch_before_ort_touch() {
        let e = OrtEngine::new();
        match e.load(&[], &sample_impl(RuntimeRequirement::tvm())) {
            Ok(_) => panic!("expected runtime mismatch rejection"),
            Err(EngineError::LoadFailed(msg)) => {
                assert!(msg.contains("runtime mismatch"), "unexpected msg: {msg}");
            }
            Err(other) => panic!("expected LoadFailed, got {:?}", other),
        }
    }

    #[test]
    fn load_from_path_rejects_runtime_mismatch_before_ort_touch() {
        let e = OrtEngine::new();
        let bogus = std::env::temp_dir().join("cognition-ort-image-lfp-nomatch.bin");
        // File doesn't need to exist — the runtime mismatch check
        // runs first.  Path is only used in the mismatch message.
        match e.load_from_path(&bogus, &sample_impl(RuntimeRequirement::tvm())) {
            Ok(_) => panic!("expected runtime mismatch rejection"),
            Err(EngineError::LoadFailed(msg)) => {
                assert!(msg.contains("runtime mismatch"), "unexpected msg: {msg}");
            }
            Err(other) => panic!("expected LoadFailed, got {:?}", other),
        }
    }

    #[test]
    fn load_from_path_with_bogus_file_reports_load_failed() {
        // A file that exists but isn't a valid .onnx must be
        // rejected by ORT's commit_from_file as LoadFailed —
        // proving the path route is actually calling the file
        // constructor (not read+delegate).
        let path = std::env::temp_dir().join(format!(
            "cognition-ort-image-lfp-{}.onnx",
            std::process::id()
        ));
        std::fs::write(&path, b"not an onnx model").unwrap();
        let e = OrtEngine::new();
        match e.load_from_path(&path, &sample_impl(RuntimeRequirement::ort())) {
            Ok(_) => panic!("expected LoadFailed on garbage file"),
            Err(EngineError::LoadFailed(msg)) => {
                assert!(
                    msg.contains("commit_from_file"),
                    "expected 'commit_from_file' in msg (proves the file constructor fired): {msg}"
                );
            }
            Err(other) => panic!("expected LoadFailed, got {:?}", other),
        }
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn load_with_bogus_bytes_returns_load_failed() {
        let e = OrtEngine::new();
        match e.load(b"not an onnx model", &sample_impl(RuntimeRequirement::ort())) {
            Ok(_) => panic!("expected LoadFailed on invalid bytes"),
            Err(EngineError::LoadFailed(_)) => { /* ok */ }
            Err(other) => panic!("expected LoadFailed, got {:?}", other),
        }
    }

    #[test]
    fn engine_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<OrtEngine>();
    }

    #[test]
    fn engine_registers_via_registry() {
        use cognition_runtime::Registry;
        let mut r = Registry::new();
        r.register(RuntimeRequirement::ort(), Arc::new(OrtEngine::new()));
        let engine = r.get(&RuntimeRequirement::ort()).unwrap();
        assert_eq!(engine.runtime(), RuntimeRequirement::ort());
    }

    // ── Tensor conversion — no ORT session required ─────────

    #[test]
    fn input_f16_errors_cleanly() {
        // Guard: F16 must surface a clear "not supported" msg,
        // not a bytemuck cast panic.
        let t = Tensor::new(
            ElementType::F16,
            TensorShape::new([2]),
            vec![0u8; 4], // 2 x 2 bytes
        );
        let err = match named_tensor_to_ort_value("x", &t) {
            Ok(_) => panic!("expected error"),
            Err(e) => e,
        };
        match err {
            EngineError::InvalidInput(msg) => {
                assert!(msg.contains("f16"), "unexpected msg: {msg}");
            }
            other => panic!("expected InvalidInput, got {:?}", other),
        }
    }

    #[test]
    fn input_wrong_byte_length_rejected() {
        // Byte-length invariant enforced before any ORT construction.
        let t = Tensor::new(
            ElementType::F32,
            TensorShape::new([2, 3]), // needs 24 bytes
            vec![0u8; 10],
        );
        let err = match named_tensor_to_ort_value("x", &t) {
            Ok(_) => panic!("expected error"),
            Err(e) => e,
        };
        assert!(matches!(err, EngineError::InvalidInput(_)));
    }
}
