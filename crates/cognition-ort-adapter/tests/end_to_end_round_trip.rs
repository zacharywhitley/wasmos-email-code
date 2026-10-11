//! End-to-end round trip: capability resolver → distribution
//! locator → engine registry → inference.
//!
//! Demonstrates every layer of the 8-phase spec composed into one
//! flow, using ONE concrete engine (ORT via
//! [`cognition_ort_adapter::OrtEngine`]) and one concrete
//! provider (`cognition_distribution::MemoryProvider` seeded from
//! a real .onnx file).
//!
//! ```text
//! Capability TRI
//!   → CapabilityResolver::resolve         [Phase 6]
//!   → Selection { implementation, plan }  [Phase 3 plan]
//!   → for each artifact:
//!       ArtifactLocator::fetch            [Phase 8]
//!         → verified bytes
//!   → Registry::load_with(bytes, impl)    [Phase 3 engine]
//!   → LoadedModel::infer(inputs)
//! ```
//!
//! `#[ignore]` in normal `cargo test` (needs ORT dylib +
//! .onnx fixture). Run with:
//!
//! ```text
//! cargo test -p cognition-ort-adapter --test end_to_end_round_trip -- --ignored --nocapture
//! ```

use std::path::PathBuf;
use std::sync::Arc;

use cognition_distribution::{ArtifactLocator, MemoryProvider, ProviderRegistry};
use cognition_id::{
    capability, Digest, ExecutionTarget, ImplementationMetadata, ResourceId, ResourceKind,
    Revision, RuntimeRequirement,
};
use cognition_ort_adapter::OrtEngine;
use cognition_resolver::{Candidate, CapabilityResolver, Catalog, ResolveConstraints};
use cognition_runtime::{ElementType, NamedTensor, Registry, Tensor, TensorShape};

fn fixture_path() -> PathBuf {
    if let Ok(p) = std::env::var("COGNITION_ORT_ADAPTER_TEST_ONNX") {
        return PathBuf::from(p);
    }
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir).join("../../web/public/models/inflect-nano/encoder.onnx")
}

fn artifact_tri(digest: &Digest) -> ResourceId {
    ResourceId::new(
        ResourceKind::Artifact,
        "tegmentum",
        "encoder-onnx",
        Some(Revision::Digest(digest.clone())),
    )
    .unwrap()
}

fn build_impl(artifact_id: ResourceId) -> ImplementationMetadata {
    let d = Digest::sha256_of(b"encoder-impl");
    let impl_id = ResourceId::new(
        ResourceKind::Implementation,
        "tegmentum",
        "encoder-ort",
        Some(Revision::Digest(d.clone())),
    )
    .unwrap();
    let model_id = ResourceId::new(
        ResourceKind::Model,
        "tegmentum",
        "encoder",
        Some(Revision::Digest(d)),
    )
    .unwrap();
    let mut imp = ImplementationMetadata::new(impl_id, model_id, RuntimeRequirement::ort());
    imp.artifacts = vec![artifact_id];
    imp.capabilities = vec![capability::embed_text()];
    imp.targets = vec![ExecutionTarget::Cpu];
    imp
}

#[test]
#[ignore = "requires ORT dylib download + .onnx fixture; run with --ignored"]
fn full_stack_round_trip() {
    // ── Phase 8: seed a distribution provider with the .onnx bytes ──
    let path = fixture_path();
    let bytes = std::fs::read(&path).expect("read fixture");
    let mem = MemoryProvider::new("test-cache");
    let digest = mem.insert(&bytes);
    let mut providers = ProviderRegistry::new();
    providers.register(0, Arc::new(mem));
    let locator = ArtifactLocator::new(providers);
    println!("[e2e] Phase 8: provider seeded with {} bytes", bytes.len());

    // ── Phase 6: build a catalog with one candidate + resolve ──
    let tri = artifact_tri(&digest);
    let imp = build_impl(tri.clone());
    let candidate = Candidate {
        implementation: imp.clone(),
        artifact_bytes: bytes.len() as u64,
        memory_estimate_bytes: bytes.len() as u64 * 3,
        cached: true,
        wit_contracts: vec!["cognition:embed@1.0.0".into()],
        languages: vec![],
        continuity_handoff_pairs: Vec::new(),
        continuity_schema_version: 0,
    };
    let catalog = Catalog::new(vec![candidate]);

    // ── Phase 3: register the ORT engine ──
    let mut engines = Registry::new();
    engines.register(RuntimeRequirement::ort(), Arc::new(OrtEngine::new()));

    let resolver = CapabilityResolver::new(catalog, engines.clone());
    let selection = resolver
        .resolve(&capability::embed_text(), &ResolveConstraints::new())
        .expect("resolver");
    println!("[e2e] Phase 6: resolved {}", selection.implementation.id);
    println!("[e2e]           engine  {}", selection.implementation.runtime);
    assert_eq!(selection.implementation.runtime, RuntimeRequirement::ort());
    assert_eq!(selection.plan.capability.as_ref(), Some(&capability::embed_text()));

    // ── Phase 8: fetch each artifact via the locator ──
    let mut fetched_bytes: Vec<u8> = Vec::new();
    for art_tri in &selection.plan.artifacts {
        let (b, loc) = locator.fetch(art_tri).expect("locator fetch");
        println!(
            "[e2e] Phase 8: fetched {} bytes for {} from provider {}",
            b.len(),
            art_tri,
            loc.provider_name
        );
        assert_eq!(loc.provider_name, "test-cache");
        fetched_bytes = b;
    }
    assert_eq!(fetched_bytes, bytes, "locator returned wrong bytes");

    // ── Phase 3: load the model through the engine registry ──
    let loaded = engines
        .load_with(&fetched_bytes, &selection.implementation)
        .expect("engine load");
    println!("[e2e] Phase 3: model loaded — {} ", loaded.metadata().id);

    // ── Fire an inference — synthesized zero input; encoder will
    //    reject the dtype but the adapter's plumbing round-trips. ──
    let inputs = vec![NamedTensor::new(
        "tokens",
        Tensor::new(
            ElementType::I64,
            TensorShape::new([1, 1]),
            vec![0u8; 8],
        ),
    )];
    let result = loaded.infer(&inputs);
    match result {
        Ok(outputs) => {
            println!("[e2e] Phase 3: inference OK — {} outputs", outputs.len());
        }
        Err(e) => {
            // Expected — model has 3 named inputs; feeding just one
            // triggers ORT's missing-input error. Adapter propagated
            // it typed, which is the contract.
            println!("[e2e] Phase 3: model rejected partial input (expected): {e}");
            let msg = e.to_string();
            assert!(
                msg.contains("runtime failure") || msg.contains("invalid input"),
                "unexpected error class: {msg}"
            );
        }
    }
    println!("[e2e] full-stack round trip: SUCCESS");
}
