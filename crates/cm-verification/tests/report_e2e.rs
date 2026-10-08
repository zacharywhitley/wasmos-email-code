//! Evidence-bundle end-to-end test.
//!
//! Loads the resource-lifecycle manifest, builds a report, and
//! round-trips through serde. Separate from fv1_e2e.rs because the
//! `cm check` CLI path writes a report to disk and asserting on the
//! file is noisy; a direct `build` call keeps the test focused.

use std::path::PathBuf;

use cm_verification::{manifest, report, VerificationStatus};

fn verification_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("verification")
        .join("component-model")
}

#[test]
fn report_build_covers_resource_lifecycle_manifest() {
    let root = verification_root();
    let m = manifest::load(&root, &root.join("manifests/resource-lifecycle.yaml"))
        .expect("manifest loads");

    let status = VerificationStatus::PassedBounded {
        states_explored: 213,
    };
    let r = report::build(&m, &root, "small", status, vec![]);

    assert_eq!(r.contract, "cm.resource-lifecycle");
    assert_eq!(r.configuration, "small");
    assert!(matches!(
        r.status,
        VerificationStatus::PassedBounded {
            states_explored: 213
        }
    ));
    // Hashes must be non-trivial (we read a real file).
    assert!(r.provenance.model_hash.starts_with("blake3:"));
    assert_ne!(r.provenance.model_hash, "blake3:unavailable");
    assert_eq!(
        r.assumptions,
        vec![
            "finite-resource-universe".to_string(),
            "bounded-generation-no-wrap".to_string(),
            "one-table-per-instance-per-rep".to_string(),
            "no-destructor-side-effects".to_string(),
            "stable-instance-owner".to_string(),
        ]
    );

    // Round-trip through JSON.
    let json = serde_json::to_string_pretty(&r).unwrap();
    let back: report::VerificationReport = serde_json::from_str(&json).unwrap();
    assert_eq!(back.contract, r.contract);

    // Summary is non-empty and names the status.
    let summary = report::render_summary(&r);
    assert!(summary.contains("cm.resource-lifecycle"));
    assert!(summary.contains("passed_bounded"));
}

#[test]
fn report_distinguishes_mismatch_status() {
    let root = verification_root();
    let m = manifest::load(&root, &root.join("manifests/resource-lifecycle.yaml"))
        .expect("manifest loads");

    let status = VerificationStatus::ImplementationMismatch {
        step_index: 3,
        model_expectation: "StaleHandle".to_string(),
        actual: "Succeeded".to_string(),
    };
    let r = report::build(&m, &root, "small", status, vec![]);
    let summary = report::render_summary(&r);
    assert!(summary.contains("implementation_mismatch"));
}
