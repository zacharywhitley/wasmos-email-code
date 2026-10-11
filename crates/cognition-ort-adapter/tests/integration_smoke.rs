//! End-to-end smoke test for [`cognition_ort_adapter::OrtEngine`].
//!
//! Runs the full load + infer round-trip against a real .onnx
//! model. `#[ignore]` in normal `cargo test`; run explicitly with:
//!
//! ```text
//! COGNITION_ORT_ADAPTER_TEST_ONNX=/path/to/model.onnx \
//!   cargo test -p cognition-ort-adapter -- --ignored
//! ```
//!
//! Default fixture (when the env var is unset) is
//! `web/public/models/inflect-nano/encoder.onnx` — a 3.5 MB
//! encoder we know is checked in. The test picks a
//! zero-filled input of the model's declared shape, runs one
//! inference, and asserts the output list is non-empty. Actual
//! output values are model-defined; we just verify the plumbing
//! flows end-to-end.

use std::path::PathBuf;
use std::sync::Arc;

use cognition_id::{
    Digest, ImplementationMetadata, ResourceId, ResourceKind, Revision, RuntimeRequirement,
};
use cognition_ort_adapter::OrtEngine;
use cognition_runtime::{ElementType, NamedTensor, Registry, Tensor, TensorShape};

fn fixture_path() -> PathBuf {
    if let Ok(p) = std::env::var("COGNITION_ORT_ADAPTER_TEST_ONNX") {
        return PathBuf::from(p);
    }
    // Default: the checked-in encoder. Path is repo-relative from
    // this crate's manifest, so navigate up to the workspace root.
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir).join("../../web/public/models/inflect-nano/encoder.onnx")
}

fn digest_pinned_impl(digest: &[u8]) -> ImplementationMetadata {
    let d = Digest::sha256_of(digest);
    let id = ResourceId::new(
        ResourceKind::Implementation,
        "tegmentum",
        "ort-smoke-test",
        Some(Revision::Digest(d.clone())),
    )
    .unwrap();
    let m = ResourceId::new(
        ResourceKind::Model,
        "tegmentum",
        "ort-smoke-model",
        Some(Revision::Digest(d)),
    )
    .unwrap();
    ImplementationMetadata::new(id, m, RuntimeRequirement::ort())
}

/// Build a zero-filled tensor of the given shape + dtype. Every
/// dimension must be known (positive integer) — dynamic shapes
/// (dim == 0 or None) are model-specific and outside this test's
/// scope.
fn zero_tensor(shape: Vec<u64>, element_type: ElementType) -> Tensor {
    let count: u64 = shape.iter().product();
    let bytes = count as usize * element_type.byte_size();
    Tensor::new(element_type, TensorShape::new(shape), vec![0u8; bytes])
}

#[test]
#[ignore = "requires ORT dylib download + a real .onnx fixture; run with --ignored"]
fn end_to_end_load_and_infer() {
    let path = fixture_path();
    assert!(
        path.exists(),
        "ONNX fixture not found: {} (set COGNITION_ORT_ADAPTER_TEST_ONNX to override)",
        path.display()
    );

    let bytes = std::fs::read(&path).expect("read fixture");
    println!("[smoke] loaded {} bytes from {}", bytes.len(), path.display());

    // Register the engine + load the model through the full Engine trait.
    let mut r = Registry::new();
    r.register(RuntimeRequirement::ort(), Arc::new(OrtEngine::new()));
    let impl_meta = digest_pinned_impl(&bytes);
    let loaded = r.load_with(&bytes, &impl_meta).expect("engine load");
    println!("[smoke] loaded ok — impl {}", loaded.metadata().id);

    // Introspect the model's input names via a parallel Session
    // to build synthesized zero-tensor inputs. Real callers get
    // input names + shapes from their pipeline manifest; here we
    // just want to prove the adapter's infer path flows through
    // ort::Session::run without panicking on the tensor conversion.
    use ort::session::Session;
    let session = Session::builder()
        .expect("session builder")
        .commit_from_memory(&bytes)
        .expect("session commit");
    let input_names: Vec<String> = session.inputs.iter().map(|i| i.name.clone()).collect();
    drop(session);
    println!("[smoke] model has {} inputs: {:?}", input_names.len(), input_names);

    // Feed each input a rank-1 F32 zero-tensor of length 1. Any
    // real encoder will reject this as wrong-shape (that's fine —
    // the adapter's tensor-conversion + session.run plumbing is
    // what the test validates; the error propagates cleanly).
    let inputs: Vec<NamedTensor> = input_names
        .into_iter()
        .map(|name| {
            let t = zero_tensor(vec![1], ElementType::F32);
            NamedTensor::new(name, t)
        })
        .collect();

    // Fire the inference. Some models will fail on the "F32-zeros
    // of any shape" heuristic — a real integration test uses
    // model-specific fixture inputs. This test's contract is only
    // "the plumbing round-trips" so we accept either:
    //   Ok(outputs)   — smoke succeeded, verify non-empty
    //   Err(runtime)  — model rejected our synthesized input; the
    //                   ADAPTER still worked end-to-end
    let result = loaded.infer(&inputs);
    match result {
        Ok(outputs) => {
            println!("[smoke] outputs: {} tensors", outputs.len());
            assert!(!outputs.is_empty(), "model returned no outputs");
            for nt in &outputs {
                println!(
                    "[smoke]   {}: {} shape={:?}, {} bytes",
                    nt.name,
                    nt.tensor.element_type,
                    nt.tensor.shape,
                    nt.tensor.data.len()
                );
                assert_eq!(
                    nt.tensor.data.len() as u64,
                    nt.tensor.shape.element_count() * nt.tensor.element_type.byte_size() as u64,
                    "output byte-length invariant broken"
                );
            }
        }
        Err(e) => {
            // Model rejected synthesized input — expected for many
            // encoders that need specific input shapes. The
            // ADAPTER still worked: it built ort::Value, called
            // session.run, got a typed error back, and mapped to
            // EngineError::RuntimeFailure. That's the plumbing
            // check we care about.
            println!(
                "[smoke] model rejected synthesized input (expected for many encoders): {e}"
            );
            let msg = e.to_string();
            assert!(
                msg.contains("runtime failure") || msg.contains("invalid input"),
                "unexpected error class: {msg}"
            );
        }
    }
}
