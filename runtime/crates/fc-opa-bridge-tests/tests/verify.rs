//! End-to-end tests for the fc-opa-bridge Rego-embedded verify
//! component. Loads the pre-built wasm, drives it through a test
//! double ctx, and asserts against the returned `Decision`.
//!
//! The embedded default policy at
//! `runtime/crates/fc-opa-bridge/policy.rego` denies by default and
//! allows only when the attribute bag contains
//! `fc.opa.test-allow == "true"`. Each test below constructs a
//! [`CtxState`] that satisfies (or does not) that predicate and
//! asserts the mapped decision per FC-0028 §Output mapping.

use fc_opa_bridge_tests::{AttributeValue, CtxState, Decision, Harness};

#[test]
fn allow_when_ctx_carries_test_allow_true() {
    let harness = Harness::from_default_path();

    let ctx = CtxState::new()
        // Exact key + value the default policy.rego checks for.
        .with_attribute(
            "fc.opa.test-allow",
            AttributeValue::String("true".to_string()),
        );

    match harness.verify(ctx) {
        Decision::Allow => {}
        Decision::Deny(reason) => panic!(
            "expected Allow with test-allow attribute present, got Deny: code={} message={}",
            reason.code, reason.message,
        ),
        Decision::Abstain => panic!("expected Allow, got Abstain"),
        Decision::Challenge(_) => panic!("expected Allow, got Challenge"),
    }
}

#[test]
fn deny_when_ctx_has_no_test_allow_attribute() {
    let harness = Harness::from_default_path();

    // Empty attribute bag — policy's `default allow := false`
    // branch fires and `deny_reason` binds to the default message.
    let ctx = CtxState::new();

    match harness.verify(ctx) {
        Decision::Deny(reason) => {
            assert_eq!(
                reason.code, "fc.opa.denied",
                "deny code should be the bridge's canonical denied code"
            );
            assert!(
                reason.message.contains("default deny"),
                "deny message should mention default deny, got: {}",
                reason.message,
            );
        }
        Decision::Allow => panic!("expected Deny with empty attribute bag, got Allow"),
        Decision::Abstain => panic!("expected Deny with empty attribute bag, got Abstain"),
        Decision::Challenge(_) => {
            panic!("expected Deny with empty attribute bag, got Challenge")
        }
    }
}

#[test]
fn deny_when_ctx_test_allow_value_is_not_string_true() {
    let harness = Harness::from_default_path();

    // The attribute is present but the value is boolean `true`, not
    // the string `"true"` the policy compares against. This asserts
    // that the bridge's projection distinguishes the AttributeValue
    // variants correctly — a boolean does NOT satisfy the policy's
    // `input.attributes["fc.opa.test-allow"] == "true"` predicate.
    let ctx = CtxState::new()
        .with_attribute("fc.opa.test-allow", AttributeValue::Boolean(true));

    match harness.verify(ctx) {
        Decision::Deny(reason) => {
            assert_eq!(reason.code, "fc.opa.denied");
            assert!(
                reason.message.contains("default deny"),
                "deny message should mention default deny, got: {}",
                reason.message,
            );
        }
        Decision::Allow => panic!("boolean true should NOT satisfy the string-equality rule"),
        Decision::Abstain => panic!("expected Deny, got Abstain"),
        Decision::Challenge(_) => panic!("expected Deny, got Challenge"),
    }
}

// Abstain branch: the default policy has no path that produces
// abstain — the bridge only returns `Decision::Abstain` when the
// `data.fc.allow` query fails outright (a broken policy). That's
// hard to trigger without rebuilding fc-opa-bridge with a bad
// policy, so skip until the harness supports swapping the embedded
// policy at load time. Documented here so the omission is
// intentional, not an oversight.
