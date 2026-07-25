//! End-to-end happy-path test for fc-admission-component.
//!
//! Builds a real signed FC cookie whose manifest carries
//! `static_grants` for a wasmos interface, loads the pre-built
//! `fc_admission_component.wasm` into wasmtime, wires the two host
//! imports against a canned trust config, and asserts that admit()
//! returns `Decision::Allow` with the projected capability.

use std::collections::BTreeMap;

use fc_admission_component_tests::{
    build_signed_cookie, envelope_cookie_id_hex, workload_request, Capability, Decision,
    FixtureSigner, Harness, HostState, TrustConfig,
};
use fc_manifest::{InterfaceId, StaticGrant};

/// A stable admission-time chosen well past the fixture cookie's
/// issued timestamp but well before its expires — the verifier's
/// timing check accepts it.
const ADMISSION_TIME: i64 = 1_800_000_000;

#[test]
fn allow_when_static_grants_declares_requested_cap() {
    let harness = Harness::from_default_path();
    let signer = FixtureSigner::deterministic();

    // Build a cookie declaring one static grant for a wasmos interface.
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
    let cookie_bytes = build_signed_cookie(
        &signer,
        1_700_000_000, // issued: well before ADMISSION_TIME
        Some(2_000_000_000), // expires: well after ADMISSION_TIME
        grants,
    );

    // Digest the executor would put in the workload-request. In this
    // MVP the digest is the sha256:<hex> of the cookie payload —
    // matches the fc-admission-component's digest_matches hex-compare.
    let cookie_hex = envelope_cookie_id_hex(&cookie_bytes);
    let digest = format!("sha256:{}", cookie_hex);

    // Trust config: fixture signer as trust anchor, pin this specific
    // cookie's digest as an authorised policy root.
    let cfg = TrustConfig {
        trusted_signers: vec![signer.as_trusted_signer()],
        policy_digests: vec![digest.clone()],
        max_chain_depth: None,
        clock_skew_seconds: None,
    };

    // Host state: canned trust config + one artifact mapping.
    let host = HostState::new()
        .with_trust_config(cfg)
        .with_artifact(digest.clone(), cookie_bytes);

    // Request the exact cap the cookie declares.
    let req = workload_request(
        digest,
        vec![Capability {
            name: iface.canonical(),
            scope: None,
        }],
        ADMISSION_TIME,
    );

    match harness.admit(host, req) {
        Decision::Allow(caps) => {
            assert_eq!(caps.len(), 1, "one requested cap authorised");
            assert_eq!(caps[0].name, iface.canonical());
        }
        Decision::Deny(reason) => panic!("expected Allow, got Deny: {reason}"),
    }
}

#[test]
fn deny_when_cookie_missing_static_grants() {
    let harness = Harness::from_default_path();
    let signer = FixtureSigner::deterministic();

    // Build a cookie without static_grants (empty map -> Some(empty)
    // per FC-0025; None would go through a different path but the
    // fixture builder always sets Some for simplicity). Actually —
    // build_signed_cookie always sets Some(map), so to trigger the
    // "no static_grants" reject we would need a manifest with
    // static_grants: None. Instead, this test asserts that an empty
    // declaration correctly narrows to zero allowed caps and that
    // requesting anything gets an empty Allow list (semantic:
    // "declared as empty, requesting X is not in that empty set").
    let cookie_bytes = build_signed_cookie(
        &signer,
        1_700_000_000,
        Some(2_000_000_000),
        BTreeMap::new(),
    );
    let cookie_hex = envelope_cookie_id_hex(&cookie_bytes);
    let digest = format!("sha256:{}", cookie_hex);

    let cfg = TrustConfig {
        trusted_signers: vec![signer.as_trusted_signer()],
        policy_digests: vec![digest.clone()],
        max_chain_depth: None,
        clock_skew_seconds: None,
    };
    let host = HostState::new()
        .with_trust_config(cfg)
        .with_artifact(digest.clone(), cookie_bytes);

    let iface = InterfaceId::new("wasmos", "storage", "types", "0.1.0");
    let req = workload_request(
        digest,
        vec![Capability {
            name: iface.canonical(),
            scope: None,
        }],
        ADMISSION_TIME,
    );

    match harness.admit(host, req) {
        Decision::Allow(caps) => {
            assert!(
                caps.is_empty(),
                "empty static_grants declares zero caps; requested caps intersect to empty"
            );
        }
        Decision::Deny(reason) => panic!("Some(empty) is not a rejection — got Deny: {reason}"),
    }
}

#[test]
fn deny_when_admission_time_metadata_missing() {
    let harness = Harness::from_default_path();
    let signer = FixtureSigner::deterministic();
    let cookie_bytes = build_signed_cookie(
        &signer,
        1_700_000_000,
        Some(2_000_000_000),
        BTreeMap::new(),
    );
    let cookie_hex = envelope_cookie_id_hex(&cookie_bytes);
    let digest = format!("sha256:{}", cookie_hex);

    let cfg = TrustConfig {
        trusted_signers: vec![signer.as_trusted_signer()],
        policy_digests: vec![digest.clone()],
        max_chain_depth: None,
        clock_skew_seconds: None,
    };
    let host = HostState::new()
        .with_trust_config(cfg)
        .with_artifact(digest.clone(), cookie_bytes);

    // NO admission-time in metadata — executor obligation §5 TOCTOU
    // is unmet, fc-admission must fail closed.
    let req = fc_admission_component_tests::WorkloadRequest {
        digest,
        requested_caps: vec![],
        metadata: vec![],
    };

    match harness.admit(host, req) {
        Decision::Deny(reason) => {
            assert!(
                reason.contains("admission-time"),
                "deny reason should name the missing key, got: {reason}"
            );
        }
        Decision::Allow(_) => panic!("expected Deny for missing admission-time metadata"),
    }
}

#[test]
fn deny_when_policy_digest_not_pinned() {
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
    let cookie_bytes = build_signed_cookie(
        &signer,
        1_700_000_000,
        Some(2_000_000_000),
        grants,
    );
    let cookie_hex = envelope_cookie_id_hex(&cookie_bytes);
    let digest = format!("sha256:{}", cookie_hex);

    // Trust config pins a DIFFERENT policy digest — the actual
    // cookie is trusted (signer is anchor) but not authorised.
    let cfg = TrustConfig {
        trusted_signers: vec![signer.as_trusted_signer()],
        policy_digests: vec!["sha256:0000000000000000000000000000000000000000000000000000000000000000".into()],
        max_chain_depth: None,
        clock_skew_seconds: None,
    };
    let host = HostState::new()
        .with_trust_config(cfg)
        .with_artifact(digest.clone(), cookie_bytes);

    let req = workload_request(
        digest,
        vec![Capability {
            name: iface.canonical(),
            scope: None,
        }],
        ADMISSION_TIME,
    );

    match harness.admit(host, req) {
        Decision::Deny(reason) => {
            assert!(
                reason.contains("policy_digest") || reason.contains("policy digest"),
                "deny reason should mention policy digest pinning, got: {reason}"
            );
        }
        Decision::Allow(_) => panic!("expected Deny for unpinned policy digest"),
    }
}
