//! End-to-end smoke tests for the wasmtime-core adapter.
//!
//! Exercises compile -> instantiate -> export lookup -> call for a
//! minimal core module, plus the engine-capabilities surface. The
//! module is provided as raw bytes so we do not depend on the `wat`
//! crate (see Cargo.toml — wasmtime's `wat` feature is deliberately
//! off to keep the dep tree tight).

use wasmcm_adapter_wasmtime_core::{
    WasmtimeCoreEngine, GUEST_DISPATCH_TRAP_NOT_REGISTERED,
};
use wasmcm_host_api::{
    ExternBinding, ExternImport, FuncBinding, FuncType, HostEngine, ImportKey, TrapCode, ValType,
    Value,
};

/// Hand-encoded core module equivalent to:
///
/// ```wat
/// (module (func (export "add") (param i32 i32) (result i32)
///     local.get 0 local.get 1 i32.add))
/// ```
///
/// Layout (41 bytes total):
///   magic + version | type section | function section | export section | code section
const ADD_MODULE: &[u8] = &[
    // Magic "\0asm" and version 1.
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
    // Type section: one functype (i32, i32) -> i32.
    0x01, 0x07, 0x01, 0x60, 0x02, 0x7f, 0x7f, 0x01, 0x7f,
    // Function section: one function, type index 0.
    0x03, 0x02, 0x01, 0x00,
    // Export section: export "add" as function 0.
    0x07, 0x07, 0x01, 0x03, 0x61, 0x64, 0x64, 0x00, 0x00,
    // Code section: func 0 body = local.get 0; local.get 1; i32.add; end.
    0x0a, 0x09, 0x01, 0x07, 0x00, 0x20, 0x00, 0x20, 0x01, 0x6a, 0x0b,
];

/// A single-import module equivalent to:
///
/// ```wat
/// (module
///   (import "host" "cb" (func $cb (param i32) (result i32)))
///   (func (export "trip") (result i32) i32.const 42 call $cb))
/// ```
///
/// Used to prove the import trampoline traps with the documented
/// "guest dispatcher not registered" message.
const IMPORT_TRAMPOLINE_MODULE: &[u8] = &[
    // Magic + version.
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
    // Type section: two functypes.
    //   [0]: (i32) -> (i32)   — the import
    //   [1]: () -> (i32)      — the exported wrapper
    // Contents = 1 (count) + 5 (functype 0) + 4 (functype 1) = 10 bytes.
    0x01, 0x0a, 0x02,
    0x60, 0x01, 0x7f, 0x01, 0x7f,
    0x60, 0x00, 0x01, 0x7f,
    // Import section: (import "host" "cb" (func (type 0))).
    0x02, 0x0b, 0x01,
    0x04, 0x68, 0x6f, 0x73, 0x74, // "host"
    0x02, 0x63, 0x62,             // "cb"
    0x00, 0x00,                   // desc=func, type index 0
    // Function section: one local function of type 1.
    0x03, 0x02, 0x01, 0x01,
    // Export section: export "trip" as function 1 (import is 0).
    0x07, 0x08, 0x01,
    0x04, 0x74, 0x72, 0x69, 0x70, // "trip"
    0x00, 0x01,                   // desc=func, index 1
    // Code section: body = i32.const 42; call 0; end.
    0x0a, 0x08, 0x01,
    0x06,                   // body size
    0x00,                   // no locals
    0x41, 0x2a,             // i32.const 42
    0x10, 0x00,             // call 0
    0x0b,                   // end
];

#[test]
fn compile_instantiate_call_add() {
    let engine = WasmtimeCoreEngine::new().expect("engine construction should succeed");

    let module = engine.compile(ADD_MODULE).expect("compile ADD_MODULE");

    // Cross-check the introspection surface.
    let exports = engine.module_exports(module);
    assert_eq!(exports.len(), 1, "module has exactly one export");
    assert_eq!(exports[0].0, "add");

    let instance = engine.instantiate(module, &[]).expect("no-imports instantiate");
    let add = engine
        .instance_export_func(instance, "add")
        .expect("export lookup should not fail")
        .expect("'add' export should exist as a function");

    let ty = engine.func_type_of(add);
    assert_eq!(
        ty,
        FuncType {
            params: vec![ValType::I32, ValType::I32],
            results: vec![ValType::I32],
        }
    );

    let result = engine
        .call(add, &[Value::I32(2), Value::I32(3)])
        .expect("call should succeed");
    assert_eq!(result, vec![Value::I32(5)]);
}

#[test]
fn engine_capabilities_report_expected_core_proposals() {
    let engine = WasmtimeCoreEngine::new().expect("engine construction should succeed");
    let caps = engine.engine_capabilities();

    // The task's assert list: proposals we DO advertise.
    assert!(caps.multi_value, "multi_value must be on");
    assert!(caps.reference_types, "reference_types must be on");
    assert!(caps.bulk_memory, "bulk_memory must be on");
    assert!(caps.multi_memory, "multi_memory must be on");
    assert!(caps.simd, "simd must be on");
    assert!(caps.tail_call, "tail_call must be on");

    // Proposals we deliberately do NOT enable (guarded by cargo features
    // that we didn't turn on). If wasmtime later starts reporting these
    // as on-by-default, this assertion catches drift.
    assert!(!caps.memory64, "memory64 is off in this feature set");
    assert!(!caps.threads, "threads is off in this feature set");
    assert!(!caps.exceptions, "exceptions is off in this feature set");
}

#[test]
fn compile_rejects_bad_magic() {
    let engine = WasmtimeCoreEngine::new().expect("engine construction should succeed");
    // Zero bytes cannot be a valid module.
    let err = engine
        .compile(&[0x00, 0x00, 0x00, 0x00])
        .expect_err("garbage bytes must not compile");
    // We don't assert on the exact variant — different wasmtime patches
    // classify this as Malformed vs Invalid vs Compile. The important
    // property is that it's surfaced, not swallowed.
    let s = err.to_string();
    assert!(
        s.contains("module") || s.contains("parse") || s.contains("magic"),
        "error message should mention the module problem: {s}"
    );
}

#[test]
fn stale_handle_rejected() {
    let engine = WasmtimeCoreEngine::new().expect("engine construction should succeed");
    // A handle we never issued.
    let bogus = wasmcm_host_api::ModuleHandle::new(0xffff, 0xffff);
    let imports = engine.module_imports(bogus);
    assert!(imports.is_empty(), "stale handle yields empty imports list");
}

#[test]
fn function_import_trampoline_traps_when_no_dispatch_installed() {
    let engine = WasmtimeCoreEngine::new().expect("engine construction should succeed");
    let module = engine
        .compile(IMPORT_TRAMPOLINE_MODULE)
        .expect("compile IMPORT_TRAMPOLINE_MODULE");

    let imports = vec![ExternImport {
        key: ImportKey {
            module: "host".into(),
            name: "cb".into(),
        },
        binding: ExternBinding::Func(FuncBinding {
            ty: FuncType {
                params: vec![ValType::I32],
                results: vec![ValType::I32],
            },
            callback_id: 7,
        }),
    }];

    let instance = engine
        .instantiate(module, &imports)
        .expect("instantiate with one func import");
    let trip = engine
        .instance_export_func(instance, "trip")
        .expect("export lookup should not fail")
        .expect("'trip' export should exist");

    let err = engine.call(trip, &[]).expect_err("trampoline should trap");
    match err {
        wasmcm_host_api::Error::Trap(TrapCode::Other(msg)) => {
            assert!(
                msg.contains(GUEST_DISPATCH_TRAP_NOT_REGISTERED),
                "trap message should carry the documented text; got: {msg}"
            );
        }
        other => panic!("expected TrapCode::Other, got {other:?}"),
    }
}

/// Regression test for M2 wasmtime-core review finding #9 (result
/// buffer pre-seeded with `Val::I32(0)` regardless of type).
///
/// Prior to the fix, `call()` seeded every result slot with `Val::I32(0)`,
/// which caused wasmtime 47's `Func::call` to reject any function whose
/// declared results were not all `i32` (wasmtime checks the buffer's
/// element types match the func signature at call entry). This module
/// returns `f64`; without the fix it fails inside wasmtime before the
/// guest body ever runs.
#[test]
fn call_returns_f64() {
    // (module (func (export "pi") (result f64) f64.const 42.0))
    const RETURN_F64_MODULE: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        // Type section: () -> (f64) — content is 5 bytes:
        //   01 (count) 60 (form) 00 (no params) 01 (1 result) 7c (f64).
        0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7c,
        // Function section: 1 function of type 0
        0x03, 0x02, 0x01, 0x00,
        // Export section: "pi" as func 0
        0x07, 0x06, 0x01, 0x02, 0x70, 0x69, 0x00, 0x00,
        // Code section: body = no locals, f64.const 42.0 (LE bytes),
        // end. Body size = 1 (locals) + 1 (opcode) + 8 (const) + 1 (end)
        // = 11 bytes.
        0x0a, 0x0d, 0x01, 0x0b, 0x00,
        0x44, // f64.const
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x45, 0x40, // 42.0 as f64 LE
        0x0b, // end
    ];
    let engine = WasmtimeCoreEngine::new().expect("engine construction");
    let module = engine.compile(RETURN_F64_MODULE).expect("compile f64 module");
    let instance = engine.instantiate(module, &[]).expect("instantiate");
    let pi = engine
        .instance_export_func(instance, "pi")
        .expect("export lookup")
        .expect("'pi' export exists");

    let result = engine.call(pi, &[]).expect("call should succeed");
    assert_eq!(result, vec![Value::F64(42.0)]);
}

/// Companion to the previous test: exercises a multi-value return
/// `(i32, i64)`, which needs both the correct buffer type for slot 0
/// (i32) AND slot 1 (i64). The old single-arm `Val::I32(0)` seeding
/// wasn't wrong for slot 0 but was wrong for slot 1 — the whole
/// buffer needed per-slot type accuracy.
#[test]
fn call_returns_multi_value_pair() {
    // (module (func (export "pair") (result i32 i64)
    //   i32.const 7 i64.const 9))
    const RETURN_PAIR_MODULE: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        // Type section: () -> (i32, i64) — content is 6 bytes:
        //   01 (count) 60 00 (no params) 02 7f 7e (i32, i64 results).
        0x01, 0x06, 0x01, 0x60, 0x00, 0x02, 0x7f, 0x7e,
        // Function section
        0x03, 0x02, 0x01, 0x00,
        // Export section: "pair" as func 0
        0x07, 0x08, 0x01, 0x04, 0x70, 0x61, 0x69, 0x72, 0x00, 0x00,
        // Code section: body = 00 41 07 42 09 0b = 6 bytes
        0x0a, 0x08, 0x01, 0x06, 0x00, 0x41, 0x07, 0x42, 0x09, 0x0b,
    ];
    let engine = WasmtimeCoreEngine::new().expect("engine construction");
    let module = engine.compile(RETURN_PAIR_MODULE).expect("compile pair module");
    let instance = engine.instantiate(module, &[]).expect("instantiate");
    let pair = engine
        .instance_export_func(instance, "pair")
        .expect("export lookup")
        .expect("'pair' export exists");

    let result = engine.call(pair, &[]).expect("call should succeed");
    assert_eq!(result, vec![Value::I32(7), Value::I64(9)]);
}

/// Regression test for M2 wasmtime-core review finding #5 (externref
/// values are entirely unimplemented on both sides).
///
/// Round-trips a `Value::ExternRef(Some(id))` through an identity
/// function typed `(externref) -> (externref)`. Prior to the fix,
/// `value_to_wasmtime` returned `Error::UnsupportedFeature` for any
/// `ExternRef` argument — so this call failed before dispatch. With
/// the fix, the id survives the round-trip verbatim.
#[test]
fn externref_id_round_trip_through_identity_func() {
    // (module (func (export "id") (param externref) (result externref)
    //   local.get 0))
    const EXTERNREF_ID_MODULE: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        // Type section: (externref) -> (externref) — content is 6
        // bytes: 01 (count) 60 (form) 01 6f (params) 01 6f (results).
        // 0x6f is the externref valtype in the reference-types proposal.
        0x01, 0x06, 0x01, 0x60, 0x01, 0x6f, 0x01, 0x6f,
        // Function section
        0x03, 0x02, 0x01, 0x00,
        // Export section: "id" as func 0
        0x07, 0x06, 0x01, 0x02, 0x69, 0x64, 0x00, 0x00,
        // Code section: body = 00 20 00 0b = 4 bytes
        0x0a, 0x06, 0x01, 0x04, 0x00, 0x20, 0x00, 0x0b,
    ];
    let engine = WasmtimeCoreEngine::new().expect("engine construction");
    let module = engine.compile(EXTERNREF_ID_MODULE).expect("compile externref id module");
    let instance = engine.instantiate(module, &[]).expect("instantiate");
    let id_fn = engine
        .instance_export_func(instance, "id")
        .expect("export lookup")
        .expect("'id' export exists");

    // Non-null id: the u64 payload must round-trip verbatim.
    let out = engine
        .call(id_fn, &[Value::ExternRef(Some(0xdead_beef_1234_5678))])
        .expect("externref call should succeed after fix");
    assert_eq!(out, vec![Value::ExternRef(Some(0xdead_beef_1234_5678))]);

    // Null externref: also survives round-trip and is distinguishable
    // from a Some(id) result on the way back.
    let out_null = engine
        .call(id_fn, &[Value::ExternRef(None)])
        .expect("null externref call should succeed");
    assert_eq!(out_null, vec![Value::ExternRef(None)]);
}

#[test]
fn memory_read_write_roundtrip() {
    // (module (memory (export "mem") 1))
    let mem_module: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        // memory section: one memory of min=1
        0x05, 0x03, 0x01, 0x00, 0x01,
        // export "mem" as memory 0
        0x07, 0x07, 0x01, 0x03, 0x6d, 0x65, 0x6d, 0x02, 0x00,
    ];
    let engine = WasmtimeCoreEngine::new().expect("engine construction should succeed");
    let module = engine.compile(mem_module).expect("compile memory module");
    let inst = engine.instantiate(module, &[]).expect("instantiate");
    let mem = engine
        .instance_export_memory(inst, "mem")
        .expect("export lookup")
        .expect("'mem' should be a memory export");

    engine
        .memory_write(mem, 100, &[0xde, 0xad, 0xbe, 0xef])
        .expect("bulk write");
    let read = engine.memory_read(mem, 100, 4).expect("bulk read");
    assert_eq!(read, vec![0xde, 0xad, 0xbe, 0xef]);

    engine.memory_write_u32(mem, 200, 0xcafe_babe).expect("typed write");
    assert_eq!(
        engine.memory_read_u32(mem, 200).expect("typed read"),
        0xcafe_babe
    );

    // Out-of-bounds must surface as an error, not a panic.
    let end = engine.memory_size_pages(mem) * 65536;
    assert!(matches!(
        engine.memory_read_u8(mem, end),
        Err(wasmcm_host_api::Error::Io(_))
    ));
}
