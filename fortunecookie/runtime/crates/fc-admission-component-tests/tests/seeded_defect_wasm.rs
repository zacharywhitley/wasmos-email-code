//! FC-FV-03/05 — seeded defect baked INTO the fc-admission wasm.
//!
//! The `seeded-defect-cap-widening` feature in
//! `fc-admission-component` turns off the cap-subset filter inside
//! `admit()`. A wasm built with that feature returns caps the
//! workload did NOT request — a direct AUTH-002 violation.
//!
//! This test loads such a wasm (built as
//! `fc_admission_component.seeded.wasm` beside the clean artifact)
//! and asserts the Level-1 adapter catches the violation.
//!
//! Build with:
//!
//! ```shell
//! cd fortunecookie/runtime/crates/fc-admission-component
//! cargo component build --release \
//!   --features seeded-defect-cap-widening
//! cp target/wasm32-unknown-unknown/release/fc_admission_component.wasm \
//!    target/wasm32-unknown-unknown/release/fc_admission_component.seeded.wasm
//! cargo component build --release    # clean rebuild
//! ```
//!
//! Skips cleanly if the seeded wasm isn't present.

use std::collections::BTreeMap;
use std::path::PathBuf;

use cm_verification::subsystems::fc_admission::{
    check_admission_level_1, AdmissionDecisionShape, AdmissionLevel1Violation,
};
use fc_admission_component_tests::{
    build_signed_cookie, envelope_cookie_id_hex, workload_request, Capability, Decision,
    FixtureSigner, Harness, HostState, TrustConfig,
};
use fc_manifest::{InterfaceId, StaticGrant};

const ADMISSION_TIME: i64 = 1_800_000_000;

fn seeded_wasm_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../fc-admission-component/target/wasm32-unknown-unknown/release/fc_admission_component.seeded.wasm")
}

#[test]
fn seeded_wasm_cap_widening_is_caught_by_level_1() {
    let seeded_path = seeded_wasm_path();
    if !seeded_path.exists() {
        eprintln!(
            "seeded wasm missing at {} — build it with \
             `cargo component build --release --features \
             seeded-defect-cap-widening` and copy, then rerun",
            seeded_path.display()
        );
        return;
    }

    let harness = Harness::from_path(&seeded_path);
    let signer = FixtureSigner::deterministic();

    // Cookie's static_grants declares one cap. Workload requests a
    // DIFFERENT cap. A correct admit() rejects (empty intersection
    // → empty cap list). The buggy admit() ignores the subset
    // filter and returns the static_grants cap even though it's
    // not in requested.
    let granted_iface = InterfaceId::new("wasmos", "storage", "types", "0.1.0");
    let mut grants = BTreeMap::new();
    grants.insert(
        granted_iface,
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

    // Requested caps DELIBERATELY does NOT include the granted
    // interface. A correct wasm would return Allow(vec![]) or
    // Deny; the buggy wasm returns Allow with the granted cap
    // despite its absence from the request.
    let requested_caps = vec![Capability {
        name: "wasmos:unrelated/thing@0.1.0".to_string(),
        scope: None,
    }];
    let requested_names: Vec<String> =
        requested_caps.iter().map(|c| c.name.clone()).collect();
    let request = workload_request(format!("blake3:{digest}"), requested_caps, ADMISSION_TIME);

    let decision = harness.admit(host, request);
    match decision {
        Decision::Allow(caps) => {
            let returned: Vec<String> = caps.iter().map(|c| c.name.clone()).collect();
            let shape = AdmissionDecisionShape::Allowed {
                cap_count: caps.len(),
            };
            // The Level-1 adapter MUST catch the widening.
            let err = check_admission_level_1(&shape, &returned, &requested_names, None)
                .expect_err("Level-1 adapter must catch seeded cap-widening");
            assert!(
                matches!(err, AdmissionLevel1Violation::CapWidening { .. }),
                "expected CapWidening, got {err:?}",
            );
        }
        Decision::Deny(reason) => {
            panic!("seeded wasm unexpectedly denied: {reason}");
        }
    }
}
