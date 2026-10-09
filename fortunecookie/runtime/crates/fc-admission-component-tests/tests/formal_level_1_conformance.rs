//! FC-FV-05 / plan §4 — Level-1 conformance for the admission
//! pure-function surface, driven against the real wasm component.
//!
//! Admission is a pure decision function (`wasmos:admission/control`
//! declares "Pure", "Idempotent", "no side effects"), so Level-1
//! "state" conformance degenerates to:
//!
//!   - **Determinism** (idempotence): `admit(req) == admit(req)`
//!     across repeated calls with identical input.
//!   - **Cap-subset**: `Decision::Allow(caps) ⇒ caps ⊆ requested_caps`.
//!   - **Decision shape**: outcome is `Allow(_)` or `Deny(_)` and
//!     the Deny reason is non-empty.
//!
//! Requires the pre-built componentized wasm at
//! `fc-admission-component/target/wasm32-unknown-unknown/release/
//! fc_admission_component.wasm`. Build with
//! `cargo component build -p fc-admission-component --release`
//! inside `fortunecookie/runtime/`.

use std::collections::BTreeMap;

use fc_admission_component_tests::{
    build_signed_cookie, envelope_cookie_id_hex, workload_request, Capability, Decision,
    FixtureSigner, Harness, HostState, TrustConfig,
};
use fc_manifest::{InterfaceId, StaticGrant};

const ADMISSION_TIME: i64 = 1_800_000_000;

fn setup_host_and_request() -> (Harness, HostState, fc_admission_component_tests::WorkloadRequest) {
    let harness = Harness::from_default_path();
    let signer = FixtureSigner::deterministic();

    let iface = InterfaceId::new("wasmos", "storage", "types", "0.1.0");
    let mut grants = BTreeMap::new();
    grants.insert(
        iface.clone(),
        StaticGrant {
            operations: vec!["read".into()],
            constraints: vec![],
            resource: None,
            expires_at: None,
        },
    );
    let cookie_bytes = build_signed_cookie(&signer, 1_700_000_000, Some(1_900_000_000), grants);
    let digest = envelope_cookie_id_hex(&cookie_bytes);

    let host = HostState::new()
        .with_trust_config(TrustConfig {
            trusted_signers: vec![signer.as_trusted_signer()],
            policy_digests: vec![],
            clock_skew_seconds: None,
            max_chain_depth: None,
        })
        .with_artifact(format!("blake3:{digest}"), cookie_bytes);

    let request = workload_request(
        format!("blake3:{digest}"),
        vec![Capability {
            name: "wasmos:storage/types@0.1.0".to_string(),
            scope: None,
        }],
        ADMISSION_TIME,
    );
    (harness, host, request)
}

#[test]
fn admit_is_deterministic_on_identical_input() {
    // Idempotence: two admit() calls with the same input produce
    // identical decisions. This is the admission's Level-1 "state"
    // invariant — admission has no mutable state, so the response
    // is a pure function of the input.
    let (harness, host, request) = setup_host_and_request();

    let decision_1 = harness.admit(host, request.clone());

    // Fresh host for the second call (admission does not share state
    // across calls; a fresh host is semantically identical).
    let (_, host2, _) = setup_host_and_request();
    let decision_2 = harness.admit(host2, request);

    match (&decision_1, &decision_2) {
        (Decision::Allow(caps_1), Decision::Allow(caps_2)) => {
            assert_eq!(caps_1.len(), caps_2.len(), "determinism: cap count");
            for (a, b) in caps_1.iter().zip(caps_2.iter()) {
                assert_eq!(a.name, b.name, "determinism: cap name");
            }
        }
        (Decision::Deny(r1), Decision::Deny(r2)) => assert_eq!(r1, r2, "determinism: deny reason"),
        _ => panic!("determinism violation: {decision_1:?} vs {decision_2:?}"),
    }
}

#[test]
fn admit_allow_caps_are_subset_of_requested() {
    // Cap-subset: every cap in the Allow response was in the
    // workload's requested set. This is the admission's AUTH-002
    // analog at the pure-function layer.
    let (harness, host, request) = setup_host_and_request();
    let requested: Vec<String> = request.requested_caps.iter().map(|c| c.name.clone()).collect();

    let decision = harness.admit(host, request);
    if let Decision::Allow(caps) = decision {
        for cap in &caps {
            assert!(
                requested.contains(&cap.name),
                "cap-subset violation: {} not in requested set {requested:?}",
                cap.name
            );
        }
    } else {
        panic!("expected Allow, got {decision:?}");
    }
}

#[test]
fn admit_deny_carries_nonempty_reason() {
    // Decision-shape: a Deny response must carry a non-empty reason
    // string (control.wit `decision::deny(string)`). This is the
    // admission's Level-1 well-formedness invariant on the Deny path.
    let (harness, _host, _request) = setup_host_and_request();

    // Build a workload the controller must reject — missing cookie.
    let host_empty = HostState::new().with_trust_config(TrustConfig {
        trusted_signers: vec![],
        policy_digests: vec![],
        clock_skew_seconds: None,
        max_chain_depth: None,
    });
    let request = workload_request(
        "blake3:0000000000000000000000000000000000000000000000000000000000000000",
        vec![],
        ADMISSION_TIME,
    );

    let decision = harness.admit(host_empty, request);
    match decision {
        Decision::Deny(reason) => assert!(!reason.is_empty(), "Deny reason must be non-empty"),
        Decision::Allow(_) => panic!("expected Deny, got Allow"),
    }
}
