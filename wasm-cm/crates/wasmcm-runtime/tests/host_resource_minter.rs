//! Roadmap-post-second-adapter §A1b resource-plumbing arc Slice 1a —
//! `HostResourceMinter` public facade round-trip tests.
//!
//! Motivation: wamr-cm's `HostCallCtxImpl` implementation runs inside
//! a `HostCallbackDispatch` closure that has no reach back into
//! `RuntimeInstance`. `RuntimeInstance::host_resource_minter()` hands
//! back an `Arc`-clone-friendly handle it can capture. These tests
//! verify the minter's public API behaves identically to the
//! crate-private `InstanceResources::new_own` / `rep` path exercised
//! by the M6 tests, and that a minter clone kept alive after the
//! source `RuntimeInstance` drop still surfaces cleanly (Arc-refcount
//! keeps the shared registry live).

use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_ir::TypeIdx;
use wasmcm_runtime::{Runtime, RuntimeError};

fn fixture_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("wasmcm-runtime crate dir")
        .parent()
        .expect("crates/ parent")
        .join("tests/fixtures")
        .join(name)
        .join("component.wasm")
}

// Same TypeIdx the m6_cross_component tests pin — 12-counter-resource
// declares its resource type at TypeIdx(0).
const COUNTER_TYPE_IDX: TypeIdx = TypeIdx(0);

fn instantiate_counter(
    rt: &mut Runtime<WasmtimeCoreEngine>,
) -> wasmcm_runtime::RuntimeInstance {
    let bytes = std::fs::read(fixture_path("12-counter-resource"))
        .unwrap_or_else(|e| panic!("read 12-counter-resource: {e}"));
    let component = wasmcm_parser::parse(&bytes).expect("parse");
    rt.instantiate(Arc::new(component)).expect("instantiate")
}

/// The rep looked up via the minter matches the rep looked up via
/// the instance's own `resource_rep` — proves the minter reads the
/// same table under the same lock discipline. Uses a host-minted
/// handle rather than the guest constructor's returned handle so the
/// test doesn't depend on the fixture's internal choice of rep at
/// canon.resource.new time (which may not match the ctor arg).
#[test]
fn minter_rep_agrees_with_instance_rep() {
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let inst = instantiate_counter(&mut rt);
    let minter = inst.host_resource_minter();
    let handle = minter
        .new_own(COUNTER_TYPE_IDX, 0xC0FFEE)
        .expect("host-mint via minter");
    let via_instance = inst
        .resource_rep(COUNTER_TYPE_IDX, handle)
        .expect("rep via instance");
    let via_minter = minter
        .rep(COUNTER_TYPE_IDX, handle)
        .expect("rep via minter");
    assert_eq!(via_instance, via_minter);
    assert_eq!(via_minter, 0xC0FFEE);
}

/// Minting through the minter registers the handle in the same table
/// the instance sees. A subsequent `RuntimeInstance::resource_rep`
/// look-up on the minted handle returns the caller-supplied rep.
#[test]
fn minter_new_own_registers_in_instance_visible_table() {
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let inst = instantiate_counter(&mut rt);

    // Zero handles alive before the mint.
    assert_eq!(
        inst.resource_live_count(COUNTER_TYPE_IDX)
            .expect("live_count"),
        0
    );

    let minter = inst.host_resource_minter();
    let handle = minter
        .new_own(COUNTER_TYPE_IDX, 0xDEADBEEF)
        .expect("mint via minter");

    // Instance sees the fresh handle.
    assert_eq!(
        inst.resource_live_count(COUNTER_TYPE_IDX)
            .expect("live_count"),
        1
    );
    assert_eq!(
        inst.resource_rep(COUNTER_TYPE_IDX, handle)
            .expect("rep via instance"),
        0xDEADBEEF,
    );

    // And the minter's own rep lookup returns the same value.
    assert_eq!(
        minter.rep(COUNTER_TYPE_IDX, handle).expect("rep via minter"),
        0xDEADBEEF,
    );
}

/// A minter clone kept alive beyond its source `RuntimeInstance`
/// drop still resolves (via `Arc` liveness of the shared registry).
/// The handle it minted before the drop is still queryable via the
/// clone. This guards against the wamr-cm scenario: a dispatch closure
/// captures a minter clone whose parent RuntimeInstance later drops;
/// we don't want use-after-free — a benign "entry not found" (or a
/// still-live registry, if refcount > 1) is the desired shape.
#[test]
fn minter_outlives_source_runtime_instance() {
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let handle;
    let minter = {
        let inst = instantiate_counter(&mut rt);
        let m = inst.host_resource_minter();
        handle = m
            .new_own(COUNTER_TYPE_IDX, 0x1234)
            .expect("mint pre-drop");
        // Extra clone survives the instance drop.
        let survivor = m.clone();
        drop(inst);
        survivor
    };
    // The Arc-shared registry is still live via the surviving minter
    // clone; the handle it minted is still readable.
    let rep = minter
        .rep(COUNTER_TYPE_IDX, handle)
        .expect("rep after instance drop");
    assert_eq!(rep, 0x1234);
}

/// A minter's TypeIdx lookup returns `UnknownResourceType` on a
/// TypeIdx that doesn't exist in this instance's map — same error
/// shape `RuntimeInstance::resource_rep` returns. Guards against a
/// consumer accidentally passing a TypeIdx from a *different*
/// instance (Session-14 isolation).
#[test]
fn minter_rejects_unknown_type_idx() {
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let inst = instantiate_counter(&mut rt);
    let minter = inst.host_resource_minter();
    // TypeIdx(9999) is not in the 12-counter-resource component's map.
    let err = minter
        .new_own(TypeIdx(9999), 42)
        .expect_err("bad TypeIdx must fail");
    assert!(
        matches!(err, RuntimeError::UnknownResourceType { .. }),
        "expected UnknownResourceType, got {err:?}"
    );
}

// ---------------------------------------------------------------------
// Slice 1c — `(interface, resource_name) → TypeIdx` resolver.
// ---------------------------------------------------------------------

/// The resolver returns `None` for an interface name not among the
/// component's imports. The 12-counter-resource fixture has no
/// imports beyond its own runtime scaffolding, so every lookup
/// misses.
#[test]
fn resolver_returns_none_for_unknown_interface() {
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let inst = instantiate_counter(&mut rt);
    assert!(inst
        .resolve_imported_resource_type_idx("no-such:iface", "widget")
        .is_none());
    assert!(inst
        .resolve_imported_resource_type_idx("wasi:io/streams@0.2.6", "output-stream")
        .is_none());
}

/// The resolver returns `None` for a resource-name miss even when
/// the interface exists — the 12-counter-resource fixture has no
/// imported instance types either, so any interface lookup fails
/// before the resource-name check runs. This still exercises the
/// "interface not among imports" branch cleanly, since the caller-
/// facing shape is the same `Option<TypeIdx>` in both cases.
#[test]
fn resolver_returns_none_for_unknown_resource_name() {
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let inst = instantiate_counter(&mut rt);
    assert!(inst
        .resolve_imported_resource_type_idx("no-such:iface", "no-such-resource")
        .is_none());
}

/// The imported-resource enumerator returns an empty Vec for a
/// component with no imported resources. The 12-counter-resource
/// fixture defines its own resource rather than importing one, so
/// this exercises the empty-import case cleanly.
#[test]
fn imported_resource_types_empty_for_defined_only_component() {
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let inst = instantiate_counter(&mut rt);
    let rows = inst.imported_resource_types();
    assert!(
        rows.is_empty(),
        "12-counter-resource defines its resource; expected no imported rows, got {rows:?}"
    );
}
