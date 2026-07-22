//! Milestone-2 exit-criterion integration test.
//!
//! Proves that WasmCM code can drive the full engine surface —
//! compile, instantiate, look up an export, call a function, and
//! round-trip memory — through the [`HostEngine`] trait without
//! depending on any concrete adapter type past construction.

use wasmcm_adapter_mock::{MockEngine, ModuleDescriptor};
use wasmcm_host_api::extern_import::{ExternBinding, ExternImport, FuncBinding};
use wasmcm_host_api::value::{ExternalType, FuncType, ImportKey, MemoryType, ValType};
use wasmcm_host_api::{HostEngine, TrapCode, Value};

/// Full M2 story:
///   register descriptor → compile bytes → instantiate → export
///   lookup → call → memory read/write → capability report.
///
/// Everything past construction is expressed against
/// `dyn HostEngine`, matching how downstream `wasmcm-runtime` code is
/// expected to see the world.
#[test]
fn m2_full_story() {
    let engine = MockEngine::new();

    // 1. Register a descriptor exporting an "add" function
    //    (i32, i32) -> i32 plus a memory named "memory".
    let bytes = b"m2::add.wasm".to_vec();
    let descriptor = ModuleDescriptor::builder()
        .export_func(
            "add",
            FuncType {
                params: vec![ValType::I32, ValType::I32],
                results: vec![ValType::I32],
            },
            |_ctx, args| {
                let Value::I32(a) = args[0] else {
                    return Err(TrapCode::Other("add: bad arg 0".into()));
                };
                let Value::I32(b) = args[1] else {
                    return Err(TrapCode::Other("add: bad arg 1".into()));
                };
                Ok(vec![Value::I32(a.wrapping_add(b))])
            },
        )
        .export_memory(
            "memory",
            MemoryType {
                min_pages: 1,
                max_pages: Some(4),
                shared: false,
                is64: false,
            },
        )
        .build();
    engine.register_module(bytes.clone(), descriptor);

    // Bind the concrete engine to a trait object so the rest of the
    // test cannot accidentally reach for mock-specific API.
    let engine: Box<dyn HostEngine> = Box::new(engine);

    // 2. Compile the (empty-shaped) bytes.
    let module = engine.compile(&bytes).expect("mock compile");

    // 3. Instantiate with no imports.
    let inst = engine.instantiate(module, &[]).expect("mock instantiate");

    // 4. Look up the "add" export as a function handle.
    let add = engine
        .instance_export_func(inst, "add")
        .expect("engine call")
        .expect("add export present");

    // 5. Call add(2, 3) and assert the result is 5.
    let out = engine
        .call(add, &[Value::I32(2), Value::I32(3)])
        .expect("call succeeds");
    assert_eq!(out, vec![Value::I32(5)], "add(2,3) must equal 5");

    // 6. Read / write memory via bulk + typed helpers and assert
    //    round-trip.
    let mem = engine
        .instance_export_memory(inst, "memory")
        .expect("engine call")
        .expect("memory export present");

    // Bulk round trip.
    engine
        .memory_write(mem, 128, b"hello wasmcm")
        .expect("bulk write");
    let got = engine
        .memory_read(mem, 128, b"hello wasmcm".len() as u64)
        .expect("bulk read");
    assert_eq!(got, b"hello wasmcm", "bulk memory round trip");

    // Typed round trip.
    engine
        .memory_write_u32(mem, 0, 0xdead_beef)
        .expect("typed write u32");
    assert_eq!(
        engine.memory_read_u32(mem, 0).expect("typed read u32"),
        0xdead_beef,
        "typed memory round trip",
    );

    // 7. Report engine capabilities. The default mock advertises
    //    every proposal; downstream code must be able to read that.
    let caps = engine.engine_capabilities();
    assert!(caps.multi_value, "mock claims multi-value by default");
    assert!(caps.simd, "mock claims SIMD by default");
    assert!(caps.reference_types, "mock claims reference types");
}

/// Instantiation with a function import routes to the caller's
/// dispatcher — same story as the future runtime will drive.
#[test]
fn m2_dispatched_import_invocation() {
    let engine = MockEngine::new();

    // The imported function multiplies its two i32 args.
    engine.register_callback(11, |args| {
        let Value::I32(a) = args[0] else {
            return Err(TrapCode::Other("mul: bad arg 0".into()));
        };
        let Value::I32(b) = args[1] else {
            return Err(TrapCode::Other("mul: bad arg 1".into()));
        };
        Ok(vec![Value::I32(a.wrapping_mul(b))])
    });

    let func_ty = FuncType {
        params: vec![ValType::I32, ValType::I32],
        results: vec![ValType::I32],
    };

    let descriptor = ModuleDescriptor::builder()
        .import("env", "mul", ExternalType::Func(func_ty.clone()))
        .export_func("call_mul", func_ty.clone(), |ctx, args| {
            let h = ctx
                .import_func("env", "mul")
                .ok_or_else(|| TrapCode::Other("call_mul: import missing".into()))?;
            ctx.engine
                .call(h, args)
                .map_err(|e| TrapCode::Other(format!("call_mul: {e}")))
        })
        .build();

    let bytes = b"m2::mul.wasm".to_vec();
    engine.register_module(bytes.clone(), descriptor);
    let module = engine.compile(&bytes).unwrap();

    let inst = engine
        .instantiate(
            module,
            &[ExternImport {
                key: ImportKey {
                    module: "env".into(),
                    name: "mul".into(),
                },
                binding: ExternBinding::Func(FuncBinding {
                    ty: func_ty,
                    callback_id: 11,
                }),
            }],
        )
        .unwrap();

    let f = engine
        .instance_export_func(inst, "call_mul")
        .unwrap()
        .unwrap();
    let out = engine
        .call(f, &[Value::I32(6), Value::I32(7)])
        .expect("dispatched call");
    assert_eq!(out, vec![Value::I32(42)]);
}
