//! Phase-4 headline deliverable — the empirical demonstration that
//! [`WasmtimeNativeComponentRuntime`] boots a real component through
//! `wasmtime::component::*`.
//!
//! # The claim under test
//!
//! The ADR-014 `wasmtime-native` provider is a thin wrapper around
//! wasmtime's native Component Model implementation: `compile` and
//! `instantiate` are real, not stubs. This test proves that by
//! driving a known-good component (the `tests/fixtures/01-scalar/`
//! canonical-lift fixture) through the trait surface and asserting
//! both steps succeed.
//!
//! # What the test proves
//!
//! 1. [`WasmtimeNativeComponentRuntime::new`] configures a wasmtime
//!    `Engine` with the `component-model` feature enabled — required
//!    for [`Component::from_binary`] to accept a real component blob.
//! 2. [`ComponentRuntime::compile`] on the native provider is
//!    functional: it accepts the 147-byte `01-scalar` component
//!    (add: u32 u32 -> u32) and returns an opaque handle.
//! 3. [`ComponentRuntime::instantiate`] with the empty [`ImportBag`]
//!    (Phase-1 placeholder shape) successfully instantiates the
//!    imports-free fixture — proof the native path composes at the
//!    Component Model level, not just the Core Wasm level.
//! 4. [`ComponentRuntime::describe`] returns exactly the
//!    [`ProviderInfo`] the ADR-014 taxonomy prescribes for the
//!    `wasmtime-native` slot.
//!
//! [`Component::from_binary`]: wasmtime::component::Component::from_binary

use std::path::PathBuf;

use wasmcm_host_wasmtime_native::WasmtimeNativeComponentRuntime;
use wasmcm_runtime_api::{
    ComponentRuntime, ComponentValue, ImportBag, ProviderKind, COMPONENT_RUNTIME_WIT_VERSION,
};

fn workspace_root() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop(); // hosts/
    p.pop(); // <workspace>
    p
}

/// The 01-scalar fixture: a component with a single exported
/// `add: func(a: u32, b: u32) -> u32`. Imports-free — instantiates
/// cleanly against an empty linker.
fn scalar_component_path() -> PathBuf {
    workspace_root().join("tests/fixtures/01-scalar/component.wasm")
}

/// Phase-4 headline test. See module doc.
#[test]
fn wasmtime_native_boots_scalar_component_end_to_end() {
    // --- 0. Provider constructs cleanly with component-model enabled.
    let mut rt = WasmtimeNativeComponentRuntime::new().expect("provider setup");

    // --- 1. describe() matches the ADR-014 taxonomy exactly.
    let info = rt.describe();
    assert_eq!(info.name, "wasmtime-native");
    assert_eq!(info.kind, ProviderKind::Native);
    assert_eq!(
        info.core_runtime, None,
        "native providers must not report a Core-runtime substrate — \
         wasmtime owns CM semantics natively on this path"
    );
    assert_eq!(info.wit_version, COMPONENT_RUNTIME_WIT_VERSION);

    // --- 2. Compile the 01-scalar component through the real
    //     `Component::from_binary` path.
    let path = scalar_component_path();
    assert!(
        path.exists(),
        "01-scalar fixture missing at {} — the repo's checked-in \
         test fixtures should always be present",
        path.display(),
    );
    let bytes = std::fs::read(&path).expect("read 01-scalar component.wasm");
    let component = rt
        .compile(&bytes)
        .expect("wasmtime-native compile on 01-scalar (imports-free fixture)");

    // --- 3. Instantiate through the native `Linker::instantiate`
    //     path with the Phase-1 empty ImportBag.
    let imports = ImportBag::default();
    let _instance = rt.instantiate(&component, &imports).expect(
        "wasmtime-native instantiate on 01-scalar — imports-free fixture \
         must succeed against an empty ImportBag",
    );

    // --- 4. describe() is stable across calls (introspection-layer
    //     contract per ADR-014 §Provider descriptor).
    let info2 = rt.describe();
    assert_eq!(info, info2);
}

/// ADR-014 real-body test — drives the scalar-add fixture end-to-end
/// through `get_export` + `call` on the native provider. Confirms
/// the wasmtime::component::Val ↔ ComponentValue conversion path and
/// that Func::call fires correctly.
#[test]
fn wasmtime_native_calls_scalar_add_end_to_end() {
    let mut rt = WasmtimeNativeComponentRuntime::new().expect("provider setup");
    let bytes = std::fs::read(scalar_component_path()).expect("read 01-scalar component");
    let component = rt.compile(&bytes).expect("compile");
    let instance = rt
        .instantiate(&component, &ImportBag::new())
        .expect("instantiate");
    let func = rt.get_export(&instance, "add").expect("get_export 'add'");
    let out = rt
        .call(
            &func,
            &[ComponentValue::U32(11), ComponentValue::U32(31)],
        )
        .expect("call 'add'");
    assert_eq!(out, vec![ComponentValue::U32(42)]);
}
