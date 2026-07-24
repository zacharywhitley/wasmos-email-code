//! Tests for the guest-dispatch protocol scaffolding.
//!
//! Covers:
//! - Frame-layout helpers per dispatcher-frame v1 §Layout
//! - `HostGuestDispatch::new` validates the dispatcher's export
//!   signature and returns a real resource
//! - `HostCoreInstance::instantiate` with non-empty imports returns
//!   a well-scoped Unsupported error pointing at the shared-Store
//!   refactor

use wasmcm_cm_host::bindings::wasmcm::host::core_engine as ce;
use wasmcm_cm_host::{
    guest_dispatch::{frame_layout, frame_offsets, value_align, value_bytes},
    CoreEngineHostView,
};
use wasmtime::component::ResourceTable;
use wasmtime::{Config, Engine};

fn engine() -> Engine {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    Engine::new(&cfg).unwrap()
}

#[test]
fn empty_frame_layout() {
    let (size, align) = frame_layout(&[]);
    assert_eq!(size, 0);
    assert_eq!(align, 1);
    let (offsets, size, align) = frame_offsets(&[]);
    assert!(offsets.is_empty());
    assert_eq!(size, 0);
    assert_eq!(align, 1);
}

#[test]
fn i32_frame() {
    let (size, align) = frame_layout(&[ce::CoreValType::I32]);
    assert_eq!(size, 4);
    assert_eq!(align, 4);
}

#[test]
fn i32_i64_frame_has_padding() {
    // i32 at 0 (4 bytes), pad 4 bytes, i64 at 8 (8 bytes) = 16 total
    // frame align = 8 (from i64)
    let types = [ce::CoreValType::I32, ce::CoreValType::I64];
    let (offsets, size, align) = frame_offsets(&types);
    assert_eq!(offsets, vec![0, 8]);
    assert_eq!(size, 16);
    assert_eq!(align, 8);
}

#[test]
fn v128_frame_dominates_alignment() {
    let types = [
        ce::CoreValType::I32,
        ce::CoreValType::V128,
        ce::CoreValType::I32,
    ];
    let (offsets, size, align) = frame_offsets(&types);
    // i32 at 0 (4 bytes), pad 12 bytes, v128 at 16 (16 bytes), i32 at 32 (4 bytes)
    // = 36, rounded up to 48 (frame align = 16)
    assert_eq!(offsets, vec![0, 16, 32]);
    assert_eq!(size, 48);
    assert_eq!(align, 16);
}

#[test]
fn value_size_align_table_matches_spec() {
    assert_eq!(value_bytes(&ce::CoreValType::I32), 4);
    assert_eq!(value_align(&ce::CoreValType::I32), 4);
    assert_eq!(value_bytes(&ce::CoreValType::I64), 8);
    assert_eq!(value_align(&ce::CoreValType::I64), 8);
    assert_eq!(value_bytes(&ce::CoreValType::F32), 4);
    assert_eq!(value_bytes(&ce::CoreValType::F64), 8);
    assert_eq!(value_bytes(&ce::CoreValType::V128), 16);
    assert_eq!(value_align(&ce::CoreValType::V128), 16);
    assert_eq!(value_bytes(&ce::CoreValType::Funcref), 8);
    assert_eq!(value_bytes(&ce::CoreValType::Externref), 8);
}

#[test]
fn guest_dispatch_new_validates_export_signature() {
    let engine = engine();
    let mut table = ResourceTable::new();
    let mut view = CoreEngineHostView {
        engine: engine.clone(),
        table: &mut table,
    };

    // A module with the correct wasmcm_dispatch signature
    // (i64, i32) -> i32
    let wat_good = br#"
        (module
          (func (export "wasmcm_dispatch") (param i64 i32) (result i32)
            i32.const 42))
    "#;
    let bytes = wat::parse_bytes(wat_good).unwrap().into_owned();
    let module = <CoreEngineHostView as ce::Host>::compile(&mut view, bytes).unwrap();
    let instance =
        <CoreEngineHostView as ce::Host>::instantiate(&mut view, module, vec![]).unwrap();
    let gd = <CoreEngineHostView as ce::HostGuestDispatch>::new(
        &mut view,
        instance,
        "wasmcm_dispatch".to_string(),
    );
    // rep != 0 means real resource (validation passed)
    assert_ne!(gd.rep(), 0, "valid dispatcher should register");
}

#[test]
fn guest_dispatch_new_rejects_bad_signature() {
    let engine = engine();
    let mut table = ResourceTable::new();
    let mut view = CoreEngineHostView {
        engine: engine.clone(),
        table: &mut table,
    };

    // Wrong signature: () -> i32 instead of (i64, i32) -> i32
    let wat_bad = br#"
        (module
          (func (export "wasmcm_dispatch") (result i32)
            i32.const 42))
    "#;
    let bytes = wat::parse_bytes(wat_bad).unwrap().into_owned();
    let module = <CoreEngineHostView as ce::Host>::compile(&mut view, bytes).unwrap();
    let instance =
        <CoreEngineHostView as ce::Host>::instantiate(&mut view, module, vec![]).unwrap();
    let gd = <CoreEngineHostView as ce::HostGuestDispatch>::new(
        &mut view,
        instance,
        "wasmcm_dispatch".to_string(),
    );
    // rep == 0 = sentinel-invalid resource (validation rejected)
    assert_eq!(
        gd.rep(),
        0,
        "wrong-signature dispatcher should sentinel to rep=0"
    );
}

#[test]
fn instantiate_with_imports_returns_precise_unsupported() {
    let engine = engine();
    let mut table = ResourceTable::new();
    let mut view = CoreEngineHostView {
        engine: engine.clone(),
        table: &mut table,
    };

    // Module that imports a memory
    let wat = br#"
        (module
          (import "env" "mem" (memory 1)))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();
    let module = <CoreEngineHostView as ce::Host>::compile(&mut view, bytes).unwrap();

    // Fake import binding (rep doesn't need to be valid — we test the
    // early-return before any resource lookup)
    let import = ce::ExternImport {
        key: ce::ImportKey {
            module: "env".to_string(),
            name: "mem".to_string(),
        },
        binding: ce::ExternBinding::Memory(wasmtime::component::Resource::new_borrow(1)),
    };

    let err = <CoreEngineHostView as ce::Host>::instantiate(&mut view, module, vec![import])
        .unwrap_err();
    let ce::Error::UnsupportedFeature(msg) = err else {
        panic!("expected UnsupportedFeature error");
    };
    assert!(
        msg.contains("shared-Store refactor"),
        "message should point at the required refactor, got: {msg}"
    );
}
