//! Tests for the guest-dispatch protocol scaffolding + cross-instance
//! imports (shared-Store refactor).
//!
//! Covers:
//! - Frame-layout helpers per dispatcher-frame v1 §Layout
//! - `HostGuestDispatch::new` validates the dispatcher's export
//!   signature and returns a real resource
//! - `HostCoreInstance::instantiate` with a cross-instance memory
//!   binding composes correctly (shared Store)
//! - `HostCoreInstance::instantiate` with a function binding still
//!   returns Unsupported (deferred)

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
        dispatcher: None,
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
        dispatcher: None,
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
fn instantiate_with_function_import_without_registry_errors_helpfully() {
    // With `dispatcher: None`, function-binding imports return an
    // Unlinkable error pointing the caller at how to enable them.
    let engine = engine();
    let mut table = ResourceTable::new();
    let mut view = CoreEngineHostView {
        engine: engine.clone(),
        table: &mut table,
        dispatcher: None,
    };

    let wat = br#"
        (module
          (import "env" "cb" (func (param i32) (result i32))))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();
    let module = <CoreEngineHostView as ce::Host>::compile(&mut view, bytes).unwrap();

    let import = ce::ExternImport {
        key: ce::ImportKey {
            module: "env".to_string(),
            name: "cb".to_string(),
        },
        binding: ce::ExternBinding::Function(ce::FuncBinding {
            type_: ce::FuncType {
                params: vec![ce::CoreValType::I32],
                results: vec![ce::CoreValType::I32],
            },
            callback_id: 0,
        }),
    };

    let err = <CoreEngineHostView as ce::Host>::instantiate(&mut view, module, vec![import])
        .unwrap_err();
    let ce::Error::Unlinkable(msg) = err else {
        panic!("expected Unlinkable error, got: {err:?}");
    };
    assert!(
        msg.contains("DispatcherRegistry") || msg.contains("dispatcher"),
        "message should point at the dispatcher setup gap, got: {msg}"
    );
}

#[test]
fn cross_instance_memory_binding_composes() {
    // Instance A exports a memory. Instance B imports it. Writing to A's
    // memory from the host must be visible when B reads from its imported
    // memory (they are the same wasmtime::Memory in the same Store).
    let engine = engine();
    let mut table = ResourceTable::new();
    let mut view = CoreEngineHostView {
        engine: engine.clone(),
        table: &mut table,
        dispatcher: None,
    };

    // Provider: exports a memory (min 1 page).
    let wat_a = br#"
        (module
          (memory (export "mem") 1))
    "#;
    let bytes_a = wat::parse_bytes(wat_a).unwrap().into_owned();
    let mod_a = <CoreEngineHostView as ce::Host>::compile(&mut view, bytes_a).unwrap();
    let inst_a =
        <CoreEngineHostView as ce::Host>::instantiate(&mut view, mod_a, vec![]).unwrap();
    let mem_a = <CoreEngineHostView as ce::Host>::instance_export_memory(
        &mut view,
        inst_a,
        "mem".to_string(),
    )
    .unwrap()
    .expect("A exports mem");

    // Consumer: imports "env.mem" (memory) and exports a `read` function
    // that returns the i32 at offset 0.
    let wat_b = br#"
        (module
          (import "env" "mem" (memory 1))
          (func (export "read") (result i32)
            i32.const 0
            i32.load))
    "#;
    let bytes_b = wat::parse_bytes(wat_b).unwrap().into_owned();
    let mod_b = <CoreEngineHostView as ce::Host>::compile(&mut view, bytes_b).unwrap();

    // Snapshot the borrowed handle of A's memory to feed into B's imports.
    let mem_a_borrow = wasmtime::component::Resource::<ce::Memory>::new_borrow(mem_a.rep());

    let import = ce::ExternImport {
        key: ce::ImportKey {
            module: "env".to_string(),
            name: "mem".to_string(),
        },
        binding: ce::ExternBinding::Memory(wasmtime::component::Resource::new_borrow(mem_a.rep())),
    };
    let inst_b =
        <CoreEngineHostView as ce::Host>::instantiate(&mut view, mod_b, vec![import]).unwrap();

    // Write 0xCAFEBABE to A's memory at offset 0 through the host API.
    <CoreEngineHostView as ce::Host>::memory_write_u32(&mut view, mem_a_borrow, 0, 0xCAFEBABE)
        .expect("write mem");

    // Call B's `read` — should see the same bytes.
    let read_fn = <CoreEngineHostView as ce::Host>::instance_export_func(
        &mut view,
        inst_b,
        "read".to_string(),
    )
    .unwrap()
    .expect("B exports read");
    let results = <CoreEngineHostView as ce::Host>::call(&mut view, read_fn, vec![]).unwrap();
    assert_eq!(results.len(), 1);
    match &results[0] {
        ce::CoreValue::I32(v) => assert_eq!(*v as u32, 0xCAFEBABE),
        other => panic!("unexpected return: {other:?}"),
    }
}

#[test]
fn function_binding_callback_end_to_end() {
    // End-to-end acceptance for the dispatcher-frame v1 wiring:
    //
    // - Dispatcher module exports wasmcm_alloc/dispatch/free + memory.
    //   For callback_id = 7 with a single i32 arg, it increments the
    //   arg by 100 and writes it to the result frame at offset 1024.
    // - Target module imports env.cb: func(i32) -> i32, and exports
    //   `use_cb: func(i32) -> i32` that calls cb(arg).
    //
    // Registering the dispatcher and instantiating the target with a
    // function-binding for cb should route target.use_cb(5) -> cb(5)
    // -> dispatch(callback_id=7, arg=5) -> 105.
    use std::sync::Arc;
    use wasmcm_cm_host::{new_dispatcher_registry, DispatcherRegistry};

    let engine = engine();
    let mut table = ResourceTable::new();
    let registry: DispatcherRegistry = new_dispatcher_registry();

    let mut view = CoreEngineHostView {
        engine: engine.clone(),
        table: &mut table,
        dispatcher: Some(Arc::clone(&registry)),
    };

    // Dispatcher module. Fixed-slot allocator (arg buffer at 32,
    // result buffer at 1024), no-op free.
    //   wasmcm_dispatch reads i32 at arg_ptr+0, adds 100, writes to
    //   1024, returns 1024.
    let dispatcher_wat = br#"
        (module
          (memory (export "memory") 1)
          (func (export "wasmcm_alloc") (param i32 i32) (result i32)
            i32.const 32)
          (func (export "wasmcm_free") (param i32 i32)
            nop)
          (func (export "wasmcm_dispatch") (param i64 i32) (result i32)
            i32.const 1024
            local.get 1
            i32.load offset=0
            i32.const 100
            i32.add
            i32.store offset=0
            i32.const 1024))
    "#;
    let dispatcher_bytes = wat::parse_bytes(dispatcher_wat).unwrap().into_owned();
    let dispatcher_mod =
        <CoreEngineHostView as ce::Host>::compile(&mut view, dispatcher_bytes).unwrap();
    let dispatcher_inst =
        <CoreEngineHostView as ce::Host>::instantiate(&mut view, dispatcher_mod, vec![]).unwrap();

    // Register the dispatcher. This writes to the DispatcherRegistry
    // so subsequent instantiate calls with function-binding imports
    // can look it up.
    let _gd = <CoreEngineHostView as ce::HostGuestDispatch>::new(
        &mut view,
        wasmtime::component::Resource::new_borrow(dispatcher_inst.rep()),
        "wasmcm_dispatch".to_string(),
    );
    assert!(
        registry.lock().unwrap().is_some(),
        "GuestDispatch::new should populate the registry"
    );

    // Target module: imports `env.cb: (i32) -> i32`, calls it in use_cb.
    let target_wat = br#"
        (module
          (import "env" "cb" (func $cb (param i32) (result i32)))
          (func (export "use_cb") (param i32) (result i32)
            local.get 0
            call $cb))
    "#;
    let target_bytes = wat::parse_bytes(target_wat).unwrap().into_owned();
    let target_mod =
        <CoreEngineHostView as ce::Host>::compile(&mut view, target_bytes).unwrap();

    let cb_binding = ce::ExternImport {
        key: ce::ImportKey {
            module: "env".to_string(),
            name: "cb".to_string(),
        },
        binding: ce::ExternBinding::Function(ce::FuncBinding {
            type_: ce::FuncType {
                params: vec![ce::CoreValType::I32],
                results: vec![ce::CoreValType::I32],
            },
            callback_id: 7,
        }),
    };

    let target_inst = <CoreEngineHostView as ce::Host>::instantiate(
        &mut view,
        target_mod,
        vec![cb_binding],
    )
    .expect("instantiate target with function binding");

    let use_cb = <CoreEngineHostView as ce::Host>::instance_export_func(
        &mut view,
        target_inst,
        "use_cb".to_string(),
    )
    .unwrap()
    .expect("target exports use_cb");

    let results =
        <CoreEngineHostView as ce::Host>::call(&mut view, use_cb, vec![ce::CoreValue::I32(5)])
            .expect("call use_cb");
    assert_eq!(results.len(), 1);
    match &results[0] {
        // Expected: dispatcher receives 5, adds 100, returns 105.
        ce::CoreValue::I32(v) => assert_eq!(*v, 105),
        other => panic!("unexpected return: {other:?}"),
    }

    let _ = registry; // silence unused-move lint if any
}
