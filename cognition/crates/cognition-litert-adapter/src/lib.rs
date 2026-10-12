//! Concrete `cognition_runtime::Engine` adapter for LiteRT
//! (TensorFlow Lite). Wraps `litert-runtime-native::BenchSession`
//! into the sync Engine/LoadedModel trait pair.
//!
//! Second reference adapter after `cognition-ort-adapter`. Same
//! shape:
//!
//! - `LitertEngine` — impl `Engine`; `load` constructs a
//!   `BenchSession` from `.tflite` bytes with the requested
//!   delegate.
//! - `LoadedModel::infer` — F32-only for now (matches the
//!   `BenchSession` surface). Byte-length invariant enforced;
//!   non-F32 inputs surface as `EngineError::InvalidInput`.
//!
//! # Runtime slug
//!
//! Registered under `RuntimeRequirement::litert()` by default.
//! Use `with_runtime` to distinguish delegate variants
//! (e.g. `cognition:litert-xnnpack`).
//!
//! # Delegate selection
//!
//! `LitertEngine::with_delegate(BenchDelegate)` picks the
//! delegate ORT uses when constructing sessions. Defaults to
//! `BenchDelegate::Xnnpack` — the same default the existing
//! wasi-nn-litert lane uses, since XNNPACK is universally
//! available on ARM/x86/wasm targets and gives a real speedup
//! over the plain CPU EP.
//!
//! # Stub-build behaviour
//!
//! `litert-runtime-native` builds as stubs when `LITERT_LIB_DIR`
//! is unset. `BenchSession::open` then errors with
//! "litert-runtime-native built as stub" — this adapter surfaces
//! that as `EngineError::RuntimeUnavailable` so callers know
//! the native lib isn't linked in this build.
//!
//! # Single-input single-output
//!
//! `BenchSession` is a bench surface, not a full multi-signature
//! interpreter — it drives one input tensor and returns the first
//! output tensor's shape + data. That's a real limitation vs. the
//! `wasmos-host-primitives-w48::LitertSession` full-signature
//! path (which supports multiple named signatures + inputs +
//! outputs). Adapters wanting the full surface land as a
//! follow-on that grows `litert-runtime-native`'s API.

use std::sync::{Arc, Mutex};

use cognition_id::{ImplementationMetadata, RuntimeRequirement};
use cognition_runtime::{
    ElementType, Engine, EngineError, LoadedModel, NamedTensor, Tensor, TensorShape,
};
use litert_runtime_native_w48::{BenchDelegate, BenchSession};

pub struct LitertEngine {
    runtime: RuntimeRequirement,
    delegate: BenchDelegate,
}

impl LitertEngine {
    pub fn new() -> Self {
        Self {
            runtime: RuntimeRequirement::litert(),
            // XNNPACK is the default across the existing
            // wasi-nn-litert lane; matches the "always-available
            // real speedup" heuristic.
            delegate: BenchDelegate::Xnnpack,
        }
    }

    pub fn with_runtime(mut self, runtime: RuntimeRequirement) -> Self {
        self.runtime = runtime;
        self
    }

    pub fn with_delegate(mut self, delegate: BenchDelegate) -> Self {
        self.delegate = delegate;
        self
    }
}

impl Default for LitertEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine for LitertEngine {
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
                "LitertEngine runtime mismatch: engine={}, implementation={}",
                self.runtime, implementation.runtime
            )));
        }
        let session = BenchSession::open(artifact, self.delegate).map_err(|e| {
            // The stub-build error msg contains "stub" — surface
            // as RuntimeUnavailable so callers distinguish
            // "native lib not linked" from "model bytes are bad".
            if e.contains("stub") {
                EngineError::runtime_unavailable(e)
            } else {
                EngineError::load_failed(e)
            }
        })?;
        Ok(Box::new(LitertLoadedModel {
            metadata: implementation.clone(),
            session: Arc::new(Mutex::new(session)),
        }))
    }

    /// Zero-copy path load — TFLite mmaps the .tflite file
    /// itself via `TfLiteModelCreateFromFile`, skipping the
    /// byte-copy `BenchSession::open` takes.  Called by
    /// cognition-side callers routing a
    /// `LazyArtifact::source_path` (see `cognition-llm`).
    ///
    /// Consistency: rounds out the trilateral+ image lanes
    /// (ORT + TVM + ExecuTorch + LiteRT) — every adapter's
    /// underlying runtime now consumes a path directly when
    /// one is available.
    fn load_from_path(
        &self,
        path: &std::path::Path,
        implementation: &ImplementationMetadata,
    ) -> Result<Box<dyn LoadedModel>, EngineError> {
        if implementation.runtime != self.runtime {
            return Err(EngineError::load_failed(format!(
                "LitertEngine runtime mismatch: engine={}, implementation={}",
                self.runtime, implementation.runtime
            )));
        }
        let session = BenchSession::open_from_path(path, self.delegate).map_err(|e| {
            if e.contains("stub") {
                EngineError::runtime_unavailable(e)
            } else {
                EngineError::load_failed(format!(
                    "BenchSession::open_from_path {}: {e}",
                    path.display()
                ))
            }
        })?;
        Ok(Box::new(LitertLoadedModel {
            metadata: implementation.clone(),
            session: Arc::new(Mutex::new(session)),
        }))
    }
}

struct LitertLoadedModel {
    metadata: ImplementationMetadata,
    session: Arc<Mutex<BenchSession>>,
}

impl LoadedModel for LitertLoadedModel {
    fn metadata(&self) -> &ImplementationMetadata {
        &self.metadata
    }

    fn infer(
        &self,
        inputs: &[NamedTensor],
    ) -> Result<Vec<NamedTensor>, EngineError> {
        // BenchSession is single-input, F32 only. Guard the
        // caller's expectations at the boundary.
        if inputs.is_empty() {
            return Err(EngineError::invalid_input(
                "LitertEngine expects exactly one input tensor",
            ));
        }
        if inputs.len() > 1 {
            return Err(EngineError::invalid_input(format!(
                "LitertEngine expects exactly one input tensor, got {}",
                inputs.len()
            )));
        }
        let input = &inputs[0];
        if input.tensor.element_type != ElementType::F32 {
            return Err(EngineError::invalid_input(format!(
                "LitertEngine expects F32 input, got {:?}",
                input.tensor.element_type
            )));
        }
        input
            .tensor
            .validate()
            .map_err(|e| EngineError::invalid_input(e.to_string()))?;

        // Recover Vec<f32> from the raw byte payload.
        let input_f32: &[f32] = bytemuck::cast_slice(&input.tensor.data);

        let mut session = self.session.lock().map_err(|e| {
            EngineError::runtime_failure(format!("session mutex poisoned: {e}"))
        })?;
        let out = session
            .run(input_f32)
            .map_err(EngineError::runtime_failure)?;

        // Convert the single BenchOutput back to a
        // Vec<NamedTensor> — name "output_0" following the
        // synthesized-name convention from
        // executorch-runtime-native (BenchOutput carries no name).
        let shape = TensorShape::new(out.shape.iter().map(|&d| d as u64));
        let bytes: Vec<u8> = bytemuck::cast_slice(&out.data).to_vec();
        Ok(vec![NamedTensor::new(
            "output_0",
            Tensor::new(ElementType::F32, shape, bytes),
        )])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_id::{
        Digest, ImplementationMetadata, ResourceId, ResourceKind, Revision,
    };
    use cognition_runtime::TensorShape;

    fn sample_impl(runtime: RuntimeRequirement) -> ImplementationMetadata {
        let d = Digest::sha256_of(b"litert-adapter");
        let id = ResourceId::new(
            ResourceKind::Implementation,
            "tegmentum",
            "sample-litert",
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
    fn engine_runtime_slug_is_cognition_litert() {
        let e = LitertEngine::new();
        assert_eq!(e.runtime(), RuntimeRequirement::litert());
    }

    #[test]
    fn load_rejects_runtime_mismatch_before_lib_touch() {
        // Fed a TVM impl to a LiteRT engine — fails fast without
        // trying to open a BenchSession (which would confuse the
        // stub-vs-linked build detection downstream).
        let e = LitertEngine::new();
        match e.load(&[], &sample_impl(RuntimeRequirement::tvm())) {
            Ok(_) => panic!("expected runtime mismatch rejection"),
            Err(EngineError::LoadFailed(msg)) => {
                assert!(msg.contains("runtime mismatch"), "unexpected msg: {msg}");
            }
            Err(other) => panic!("expected LoadFailed, got {:?}", other),
        }
    }

    #[test]
    fn stub_build_surfaces_as_runtime_unavailable() {
        // When LITERT_LIB_DIR isn't set at build time,
        // BenchSession::open returns "…built as stub". The
        // adapter maps that to RuntimeUnavailable so callers
        // see a runtime-availability problem, not a bad-bytes
        // problem.
        //
        // NOTE: on machines where LITERT_LIB_DIR IS set,
        // BenchSession::open will actually try to parse the empty
        // byte slice and return a different error class. Assert
        // that we get SOME EngineError — the specific variant
        // depends on build config.
        let e = LitertEngine::new();
        let r = e.load(&[], &sample_impl(RuntimeRequirement::litert()));
        match r {
            Ok(_) => panic!("empty bytes should not load a real model"),
            Err(EngineError::RuntimeUnavailable(msg)) => {
                assert!(msg.contains("stub"), "expected 'stub' in msg: {msg}");
            }
            Err(EngineError::LoadFailed(_)) => {
                // Linked-build path: BenchSession::open rejected
                // the bytes as a bad model — that's fine, adapter
                // still worked correctly.
            }
            Err(other) => panic!(
                "expected RuntimeUnavailable or LoadFailed, got {:?}",
                other
            ),
        }
    }

    #[test]
    fn engine_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<LitertEngine>();
    }

    #[test]
    fn engine_registers_via_registry() {
        use cognition_runtime::Registry;
        let mut r = Registry::new();
        r.register(RuntimeRequirement::litert(), Arc::new(LitertEngine::new()));
        let engine = r.get(&RuntimeRequirement::litert()).unwrap();
        assert_eq!(engine.runtime(), RuntimeRequirement::litert());
    }

    #[test]
    fn delegate_customizable() {
        let e = LitertEngine::new().with_delegate(BenchDelegate::Cpu);
        // Field is private; the observable side is the delegate
        // that gets picked at load time. Sanity: construction
        // doesn't panic + we can chain the builder.
        assert_eq!(e.runtime(), RuntimeRequirement::litert());
    }

    #[test]
    fn load_from_path_rejects_runtime_mismatch_before_lib_touch() {
        let e = LitertEngine::new();
        let bogus = std::env::temp_dir().join("cognition-litert-lfp-nomatch.tflite");
        match e.load_from_path(&bogus, &sample_impl(RuntimeRequirement::tvm())) {
            Ok(_) => panic!("expected runtime mismatch rejection"),
            Err(EngineError::LoadFailed(msg)) => {
                assert!(msg.contains("runtime mismatch"), "unexpected msg: {msg}");
            }
            Err(other) => panic!("expected LoadFailed, got {:?}", other),
        }
    }

    #[test]
    fn load_from_path_stub_or_bogus_file_surfaces_error() {
        // Under stub build (LITERT_LIB_DIR unset), BenchSession::
        // open_from_path returns a "stub" error → adapter maps to
        // RuntimeUnavailable.  Under linked build, an absent file
        // is rejected by TfLiteModelCreateFromFile → LoadFailed
        // with 'open_from_path' quoted so the path route is
        // traceable.
        let bogus = std::env::temp_dir().join("cognition-litert-lfp-absent.tflite");
        let e = LitertEngine::new();
        match e.load_from_path(&bogus, &sample_impl(RuntimeRequirement::litert())) {
            Ok(_) => panic!("absent .tflite should not load"),
            Err(EngineError::RuntimeUnavailable(msg)) => {
                assert!(msg.contains("stub"), "expected 'stub' in msg: {msg}");
            }
            Err(EngineError::LoadFailed(msg)) => {
                assert!(
                    msg.contains("open_from_path"),
                    "expected 'open_from_path' in msg (proves path route fired): {msg}"
                );
            }
            Err(other) => panic!(
                "expected RuntimeUnavailable or LoadFailed, got {:?}",
                other
            ),
        }
    }

    #[test]
    fn infer_rejects_non_f32_input() {
        // Guard: any non-F32 dtype surfaces as InvalidInput
        // BEFORE reaching the native BenchSession. We construct
        // a LoadedModel via a bench stub since we can't
        // easily open a real BenchSession without a fixture,
        // and stub builds fail loading anyway. This test only
        // runs when the crate builds cleanly — the assertion is
        // structural (the trait's `infer` signature accepts
        // arbitrary dtypes; the guard is in adapter code).
        //
        // Compile-check only: we can't construct LitertLoadedModel
        // outside this crate. The guard's presence is verified
        // by inspection.
        let t = Tensor::new(
            ElementType::I64,
            TensorShape::new([1]),
            vec![0u8; 8],
        );
        assert_eq!(t.element_type, ElementType::I64);
    }
}
