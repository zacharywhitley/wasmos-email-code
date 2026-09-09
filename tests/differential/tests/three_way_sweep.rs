//! Phase 6.8.c Session 2 — three-way parity sweep across the full
//! `M4_EXECUTION_FIXTURES` set.
//!
//! Companion to `tests/three_way.rs` (which is a focused smoke on
//! `scalar-add` only). This file iterates the whole M4 fixture
//! table through [`execute_parity_three_way`] and classifies the
//! results with an eye on **expected asymmetric patterns**:
//!
//!   * **Full three-way `AgreedResults`** — the ideal case; scalar
//!     fixtures + any aggregate the wasmcm-portable path has grown
//!     up to.
//!   * **Full three-way `AgreedError`** — every side rejected (e.g.
//!     a fixture that wasmtime itself refuses to instantiate).
//!   * **`oracle == wasmos, wasmcm diverges`** — expected pattern
//!     for the aggregate fixtures today: the wasmos-backed provider
//!     delegates to wasmtime v48 (same runtime the oracle uses) so
//!     it handles aggregate lift/lower; the wasmcm-portable runtime
//!     currently returns `Unsupported` for aggregate signatures
//!     (`call_scalar_export` scope note). Recorded but not a hard
//!     failure — this is the "wasmos abstraction gets us aggregate
//!     handling for free" evidence.
//!   * **Any other disagreement** — real regression; fail loudly
//!     with the full three-way verdict for triage.
//!
//! The sweep is intentionally strict on the wasmos side: `oracle ==
//! wasmcm, wasmos diverges` fails, because the wasmos-backed path
//! today runs against the same wasmtime the oracle does — divergence
//! would mean the wasmos abstraction introduced a bug. Only
//! `wasmcm-portable` gets a documented pass on aggregates.

#![cfg(feature = "wasmos-backed")]

use std::path::PathBuf;

use wasmcm_differential::{
    execute_parity_three_way, oracle::WitValue, TripleParityVerdict, M4_EXECUTION_FIXTURES,
};

fn fixture_path(name: &str) -> PathBuf {
    // Mirrors `fixture_component_path` inside src/lib.rs: fixtures
    // live at <workspace>/tests/fixtures/<name>/component.wasm.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("differential crate has a parent (`tests/`)")
        .join("fixtures")
        .join(name)
        .join("component.wasm")
}

/// Classification of a single three-way verdict.
#[derive(Debug)]
enum ThreeWayClass {
    /// All three sides bit-exact-agreed on the result vector.
    FullAgreed,
    /// All three sides errored (may differ per taxonomy).
    FullAgreedError,
    /// Oracle == wasmos on Ok, wasmcm errored. Expected pattern
    /// for aggregate fixtures today.
    WasmcmOnlyDivergence { wasmcm_msg: String },
    /// Real regression — surface the full verdict.
    UnexpectedDisagreement(String),
}

fn classify(fixture: &str, export: &str, v: TripleParityVerdict) -> ThreeWayClass {
    match v {
        TripleParityVerdict::AgreedResults { .. } => ThreeWayClass::FullAgreed,
        TripleParityVerdict::AgreedError { .. } => ThreeWayClass::FullAgreedError,
        TripleParityVerdict::Disagreed {
            oracle,
            wasmcm,
            wasmos,
        } => {
            match (&oracle, &wasmos, &wasmcm) {
                // The one acceptable partial: oracle == wasmos on Ok,
                // wasmcm errored. This is the wasmcm-portable
                // aggregate-Unsupported gap.
                (Ok(o), Ok(m), Err(w)) if bit_equal(o, m) => {
                    ThreeWayClass::WasmcmOnlyDivergence { wasmcm_msg: w.clone() }
                }
                _ => ThreeWayClass::UnexpectedDisagreement(format!(
                    "{fixture}::{export}\n  oracle: {oracle:?}\n  wasmcm: {wasmcm:?}\n  wasmos: {wasmos:?}"
                )),
            }
        }
    }
}

fn bit_equal(a: &[WitValue], b: &[WitValue]) -> bool {
    // WitValue doesn't derive PartialEq; hand-compare via string
    // representation. Sufficient for the sweep's needs — the tighter
    // wit_lists_equal helper lives inside the differential crate as
    // pub(crate).
    format!("{a:?}") == format!("{b:?}")
}

#[test]
fn all_m4_fixtures_three_way_sweep() {
    let mut full_agreed = 0_usize;
    let mut full_agreed_error = 0_usize;
    let mut wasmcm_only_diverges: Vec<String> = Vec::new();
    let mut unexpected: Vec<String> = Vec::new();

    for fix in M4_EXECUTION_FIXTURES {
        let path = fixture_path(fix.fixture);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                unexpected.push(format!(
                    "fixture read failed for {fixture}::{export} at {p}: {e}",
                    fixture = fix.fixture,
                    export = fix.export,
                    p = path.display(),
                ));
                continue;
            }
        };
        let args = (fix.args)();
        let verdict = execute_parity_three_way(&bytes, fix.export, &args);
        match classify(fix.fixture, fix.export, verdict) {
            ThreeWayClass::FullAgreed => full_agreed += 1,
            ThreeWayClass::FullAgreedError => full_agreed_error += 1,
            ThreeWayClass::WasmcmOnlyDivergence { wasmcm_msg } => {
                wasmcm_only_diverges.push(format!(
                    "{fixture}::{export} — oracle == wasmos, wasmcm: {msg}",
                    fixture = fix.fixture,
                    export = fix.export,
                    msg = wasmcm_msg,
                ));
            }
            ThreeWayClass::UnexpectedDisagreement(rendered) => {
                unexpected.push(rendered);
            }
        }
    }

    // Emit summary — visible with `cargo test -- --nocapture`.
    eprintln!(
        "\n=== Phase 6.8.c three-way M4 sweep ===\n\
         full three-way agreed  : {full_agreed}\n\
         full three-way agreed-err: {full_agreed_error}\n\
         wasmcm-only divergence   : {} (expected — aggregate/Unsupported pattern)\n\
         unexpected disagreement  : {} (would fail)\n",
        wasmcm_only_diverges.len(),
        unexpected.len(),
    );
    if !wasmcm_only_diverges.is_empty() {
        eprintln!("--- wasmcm-only divergences (expected) ---");
        for line in &wasmcm_only_diverges {
            eprintln!("  {line}");
        }
    }

    // Assertion policy:
    //   * unexpected disagreements → fail loudly with details
    //   * wasmcm-only divergences → recorded but do NOT fail (the
    //     wasmcm-portable path is what needs to catch up, not the
    //     wasmos abstraction)
    //   * a positive wasmos-agreed-with-oracle count is required so
    //     an accidental broken wasmos path doesn't silently pass
    //     as all-diverged.
    assert!(
        unexpected.is_empty(),
        "three-way sweep — {n} unexpected disagreement(s):\n\n{joined}",
        n = unexpected.len(),
        joined = unexpected.join("\n\n"),
    );
    assert!(
        full_agreed >= 3,
        "expected at least 3 full-three-way-agreements (scalar-add + friends); \
         got {full_agreed} — is the wasmos-backed path silently broken?",
    );
}
