//! Inline component/module fixtures the conformance suite generates
//! on demand.
//!
//! Deliberately does NOT depend on `runtime/fixtures/` — that crate
//! (Phase 3b) builds real cargo-component guests. Here we only use
//! WAT that `wat::parse_str` can render at runtime, so the
//! conformance crate compiles in a stock Rust environment without
//! cargo-component installed.
//!
//! Every fixture is a plain `Bytes` blob — the conformance checks
//! wrap it in [`wasmos_runtime_api::ComponentSource::Bytes`] with a
//! descriptive name.

use bytes::Bytes;

/// The smallest legal component — no imports, no exports. Serves as
/// the "control" input for compile + instantiate path tests.
pub fn empty_component() -> Bytes {
    Bytes::from(wat::parse_str("(component)").expect("wat::parse_str on empty component"))
}

/// The smallest legal core module — no imports, no exports.
pub fn empty_module() -> Bytes {
    Bytes::from(wat::parse_str("(module)").expect("wat::parse_str on empty module"))
}

/// Deliberately malformed bytes — not a WebAssembly binary at all.
/// Compilation MUST reject with [`wasmos_runtime_api::RuntimeError::Compilation`],
/// not a panic and not any other variant.
pub fn malformed_bytes() -> Bytes {
    Bytes::from_static(b"this is definitely not wasm")
}

/// Precompiled-artefact stub carrying a `runtime = "wasmer"` tag.
/// Even before the deserialise attempt, the LTS adapter MUST reject
/// this at the (runtime name, version) triple check because it did
/// not produce the bytes. Payload bytes are irrelevant — they're
/// never read.
pub fn precompiled_from_wrong_runtime() -> (Bytes, &'static str, &'static str) {
    (Bytes::from_static(b"pretend-precompiled-bytes"), "wasmer", "6.0.0")
}

/// A minimal component that exports `add(u32, u32) -> u32` via a
/// canonical lift over an inline core module. Used by the
/// `invocation.call_export_*` conformance checks — the smallest
/// possible component that exercises the dynamic-invoke Value
/// marshalling path end-to-end.
pub fn add_component() -> Bytes {
    let wat = r#"
        (component
          (core module $m
            (func (export "add") (param i32 i32) (result i32)
              local.get 0
              local.get 1
              i32.add))
          (core instance $i (instantiate $m))
          (func (export "add") (param "a" u32) (param "b" u32) (result u32)
            (canon lift (core func $i "add"))))
    "#;
    Bytes::from(wat::parse_str(wat).expect("wat::parse_str on add component"))
}
