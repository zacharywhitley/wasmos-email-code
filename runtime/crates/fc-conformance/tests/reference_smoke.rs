//! Smoke test — prove that `load_fixtures` + `run_suite` + the diff
//! engine agree on a hand-authored `<name>.expected.toml`.
//!
//! The mock `ConformanceRuntime` here returns a hardcoded Allow with
//! `trusted_signature_count = 1` and `verified_signature_count = 1`,
//! matching the fixture at
//! `spec/conformance/fixtures/verify/allow.expected.toml`.
//!
//! The smoke test copies `verify/allow.{fc,expected.toml}` into a
//! scratch directory and runs the mock only against that one fixture,
//! so it does not depend on the size or shape of the shipped fixture
//! corpus. Corpus-wide validation is the reference-runtime
//! integration test's job (fc-runtime-wasmtime driving every
//! fixture) — this test only exercises the harness.

use std::fs;
use std::path::{Path, PathBuf};

use fc_conformance::{
    load_fixtures, run_suite, ConformanceOutcome, ConformanceRuntime, OutcomeKind,
    SignatureObservation, TrustStoreSnapshot,
};

fn allow_signature() -> SignatureObservation {
    SignatureObservation {
        algorithm: "EdDSA".to_string(),
        principal_type: "did:web".to_string(),
        principal_value: "signer.verify.example.com".to_string(),
        verified: true,
        trusted: true,
    }
}

/// The mock runtime we drive against `verify/allow.fc`. It ignores
/// the envelope bytes and always returns the same [`Allow`] outcome
/// the fixture asserts.
struct AllowRuntime;

impl ConformanceRuntime for AllowRuntime {
    fn verify(
        &self,
        _envelope: &[u8],
        _now: i64,
        _trust_store: &TrustStoreSnapshot,
    ) -> ConformanceOutcome {
        ConformanceOutcome {
            outcome: OutcomeKind::Verification {
                decision: "Allow".to_string(),
                trusted_signature_count: 1,
                verified_signature_count: 1,
            },
            signatures: vec![allow_signature()],
            grants: vec![],
            produced_attributes: vec![],

            explanations: vec![],
            delegations: vec![],
        }
    }
}

/// Locate the workspace-root-relative `spec/conformance/fixtures/`
/// directory. The test is invoked with a CWD of the crate root
/// (`runtime/crates/fc-conformance/`), so we hop up three levels.
fn fixtures_dir() -> PathBuf {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    Path::new(manifest_dir)
        .join("..")
        .join("..")
        .join("..")
        .join("spec")
        .join("conformance")
        .join("fixtures")
}

/// Copy `verify/allow.{fc,expected.toml}` into a scratch directory
/// and return the scratch root. This isolates the smoke tests from
/// the full shipped fixture corpus.
fn scratch_allow_only(tag: &str) -> PathBuf {
    let scratch = std::env::temp_dir().join(format!(
        "fc-conformance-smoke-{}-{}",
        tag,
        std::process::id()
    ));
    let dst_cat = scratch.join("verify");
    fs::create_dir_all(&dst_cat).expect("mkdir scratch verify");
    let src_cat = fixtures_dir().join("verify");
    for name in ["allow.fc", "allow.expected.toml"] {
        fs::copy(src_cat.join(name), dst_cat.join(name))
            .unwrap_or_else(|e| panic!("copy {name}: {e}"));
    }
    scratch
}

#[test]
fn loader_finds_the_verify_allow_fixture() {
    let fixtures = load_fixtures(&fixtures_dir()).expect("load_fixtures failed");
    let allow = fixtures
        .iter()
        .find(|f| f.category == "verify" && f.name == "allow")
        .expect("verify/allow fixture missing from the smoke fixture pack");
    assert!(!allow.envelope.is_empty(), "envelope bytes empty");
    assert!(
        allow.expected.verification.is_some(),
        "expected TOML did not deserialise a [verification] block"
    );
    // Default category snapshot: an Ed25519 signer keyed on the
    // `verify` seed byte 0x01.
    assert_eq!(allow.trust_store.entries().len(), 1);
}

#[test]
fn mock_runtime_passes_the_smoke_fixture() {
    let runtime = AllowRuntime;
    let scratch = scratch_allow_only("pass");
    let report = run_suite(&runtime, &scratch);
    assert!(
        report.all_passed(),
        "expected the smoke fixture to pass, but the runner reported failures: {:?}",
        report.failed
    );
    assert!(
        report
            .passed
            .iter()
            .any(|name| name == "verify/allow"),
        "verify/allow missing from the passed list: {:?}",
        report.passed
    );
}

#[test]
fn mismatched_decision_reports_a_failing_diff() {
    // A runtime that returns Deny should be flagged against a
    // fixture that expects Allow — the diff line names the
    // `verification.decision` field.
    struct DenyRuntime;
    impl ConformanceRuntime for DenyRuntime {
        fn verify(
            &self,
            _envelope: &[u8],
            _now: i64,
            _trust_store: &TrustStoreSnapshot,
        ) -> ConformanceOutcome {
            ConformanceOutcome {
                outcome: OutcomeKind::Verification {
                    decision: "Deny".to_string(),
                    trusted_signature_count: 1,
                    verified_signature_count: 1,
                },
                signatures: vec![],
                grants: vec![],
                produced_attributes: vec![],

                explanations: vec![],
                delegations: vec![],
            }
        }
    }
    let scratch = scratch_allow_only("deny");
    let report = run_suite(&DenyRuntime, &scratch);
    assert!(!report.all_passed());
    let (_, diff) = report
        .failed
        .iter()
        .find(|(name, _)| name == "verify/allow")
        .expect("verify/allow expected in the failed set");
    assert!(
        diff.contains("verification.decision"),
        "diff did not name verification.decision field: {diff}"
    );
}
