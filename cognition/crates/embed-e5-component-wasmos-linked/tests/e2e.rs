// End-to-end integration test for the Path A wasmos-linked Embed-e5
// embedder.
//
// Loads target/wasm32-wasip1/release/embed-e5.composed.wasm — the FULL
// composed artifact (embed_e5_component + tokenizer_component +
// inference-provider-ort plugged via `wac plug`, see
// scripts/compose.sh). The composed component imports
// `host:onnx-runtime` + `wasi:*`; this embedder wires
// wasmos-runtime as the driver and hand-implements
// `host:onnx-runtime` natively via `wasmos-host-primitives`
// (the shared M12 host-primitives crate).
//
// The correctness gate is M12's five acceptance cases from
// docs/milestone-12-plan.md §5 — carried forward from the retired
// embed-e5-wasmos-host sibling e2e (which asserted the same against
// the plain semantic component):
//
//   1. (text, Query, None)                 -> cosine >= 0.9999 vs fixture
//   2. dim = 384
//   3. (text, Classification, None)        -> Err(Unsupported)
//   4. (text, Query, Some(128))            -> Err(InvalidInput)
//   5. determinism (byte-identical 2nd call)
//
// Wasmos-runtime is a transparent wrapper for this workload (the M9
// followup validated that on the M11 nomic composed path), so any drift
// beyond the source crate's tolerance envelope would flag a substantive
// regression on either the wasmos side or the M12 e5 pipeline.
//
// Also exercises `wasmos_runtime::boot::parse_manifest_from_wasm`
// against the composed artifact as the manifest-parse smoke test
// (§4, item 3 of docs/wasmos-integration-plan.md).
//
// Requires:
//   1. e5-small-v2 bundle at $E5_MODEL_DIR (default
//      /Users/zacharywhitley/git/cognition-models/e5-small-v2),
//      containing model.onnx + tokenizer.json.
//   2. embed-e5.composed.wasm at target/wasm32-wasip1/release/.
// Skips gracefully if either is missing (CI has neither before the
// Strategy 2 job fetches them).

use std::path::PathBuf;

use embed_e5_component_wasmos_linked::{
    cosine_similarity, parse_provider_manifest, run_embed, run_embed_raw, EmbedError, EmbedRequest,
    EmbedTask,
};

const REFERENCE_TEXT: &str = "The quick brown fox jumps over the lazy dog.";
const EXPECTED_DIM: usize = 384;
const COSINE_MIN: f32 = 0.9999;

fn model_dir() -> PathBuf {
    if let Ok(p) = std::env::var("E5_MODEL_DIR") {
        PathBuf::from(p)
    } else {
        PathBuf::from("/Users/zacharywhitley/git/cognition-models/e5-small-v2")
    }
}

fn component_wasm_path() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest.parent().unwrap().parent().unwrap();
    workspace_root.join("target/wasm32-wasip1/release/embed-e5.composed.wasm")
}

fn reference_fixture_path() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest.parent().unwrap().parent().unwrap();
    workspace_root.join("crates/embed-e5-component/tests/fixtures/reference_embedding.json")
}

#[derive(serde::Deserialize)]
struct ReferenceFixture {
    #[allow(dead_code)]
    model_id: String,
    text: String,
    #[allow(dead_code)]
    task: String,
    dim: usize,
    vector: Vec<f32>,
}

fn preflight_or_skip() -> Option<(PathBuf, PathBuf)> {
    let model_dir = model_dir();
    let component = component_wasm_path();
    let required = [
        model_dir.join("model.onnx"),
        model_dir.join("tokenizer.json"),
        component.clone(),
    ];
    for p in &required {
        if !p.exists() {
            println!(
                "SKIP: {} not present; skipping M12 embed-e5 wasmos-linked e2e",
                p.display()
            );
            return None;
        }
    }
    Some((model_dir, component))
}

#[test]
fn parse_manifest_finds_provider_manifest_custom_section() {
    let component = component_wasm_path();
    if !component.exists() {
        println!(
            "SKIP: {} not present; skipping manifest-parse smoke",
            component.display()
        );
        return;
    }
    let bytes = std::fs::read(&component).expect("read composed wasm");
    let manifest = parse_provider_manifest(&bytes)
        .expect("wasmos resolver should parse composed component's manifest");
    println!(
        "resolver parsed manifest: name='{}' provides={:?} requires={:?} priority={}",
        manifest.name, manifest.provides, manifest.requires, manifest.priority
    );
    // The composed artifact carries a manifest from one of its
    // plugged providers (see docs/wasmos-integration-plan.md §2).
    // Assert the name is non-empty so a future manifest-carrier
    // regression trips the test rather than silently no-oping.
    assert!(!manifest.name.is_empty(), "manifest name should be non-empty");
}

/// Cases 1, 2, 5 from plan §5: cosine, dim, determinism.
#[test]
fn embed_matches_sentence_transformers_reference_via_wasmos_composition() {
    let Some((model_dir, component)) = preflight_or_skip() else {
        return;
    };

    // Load the ground-truth vector before touching wasmtime.
    let fixture_path = reference_fixture_path();
    let raw = std::fs::read(&fixture_path)
        .expect("reference_embedding.json is committed; regenerate via the script");
    let fixture: ReferenceFixture = serde_json::from_slice(&raw).expect("fixture parse");
    assert_eq!(fixture.text, REFERENCE_TEXT);
    assert_eq!(fixture.dim, EXPECTED_DIM);
    assert_eq!(fixture.vector.len(), EXPECTED_DIM);

    let request = EmbedRequest {
        component_wasm: component,
        model_dir,
        text: REFERENCE_TEXT.to_string(),
        task: EmbedTask::Query,
        target_dim: None,
    };

    let result = run_embed(&request).expect("run_embed");
    println!(
        "wasmos-linked embed-e5 result: dim={}, inference {:.3}s",
        result.dim, result.inference_seconds
    );

    // Acceptance case 2: dim = 384.
    assert_eq!(
        result.dim, EXPECTED_DIM,
        "expected dim {EXPECTED_DIM}, got {}",
        result.dim
    );

    // Unit-norm sanity — the WIT contract guarantees L2-normalisation.
    let l2: f32 = result.vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!(
        (l2 - 1.0).abs() < 1e-4,
        "vector is not unit length: |v|={l2}"
    );

    // Acceptance case 1: cosine >= 0.9999 vs fixture.
    let cos = cosine_similarity(&result.vector, &fixture.vector);
    println!("cosine vs sentence-transformers reference: {cos:.9}");
    assert!(
        cos >= COSINE_MIN,
        "cosine {cos:.9} < {COSINE_MIN}; first-8 wasm output {:?}; \
         first-8 reference {:?}",
        &result.vector[..8],
        &fixture.vector[..8],
    );

    // Acceptance case 5: determinism gate — second call on the same
    // input must produce byte-identical output.
    let request2 = EmbedRequest {
        component_wasm: request.component_wasm.clone(),
        model_dir: request.model_dir.clone(),
        text: REFERENCE_TEXT.to_string(),
        task: EmbedTask::Query,
        target_dim: None,
    };
    let result2 = run_embed(&request2).expect("run_embed 2nd call");
    assert_eq!(
        result.vector, result2.vector,
        "second call was not byte-identical to first"
    );
}

/// Case 3 from plan §5: Classification is Unsupported at the boundary.
#[test]
fn classification_task_returns_unsupported() {
    let Some((model_dir, component)) = preflight_or_skip() else {
        return;
    };
    let request = EmbedRequest {
        component_wasm: component,
        model_dir,
        text: REFERENCE_TEXT.to_string(),
        task: EmbedTask::Classification,
        target_dim: None,
    };
    let (result, _) = run_embed_raw(&request).expect("run_embed_raw");
    match result {
        Err(EmbedError::Unsupported(msg)) => {
            assert!(
                msg.contains("classification"),
                "Unsupported should mention 'classification'; got: {msg}"
            );
        }
        other => panic!(
            "expected Err(Unsupported) for Classification; got {other:?}"
        ),
    }
}

/// Case 4 from plan §5: Some(128) is InvalidInput (e5 is not matryoshka).
#[test]
fn non_384_target_dim_returns_invalid_input() {
    let Some((model_dir, component)) = preflight_or_skip() else {
        return;
    };
    let request = EmbedRequest {
        component_wasm: component,
        model_dir,
        text: REFERENCE_TEXT.to_string(),
        task: EmbedTask::Query,
        target_dim: Some(128),
    };
    let (result, _) = run_embed_raw(&request).expect("run_embed_raw");
    match result {
        Err(EmbedError::InvalidInput(msg)) => {
            assert!(
                msg.contains("384"),
                "InvalidInput should mention the fixed dim 384; got: {msg}"
            );
        }
        other => panic!(
            "expected Err(InvalidInput) for target-dim 128; got {other:?}"
        ),
    }
}
