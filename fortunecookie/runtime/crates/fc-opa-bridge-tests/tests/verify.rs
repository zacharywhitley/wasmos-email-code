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

use fc_opa_bridge_tests::{
    AttributeValue, CtxState, Decision, EffectiveGrantFixture, Harness, HostState, InterfaceId,
    SignatureFixture,
};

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
    let ctx = CtxState::new().with_attribute("fc.opa.test-allow", AttributeValue::Boolean(true));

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

#[test]
fn allow_when_ctx_carries_non_empty_delegation_chain() {
    // Widening witness for the FC-0028 chain[] projection: with a
    // non-empty `ctx.delegation-chain()`, the bridge must populate
    // `input.chain[]` and the policy's `count(input.chain) > 0`
    // rule must fire. If the projection ever regresses to the
    // pre-widening "empty array" behaviour, this test starts
    // returning Deny — the failure mode is loud.
    let harness = Harness::from_default_path();

    // Two ancestors, root first: a synthetic root (0x11) and its
    // immediate child (0x22). The current cookie itself is not
    // included, matching Verification::delegation_chain semantics.
    let ctx = CtxState::new().with_delegation_chain(vec![vec![0x11; 32], vec![0x22; 32]]);

    match harness.verify(ctx) {
        Decision::Allow => {}
        Decision::Deny(reason) => panic!(
            "expected Allow via chain-widening witness, got Deny: code={} message={}",
            reason.code, reason.message,
        ),
        Decision::Abstain => panic!("expected Allow, got Abstain"),
        Decision::Challenge(_) => panic!("expected Allow, got Challenge"),
    }
}

#[test]
fn allow_when_signatures_list_non_empty() {
    // Widening witness for the FC-0028 signatures[] projection: with
    // one fixture signature staged on `HostState::signatures`, the
    // bridge must project it into `input.signatures[]` and the
    // policy's `count(input.signatures) > 0` rule must fire. If the
    // projection ever regresses to the pre-widening empty array
    // (or if the guest stops calling `signatures.list()`), this test
    // returns Deny — the failure mode is loud.
    let harness = Harness::from_default_path();

    let ctx = CtxState::new();
    let mut host = HostState::new();
    // Minimum fixture the widening witness needs: one entry with any
    // signer / algorithm. `trusted` and `verified` are set to `true`
    // so the fixture is also usable by future tests that predicate on
    // trust; the count-based rule the witness exercises ignores them.
    host.signatures.push(SignatureFixture {
        signer: "did:web:issuer.example".to_string(),
        algorithm: "EdDSA".to_string(),
        kid: Vec::new(),
        issued_at: 0,
        trusted: true,
        verified: true,
    });

    match harness.verify_with_host(ctx, host) {
        Decision::Allow => {}
        Decision::Deny(reason) => panic!(
            "expected Allow via signatures-widening witness, got Deny: code={} message={}",
            reason.code, reason.message,
        ),
        Decision::Abstain => panic!("expected Allow, got Abstain"),
        Decision::Challenge(_) => panic!("expected Allow, got Challenge"),
    }
}

#[test]
fn allow_when_grants_list_non_empty() {
    // Widening witness for the FC-0028 grants[] projection: with one
    // fixture grant staged on `HostState::grants`, the bridge must
    // project it into `input.grants[]` and the policy's
    // `count(input.grants) > 0` rule must fire. If the projection
    // ever regresses to the pre-widening empty array (or the guest
    // stops calling `grants.list()`), this test returns Deny — the
    // failure mode is loud.
    let harness = Harness::from_default_path();

    let ctx = CtxState::new();
    let mut host = HostState::new();
    // Minimum fixture the widening witness needs: any interface, no
    // operations, no constraints, no resource, no expiry. The count-
    // based rule the witness exercises ignores every field except the
    // list's length.
    host.grants.push(EffectiveGrantFixture {
        interface: InterfaceId {
            namespace: "wasi".to_string(),
            package: "filesystem".to_string(),
            interface: "types".to_string(),
            version: "0.2.6".to_string(),
        },
        resource: None,
        operations: Vec::new(),
        constraints: Vec::new(),
        expires_at: None,
    });

    match harness.verify_with_host(ctx, host) {
        Decision::Allow => {}
        Decision::Deny(reason) => panic!(
            "expected Allow via grants-widening witness, got Deny: code={} message={}",
            reason.code, reason.message,
        ),
        Decision::Abstain => panic!("expected Allow, got Abstain"),
        Decision::Challenge(_) => panic!("expected Allow, got Challenge"),
    }
}

// Abstain branch: the bridge returns `Decision::Abstain` when the
// `data.fc.allow` query itself errors — the FC-0028 §Security
// safety valve for a broken policy. The default policy at
// fc-opa-bridge/policy.rego carries a test-only opt-in rule that
// calls a nonexistent custom builtin when `fc.opa.trigger-abstain
// == "true"` is in the attribute bag; regorus accepts the policy
// at parse-time but errors on eval, taking the bridge's
// `Err(_) => Decision::Abstain` arm.

#[test]
fn abstain_when_policy_eval_errors() {
    let harness = Harness::from_default_path();
    let ctx = CtxState::new().with_attribute(
        "fc.opa.trigger-abstain",
        AttributeValue::String("true".to_string()),
    );
    match harness.verify(ctx) {
        Decision::Abstain => {}
        Decision::Allow => panic!(
            "eval-error MUST take the Abstain safety valve, not Allow — check the \
             bridge's `Err(_) => Decision::Abstain` arm and the policy's opt-in \
             error-trigger rule"
        ),
        Decision::Deny(r) => panic!(
            "eval-error MUST take Abstain, not Deny — got code={} message={}",
            r.code, r.message
        ),
        Decision::Challenge(_) => panic!("expected Abstain, got Challenge"),
    }
}

#[test]
fn abstain_trigger_only_fires_when_attribute_is_set() {
    // Negative case: without the opt-in attribute, the
    // error-triggering rule's body short-circuits at the first
    // condition and the eval succeeds normally. With no allow rule
    // matched either, we get Deny — proving the Abstain path is
    // strictly opt-in and doesn't leak into normal evaluation.
    let harness = Harness::from_default_path();
    let ctx = CtxState::new(); // no attributes → no trigger
    match harness.verify(ctx) {
        Decision::Deny(_) => {}
        Decision::Abstain => panic!(
            "Abstain trigger fired for a bare ctx — the opt-in guard leaked into \
             normal evaluation"
        ),
        other => panic!("expected Deny, got {other:?}"),
    }
}

// ── FC-0029 §54 Wait{reqs} emission ─────────────────────────────

#[test]
fn wait_emits_challenge_with_encoded_requirement_params() {
    // The policy's opt-in wait rule fires when
    // `fc.opa.request-human-wait == "true"` is in the ctx bag.
    // The bridge short-circuits the allow/deny path and emits
    // `Decision::Challenge(ChallengeRequest)` with one Attribute
    // param per (attribute, resolver_kind) tuple.
    let harness = Harness::from_default_path();
    let ctx = CtxState::new().with_attribute(
        "fc.opa.request-human-wait",
        AttributeValue::String("true".to_string()),
    );
    match harness.verify(ctx) {
        Decision::Challenge(req) => {
            // Bridge stamps `fc.opa.wait` as the challenge code.
            assert_eq!(
                req.code, "fc.opa.wait",
                "challenge code MUST identify this as the FC-0029 wait projection"
            );
            assert_eq!(
                req.params.len(),
                1,
                "one wait requirement → one Attribute param, got {req:?}"
            );
            let param = &req.params[0];
            assert_eq!(
                param.key, "human.confirmed",
                "Attribute key MUST equal the wait tuple's attribute name"
            );
            match &param.value {
                AttributeValue::String(v) => assert_eq!(
                    v, "human",
                    "Attribute value MUST equal the wait tuple's resolver_kind"
                ),
                other => panic!(
                    "wait param value MUST be AttributeValue::String(<resolver_kind>), \
                     got {other:?}"
                ),
            }
        }
        Decision::Allow => panic!(
            "expected Challenge (wait short-circuit), got Allow — did the wait \
             rule fail to fire?"
        ),
        Decision::Deny(r) => panic!(
            "expected Challenge, got Deny code={} message={}",
            r.code, r.message
        ),
        Decision::Abstain => panic!("expected Challenge, got Abstain"),
    }
}

#[test]
fn wait_omitted_falls_through_to_default_deny() {
    // Without `fc.opa.request-human-wait`, `data.fc.wait` is the
    // empty default and the bridge falls through to allow/deny.
    // With no allow rule triggered either, we get Deny.
    let harness = Harness::from_default_path();
    let ctx = CtxState::new(); // no attributes → nothing matches
    match harness.verify(ctx) {
        Decision::Deny(r) => {
            assert_eq!(
                r.code, "fc.opa.denied",
                "with no wait AND no allow rule, bridge takes the classic default-deny path"
            );
        }
        Decision::Challenge(_) => {
            panic!("wait rule fired unexpectedly — should be empty for a bare ctx")
        }
        other => panic!("expected Deny, got {other:?}"),
    }
}
