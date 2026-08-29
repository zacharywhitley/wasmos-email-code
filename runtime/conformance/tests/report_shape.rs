//! Report-shape smoke tests — no adapter dependency.
//!
//! These prove the [`ConformanceReport`] structure works
//! independently of any Runtime implementation, so a report-consuming
//! CI script can be written and tested without needing an adapter
//! to run against.

use std::borrow::Cow;

use wasmos_runtime_api::capability::well_known::WASM_COMPONENT_MODEL;
use wasmos_runtime_api::{
    API_VERSION, RuntimeCapabilities, RuntimeChannel, RuntimeMetadata,
};
use wasmos_runtime_conformance::{ConformanceReport, Outcome};

fn fake_metadata() -> RuntimeMetadata {
    RuntimeMetadata {
        api_version: API_VERSION,
        implementation: Cow::Borrowed("fake"),
        implementation_version: Cow::Borrowed("0.0.0"),
        channel: RuntimeChannel::Dev,
        capabilities: RuntimeCapabilities::from_iter([WASM_COMPONENT_MODEL]),
        adapter: Cow::Borrowed("fake-adapter 0.0.0"),
    }
}

#[test]
fn empty_report_is_all_passed_but_zero_checks() {
    let report = ConformanceReport::new(fake_metadata());
    // Zero checks — nothing failed, nothing skipped — vacuously
    // passes. Whether that's the right invariant is a policy
    // question; today it's true. If we ever want "empty report
    // fails", flip here.
    assert!(report.all_passed());
    assert_eq!(report.passed_count(), 0);
    assert_eq!(report.failed_count(), 0);
    assert_eq!(report.skipped_count(), 0);
}

#[test]
fn one_failure_makes_the_suite_fail() {
    let mut report = ConformanceReport::new(fake_metadata());
    report.record("a", Outcome::Passed);
    report.record("b", Outcome::Failed("oops".to_string()));
    report.record("c", Outcome::Passed);

    assert!(!report.all_passed());
    assert_eq!(report.passed_count(), 2);
    assert_eq!(report.failed_count(), 1);
    assert_eq!(report.failures().count(), 1);
    assert_eq!(report.failures().next().unwrap().name, "b");
}

#[test]
fn one_skip_makes_the_suite_fail_even_without_failures() {
    // Silent coverage-drop is a bigger risk than a loud failure —
    // ADR §29-30. A skipped check counts as "not passed" at suite
    // level.
    let mut report = ConformanceReport::new(fake_metadata());
    report.record("a", Outcome::Passed);
    report.record("b", Outcome::Skipped("missing fixture".to_string()));

    assert!(!report.all_passed());
    assert_eq!(report.passed_count(), 1);
    assert_eq!(report.skipped_count(), 1);
    assert_eq!(report.failed_count(), 0);
}

#[test]
fn display_renders_adapter_identity_and_check_rows() {
    let mut report = ConformanceReport::new(fake_metadata());
    report.record("a", Outcome::Passed);
    report.record("b", Outcome::Failed("nope".to_string()));

    let rendered = format!("{report}");
    assert!(rendered.contains("fake"), "{rendered}");
    assert!(rendered.contains("fake-adapter 0.0.0"), "{rendered}");
    assert!(rendered.contains("PASS  a"), "{rendered}");
    assert!(rendered.contains("FAIL  b — nope"), "{rendered}");
}
