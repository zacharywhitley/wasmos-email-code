//! Verify that `component-opt`'s `VerificationContract` metadata
//! round-trips through `cm_verification::ir_equivalence::snapshot`
//! and that at least one representative pass actually populates it.
//!
//! If this test fails after a `component-opt` refactor, either the
//! snapshot mapping in `ir_equivalence::snapshot` needs updating OR
//! the pass's contract shape changed — the test deliberately pins
//! the exact fields so drift is loud.

use cm_verification::ir_equivalence::{snapshot, PassContract};
use component_opt::{passes::dead_port::DeadPortElim, Pass};

#[test]
fn dead_port_elim_contract_round_trips() {
    let pass = DeadPortElim;
    let c = pass.verification_contract();
    let s: PassContract = snapshot(&c);

    assert_eq!(s.pass_id, "dead-port-elim");
    assert_eq!(s.version, 1);
    assert_eq!(
        s.semantic_domains,
        vec!["structural".to_string(), "linking".to_string()]
    );
    assert!(s
        .preserved_properties
        .iter()
        .any(|p| p == "cm.component-instantiation:NoPartialPublish"));
    assert_eq!(s.verification_strategy, "structural");
}

#[test]
fn pass_contract_serializes_to_stable_json() {
    let pass = DeadPortElim;
    let s = snapshot(&pass.verification_contract());
    let json = serde_json::to_string_pretty(&s).unwrap();
    // Spot-check: the JSON must name the pass_id so evidence
    // bundles are grep-friendly.
    assert!(json.contains("\"pass_id\": \"dead-port-elim\""), "{json}");
    assert!(json.contains("\"verification_strategy\""));
}
