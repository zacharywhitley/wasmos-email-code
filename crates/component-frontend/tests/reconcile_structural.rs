//! Item 9 — structural reconciliation.

use component_frontend::{decode_wit_source, reconcile, ReconciliationError};

#[test]
fn same_wit_reconciles() {
    let src = "interface greet { hello: func(name: string) -> string; }";
    let wit = decode_wit_source(src).unwrap();
    // The embedded "component" is the same WIT in Phase 11; a Phase-1
    // binary decode would feed real embedded types but the comparator
    // is already structural.
    let embedded = decode_wit_source(src).unwrap();
    reconcile(&embedded, &wit).unwrap();
}

#[test]
fn missing_interface_rejects() {
    let embedded = decode_wit_source("interface a { f: func() -> u32; }").unwrap();
    let wit = decode_wit_source("interface b { g: func() -> u32; }").unwrap();
    let err = reconcile(&embedded, &wit).unwrap_err();
    assert!(matches!(err, ReconciliationError::MissingInterface { .. }));
}

#[test]
fn structural_param_type_mismatch_rejects() {
    let embedded =
        decode_wit_source("interface x { f: func(a: u32) -> u32; }").unwrap();
    let wit = decode_wit_source("interface x { f: func(a: string) -> u32; }").unwrap();
    let err = reconcile(&embedded, &wit).unwrap_err();
    assert!(matches!(err, ReconciliationError::StructuralMismatch { .. }));
}

#[test]
fn result_type_mismatch_rejects() {
    let embedded = decode_wit_source("interface x { f: func() -> u32; }").unwrap();
    let wit = decode_wit_source("interface x { f: func() -> string; }").unwrap();
    let err = reconcile(&embedded, &wit).unwrap_err();
    assert!(matches!(err, ReconciliationError::StructuralMismatch { .. }));
}

#[test]
fn function_count_mismatch_rejects() {
    let embedded = decode_wit_source("interface x { f: func() -> u32; }").unwrap();
    let wit = decode_wit_source(
        "interface x {\n  f: func() -> u32;\n  g: func() -> u32;\n}",
    )
    .unwrap();
    let err = reconcile(&embedded, &wit).unwrap_err();
    assert!(matches!(err, ReconciliationError::ArityMismatch { .. }));
}
