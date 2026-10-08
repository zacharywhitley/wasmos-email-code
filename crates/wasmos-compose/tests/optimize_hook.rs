//! End-to-end: compose + optimize hook.
//!
//! Confirms the `WASMOS_COMPOSE_OPTIMIZE` env var dynamically swaps
//! the composer between pass-through and optimized output, with the
//! same plan+blobs on both calls. The hook is a no-op when the var
//! is unset (default behavior) and runs the pipeline when set.
//!
//! Serial-only: the two cases flip a process-global env var, so this
//! file runs its two cases in sequence inside one `#[test]` to avoid
//! racing against itself under cargo's default parallel test runner.

use std::collections::HashMap;

use serde_json;
use wasmos_compose::{
    compose, ComponentSpec, DeterminismMode, LinkageMode, PlanV1, Policy, ResourceLimits,
};

fn sha256(bytes: &[u8]) -> Vec<u8> {
    use sha2::Digest as _;
    let mut h = sha2::Sha256::new();
    h.update(bytes);
    h.finalize().to_vec()
}

fn tiny_component() -> Vec<u8> {
    wat::parse_str("(component)").expect("valid empty component")
}

fn one_component_plan(digest: Vec<u8>) -> PlanV1 {
    PlanV1 {
        version: "1".into(),
        root: "root".into(),
        components: vec![ComponentSpec {
            id: "root".into(),
            digest,
            source: None,
        }],
        bindings: vec![],
        secrets: vec![],
        policy: Policy {
            determinism: DeterminismMode::Strict,
            capabilities: vec![],
            tenant: None,
            limits: ResourceLimits::default(),
        },
        linkage: LinkageMode::Static,
        explicit_exports: vec![],
    }
}

#[test]
fn env_toggle_dynamically_controls_optimize_hook() {
    let bytes = tiny_component();
    let digest = sha256(&bytes);
    let plan = one_component_plan(digest.clone());
    let mut blobs: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
    blobs.insert(digest, bytes);

    // Baseline: no env var → pass-through.
    std::env::remove_var("WASMOS_COMPOSE_OPTIMIZE");
    let baseline = compose(&plan, &blobs).expect("baseline compose");
    assert!(
        wasmparser::Parser::is_component(&baseline.bytes),
        "baseline must be a component",
    );
    assert_eq!(baseline.size, baseline.bytes.len() as u64);
    assert_eq!(baseline.digest, sha256(&baseline.bytes));

    // Baseline carries NO report.
    assert!(baseline.report.is_none(), "baseline must have no report");

    // Toggle ON: hook runs; output must still be a valid component.
    // Size is monotone (hook's safety-net), so <= baseline.
    std::env::set_var("WASMOS_COMPOSE_OPTIMIZE", "O2");
    let optimized = compose(&plan, &blobs).expect("optimized compose");
    assert!(
        wasmparser::Parser::is_component(&optimized.bytes),
        "optimized must still be a component",
    );
    assert!(
        optimized.bytes.len() <= baseline.bytes.len(),
        "optimizer grew output: {} > {}",
        optimized.bytes.len(),
        baseline.bytes.len(),
    );
    // Digest + size recomputed against the optimizer's output.
    assert_eq!(optimized.size, optimized.bytes.len() as u64);
    assert_eq!(optimized.digest, sha256(&optimized.bytes));

    // Report present + well-shaped.
    let report = optimized
        .report
        .as_ref()
        .expect("optimized compose must carry a report");
    assert_eq!(report.level, "-O2");
    assert_eq!(report.size_before as usize, baseline.bytes.len());
    assert_eq!(report.size_after as usize, optimized.bytes.len());
    // Render is non-empty (even on a trivial component it has the
    // header line).
    let rendered = report.render();
    assert!(rendered.contains("wasmos-compose: optimize -O2"));
    // JSON round-trips.
    let json = report.to_json_pretty();
    let parsed: serde_json::Value = serde_json::from_str(&json).expect("report is valid JSON");
    assert_eq!(parsed["level"], "-O2");

    // Explicit off: back to baseline shape.
    std::env::set_var("WASMOS_COMPOSE_OPTIMIZE", "off");
    let back = compose(&plan, &blobs).expect("off compose");
    assert_eq!(back.bytes, baseline.bytes);
    assert!(back.report.is_none());

    std::env::remove_var("WASMOS_COMPOSE_OPTIMIZE");
}
