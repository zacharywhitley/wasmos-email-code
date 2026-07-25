//! Integration test: assert the shipped bytes parse as a valid
//! WebAssembly component and export the interface downstream hosts
//! rely on.
//!
//! This is the load-bearing test. Everything else about the crate is
//! trivial (a `&[u8]` static + two `&str` constants); the value the
//! crate adds is that the redistributed bytes actually behave like
//! `fc-admission-component`. If someone regenerates the wasm from a
//! broken source, or ships bytes that stop exporting
//! `wasmos:admission/control@0.1.0`, this test catches it before a
//! downstream consumer discovers it at deploy time.

use sha2::{Digest, Sha256};
use wasmtime::component::Component;
use wasmtime::{Config, Engine};

/// The WIT export a fully-wired fc-admission-component MUST expose,
/// per `fc-admission-component/wit/deps/wasmos-admission/control.wit`.
/// Downstream executors look up this exact interface name when
/// dispatching admission decisions; a change here is a breaking
/// change to the admission ABI.
const EXPECTED_EXPORT: &str = "wasmos:admission/control@0.1.0";

fn engine() -> Engine {
    let mut config = Config::new();
    config.wasm_component_model(true);
    Engine::new(&config).expect("wasmtime engine")
}

#[test]
fn wasm_parses_as_component() {
    let engine = engine();
    Component::from_binary(&engine, fc_admission_wasm::WASM)
        .expect("shipped bytes parse as a wasmtime component");
}

#[test]
fn wasm_exports_wasmos_admission_control() {
    let engine = engine();
    let component = Component::from_binary(&engine, fc_admission_wasm::WASM)
        .expect("shipped bytes parse as a wasmtime component");

    let ty = component.component_type();
    let mut export_names: Vec<String> = ty
        .exports(&engine)
        .map(|(name, _)| name.to_string())
        .collect();
    export_names.sort();

    assert!(
        export_names.iter().any(|n| n == EXPECTED_EXPORT),
        "expected `{}` in component exports, got: {:?}",
        EXPECTED_EXPORT,
        export_names,
    );
}

#[test]
fn sha256_hex_matches_actual_bytes() {
    // Re-derive the SHA-256 of the shipped bytes at runtime and
    // assert it matches the SHA256_HEX constant baked in by build.rs.
    // Catches a stale build-script cache or a manual edit to the
    // constant that drifted from the file. This is the byte-identity
    // guarantee operators rely on when pinning a specific admission
    // controller in their trust config.
    let actual = Sha256::digest(fc_admission_wasm::WASM);
    let mut actual_hex = String::with_capacity(64);
    for b in actual.as_slice() {
        actual_hex.push_str(&format!("{:02x}", b));
    }

    assert_eq!(
        fc_admission_wasm::SHA256_HEX,
        actual_hex,
        "SHA256_HEX constant does not match the sha256 of WASM at runtime — \
         build.rs cache is stale or the constant was hand-edited",
    );
    assert_eq!(
        fc_admission_wasm::SHA256_HEX.len(),
        64,
        "SHA-256 hex must be 64 characters",
    );
}

#[test]
fn version_matches_crate_version() {
    assert_eq!(fc_admission_wasm::VERSION, env!("CARGO_PKG_VERSION"));
}
