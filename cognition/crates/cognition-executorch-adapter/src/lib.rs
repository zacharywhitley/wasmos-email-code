//! Concrete `cognition_runtime::Engine` adapter for ExecuTorch.
//! Fourth reference impl after ORT / LiteRT / TVM adapters.
//!
//! # Two build modes
//!
//! Default: trait-only binding. `Engine::load` returns
//! `EngineError::RuntimeUnavailable` with a clear "requires
//! `linked` feature + EXECUTORCH_RS_EXECUTORCH_LIB_DIR" message.
//! This is the default so the workspace builds anywhere the ORT /
//! LiteRT / TVM adapters build — ExecuTorch's `executorch-sys`
//! transitive dep fails to build without the native library
//! directory set at build time, so making the wiring optional
//! keeps the workspace unblocked.
//!
//! `--features linked`: pulls `executorch-runtime-native` and
//! (in a follow-on release) wires the real ExecutorchSession
//! into `LoadedModel::infer`. Requires
//! `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` to point at a directory
//! containing the ExecuTorch static libs at build time. Turn on
//! with:
//!
//! ```text
//! EXECUTORCH_RS_EXECUTORCH_LIB_DIR=/path/to/executorch/lib \
//!   cargo build -p cognition-executorch-adapter --features linked
//! ```
//!
//! # Runtime slug
//!
//! Registered under `RuntimeRequirement::executorch()`
//! (`cognition:executorch`) by default.
//!
//! # Load path (linked build — future work)
//!
//! `executorch-runtime-native::ExecutorchSession` currently lives
//! behind the WIT bindings' bindgen macro. A future release
//! grows a raw `Session::open(bytes, delegate) → Session` +
//! `Session::run(inputs) → outputs` surface that this adapter
//! wraps, matching the pattern LiteRT/TVM adapters follow.
//! The trait binding shipping here means: as soon as that
//! surface lands, this adapter's `LoadedModel::infer` fills in
//! without touching the outer Registry / resolver wiring.

use std::sync::Arc;

use cognition_id::{ImplementationMetadata, RuntimeRequirement};
use cognition_runtime::{Engine, EngineError, LoadedModel, NamedTensor};

pub struct ExecutorchEngine {
    runtime: RuntimeRequirement,
}

impl ExecutorchEngine {
    pub fn new() -> Self {
        Self { runtime: RuntimeRequirement::executorch() }
    }

    pub fn with_runtime(mut self, runtime: RuntimeRequirement) -> Self {
        self.runtime = runtime;
        self
    }
}

impl Default for ExecutorchEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine for ExecutorchEngine {
    fn runtime(&self) -> RuntimeRequirement {
        self.runtime.clone()
    }

    #[cfg(not(feature = "linked"))]
    fn load(
        &self,
        _artifact: &[u8],
        implementation: &ImplementationMetadata,
    ) -> Result<Box<dyn LoadedModel>, EngineError> {
        if implementation.runtime != self.runtime {
            return Err(EngineError::load_failed(format!(
                "ExecutorchEngine runtime mismatch: engine={}, implementation={}",
                self.runtime, implementation.runtime
            )));
        }
        Err(EngineError::runtime_unavailable(
            "ExecutorchEngine built without `linked` feature — \
             enable with `--features linked` and set \
             EXECUTORCH_RS_EXECUTORCH_LIB_DIR at build time",
        ))
    }

    #[cfg(feature = "linked")]
    fn load(
        &self,
        artifact: &[u8],
        implementation: &ImplementationMetadata,
    ) -> Result<Box<dyn LoadedModel>, EngineError> {
        if implementation.runtime != self.runtime {
            return Err(EngineError::load_failed(format!(
                "ExecutorchEngine runtime mismatch: engine={}, implementation={}",
                self.runtime, implementation.runtime
            )));
        }
        // Delegate defaults to None — the .pte's own partitioning
        // decides which backend runs each op.  When cognition
        // grows a per-implementation delegate hint (tag lookup),
        // wire it through here.
        let session = executorch_runtime_native_w48::ExecutorchSession::open(artifact, None)
            .map_err(|e| EngineError::load_failed(format!("{e}")))?;
        Ok(Box::new(ExecutorchLoadedModel {
            metadata: implementation.clone(),
            _session: Arc::new(std::sync::Mutex::new(session)),
        }))
    }

    /// Zero-copy path load — ExecuTorch mmaps the `.pte` file
    /// itself via `Module::new(&path) + Module::load`.  Called
    /// by cognition-side callers routing a
    /// `LazyArtifact::source_path` (see `cognition-llm`).
    #[cfg(feature = "linked")]
    fn load_from_path(
        &self,
        path: &std::path::Path,
        implementation: &ImplementationMetadata,
    ) -> Result<Box<dyn LoadedModel>, EngineError> {
        if implementation.runtime != self.runtime {
            return Err(EngineError::load_failed(format!(
                "ExecutorchEngine runtime mismatch: engine={}, implementation={}",
                self.runtime, implementation.runtime
            )));
        }
        let session = executorch_runtime_native_w48::ExecutorchSession::open_from_path(path, None)
            .map_err(|e| EngineError::load_failed(format!(
                "ExecutorchSession::open_from_path {}: {e}",
                path.display()
            )))?;
        Ok(Box::new(ExecutorchLoadedModel {
            metadata: implementation.clone(),
            _session: Arc::new(std::sync::Mutex::new(session)),
        }))
    }
}

/// Loaded ExecuTorch model — wraps an `ExecutorchSession` under
/// the `linked` feature.  `LoadedModel::infer` is not yet wired
/// (needs the `Module::execute` bridge on the runtime crate);
/// the load path is the value delivered by this slice.
#[cfg(feature = "linked")]
struct ExecutorchLoadedModel {
    metadata: ImplementationMetadata,
    // Mutex-wrapped because ExecutorchSession isn't Sync (its
    // inner executorch::Module holds a `*const cxx::void`).
    // Same pattern the ORT + LiteRT adapters use for their
    // sessions; inference is serialized per-model.
    _session: Arc<std::sync::Mutex<executorch_runtime_native_w48::ExecutorchSession>>,
}

#[cfg(feature = "linked")]
impl LoadedModel for ExecutorchLoadedModel {
    fn metadata(&self) -> &ImplementationMetadata {
        &self.metadata
    }

    fn infer(
        &self,
        inputs: &[NamedTensor],
    ) -> Result<Vec<NamedTensor>, EngineError> {
        use executorch_runtime_native_w48::RunTensor;

        // Convert cognition_runtime::NamedTensor →
        // executorch_runtime_native_w48::RunTensor.  Preserves
        // caller order; ExecuTorch's Module::execute takes
        // positional args, so the caller's arg order must
        // match the .pte's declared input signature.
        let mut run_inputs: Vec<RunTensor> = Vec::with_capacity(inputs.len());
        for nt in inputs {
            let element_type = element_ty_to_run(nt.tensor.element_type)?;
            let shape = nt.tensor.shape.dimensions.clone();
            let data = nt.tensor.data.clone();
            run_inputs.push(RunTensor { element_type, shape, data });
        }

        // Run.  Lock the session mutex; ExecutorchSession isn't
        // Sync (its inner Module holds a raw C++ pointer), so
        // inference is serialized per-model.  Same pattern the
        // ORT + LiteRT adapters use.
        let mut session_guard = self._session.lock().map_err(|e| {
            EngineError::runtime_failure(format!("session mutex poisoned: {e}"))
        })?;
        let outputs = session_guard
            .run("forward", &run_inputs)
            .map_err(|e| EngineError::runtime_failure(format!("{e}")))?;
        drop(session_guard);

        // Convert outputs back.  Names are synthesized as
        // `output_N` matching the sibling adapters' convention.
        let mut result = Vec::with_capacity(outputs.len());
        for (i, o) in outputs.into_iter().enumerate() {
            let element_type = run_ty_to_element(o.element_type);
            let tensor = cognition_runtime::Tensor::new(
                element_type,
                cognition_runtime::TensorShape::new(o.shape),
                o.data,
            );
            result.push(NamedTensor::new(format!("output_{i}"), tensor));
        }
        Ok(result)
    }
}

/// Convert cognition_runtime's element type into the
/// executorch-runtime-native's plain-Rust element enum.
/// Rejects element types ExecuTorch doesn't support (F64,
/// I16, U16, U32, U64, Bool) with an InvalidInput surface so
/// a caller sees a clear error rather than a load-time
/// failure inside ExecuTorch.
#[cfg(feature = "linked")]
fn element_ty_to_run(
    ty: cognition_runtime::ElementType,
) -> Result<executorch_runtime_native_w48::RunElementType, EngineError> {
    use cognition_runtime::ElementType as R;
    use executorch_runtime_native_w48::RunElementType as X;
    match ty {
        R::F32 => Ok(X::F32),
        R::F16 => Ok(X::F16),
        R::I32 => Ok(X::I32),
        R::I64 => Ok(X::I64),
        R::U8 => Ok(X::U8),
        R::I8 => Ok(X::I8),
        other => Err(EngineError::invalid_input(format!(
            "ExecutorchEngine: element type {other:?} not supported"
        ))),
    }
}

/// Convert executorch-runtime-native's element enum back to
/// cognition_runtime's.  Total; no error path.
#[cfg(feature = "linked")]
fn run_ty_to_element(
    ty: executorch_runtime_native_w48::RunElementType,
) -> cognition_runtime::ElementType {
    use cognition_runtime::ElementType as R;
    use executorch_runtime_native_w48::RunElementType as X;
    match ty {
        X::F32 => R::F32,
        X::F16 => R::F16,
        X::I32 => R::I32,
        X::I64 => R::I64,
        X::U8 => R::U8,
        X::I8 => R::I8,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_id::{
        Digest, ImplementationMetadata, ResourceId, ResourceKind, Revision,
    };

    fn sample_impl(runtime: RuntimeRequirement) -> ImplementationMetadata {
        let d = Digest::sha256_of(b"executorch-adapter");
        let id = ResourceId::new(
            ResourceKind::Implementation,
            "tegmentum",
            "sample-executorch",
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
    fn engine_runtime_slug_is_cognition_executorch() {
        let e = ExecutorchEngine::new();
        assert_eq!(e.runtime(), RuntimeRequirement::executorch());
    }

    #[test]
    fn load_rejects_runtime_mismatch_before_backend_touch() {
        let e = ExecutorchEngine::new();
        match e.load(&[], &sample_impl(RuntimeRequirement::ort())) {
            Ok(_) => panic!("expected runtime mismatch rejection"),
            Err(EngineError::LoadFailed(msg)) => {
                assert!(msg.contains("runtime mismatch"), "unexpected msg: {msg}");
            }
            Err(other) => panic!("expected LoadFailed, got {:?}", other),
        }
    }

    #[cfg(not(feature = "linked"))]
    #[test]
    fn unlinked_build_surfaces_runtime_unavailable() {
        let e = ExecutorchEngine::new();
        match e.load(&[], &sample_impl(RuntimeRequirement::executorch())) {
            Ok(_) => panic!("expected RuntimeUnavailable on unlinked build"),
            Err(EngineError::RuntimeUnavailable(msg)) => {
                assert!(msg.contains("linked"), "expected 'linked' in msg: {msg}");
            }
            Err(other) => panic!("expected RuntimeUnavailable, got {:?}", other),
        }
    }

    #[test]
    fn engine_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<ExecutorchEngine>();
    }

    #[test]
    fn engine_registers_via_registry() {
        use cognition_runtime::Registry;
        let mut r = Registry::new();
        r.register(
            RuntimeRequirement::executorch(),
            Arc::new(ExecutorchEngine::new()),
        );
        let engine = r.get(&RuntimeRequirement::executorch()).unwrap();
        assert_eq!(engine.runtime(), RuntimeRequirement::executorch());
    }

    // Suppress the unused-import warning for LoadedModel + NamedTensor
    // in the unlinked-only path.
    fn _use_types(_: Box<dyn LoadedModel>, _: NamedTensor) {}

    #[cfg(feature = "linked")]
    #[test]
    fn linked_load_from_path_rejects_runtime_mismatch_before_backend() {
        let e = ExecutorchEngine::new();
        let bogus = std::env::temp_dir().join("cognition-executorch-lfp-nomatch.pte");
        match e.load_from_path(&bogus, &sample_impl(RuntimeRequirement::ort())) {
            Ok(_) => panic!("expected runtime mismatch rejection"),
            Err(EngineError::LoadFailed(msg)) => {
                assert!(msg.contains("runtime mismatch"), "unexpected msg: {msg}");
            }
            Err(other) => panic!("expected LoadFailed, got {other:?}"),
        }
    }

    #[cfg(feature = "linked")]
    #[test]
    fn linked_load_from_path_missing_file_reports_load_failed() {
        // Absent .pte — ExecuTorch Module::load fails cleanly
        // and the adapter maps that to LoadFailed with the path
        // + `open_from_path` quoted so a downstream failure is
        // traceable to this path route (not the byte-in load).
        let bogus = std::env::temp_dir().join("cognition-executorch-lfp-absent.pte");
        let e = ExecutorchEngine::new();
        match e.load_from_path(&bogus, &sample_impl(RuntimeRequirement::executorch())) {
            Ok(_) => panic!("absent .pte should not load"),
            Err(EngineError::LoadFailed(msg)) => {
                assert!(
                    msg.contains("open_from_path"),
                    "expected 'open_from_path' in msg (proves path route fired): {msg}"
                );
            }
            Err(other) => panic!("expected LoadFailed, got {other:?}"),
        }
    }

    #[cfg(feature = "linked")]
    #[test]
    fn linked_load_rejects_bogus_bytes_at_backend() {
        // Bytes that are neither a valid .pte nor empty — the
        // spool succeeds but Module::load rejects the flatbuffer,
        // surfacing as LoadFailed with 'Module::load' in the msg.
        let e = ExecutorchEngine::new();
        match e.load(b"not a pte file", &sample_impl(RuntimeRequirement::executorch())) {
            Ok(_) => panic!("expected LoadFailed on garbage .pte"),
            Err(EngineError::LoadFailed(msg)) => {
                assert!(
                    msg.contains("Module::load"),
                    "expected 'Module::load' in msg (proves byte-in path reached the backend): {msg}"
                );
            }
            Err(other) => panic!("expected LoadFailed, got {other:?}"),
        }
    }
}
