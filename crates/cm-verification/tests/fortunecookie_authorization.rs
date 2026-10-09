//! FC-FV-05 — Authorization-boundary conformance.
//!
//! Pairs with:
//! - `verification/fortunecookie/tla/FortuneCookieAuthorization.tla`
//!
//! The TLA+ model asserts AUTH-002 (CapabilityConfinement) and
//! AUTH-005 (NoPrivilegeAmplification) at the abstract level. These
//! Rust tests check the same invariants against the real
//! `fc_authz_cap::verify_binding` entry point — the single
//! enforcement site in production.
//!
//! Scope note: this slice does NOT model revocation (inventory
//! open-item #2 — unresolved) nor delegation attenuation beyond the
//! single-cap case. Those extend the slice when the inventory
//! resolves them (planned FC-FV-07).

use fc_authz_cap::{derive_operation_hash, issue_hash_bound, verify_binding, CapabilityError};
use fc_authz_request::{Operation, Scope, UseCount};

const T0: i64 = 1_700_000_000;
const POLICY_V: u32 = 1;

fn op(interface: &str, method: &str, args: &[u8]) -> Operation {
    Operation {
        interface: interface.to_string(),
        method: method.to_string(),
        resource: None,
        arguments: args.to_vec(),
    }
}

// ─── AUTH-002 CapabilityConfinement ──────────────────────────────────

#[test]
fn verify_accepts_matching_op() {
    let o = op("wasi:io/stream@0.2.0", "read", b"blob0");
    let cap = issue_hash_bound(&o, "cap-0", POLICY_V, Scope::OneShot, None, UseCount::OneShot);
    verify_binding(&cap, &o, T0, POLICY_V).expect("matching op is allowed");
}

#[test]
fn verify_rejects_different_interface() {
    let o_bound = op("wasi:io/stream@0.2.0", "read", b"blob0");
    let o_other = op("wasi:io/pollable@0.2.0", "ready", b"blob0");
    let cap = issue_hash_bound(
        &o_bound,
        "cap-0",
        POLICY_V,
        Scope::OneShot,
        None,
        UseCount::OneShot,
    );
    let err = verify_binding(&cap, &o_other, T0, POLICY_V).unwrap_err();
    assert!(matches!(err, CapabilityError::HashMismatch));
}

#[test]
fn verify_rejects_different_method() {
    let o_bound = op("wasi:io/stream@0.2.0", "read", b"blob0");
    let o_other = op("wasi:io/stream@0.2.0", "write", b"blob0");
    let cap = issue_hash_bound(
        &o_bound,
        "cap-0",
        POLICY_V,
        Scope::OneShot,
        None,
        UseCount::OneShot,
    );
    let err = verify_binding(&cap, &o_other, T0, POLICY_V).unwrap_err();
    assert!(matches!(err, CapabilityError::HashMismatch));
}

#[test]
fn verify_rejects_different_arguments() {
    let o_bound = op("wasi:io/stream@0.2.0", "read", b"blob0");
    let o_other = op("wasi:io/stream@0.2.0", "read", b"blob1");
    let cap = issue_hash_bound(
        &o_bound,
        "cap-0",
        POLICY_V,
        Scope::OneShot,
        None,
        UseCount::OneShot,
    );
    let err = verify_binding(&cap, &o_other, T0, POLICY_V).unwrap_err();
    assert!(matches!(err, CapabilityError::HashMismatch));
}

// ─── AUTH-005 NoPrivilegeAmplification ────────────────────────────────

#[test]
fn two_distinct_caps_do_not_authorize_a_third_op() {
    // Capability A permits op_a; capability B permits op_b. Neither
    // permits op_c. No composition at this layer can authorize op_c.
    let op_a = op("wasi:io/stream@0.2.0", "read", b"");
    let op_b = op("wasi:io/stream@0.2.0", "write", b"");
    let op_c = op("wasi:io/stream@0.2.0", "flush", b"");
    let cap_a = issue_hash_bound(&op_a, "cap-a", POLICY_V, Scope::OneShot, None, UseCount::OneShot);
    let cap_b = issue_hash_bound(&op_b, "cap-b", POLICY_V, Scope::OneShot, None, UseCount::OneShot);
    for (cap, label) in [(&cap_a, "a"), (&cap_b, "b")] {
        let err = verify_binding(cap, &op_c, T0, POLICY_V).expect_err(label);
        assert!(matches!(err, CapabilityError::HashMismatch));
    }
}

// ─── Hash-stability: canonical CBOR is deterministic ─────────────────

#[test]
fn operation_hash_is_deterministic() {
    let o1 = op("wasi:io/stream@0.2.0", "read", b"abc");
    let o2 = op("wasi:io/stream@0.2.0", "read", b"abc");
    assert_eq!(derive_operation_hash(&o1), derive_operation_hash(&o2));
}

#[test]
fn operation_hash_differs_on_distinct_ops() {
    let o1 = op("wasi:io/stream@0.2.0", "read", b"abc");
    let o2 = op("wasi:io/stream@0.2.0", "read", b"abd");
    assert_ne!(derive_operation_hash(&o1), derive_operation_hash(&o2));
}

// ─── Policy-version binding (§32) ────────────────────────────────────

#[test]
fn verify_rejects_cap_issued_against_future_policy() {
    // §32 — verify_binding rejects when the runtime is at an older
    // policy_version than the cap was issued against. (A cap for a
    // "future" policy the runtime hasn't adopted yet is refused.)
    let o = op("wasi:io/stream@0.2.0", "read", b"");
    let cap = issue_hash_bound(
        &o,
        "cap-0",
        /* at issuance */ 5,
        Scope::OneShot,
        None,
        UseCount::OneShot,
    );
    let err = verify_binding(&cap, &o, T0, /* current */ 1).unwrap_err();
    assert!(matches!(
        err,
        CapabilityError::PolicyVersionOutdated { .. }
    ));
}

#[test]
fn verify_accepts_cap_issued_against_older_or_equal_policy() {
    // §32 forward-compat — verify_binding does NOT reject when the
    // runtime has rolled forward past the cap's issuance policy
    // version. The forward direction is a separate contract (not
    // currently enforced here) tracked under FC-0029 §32 phase 5+.
    let o = op("wasi:io/stream@0.2.0", "read", b"");
    let cap = issue_hash_bound(&o, "cap-0", 1, Scope::OneShot, None, UseCount::OneShot);
    verify_binding(&cap, &o, T0, 2).expect("runtime past cap's issuance accepted");
    verify_binding(&cap, &o, T0, 1).expect("runtime equal to cap's issuance accepted");
}
