//! Concrete `cognition_runtime::Engine` adapter for Apache TVM's
//! Relax VM. Wraps `inflect_tvm_kernel::HostSession` into the sync
//! Engine/LoadedModel trait pair. Third reference impl after
//! cognition-ort-adapter + cognition-litert-adapter.
//!
//! # Runtime slug
//!
//! Registered under `RuntimeRequirement::tvm()` by default.
//!
//! # Model bytes
//!
//! `HostSession::load(bytes)` writes a `.so`/`.dylib` shared library
//! to a temp file (TVM's loader takes paths, not bytes), dlopens it,
//! and hydrates a Relax VM session. Model bytes MUST be the
//! platform-appropriate shared library — TVM artifacts are OS +
//! architecture specific.
//!
//! # Tensor conversion
//!
//! `cognition_runtime::NamedTensor` (`Vec<u8>` byte payload +
//! `ElementType`) ↔ `inflect_tvm_kernel::GenericTensor`
//! (`TensorPayload` enum with typed vectors). Supported element
//! types (matching TVM's Relax VM `TensorPayload`):
//!
//! - F32, F16 (as u16 bits), I32, I64, U8, I8
//! - F64, I16, U16, U32, U64, Bool — NOT supported (TVM's
//!   `TensorPayload` doesn't include them); surface as
//!   `EngineError::InvalidInput`.
//!
//! # Known live blocker (see cognition memory)
//!
//! `ffi.Module.load_from_file.so` internal dlopen returns nullptr
//! on TVM 0.25 on aarch64 macOS. Cognition's memory has this as
//! [[wasi_nn_tvm_native_block]] — Python ctypes.CDLL works,
//! Rust libloading doesn't. Adapter works around this by relying
//! on `HostSession::load`'s own dlopen strategy (dlopens the TVM
//! runtime dylibs first, then TVM's own loader dispatches on the
//! model bytes' format string). If the blocker still bites in
//! this environment, `Engine::load` surfaces
//! `EngineError::LoadFailed` with the underlying TVM error msg —
//! adapter is doing its job cleanly, the fix belongs upstream.

use std::sync::{Arc, Mutex};

use cognition_id::{ImplementationMetadata, RuntimeRequirement};
use cognition_runtime::{
    ElementType, Engine, EngineError, LoadedModel, NamedTensor, Tensor, TensorShape,
};
use inflect_tvm_kernel::{
    session::HostSession,
    tvm::{GenericNamedTensor, GenericTensor, TensorPayload},
};

pub struct TvmEngine {
    runtime: RuntimeRequirement,
}

impl TvmEngine {
    pub fn new() -> Self {
        Self { runtime: RuntimeRequirement::tvm() }
    }

    pub fn with_runtime(mut self, runtime: RuntimeRequirement) -> Self {
        self.runtime = runtime;
        self
    }
}

impl Default for TvmEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine for TvmEngine {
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
                "TvmEngine runtime mismatch: engine={}, implementation={}",
                self.runtime, implementation.runtime
            )));
        }
        let session = HostSession::load(artifact).map_err(|e| {
            EngineError::load_failed(format!("{e:?}"))
        })?;
        Ok(Box::new(TvmLoadedModel {
            metadata: implementation.clone(),
            session: Arc::new(Mutex::new(session)),
        }))
    }

    /// Zero-copy path load — TVM dlopens the `.so` directly via
    /// `HostSession::load_from_path`, skipping the tempfile
    /// spool the byte-in `load` requires.  Called by
    /// cognition-side callers routing a
    /// `LazyArtifact::source_path` (see `cognition-llm`).
    fn load_from_path(
        &self,
        path: &std::path::Path,
        implementation: &ImplementationMetadata,
    ) -> Result<Box<dyn LoadedModel>, EngineError> {
        if implementation.runtime != self.runtime {
            return Err(EngineError::load_failed(format!(
                "TvmEngine runtime mismatch: engine={}, implementation={}",
                self.runtime, implementation.runtime
            )));
        }
        let session = HostSession::load_from_path(path).map_err(|e| {
            EngineError::load_failed(format!(
                "HostSession::load_from_path {}: {e:?}",
                path.display()
            ))
        })?;
        Ok(Box::new(TvmLoadedModel {
            metadata: implementation.clone(),
            session: Arc::new(Mutex::new(session)),
        }))
    }
}

struct TvmLoadedModel {
    metadata: ImplementationMetadata,
    session: Arc<Mutex<HostSession>>,
}

impl LoadedModel for TvmLoadedModel {
    fn metadata(&self) -> &ImplementationMetadata {
        &self.metadata
    }

    fn infer(
        &self,
        inputs: &[NamedTensor],
    ) -> Result<Vec<NamedTensor>, EngineError> {
        // TVM's HostSession::run takes positional Vec<GenericTensor>
        // (not named). NamedTensor names get discarded here — TVM's
        // Relax VM binds inputs by position. Callers reconstructing
        // named outputs use the model's declared output-name convention.
        let mut converted: Vec<GenericTensor> = Vec::with_capacity(inputs.len());
        for nt in inputs {
            converted.push(named_tensor_to_generic(nt)?);
        }
        let mut session = self.session.lock().map_err(|e| {
            EngineError::runtime_failure(format!("session mutex poisoned: {e}"))
        })?;
        let out = session
            .run(converted)
            .map_err(|e| EngineError::runtime_failure(format!("{e:?}")))?;

        // Synthesize output names (output_0, output_1, ...) matching
        // the executorch-runtime-native convention for un-named
        // positional outputs.
        Ok(out
            .into_iter()
            .enumerate()
            .map(|(i, t)| {
                NamedTensor::new(format!("output_{i}"), generic_to_tensor(t))
            })
            .collect())
    }
}

// ── Conversion helpers ─────────────────────────────────────────

fn named_tensor_to_generic(nt: &NamedTensor) -> Result<GenericTensor, EngineError> {
    nt.tensor
        .validate()
        .map_err(|e| EngineError::invalid_input(format!("input {:?}: {e}", nt.name)))?;
    let shape: Vec<u32> = nt.tensor.shape.dimensions.iter().map(|&d| d as u32).collect();
    let data = match nt.tensor.element_type {
        ElementType::F32 => {
            TensorPayload::Float32(bytemuck::cast_slice::<u8, f32>(&nt.tensor.data).to_vec())
        }
        ElementType::F16 => {
            // TVM stores f16 as raw u16 bits — matches the WIT
            // `float16(list<u16>)` convention.
            TensorPayload::Float16(bytemuck::cast_slice::<u8, u16>(&nt.tensor.data).to_vec())
        }
        ElementType::I32 => {
            TensorPayload::Int32(bytemuck::cast_slice::<u8, i32>(&nt.tensor.data).to_vec())
        }
        ElementType::I64 => {
            TensorPayload::Int64(bytemuck::cast_slice::<u8, i64>(&nt.tensor.data).to_vec())
        }
        ElementType::U8 => TensorPayload::Uint8(nt.tensor.data.clone()),
        ElementType::I8 => {
            TensorPayload::Int8(bytemuck::cast_slice::<u8, i8>(&nt.tensor.data).to_vec())
        }
        other => {
            return Err(EngineError::invalid_input(format!(
                "input {:?}: TVM adapter does not support element type {other:?} \
                 (supported: F32/F16/I32/I64/U8/I8)",
                nt.name
            )));
        }
    };
    Ok(GenericTensor { shape, data })
}

fn generic_to_tensor(gt: GenericTensor) -> Tensor {
    let shape = TensorShape::new(gt.shape.iter().map(|&d| d as u64));
    let (element_type, bytes) = match gt.data {
        TensorPayload::Float32(v) => (ElementType::F32, bytemuck::cast_slice::<f32, u8>(&v).to_vec()),
        TensorPayload::Float16(v) => (ElementType::F16, bytemuck::cast_slice::<u16, u8>(&v).to_vec()),
        TensorPayload::Int32(v) => (ElementType::I32, bytemuck::cast_slice::<i32, u8>(&v).to_vec()),
        TensorPayload::Int64(v) => (ElementType::I64, bytemuck::cast_slice::<i64, u8>(&v).to_vec()),
        TensorPayload::Uint8(v) => (ElementType::U8, v),
        TensorPayload::Int8(v) => (ElementType::I8, bytemuck::cast_slice::<i8, u8>(&v).to_vec()),
    };
    Tensor::new(element_type, shape, bytes)
}

// GenericNamedTensor conversion — kept accessible for callers
// that want to bridge TVM's own name-carrying path.
#[allow(dead_code)]
fn named_tensor_from_generic_named(gnt: GenericNamedTensor) -> NamedTensor {
    NamedTensor::new(gnt.name, generic_to_tensor(gnt.value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_id::{
        Digest, ImplementationMetadata, ResourceId, ResourceKind, Revision,
    };

    fn sample_impl(runtime: RuntimeRequirement) -> ImplementationMetadata {
        let d = Digest::sha256_of(b"tvm-adapter");
        let id = ResourceId::new(
            ResourceKind::Implementation,
            "tegmentum",
            "sample-tvm",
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
    fn engine_runtime_slug_is_cognition_tvm() {
        let e = TvmEngine::new();
        assert_eq!(e.runtime(), RuntimeRequirement::tvm());
    }

    #[test]
    fn load_from_path_rejects_runtime_mismatch_before_tvm_touch() {
        let e = TvmEngine::new();
        let bogus = std::env::temp_dir().join("cognition-tvm-image-lfp-nomatch.so");
        match e.load_from_path(&bogus, &sample_impl(RuntimeRequirement::ort())) {
            Ok(_) => panic!("expected runtime mismatch rejection"),
            Err(EngineError::LoadFailed(msg)) => {
                assert!(msg.contains("runtime mismatch"), "unexpected msg: {msg}");
            }
            Err(other) => panic!("expected LoadFailed, got {:?}", other),
        }
    }

    #[test]
    fn load_from_path_missing_file_reports_load_failed() {
        // Absent .so — TVM's dlopen should fail cleanly and the
        // adapter maps it to LoadFailed with the path quoted.
        let bogus = std::env::temp_dir().join("cognition-tvm-image-lfp-absent.so");
        let e = TvmEngine::new();
        match e.load_from_path(&bogus, &sample_impl(RuntimeRequirement::tvm())) {
            Ok(_) => panic!("absent .so should not load"),
            Err(EngineError::LoadFailed(msg)) => {
                assert!(
                    msg.contains("load_from_path"),
                    "expected 'load_from_path' in msg (proves path route fired): {msg}"
                );
            }
            Err(other) => panic!("expected LoadFailed, got {:?}", other),
        }
    }

    #[test]
    fn load_rejects_runtime_mismatch_before_tvm_touch() {
        let e = TvmEngine::new();
        match e.load(&[], &sample_impl(RuntimeRequirement::ort())) {
            Ok(_) => panic!("expected runtime mismatch rejection"),
            Err(EngineError::LoadFailed(msg)) => {
                assert!(msg.contains("runtime mismatch"), "unexpected msg: {msg}");
            }
            Err(other) => panic!("expected LoadFailed, got {:?}", other),
        }
    }

    #[test]
    fn engine_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<TvmEngine>();
    }

    #[test]
    fn engine_registers_via_registry() {
        use cognition_runtime::Registry;
        let mut r = Registry::new();
        r.register(RuntimeRequirement::tvm(), Arc::new(TvmEngine::new()));
        let engine = r.get(&RuntimeRequirement::tvm()).unwrap();
        assert_eq!(engine.runtime(), RuntimeRequirement::tvm());
    }

    // ── Tensor conversion tests (no TVM runtime required) ───

    #[test]
    fn f32_round_trip_via_generic_tensor() {
        // NamedTensor → GenericTensor → NamedTensor via
        // generic_to_tensor. Bytes preserved.
        let input_data = vec![1.0f32, 2.0, 3.0, 4.0];
        let input = NamedTensor::new(
            "x",
            Tensor::new(
                ElementType::F32,
                TensorShape::new([4]),
                bytemuck::cast_slice(&input_data).to_vec(),
            ),
        );
        let gt = named_tensor_to_generic(&input).unwrap();
        assert_eq!(gt.shape, vec![4]);
        match &gt.data {
            TensorPayload::Float32(v) => assert_eq!(v.as_slice(), input_data.as_slice()),
            other => panic!("expected Float32 payload, got {other:?}"),
        }
        let round_trip = generic_to_tensor(gt);
        assert_eq!(round_trip.element_type, ElementType::F32);
        assert_eq!(round_trip.data, input.tensor.data);
    }

    #[test]
    fn i64_round_trip_via_generic_tensor() {
        // Guard: BERT-family int64 token IDs round-trip cleanly.
        let input_data = vec![101i64, 2028, 8632, 102];
        let input = NamedTensor::new(
            "input_ids",
            Tensor::new(
                ElementType::I64,
                TensorShape::new([1, 4]),
                bytemuck::cast_slice(&input_data).to_vec(),
            ),
        );
        let gt = named_tensor_to_generic(&input).unwrap();
        match &gt.data {
            TensorPayload::Int64(v) => assert_eq!(v.as_slice(), input_data.as_slice()),
            other => panic!("expected Int64 payload, got {other:?}"),
        }
    }

    #[test]
    fn unsupported_dtype_errors_cleanly() {
        // F64 has no TVM TensorPayload variant. Surface a
        // clear "not supported" message rather than a bytemuck
        // cast panic.
        let t = NamedTensor::new(
            "x",
            Tensor::new(
                ElementType::F64,
                TensorShape::new([2]),
                vec![0u8; 16],
            ),
        );
        match named_tensor_to_generic(&t) {
            Ok(_) => panic!("expected InvalidInput on F64"),
            Err(EngineError::InvalidInput(msg)) => {
                assert!(msg.contains("F64"), "unexpected msg: {msg}");
            }
            Err(other) => panic!("expected InvalidInput, got {:?}", other),
        }
    }

    #[test]
    fn wrong_byte_length_rejected() {
        let t = NamedTensor::new(
            "x",
            Tensor::new(
                ElementType::F32,
                TensorShape::new([4]),
                vec![0u8; 3], // needs 16
            ),
        );
        assert!(matches!(
            named_tensor_to_generic(&t),
            Err(EngineError::InvalidInput(_))
        ));
    }
}
