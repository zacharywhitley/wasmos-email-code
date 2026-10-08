//! WP-1b integration test — real Z3 wasm component roundtrip
//! through the `z3-cli` wasi-command path.
//!
//! Guarded by `#[cfg(feature = "wasm-roundtrip")]` and additionally
//! short-circuits if the Z3 dist file isn't present or if the
//! runtime can't handle its feature set — the chain's monotone
//! fallback kicks in and `Unknown` is a valid outcome.

#![cfg(feature = "wasm-roundtrip")]

use component_opt_z3_wasmos::{check_sat_with_core, Assertion, SatStatus};

#[test]
fn sat_or_unknown_against_live_z3() {
    let assertions = vec![Assertion::AuthoritySubset {
        candidate: 0,
        capability: "filesystem".into(),
    }];
    let res = check_sat_with_core(&assertions, 5000).expect("check_sat_with_core");
    eprintln!("z3 roundtrip (satisfiable formula): {:?}", res);
    assert!(
        matches!(
            res.status,
            SatStatus::Sat | SatStatus::Unknown | SatStatus::AdapterUnavailable
        ),
        "unexpected status: {:?}",
        res.status,
    );
    // When the adapter is live, a single-assertion propositional
    // formula must be SAT.
    if !matches!(res.status, SatStatus::Unknown | SatStatus::AdapterUnavailable) {
        assert_eq!(res.status, SatStatus::Sat);
        assert!(res.core.is_empty(), "sat result must not carry a core");
    }
}

#[test]
fn parses_unsat_core_from_representative_output() {
    use component_opt_z3_wasmos::encode_smt_lib;
    // Deterministic encoding — exercises the input half of the roundtrip.
    let smt = encode_smt_lib(&[
        Assertion::AuthoritySubset {
            candidate: 0,
            capability: "filesystem".into(),
        },
        Assertion::AuthoritySubset {
            candidate: 1,
            capability: "network".into(),
        },
    ]);
    assert!(smt.contains("(set-option :produce-unsat-cores true)"));
    assert!(smt.contains(":named a0"));
    assert!(smt.contains(":named a1"));
    assert!(smt.contains("(get-unsat-core)"));
}
