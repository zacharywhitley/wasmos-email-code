// End-to-end integration test for the Path A wasmos-linked Embed
// embedder.
//
// Loads target/wasm32-wasip1/release/embed.composed.wasm — the FULL
// composed artifact (embed_component + tokenizer_component +
// inference-provider-ort plugged via `wac plug`, see
// scripts/compose.sh). The composed component imports
// `host:onnx-runtime` + `wasi:*`; this embedder wires
// wasmos-runtime as the driver and hand-implements
// `host:onnx-runtime` natively via `ort`.
//
// The correctness gate per docs/wasmos-integration-plan.md §4 —
// carried forward from the retired embed-wasmos-host sibling — is
// cosine ≥ 0.9999 vs. the fixed reference embedding (produced by
// `crates/embed-component/scripts/compute_embed_reference.py` and
// committed at `crates/embed-component/tests/fixtures/
// reference_embedding.json`). Wasmos-runtime is a transparent
// wrapper (M9 followup), so any drift beyond the source crate's
// tolerance envelope would flag a substantive regression.
//
// Also exercises `wasmos_runtime::boot::parse_manifest_from_wasm`
// against the composed artifact as the manifest-parse smoke test
// (§4, item 3). The composed component carries a
// `wasmos-provider-manifest` custom section per docs/wasmos-
// integration-plan.md §2.
//
// Requires:
//   1. nomic-embed-text-v1.5 bundle at $NOMIC_MODEL_DIR (default
//      /Users/zacharywhitley/git/cognition-models/nomic-embed-text-v1.5),
//      containing model.onnx + tokenizer.json.
//   2. embed.composed.wasm at target/wasm32-wasip1/release/.
// Skips gracefully if either is missing (CI has neither).

use std::path::PathBuf;

use embed_component_wasmos_linked::{
    cosine_similarity, parse_provider_manifest, run_embed, EmbedRequest, EmbedTask,
};

const REFERENCE_TEXT: &str = "The quick brown fox jumps over the lazy dog.";
const EXPECTED_DIM: usize = 768;
const COSINE_MIN: f32 = 0.9999;

fn model_dir() -> PathBuf {
    if let Ok(p) = std::env::var("NOMIC_MODEL_DIR") {
        PathBuf::from(p)
    } else {
        PathBuf::from("/Users/zacharywhitley/git/cognition-models/nomic-embed-text-v1.5")
    }
}

fn component_wasm_path() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest.parent().unwrap().parent().unwrap();
    workspace_root.join("target/wasm32-wasip1/release/embed.composed.wasm")
}

fn reference_fixture_path() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest.parent().unwrap().parent().unwrap();
    workspace_root.join("crates/embed-component/tests/fixtures/reference_embedding.json")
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

fn skip_if_missing(paths: &[PathBuf]) -> bool {
    for p in paths {
        if !p.exists() {
            println!(
                "SKIP: {} not present; skipping end-to-end embed test",
                p.display()
            );
            return true;
        }
    }
    false
}

#[test]
fn parse_manifest_finds_provider_manifest_custom_section() {
    let component = component_wasm_path();
    if skip_if_missing(&[component.clone()]) {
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

#[test]
fn embed_matches_sentence_transformers_reference_via_wasmos_composition() {
    let model_dir = model_dir();
    let component = component_wasm_path();
    let required = [
        model_dir.join("model.onnx"),
        model_dir.join("tokenizer.json"),
        component.clone(),
    ];
    if skip_if_missing(&required) {
        return;
    }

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
        task: EmbedTask::Document,
        target_dim: None,
    };

    let result = run_embed(&request).expect("run_embed");
    println!(
        "wasmos-linked embed result: dim={}, inference {:.3}s",
        result.dim, result.inference_seconds
    );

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

    let cos = cosine_similarity(&result.vector, &fixture.vector);
    println!("cosine vs sentence-transformers reference: {cos:.9}");
    assert!(
        cos >= COSINE_MIN,
        "cosine {cos:.9} < {COSINE_MIN}; first-8 wasm output {:?}; \
         first-8 reference {:?}",
        &result.vector[..8],
        &fixture.vector[..8],
    );

    // Determinism gate: second call on the same input must produce
    // byte-identical output. Same shape as Inflect's MD5-exact test.
    let request2 = EmbedRequest {
        component_wasm: request.component_wasm.clone(),
        model_dir: request.model_dir.clone(),
        text: REFERENCE_TEXT.to_string(),
        task: EmbedTask::Document,
        target_dim: None,
    };
    let result2 = run_embed(&request2).expect("run_embed 2nd call");
    assert_eq!(
        result.vector, result2.vector,
        "second call was not byte-identical to first"
    );
}

#[test]
fn matryoshka_truncate_shrinks_dim_and_stays_unit_norm() {
    // Ported from the retired embed-component-wasmos-host/tests/e2e.rs
    // during the Q3 dep-discipline revisit so target_dim truncation
    // coverage stays in the workspace after the -host variant retires.
    let model_dir = model_dir();
    let component = component_wasm_path();
    let required = [
        model_dir.join("model.onnx"),
        model_dir.join("tokenizer.json"),
        component.clone(),
    ];
    if skip_if_missing(&required) {
        return;
    }
    let request = EmbedRequest {
        component_wasm: component,
        model_dir,
        text: REFERENCE_TEXT.to_string(),
        task: EmbedTask::Document,
        target_dim: Some(128),
    };
    let result = run_embed(&request).expect("run_embed");
    assert_eq!(result.dim, 128, "expected matryoshka-truncated dim 128");
    let l2: f32 = result.vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!(
        (l2 - 1.0).abs() < 1e-4,
        "matryoshka vector is not unit length: |v|={l2}"
    );
}
