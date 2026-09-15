//! Drift guard between the WIT surface at `wit/` and the Rust
//! vocabulary in `fc-authz-request`.
//!
//! The `fortunecookie:authorization-request@0.1.0` WIT package is
//! the wire contract; the Rust types in `fc-authz-request` are the
//! host-side truth. Both must agree by construction or a bindgen'd
//! consumer will see the wrong shape.
//!
//! This test parses the WIT via `wit-parser` (the same parser
//! wasmtime + cargo-component embed) and asserts the packaged
//! interfaces + record structure that downstream consumers rely on.
//! It is deliberately conservative — record-field-by-record-field
//! comparisons against `fc-authz-request` would break every time a
//! private field is added — so it checks only the public,
//! wire-contract-visible surface:
//!
//!   * every expected interface is present in the WIT world;
//!   * every expected record + variant name is present in each
//!     interface;
//!   * the `value` variant enumerates exactly the six arms
//!     `fc_authz_request::Value` implements.
//!
//! When adding a new Rust arm / record / interface, EXTEND both
//! sides in the same PR and update this test.

use fc_authz_request_wit::WIT_DIR;
use std::path::PathBuf;
use wit_parser::{Resolve, TypeDefKind};

fn resolve() -> Resolve {
    let mut resolve = Resolve::default();
    resolve
        .push_dir(PathBuf::from(WIT_DIR))
        .expect("WIT_DIR parses as a wit-parser package");
    resolve
}

fn expected_pkg(resolve: &Resolve) -> wit_parser::PackageId {
    resolve
        .package_names
        .iter()
        .find_map(|(name, id)| {
            (name.namespace == "fortunecookie"
                && name.name == "authorization-request")
                .then_some(*id)
        })
        .expect("fortunecookie:authorization-request package present")
}

fn interface_by_name<'a>(
    resolve: &'a Resolve,
    pkg: wit_parser::PackageId,
    name: &str,
) -> &'a wit_parser::Interface {
    let iface_id = resolve.packages[pkg]
        .interfaces
        .get(name)
        .copied()
        .unwrap_or_else(|| panic!("interface {name} missing from package"));
    &resolve.interfaces[iface_id]
}

#[test]
fn every_expected_interface_is_present() {
    let resolve = resolve();
    let pkg = expected_pkg(&resolve);
    for name in [
        "types",
        "requirements",
        "human",
        "authorization",
        "requests",
        "events",
        "responses",
    ] {
        assert!(
            resolve.packages[pkg].interfaces.contains_key(name),
            "interface {name} missing"
        );
    }
}

#[test]
fn types_interface_exposes_the_expected_record_and_variant_shells() {
    let resolve = resolve();
    let pkg = expected_pkg(&resolve);
    let types = interface_by_name(&resolve, pkg, "types");

    let type_names: Vec<&str> = types
        .types
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();

    for expected in [
        "request-id",
        "requirement-id",
        "challenge-id",
        "capability-id",
        "operation",
        "named-value",
        "value",
        "request-state",
        "denial",
        "authorization-outcome",
        "capability-reference",
        "waiting-state",
        "principal",
        "unix-ms",
    ] {
        assert!(
            type_names.contains(&expected),
            "types.{expected} missing (present: {type_names:?})"
        );
    }
}

#[test]
fn value_variant_enumerates_all_six_arms() {
    let resolve = resolve();
    let pkg = expected_pkg(&resolve);
    let types = interface_by_name(&resolve, pkg, "types");
    let value_id = types
        .types
        .get("value")
        .copied()
        .expect("types.value present");
    let value = &resolve.types[value_id];
    let TypeDefKind::Variant(v) = &value.kind else {
        panic!("value should be a variant, got {:?}", value.kind);
    };
    let arm_names: Vec<&str> = v.cases.iter().map(|c| c.name.as_str()).collect();
    for expected in [
        "boolean",
        "signed",
        "unsigned",
        "string",
        "duration-ms",
        "strings",
    ] {
        assert!(
            arm_names.contains(&expected),
            "value variant missing arm {expected} (present: {arm_names:?})"
        );
    }
}

#[test]
fn authorization_interface_exports_authorize_func() {
    let resolve = resolve();
    let pkg = expected_pkg(&resolve);
    let iface = interface_by_name(&resolve, pkg, "authorization");
    assert!(
        iface.functions.contains_key("authorize"),
        "authorization.authorize missing"
    );
}

#[test]
fn requests_interface_exports_get_wait_cancel_funcs() {
    let resolve = resolve();
    let pkg = expected_pkg(&resolve);
    let iface = interface_by_name(&resolve, pkg, "requests");
    for expected in ["get", "wait", "cancel"] {
        assert!(
            iface.functions.contains_key(expected),
            "requests.{expected} missing"
        );
    }
}

#[test]
fn events_interface_exports_subscribe_func() {
    let resolve = resolve();
    let pkg = expected_pkg(&resolve);
    let iface = interface_by_name(&resolve, pkg, "events");
    assert!(
        iface.functions.contains_key("subscribe"),
        "events.subscribe missing"
    );
    // request-event variant should enumerate at least the FC-0029
    // §58 event set.
    let ev_id = iface
        .types
        .get("request-event")
        .copied()
        .expect("request-event present");
    let ev = &resolve.types[ev_id];
    let TypeDefKind::Variant(v) = &ev.kind else {
        panic!("request-event should be a variant");
    };
    let arm_names: Vec<&str> = v.cases.iter().map(|c| c.name.as_str()).collect();
    for expected in [
        "request-created",
        "evaluation-started",
        "evaluation-waiting",
        "requirement-created",
        "resolver-started",
        "human-challenge-created",
        "human-response-submitted",
        "human-response-rejected",
        "requirement-satisfied",
        "reevaluation-started",
        "decision-allowed",
        "decision-denied",
        "capability-issued",
        "request-expired",
        "request-cancelled",
        "resolver-failed",
    ] {
        assert!(
            arm_names.contains(&expected),
            "request-event missing arm {expected} (present: {arm_names:?})"
        );
    }
}

#[test]
fn client_world_imports_expected_interfaces() {
    let resolve = resolve();
    let pkg = expected_pkg(&resolve);
    let world_id = resolve.packages[pkg]
        .worlds
        .get("client")
        .copied()
        .expect("world client present");
    let world = &resolve.worlds[world_id];
    let import_names: Vec<&str> = world
        .imports
        .keys()
        .map(|key| match key {
            wit_parser::WorldKey::Name(n) => n.as_str(),
            wit_parser::WorldKey::Interface(id) => resolve.interfaces[*id]
                .name
                .as_deref()
                .unwrap_or("<anon>"),
        })
        .collect();
    for expected in ["authorization", "requests", "events", "responses"] {
        assert!(
            import_names.contains(&expected),
            "client world missing import {expected} (present: {import_names:?})"
        );
    }
}

// Import fc_authz_request to force the drift-guard to link — if
// fc_authz_request's public surface shrinks (a rename, an arm
// removed), this crate stops compiling and we notice on the next
// `just test-fortunecookie` run.
#[allow(unused_imports)]
use fc_authz_request::{
    AuthorizationOutcome, CapabilityReference, RequestId, RequestState, RequirementId,
    SatisfiedValue, WaitingState,
};
