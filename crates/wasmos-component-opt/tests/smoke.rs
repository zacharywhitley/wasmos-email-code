//! Baseline smoke tests: validate_binary works on both encodings,
//! empty inputs round-trip cleanly through IR, and verify_ir accepts
//! a fresh empty component.

use wasmos_component_opt::verify::verify_ir;
use wasmos_component_opt::{encode, ir::Component, parse, validate_binary};

const EMPTY_MODULE: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, // \0asm
    0x01, 0x00, 0x00, 0x00, // version=1, layer=0 (core module)
];

const EMPTY_COMPONENT: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, // \0asm
    0x0d, 0x00, 0x01, 0x00, // version=13, layer=1 (component)
];

#[test]
fn validate_accepts_empty_core_module() {
    validate_binary(EMPTY_MODULE).expect("empty core module must validate");
}

#[test]
fn validate_accepts_empty_component() {
    validate_binary(EMPTY_COMPONENT).expect("empty component must validate");
}

#[test]
fn validate_rejects_garbage() {
    assert!(validate_binary(b"not a wasm binary").is_err());
}

#[test]
fn parse_rejects_core_module_root() {
    assert!(parse(EMPTY_MODULE).is_err());
}

#[test]
fn empty_component_roundtrips() {
    let c = parse(EMPTY_COMPONENT).expect("empty component must parse into IR");
    verify_ir(&c).expect("fresh IR must verify");
    let bytes = encode(&c).expect("empty IR must encode");
    validate_binary(&bytes).expect("re-encoded empty component must validate");
}

#[test]
fn empty_ir_encodes_to_valid_component() {
    let c = Component::new();
    verify_ir(&c).expect("empty IR must verify");
    let bytes = encode(&c).expect("empty IR must encode");
    validate_binary(&bytes).expect("encoded empty component must validate");
}
